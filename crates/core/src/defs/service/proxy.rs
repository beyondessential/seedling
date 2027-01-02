//! Compression and balancing settings declared on an HTTP Service and on its
//! individual routes.
//!
//! Declared settings keep every field optional so that resolution can tell
//! "the app asked for this value" from "the app said nothing", which is what
//! [`HTTP#resolution`] needs to fall back field by
//! field. Resolved settings have no optionality left except compression being
//! switched off entirely.

use std::{cmp::Ordering, collections::BTreeMap};

use rhai::{Dynamic, EvalAltResult, Map};

use crate::defs::{duration::Duration, take::take_duration};

/// Caddy's own defaults, read from the source of the pinned proxy image so the
/// emitter can leave a field out whenever it still holds its default.
pub const DEFAULT_MINIMUM_LENGTH: u64 = 512;

/// Bounds on a declared rate limit.
///
/// Sanity ceilings, not tuning. The proxy holds a ring of `max_events`
/// timestamps per distinct client and reclaims it once that client's newest
/// request has aged past the window, so a declaration sets both how large each
/// ring is and how long it survives — in a process every app on the host
/// shares. Reclamation itself is automatic: the pinned module sweeps every
/// minute by default, with the sweeper started unconditionally, so nothing
/// needs to be emitted to switch it on.
///
/// The floor is a plausibility bound like the rest: a window is emitted as
/// whole nanoseconds and only rounds away below about half a nanosecond, far
/// under anything here.
pub const MIN_WINDOW: Duration = Duration::from_millis(1);
pub const MAX_WINDOW: Duration = Duration::from_secs(3_600);
pub const MAX_MAX_EVENTS: u64 = 1_000;

/// Bounds on one direction of one header declaration.
///
/// Sanity ceilings like the rate-limit ones above: a declaration far outside
/// anything an app could mean is refused where the error still names the
/// script that wrote it, rather than being copied onto every inheriting route
/// and into the configuration of a proxy every app on the host shares.
///
/// They bound a declaration and not the result of resolving one. A service and
/// a route each naming different headers exceed them between them, and that is
/// deliberate: resolution runs outside script evaluation, where a throw could
/// no longer name the line that caused it.
pub const MAX_HEADER_OPS: usize = 64;
pub const MAX_HEADER_NAME_CHARS: usize = 256;
pub const MAX_HEADER_VALUES_PER_OP: usize = 16;
pub const MAX_HEADER_VALUE_CHARS: usize = 4_096;
pub const DEFAULT_TRY_DURATION_SECS: f64 = 5.0;
pub const DEFAULT_INTERVAL_SECS: f64 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Encoding {
    Zstd,
    Gzip,
}

impl Encoding {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Zstd => "zstd",
            Self::Gzip => "gzip",
        }
    }

    fn parse(s: &str) -> Result<Self, Box<EvalAltResult>> {
        match s {
            "zstd" => Ok(Self::Zstd),
            "gzip" => Ok(Self::Gzip),
            other => Err(format!(
                "compress `encodings` entries must be \"zstd\" or \"gzip\"; got '{other}'"
            )
            .into()),
        }
    }
}

/// zstd first, gzip second: the order Caddy itself prefers.
pub fn default_encodings() -> Vec<Encoding> {
    vec![Encoding::Zstd, Encoding::Gzip]
}

/// The proxy's own default matcher: markup, stylesheets, scripts, JSON and
/// other structured text, SVG, icons and fonts. Held here so the resolved
/// settings can be reported in full, while the emitter leaves the matcher out
/// whenever the app has not replaced this set.
pub fn default_content_types() -> Vec<String> {
    [
        "application/atom+xml*",
        "application/eot*",
        "application/font*",
        "application/geo+json*",
        "application/graphql+json*",
        "application/graphql-response+json*",
        "application/javascript*",
        "application/json*",
        "application/ld+json*",
        "application/manifest+json*",
        "application/opentype*",
        "application/otf*",
        "application/rss+xml*",
        "application/truetype*",
        "application/ttf*",
        "application/vnd.api+json*",
        "application/vnd.ms-fontobject*",
        "application/wasm*",
        "application/x-httpd-cgi*",
        "application/x-javascript*",
        "application/x-opentype*",
        "application/x-otf*",
        "application/x-perl*",
        "application/x-protobuf*",
        "application/x-ttf*",
        "application/xhtml+xml*",
        "application/xml*",
        "font/ttf*",
        "font/otf*",
        "image/svg+xml*",
        "image/vnd.microsoft.icon*",
        "image/x-icon*",
        "multipart/bag*",
        "multipart/mixed*",
        "text/*",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LbPolicy {
    RoundRobin,
    LeastConn,
    Random,
    First,
}

impl LbPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RoundRobin => "round_robin",
            Self::LeastConn => "least_conn",
            Self::Random => "random",
            Self::First => "first",
        }
    }

    fn parse(s: &str) -> Result<Self, Box<EvalAltResult>> {
        match s {
            "round_robin" => Ok(Self::RoundRobin),
            "least_conn" => Ok(Self::LeastConn),
            "random" => Ok(Self::Random),
            "first" => Ok(Self::First),
            other => Err(format!(
                "balance `policy` must be one of \"round_robin\", \"least_conn\", \
                 \"random\", \"first\"; got '{other}'"
            )
            .into()),
        }
    }
}

/// Compression fields the app named. A field left `None` is one the app did
/// not mention at this level, not one it set to a default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompressSettings {
    pub encodings: Option<Vec<Encoding>>,
    pub minimum_length: Option<u64>,
    pub content_types: Option<Vec<String>>,
}

/// Compression is tri-state at each level: unmentioned, switched off, or
/// switched on carrying whichever fields were named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompressDecl {
    Disabled,
    Enabled(CompressSettings),
}

/// A declared rate limit. Both fields are required, so neither is optional:
/// a limit means nothing without a count and a window to count over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateLimitSettings {
    pub max_events: u64,
    pub window_secs: f64,
}

/// Rate limiting is tri-state at each level: unmentioned, switched off, or
/// switched on carrying the limit. Unlike compression it has no default, so
/// "unmentioned everywhere" means no limiting rather than a default limit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RateLimitDecl {
    Disabled,
    Enabled(RateLimitSettings),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BalanceSettings {
    pub policy: Option<LbPolicy>,
    pub try_duration_secs: Option<f64>,
    pub interval_secs: Option<f64>,
}

/// What one level (a service, or one of its routes) declared.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProxySettings {
    pub compress: Option<CompressDecl>,
    pub balance: BalanceSettings,
    pub rate_limit: Option<RateLimitDecl>,
    /// Header operations declared at this level. Empty is the whole of "this
    /// level said nothing", so there is no optionality to carry: resolution
    /// layers one map over the other rather than picking between them.
    pub headers: HeaderSettings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCompress {
    pub encodings: Vec<Encoding>,
    pub minimum_length: u64,
    /// `None` means the proxy's own default set of text-like content types,
    /// which the emitter expresses by leaving the matcher out.
    pub content_types: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedBalance {
    pub policy: LbPolicy,
    pub try_duration_secs: f64,
    pub interval_secs: f64,
}

impl ResolvedBalance {
    /// Retrying with no pause between attempts: the proxy would spin whenever
    /// every backend is unreachable. Each level's own declaration is checked
    /// when parsed, which cannot see a zero interval at one level meeting a
    /// non-zero try duration at the other, so a definition holding this on
    /// any route is refused once it has evaluated.
    pub fn spins(&self) -> bool {
        self.interval_secs == 0.0 && self.try_duration_secs > 0.0
    }
}

/// Refuse a definition in which a route of an HTTP service resolves to a zero
/// `interval` with a non-zero `try_duration`. Checked once the definition has
/// evaluated, because a later call can change either value.
// spec: HTTP#balancing
pub(crate) fn check_route_balances(def: &crate::defs::app::AppDef) -> Result<(), String> {
    use crate::defs::resource::Resource;

    for resource in def.resources.values() {
        let Resource::Service(service) = resource else {
            continue;
        };
        let def = service.def.lock();
        let Some(http) = &def.http else { continue };
        let service_level = def.proxy_settings();
        let name = &service.name;

        let mut prefixes: Vec<&str> = http.routes.keys().map(String::as_str).collect();
        if !http.routes.contains_key("/") {
            prefixes.push("/");
        }
        for prefix in prefixes {
            if resolve(&service_level, http.settings(prefix))
                .balance
                .spins()
            {
                return Err(format!(
                    "route `{prefix}` of service '{name}' resolves to a balance `interval` of zero \
                     with a non-zero `try_duration`, which retries without pause; give the \
                     route or the service an `interval` above zero, or a `try_duration` of zero"
                ));
            }
        }
    }
    Ok(())
}

/// The settings actually in force on one route. `compress` is `None` when
/// compression is off for that route, `rate_limit` when the route is not
/// rate limited.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedRouteProxy {
    pub compress: Option<ResolvedCompress>,
    pub balance: ResolvedBalance,
    pub rate_limit: Option<ResolvedRateLimit>,
    pub headers: HeaderSettings,
}

/// Which level declared the limit in force.
///
/// This decides the budget's identity, not just its provenance: a limit
/// declared on the service is one budget shared by every route inheriting it,
/// where the same settings declared on a route are that route's own budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimitScope {
    Service,
    Route,
}

/// The limit in force on a route, and the level that declared it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedRateLimit {
    pub settings: RateLimitSettings,
    pub scope: RateLimitScope,
}

// ---------------------------------------------------------------------------
// Header manipulation
// ---------------------------------------------------------------------------

/// A header field name.
///
/// Holds the name as the app spelled it, so `app.describe` reads back what was
/// written, but compares and orders case-insensitively because HTTP field
/// names are. Keeping that in the type is what stops a route's
/// `cache-control` from being treated as a different header than a service's
/// `Cache-Control` and silently failing to override it.
// spec: HTTP#header-operations
#[derive(Debug, Clone)]
pub struct HeaderName(String);

impl HeaderName {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn folded(&self) -> impl Iterator<Item = u8> + '_ {
        self.0.bytes().map(|b| b.to_ascii_lowercase())
    }

    pub fn parse(name: &str) -> Result<Self, Box<EvalAltResult>> {
        if name.is_empty() {
            return Err("a header name must not be empty".into());
        }
        if name.chars().count() > MAX_HEADER_NAME_CHARS {
            return Err(format!(
                "a header name must be at most {MAX_HEADER_NAME_CHARS} characters, got {}",
                name.chars().count()
            )
            .into());
        }
        // RFC 9110 token characters. A name outside them cannot go on the wire
        // at all, so it is refused where the error still names the script that
        // wrote it rather than emitted for the proxy to reject at load.
        if let Some(c) = name.chars().find(|c| !is_tchar(*c)) {
            return Err(format!(
                "header name `{name}` contains '{c}', which is not valid in an HTTP field name"
            )
            .into());
        }
        // `*` is a token character, so the check above lets it through, but a
        // proxy reads it in a removal as a wildcard: `*` alone would discard
        // every header on the message, including the ones `proxy_owned`
        // refuses by name. A declaration naming one header must not be able to
        // reach every header.
        if name.contains('*') {
            return Err(format!(
                "header name `{name}` contains '*'; header names are matched exactly \
                 and there is no wildcard form"
            )
            .into());
        }
        if let Some(what) = proxy_owned(name) {
            return Err(format!(
                "`{name}` describes {what} rather than the message, and belongs to the proxy, \
                 which holds the connection to the client and the connection to the pod as two \
                 separate things; it cannot be set by an app"
            )
            .into());
        }
        Ok(Self(name.to_owned()))
    }
}

/// The headers an app must not touch, and what each describes.
///
/// Setting one corrupts the exchange rather than shaping it. Keep-alive, the
/// one an app would otherwise legitimately reach for, is served without being
/// asked for — see `PRX#persistent-connections`.
fn proxy_owned(name: &str) -> Option<&'static str> {
    const CONNECTION: &[&str] = &[
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ];
    if CONNECTION.iter().any(|c| name.eq_ignore_ascii_case(c)) {
        return Some("the connection itself");
    }
    if name.eq_ignore_ascii_case("content-length") {
        return Some("the message's framing");
    }
    // The headers handler sits outermost in the chain with its response
    // operations deferred, so they run after `encode` has compressed the body
    // and named the encoding. A route renaming or removing it would ship a
    // compressed body advertised as something no client can decode. Which
    // encoding is applied is chosen through `compress`, not here.
    if name.eq_ignore_ascii_case("content-encoding") {
        return Some("the encoding the proxy applied");
    }
    None
}

fn is_tchar(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

impl PartialEq for HeaderName {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }
}

impl Eq for HeaderName {}

impl PartialOrd for HeaderName {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeaderName {
    fn cmp(&self, other: &Self) -> Ordering {
        self.folded().cmp(other.folded())
    }
}

/// What happens to one header.
///
/// A name carries exactly one of these per direction once resolved, which is
/// why declaring a second for the same name is refused rather than resolved by
/// some order of application.
// spec: HTTP#header-operations
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderOp {
    /// Set the header to these values, discarding whatever the message carried.
    Replace(Vec<String>),
    /// Add these values, keeping whatever the message carried.
    Add(Vec<String>),
    /// Discard the header entirely.
    Remove,
}

/// The operations declared in one direction, keyed by header name.
///
/// The map is private because [`HeaderName`] compares case-insensitively over
/// a spelling that is still read back: `BTreeMap::insert` keeps the key
/// already present, so inserting `cache-control` over `Cache-Control` would
/// report the displaced spelling against the winning operation. [`set`] is the
/// only way in, so that trap lives in one place rather than at each call site.
///
/// [`set`]: HeaderRules::set
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeaderRules(BTreeMap<HeaderName, HeaderOp>);

impl HeaderRules {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&HeaderName, &HeaderOp)> {
        self.0.iter()
    }

    /// Whether an operation is declared for this header, compared without
    /// regard to case as header names are everywhere else here.
    pub fn names(&self, name: &str) -> bool {
        self.0.keys().any(|n| n.as_str().eq_ignore_ascii_case(name))
    }

    /// Drop any operation on this header.
    ///
    /// For a header a route computes for itself: an operation the route
    /// declared on one is refused, but an operation it inherited from the
    /// service is ignored rather than refused, and ignoring it means taking
    /// it back out here.
    // spec: HTTP#route-redirects
    pub fn without(mut self, name: &str) -> Self {
        self.0.retain(|n, _| !n.as_str().eq_ignore_ascii_case(name));
        self
    }

    /// Give `name` this operation, replacing any it already had.
    ///
    /// Removes before inserting so the name keeps the spelling that came with
    /// the winning operation rather than the one it displaced.
    pub fn set(&mut self, name: HeaderName, op: HeaderOp) {
        self.0.remove(&name);
        self.0.insert(name, op);
    }

    /// Give `name` this operation, refusing a name that already has one.
    ///
    /// A name takes one operation per direction. Two contradict each other and
    /// resolution has no order to settle them by, so the declaration is
    /// refused rather than one of them silently winning.
    // spec: HTTP#header-operations
    fn set_unique(
        &mut self,
        name: HeaderName,
        op: HeaderOp,
        direction: &str,
    ) -> Result<(), Box<EvalAltResult>> {
        if self.0.contains_key(&name) {
            return Err(format!(
                "headers `{direction}` gives `{}` more than one operation; \
                 a header takes one operation per direction, and names are \
                 compared without regard to case",
                name.as_str()
            )
            .into());
        }
        // Checked here rather than once the direction is parsed, so an
        // oversized declaration is refused before the rest of it is built.
        if self.0.len() >= MAX_HEADER_OPS {
            return Err(format!(
                "headers `{direction}` declares more than the {MAX_HEADER_OPS} operations \
                 a direction may carry"
            )
            .into());
        }
        self.0.insert(name, op);
        Ok(())
    }

    /// The operations grouped by which one they are, which is how both the
    /// proxy and `app.describe` take them.
    ///
    /// One body for both: a header reported under one operation and emitted
    /// under another would make the description a description of something
    /// else. Each name appears in exactly one group, because resolution leaves
    /// it carrying exactly one operation.
    ///
    /// Consuming, so the names and values are moved rather than copied: both
    /// callers own the rules by this point, and this runs for every route on
    /// every reconciliation tick.
    pub fn into_grouped(self) -> GroupedHeaderOps {
        let mut out = GroupedHeaderOps::default();
        for (name, op) in self.0 {
            let name = name.0;
            match op {
                HeaderOp::Replace(values) => {
                    out.replace.insert(name, values);
                }
                HeaderOp::Add(values) => {
                    out.add.insert(name, values);
                }
                HeaderOp::Remove => out.remove.push(name),
            }
        }
        out
    }
}

/// [`HeaderRules`] grouped by operation.
///
/// Names keep the spelling the app used. `replace` and `add` are keyed by that
/// spelling and so order by it, where `remove` keeps the case-insensitive
/// order the rules themselves are keyed in; the two are not in step with each
/// other, and neither is load-bearing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupedHeaderOps {
    pub replace: BTreeMap<String, Vec<String>>,
    pub add: BTreeMap<String, Vec<String>>,
    pub remove: Vec<String>,
}

/// Header operations at one level, in both directions.
// spec: HTTP#header-operations
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeaderSettings {
    pub request: HeaderRules,
    pub response: HeaderRules,
}

impl HeaderSettings {
    /// Lay `later` over these, by header name.
    ///
    /// What a second `headers()` call on one service or route does. Assigning
    /// instead would discard everything the first call declared, which for a
    /// map-shaped surface reads as a collection being added to rather than
    /// replaced. Per name, the later call wins — the same rule that settles a
    /// route against its service.
    // spec: HTTP#header-operations
    pub fn layer_over(&mut self, later: HeaderSettings) {
        self.request = layer_headers(&self.request, &later.request);
        self.response = layer_headers(&self.response, &later.response);
    }
}

impl Default for ResolvedRouteProxy {
    fn default() -> Self {
        resolve(&ProxySettings::default(), None)
    }
}

/// The service-level view resolution works against, gathered from the two
/// places a service keeps them: compression and rate limiting on its HTTP
/// surface, balancing on the service itself.
///
/// One body, so a setting added here reaches every kind of service that has
/// one rather than only the kind whose method was edited.
pub fn service_settings(
    http: Option<&crate::defs::service::HttpServiceDef>,
    balance: &BalanceSettings,
) -> ProxySettings {
    ProxySettings {
        compress: http.and_then(|h| h.compress.clone()),
        balance: balance.clone(),
        rate_limit: http.and_then(|h| h.rate_limit),
        headers: http.map(|h| h.headers.clone()).unwrap_or_default(),
    }
}

// spec: HTTP#resolution
/// Resolve one route's settings.
///
/// Compression and balancing resolve field by field: each is taken from the
/// route if the route named it, otherwise from the service if the service
/// named it, otherwise from the field's default. Rate limiting resolves as a
/// whole unit and has no default — see [`resolve_rate_limit`].
///
/// Passing `None` for `route` resolves the service's own values. That is not
/// what the synthesised `/` route takes: a service may declare settings for
/// `/` without a pod bound to it yet, so its caller resolves against the
/// declared `/` route where there is one.
pub fn resolve(service: &ProxySettings, route: Option<&ProxySettings>) -> ResolvedRouteProxy {
    let route_balance = route.map(|r| &r.balance);
    let route_compress = route.and_then(|r| r.compress.as_ref());
    let route_rate_limit = route.and_then(|r| r.rate_limit.as_ref());

    ResolvedRouteProxy {
        compress: resolve_compress(service.compress.as_ref(), route_compress),
        balance: resolve_balance(&service.balance, route_balance),
        rate_limit: resolve_rate_limit(service.rate_limit.as_ref(), route_rate_limit),
        headers: resolve_headers(&service.headers, route.map(|r| &r.headers)),
    }
}

/// Header operations resolve per name, independently within each direction: a
/// header the route names takes the route's operation, and one only the
/// service names takes the service's. A route therefore adds to the headers
/// the service declared and overrides only those it names, without restating
/// the rest.
///
/// Each name ends up carrying exactly one operation, which is what makes the
/// order operations are applied in unobservable.
fn resolve_headers(service: &HeaderSettings, route: Option<&HeaderSettings>) -> HeaderSettings {
    let Some(route) = route else {
        return service.clone();
    };
    HeaderSettings {
        request: layer_headers(&service.request, &route.request),
        response: layer_headers(&service.response, &route.response),
    }
}

fn layer_headers(service: &HeaderRules, route: &HeaderRules) -> HeaderRules {
    let mut out = service.clone();
    for (name, op) in route.iter() {
        out.set(name.clone(), op.clone());
    }
    out
}

/// Rate limiting resolves as a whole rather than field by field: a route
/// declaring a limit replaces the service's outright, rather than merging with
/// it, because a count and a window only mean anything together. A route that
/// switched limiting off is not limited even where the service declared one.
fn resolve_rate_limit(
    service: Option<&RateLimitDecl>,
    route: Option<&RateLimitDecl>,
) -> Option<ResolvedRateLimit> {
    match (route, service) {
        (Some(RateLimitDecl::Enabled(s)), _) => Some(ResolvedRateLimit {
            settings: *s,
            scope: RateLimitScope::Route,
        }),
        (Some(RateLimitDecl::Disabled), _) => None,
        (None, Some(RateLimitDecl::Enabled(s))) => Some(ResolvedRateLimit {
            settings: *s,
            scope: RateLimitScope::Service,
        }),
        (None, Some(RateLimitDecl::Disabled) | None) => None,
    }
}

fn resolve_compress(
    service: Option<&CompressDecl>,
    route: Option<&CompressDecl>,
) -> Option<ResolvedCompress> {
    // The nearest level that mentioned compression at all decides whether it
    // happens; absent any mention it happens, which is what makes compression
    // the default rather than something every app must opt into.
    let enabled = match route.or(service) {
        Some(CompressDecl::Disabled) => false,
        Some(CompressDecl::Enabled(_)) | None => true,
    };
    if !enabled {
        return None;
    }

    // A level that switched compression off contributes no field values, so
    // an enabling route over a disabling service falls back to the defaults.
    let named = |decl: Option<&CompressDecl>| match decl {
        Some(CompressDecl::Enabled(s)) => Some(s.clone()),
        _ => None,
    };
    let route = named(route);
    let service = named(service);

    Some(ResolvedCompress {
        encodings: route
            .as_ref()
            .and_then(|s| s.encodings.clone())
            .or_else(|| service.as_ref().and_then(|s| s.encodings.clone()))
            .unwrap_or_else(default_encodings),
        minimum_length: route
            .as_ref()
            .and_then(|s| s.minimum_length)
            .or_else(|| service.as_ref().and_then(|s| s.minimum_length))
            .unwrap_or(DEFAULT_MINIMUM_LENGTH),
        content_types: route
            .as_ref()
            .and_then(|s| s.content_types.clone())
            .or_else(|| service.as_ref().and_then(|s| s.content_types.clone())),
    })
}

fn resolve_balance(service: &BalanceSettings, route: Option<&BalanceSettings>) -> ResolvedBalance {
    let policy = route
        .and_then(|r| r.policy)
        .or(service.policy)
        .unwrap_or(LbPolicy::RoundRobin);
    let try_duration_secs = route
        .and_then(|r| r.try_duration_secs)
        .or(service.try_duration_secs)
        .unwrap_or(DEFAULT_TRY_DURATION_SECS);
    let interval_secs = route
        .and_then(|r| r.interval_secs)
        .or(service.interval_secs)
        .unwrap_or(DEFAULT_INTERVAL_SECS);

    ResolvedBalance {
        policy,
        try_duration_secs,
        interval_secs,
    }
}

// ---------------------------------------------------------------------------
// BSL map parsing
// ---------------------------------------------------------------------------

// spec: HTTP#compression
pub(super) fn parse_compress(mut map: Map) -> Result<CompressSettings, Box<EvalAltResult>> {
    let encodings = match map.remove("encodings") {
        None => None,
        Some(value) => {
            let value_type = value.type_name();
            let arr = value
                .try_cast::<rhai::Array>()
                .ok_or_else(|| -> Box<EvalAltResult> {
                    format!("compress `encodings` must be an array of strings, got {value_type}")
                        .into()
                })?;
            if arr.is_empty() {
                return Err("compress `encodings` must not be empty".into());
            }
            let mut out = Vec::with_capacity(arr.len());
            for v in arr {
                let s = v.into_string().map_err(|t| -> Box<EvalAltResult> {
                    format!("compress `encodings` entries must be strings, got {t}").into()
                })?;
                out.push(Encoding::parse(&s)?);
            }
            Some(out)
        }
    };

    let minimum_length = match map.remove("minimum_length") {
        None => None,
        Some(value) => {
            let n = value.as_int().map_err(|t| -> Box<EvalAltResult> {
                format!("compress `minimum_length` must be an integer number of bytes, got {t}")
                    .into()
            })?;
            if n < 0 {
                return Err(
                    format!("compress `minimum_length` must not be negative, got {n}").into(),
                );
            }
            Some(n as u64)
        }
    };

    let content_types = match map.remove("content_types") {
        None => None,
        Some(value) => {
            let value_type = value.type_name();
            let arr = value
                .try_cast::<rhai::Array>()
                .ok_or_else(|| -> Box<EvalAltResult> {
                    format!(
                        "compress `content_types` must be an array of strings, got {value_type}"
                    )
                    .into()
                })?;
            if arr.is_empty() {
                return Err("compress `content_types` must not be empty".into());
            }
            let mut out = Vec::with_capacity(arr.len());
            for v in arr {
                out.push(v.into_string().map_err(|t| -> Box<EvalAltResult> {
                    format!("compress `content_types` entries must be strings, got {t}").into()
                })?);
            }
            Some(out)
        }
    };

    reject_unknown(&map, "compress")?;

    Ok(CompressSettings {
        encodings,
        minimum_length,
        content_types,
    })
}

// spec: HTTP#balancing
pub(super) fn parse_balance(mut map: Map) -> Result<BalanceSettings, Box<EvalAltResult>> {
    let policy = match map.remove("policy") {
        None => None,
        Some(value) => {
            let s = value.into_string().map_err(|t| -> Box<EvalAltResult> {
                format!("balance `policy` must be a string, got {t}").into()
            })?;
            Some(LbPolicy::parse(&s)?)
        }
    };

    let try_duration_secs = take_seconds(&mut map, "try_duration")?;
    let interval_secs = take_seconds(&mut map, "interval")?;

    // A zero interval only makes sense when this same map also switches
    // retrying off; otherwise the pairing is the CPU-spinning one.
    if interval_secs == Some(0.0) && try_duration_secs != Some(0.0) {
        return Err(
            "balance `interval` may only be zero when `try_duration` is also zero, \
                    because retrying without a pause spins whenever every upstream is unreachable"
                .into(),
        );
    }

    reject_unknown(&map, "balance")?;

    Ok(BalanceSettings {
        policy,
        try_duration_secs,
        interval_secs,
    })
}

// spec: HTTP#rate-limiting
pub(super) fn parse_rate_limit(mut map: Map) -> Result<RateLimitSettings, Box<EvalAltResult>> {
    let max_events = map.remove("max_events");
    let window = map.remove("window");

    // Before the required-field checks: with both known keys already taken,
    // whatever is left is a key the caller invented. Reporting `max_event: 10`
    // as a missing `max_events` would name everything except the typo.
    reject_unknown(&map, "rate_limit")?;

    let max_events = match max_events {
        None => return Err("rate_limit requires `max_events`".into()),
        Some(value) => {
            let n = value.as_int().map_err(|t| -> Box<EvalAltResult> {
                format!("rate_limit `max_events` must be an integer number of requests, got {t}")
                    .into()
            })?;
            if n <= 0 {
                return Err(
                    format!("rate_limit `max_events` must be a positive integer, got {n}").into(),
                );
            }
            let n = n as u64;
            if n > MAX_MAX_EVENTS {
                return Err(format!(
                    "rate_limit `max_events` must be at most {MAX_MAX_EVENTS}, got {n}"
                )
                .into());
            }
            n
        }
    };

    let window_secs = match window {
        None => return Err("rate_limit requires `window`".into()),
        Some(value) => {
            let window = take_duration("rate_limit.window", value)?;
            if !(MIN_WINDOW..=MAX_WINDOW).contains(&window) {
                return Err(format!(
                    "rate_limit `window` must be from {MIN_WINDOW} to {MAX_WINDOW}, got {window}"
                )
                .into());
            }
            window.as_secs_f64()
        }
    };

    Ok(RateLimitSettings {
        max_events,
        window_secs,
    })
}

// spec: HTTP#header-operations
pub(super) fn parse_headers(mut map: Map) -> Result<HeaderSettings, Box<EvalAltResult>> {
    let request = map.remove("request");
    let response = map.remove("response");

    // Before the emptiness check, so that a `requests:` typo is reported as
    // the invented key it is rather than as a config naming no direction.
    reject_unknown(&map, "headers")?;

    if request.is_none() && response.is_none() {
        return Err("headers requires `request`, `response`, or both".into());
    }

    Ok(HeaderSettings {
        request: parse_direction(request, "request")?,
        response: parse_direction(response, "response")?,
    })
}

fn parse_direction(
    value: Option<Dynamic>,
    direction: &str,
) -> Result<HeaderRules, Box<EvalAltResult>> {
    let Some(value) = value else {
        return Ok(HeaderRules::default());
    };
    let type_name = value.type_name();
    let Some(mut map) = value.try_cast::<Map>() else {
        return Err(
            format!("headers `{direction}` must be a map of operations, got {type_name}").into(),
        );
    };

    let replace = map.remove("replace");
    let add = map.remove("add");
    let remove = map.remove("remove");

    reject_unknown(&map, &format!("headers {direction}"))?;

    if replace.is_none() && add.is_none() && remove.is_none() {
        return Err(format!("headers `{direction}` requires `replace`, `add`, or `remove`").into());
    }

    let mut rules = HeaderRules::default();
    if let Some(value) = replace {
        collect_valued(value, direction, "replace", HeaderOp::Replace, &mut rules)?;
    }
    if let Some(value) = add {
        collect_valued(value, direction, "add", HeaderOp::Add, &mut rules)?;
    }
    if let Some(value) = remove {
        collect_removals(value, direction, &mut rules)?;
    }
    Ok(rules)
}

fn collect_valued(
    value: Dynamic,
    direction: &str,
    op: &str,
    build: fn(Vec<String>) -> HeaderOp,
    into: &mut HeaderRules,
) -> Result<(), Box<EvalAltResult>> {
    let type_name = value.type_name();
    let Some(map) = value.try_cast::<Map>() else {
        return Err(format!(
            "headers `{direction}.{op}` must be a map of header name to value, got {type_name}"
        )
        .into());
    };
    if map.is_empty() {
        return Err(format!("headers `{direction}.{op}` must not be empty").into());
    }
    for (name, value) in map {
        let name = HeaderName::parse(&name)?;
        let values = parse_values(value, direction, op, &name)?;
        let one_value = direction == "request" && takes_one_value(&name);
        let op = build(values);
        match &op {
            HeaderOp::Add(_) if one_value => {
                return Err(format!(
                    "headers `{direction}.add` names `{}`, of which a request carries only one; \
                     use `replace` to set it",
                    name.as_str()
                )
                .into());
            }
            HeaderOp::Replace(values) if one_value && values.len() > 1 => {
                return Err(format!(
                    "headers `{direction}.replace` gives `{}` {} values, and a request carries \
                     only one",
                    name.as_str(),
                    values.len()
                )
                .into());
            }
            HeaderOp::Replace(values)
                if direction == "request"
                    && name.as_str().eq_ignore_ascii_case("host")
                    && values.iter().all(|value| value.trim().is_empty()) =>
            {
                return Err(format!(
                    "headers `{direction}.replace` gives `{}` no value, and a request always \
                     carries one, so the pod would be sent one the app did not choose",
                    name.as_str()
                )
                .into());
            }
            _ => {}
        }
        into.set_unique(name, op, direction)?;
    }
    Ok(())
}

/// Whether a request field is defined to carry a single value, so that several
/// would make the request malformed or be dropped on the way.
// spec: HTTP#header-operations
fn takes_one_value(name: &HeaderName) -> bool {
    ["host", "user-agent", "early-data"]
        .iter()
        .any(|field| name.as_str().eq_ignore_ascii_case(field))
}

/// Whether the proxy gives a message this field where it has none, with a value
/// that would mislead whoever reads it.
///
/// A response's `Date` is supplied too, and is the right one.
// spec: HTTP#header-operations
fn made_up_when_missing(direction: &str, name: &HeaderName) -> bool {
    let field = match direction {
        "request" => "host",
        _ => "content-type",
    };
    name.as_str().eq_ignore_ascii_case(field)
}

/// A value is a string, or an array of strings where the header is to carry
/// several. `Set-Cookie` is the case that requires the array form, since
/// several cookies cannot be folded into one header.
// spec: HTTP#header-operations
fn parse_values(
    value: Dynamic,
    direction: &str,
    op: &str,
    name: &HeaderName,
) -> Result<Vec<String>, Box<EvalAltResult>> {
    let at = format!("headers `{direction}.{op}` value for `{}`", name.as_str());
    let type_name = value.type_name();

    // take: dispatch — string first, then array, then throw. Neither arm
    // accepts a value of the other shape, so a script type error still fails
    // where the script that made it can be named. The string case is tested
    // rather than attempted, because attempting it would deep-copy a whole
    // array only to discard the copy and re-cast the original below.
    if value.is_string() {
        let single = value.into_string().expect("checked immediately above");
        return Ok(vec![header_value(single, &at)?]);
    }

    if let Some(array) = value.try_cast::<rhai::Array>() {
        if array.is_empty() {
            return Err(format!(
                "{at} must not be an empty array; use `remove` to discard a header"
            )
            .into());
        }
        if array.len() > MAX_HEADER_VALUES_PER_OP {
            return Err(format!(
                "{at} carries {} values, more than the {MAX_HEADER_VALUES_PER_OP} \
                 one header may carry",
                array.len()
            )
            .into());
        }
        let mut out = Vec::with_capacity(array.len());
        for entry in array {
            let entry = entry.into_string().map_err(|t| -> Box<EvalAltResult> {
                format!("{at} must be an array of strings, got {t}").into()
            })?;
            out.push(header_value(entry, &at)?);
        }
        return Ok(out);
    }

    Err(format!(
        "{at} must be a string, or an array of strings where the header carries \
         several values; got {type_name}"
    )
    .into())
}

/// An HTTP field value is printable characters, spaces and horizontal tabs.
///
/// A control character is refused rather than written onto the wire: CR and LF
/// would end the value's own header and begin another of the declaration's
/// choosing, and the rest are rejected or mangled further down by whatever
/// writes the message, long after the declaration was accepted.
///
/// `{` is refused for a different reason. The proxy substitutes a braced word
/// naming its own state — this repo relies on that for the redirect handler's
/// `Location` — and the names it answers to include its own environment. A
/// value carrying one would reach the other side as something other than what
/// the app declared, which is the opposite of applying it as declared.
// spec: HTTP#header-operations
fn header_value(value: String, at: &str) -> Result<String, Box<EvalAltResult>> {
    if let Some(c) = value.chars().find(|c| c.is_ascii_control() && *c != '\t') {
        let named = match c {
            '\r' => "a carriage return".to_string(),
            '\n' => "a line feed".to_string(),
            c => format!("the control character {:?}", c),
        };
        return Err(format!("{at} must not contain {named}").into());
    }
    if value.contains('{') {
        return Err(format!(
            "{at} must not contain '{{': the proxy reads a braced word as a placeholder \
             naming its own state and would substitute it, so the value would not reach \
             the other side as it was declared"
        )
        .into());
    }
    if value.chars().count() > MAX_HEADER_VALUE_CHARS {
        return Err(format!(
            "{at} must be at most {MAX_HEADER_VALUE_CHARS} characters, got {}",
            value.chars().count()
        )
        .into());
    }
    Ok(value)
}

fn collect_removals(
    value: Dynamic,
    direction: &str,
    into: &mut HeaderRules,
) -> Result<(), Box<EvalAltResult>> {
    let type_name = value.type_name();
    let Some(array) = value.try_cast::<rhai::Array>() else {
        return Err(format!(
            "headers `{direction}.remove` must be an array of header names, got {type_name}"
        )
        .into());
    };
    if array.is_empty() {
        return Err(format!("headers `{direction}.remove` must not be empty").into());
    }
    for entry in array {
        let name = entry.into_string().map_err(|t| -> Box<EvalAltResult> {
            format!("headers `{direction}.remove` must be an array of header names, got {t}").into()
        })?;
        let name = HeaderName::parse(&name)?;
        if made_up_when_missing(direction, &name) {
            return Err(format!(
                "headers `{direction}.remove` names `{}`, which the proxy supplies where there is \
                 none, so the other side would receive a value the app did not choose; use \
                 `replace` to choose it",
                name.as_str()
            )
            .into());
        }
        into.set_unique(name, HeaderOp::Remove, direction)?;
    }
    Ok(())
}

/// A balance duration, in seconds.
// spec: HTTP#balancing
fn take_seconds(map: &mut Map, key: &str) -> Result<Option<f64>, Box<EvalAltResult>> {
    map.remove(key)
        .map(|value| take_duration(&format!("balance.{key}"), value).map(Duration::as_secs_f64))
        .transpose()
}

// ---------------------------------------------------------------------------
// Route redirects
// ---------------------------------------------------------------------------

/// The parts of the incoming request a target may name.
///
/// Our own spelling rather than the proxy's placeholder syntax: the target is
/// served as a `Location`, and a braced word there is substituted from the
/// proxy's own state — see [`header_value`], which refuses one for the same
/// reason. Angle brackets rather than `${...}` because that is rhai's own
/// interpolation inside a backtick string, so a script reaching for backticks
/// out of habit would have the token evaluated as a variable before it ever
/// reached us.
const TAIL_TOKEN: &str = "<tail>";
const QUERY_TOKEN: &str = "<query>";

/// The code a redirect takes when it names none.
pub const DEFAULT_REDIRECT_CODE: u16 = 307;

/// The codes a redirect may carry.
///
/// 303 and the rest of the 3xx range are left out deliberately: they are not
/// what an app moving one of its own paths means, and a target it does mean is
/// one of these four.
const REDIRECT_CODES: [i64; 4] = [301, 302, 307, 308];

/// One piece of a redirect target: text the app wrote, or a part of the
/// request that carries over into it.
// spec: HTTP#route-redirects
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedirectSegment {
    Literal(String),
    /// The request path following the matched prefix, carrying its leading
    /// `/`, and empty when the path is exactly the prefix.
    Tail,
    /// The request's query string, carrying its leading `?`, and empty when
    /// the request carries none.
    Query,
}

/// A redirect declared on one route of a service.
///
/// The target is held parsed rather than as the string the app wrote, so a
/// token that names nothing is settled where the error still names the line
/// that wrote it instead of reaching a client as literal text.
// spec: HTTP#route-redirects
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteRedirect {
    pub target: Vec<RedirectSegment>,
    pub code: u16,
}

impl RouteRedirect {
    /// The target written back out as the app wrote it, tokens and all.
    ///
    /// What a token expands to is a property of each request, so the
    /// declaration is what there is to report.
    // spec: HTTP#route-redirects
    pub fn target_text(&self) -> String {
        self.target
            .iter()
            .map(|segment| match segment {
                RedirectSegment::Literal(text) => text.as_str(),
                RedirectSegment::Tail => TAIL_TOKEN,
                RedirectSegment::Query => QUERY_TOKEN,
            })
            .collect()
    }
}

// spec: HTTP#redirect-codes
pub(crate) fn redirect_code(code: i64) -> Result<u16, Box<EvalAltResult>> {
    if !REDIRECT_CODES.contains(&code) {
        return Err(
            format!("redirect `code` must be one of 301, 302, 307, or 308, got {code}").into(),
        );
    }
    Ok(code as u16)
}

/// The two positional forms, which are the map form with the tail and query
/// appended.
///
/// Moving a prefix and keeping everything under it is the common case, and
/// spelling the tokens out on every such call would be ceremony around the
/// thing almost every redirect means.
// spec: HTTP#route-redirects
pub(super) fn parse_redirect_positional(
    to: &str,
    code: Option<i64>,
) -> Result<RouteRedirect, Box<EvalAltResult>> {
    let code = match code {
        Some(code) => redirect_code(code)?,
        None => DEFAULT_REDIRECT_CODE,
    };
    // Appending to a target that already names a part of the request would
    // carry that part twice, silently. A target naming one is a target being
    // written out in full, which is the map form.
    if to.contains('<') {
        return Err(format!(
            "redirect `to` names a part of the request, which this form appends for itself. \
             Write the target out in full as `redirect(#{{ to: \"…\" }})`, got `{to}`"
        )
        .into());
    }
    build_redirect(&format!("{to}{TAIL_TOKEN}{QUERY_TOKEN}"), to, code)
}

// spec: HTTP#route-redirects
pub(super) fn parse_redirect_map(mut map: Map) -> Result<RouteRedirect, Box<EvalAltResult>> {
    let to = map.remove("to");
    let code = map.remove("code");

    // Before the required-field check: with both known keys already taken,
    // whatever is left is a key the caller invented, and reporting `too:` as a
    // missing `to` would name everything except the typo.
    reject_unknown(&map, "redirect")?;

    let Some(to) = to else {
        return Err("redirect requires `to`".into());
    };
    let to = crate::defs::take::take_string("redirect `to`", to)?;

    let code = match code {
        None => DEFAULT_REDIRECT_CODE,
        Some(value) => {
            let n = value.as_int().map_err(|t| -> Box<EvalAltResult> {
                format!("redirect `code` must be an integer status code, got {t}").into()
            })?;
            redirect_code(n)?
        }
    };

    build_redirect(&to, &to, code)
}

/// Settle a target into segments, checking it against what a `Location` may
/// carry.
///
/// `written` is the target as the app wrote it, which the positional forms
/// append to before parsing: an error naming the appended tokens would report
/// text the script never contained.
// spec: HTTP#route-redirects
fn build_redirect(to: &str, written: &str, code: u16) -> Result<RouteRedirect, Box<EvalAltResult>> {
    // Checked ahead of `header_value`'s own refusal so the error names the
    // tokens that do carry a request part over, rather than leaving a script
    // that reached for the proxy's syntax with nothing to reach for instead.
    if to.contains('{') {
        return Err(format!(
            "redirect `to` must not contain `{{`: the proxy reads a braced word as a \
             placeholder naming its own state, its environment among it, and the target \
             is served as a `Location` header. Name `{TAIL_TOKEN}` and `{QUERY_TOKEN}` for \
             the parts of the request that carry over, got `{written}`"
        )
        .into());
    }
    // The target is a header value, and is held to what one may carry.
    header_value(to.to_owned(), "redirect `to`")?;
    // A header value may carry a horizontal tab, and a URL may not: browsers
    // strip one before parsing, so `/<tab>/host` reaches the same place
    // `//host` does and would walk past the check below.
    if to.contains('\t') {
        return Err(format!(
            "redirect `to` contains a tab, which a URL carries as `%09` if at all: a client \
             strips one before reading the target, so what it reaches is not what was \
             declared. Got `{written}`"
        )
        .into());
    }

    let target = parse_redirect_target(to, written)?;

    let leading = match target.first() {
        Some(RedirectSegment::Literal(text))
            if text.starts_with('/')
                || text.starts_with("http://")
                || text.starts_with("https://") =>
        {
            text
        }
        _ => {
            return Err(format!(
                "redirect `to` must be a path starting with `/` or an absolute URL starting \
                 with `http://` or `https://`, got `{written}`"
            )
            .into());
        }
    };

    // A path whose second character is a slash is a protocol-relative URL
    // naming a host the app did not write, while reading as the `/` that says
    // "within the hostname the request arrived on". A backslash is the same
    // thing: browsers normalise one to a slash in that position.
    if leading.starts_with('/') && matches!(leading.as_bytes().get(1), Some(b'/' | b'\\')) {
        return Err(format!(
            "redirect `to` names another host rather than a path within this one: a second \
             `/` or a `\\` after the first `/` is read as the start of a hostname. Write the \
             scheme out as `https://…`, got `{written}`"
        )
        .into());
    }

    // Each token brings its own separator, so a literal running into one must
    // not end with that separator too. Left alone, a target of `/` followed by
    // the tail composes into `//` plus whatever the request carried — the same
    // protocol-relative URL as above, assembled at request time where no
    // declaration check can see it.
    for (i, segment) in target.iter().enumerate() {
        let RedirectSegment::Literal(text) = segment else {
            continue;
        };
        let doubled = match target.get(i + 1) {
            Some(RedirectSegment::Tail) => text.ends_with('/').then_some(('/', TAIL_TOKEN)),
            Some(RedirectSegment::Query) => text.ends_with('?').then_some(('?', QUERY_TOKEN)),
            _ => None,
        };
        if let Some((separator, token)) = doubled {
            return Err(format!(
                "redirect `to` ends a literal with `{separator}` immediately before `{token}`, \
                 which carries its own leading `{separator}`: the two would compose into a \
                 doubled `{separator}`, and at the start of a path a doubled `/` reads as the \
                 beginning of a hostname. Drop the trailing `{separator}`, got `{written}`"
            )
            .into());
        }
    }

    Ok(RouteRedirect { target, code })
}

/// Split a target into literal text and the request parts named in it.
// spec: HTTP#route-redirects
fn parse_redirect_target(
    to: &str,
    written: &str,
) -> Result<Vec<RedirectSegment>, Box<EvalAltResult>> {
    let mut segments: Vec<RedirectSegment> = Vec::new();
    let mut literal = String::new();
    let mut rest = to;

    while let Some(open) = rest.find('<') {
        literal.push_str(&rest[..open]);
        let at_token = &rest[open..];

        let segment = if let Some(after) = at_token.strip_prefix(TAIL_TOKEN) {
            rest = after;
            RedirectSegment::Tail
        } else if let Some(after) = at_token.strip_prefix(QUERY_TOKEN) {
            rest = after;
            RedirectSegment::Query
        } else {
            // A URL carries no unescaped `<`, so there is nothing here to let
            // through as literal text: whatever this is, it is a mistake, and
            // serving it to a client would hide that.
            let named: String = at_token
                .chars()
                .take(32)
                .take_while(|c| *c != '>')
                .collect();
            return Err(format!(
                "redirect `to` names `{named}>`, which is not a part of the request it can \
                 carry over; the parts a target may name are `{TAIL_TOKEN}` and \
                 `{QUERY_TOKEN}`, and a literal `<` is written `%3C`. Got `{written}`"
            )
            .into());
        };

        if !literal.is_empty() {
            segments.push(RedirectSegment::Literal(std::mem::take(&mut literal)));
        }
        segments.push(segment);
    }

    literal.push_str(rest);
    if !literal.is_empty() {
        segments.push(RedirectSegment::Literal(literal));
    }
    Ok(segments)
}

/// The header a redirect computes for itself.
///
/// One name for one wire contract: the declaration refuses an operation on it,
/// the reconciler takes an inherited one back out, and the emitter writes the
/// redirect's own value under it. Two of those agreeing by coincidence is how
/// a service-level operation ends up displacing a redirect target.
// spec: HTTP#route-redirects
pub const REDIRECT_OWNED_HEADER: &str = "Location";

/// Refuse a setting declared on a route that is about to become a redirect.
///
/// The mirror of [`refuse_on_redirect`], for the declaration order that puts
/// the setting first. Both directions refuse, so a route reads the same
/// whichever end of the chain the redirect sits at.
// spec: HTTP#route-redirects
pub(super) fn refuse_settings_for_redirect(
    prefix: &str,
    settings: &ProxySettings,
) -> Result<(), Box<EvalAltResult>> {
    for (declared, setting) in [
        (settings.compress.is_some(), "compress"),
        (settings.balance != BalanceSettings::default(), "balance"),
        (settings.rate_limit.is_some(), "rate_limit"),
    ] {
        if declared {
            return Err(refuse_on_redirect(prefix, setting));
        }
    }
    if !settings.headers.request.is_empty() {
        return Err(refuse_request_headers_on_redirect(prefix));
    }
    if settings.headers.response.names(REDIRECT_OWNED_HEADER) {
        return Err(refuse_location_on_redirect(prefix));
    }
    Ok(())
}

/// Refuse a setting a redirect leaves nothing to act on.
///
/// Declared on the service the same setting is ignored rather than refused, so
/// a service-wide declaration need not be written around the service's
/// redirect routes; written on the redirect itself it is a mistake worth
/// naming, and naming it here is what keeps the line that wrote it in the
/// error.
// spec: HTTP#route-redirects
pub(super) fn refuse_on_redirect(prefix: &str, setting: &str) -> Box<EvalAltResult> {
    format!(
        "`{setting}` has nothing to act on at `{prefix}`, which is declared as a redirect \
         and reaches no pod. Declare it on the service, where a redirect route ignores it."
    )
    .into()
}

// spec: HTTP#route-redirects
pub(super) fn refuse_request_headers_on_redirect(prefix: &str) -> Box<EvalAltResult> {
    format!(
        "headers `request` has nothing to shape at `{prefix}`, which is declared as a \
         redirect and sends no request onward. Its `response` operations do apply."
    )
    .into()
}

// spec: HTTP#route-redirects
pub(super) fn refuse_location_on_redirect(prefix: &str) -> Box<EvalAltResult> {
    format!(
        "headers `response` operates on `{REDIRECT_OWNED_HEADER}` at `{prefix}`, which is declared as a \
         redirect: that header is the target the redirect computed, and the route would \
         then not serve what `to` declares"
    )
    .into()
}

fn reject_unknown(map: &Map, what: &str) -> Result<(), Box<EvalAltResult>> {
    if map.is_empty() {
        return Ok(());
    }
    let mut keys: Vec<&str> = map.keys().map(|k| k.as_str()).collect();
    keys.sort_unstable();
    Err(format!("unknown `{what}` field(s): {}", keys.join(", ")).into())
}

#[cfg(test)]
#[expect(
    clippy::disallowed_methods,
    reason = "tests evaluate snippets of BSL directly, not definitions"
)]
mod tests;
