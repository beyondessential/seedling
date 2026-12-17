// spec: PRM#change-planning
//
// `ResourceSummary` is a serialisable, comparable view of a `Resource` used by
// the dry-run RPC to compute field-level diffs between the current and
// proposed AppDefs. The summary captures the operator-meaningful surface of
// each resource type — image, scale, mounts, env, etc. — without exposing
// internal Rhai bookkeeping (FnPtrs, closures, weak refs).
//
// Top-level field names of these structs are the field names that appear in
// the dry-run `fields[]` output. Keep the field set stable; renaming changes
// the operator-facing API.

use std::collections::BTreeMap;

use serde::Serialize;

use super::{
    app::AppDef,
    container::{ContainerDef, HealthcheckDef, HealthcheckKind, VolumeMount},
    deployment::Deployment,
    enums::{OnExit, OnTerminate, OnUpdate},
    ingress::{HttpTermination, Ingress, RedirectDef},
    job::Job,
    pod::{HttpBinding, PodDef, TcpUdpBinding},
    postgres::{Connections, PostgresDatabase},
    resource::Resource,
    service::{
        ExternalService, HttpServiceDef, ProxySettings, REDIRECT_OWNED_HEADER, RateLimitScope,
        ResolvedBalance, Service, default_content_types, resolve,
    },
    volume::{ExternalVolume, Volume},
};

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResourceSummary {
    Service(ServiceSummary),
    Ingress(IngressSummary),
    Deployment(DeploymentSummary),
    Job(JobSummary),
    Volume(VolumeSummary),
    ExternalVolume(ExternalVolumeSummary),
    ExternalService(ExternalServiceSummary),
    PostgresDatabase(PostgresDatabaseSummary),
}

#[derive(Serialize, Debug, PartialEq)]
pub struct ServiceSummary {
    pub http: bool,
    pub exported: bool,
    pub export_description: Option<String>,
    pub description: Option<String>,
    /// How the proxy picks among this service's backends, resolved.
    // spec: APPS#proxy-settings
    pub balance: BalanceSummary,
    /// One entry per HTTP route the service is served through, sorted by
    /// prefix for stable diffing. `None` for a service with no HTTP surface.
    // spec: APPS#proxy-settings
    pub routes: Option<Vec<RouteSummary>>,
}

// spec: APPS#proxy-settings
#[derive(Serialize, Debug, PartialEq)]
pub struct RouteSummary {
    pub prefix: String,
    /// Whether a pod binds this prefix, and so whether the proxy is told to
    /// serve it. A route that is declared but not served carries settings
    /// nothing applies — harmless for compression, but a rate limit reported
    /// on one would otherwise read as a control that is in force.
    pub served: bool,
    /// `null` when compression is off for this route.
    pub compress: Option<CompressSummary>,
    pub balance: BalanceSummary,
    /// `null` when this route is not rate limited.
    pub rate_limit: Option<RateLimitSummary>,
    /// The header operations in force, resolved per header name against the
    /// service's, so a route reports what applies to it whether it or the
    /// service declared it.
    pub headers: HeadersSummary,
    /// The redirect this route answers with, or `null` when it is proxied to
    /// a pod.
    // spec: APPS#proxy-settings
    // spec: PRX#redirect-routes
    pub redirect: Option<RouteRedirectSummary>,
}

/// What a redirect route answers with.
// spec: APPS#proxy-settings
#[derive(Serialize, Debug, PartialEq)]
pub struct RouteRedirectSummary {
    /// The target as the app declared it, with the parts of the request that
    /// carry over still spelled as tokens: what each expands to is a property
    /// of the request, not of the declaration.
    pub to: String,
    pub code: u16,
}

/// Reported in both directions always, each with its three operations
/// present. A direction with nothing declared reports them empty rather than
/// null, so a reader compares like with like across routes instead of telling
/// "no operations" from "no such field".
#[derive(Serialize, Debug, PartialEq, Default)]
pub struct HeadersSummary {
    pub request: HeaderOpsSummary,
    pub response: HeaderOpsSummary,
}

/// The operations in one direction.
///
/// An explicit copy of the defs layer's grouping rather than a re-export of
/// it, as every sibling summary here is. These field names are the documented
/// `app.describe` interface; re-exporting would let a rename made for the
/// proxy emitter's convenience change that interface with nothing in the way.
/// The copy is what forces such a change to be deliberate, and to reach
/// `interface.md` and `types.ts` with it.
///
/// A value declared as a bare string reports as a one-element array, so the
/// shape does not vary with how it was written.
#[derive(Serialize, Debug, PartialEq, Default)]
pub struct HeaderOpsSummary {
    pub replace: BTreeMap<String, Vec<String>>,
    pub add: BTreeMap<String, Vec<String>>,
    pub remove: Vec<String>,
}

impl From<crate::defs::service::GroupedHeaderOps> for HeaderOpsSummary {
    fn from(grouped: crate::defs::service::GroupedHeaderOps) -> Self {
        Self {
            replace: grouped.replace,
            add: grouped.add,
            remove: grouped.remove,
        }
    }
}

#[derive(Serialize, Debug, PartialEq)]
pub struct RateLimitSummary {
    pub max_events: u64,
    pub window: f64,
    /// `true` when the limit was declared on the service, so this route counts
    /// against a budget it shares with every other route inheriting it.
    /// Without this the reading is ambiguous: two routes each showing the same
    /// number may be one budget between them or one each.
    pub shared: bool,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct CompressSummary {
    pub encodings: Vec<String>,
    pub minimum_length: u64,
    pub content_types: Vec<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct BalanceSummary {
    pub policy: String,
    pub try_duration: f64,
    pub interval: f64,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct IngressSummary {
    pub service: String,
    pub hostname: String,
    pub port: u16,
    pub tls: bool,
    pub dtls: bool,
    pub http_terminate: Option<&'static str>,
    pub redirect: Option<RedirectSummary>,
    pub description: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct RedirectSummary {
    pub port: u16,
    pub code: u16,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct DeploymentSummary {
    pub container: ContainerSummary,
    pub pod: PodSummary,
    pub scale: ScaleSummary,
    pub on_update: &'static str,
    pub on_terminate: &'static str,
    // spec: DEP#priority
    pub priority: &'static str,
    pub description: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct JobSummary {
    pub container: ContainerSummary,
    pub pod: PodSummary,
    pub deadline: Option<u64>,
    pub description: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct ContainerSummary {
    pub image: Option<String>,
    pub command: Option<Vec<String>>,
    pub args: Option<Vec<String>>,
    pub env: BTreeMap<String, String>,
    pub volume_mounts: BTreeMap<String, VolumeMountSummary>,
    pub on_exit: &'static str,
    pub memory: Option<i64>,
    pub cpus: Option<f64>,
    pub extra_caps: Vec<String>,
    pub writable_rootfs: bool,
    pub pids_limit: Option<u32>,
    pub workdir: Option<String>,
    pub user: Option<String>,
    pub healthcheck: Option<HealthcheckSummary>,
    pub stop_signal: Option<String>,
    pub stop_timeout_secs: Option<u32>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct HealthcheckSummary {
    pub kind: &'static str,
    /// Command argv for `kind = "command"`. `None` for reserved kinds.
    pub cmd: Option<Vec<String>>,
    pub interval_secs: u64,
    pub timeout_secs: u64,
    pub retries: u32,
    pub start_period_secs: u64,
    pub on_failure: &'static str,
}

impl HealthcheckDef {
    pub fn summary(&self) -> HealthcheckSummary {
        let (kind, cmd) = match &self.kind {
            HealthcheckKind::Command { cmd } => ("command", Some(cmd.clone())),
        };
        let on_failure = self.on_failure.as_str();
        HealthcheckSummary {
            kind,
            cmd,
            interval_secs: self.interval_secs,
            timeout_secs: self.timeout_secs,
            retries: self.retries,
            start_period_secs: self.start_period_secs,
            on_failure,
        }
    }
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VolumeMountSummary {
    Volume { name: Option<String> },
    ExternalVolume { name: String },
}

#[derive(Serialize, Debug, PartialEq)]
pub struct PodSummary {
    /// Service-port mounts, encoded as `service-name:port` for stable diffing.
    pub service_mounts: Vec<String>,
    /// Postgres database mounts, encoded as `database:port`.
    // spec: APPS#resources
    pub postgres_mounts: Vec<String>,
    /// HTTP bindings, encoded as `pod-port -> service-name route`.
    pub http_bindings: Vec<String>,
    /// TCP bindings, encoded as `pod-port -> service-name:port`.
    pub tcp_bindings: Vec<String>,
    /// UDP bindings, encoded as `pod-port -> service-name:port`.
    pub udp_bindings: Vec<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct ScaleSummary {
    pub low: u16,
    pub high: u16,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct VolumeSummary {
    pub readonly: bool,
    pub tmpfs: bool,
    // spec: APPS#resources
    pub owner: crate::defs::volume::VolumeOwner,
    pub writes: BTreeMap<String, String>,
    pub exported: bool,
    pub export_description: Option<String>,
    pub description: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct ExternalVolumeSummary {
    pub description: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct ExternalServiceSummary {
    pub description: Option<String>,
}

// spec: APPS#resources
#[derive(Serialize, Debug, PartialEq)]
pub struct PostgresDatabaseSummary {
    pub min_major: u32,
    pub connections: ConnectionsSummary,
    pub port: u16,
    pub extensions: Vec<String>,
    /// The additional roles' declared names.
    pub roles: Vec<String>,
    pub description: Option<String>,
}

// spec: APPS#resources
#[derive(Serialize, Debug, PartialEq)]
pub struct ConnectionsSummary {
    pub min: u32,
    pub max: u32,
}

impl From<Connections> for ConnectionsSummary {
    fn from(c: Connections) -> Self {
        Self {
            min: c.min,
            max: c.max,
        }
    }
}

// ---------------------------------------------------------------------------
// Resource → Summary
// ---------------------------------------------------------------------------

impl Resource {
    /// `app` is the definition this resource belongs to, which a service needs
    /// in order to report which of its routes a pod actually binds.
    pub fn summary(&self, app: &AppDef) -> ResourceSummary {
        match self {
            Self::Service(s) => ResourceSummary::Service(s.summary(app)),
            Self::Ingress(i) => ResourceSummary::Ingress(i.summary()),
            Self::Deployment(d) => ResourceSummary::Deployment(d.summary()),
            Self::Job(j) => ResourceSummary::Job(j.summary()),
            Self::Volume(v) => ResourceSummary::Volume(v.summary()),
            Self::ExternalVolume(v) => ResourceSummary::ExternalVolume(v.summary()),
            Self::ExternalService(s) => ResourceSummary::ExternalService(s.summary()),
            Self::PostgresDatabase(db) => ResourceSummary::PostgresDatabase(db.summary()),
        }
    }
}

impl Service {
    pub fn summary(&self, app: &AppDef) -> ServiceSummary {
        let def = self.def.lock();
        let service_level = def.proxy_settings();
        ServiceSummary {
            http: def.http.is_some(),
            exported: def.exported.is_some(),
            export_description: def
                .exported
                .as_ref()
                .and_then(|opts| opts.description.clone()),
            description: def.description.clone(),
            balance: balance_summary(&resolve(&service_level, None).balance),
            routes: def.http.as_ref().map(|http| {
                route_summaries(
                    &service_level,
                    http,
                    &bound_prefixes(app, self.name.as_str()),
                )
            }),
        }
    }
}

/// The prefixes of `service_name` that a pod binds, and which the proxy is
/// therefore told to serve.
///
/// A prefix reaches the proxy only by being bound: `route()` registers it on
/// the service, but the emitted routes are built from pod bindings. A prefix
/// with no binding is a declaration nothing serves, and requests under it are
/// answered by whichever declared prefix does match.
fn bound_prefixes(app: &AppDef, service_name: &str) -> std::collections::BTreeSet<String> {
    let mut bound = std::collections::BTreeSet::new();
    for resource in app.resources.values() {
        let pod = match resource {
            Resource::Deployment(dep) => dep.def.lock().pod.clone(),
            Resource::Job(job) => job.def.lock().pod.clone(),
            _ => continue,
        };
        for binding in &pod.lock().http_bindings {
            if binding.route.http.service.name.as_str() == service_name {
                bound.insert(binding.route.prefix.clone());
            }
        }
    }
    bound
}

// spec: APPS#proxy-settings
// spec: PRX#settings-inspection
/// One entry per route the service is served through, each fully resolved so
/// a reader never has to know the defaults to interpret the answer.
fn route_summaries(
    service_level: &ProxySettings,
    http: &HttpServiceDef,
    bound: &std::collections::BTreeSet<String>,
) -> Vec<RouteSummary> {
    // A service whose pods bind no prefix is still served through "/", so the
    // array is never empty for an HTTP service.
    let prefixes: Vec<&str> = if http.routes.is_empty() {
        vec!["/"]
    } else {
        http.routes.keys().map(String::as_str).collect()
    };

    // A service no pod binds a prefix on is still served through `/`, whether
    // or not it also declares a redirect: the redirect answers for its own
    // prefix and the fallback answers for the rest.
    let fallback_serves = bound.is_empty();

    prefixes
        .into_iter()
        .map(|prefix| {
            let redirect = http.redirect(prefix);
            let resolved = resolve(service_level, http.settings(prefix));
            RouteSummary {
                // The synthesised `/` route is served whenever it is the only
                // one, which is the case exactly when nothing was bound.
                served: redirect.is_some() || fallback_serves || bound.contains(prefix),
                prefix: prefix.to_owned(),
                // spec: PRX#redirect-routes
                // Reported as nothing on a redirect route rather than as what
                // the service declared: a redirect reaches no pod, so a limit
                // inherited from the service is ignored on it, and reporting
                // one would read as a control that is in force.
                compress: resolved.compress.filter(|_| redirect.is_none()).map(|c| {
                    CompressSummary {
                        encodings: c.encodings.iter().map(|e| e.as_str().to_owned()).collect(),
                        content_types: c.content_types.unwrap_or_else(default_content_types),
                        minimum_length: c.minimum_length,
                    }
                }),
                balance: balance_summary(&resolved.balance),
                rate_limit: resolved
                    .rate_limit
                    .filter(|_| redirect.is_none())
                    .map(|rl| RateLimitSummary {
                        max_events: rl.settings.max_events,
                        window: rl.settings.window_secs,
                        shared: rl.scope == RateLimitScope::Service,
                    }),
                headers: HeadersSummary {
                    // spec: PRX#redirect-routes
                    // A redirect sends no request onward, so a request
                    // operation it inherited from the service applies to
                    // nothing and is reported as applying to nothing.
                    request: if redirect.is_some() {
                        HeaderOpsSummary::default()
                    } else {
                        resolved.headers.request.into_grouped().into()
                    },
                    // spec: PRX#redirect-routes
                    // `Location` is dropped on a redirect route for the same
                    // reason the runtime drops it: the redirect computes that
                    // header, so an operation the service declared for its
                    // proxied routes is not in force here, and reporting it
                    // would read as one that is.
                    response: if redirect.is_some() {
                        resolved
                            .headers
                            .response
                            .without(REDIRECT_OWNED_HEADER)
                            .into_grouped()
                            .into()
                    } else {
                        resolved.headers.response.into_grouped().into()
                    },
                },
                redirect: redirect.map(|r| RouteRedirectSummary {
                    to: r.target_text(),
                    code: r.code,
                }),
            }
        })
        .collect()
}

fn balance_summary(b: &ResolvedBalance) -> BalanceSummary {
    BalanceSummary {
        policy: b.policy.as_str().to_owned(),
        try_duration: b.try_duration_secs,
        interval: b.interval_secs,
    }
}

impl Ingress {
    pub fn summary(&self) -> IngressSummary {
        let def = self.def.lock();
        IngressSummary {
            service: self.service.name.as_str().to_owned(),
            hostname: def.hostname.clone(),
            port: def.port.get(),
            tls: def.tls,
            dtls: def.dtls,
            http_terminate: def.http_terminate.as_ref().map(|t| match t {
                HttpTermination::Http1 => "http1",
                HttpTermination::Http2 => "http2",
            }),
            redirect: def.redirect.as_ref().map(RedirectDef::summary),
            description: def.description.clone(),
        }
    }
}

impl RedirectDef {
    pub fn summary(&self) -> RedirectSummary {
        RedirectSummary {
            port: self.port.get(),
            code: self.code,
        }
    }
}

impl Deployment {
    pub fn summary(&self) -> DeploymentSummary {
        let def = self.def.lock();
        let pod = def.pod.lock();
        let container = pod.container.lock();
        DeploymentSummary {
            container: container.summary(),
            pod: pod.summary(),
            scale: ScaleSummary {
                low: *def.scale.start(),
                high: *def.scale.end(),
            },
            on_update: match def.on_update {
                OnUpdate::Rolling => "rolling",
                OnUpdate::Replace => "replace",
            },
            on_terminate: match def.on_terminate {
                OnTerminate::Recreate => "recreate",
            },
            // spec: DEP#priority
            priority: def.priority.as_str(),
            description: def.description.clone(),
        }
    }
}

impl Job {
    pub fn summary(&self) -> JobSummary {
        let def = self.def.lock();
        let pod = def.pod.lock();
        let container = pod.container.lock();
        JobSummary {
            container: container.summary(),
            pod: pod.summary(),
            deadline: def.deadline,
            description: def.description.clone(),
        }
    }
}

impl PodDef {
    pub fn summary(&self) -> PodSummary {
        let mut service_mounts: Vec<String> = self
            .service_mounts
            .iter()
            .map(|sp| format!("{}:{}", sp.service.name().as_str(), sp.port.get()))
            .collect();
        service_mounts.sort();

        let mut http_bindings: Vec<String> = self
            .http_bindings
            .iter()
            .map(HttpBinding::summary)
            .collect();
        http_bindings.sort();

        let mut tcp_bindings: Vec<String> = self
            .tcp_bindings
            .iter()
            .map(TcpUdpBinding::summary)
            .collect();
        tcp_bindings.sort();

        let mut udp_bindings: Vec<String> = self
            .udp_bindings
            .iter()
            .map(TcpUdpBinding::summary)
            .collect();
        udp_bindings.sort();

        let mut postgres_mounts: Vec<String> = self
            .postgres_mounts
            .iter()
            .map(|m| format!("{}:{}", m.database.as_str(), m.port().get()))
            .collect();
        postgres_mounts.sort();

        PodSummary {
            service_mounts,
            postgres_mounts,
            http_bindings,
            tcp_bindings,
            udp_bindings,
        }
    }
}

impl HttpBinding {
    pub fn summary(&self) -> String {
        format!(
            "{} -> {} {}",
            self.pod_port.get(),
            self.route.http.service.name.as_str(),
            self.route.prefix,
        )
    }
}

impl TcpUdpBinding {
    pub fn summary(&self) -> String {
        format!(
            "{} -> {}:{}",
            self.pod_port.get(),
            self.service_port.service.name().as_str(),
            self.service_port.port.get(),
        )
    }
}

impl ContainerDef {
    pub fn summary(&self) -> ContainerSummary {
        let env: BTreeMap<String, String> = self
            .env
            .iter()
            .map(|ev| (ev.name.as_str().to_owned(), ev.value.clone()))
            .collect();
        let volume_mounts: BTreeMap<String, VolumeMountSummary> = self
            .volume_mounts
            .iter()
            .map(|(path, mount)| (path.to_string_lossy().into_owned(), mount.summary()))
            .collect();
        ContainerSummary {
            image: self.image.clone(),
            command: self.command.clone(),
            args: self.args.clone(),
            env,
            volume_mounts,
            on_exit: match self.on_exit {
                None => "default",
                Some(OnExit::Restart) => "restart",
                Some(OnExit::Terminate) => "terminate",
                Some(OnExit::RestartOnFailure) => "restart_on_failure",
            },
            memory: self.memory,
            cpus: self.cpus,
            extra_caps: self.extra_caps.clone(),
            writable_rootfs: self.writable_rootfs,
            pids_limit: self.pids_limit,
            workdir: self.workdir.clone(),
            user: self.user.clone(),
            healthcheck: self.healthcheck.as_ref().map(HealthcheckDef::summary),
            stop_signal: self.stop_signal.clone(),
            stop_timeout_secs: self.stop_timeout_secs,
        }
    }
}

impl VolumeMount {
    pub fn summary(&self) -> VolumeMountSummary {
        match self {
            Self::Volume(v) => VolumeMountSummary::Volume {
                name: v.name.as_ref().map(|n| n.as_str().to_owned()),
            },
            Self::ExternalVolume(v) => VolumeMountSummary::ExternalVolume {
                name: v.name.as_str().to_owned(),
            },
        }
    }
}

/// A declared write as it is summarised: the text itself when it is UTF-8,
/// otherwise its size and digest, so a binary file from the bundle still
/// diffs when its contents change.
fn write_summary(contents: &[u8]) -> String {
    match std::str::from_utf8(contents) {
        Ok(text) => text.to_owned(),
        Err(_) => {
            use sha2::{Digest, Sha256};
            let digest = Sha256::digest(contents);
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            format!("<{} bytes, sha256:{hex}>", contents.len())
        }
    }
}

impl Volume {
    pub fn summary(&self) -> VolumeSummary {
        let def = self.def.lock();
        let writes: BTreeMap<String, String> = def
            .writes
            .iter()
            .map(|(path, content)| (path.clone(), write_summary(content)))
            .collect();
        VolumeSummary {
            readonly: def.read_only,
            tmpfs: def.tmpfs,
            owner: def.owner,
            writes,
            exported: def.exported.is_some(),
            export_description: def
                .exported
                .as_ref()
                .and_then(|opts| opts.description.clone()),
            description: def.description.clone(),
        }
    }
}

impl ExternalVolume {
    pub fn summary(&self) -> ExternalVolumeSummary {
        ExternalVolumeSummary {
            description: self.def.lock().description.clone(),
        }
    }
}

impl ExternalService {
    pub fn summary(&self) -> ExternalServiceSummary {
        ExternalServiceSummary {
            description: self.def.lock().description.clone(),
        }
    }
}

impl PostgresDatabase {
    // spec: APPS#resources
    pub fn summary(&self) -> PostgresDatabaseSummary {
        let def = self.def.lock();
        PostgresDatabaseSummary {
            min_major: def.min_major,
            connections: def.connections.into(),
            port: def.port.get(),
            extensions: def.extensions.iter().cloned().collect(),
            roles: def.roles.iter().cloned().collect(),
            description: def.description.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Diff helper
// ---------------------------------------------------------------------------

/// Returns the names of top-level fields that differ between two
/// `ResourceSummary` values. Both summaries must be of the same variant; the
/// `kind` discriminator is ignored.
pub fn diff_fields(current: &ResourceSummary, proposed: &ResourceSummary) -> Vec<String> {
    let cur = serde_json::to_value(current).unwrap_or(serde_json::Value::Null);
    let prop = serde_json::to_value(proposed).unwrap_or(serde_json::Value::Null);
    let (Some(cur), Some(prop)) = (cur.as_object(), prop.as_object()) else {
        return Vec::new();
    };
    let mut keys: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for k in cur.keys().chain(prop.keys()) {
        if k != "kind" {
            keys.insert(k.as_str());
        }
    }
    keys.into_iter()
        .filter(|k| cur.get(*k) != prop.get(*k))
        .map(String::from)
        .collect()
}

#[cfg(test)]
mod tests;
