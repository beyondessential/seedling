use std::sync::Weak;

use rhai::{CustomType, Dynamic, EvalAltResult, Map, TypeBuilder};
use serde::{Deserialize, Serialize};

use crate::runtime::barrier::runtime::is_in_action_closure;

use super::{
    Freezable, Holder, Port,
    app::AppDef,
    export::ExportOptions,
    ingress::{Ingress, check_hostname},
    resource::{Resource, ResourceId, ResourceKind, ResourceName},
};
use crate::runtime::identity::InstanceId;
pub use proxy::{
    BalanceSettings, CompressDecl, CompressSettings, DEFAULT_REDIRECT_CODE, Encoding,
    GroupedHeaderOps, HeaderName, HeaderOp, HeaderRules, HeaderSettings, LbPolicy, ProxySettings,
    REDIRECT_OWNED_HEADER, RateLimitDecl, RateLimitScope, RateLimitSettings, RedirectSegment,
    ResolvedBalance, ResolvedCompress, ResolvedRateLimit, ResolvedRouteProxy, RouteRedirect,
    default_content_types, resolve,
};

pub(crate) use proxy::{check_route_balances, redirect_code};

mod proxy;

// spec: SVC#declaration
#[derive(Debug, Default, Clone)]
pub struct ServiceDef {
    pub http: Option<HttpServiceDef>,
    /// How the proxy picks among this service's backends. Service-wide
    /// rather than HTTP-only: a balancing policy is a property of a pool of
    /// backends, and non-HTTP ingress traffic has one too.
    // spec: HTTP#balancing
    pub balance: BalanceSettings,
    /// A pod of the current action binds this service with `tcp` or `udp`.
    /// A static service's bindings are checked once its definition has
    /// evaluated, and are not recorded here.
    // spec: HTTP#http-service-traffic
    pub raw_bound: bool,
    pub exported: Option<ExportOptions>,
    // spec: BSL#descriptions
    pub description: Option<String>,
    // spec: APP#resource-canopy-types
    pub canopy_type: Option<String>,
}

/// What tells a service from the others of its app.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ServiceId {
    Named(ResourceName),
    // spec: IDN#anonymous-instances
    Anonymous(InstanceId),
}

impl ServiceId {
    pub fn named(name: &str) -> Self {
        Self::Named(ResourceName::new(name.to_owned()))
    }
}

impl std::fmt::Display for ServiceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Named(name) => f.write_str(name),
            Self::Anonymous(id) => write!(f, "anonymous service {}", id.to_hex()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Service {
    pub name: ResourceName,
    /// The one port clients connect to the service at.
    // spec: SVC#service-ports
    pub port: Port,
    pub def: Holder<ServiceDef>,
    /// Weak back-reference to the owning `AppDef` so that `ingress()` can
    /// register the created `Ingress` into `app_def.resources`.
    pub(super) app_def: Option<Weak<arc_swap::ArcSwap<AppDef>>>,
    pub frozen: bool,
    /// The identity an anonymous Service holds for its lifetime; `None` for a named one.
    // spec: IDN#anonymous-instances
    pub anon_id: Option<InstanceId>,
}

impl super::Freezable for Service {
    // spec: APP#static-resource-immutability
    fn is_frozen(&self) -> bool {
        // An anonymous service stays mutable inside the action that creates it.
        self.frozen || (self.anon_id.is_none() && is_in_action_closure())
    }
}

impl super::app::StaticResource for Service {
    const KIND: ResourceKind = ResourceKind::Service;

    fn from_resource(resource: &Resource) -> Option<&Self> {
        match resource {
            Resource::Service(s) => Some(s),
            _ => None,
        }
    }

    fn freeze(&mut self) {
        self.frozen = true;
    }
}

impl Service {
    pub fn new(name: ResourceName, port: Port) -> Self {
        Self {
            name,
            port,
            def: Default::default(),
            app_def: None,
            frozen: false,
            anon_id: None,
        }
    }

    pub fn anonymous(anon_id: InstanceId, port: Port) -> Self {
        Self {
            anon_id: Some(anon_id),
            ..Self::new(ResourceName::new(String::new()), port)
        }
    }

    pub(super) fn new_with_app(
        name: ResourceName,
        port: Port,
        app_def: Weak<arc_swap::ArcSwap<AppDef>>,
    ) -> Self {
        Self {
            app_def: Some(app_def),
            ..Self::new(name, port)
        }
    }

    pub fn id(&self) -> ServiceId {
        match self.anon_id {
            Some(id) => ServiceId::Anonymous(id),
            None => ServiceId::Named(self.name.clone()),
        }
    }

    /// Whether the script made this an HTTP service.
    // spec: HTTP#declaration
    pub fn is_http(&self) -> bool {
        self.def.lock().http.is_some()
    }
}

/// The error for a port given to `call`, which takes none. `declared` is the
/// method that declares the service.
// spec: SVC#service-ports
fn port_not_taken<T>(
    call: &str,
    declared: &str,
    service: &str,
    port: Dynamic,
) -> Result<T, Box<EvalAltResult>> {
    let name = if service.is_empty() {
        String::new()
    } else {
        format!("\"{service}\", ")
    };
    Err(format!(
        "{call} takes no port: a service has one port, which its declaration gives, as in \
         app.{declared}({name}{port})"
    )
    .into())
}

/// Why a pod cannot bind `service` with `call`, which carries raw traffic.
// spec: HTTP#http-service-traffic
pub(super) fn raw_binding_refusal(call: &str, service: &Service) -> String {
    format!(
        "cannot bind a pod to {} with {call}(): it is an HTTP service, which carries only HTTP, so \
         bind the pod to one of its routes with http(), or remove the service's http() call",
        match &service.anon_id {
            Some(_) => "an anonymous service".to_owned(),
            None => format!("service '{}'", service.name),
        }
    )
}

/// Check that what each service is declared to carry is what its pods and
/// ingresses give it, which no single call can tell while a later one may still
/// make the service an HTTP service.
// spec: HTTP#http-service-traffic
// spec: ING#termination
pub(crate) fn check_http_traffic(def: &AppDef) -> Result<(), String> {
    let mut wrong: Vec<String> = def
        .resources
        .values()
        .flat_map(|resource| match resource {
            Resource::Deployment(dep) => {
                raw_bindings_of_http(&dep.def.lock().pod.lock(), "deployment", &dep.name)
            }
            Resource::Job(job) => {
                raw_bindings_of_http(&job.def.lock().pod.lock(), "job", &job.name)
            }
            Resource::Ingress(ingress) => {
                let (service, terminates) = (&ingress.service, ingress.def.lock());
                let wrong = match (service.is_http(), terminates.http_terminate) {
                    (true, _) if terminates.dtls => Some(format!(
                        "ingress '{}' terminates DTLS for HTTP service '{}', which carries only \
                         HTTP: declare the ingress on a service that is not an HTTP service, or \
                         give it another termination",
                        ingress.name, service.name
                    )),
                    (false, Some(_)) => Some(format!(
                        "ingress '{}' terminates HTTPS for service '{}', which is not an HTTP \
                         service: call http() on the service, or terminate with Terminate.Tls, \
                         Output.Tcp",
                        ingress.name, service.name
                    )),
                    _ => None,
                };
                wrong.into_iter().collect()
            }
            _ => Vec::new(),
        })
        .collect();
    wrong.sort();
    wrong.into_iter().next().map_or(Ok(()), Err)
}

fn raw_bindings_of_http(pod: &super::pod::PodDef, kind: &str, name: &str) -> Vec<String> {
    let refused = |call, bindings: &[super::pod::TcpUdpBinding]| {
        bindings
            .iter()
            .filter(|binding| binding.service.is_http())
            .map(|binding| {
                format!(
                    "{kind} '{name}': {}",
                    raw_binding_refusal(call, &binding.service)
                )
            })
            .collect::<Vec<_>>()
    };
    let mut wrong = refused("tcp", &pod.tcp_bindings);
    wrong.extend(refused("udp", &pod.udp_bindings));
    wrong
}

impl CustomType for Service {
    fn build(mut builder: TypeBuilder<Self>) {
        builder
            .with_name("Service")
            // spec: SVC#service-ports
            .with_fn("port", |this: &mut Self| i64::from(this.port.get()))
            .with_fn(
                "port",
                |this: &mut Self, port: Dynamic| -> Result<i64, Box<EvalAltResult>> {
                    port_not_taken("service.port()", "service", &this.name, port)
                },
            )
            // spec: HTTP#declaration
            .with_fn(
                "http",
                |this: &mut Self| -> Result<HttpService, Box<EvalAltResult>> {
                    // spec: HTTP#http-service-traffic
                    if this.def.lock().raw_bound {
                        return Err("cannot make a service an HTTP service once a pod binds it \
                                    with tcp() or udp(): call http() first, and bind the pod \
                                    with http()"
                            .into());
                    }
                    this.with_http_def(|_| ())?;
                    Ok(HttpService {
                        service: this.clone(),
                    })
                },
            )
            .with_fn(
                "http",
                |this: &mut Self, port: Dynamic| -> Result<HttpService, Box<EvalAltResult>> {
                    port_not_taken("service.http()", "service", &this.name, port)
                },
            )
            // spec: HTTP#balancing
            .with_fn(
                "balance",
                |this: &mut Self, config: Map| -> Result<Service, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    this.def.lock().balance = proxy::parse_balance(config)?;
                    Ok(this.clone())
                },
            )
            // spec: SVC#export
            .with_fn(
                "exported",
                |this: &mut Self| -> Result<Service, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    if this.name.as_str().is_empty() {
                        return Err("only named services can be exported".into());
                    }
                    this.def.lock().exported = Some(ExportOptions::default());
                    Ok(this.clone())
                },
            )
            // spec: SVC#export
            .with_fn(
                "exported",
                |this: &mut Self, options: Map| -> Result<Service, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    if this.name.as_str().is_empty() {
                        return Err("only named services can be exported".into());
                    }
                    this.def.lock().exported = Some(ExportOptions::from_rhai_map(options)?);
                    Ok(this.clone())
                },
            )
            .with_fn(
                "ingress",
                |this: &mut Self,
                 hostname: &str,
                 port: i64|
                 -> Result<Ingress, Box<EvalAltResult>> {
                    declare_ingress(this, hostname, port)
                },
            )
            // spec: BSL#descriptions
            .with_fn(
                "description",
                |this: &mut Self, desc: &str| -> Result<Service, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    this.def.lock().description = Some(desc.to_owned());
                    Ok(this.clone())
                },
            )
            // spec: APP#resource-canopy-types
            .with_fn(
                "canopy_type",
                |this: &mut Self, canopy_type: Dynamic| -> Result<Service, Box<EvalAltResult>> {
                    let canopy_type = super::resource::declare_canopy_type(canopy_type)?;
                    this.ensure_unfrozen()?;
                    this.def.lock().canopy_type = Some(canopy_type);
                    Ok(this.clone())
                },
            );
    }
}

/// Register an ingress on `service`. Shared between `Service::ingress`
/// and `HttpService::ingress` so both surfaces produce the same
/// validation, identity, conflict semantics, and resource-tree side
/// effects. The `HttpService` route passes the Service it views.
// spec: ING#declaration
// spec: ING#identity-within-an-app
pub(crate) fn declare_ingress(
    service: &mut Service,
    hostname: &str,
    port: i64,
) -> Result<Ingress, Box<EvalAltResult>> {
    service.ensure_unfrozen()?;
    // An anonymous service belongs to no app, so an ingress on it could be
    // neither conflict-checked nor registered: it would be a handle nothing
    // routes to.
    // spec: ING#declaration
    if service.anon_id.is_some() {
        return Err("ingress() is not available on an anonymous service".into());
    }
    let port = Port::new(port)?;
    check_hostname(hostname)?;
    let ingress = Ingress::new(service.clone(), hostname.into(), port);
    let arc = service
        .app_def
        .as_ref()
        .and_then(Weak::upgrade)
        .ok_or_else(|| -> Box<EvalAltResult> {
            format!("internal: service '{}' has no owning app", service.name).into()
        })?;
    let id = ResourceId {
        kind: ResourceKind::Ingress,
        name: ingress.name.clone(),
    };
    // Conflict check: a prior ingress with the same (hostname, port)
    // keyed by the same resource name in this app must not be
    // overwritten. Throwing lets the script catch + handle it;
    // silently overriding would erase a previous declaration.
    if arc.load().resources.contains_key(&id) {
        return Err(format!(
            "ingress conflict: ({hostname}, {}) is already declared in this app",
            port.get()
        )
        .into());
    }
    let ingress_clone = ingress.clone();
    arc.rcu(|d| {
        let mut d = (**d).clone();
        d.resources
            .insert(id.clone(), Resource::Ingress(ingress_clone.clone()));
        d
    });
    Ok(ingress)
}

// Reference to a service a pod mounts. It's either an app's own
// `Service` (declared in the same script) or an `ExternalService` slot whose
// concrete target is supplied by the operator at runtime via
// `external_service_mappings`. Downstream consumers should normally go
// through [`BoundService::name`] and [`BoundService::is_external`] rather
// than matching the variants inline.
#[derive(Debug, Clone)]
pub enum BoundService {
    App(Service),
    External(ExternalService),
}

impl BoundService {
    pub fn name(&self) -> &ResourceName {
        match self {
            Self::App(s) => &s.name,
            Self::External(e) => &e.name,
        }
    }

    /// The port the service is reached at.
    // spec: SVC#service-ports
    pub fn port(&self) -> Port {
        match self {
            Self::App(s) => s.port,
            Self::External(e) => e.port,
        }
    }

    pub fn is_external(&self) -> bool {
        matches!(self, Self::External(_))
    }
}

impl Service {
    /// Mutate the service-wide balancing settings behind this view.
    fn with_balance<R>(
        &self,
        f: impl FnOnce(&mut BalanceSettings) -> R,
    ) -> Result<R, Box<EvalAltResult>> {
        self.ensure_unfrozen()?;
        Ok(f(&mut self.def.lock().balance))
    }

    /// Record that the service is served through `prefix`, without disturbing
    /// any settings already declared on it.
    ///
    /// Deliberately outside the frozen check that guards the setting
    /// builders: `route()` has always been callable on a service captured by
    /// an action closure, and noting that a prefix exists is not a
    /// configuration change an action should be barred from making.
    fn register_route(&self, prefix: &str) {
        self.def
            .lock()
            .http
            .get_or_insert_default()
            .routes
            .entry(prefix.to_owned())
            .or_default();
    }

    /// Whether `prefix` is declared as a redirect on this service.
    // spec: HTTP#route-redirects
    fn is_redirect(&self, prefix: &str) -> bool {
        self.def
            .lock()
            .http
            .as_ref()
            .is_some_and(|h| h.redirect(prefix).is_some())
    }

    /// Record that a pod binds `prefix`, refusing one already declared as a
    /// redirect.
    ///
    /// Outside the frozen check for the same reason [`register_route`] is:
    /// noting that a prefix is spoken for is not a configuration change.
    ///
    /// [`register_route`]: Self::register_route
    // spec: HTTP#route-redirects
    fn record_binding(&self, prefix: &str) -> Result<(), Box<EvalAltResult>> {
        let mut def = self.def.lock();
        let decl = def
            .http
            .get_or_insert_default()
            .routes
            .entry(prefix.to_owned())
            .or_default();
        match &mut decl.kind {
            RouteKind::Proxied { bound } => {
                *bound = true;
                Ok(())
            }
            RouteKind::Redirect(_) => Err(refuse_prefix_serves_both(prefix, self.name.as_str())),
        }
    }

    /// Mutate the service's `HttpServiceDef`, creating it if the app has not
    /// called `.http()` yet.
    fn with_http_def<R>(
        &self,
        f: impl FnOnce(&mut HttpServiceDef) -> R,
    ) -> Result<R, Box<EvalAltResult>> {
        self.ensure_unfrozen()?;
        Ok(f(self.def.lock().http.get_or_insert_default()))
    }
}

impl From<Service> for BoundService {
    fn from(s: Service) -> Self {
        Self::App(s)
    }
}

impl From<ExternalService> for BoundService {
    fn from(e: ExternalService) -> Self {
        Self::External(e)
    }
}

// spec: HTTP#declaration
#[derive(Debug, Default, Clone)]
pub struct HttpServiceDef {
    /// Compression for every route of this service that does not set its own.
    /// Compression is HTTP-shaped, so unlike balancing it lives here.
    pub compress: Option<CompressDecl>,
    /// The limit every route of this service that does not set its own is
    /// held to. Rate limiting is applied by the HTTP proxy, so like
    /// compression it lives here rather than on the Service.
    // spec: HTTP#rate-limiting
    pub rate_limit: Option<RateLimitDecl>,
    /// The header operations every route of this service inherits, each of
    /// which a route may override for the headers it names.
    // spec: HTTP#header-operations
    pub headers: HeaderSettings,
    /// Every URL prefix this service is served through, with what the app
    /// declared on it. An entry carrying nothing is still a route:
    /// registering the prefix is how the service knows which routes exist
    /// without having to walk the pods that bind them.
    pub routes: std::collections::BTreeMap<String, RouteDecl>,
}

/// What one declared prefix is, and what was declared on it.
#[derive(Debug, Default, Clone)]
pub struct RouteDecl {
    /// What the app declared for this prefix. A redirect is refused most of
    /// these, having nothing for them to act on, but still carries the
    /// response header operations of a response it serves.
    pub settings: ProxySettings,
    pub kind: RouteKind,
}

/// Whether a prefix is served by a pod or answered with a redirect.
///
/// One value rather than a second map keyed the same way: "a prefix is either
/// redirected or proxied" is then something the type cannot express otherwise,
/// rather than an invariant each entry point has to defend for itself. The
/// binding sits in the proxied arm for the same reason — a bound prefix
/// cannot become a redirect by construction, rather than by check.
// spec: HTTP#route-redirects
#[derive(Debug, Clone)]
pub enum RouteKind {
    /// Served by whichever pods bind the prefix. `bound` records that at
    /// least one `http(pod_port, route)` named it, which is what makes a
    /// redirect on the same prefix a contradiction rather than a preference.
    Proxied {
        bound: bool,
    },
    Redirect(RouteRedirect),
}

impl Default for RouteKind {
    fn default() -> Self {
        Self::Proxied { bound: false }
    }
}

/// The canonical spelling of a route prefix.
///
/// A trailing slash carries no meaning in a prefix — `/v1/login/` claims the
/// same requests as `/v1/login` — so it is dropped once, here, where the
/// prefix becomes a map key. Normalising at emission instead would let two
/// spellings pass the "either redirected or proxied" check as different
/// prefixes and then emit two routes claiming the same requests.
// spec: HTTP#routes
pub fn normalise_prefix(prefix: &str) -> String {
    let trimmed = prefix.trim_end_matches('/');
    if trimmed.is_empty() {
        // Every spelling of the root is the root, `//` among them: left as it
        // was written it would trim to nothing at emission and match every
        // request on the hostname.
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Refuse a prefix asked to be both redirected and proxied.
///
/// One wording for both declaration orders: the clash is the same fact
/// whichever of the two was written first.
// spec: HTTP#route-redirects
fn refuse_prefix_serves_both(prefix: &str, service: &str) -> Box<EvalAltResult> {
    format!(
        "`{prefix}` on service `{service}` is asked to be both a redirect and a prefix a pod \
         is bound to; a prefix is either redirected or proxied"
    )
    .into()
}

impl HttpServiceDef {
    /// What the app declared for one prefix, whatever serves it.
    pub fn settings(&self, prefix: &str) -> Option<&ProxySettings> {
        self.routes.get(prefix).map(|r| &r.settings)
    }

    /// The redirect declared on one prefix, if that is what it is.
    // spec: HTTP#route-redirects
    pub fn redirect(&self, prefix: &str) -> Option<&RouteRedirect> {
        match &self.routes.get(prefix)?.kind {
            RouteKind::Redirect(redirect) => Some(redirect),
            RouteKind::Proxied { .. } => None,
        }
    }

    /// Every prefix this service answers with a redirect.
    // spec: HTTP#route-redirects
    pub fn redirects(&self) -> impl Iterator<Item = (&String, &RouteRedirect)> {
        self.routes
            .iter()
            .filter_map(|(prefix, decl)| match &decl.kind {
                RouteKind::Redirect(redirect) => Some((prefix, redirect)),
                RouteKind::Proxied { .. } => None,
            })
    }
}

impl ServiceDef {
    /// The service-level view resolution works against, gathering balancing
    /// from the service and compression from its HTTP surface.
    pub fn proxy_settings(&self) -> ProxySettings {
        proxy::service_settings(self.http.as_ref(), &self.balance)
    }
}

#[derive(Debug, Clone)]
pub struct HttpService {
    pub service: Service,
}

impl CustomType for HttpService {
    fn build(mut builder: TypeBuilder<Self>) {
        builder
            .with_name("HttpService")
            // spec: HTTP#routes
            .with_fn(
                "route",
                |this: &mut Self, prefix: &str| -> Result<HttpServiceRoute, Box<EvalAltResult>> {
                    super::app::ensure_not_validating()?;
                    if prefix.is_empty() || !prefix.starts_with('/') {
                        return Err(
                            "route prefix must be a non-empty string starting with '/'".into()
                        );
                    }
                    // spec: HTTP#routes
                    // The prefix reaches the proxy's matcher, where a brace
                    // opens a placeholder and a control character has no
                    // business in a path.
                    if let Some(bad) = prefix
                        .chars()
                        .find(|c| *c == '{' || (c.is_ascii_control() && *c != '\t'))
                    {
                        return Err(format!(
                            "route prefix must not contain {}",
                            if bad == '{' {
                                "'{'".to_owned()
                            } else {
                                format!("the control character U+{:04X}", bad as u32)
                            }
                        )
                        .into());
                    }
                    // Canonical from here on: every map key, clash check and
                    // matcher downstream reads this spelling, so they agree on
                    // what one prefix is.
                    let prefix = normalise_prefix(prefix);
                    this.service.register_route(&prefix);
                    Ok(HttpServiceRoute {
                        http: this.clone(),
                        prefix,
                    })
                },
            )
            // spec: HTTP#declaration
            .with_fn("port", |this: &mut Self| i64::from(this.service.port.get()))
            .with_fn(
                "port",
                |this: &mut Self, port: Dynamic| -> Result<i64, Box<EvalAltResult>> {
                    port_not_taken("httpService.port()", "service", &this.service.name, port)
                },
            )
            // spec: HTTP#compression
            .with_fn(
                "compress",
                |this: &mut Self, enabled: bool| -> Result<Self, Box<EvalAltResult>> {
                    let decl = compress_decl(enabled);
                    this.service.with_http_def(|d| d.compress = Some(decl))?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#compression
            .with_fn(
                "compress",
                |this: &mut Self, config: Map| -> Result<Self, Box<EvalAltResult>> {
                    let settings = proxy::parse_compress(config)?;
                    this.service
                        .with_http_def(|d| d.compress = Some(CompressDecl::Enabled(settings)))?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#balancing
            // A pass-through to the backing Service, so that declaring the
            // policy mid-chain reads naturally without balancing becoming an
            // HTTP-only concept.
            .with_fn(
                "balance",
                |this: &mut Self, config: Map| -> Result<Self, Box<EvalAltResult>> {
                    let settings = proxy::parse_balance(config)?;
                    this.service.with_balance(|b| *b = settings)?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#rate-limiting
            .with_fn(
                "rate_limit",
                |this: &mut Self, config: Map| -> Result<Self, Box<EvalAltResult>> {
                    let settings = proxy::parse_rate_limit(config)?;
                    this.service
                        .with_http_def(|d| d.rate_limit = Some(RateLimitDecl::Enabled(settings)))?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#rate-limiting
            .with_fn(
                "rate_limit",
                |this: &mut Self, enabled: bool| -> Result<Self, Box<EvalAltResult>> {
                    let decl = rate_limit_decl(enabled)?;
                    this.service.with_http_def(|d| d.rate_limit = Some(decl))?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#header-operations
            .with_fn(
                "headers",
                |this: &mut Self, config: Map| -> Result<Self, Box<EvalAltResult>> {
                    let settings = proxy::parse_headers(config)?;
                    this.service
                        .with_http_def(|d| d.headers.layer_over(settings))?;
                    Ok(this.clone())
                },
            )
            // spec: ING#declaration
            // Pass-through to the underlying Service: declaring an
            // ingress on `svc.http()` is just a chaining-friendly way
            // of declaring it on `svc`. The resulting Ingress is bound
            // to the Service, not to the HttpService — HttpService is
            // a per-call view, not a separate resource.
            .with_fn(
                "ingress",
                |this: &mut Self,
                 hostname: &str,
                 port: i64|
                 -> Result<Ingress, Box<EvalAltResult>> {
                    declare_ingress(&mut this.service, hostname, port)
                },
            );
    }
}

impl HttpService {
    /// The `/` route this service is served through when a pod binds the
    /// service itself rather than one of its prefixes.
    pub(super) fn root_route(self) -> HttpServiceRoute {
        self.service.register_route("/");
        HttpServiceRoute {
            http: self,
            prefix: "/".into(),
        }
    }
}

// spec: HTTP#routes
#[derive(Debug, Clone)]
pub struct HttpServiceRoute {
    pub http: HttpService,
    pub prefix: String,
}

impl CustomType for HttpServiceRoute {
    fn build(mut builder: TypeBuilder<Self>) {
        builder
            .with_name("HttpServiceRoute")
            // spec: HTTP#compression
            .with_fn(
                "compress",
                |this: &mut Self, enabled: bool| -> Result<Self, Box<EvalAltResult>> {
                    let decl = compress_decl(enabled);
                    this.with_route_settings(Some("compress"), |s| s.compress = Some(decl))?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#compression
            .with_fn(
                "compress",
                |this: &mut Self, config: Map| -> Result<Self, Box<EvalAltResult>> {
                    let settings = proxy::parse_compress(config)?;
                    this.with_route_settings(Some("compress"), |s| {
                        s.compress = Some(CompressDecl::Enabled(settings))
                    })?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#balancing
            .with_fn(
                "balance",
                |this: &mut Self, config: Map| -> Result<Self, Box<EvalAltResult>> {
                    let settings = proxy::parse_balance(config)?;
                    this.with_route_settings(Some("balance"), |s| s.balance = settings)?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#rate-limiting
            .with_fn(
                "rate_limit",
                |this: &mut Self, config: Map| -> Result<Self, Box<EvalAltResult>> {
                    let settings = proxy::parse_rate_limit(config)?;
                    this.with_route_settings(Some("rate_limit"), |s| {
                        s.rate_limit = Some(RateLimitDecl::Enabled(settings))
                    })?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#rate-limiting
            .with_fn(
                "rate_limit",
                |this: &mut Self, enabled: bool| -> Result<Self, Box<EvalAltResult>> {
                    let decl = rate_limit_decl(enabled)?;
                    this.with_route_settings(Some("rate_limit"), |s| s.rate_limit = Some(decl))?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#header-operations
            .with_fn(
                "headers",
                |this: &mut Self, config: Map| -> Result<Self, Box<EvalAltResult>> {
                    let settings = proxy::parse_headers(config)?;
                    // spec: HTTP#route-redirects
                    // A redirect sends no request onward, and computes the one
                    // response header an operation here could displace.
                    if this.http.service.is_redirect(&this.prefix) {
                        if !settings.request.is_empty() {
                            return Err(proxy::refuse_request_headers_on_redirect(&this.prefix));
                        }
                        if settings.response.names(REDIRECT_OWNED_HEADER) {
                            return Err(proxy::refuse_location_on_redirect(&this.prefix));
                        }
                    }
                    this.with_route_settings(None, |s| s.headers.layer_over(settings))?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#route-redirects
            .with_fn(
                "redirect",
                |this: &mut Self, to: &str| -> Result<Self, Box<EvalAltResult>> {
                    let redirect = proxy::parse_redirect_positional(to, None)?;
                    this.declare_redirect(redirect)?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#route-redirects
            .with_fn(
                "redirect",
                |this: &mut Self, to: &str, code: i64| -> Result<Self, Box<EvalAltResult>> {
                    let redirect = proxy::parse_redirect_positional(to, Some(code))?;
                    this.declare_redirect(redirect)?;
                    Ok(this.clone())
                },
            )
            // spec: HTTP#route-redirects
            .with_fn(
                "redirect",
                |this: &mut Self, config: Map| -> Result<Self, Box<EvalAltResult>> {
                    let redirect = proxy::parse_redirect_map(config)?;
                    this.declare_redirect(redirect)?;
                    Ok(this.clone())
                },
            );
    }
}

/// `rate_limit(false)` switches limiting off. `rate_limit(true)` has nothing to
/// mean — there is no default limit to enable — so it is refused rather than
/// silently doing nothing.
// spec: HTTP#rate-limiting
fn rate_limit_decl(enabled: bool) -> Result<RateLimitDecl, Box<EvalAltResult>> {
    if enabled {
        return Err(
            "rate_limit(true) is not valid: a rate limit has no default, \
             so it must be declared as a map with `max_events` and `window`"
                .into(),
        );
    }
    Ok(RateLimitDecl::Disabled)
}

/// `compress(true)` means the defaults, which is an enabled declaration that
/// names no fields; `compress(false)` switches it off.
fn compress_decl(enabled: bool) -> CompressDecl {
    if enabled {
        CompressDecl::Enabled(CompressSettings::default())
    } else {
        CompressDecl::Disabled
    }
}

impl HttpServiceRoute {
    /// Record that a pod binds this route's prefix.
    // spec: HTTP#route-redirects
    pub(super) fn record_binding(&self) -> Result<(), Box<EvalAltResult>> {
        self.http.service.record_binding(&self.prefix)
    }

    /// Record a redirect on this route, refusing the prefixes and the
    /// neighbouring settings a redirect cannot live alongside.
    ///
    /// A second `redirect()` replaces the first: the route is still a
    /// redirect either way, so there is nothing for the two to contradict
    /// each other about.
    // spec: HTTP#route-redirects
    fn declare_redirect(&mut self, redirect: RouteRedirect) -> Result<(), Box<EvalAltResult>> {
        if self.prefix == "/" {
            return Err(
                "a redirect on `/` answers for the whole hostname, which is a site \
                 ingress redirect attachment for an operator to make rather than an app"
                    .into(),
            );
        }

        let prefix = self.prefix.clone();
        let service = self.http.service.name.to_string();
        self.http.service.with_http_def(|d| {
            let decl = d.routes.entry(prefix.clone()).or_default();
            if let RouteKind::Proxied { bound: true } = decl.kind {
                return Err(refuse_prefix_serves_both(&prefix, &service));
            }
            // The one enumeration of what a redirect leaves nothing to act
            // on, for the declaration order that wrote the setting first.
            // `with_route_settings` refuses the other order.
            proxy::refuse_settings_for_redirect(&prefix, &decl.settings)?;
            decl.kind = RouteKind::Redirect(redirect);
            Ok(())
        })?
    }

    /// Apply a route-level setting, refusing it on a route that is a redirect.
    ///
    /// Every route setting goes through here, so `setting` naming one is what
    /// refuses it: a setting added later cannot reach a redirect route without
    /// its author having decided which it is. `None` is for the settings a
    /// redirect does carry — header operations, which a response it serves can
    /// bear — and those check themselves for what a redirect cannot take.
    // spec: HTTP#route-redirects
    fn with_route_settings<R>(
        &mut self,
        setting: Option<&str>,
        f: impl FnOnce(&mut ProxySettings) -> R,
    ) -> Result<R, Box<EvalAltResult>> {
        let prefix = self.prefix.clone();
        self.http.service.with_http_def(|d| {
            let decl = d.routes.entry(prefix.clone()).or_default();
            if let (RouteKind::Redirect(_), Some(setting)) = (&decl.kind, setting) {
                return Err(proxy::refuse_on_redirect(&prefix, setting));
            }
            Ok(f(&mut decl.settings))
        })?
    }
}

// spec: SVC#external-services
#[derive(Debug, Default, Clone)]
pub struct ExternalServiceDef {
    // spec: BSL#descriptions
    pub description: Option<String>,
    // spec: APP#resource-canopy-types
    pub canopy_type: Option<String>,
}

// spec: SVC#external-services
#[derive(Debug, Clone)]
pub struct ExternalService {
    pub name: ResourceName,
    /// The port the app connects to.
    // spec: SVC#external-services
    pub port: Port,
    pub def: Holder<ExternalServiceDef>,
    pub frozen: bool,
}

impl super::Freezable for ExternalService {
    // spec: APP#static-resource-immutability
    fn is_frozen(&self) -> bool {
        // An external service has no anonymous form, so every one is static
        // and immutable inside an action closure.
        self.frozen || is_in_action_closure()
    }
}

impl super::app::StaticResource for ExternalService {
    const KIND: ResourceKind = ResourceKind::ExternalService;

    fn from_resource(resource: &Resource) -> Option<&Self> {
        match resource {
            Resource::ExternalService(s) => Some(s),
            _ => None,
        }
    }

    fn freeze(&mut self) {
        self.frozen = true;
    }
}

impl CustomType for ExternalService {
    fn build(mut builder: TypeBuilder<Self>) {
        builder
            .with_name("ExternalService")
            // spec: SVC#external-services
            .with_fn("port", |this: &mut Self| i64::from(this.port.get()))
            .with_fn(
                "port",
                |this: &mut Self, port: Dynamic| -> Result<i64, Box<EvalAltResult>> {
                    port_not_taken(
                        "externalService.port()",
                        "external_service",
                        &this.name,
                        port,
                    )
                },
            )
            // spec: BSL#descriptions
            .with_fn(
                "description",
                |this: &mut Self, desc: &str| -> Result<Self, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    this.def.lock().description = Some(desc.to_owned());
                    Ok(this.clone())
                },
            )
            // spec: APP#resource-canopy-types
            .with_fn(
                "canopy_type",
                |this: &mut Self, canopy_type: Dynamic| -> Result<Self, Box<EvalAltResult>> {
                    let canopy_type = super::resource::declare_canopy_type(canopy_type)?;
                    this.ensure_unfrozen()?;
                    this.def.lock().canopy_type = Some(canopy_type);
                    Ok(this.clone())
                },
            );
    }
}
