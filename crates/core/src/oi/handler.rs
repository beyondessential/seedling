use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use seedling_protocol::{
    error::{ErrorCode, HandlerResult, OiError},
    events::EventSenderWithActor,
};

use super::state::OiState;

/// Encode a method's result.
pub(super) fn result<T: serde::Serialize>(value: T) -> HandlerResult {
    serde_json::to_value(value)
        .map_err(|e| OiError::internal(format!("cannot encode the result: {e}")))
}

/// Reject port 0.
///
/// These arrive as plain `u16`, so 0 deserialises happily — but it is not a
/// routable listener or backend port. It reached the site-proxy config as
/// `listen :0` / dial `:0` semantics instead of being refused at the
/// interface, where the operator could still be told which field was wrong.
/// The BSL side has rejected it all along, via `Port::new`.
// spec: SITE#endpoint-addressing
pub(super) fn validate_port(field: &str, port: u16) -> Result<(), OiError> {
    if port == 0 {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("{field} must be between 1 and 65535, got 0"),
        ));
    }
    Ok(())
}

/// Whether `s` is a syntactically valid DNS name.
///
/// Shape only: label lengths, permitted characters, no leading or trailing
/// hyphen, and at least one alphabetic character somewhere so an all-numeric
/// string is not mistaken for a name. Callers add their own policy on top —
/// a site-service remote host also rejects `localhost`, a TLS policy pattern
/// does not, since an exact policy may deliberately name it.
pub(super) fn is_valid_dns_name(s: &str) -> bool {
    if s.is_empty() || s.len() > 253 {
        return false;
    }
    let mut any_alpha = false;
    for label in s.split('.') {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        for c in label.chars() {
            if !(c.is_ascii_alphanumeric() || c == '-') {
                return false;
            }
            if c.is_ascii_alphabetic() {
                any_alpha = true;
            }
        }
    }
    // Reject all-numeric strings (e.g. "12345"); legitimate names always
    // carry at least one alphabetic character somewhere.
    any_alpha
}

pub mod actions;
mod appdef_json;
mod apps;
mod backups;
mod canopy;
mod definition;
mod events;
mod faults;
mod gates;
mod images;
mod infra;
mod ingresses;
mod key_mgmt;
mod mesh;
mod metrics;
mod params;
mod postgres;
pub mod registries;
mod restarts;
mod services;
mod status;
mod templates;
mod tls;
mod volumes;

pub(crate) use apps::definition_refusal;
pub(crate) use infra::status as infra_status;
pub(crate) use params::current_sensitive;

/// Context derived from an incoming OI request, passed through dispatch.
pub struct RequestCtx {
    pub events: EventSenderWithActor,
    /// The connection the request arrived on.
    pub connection: super::web_listeners::ConnectionId,
}

fn parse_params<T: DeserializeOwned>(params: Value) -> Result<T, OiError> {
    serde_json::from_value(params).map_err(|e| {
        OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("invalid params: {e}"),
        )
    })
}

/// A request's `params`, as the request's own text.
///
/// Each method parses it once, in whichever of the two ways it needs.
struct RequestParams<'a>(&'a str);

impl RequestParams<'_> {
    /// [`parse_params`] by way of a JSON value.
    fn parse<T: DeserializeOwned>(&self) -> Result<T, OiError> {
        let value = serde_json::from_str(self.0).map_err(|e| {
            OiError::new(
                ErrorCode::RequirementsInvalid,
                format!("invalid request: {e}"),
            )
        })?;
        parse_params(value)
    }

    /// [`parse_params`] straight from the text, for the methods that carry an
    /// object whose members must not repeat a name, which a JSON value can no
    /// longer tell apart.
    fn parse_raw<T: DeserializeOwned>(&self) -> Result<T, OiError> {
        serde_json::from_str(self.0).map_err(|e| {
            OiError::new(
                ErrorCode::RequirementsInvalid,
                format!("invalid params: {e}"),
            )
        })
    }
}

// `Option<Option<T>>` distinguishes "field absent" from "field present
// but null". serde-json's default Option deserialiser collapses both
// into None, which would make it impossible to clear a value via the
// same endpoint that updates it. This wrapper preserves the three-state
// semantics; pair it with `#[serde(default)]` so absence stays `None`.
pub(crate) fn deserialize_optional_field<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

/// Wrap a handler outcome in the response envelope and serialise it.
fn envelope(result: HandlerResult) -> Vec<u8> {
    let response = match result {
        // spec: WIRE#control-requests
        Ok(result) => json!({ "result": result }),
        // spec: WIRE#control-requests
        Err(e) => json!({
            "error": {
                "code": e.code,
                "message": e.message,
            }
        }),
    };
    serde_json::to_vec(&response).expect("response serialisation never fails")
}

/// Answer a mesh management request, which waits on the mesh process and so is
/// not among those [`dispatch`] answers.
pub(crate) async fn dispatch_mesh(
    state: &OiState,
    method: &str,
    params: Value,
    ctx: &RequestCtx,
) -> Vec<u8> {
    envelope(mesh::answer(state, method, params, &ctx.events.actor).await)
}

/// Parse the newline-terminated JSON request from `buf`, dispatch to a handler,
/// and return the serialised JSON response (no trailing newline).
pub fn dispatch(state: &Arc<OiState>, buf: &[u8], ctx: &RequestCtx) -> Vec<u8> {
    envelope(parse_and_dispatch(state, buf, ctx))
}

fn parse_and_dispatch(state: &Arc<OiState>, buf: &[u8], ctx: &RequestCtx) -> HandlerResult {
    // spec: WIRE#control-requests
    #[derive(serde::Deserialize)]
    struct Request<'a> {
        method: String,
        #[serde(borrow, default)]
        params: Option<&'a serde_json::value::RawValue>,
    }
    // spec: WIRE#control-requests
    let req: Request = serde_json::from_slice(buf).map_err(|e| {
        OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("invalid request: {e}"),
        )
    })?;
    let params = RequestParams(req.params.map_or("null", |raw| raw.get()));

    let result = match req.method.as_str() {
        // spec: STS#liveness
        "/server/ping" => status::ping(),
        // spec: STS#server-status
        "/server/status" => status::get_status(state),
        // spec: STS#host-checks
        "/server/host" => status::get_host(state),
        // spec: STS#web-interface-listeners
        "/server/web-listeners" => status::report_web_listeners(state, params.parse()?, ctx),
        // spec: MTRM#metric-listing
        "/metrics/list" => metrics::list(),
        // spec: MTRM#range-queries
        "/metrics/query" => metrics::query(state, params.parse()?),
        // spec: APPS#listing
        "/apps/list" => apps::list_apps(state),
        // spec: APPS#description
        "/apps/show" => apps::describe_app(state, params.parse()?),
        // spec: APPS#reported-checks
        "/apps/checks" => apps::checks::reported_checks(state, params.parse()?),
        "/apps/create" => apps::register_app(state, params.parse()?, ctx),
        "/apps/remove" => apps::deregister_app(state, params.parse()?, ctx),
        "/apps/uninstall" => apps::uninstall_app(state, params.parse()?),
        "/apps/update" => apps::update_app(state, params.parse_raw()?, ctx),
        // spec: CTL#scaling
        "/apps/scale" => apps::scale_app(state, params.parse()?, ctx),
        // spec: CTL#app-priority
        "/apps/priority" => apps::set_priority(state, params.parse()?, ctx),
        // spec: CTL#deployment-restart
        "/apps/restart" => apps::restart_deployment(state, params.parse()?, ctx),
        // spec: CTL#resource-stop
        "/apps/resource/stop" => apps::stop_resource(state, params.parse()?, ctx),
        // spec: CTL#resource-stop
        "/apps/resource/unstop" => apps::unstop_resource(state, params.parse()?, ctx),
        // spec: CTL#resource-stop
        "/apps/unstop" => apps::unstop_all_resources(state, params.parse()?, ctx),
        // spec: CTL#seed-rotation
        "/apps/seed/rotate" => apps::rotate_seed(state, params.parse()?, ctx),
        // spec: APPS#definition-retrieval
        "/apps/script" => apps::get_app_script(state, params.parse()?),
        // spec: APPS#definition-retrieval
        "/apps/bundle" => apps::get_app_bundle(state, params.parse()?),
        // spec: APPS#generation-history
        "/apps/generations" => apps::list_generations(state, params.parse()?),
        // spec: PRM#change-planning
        "/apps/plan" => apps::dry_run_plan(state, params.parse_raw()?, ctx),
        // spec: PRM#parameter-changes
        "/apps/params/set" => params::set_params(state, params.parse_raw()?, ctx),
        // spec: ACI#invoking-an-action
        "/apps/action/invoke" => actions::invoke_action(state, params.parse()?, ctx),
        // spec: CTL#gate-runs
        "/apps/gates/run" => gates::run_gate(state, params.parse()?, ctx),
        // spec: ACI#cancellation
        "/apps/action/cancel" => actions::cancel_action(state, params.parse()?),
        // spec: ACI#install
        "/apps/install" => apps::install_app(state, params.parse()?, ctx),
        // spec: KEY#listing-keys
        "/keys/list" => key_mgmt::list_keys(state),
        // spec: KEY#authorising-a-key
        "/keys/authorise" => key_mgmt::authorize_key(state, params.parse()?),
        // spec: KEY#revoking-a-key
        "/keys/revoke" => key_mgmt::revoke_key(state, params.parse()?),
        // spec: SHL#resizing-a-terminal
        "/shells/resize" => super::shells::resize_shell(state, params.parse()?),
        // spec: SHL#listing-sessions
        "/shells/list" => super::shells::list_shells(state, params.parse()?),
        // spec: SHL#stopping-a-session
        "/shells/stop" => super::shells::stop_shell(state, params.parse()?),
        // spec: FWD#listing-forwards
        "/forwards/list" => super::forwards::handler::list_forwards(state, params.parse()?),
        // spec: FWD#stopping-a-forward
        "/forwards/stop" => super::forwards::handler::stop_forward(state, params.parse()?),
        // spec: FLTS#listing-faults
        "/faults/list" => faults::list_faults(state, params.parse()?),
        // spec: FLTS#clearing-faults
        "/faults/clear" => faults::clear_app_faults(state, params.parse()?, ctx),
        // spec: FLTS#listing-restarts
        // spec: EVT#event-history
        "/events/list" => events::list(state, params.parse()?),
        // spec: EVT#event-filters
        "/events/filters" => events::filters(state),
        "/restarts/list" => restarts::list_restarts(state, params.parse()?),
        // spec: FLTS#crash-loop-settings
        "/restarts/settings/get" => restarts::get_settings(state),
        // spec: FLTS#crash-loop-settings
        "/restarts/settings/set" => restarts::set_settings(state, params.parse()?),
        // spec: BKPM#status
        "/backups/status" => backups::status(state),
        // spec: BKPM#running-a-backup
        "/backups/run" => backups::run(state, params.parse()?, ctx),
        // spec: CNPM#status
        "/canopy/status" => canopy::status(state),
        // spec: CNPM#enrolling
        "/canopy/enrol" => canopy::enrol(state, params.parse()?, ctx),
        // spec: CNPM#unenrolling
        "/canopy/unenrol" => canopy::unenrol(state, ctx),
        // spec: CNPM#exporting
        "/canopy/export" => canopy::export(state, ctx),
        // spec: CNPM#importing
        "/canopy/import" => canopy::import(state, params.parse()?, ctx),
        // spec: CNPM#dns-status
        "/canopy/dns/status" => canopy::dns_status(state),
        // spec: CNPM#changing-dns-settings
        "/canopy/dns/set" => canopy::dns_set(state, params.parse()?, ctx),
        // spec: CNPM#retrying-a-dns-name
        "/canopy/dns/retry" => canopy::dns_retry(state, params.parse()?),
        // spec: CNPM#dns-address-suggestions
        "/canopy/dns/suggest" => canopy::dns_suggest(state),
        // spec: IMGM#registry-allowlist
        "/registries/list" => registries::list_registries(state),
        // spec: IMGM#registry-allowlist
        "/registries/add" => registries::add_registry(state, params.parse()?),
        // spec: IMGM#registry-allowlist
        "/registries/remove" => registries::remove_registry(state, params.parse()?),
        // spec: DEFN#repository-tags
        "/registries/tags" => registries::list_tags(state, params.parse()?),
        // spec: IMGM#listing-images
        "/images/list" => images::list_images(state),
        // spec: IMGM#pulling-an-image
        "/images/pull" => images::pull_image(state, params.parse()?),
        // spec: IMGM#removing-an-image
        "/images/remove" => images::remove_image(state, params.parse()?),
        // spec: IMGM#image-pins
        "/images/pins/list" => images::list_pins(state, params.parse()?),
        // spec: IMGM#image-pins
        "/images/pins/clear" => images::clear_pins(state, params.parse()?),
        // spec: IMGM#image-discovery
        "/apps/images/discover" => images::discover_images(state, params.parse()?, ctx),
        // spec: PGM#listing-clusters
        "/postgres/clusters/list" => postgres::list_clusters(state),
        // spec: PGM#creating-a-cluster
        "/postgres/clusters/create" => postgres::create_cluster(state, params.parse()?, ctx),
        // spec: PGM#changing-a-cluster
        "/postgres/clusters/update" => postgres::update_cluster(state, params.parse()?, ctx),
        // spec: PGM#overriding-settings
        "/postgres/clusters/settings" => {
            postgres::tuning::change_settings(state, params.parse()?, ctx)
        }
        // spec: PGM#restarting-a-cluster
        "/postgres/clusters/restart" => postgres::restart_cluster(state, params.parse()?, ctx),
        // spec: PGM#reading-the-budget
        "/postgres/budget/get" => postgres::tuning::get_budget(state),
        // spec: PGM#setting-the-budget
        "/postgres/budget/set" => postgres::tuning::set_budget(state, params.parse()?, ctx),
        // spec: PGM#deleting-a-cluster
        "/postgres/clusters/delete" => postgres::delete_cluster(state, params.parse()?, ctx),
        // spec: PGM#listing-databases
        "/postgres/databases/list" => postgres::databases::list_databases(state),
        // spec: PGM#mapping-a-database
        "/postgres/databases/map" => postgres::databases::map_database(state, params.parse()?, ctx),
        // spec: PGM#remapping-a-database
        "/postgres/databases/remap" => {
            postgres::databases::remap_database(state, params.parse()?, ctx)
        }
        // spec: PGM#unmapping-a-database
        "/postgres/databases/unmap" => {
            postgres::databases::unmap_database(state, params.parse()?, ctx)
        }
        // spec: PGM#host-catalog
        "/postgres/catalog/list" => postgres::catalog::list_catalog(state),
        // spec: PGM#host-catalog
        "/postgres/catalog/add" => postgres::catalog::add_entry(state, params.parse()?, ctx),
        // spec: PGM#host-catalog
        "/postgres/catalog/remove" => postgres::catalog::remove_entry(state, params.parse()?, ctx),
        "/volumes/held/list" => volumes::list_held(state),
        "/volumes/held/delete" => volumes::delete_held(state, params.parse()?, ctx),
        "/volumes/held/restore" => volumes::restore_held(state, params.parse()?, ctx),
        "/volumes/exported/list" => volumes::list_exported(state),
        "/volumes/app/list" => volumes::list_app_volumes(state),
        "/volumes/site/create" => volumes::create_site_volume(state, params.parse()?, ctx),
        "/volumes/site/list" => volumes::list_site_volumes(state),
        "/volumes/site/delete" => volumes::delete_site_volume(state, params.parse()?, ctx),
        "/volumes/site/snapshot" => volumes::snapshot_site_volume(state, params.parse()?, ctx),
        "/volumes/site/promote" => volumes::promote_site_volume(state, params.parse()?, ctx),
        "/volumes/external/map" => volumes::map_external_volume(state, params.parse()?, ctx),
        "/volumes/external/unmap" => volumes::unmap_external_volume(state, params.parse()?, ctx),
        "/volumes/external/remap" => volumes::remap_external_volume(state, params.parse()?, ctx),
        "/volumes/external/list" => volumes::list_external_mappings(state, params.parse()?),
        "/volumes/external/declared" => volumes::list_declared_external_volumes(state),
        "/services/exported/list" => services::list_exported(state),
        "/services/app/list" => services::list_app_services(state),
        "/services/site/create" => services::create_site_service(state, params.parse()?, ctx),
        "/services/site/list" => services::list_site_services(state),
        "/services/site/delete" => services::delete_site_service(state, params.parse()?, ctx),
        "/services/site/endpoint/add" => {
            services::add_site_service_endpoint(state, params.parse()?, ctx)
        }
        "/services/site/endpoint/remove" => {
            services::remove_site_service_endpoint(state, params.parse()?, ctx)
        }
        "/services/site/resolver-status" => services::site_service_resolver_status(state),
        "/services/external/map" => services::map_external_service(state, params.parse()?, ctx),
        "/services/external/unmap" => services::unmap_external_service(state, params.parse()?, ctx),
        "/services/external/remap" => services::remap_external_service(state, params.parse()?, ctx),
        "/services/external/list" => services::list_external_mappings(state, params.parse()?),
        "/services/external/declared" => services::list_declared_external_services(state),
        // spec: SITE#site-ingresses
        "/ingresses/site/list" => ingresses::list_site_ingresses(state),
        "/ingresses/site/show" => ingresses::get_site_ingress(state, params.parse()?),
        // spec: SITE#sources
        "/ingresses/site/create" => ingresses::create_site_ingress(state, params.parse()?, ctx),
        // spec: SITE#sources
        "/ingresses/site/delete" => ingresses::delete_site_ingress(state, params.parse()?, ctx),
        // spec: SITE#sources
        "/ingresses/site/update" => ingresses::update_site_ingress(state, params.parse()?, ctx),
        // spec: SITE#attachments
        "/ingresses/site/attach/forward" => ingresses::attach_forward(state, params.parse()?, ctx),
        // spec: SITE#attachments
        "/ingresses/site/attach/redirect" => {
            ingresses::attach_redirect(state, params.parse()?, ctx)
        }
        // spec: SITE#attachments
        "/ingresses/site/detach" => ingresses::detach(state, params.parse()?, ctx),
        "/ingresses/site/discovery/status" => ingresses::discovery_status(state),
        // spec: SITE#tailscale-discovery
        "/ingresses/site/discovery/refresh" => ingresses::discovery_refresh(state),
        // spec: TPL#creation
        "/templates/create" => templates::create_template(state, params.parse()?, ctx),
        // spec: TPL#listing
        "/templates/list" => templates::list_templates(state),
        // spec: TPL#inspection
        "/templates/show" => templates::show_template(state, params.parse()?),
        // spec: TPL#inspection
        "/templates/bundle" => templates::show_template_bundle(state, params.parse()?),
        // spec: TPL#update
        "/templates/update" => templates::update_template(state, params.parse()?, ctx),
        // spec: TPL#removal
        "/templates/remove" => templates::remove_template(state, params.parse()?, ctx),
        // spec: TPL#preview
        "/templates/preview" => templates::preview_template(state, params.parse()?, ctx),
        // spec: TPL#instantiation
        "/templates/instantiate" => templates::instantiate_template(state, params.parse()?, ctx),
        // spec: TLSM#dns-providers
        "/tls/dns-providers/list" => tls::list_dns_providers(state),
        // spec: TLSM#dns-providers
        "/tls/dns-providers/upsert" => tls::upsert_dns_provider(state, params.parse()?),
        // spec: TLSM#dns-providers
        "/tls/dns-providers/delete" => tls::delete_dns_provider(state, params.parse()?),
        // spec: TLSM#policies
        "/tls/policies/list" => tls::list_policies(state),
        // spec: TLSM#policies
        "/tls/policies/set-acme-dns" => tls::set_policy_acme_dns(state, params.parse()?),
        // spec: TLSM#policies
        "/tls/policies/set-canopy" => tls::set_policy_canopy(state, params.parse()?),
        // spec: TLSM#policies
        "/tls/policies/clear" => tls::clear_policy(state, params.parse()?),
        // spec: TLSM#certificates
        "/tls/certificates/list" => tls::list_certificates(state),
        // spec: TLSM#certificates
        "/tls/certificates/upload-manual" => tls::upload_manual(state, params.parse()?),
        // spec: TLSM#certificates
        "/tls/certificates/delete" => tls::delete_certificate(state, params.parse()?),
        // spec: TLSM#certificate-signing-requests
        "/tls/certificates/csr/begin" => tls::csr_begin(state, params.parse()?),
        // spec: TLSM#certificate-signing-requests
        "/tls/certificates/csr/get" => tls::csr_get(state, params.parse()?),
        // spec: TLSM#certificate-signing-requests
        "/tls/certificates/csr/upload-cert" => tls::csr_upload_cert(state, params.parse()?),
        // spec: TLSM#certificate-signing-requests
        "/tls/certificates/csr/cancel" => tls::csr_cancel(state, params.parse()?),
        // spec: TLSM#operator-driven-issuance
        "/tls/certificates/issue-acme-dns" => tls::issue_acme_dns(state, params.parse()?),
        // spec: TLSM#operator-driven-issuance
        "/tls/certificates/retry" => tls::retry(state, params.parse()?),
        // spec: TLSM#settings
        "/tls/settings/get" => tls::get_settings(state),
        // spec: TLSM#settings
        "/tls/settings/set" => tls::set_settings(state, params.parse()?),
        // spec: TLSM#hostname-view
        "/tls/hostnames/list" => tls::list_hostnames(state, params.parse()?),
        // spec: TLSM#issuance-attempts
        "/tls/certificates/attempts/list" => tls::list_attempts(state, params.parse()?),
        // spec: TLSM#retry-blocks
        "/tls/retry-blocks/list" => tls::list_retry_blocks(state),
        // spec: TLSM#retry-blocks
        "/tls/retry-blocks/set" => tls::set_retry_block(state, params.parse()?),
        // spec: TLSM#retry-blocks
        "/tls/retry-blocks/clear" => tls::clear_retry_block(state, params.parse()?),
        other => Err(OiError::not_found(format!("unknown method: {other}"))),
    };

    // spec: SEC#responses-and-events
    let app = serde_json::from_str::<Value>(params.0)
        .ok()
        .and_then(|p| p.get("app").and_then(Value::as_str).map(str::to_owned));
    let result =
        crate::oi::redaction::withhold_response(state, &req.method, app.as_deref(), result);

    match &result {
        Ok(_) => tracing::info!(method = %req.method, "ok"),
        Err(e) => tracing::info!(
            method = %req.method,
            code = ?e.code,
            error = %e.message,
            "error",
        ),
    }

    result
}
