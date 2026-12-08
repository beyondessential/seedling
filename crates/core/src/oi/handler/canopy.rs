//! Operator-interface methods for the host's Canopy enrolment.
//!
//! An operator enrols the host with a ticket, unenrols it, moves its
//! registration to another host by exporting and importing it, observes its
//! Canopy state, and sets how it publishes DNS names. Every Canopy request the
//! runtime makes goes out over its own link; nothing here relays a request on
//! an operator's behalf.

use std::sync::Arc;

use secrecy::SecretString;
use seedling_protocol::{
    canopy::{
        Application, DnsRetryParams, DnsSetParams, DnsSuggestions, EnrolParams, EnrolledResult,
        ExportResult, ImportParams, RegistrationState, StatusResult,
    },
    error::{ErrorCode, OiError},
    events::CanopyEnrolledVia,
};

use super::{HandlerResult, RequestCtx, definition::block_on, result};
use crate::{
    oi::state::OiState,
    runtime::canopy::{
        dns::{
            self,
            status::{Enrolment, HostAddresses},
            store::{self as dns_store, SetRefused},
        },
        link::{CanopyError, Standing},
        store,
    },
    sysconst,
};

// spec: CNPM#enrolling
// spec: CNPM#importing
// spec: CNPM#unenrolling
// spec: CNPM#exporting
/// The error a Canopy operation is refused with.
fn refusal(error: CanopyError) -> OiError {
    let code = match &error {
        CanopyError::Invalid(_) => ErrorCode::RequirementsInvalid,
        CanopyError::Refused(_) => ErrorCode::CanopyRefused,
        CanopyError::Unreachable(_) => ErrorCode::CanopyUnreachable,
        CanopyError::NotEnrolled => ErrorCode::NotEnrolled,
        CanopyError::Internal(_) => ErrorCode::Internal,
    };
    OiError::new(code, error.to_string())
}

// spec: CNPM#enrolling
pub(crate) fn enrol(state: &Arc<OiState>, params: EnrolParams, ctx: &RequestCtx) -> HandlerResult {
    let passphrase = SecretString::new(params.passphrase.into());
    let server_id = block_on(state.canopy.enrol(&params.ticket, passphrase)).map_err(refusal)?;
    tracing::info!(%server_id, "the host is enrolled in Canopy");
    ctx.events
        .canopy_enrolled(&server_id, CanopyEnrolledVia::Enrol);
    result(EnrolledResult { server_id })
}

// spec: CNPM#importing
pub(crate) fn import(
    state: &Arc<OiState>,
    params: ImportParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let passphrase = SecretString::new(params.passphrase.into());
    let server_id = block_on(state.canopy.import(params.export, passphrase)).map_err(refusal)?;
    tracing::info!(%server_id, "a Canopy registration was imported");
    ctx.events
        .canopy_enrolled(&server_id, CanopyEnrolledVia::Import);
    result(EnrolledResult { server_id })
}

// spec: CNPM#unenrolling
pub(crate) fn unenrol(state: &Arc<OiState>, ctx: &RequestCtx) -> HandlerResult {
    let discarded = block_on(state.canopy.unenrol()).map_err(refusal)?;
    match discarded {
        Some(server_id) => {
            tracing::info!(%server_id, "the host is unenrolled from Canopy");
            ctx.events.canopy_unenrolled(&server_id);
        }
        // The server identifier is read on its own so that even a registration
        // that cannot be read is named, so nothing was stored to discard: the
        // runtime held a registration the database no longer had. The host is
        // not enrolled either way, which is what was asked for.
        None => tracing::warn!("unenrolled from Canopy, but no registration was stored to discard"),
    }
    Ok(serde_json::json!({}))
}

// spec: CNPM#exporting
pub(crate) fn export(state: &Arc<OiState>, ctx: &RequestCtx) -> HandlerResult {
    let (server_id, export) = block_on(state.canopy.export()).map_err(refusal)?;
    tracing::info!(%server_id, "the Canopy registration was exported");
    ctx.events.canopy_exported(&server_id);
    result(ExportResult {
        export: export.export,
        passphrase: export.passphrase,
    })
}

// spec: CNPM#status
// spec: CNPM#refusals
pub(crate) fn status(state: &Arc<OiState>) -> HandlerResult {
    let standing = state.canopy.standing();
    let applications = state
        .db
        .call(store::list_applications)
        .map_err(|e| OiError::internal(format!("cannot read the apps relying on Canopy: {e}")))?
        .into_iter()
        .flat_map(|scope| {
            scope
                .types()
                .map(|canopy_type| Application {
                    app: scope.app.clone(),
                    canopy_type: canopy_type.to_owned(),
                    key: scope.key(canopy_type),
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let status = match standing {
        Standing::NotEnrolled | Standing::Unreadable(_) => StatusResult {
            state: if matches!(standing, Standing::Unreadable(_)) {
                RegistrationState::Unreadable
            } else {
                RegistrationState::NotEnrolled
            },
            server_id: None,
            device_id: None,
            api_url: None,
            enrolled_at: None,
            last_contact: None,
            last_reports: None,
            applications,
        },
        Standing::Enrolled(active) => {
            let registration = active.registration();
            StatusResult {
                state: RegistrationState::Enrolled,
                server_id: Some(registration.server_id.clone()),
                device_id: Some(registration.device_id.clone()),
                api_url: Some(registration.api_url.clone()),
                enrolled_at: Some(active.registered_at()),
                last_contact: active.last_contact(),
                last_reports: Some(active.last_reports()),
                applications,
            }
        }
    };
    result(status)
}

/// The DNS status as it stands.
// spec: CNPM#dns-status
// spec: CNPM#dns-names
fn dns_status_of(state: &OiState) -> Result<seedling_protocol::canopy::DnsStatus, OiError> {
    let (settings, records) = state
        .db
        .call(|db| {
            Ok::<_, rusqlite::Error>((dns_store::load_settings(db)?, dns_store::load_names(db)?))
        })
        .map_err(|e| OiError::internal(format!("cannot read the DNS settings or records: {e}")))?;
    let candidates = dns::read_candidates(state);
    let facts = state.host.latest().facts.clone();
    let host = HostAddresses {
        public_v4: facts.wan_ipv4,
        public_v6: facts.wan_ipv6,
        local: facts.lan_ips,
    };
    Ok(dns::status::build(
        Enrolment::from(&state.canopy.standing()),
        &settings,
        &records,
        &candidates,
        &host,
        jiff::Timestamp::now().as_second(),
    ))
}

// spec: CNPM#dns-status
pub(crate) fn dns_status(state: &Arc<OiState>) -> HandlerResult {
    result(dns_status_of(state)?)
}

// spec: CNPM#changing-dns-settings
pub(crate) fn dns_set(
    state: &Arc<OiState>,
    params: DnsSetParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let DnsSetParams { addresses, enabled } = params;
    let now = jiff::Timestamp::now();
    let changed = state
        .db
        .call(move |db| dns_store::change_settings(db, enabled, addresses.as_deref(), now))
        .map_err(|e| OiError::internal(format!("cannot store the DNS settings: {e}")))?;
    let (settings, changed) = changed.map_err(|refused| {
        let message = match &refused {
            SetRefused::Addresses(_) => {
                format!("these addresses cannot be DNS addresses: {refused}")
            }
            SetRefused::NeedsAddress => refused.to_string(),
        };
        OiError::new(ErrorCode::RequirementsInvalid, message)
    })?;
    if changed {
        let addresses: Vec<String> = settings.addresses.iter().map(ToString::to_string).collect();
        tracing::info!(enabled = settings.enabled, addresses = %addresses.join(", "), "the Canopy DNS settings changed");
        ctx.events.canopy_dns_changed(settings.enabled, addresses);
    }
    dns_status(state)
}

// spec: CNPM#retrying-a-dns-name
pub(crate) fn dns_retry(state: &Arc<OiState>, params: DnsRetryParams) -> HandlerResult {
    let hostname = params.hostname.trim().to_ascii_lowercase();
    // Neither a candidate nor an accepted name, but not echoed as written, so
    // that what it holds cannot drive the terminal it is shown on.
    if !super::is_valid_dns_name(&hostname) {
        return Err(OiError::not_found(format!(
            "{hostname:?} is not a hostname"
        )));
    }
    let host = hostname.clone();
    let held = state
        .db
        .call(move |db| dns_store::load_name(db, &host).map(|r| r.is_some_and(|r| r.held())))
        .map_err(|e| OiError::internal(format!("cannot read the DNS records: {e}")))?;
    if !held && !dns::read_candidates(state).known.contains_key(&hostname) {
        return Err(OiError::not_found(format!(
            "{hostname} is not a name this host publishes or would publish through Canopy"
        )));
    }
    let host = hostname.clone();
    state
        .db
        .call(move |db| dns_store::clear_wait(db, &host))
        .map_err(|e| OiError::internal(format!("cannot clear the wait for {hostname}: {e}")))?;
    dns_status(state)
}

// spec: CNPM#dns-address-suggestions
pub(crate) fn dns_suggest(state: &Arc<OiState>) -> HandlerResult {
    let suggested = block_on(state.host.suggest(&sysconst::get()));
    let public = suggested
        .public_v4
        .map(|a| a.to_string())
        .into_iter()
        .chain(suggested.public_v6.map(|a| a.to_string()))
        .collect();
    let local = suggested
        .local
        .unwrap_or_default()
        .iter()
        .map(|a| dns::addresses::canonical(*a).to_string())
        .collect();
    result(DnsSuggestions { public, local })
}

#[cfg(test)]
mod tests;
