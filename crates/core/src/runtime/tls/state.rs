//! Single source of truth for "what should the runtime do with this
//! TLS-terminating hostname right now?"
//!
//! Three callers consume this module:
//!
//! - The issuance coordinator ([`super::issuance::Coordinator`]), which acts on
//!   the decision for the strategies the runtime carries out itself and answers
//!   the proxy for the ones it does not.
//! - The Canopy report tick, which asks Canopy where the decision says to.
//! - The operator interface, which surfaces per-hostname state on the
//!   certificates page.
//!
//! Sharing the computation means the spec promise that "what the operator
//! sees is what the machinery will do" is structural, not aspirational:
//! any divergence is impossible because there is only one decision
//! function. The functions here are pure over a [`Snapshot`] of DB
//! state; the snapshot is loaded once and reused per call.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use jiff::Timestamp;
use parking_lot::Mutex;
use seedling_protocol::names::{AppName, SiteIngressName};

use super::{
    AttemptOutcome, DnsProviderSummary, TlsCertAttempt, TlsCertForceRetry, TlsCertOrigin,
    TlsCertRetryBlock, TlsCertState, TlsCertificate, TlsChainRow, TlsPolicyRow, TlsSettings,
    chain::{self, Admission, NameKind, Strategy},
    names::is_caddy_internal,
    parse::LeafFacts,
    pattern_matches, pattern_specificity,
    san_index::SanIndex,
    site::{self, SiteTls},
    store,
};
use crate::defs::resource::Resource;
use crate::runtime::apps::{AppPhase, AppRegistry};
use crate::runtime::db::Db;

/// Default minimum interval between auto-retries of a failed background
/// issuance for the same hostname. Operator-driven force-retries bypass
/// this; manual issue calls (`tls.cert.issue-acme-dns`) bypass it too.
pub const AUTO_RETRY_DEBOUNCE_SECS: i64 = 60 * 60;

/// How far ahead a stored-but-not-yet-valid certificate may stand in for a
/// servable one.
///
/// A certificate whose `notBefore` has not arrived is not serving, so a
/// hostname whose only cover is staged has no TLS right now. Treating that as
/// "covered" stops the runtime issuing one that would work. The case worth
/// suppressing is the narrow one: a certificate just issued whose `notBefore`
/// the local clock has not reached, where issuing again would only produce a
/// duplicate. Beyond that window — an operator staging a cutover weeks out —
/// the hostname needs a certificate now, and the staged one takes over when
/// its time comes.
///
/// Tied to the retry debounce because that is the soonest another attempt
/// would run anyway: inside it, issuing now buys nothing.
const STAGED_COVER_LEAD_SECS: i64 = AUTO_RETRY_DEBOUNCE_SECS;

/// Fixed-fraction renewal threshold used when the CA hasn't supplied
/// ARI advice. Renew when remaining lifetime drops below this fraction
/// of the total lifetime — copes equally with 90-day and 6-day
/// certificate profiles.
// spec: TLS#renewal
pub const RENEW_AT_FRACTION_NUM: i64 = 1;
pub const RENEW_AT_FRACTION_DEN: i64 = 3;

/// What declares a managed hostname.
// spec: TLS#managed-hostname
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Declarer {
    Ingress { app: AppName, name: String },
    SiteIngress(SiteIngressName),
}

/// One TLS-terminating ingress the runtime is currently managing, an app's or a
/// site ingress, and the hostname it claims. Produced by [`managed_ingresses`],
/// which every caller goes through, so they cannot disagree about which
/// hostnames the runtime is acting on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedIngress {
    pub declarer: Declarer,
    pub hostname: String,
}

impl ManagedIngress {
    pub fn app(&self) -> Option<&AppName> {
        match &self.declarer {
            Declarer::Ingress { app, .. } => Some(app),
            Declarer::SiteIngress(_) => None,
        }
    }

    pub fn site_ingress(&self) -> Option<&SiteIngressName> {
        match &self.declarer {
            Declarer::Ingress { .. } => None,
            Declarer::SiteIngress(name) => Some(name),
        }
    }

    /// What a fault about the ingress's certificate is filed against: the app
    /// it belongs to, or the system where it belongs to none, and the kind and
    /// name of the resource.
    // spec: FLT#certificate-faults
    pub fn fault_resource(&self) -> (AppName, &'static str, &str) {
        match &self.declarer {
            Declarer::Ingress { app, name } => (app.clone(), "ingress", name),
            Declarer::SiteIngress(name) => (AppName::system(), "site_ingress", name.as_str()),
        }
    }
}

/// Every ingress whose hostname the runtime manages the certificate of: the
/// TLS-terminating ingresses of the apps in `registry`, and those of `sites`
/// that declare their hostname.
///
/// The proxy serves an ingress a running operation has placed as the operation
/// declares it, whatever the app has been updated to since, so it is managed as
/// that too.
///
/// Skips apps in `NotInstalled` phase (mirroring the reconciler's
/// [`snapshot_all_apps`] filter): those apps have no live ingresses, no certs
/// being driven for them, and surfacing them anywhere would misrepresent the
/// runtime's actual scope.
// spec: TLS#managed-hostname
pub fn managed_ingresses(registry: &AppRegistry, sites: &[SiteTls]) -> Vec<ManagedIngress> {
    let mut out = Vec::new();
    for entry in registry.iter() {
        let phase = entry.phase.lock().clone();
        if phase == AppPhase::NotInstalled {
            continue;
        }
        let def = {
            let progress = entry.active_progress.read();
            let current = entry.app.def.load_full();
            // spec: OPS#changes-to-an-app
            match progress.as_ref().filter(|_| phase == AppPhase::Installed) {
                Some(progress) => progress.declarations(&current),
                None => current,
            }
        };
        for resource in def.resources.values() {
            if let Resource::Ingress(ing) = resource {
                let ing_def = ing.def.lock();
                if ing_def.tls || ing_def.dtls {
                    out.push(ManagedIngress {
                        declarer: Declarer::Ingress {
                            app: entry.name.clone(),
                            name: ing.name.as_str().to_owned(),
                        },
                        hostname: ing_def.hostname.clone(),
                    });
                }
            }
        }
    }
    out.extend(
        sites
            .iter()
            .filter(|site| site.declares())
            .map(|site| ManagedIngress {
                declarer: Declarer::SiteIngress(site.name.clone()),
                hostname: site.hostname.clone(),
            }),
    );
    out
}

/// A certificate the proxy holds for a hostname in its own cache. The runtime
/// has no row for it, only what its certificate says.
///
/// Carries what the operator's view shows as well as what the chain decides on,
/// so the cache is read once for both rather than once each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyCert {
    pub not_before: Option<i64>,
    pub not_after: Option<i64>,
    /// The name of the issuer's directory in the proxy's cache: `local` for its
    /// internal CA, otherwise the ACME directory's URL as the cache spells it.
    /// [`proxy_issuer`] gives the host.
    pub issuer_kind: String,
    /// The issuer as the certificate itself gives it.
    pub issuer: Option<String>,
    pub self_signed: bool,
}

/// The directory of the proxy's cache its internal CA's certificates are in.
const INTERNAL_CA_DIRECTORY: &str = "local";

/// The `proxy_issuer` of a certificate the proxy holds: `local` for its internal
/// CA, otherwise the host of the URL of the ACME directory that issued it.
///
/// The proxy's cache names the directory by its URL with the scheme dropped and
/// each `/` made a hyphen, so the host is what that name has up to the last
/// label that holds a dot.
// spec: TLSM#hostname-view
pub fn proxy_issuer(cache_directory: &str) -> String {
    if cache_directory == INTERNAL_CA_DIRECTORY {
        return cache_directory.to_owned();
    }
    let parts: Vec<&str> = cache_directory.split('-').collect();
    match parts.iter().rposition(|part| part.contains('.')) {
        Some(host_end) => parts[..=host_end].join("-"),
        None => cache_directory.to_owned(),
    }
}

/// What the proxy's cache holds for a hostname, when it could be read.
///
/// Three answers, because they lead to different things: a hostname the proxy
/// holds nothing for may be withheld from it, one it holds a certificate for
/// must not be, and one whose cache could not be read must be left as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyHolding {
    Holds(ProxyCert),
    Nothing,
    Unreadable,
}

/// Facts about the world that decide a hostname's chain and are not in the
/// database. Gathered by the caller, so [`compute_state`] stays a pure
/// function of its inputs.
#[derive(Debug, Clone)]
pub struct ChainEnv {
    /// Whether these facts were gathered at all.
    ///
    /// False is not a set of facts that happens to be empty: it is a caller
    /// that holds none, and a hostname's chain cannot be decided without them.
    /// [`compute_state`] then reports [`Decision::Undecided`] for every hostname,
    /// so what a caller gets is no chain decision rather than one made up from
    /// what it did not know. Set by [`crate::runtime::tls::env::collect`], which
    /// is the one thing that gathers them.
    pub known: bool,
    /// Whether the host is known not to be enrolled in Canopy. False while the
    /// registration cannot be read, which is neither enrolled nor not.
    pub canopy_not_enrolled: bool,
    /// The Canopy application types of the apps declaring each hostname.
    /// A hostname absent from the map, or mapped to an empty set, is declared
    /// by no app with a Canopy type.
    pub canopy_types: BTreeMap<String, BTreeSet<String>>,
    /// What the proxy holds, by hostname. A hostname missing from the map was
    /// not looked at, which decides as [`ProxyHolding::Unreadable`] does and not
    /// as the proxy holding nothing for it.
    pub proxy: BTreeMap<String, ProxyHolding>,
}

impl ChainEnv {
    /// For a caller that holds none of these facts: the expiring-certificate
    /// sweep, which reads a snapshot only for what is stored.
    ///
    /// A snapshot built on it answers no chain decision at all, rather than one
    /// made up from the absence of the facts: see [`known`](Self::known).
    pub fn none() -> Self {
        Self {
            known: false,
            canopy_not_enrolled: true,
            canopy_types: BTreeMap::new(),
            proxy: BTreeMap::new(),
        }
    }
}

/// How many of the most recent attempts a [`Snapshot`] loads, across every
/// hostname.
const SNAPSHOT_ATTEMPTS: i64 = 1000;

/// Snapshot of every DB row that drives a hostname's decision. Loaded
/// once per OI rollup or coordinator run; reused across hostnames.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub policies: Vec<TlsPolicyRow>,
    /// The active certificates, and those the loaded [`attempts`](Self::attempts)
    /// produced whatever their state, newest first.
    ///
    /// Not the whole store: history is never pruned, and a snapshot is loaded
    /// per hostname by the issuance coordinator, so reading every row would
    /// grow every load with the age of the install. A decision needs the
    /// active certificates, and the rollup the certificate a hostname's last
    /// successful attempt produced, which may since have been superseded.
    pub certificates: Vec<TlsCertificate>,
    /// All recent attempts, newest first. The decision logic only needs
    /// the latest entry per hostname; bulk-loading keeps the OI rollup a
    /// single sweep.
    pub attempts: Vec<TlsCertAttempt>,
    pub retry_blocks: Vec<TlsCertRetryBlock>,
    pub force_retries: Vec<TlsCertForceRetry>,
    pub chain_rows: Vec<TlsChainRow>,
    /// The site ingresses, which pin hostnames, declare them, and say which are
    /// tailnet names.
    pub sites: Vec<SiteTls>,
    /// The DNS providers and the zones last read from each, which decide
    /// whether DNS-01 can be used for a hostname.
    pub dns_providers: Vec<DnsProviderSummary>,
    pub settings: TlsSettings,
    /// What the database cannot say about a hostname's chain: whether the host
    /// is enrolled in Canopy, which apps declare it, what the proxy holds for it. Supplied by
    /// the caller when the snapshot is loaded; see [`Snapshot::load`].
    pub env: ChainEnv,
    pub now: i64,
    /// The [SAN index](super::san_index) entries of the active certificates,
    /// which is how each hostname finds the certificates that could cover it
    /// without the snapshot parsing every certificate.
    ///
    /// Resolution is per hostname and every caller loops over hostnames, or
    /// loads a snapshot per hostname as the issuance coordinator does, so
    /// parsing every certificate to answer each would cost a parse per
    /// certificate per hostname, inside the database call.
    pub index: SanIndex,
    /// Each certificate's parsed leaf, for the ones an answer has rested on.
    ///
    /// The index is not trusted with an answer: the certificate it selects is
    /// parsed and checked first. Many hostnames often rest on one certificate,
    /// a wildcard most of all, so each is parsed once per snapshot. Shared
    /// between clones, which see the same rows.
    confirmed: Arc<Mutex<BTreeMap<i64, Option<Arc<LeafFacts>>>>>,
    /// Where each certificate sits in [`certificates`](Self::certificates), so
    /// resolving a candidate from the index costs a lookup rather than a scan
    /// of every loaded certificate.
    positions: HashMap<i64, usize>,
}

/// Where each certificate in `certificates` sits, by id.
fn positions(certificates: &[TlsCertificate]) -> HashMap<i64, usize> {
    certificates
        .iter()
        .enumerate()
        .map(|(position, cert)| (cert.id, position))
        .collect()
}

impl Snapshot {
    /// Load a fresh snapshot of TLS state from the DB.
    ///
    /// `env` is required rather than filled in later, because its default is
    /// not a neutral value: it says no app has a Canopy type and the host is
    /// not enrolled, which is a different chain for every hostname. A caller that holds
    /// no such facts says so with [`ChainEnv::none`], and the chain decisions of
    /// that snapshot are not to be acted on.
    pub fn load(db: &Db, env: ChainEnv) -> rusqlite::Result<Self> {
        let attempts = store::list_attempts(db, None, SNAPSHOT_ATTEMPTS)?;
        let certificates = store::list_active_certificates_and_attempted(db, SNAPSHOT_ATTEMPTS)?;
        let index = SanIndex::load_active(db, &certificates)?;
        let positions = positions(&certificates);
        Ok(Self {
            policies: store::list_policies(db)?,
            certificates,
            attempts,
            retry_blocks: store::list_retry_blocks(db)?,
            force_retries: store::list_force_retries(db)?,
            chain_rows: store::list_chain_rows(db)?,
            sites: site::list(db)?,
            dns_providers: store::list_dns_providers(db)?,
            settings: store::get_settings(db)?,
            env,
            now: Timestamp::now().as_second(),
            index,
            confirmed: Arc::default(),
            positions,
        })
    }

    /// Take in the one write an operator retry makes for `hostname`: the row it
    /// put in the hostname's chain, and the retry it consumed.
    ///
    /// For a caller that wrote it after loading and wants the decision to
    /// rest on it, without reading the world again to learn about one row.
    pub fn with_cycle_started(&mut self, hostname: &str, row: Option<TlsChainRow>) {
        self.chain_rows.retain(|r| r.hostname != hostname);
        self.chain_rows.extend(row);
        self.force_retries.retain(|r| r.hostname != hostname);
    }

    /// The certificate's parsed leaf, or `None` when it has no PEM or the PEM
    /// will not parse.
    fn leaf(&self, cert: &TlsCertificate) -> Option<Arc<LeafFacts>> {
        if let Some(facts) = self.confirmed.lock().get(&cert.id) {
            return facts.clone();
        }
        let facts = cert.cert_pem.as_deref().and_then(|pem| {
            super::parse::leaf_facts(pem)
                .inspect_err(|e| {
                    tracing::warn!(
                        cert_id = cert.id,
                        error = %e,
                        "stored certificate could not be parsed; skipping it when resolving a \
                         hostname"
                    );
                })
                .ok()
                .map(Arc::new)
        });
        self.confirmed.lock().insert(cert.id, facts.clone());
        facts
    }

    /// The attempts for `hostname` that have ended, newest first. One still
    /// running says nothing of whether those before it failed.
    pub fn finished_attempts(&self, hostname: &str) -> impl Iterator<Item = &TlsCertAttempt> {
        self.attempts
            .iter()
            .filter(move |a| a.hostname == hostname && a.outcome != AttemptOutcome::Pending)
    }

    /// The certificate with id `id`, if the snapshot holds it.
    ///
    /// `certificates` is public, so the position is checked against the id
    /// before it is trusted, and a stale one falls back to a scan.
    fn certificate(&self, id: i64) -> Option<&TlsCertificate> {
        self.positions
            .get(&id)
            .and_then(|position| self.certificates.get(*position))
            .filter(|cert| cert.id == id)
            .or_else(|| self.certificates.iter().find(|c| c.id == id))
    }
}

/// Resolved per-hostname state. Borrows from the [`Snapshot`] it was
/// computed against, so callers that need to retain it past the snapshot's
/// lifetime should lift the fields they care about.
#[derive(Debug, Clone)]
pub struct HostnameState<'a> {
    pub hostname: String,
    /// What pins the hostname to one strategy, if anything does.
    pub pin: Option<Pin<'a>>,
    /// The active certificate that covers the hostname, expired or not.
    pub active_cert: Option<&'a TlsCertificate>,
    pub last_attempt: Option<&'a TlsCertAttempt>,
    pub last_success: Option<&'a TlsCertAttempt>,
    /// The certificate `last_success` produced, of any state. `None` when the
    /// attempt names none or the row is gone, which says nothing about how it
    /// was obtained.
    pub last_success_cert: Option<&'a TlsCertificate>,
    pub retry_block: Option<&'a TlsCertRetryBlock>,
    pub force_retry_at: Option<i64>,
    pub decision: Decision,
}

/// What the runtime makes of a hostname.
#[derive(Debug, Clone)]
pub enum Decision {
    /// The facts a chain rests on were not gathered, so nothing is decided: see
    /// [`ChainEnv::known`].
    Undecided,
    Chain(Box<ChainDecision>),
}

/// What pins a hostname to one strategy.
// spec: CHAIN#pinned-chains
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pin<'a> {
    pub strategy: Strategy,
    pub source: PinSource<'a>,
    /// The one DNS provider DNS-01 may use for the hostname, where the policy
    /// that matches it names one, whichever of the two makes the pin.
    // spec: TLS#dns-providers
    pub dns_provider: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinSource<'a> {
    SiteIngress(&'a SiteIngressName),
    Policy(&'a TlsPolicyRow),
}

/// Which DNS provider DNS-01 would use for a hostname.
// spec: TLS#dns-providers
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnsCover {
    Provider(String),
    /// Every provider that may be used was read, and none holds a zone covering
    /// the hostname.
    None,
    /// None that was read covers it, and one has never been read.
    Unread,
}

impl DnsCover {
    fn admission(&self) -> Admission {
        match self {
            Self::Provider(_) => Admission::Admits,
            Self::None => Admission::DoesNot,
            Self::Unread => Admission::Undetermined,
        }
    }
}

/// Where a hostname on a strategy chain stands, and what the runtime does about
/// it.
// spec: CHAIN#cycles
#[derive(Debug, Clone)]
pub struct ChainDecision {
    pub strategies: Vec<Strategy>,
    pub cycle: chain::Cycle,
    pub act: ChainAct,
    /// Canopy is to be asked whichever strategy is responsible: an order is
    /// open, or a Canopy certificate has reached its renewal point and Canopy
    /// carries the renewal out itself.
    // spec: TCAN#collection
    pub collect_canopy: bool,
    /// When the proxy may start ordering a certificate of its own.
    pub proxy_from: chain::ProxyFrom,
    pub canopy: CanopyStanding,
    pub dns: DnsCover,
    /// What is serving the hostname, if anything usable is.
    pub serving: Option<ServingSource>,
    /// When the certificate serving the hostname is due for renewal, and what
    /// says so.
    pub renewal: Option<(i64, NextSource)>,
    /// What a cycle starting now would replace, for a hostname with none
    /// running: read through [`ChainDecision::replacing`].
    replacing_when_idle: chain::Identity,
    /// What the proxy's cache holds, when it was looked at.
    pub proxy: Option<ProxyHolding>,
    /// What is recorded of the hostname's position.
    pub row: Option<chain::Row>,
    /// Why Canopy last failed to produce a certificate.
    pub last_error: Option<String>,
    /// The last answer Canopy gave for the hostname rejected the runtime's
    /// signing request.
    pub csr_rejected: bool,
}

/// Which of its two issuers the proxy uses for a hostname.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyIssuer {
    InternalCa,
    Public,
}

impl ProxyIssuer {
    fn strategy(self) -> Strategy {
        match self {
            Self::InternalCa => Strategy::Internal,
            Self::Public => Strategy::Http01,
        }
    }
}

/// The least of a certificate's lifetime the proxy is left to renew in, so that
/// it is never told to renew over a window of no time at all.
const MIN_RENEWAL_RATIO: f64 = 0.0001;

impl ChainDecision {
    /// What a cycle starting now for this hostname would be replacing.
    ///
    /// One answer for every caller that starts one, because getting it wrong is
    /// silent: a cycle recorded against an identity that is not the one serving
    /// the hostname is read as belonging to an earlier cycle and ignored, and
    /// the ladder is then measured from the wrong expiry.
    // spec: CHAIN#cycles
    pub fn replacing(&self) -> chain::Identity {
        match &self.cycle {
            // A cycle already running is replacing something, and that is what
            // a retry restarts against.
            chain::Cycle::Running(r) => r.identity,
            // Nothing running, so a cycle starting now replaces whatever serves
            // the hostname, which is why it was left alone until now.
            chain::Cycle::Idle { .. } => self.replacing_when_idle,
        }
    }

    /// Which issuer the proxy is to be configured with for the hostname.
    ///
    /// The one that issued what it holds, until a cycle has reached the other:
    /// the proxy looks only for a certificate of the issuer it is given, so
    /// changing that replaces a certificate that may be nowhere near its renewal
    /// point.
    // spec: CHAIN#proxy-strategies
    // spec: CHAIN#cycles
    pub fn proxy_issuer(&self) -> ProxyIssuer {
        if let chain::Cycle::Running(running) = &self.cycle {
            match running.responsible {
                Strategy::Internal => return ProxyIssuer::InternalCa,
                Strategy::Http01 => return ProxyIssuer::Public,
                Strategy::Tailscale | Strategy::Canopy | Strategy::Acme => {}
            }
        }
        match &self.proxy {
            Some(ProxyHolding::Holds(cert)) if cert.issuer_kind == INTERNAL_CA_DIRECTORY => {
                ProxyIssuer::InternalCa
            }
            Some(ProxyHolding::Holds(_)) => ProxyIssuer::Public,
            _ if self.strategies.contains(&Strategy::Internal) => ProxyIssuer::InternalCa,
            _ => ProxyIssuer::Public,
        }
    }

    /// How much of the proxy-held certificate's lifetime may be left when the
    /// proxy renews it, for a hostname the proxy must be held back on.
    ///
    /// `None` leaves the proxy to its own schedule: it holds no certificate,
    /// or it may order whenever it likes. The ratio is the fraction left at the
    /// moment the strategies ahead of the proxy run out of theirs, so the proxy
    /// renews over HTTP-01 from that point and not before.
    // spec: CHAIN#proxy-strategies
    pub fn proxy_renewal_ratio(&self) -> Option<f64> {
        let Some(ProxyHolding::Holds(cert)) = &self.proxy else {
            return None;
        };
        let (not_before, not_after) = (cert.not_before?, cert.not_after?);
        let lifetime = not_after.checked_sub(not_before).filter(|l| *l > 0)? as f64;
        // A renewal now would come from an issuer the chain no longer has, so it
        // is left to the cycle that brings in the one it does.
        if !self.strategies.contains(&self.proxy_issuer().strategy()) {
            return Some(MIN_RENEWAL_RATIO);
        }
        match self.proxy_from {
            chain::ProxyFrom::Always => None,
            chain::ProxyFrom::At(from) => {
                let left = (not_after - from) as f64 / lifetime;
                Some(left.clamp(MIN_RENEWAL_RATIO, 1.0))
            }
            // No chain strategy of the proxy's will ever be responsible, or no
            // clock says when one would be. The proxy has no way to be told
            // never, so it is held to the smallest window it can be given, which
            // lets it renew over HTTP-01 in the last moments of the certificate
            // it holds. That is the bound the spec states for this case, and not
            // an enforcement of the rule that HTTP-01 must be responsible:
            // taking the certificate out of service to enforce it would serve
            // nothing for the hostname.
            chain::ProxyFrom::Never | chain::ProxyFrom::Unknown => Some(MIN_RENEWAL_RATIO),
        }
    }
}

/// What the runtime does for a hostname this tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainAct {
    /// Nothing: no cycle is running, or the proxy carries out the strategy
    /// that is responsible.
    Wait,
    /// The runtime carries out the responsible strategy, but an operator retry
    /// block pauses it.
    Blocked { reason: Option<String> },
    /// Canopy is responsible: ask it on the next Canopy report tick.
    AskCanopy,
    /// DNS-01 or Tailscale is responsible: obtain a certificate now.
    Issue,
    /// The responsible strategy refused or failed, and is not asked again until
    /// `until`. A Canopy order already open is still asked about on every tick.
    Debounced { until: i64 },
    /// Whether the responsible strategy admits the hostname is not known yet,
    /// so it is not asked.
    // spec: CHAIN#strategy-admission
    Undetermined,
    /// DNS-01 is responsible, and no contact email is set to register an
    /// account with.
    // spec: TLS#acme-accounts-and-settings
    NoContactEmail,
    /// The responsible strategy does not admit the hostname, or cannot be
    /// reached, so it is not asked until something changes.
    CannotAsk(Obstacle),
}

/// Why the responsible strategy cannot be asked about a hostname.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Obstacle {
    /// Nothing that Canopy could take the hostname for declares it.
    // spec: TCAN#applicability-and-availability
    CanopyDoesNotApply,
    /// There is no Canopy enrolment to ask under.
    // spec: TCAN#hostnames-pinned-to-canopy
    NotEnrolled,
    /// No DNS provider the hostname may use holds a zone covering it.
    // spec: TLS#dns-providers
    NoZone,
    /// The site ingress naming the tailnet hostname is stale.
    // spec: TLS#tailscale-certificates
    TailnetStale,
}

impl std::fmt::Display for Obstacle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::CanopyDoesNotApply => {
                "no app with a Canopy type and no site ingress declares the hostname"
            }
            Self::NotEnrolled => "the host is not enrolled in Canopy",
            Self::NoZone => "no DNS provider it may use holds a zone covering the hostname",
            Self::TailnetStale => "Tailscale no longer reports the hostname",
        })
    }
}

/// Whether Canopy can be asked about a hostname at all.
// spec: TCAN#applicability-and-availability
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanopyStanding {
    /// `app_type` is the application type to send: the one the typed apps
    /// declaring the hostname share, and none when they do not agree or only
    /// site ingresses declare it.
    Applies { app_type: Option<String> },
    /// The name is not one a public authority can certify, or no app with a
    /// Canopy type and no site ingress declares it.
    DoesNotApply,
}

impl CanopyStanding {
    pub fn applies(&self) -> bool {
        matches!(self, Self::Applies { .. })
    }

    fn admission(&self) -> Admission {
        if self.applies() {
            Admission::Admits
        } else {
            Admission::DoesNot
        }
    }
}

/// What is serving a hostname.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServingSource {
    Store { cert_id: i64, origin: TlsCertOrigin },
    Proxy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextSource {
    /// CA's RFC 9773 ARI suggested-window start.
    // spec: TLS#renewal
    Ari,
    /// Runtime's lifetime-fraction fallback when ARI isn't available.
    // spec: TLS#renewal
    Fallback,
}

impl NextSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ari => "ari",
            Self::Fallback => "fallback",
        }
    }
}

/// A managed hostname's certificate status.
// spec: TLS#certificate-status
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertStatus {
    Blocked,
    Expired,
    Error,
    Pending,
    Active,
    None,
}

impl CertStatus {
    /// The kind of the observation that records this status for an ingress.
    // spec: OBS#ingresses
    pub fn observation_kind(self) -> &'static str {
        match self {
            Self::Blocked => "cert_status_blocked",
            Self::Expired => "cert_status_expired",
            Self::Error => "cert_status_error",
            Self::Pending => "cert_status_pending",
            Self::Active => "cert_status_active",
            Self::None => "cert_status_none",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Expired => "expired",
            Self::Error => "error",
            Self::Pending => "pending",
            Self::Active => "active",
            Self::None => "none",
        }
    }
}

/// Whether a certificate the proxy holds is inside its validity window, or
/// `None` where its dates are not both known and the known one does not settle
/// it.
fn proxy_cert_in_window(cert: &ProxyCert, now: i64) -> Option<bool> {
    let started = cert.not_before.map(|nb| nb <= now);
    let unexpired = cert.not_after.map(|na| na >= now);
    match (started, unexpired) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

/// Whether a usable certificate is served for the hostname: the stored one the
/// lookup would answer with if it is inside its validity window, and otherwise
/// the one the proxy holds. `None` where that cannot be read.
// spec: TLS#certificate-status
pub fn usable_served(snap: &Snapshot, st: &HostnameState<'_>) -> Option<bool> {
    let now = snap.now;
    if st
        .active_cert
        .is_some_and(|c| c.not_after.is_none_or(|na| na >= now))
    {
        return Some(true);
    }
    match snap.env.proxy.get(&st.hostname) {
        Some(ProxyHolding::Holds(cert)) => proxy_cert_in_window(cert, now),
        Some(ProxyHolding::Nothing) => Some(false),
        Some(ProxyHolding::Unreadable) | None => None,
    }
}

/// Whether an acquisition is in progress for the hostname, or `None` where
/// that cannot be read.
// spec: TLS#certificate-status
pub fn acquisition_in_progress(snap: &Snapshot, st: &HostnameState<'_>) -> Option<bool> {
    let hostname = st.hostname.as_str();
    let running = snap
        .attempts
        .iter()
        .any(|a| a.hostname == hostname && a.outcome == AttemptOutcome::Pending);
    let order_open = snap
        .chain_rows
        .iter()
        .any(|r| r.hostname == hostname && r.row.open_order_since.is_some());
    if running || order_open || st.force_retry_at.is_some() {
        return Some(true);
    }
    let Decision::Chain(c) = &st.decision else {
        return None;
    };
    match (&c.act, &c.cycle) {
        (ChainAct::AskCanopy | ChainAct::Issue, _) => Some(true),
        // The proxy carries this strategy out, and orders only while it holds
        // nothing usable.
        (_, chain::Cycle::Running(r)) if r.responsible.is_proxy() => match &c.proxy {
            Some(ProxyHolding::Holds(cert)) => {
                proxy_cert_in_window(cert, snap.now).map(|usable| !usable)
            }
            Some(ProxyHolding::Nothing) => Some(true),
            Some(ProxyHolding::Unreadable) | None => None,
        },
        _ => Some(false),
    }
}

/// Whether the latest attempt to obtain a certificate failed and the runtime is
/// waiting to try again, or cannot attempt one until a condition changes.
fn attempts_failing(st: &HostnameState<'_>) -> bool {
    let Decision::Chain(c) = &st.decision else {
        return false;
    };
    matches!(
        c.act,
        ChainAct::CannotAsk(_)
            | ChainAct::Debounced { .. }
            | ChainAct::NoContactEmail
            | ChainAct::Undetermined
    ) || matches!(&c.cycle, chain::Cycle::Running(r)
            if r.responsible == Strategy::Canopy && c.last_error.is_some())
}

/// The hostname's certificate status: the first of `blocked`, `expired`,
/// `error`, `pending`, `active` and `none` whose meaning holds, or `None` where
/// whether a usable certificate is served, or an acquisition is in progress,
/// cannot be read.
// spec: TLS#certificate-status
pub fn certificate_status(snap: &Snapshot, st: &HostnameState<'_>) -> Option<CertStatus> {
    let served = usable_served(snap, st)?;
    let in_progress = acquisition_in_progress(snap, st)?;
    let now = snap.now;

    if st.retry_block.is_some() {
        return Some(CertStatus::Blocked);
    }
    let expired = !served
        && (st
            .active_cert
            .is_some_and(|c| c.not_after.is_some_and(|na| na < now))
            || matches!(
                snap.env.proxy.get(&st.hostname),
                Some(ProxyHolding::Holds(c)) if c.not_after.is_some_and(|na| na < now)
            ));
    if expired {
        return Some(CertStatus::Expired);
    }
    if attempts_failing(st) {
        return Some(CertStatus::Error);
    }
    if in_progress {
        return Some(CertStatus::Pending);
    }
    Some(if served {
        CertStatus::Active
    } else {
        CertStatus::None
    })
}

/// Compute the unified state for `hostname` from a loaded snapshot.
///
/// Pure function: no DB access, no clocks (the snapshot carries `now`),
/// no side effects. Same inputs always yield the same `Decision`.
// spec: TLS#hostname-state
pub fn compute_state<'a>(snap: &'a Snapshot, hostname: &str) -> HostnameState<'a> {
    // Coverage-only lookup, the same rule the serving path applies.
    let active_cert = find_active_for_hostname(snap, hostname, snap.now);

    // A certificate about to start serving is not absent, and reporting
    // absence would have the coordinator issue a replacement on every tick
    // until the window opened — a successful issuance is never debounced (see
    // `debounce_until`), so nothing else would stop it. This is not only the
    // uncovered case: a renewal whose `notBefore` the local clock has not
    // reached leaves the expiring incumbent active and still due, which reissues
    // just as hard. Only an imminent start counts, since a certificate staged
    // weeks out leaves the hostname with no TLS in the meantime.
    // spec: TLS#serving
    let staged_from = staged_start_for_hostname(snap, hostname, snap.now)
        .filter(|from| *from - snap.now <= STAGED_COVER_LEAD_SECS);

    let mut last_attempt: Option<&TlsCertAttempt> = None;
    let mut last_success: Option<&TlsCertAttempt> = None;
    for att in &snap.attempts {
        if att.hostname == hostname {
            if last_attempt.is_none() {
                last_attempt = Some(att);
            }
            if last_success.is_none() && att.outcome == AttemptOutcome::Success {
                last_success = Some(att);
            }
            if last_attempt.is_some() && last_success.is_some() {
                break;
            }
        }
    }

    let last_success_cert = last_success
        .and_then(|att| att.cert_id)
        .and_then(|id| snap.certificate(id));

    let retry_block = snap.retry_blocks.iter().find(|b| b.hostname == hostname);
    let force_retry_at = snap
        .force_retries
        .iter()
        .find(|f| f.hostname == hostname)
        .map(|f| f.requested_at);

    let name = name_kind(snap, hostname);
    let pin = resolve_pin(snap, name, hostname);

    let decision = if snap.env.known {
        Decision::Chain(Box::new(decide(&ChainContext::gather(
            snap,
            hostname,
            name,
            pin,
            active_cert,
            staged_from,
            retry_block,
            force_retry_at.is_some(),
        ))))
    } else {
        Decision::Undecided
    };

    HostnameState {
        hostname: hostname.to_owned(),
        pin,
        active_cert,
        last_attempt,
        last_success,
        last_success_cert,
        retry_block,
        force_retry_at,
        decision,
    }
}

/// What the hostname's name says of the strategies that can serve it.
fn name_kind(snap: &Snapshot, hostname: &str) -> NameKind {
    // spec: TLS#tailnet-name
    if snap
        .sites
        .iter()
        .any(|s| s.tailnet && s.hostname.eq_ignore_ascii_case(hostname))
    {
        NameKind::Tailnet
    // spec: TLS#internal-name
    } else if is_caddy_internal(hostname) {
        NameKind::Internal
    } else {
        NameKind::Public
    }
}

/// What pins the hostname: the mode of a site ingress declaring it, ahead of
/// the policy that matches it.
// spec: CHAIN#pinned-chains
fn resolve_pin<'a>(snap: &'a Snapshot, name: NameKind, hostname: &str) -> Option<Pin<'a>> {
    if name == NameKind::Tailnet {
        return None;
    }
    let policy = matching_policy(&snap.policies, name, hostname);
    // spec: TLS#dns-providers
    let dns_provider = |strategy| {
        policy
            .filter(|p| strategy == Strategy::Acme && p.strategy == Strategy::Acme)
            .and_then(|p| p.dns_provider.as_deref())
    };
    let (strategy, source) = snap
        .sites
        .iter()
        .filter(|s| s.hostname.eq_ignore_ascii_case(hostname))
        .find_map(|s| Some((s.pins()?, PinSource::SiteIngress(&s.name))))
        .or_else(|| policy.map(|p| (p.strategy, PinSource::Policy(p))))?;
    Some(Pin {
        strategy,
        source,
        dns_provider: dns_provider(strategy),
    })
}

/// The most specific policy that matches the hostname. A wildcard matches
/// neither an internal name nor a tailnet name.
// spec: TLS#policies
fn matching_policy<'a>(
    policies: &'a [TlsPolicyRow],
    name: NameKind,
    hostname: &str,
) -> Option<&'a TlsPolicyRow> {
    policies
        .iter()
        .filter(|p| name == NameKind::Public || !p.hostname.contains('*'))
        .filter(|p| pattern_matches(&p.hostname, hostname))
        .max_by_key(|p| pattern_specificity(&p.hostname))
}

/// The DNS provider DNS-01 would use for the hostname: the one holding the
/// longest zone that covers it, and the first by name of those holding the same
/// zone. `only` is the one provider it may use, where a policy names one.
// spec: TLS#dns-providers
fn dns_cover(providers: &[DnsProviderSummary], only: Option<&str>, hostname: &str) -> DnsCover {
    let hostname = hostname.to_ascii_lowercase();
    let covers = |zone: &str| {
        hostname
            .strip_suffix(zone)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    };
    let mut best: Option<(usize, &str)> = None;
    let mut unread = false;
    // In ascending byte order of name, as they are listed, so the first of two
    // holding the same zone is the one kept.
    for provider in providers
        .iter()
        .filter(|p| only.is_none_or(|name| name == p.name))
    {
        let Some(zones) = &provider.zones else {
            unread = true;
            continue;
        };
        let longest = zones
            .iter()
            .filter(|zone| covers(zone))
            .map(String::len)
            .max();
        if let Some(length) = longest
            && best.is_none_or(|(held, _)| length > held)
        {
            best = Some((length, &provider.name));
        }
    }
    match best {
        Some((_, name)) => DnsCover::Provider(name.to_owned()),
        None if unread => DnsCover::Unread,
        None => DnsCover::None,
    }
}

/// Find the active certificate that answers for `hostname`.
///
/// Ranking is [`super::resolve`]'s, shared with the serving lookup in
/// [`super::store::find_active_for_hostname`] so the two cannot disagree about
/// what a hostname is served.
///
/// A certificate staged ahead of its `notBefore` is skipped, because the
/// serving path will not hand it out either and reporting it as the hostname's
/// active certificate would say the hostname is covered while handshakes for
/// it fail. Expiry is deliberately *not* filtered, unlike in the serving
/// lookup: the renewal scheduler has to see an expiring cert in order to renew
/// it. That difference is the only one, and it lives in this pre-filter rather
/// than in the ranking.
// spec: TLS#certificate-selection
// spec: TLS#coverage
// spec: TLS#serving
fn find_active_for_hostname<'a>(
    snap: &'a Snapshot,
    hostname: &str,
    now: i64,
) -> Option<&'a TlsCertificate> {
    let mut ranked: Vec<_> = snap
        .index
        .candidates(hostname)
        .into_iter()
        .filter_map(|candidate| {
            let cert = snap.certificate(candidate.id)?;
            if cert.state != TlsCertState::Active || cert.not_before.is_some_and(|nb| nb > now) {
                return None;
            }
            let rank = super::resolve::rank(
                &candidate.sans,
                hostname,
                candidate.self_issued,
                cert.not_after,
                cert.created_at,
                cert.id,
                now,
            )?;
            Some((rank, cert))
        })
        .collect();
    ranked.sort_by(|(a, _), (b, _)| b.cmp(a));

    // The index chose; the certificate confirms. One the PEM disagrees with is
    // passed over here and repaired by the serving lookup or the sweep, since a
    // snapshot writes nothing.
    ranked.into_iter().find_map(|(indexed_rank, cert)| {
        let leaf = snap.leaf(cert)?;
        let confirmed = super::resolve::rank(
            &leaf.san_dns_names,
            hostname,
            leaf.self_issued,
            cert.not_after,
            cert.created_at,
            cert.id,
            now,
        );
        if confirmed == Some(indexed_rank) {
            Some(cert)
        } else {
            tracing::error!(
                cert_id = cert.id,
                hostname,
                "SAN index disagreed with the certificate's own PEM; passing it over"
            );
            None
        }
    })
}

/// The earliest moment a stored certificate covering `hostname` starts
/// serving, if one is staged ahead of its validity window.
///
/// The earliest rather than the best-ranked: the question is when the hostname
/// starts being served at all, and a later-starting certificate that would
/// outrank it once both are valid does not change that answer.
// spec: TLS#serving
fn staged_start_for_hostname(snap: &Snapshot, hostname: &str, now: i64) -> Option<i64> {
    let mut staged: Vec<(i64, &TlsCertificate)> = snap
        .index
        .candidates(hostname)
        .into_iter()
        .filter_map(|candidate| {
            let cert = snap.certificate(candidate.id)?;
            let from = cert.not_before.filter(|nb| *nb > now)?;
            (cert.state == TlsCertState::Active).then_some((from, cert))
        })
        .collect();
    staged.sort_by_key(|(from, cert)| (*from, cert.id));
    // Coverage only, confirmed against the certificate itself: ranking decides
    // which certificate wins once several are servable, which is not the
    // question here.
    staged
        .into_iter()
        .find(|(_, cert)| {
            snap.leaf(cert)
                .is_some_and(|leaf| super::parse::san_covers(&leaf.san_dns_names, hostname))
        })
        .map(|(from, _)| from)
}

/// Everything [`decide`] needs about one hostname, gathered from the snapshot
/// before the decision so the decision itself is a plain function of it.
struct ChainContext<'a> {
    snap: &'a Snapshot,
    hostname: &'a str,
    name: NameKind,
    pinned: Option<Strategy>,
    canopy: CanopyStanding,
    dns: DnsCover,
    /// The tailnet name's site ingress is one Tailscale no longer reports.
    tailnet_stale: bool,
    serving: Option<(chain::Serving, ServingSource, NextSource)>,
    /// When the latest-expiring certificate the hostname has expired, where
    /// none it has is usable.
    expired_at: Option<i64>,
    row: Option<chain::Row>,
    last_error: Option<String>,
    csr_rejected: bool,
    /// What the proxy's cache holds for this hostname could not be read, or was
    /// not looked at. Not a certificate, and not an absence either.
    proxy_unreadable: bool,
    proxy: Option<ProxyHolding>,
    staged_from: Option<i64>,
    retry_block: Option<Option<String>>,
    force: bool,
}

impl<'a> ChainContext<'a> {
    #[expect(
        clippy::too_many_arguments,
        reason = "what was already found for the hostname's state, gathered once for the \
                  decision and the state alike"
    )]
    fn gather(
        snap: &'a Snapshot,
        hostname: &'a str,
        name: NameKind,
        pin: Option<Pin<'_>>,
        active_cert: Option<&TlsCertificate>,
        staged_from: Option<i64>,
        retry_block: Option<&TlsCertRetryBlock>,
        force: bool,
    ) -> Self {
        let now = snap.now;
        let chain_row = snap.chain_rows.iter().find(|r| r.hostname == hostname);
        let proxy = snap.env.proxy.get(hostname);
        let proxy_cert = match proxy {
            Some(ProxyHolding::Holds(c)) => Some(c),
            Some(ProxyHolding::Nothing | ProxyHolding::Unreadable) | None => None,
        };

        // What Caddy serves for the hostname: the endpoint is consulted ahead
        // of its own cache, so a stored certificate wins over one it holds.
        // spec: TLS#served-certificate
        let serving = active_cert
            .filter(|c| c.not_after.is_none_or(|na| na > now))
            .map(|c| {
                let (renewal_point, source) = next_renewal_at(c);
                (
                    chain::Serving {
                        identity: chain::Identity {
                            cert_id: Some(c.id),
                            not_after: c.not_after,
                        },
                        renewal_point,
                    },
                    ServingSource::Store {
                        cert_id: c.id,
                        origin: c.origin,
                    },
                    source,
                )
            })
            .or_else(|| {
                proxy_cert
                    .filter(|c| c.not_after.is_none_or(|na| na > now))
                    .map(|c| {
                        (
                            chain::Serving {
                                identity: chain::Identity {
                                    cert_id: None,
                                    not_after: c.not_after,
                                },
                                renewal_point: renewal_point_for(c.not_before, c.not_after),
                            },
                            ServingSource::Proxy,
                            NextSource::Fallback,
                        )
                    })
            });
        let expired_at = [
            active_cert.and_then(|c| c.not_after),
            proxy_cert.and_then(|c| c.not_after),
        ]
        .into_iter()
        .flatten()
        .filter(|na| *na <= now)
        .max();

        Self {
            snap,
            hostname,
            name,
            pinned: pin.map(|p| p.strategy),
            canopy: canopy_standing(snap, name, hostname),
            dns: match name {
                NameKind::Public => dns_cover(
                    &snap.dns_providers,
                    pin.and_then(|p| p.dns_provider),
                    hostname,
                ),
                NameKind::Tailnet | NameKind::Internal => DnsCover::None,
            },
            tailnet_stale: snap
                .sites
                .iter()
                .filter(|s| s.tailnet && s.hostname.eq_ignore_ascii_case(hostname))
                .all(|s| s.stale),
            serving,
            expired_at,
            row: chain_row.map(|r| r.row.clone()),
            last_error: chain_row.and_then(|r| r.last_error.clone()),
            csr_rejected: chain_row.is_some_and(|r| r.csr_rejected),
            proxy: proxy.cloned(),
            proxy_unreadable: matches!(proxy, Some(ProxyHolding::Unreadable) | None),
            staged_from,
            retry_block: retry_block.map(|b| b.reason.clone()),
            force,
        }
    }
}

/// Whether Canopy can be asked about the hostname: an app with a Canopy type or
/// a site ingress declares it.
// spec: TCAN#applicability-and-availability
fn canopy_standing(snap: &Snapshot, name: NameKind, hostname: &str) -> CanopyStanding {
    if name != NameKind::Public {
        return CanopyStanding::DoesNotApply;
    }
    let types = snap.env.canopy_types.get(hostname);
    let by_site = snap
        .sites
        .iter()
        .any(|s| s.declares() && s.hostname.eq_ignore_ascii_case(hostname));
    match types {
        Some(types) if !types.is_empty() => CanopyStanding::Applies {
            // Several types on one hostname cannot be told apart by the
            // request, so it carries none rather than guessing.
            // spec: TCAN#requests
            app_type: (types.len() == 1)
                .then(|| types.iter().next().cloned())
                .flatten(),
        },
        _ if by_site => CanopyStanding::Applies { app_type: None },
        _ => CanopyStanding::DoesNotApply,
    }
}

// spec: CHAIN#cycles
// spec: CHAIN#fall-through
fn decide(ctx: &ChainContext<'_>) -> ChainDecision {
    let now = ctx.snap.now;
    let strategies = chain::chain_for(
        ctx.name,
        ctx.pinned,
        ctx.canopy.admission(),
        ctx.dns.admission(),
    );
    let serving = ctx.serving.map(|(s, _, _)| s);
    // spec: CHAIN#fall-through
    let open_order = strategies.contains(&Strategy::Canopy)
        && ctx
            .row
            .as_ref()
            .is_some_and(|row| row.open_order_since.is_some());
    let mut cycle = match (serving, ctx.staged_from) {
        // A certificate about to start serving is not absent, and asking for
        // another now would only produce a duplicate.
        (None, Some(from)) if !ctx.force => chain::Cycle::Idle {
            next_cycle_at: from,
            open_order,
        },
        // spec: CHAIN#cycles
        // What the proxy holds for the hostname could not be read.
        // That is not an absence: starting a cycle on it would have Canopy
        // asked to replace a certificate the proxy may be serving perfectly
        // well, which is the early replacement a cycle exists to avoid. An
        // operator retry still starts one, since the operator can see what the
        // runtime cannot.
        (None, _) if ctx.proxy_unreadable && !ctx.force => chain::Cycle::Idle {
            next_cycle_at: i64::MAX,
            open_order,
        },
        _ => chain::resolve(&chain::Inputs {
            chain: &strategies,
            now,
            serving,
            expired_at: ctx.expired_at,
            row: ctx.row.as_ref(),
            canopy_not_enrolled: ctx.snap.env.canopy_not_enrolled,
            force: ctx.force,
        }),
    };
    // A renewal just issued, whose validity the local clock has not reached,
    // leaves the certificate it replaces active and still due. Issuing against
    // it again would produce a duplicate on every tick until it began.
    // spec: TLS#issuance
    if let (chain::Cycle::Running(r), Some(from)) = (&cycle, ctx.staged_from)
        && matches!(r.responsible, Strategy::Acme | Strategy::Tailscale)
        && !ctx.force
    {
        cycle = chain::Cycle::Idle {
            next_cycle_at: from,
            open_order,
        };
    }

    // spec: TCAN#collection
    // A refusal recorded for this cycle moved the hostname on, and it stays
    // with the later strategy until the next cycle: collecting a renewal Canopy
    // has refused would ask it again on every tick for nothing.
    let refused = match (&ctx.row, serving) {
        (Some(row), Some(serving)) => {
            row.identity == serving.identity && row.retry_not_before.is_some()
        }
        _ => false,
    };
    // The after-failure cadence holds for collection as much as for a first
    // request: an answer that refused or rejected what was asked is not asked
    // again sooner for being asked by the other path.
    let waiting = ctx
        .row
        .as_ref()
        .and_then(|row| row.retry_not_before)
        .is_some_and(|until| until > now)
        && !ctx.force;
    let collect_canopy = strategies.contains(&Strategy::Canopy)
        && ctx.canopy.applies()
        && !ctx.snap.env.canopy_not_enrolled
        && !waiting
        && match &cycle {
            // An order Canopy has not answered for is outstanding whoever is
            // serving the hostname meanwhile, which is how a replacement for a
            // revoked certificate goes on being asked for while the proxy serves
            // the hostname. One fact, recorded in one place: a refusal clears it,
            // and the hostname then stays where it is until the next cycle. A
            // new key that replaced one Canopy asked to have replaced is asked
            // about the same way.
            // spec: TCAN#revocation
            // spec: TCAN#key-replacement
            chain::Cycle::Running(r) => {
                r.open_order
                    || (!refused
                        && matches!(
                            ctx.serving,
                            Some((
                                _,
                                ServingSource::Store {
                                    origin: TlsCertOrigin::Canopy,
                                    ..
                                },
                                _
                            ))
                        ))
            }
            chain::Cycle::Idle { open_order, .. } => *open_order,
        };

    let proxy_from = match (&cycle, ctx.staged_from) {
        // A certificate is staged and starts serving at its own time, so no
        // strategy is working on the hostname and none is being waited for.
        // Holding the proxy back for one would leave the hostname serving
        // nothing at all until the staged certificate started: the endpoint
        // must not serve that certificate early, so the proxy is all the
        // hostname has meanwhile.
        // spec: CHAIN#proxy-strategies
        (chain::Cycle::Idle { .. }, Some(_))
            if serving.is_none() && strategies.iter().any(|s| s.is_proxy()) =>
        {
            chain::ProxyFrom::Always
        }
        _ => chain::proxy_from(&strategies, serving, &cycle),
    };

    ChainDecision {
        act: act(ctx, &cycle),
        strategies,
        cycle,
        collect_canopy,
        proxy_from,
        replacing_when_idle: serving.map_or(chain::Identity::NONE, |s| s.identity),
        canopy: ctx.canopy.clone(),
        dns: ctx.dns.clone(),
        serving: ctx.serving.map(|(_, source, _)| source),
        renewal: ctx.serving.map(|(s, _, source)| (s.renewal_point, source)),
        proxy: ctx.proxy.clone(),
        row: ctx.row.clone(),
        last_error: ctx.last_error.clone(),
        csr_rejected: ctx.csr_rejected,
    }
}

/// What the responsible strategy has the runtime do now.
// spec: TLS#issuance
fn act(ctx: &ChainContext<'_>, cycle: &chain::Cycle) -> ChainAct {
    let running = match cycle {
        chain::Cycle::Running(r) if !r.responsible.is_proxy() => r,
        _ => return ChainAct::Wait,
    };
    // spec: TLS#retry-blocks-and-retries
    if let Some(reason) = &ctx.retry_block {
        return ChainAct::Blocked {
            reason: reason.clone(),
        };
    }
    match running.responsible {
        Strategy::Canopy => {
            if !ctx.canopy.applies() {
                return ChainAct::CannotAsk(Obstacle::CanopyDoesNotApply);
            }
            if ctx.snap.env.canopy_not_enrolled {
                return ChainAct::CannotAsk(Obstacle::NotEnrolled);
            }
            // spec: CHAIN#hostnames-with-no-certificate
            // A refusal is asked again at the after-failure cadence, not on
            // every tick. An open order is collected on every tick, and an
            // operator retry asks at once.
            match ctx
                .row
                .as_ref()
                .filter(|row| row.identity == running.identity)
                .and_then(|row| row.retry_not_before)
            {
                Some(until) if until > ctx.snap.now && !running.open_order && !ctx.force => {
                    ChainAct::Debounced { until }
                }
                _ => ChainAct::AskCanopy,
            }
        }
        Strategy::Acme => match ctx.dns {
            DnsCover::Unread => ChainAct::Undetermined,
            DnsCover::None => ChainAct::CannotAsk(Obstacle::NoZone),
            DnsCover::Provider(_) if ctx.snap.settings.contact_email.is_empty() => {
                ChainAct::NoContactEmail
            }
            DnsCover::Provider(_) => issue(ctx, running),
        },
        Strategy::Tailscale if ctx.tailnet_stale => ChainAct::CannotAsk(Obstacle::TailnetStale),
        Strategy::Tailscale => issue(ctx, running),
        Strategy::Internal | Strategy::Http01 => ChainAct::Wait,
    }
}

fn issue(ctx: &ChainContext<'_>, running: &chain::Running) -> ChainAct {
    if ctx.force {
        return ChainAct::Issue;
    }
    let since = (!running.identity.is_none()).then_some(running.since);
    match debounce_until(ctx.snap, ctx.hostname, running.responsible, since) {
        Some(until) => ChainAct::Debounced { until },
        None => ChainAct::Issue,
    }
}

/// Compute the renewal trigger time for `cert`. Prefer the CA's ARI
/// suggested-window start; fall back to the 1/3-of-lifetime mark.
// spec: TLS#renewal
pub fn next_renewal_at(cert: &TlsCertificate) -> (i64, NextSource) {
    if let Some(start) = cert.ari_window_start {
        return (start, NextSource::Ari);
    }
    (
        renewal_point_for(cert.not_before, cert.not_after),
        NextSource::Fallback,
    )
}

/// The moment a third of a certificate's lifetime remains, which is when a
/// certificate with no CA-suggested window is due for renewal. A certificate
/// whose validity is unrecorded or empty is never due: the caller filters the
/// case, and a far-future time keeps the decision logic from accidentally
/// firing.
// spec: CHAIN#cycles
pub fn renewal_point_for(not_before: Option<i64>, not_after: Option<i64>) -> i64 {
    let (Some(nb), Some(na)) = (not_before, not_after) else {
        return i64::MAX;
    };
    if na <= nb {
        return i64::MAX;
    }
    let lifetime = na - nb;
    nb + lifetime * (RENEW_AT_FRACTION_DEN - RENEW_AT_FRACTION_NUM) / RENEW_AT_FRACTION_DEN
}

/// When a strategy that failed for the hostname may be tried again, if its
/// latest attempt failed less than the after-failure interval ago.
///
/// Another strategy's failure holds nothing back, and neither does one from
/// before `since`: an operator retry starts the cycle again without waiting out
/// what failed before it.
// spec: TLS#after-failure-interval
fn debounce_until(
    snap: &Snapshot,
    hostname: &str,
    strategy: Strategy,
    since: Option<i64>,
) -> Option<i64> {
    let last = snap
        .attempts
        .iter()
        .find(|a| a.hostname == hostname && a.strategy.is_none_or(|s| s == strategy))?;
    if last.outcome != AttemptOutcome::Failure {
        return None;
    }
    let finished = last.finished_at.unwrap_or(last.started_at);
    if since.is_some_and(|since| last.started_at < since) {
        return None;
    }
    let until = finished + AUTO_RETRY_DEBOUNCE_SECS;
    (until > snap.now).then_some(until)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::site_ingresses::TlsProvider;
    use crate::runtime::tls::{
        AttemptOutcome, AttemptTrigger, DnsProviderKind, KeyType, RetryBlockSource, TlsCertOrigin,
        TlsCertState,
    };

    fn fake_cert(hostname: &str, id: i64, not_before: i64, not_after: i64) -> TlsCertificate {
        TlsCertificate {
            id,
            hostname: hostname.to_owned(),
            requested_hostnames: None,
            state: TlsCertState::Active,
            origin: TlsCertOrigin::AcmeDns,
            cert_pem: Some(super::super::test_support::self_signed_pem(&[hostname])),
            csr_pem: None,
            key_ciphertext: vec![0u8; 32],
            key_type: KeyType::EcdsaP256,
            issuer: Some("Let's Encrypt".to_owned()),
            not_before: Some(not_before),
            not_after: Some(not_after),
            serial: Some("01".to_owned()),
            self_signed: false,
            note: None,
            acme_account_id: None,
            ari_window_start: None,
            ari_window_end: None,
            ari_polled_at: None,
            created_at: not_before,
            updated_at: not_before,
            renews: None,
        }
    }

    fn provider(name: &str, zones: Option<&[&str]>) -> DnsProviderSummary {
        DnsProviderSummary {
            name: name.to_owned(),
            kind: DnsProviderKind::Route53,
            created_at: 0,
            updated_at: 0,
            zones: zones.map(|zones| zones.iter().map(|z| (*z).to_owned()).collect()),
        }
    }

    fn site(name: &str, hostname: &str, mode: TlsProvider) -> SiteTls {
        SiteTls {
            name: SiteIngressName::new(name).unwrap(),
            hostname: hostname.to_owned(),
            mode,
            stale: false,
            tailnet: mode == TlsProvider::Tailscale,
            attached: true,
            http: true,
        }
    }

    /// The hostnames the tests decide for.
    const HOSTNAMES: [&str; 5] = [
        "host.example.com",
        "shop.example.com",
        "app.example.com",
        "servedir.localhost",
        "host.tail1234.ts.net",
    ];

    fn proxy_holding_nothing(hostnames: &[&str]) -> BTreeMap<String, ProxyHolding> {
        hostnames
            .iter()
            .map(|hostname| ((*hostname).to_owned(), ProxyHolding::Nothing))
            .collect()
    }

    /// Each DNS provider a policy names holds `example.com`, and there is no
    /// other.
    fn snap(
        policies: Vec<TlsPolicyRow>,
        certs: Vec<TlsCertificate>,
        attempts: Vec<TlsCertAttempt>,
        blocks: Vec<TlsCertRetryBlock>,
        force_retries: Vec<TlsCertForceRetry>,
        contact_email: &str,
        now: i64,
    ) -> Snapshot {
        let index = SanIndex::parsed(&certs);
        let positions = positions(&certs);
        let dns_providers = policies
            .iter()
            .filter_map(|p| Some(provider(p.dns_provider.as_deref()?, Some(&["example.com"]))))
            .collect();
        Snapshot {
            policies,
            certificates: certs,
            attempts,
            retry_blocks: blocks,
            force_retries,
            chain_rows: vec![],
            sites: vec![],
            dns_providers,
            settings: TlsSettings {
                contact_email: contact_email.to_owned(),
                cert_profile: None,
                updated_at: now,
            },
            env: ChainEnv {
                known: true,
                proxy: proxy_holding_nothing(&HOSTNAMES),
                ..ChainEnv::none()
            },
            now,
            index,
            confirmed: Default::default(),
            positions,
        }
    }

    /// A snapshot carrying only certificates, for the matcher tests. Goes
    /// through `snap`, which indexes the certificates by parsing them as the
    /// sweep would.
    fn certs_snap(certs: Vec<TlsCertificate>, now: i64) -> Snapshot {
        snap(vec![], certs, vec![], vec![], vec![], "ops@x", now)
    }

    fn policy_acme(hostname: &str, provider: &str) -> TlsPolicyRow {
        TlsPolicyRow {
            dns_provider: Some(provider.to_owned()),
            ..policy(hostname, Strategy::Acme)
        }
    }

    fn policy(hostname: &str, strategy: Strategy) -> TlsPolicyRow {
        TlsPolicyRow {
            hostname: hostname.to_owned(),
            strategy,
            dns_provider: None,
            updated_at: 0,
        }
    }

    fn attempt(hostname: &str, outcome: AttemptOutcome, finished_at: i64) -> TlsCertAttempt {
        TlsCertAttempt {
            id: 1,
            hostname: hostname.to_owned(),
            strategy: Some(Strategy::Acme),
            triggered_by: AttemptTrigger::OnDemand,
            started_at: finished_at - 1,
            finished_at: Some(finished_at),
            outcome,
            cert_id: None,
            error: if outcome == AttemptOutcome::Failure {
                Some("boom".to_owned())
            } else {
                None
            },
        }
    }

    /// A certificate staged ahead of its validity window is not what the
    /// hostname is served, so the control plane must not report it as the
    /// hostname's active certificate either — otherwise the rollup calls the
    /// hostname covered, the scheduler concludes there is nothing to do, and
    /// handshakes fail with no signal anywhere.
    // spec: TLS#serving
    #[test]
    fn a_not_yet_valid_cert_is_not_the_active_cert() {
        let now = 1_000;
        let mut staged = fake_cert("example.com", 1, 0, i64::MAX);
        staged.not_before = Some(now + 86_400);

        assert!(
            find_active_for_hostname(&certs_snap(vec![staged.clone()], now), "example.com", now)
                .is_none(),
            "a staged cert must not be reported as serving",
        );

        // The certificate it was staged to replace is still the active one.
        let mut incumbent = fake_cert("example.com", 2, 0, i64::MAX);
        incumbent.created_at = now - 100;
        let certs = certs_snap(vec![staged, incumbent], now);
        assert_eq!(
            find_active_for_hostname(&certs, "example.com", now)
                .expect("the incumbent still covers the hostname")
                .id,
            2
        );
    }

    /// The in-memory matcher shares the store matcher's rules, including the
    /// exact-label fast path. A row written before the label was made to follow
    /// the certificate claims a name its certificate does not carry, and must
    /// not be served for it.
    // spec: TLS#coverage
    #[test]
    fn find_active_for_hostname_does_not_hand_out_a_non_covering_cert() {
        fn labelled(id: i64, label: &str, sans: &[&str], created_at: i64) -> TlsCertificate {
            let mut cert = fake_cert(label, id, 0, i64::MAX);
            cert.cert_pem = Some(super::super::test_support::self_signed_pem(sans));
            cert.created_at = created_at;
            cert
        }

        // Labelled www.example.com, carries only example.com.
        let mislabelled = vec![labelled(1, "www.example.com", &["example.com"], 200)];
        assert!(
            find_active_for_hostname(&certs_snap(mislabelled, 1_000), "www.example.com", 1_000)
                .is_none(),
            "the label must not stand in for coverage",
        );

        // The certificate that does cover the name wins, despite being older
        // and despite the mislabelled row matching the label exactly.
        let certs = certs_snap(
            vec![
                labelled(1, "www.example.com", &["example.com"], 200),
                labelled(2, "example.com", &["www.example.com"], 100),
            ],
            1_000,
        );
        let found = find_active_for_hostname(&certs, "www.example.com", 1_000)
            .expect("a certificate covers www.example.com");
        assert_eq!(found.id, 2);
    }

    fn chain_of<'a>(st: &'a HostnameState<'_>) -> &'a ChainDecision {
        match &st.decision {
            Decision::Chain(c) => c,
            other => panic!("expected a chain decision, got {other:?}"),
        }
    }

    // spec: CHAIN#default-chain
    #[test]
    fn no_policy_yields_the_default_chain() {
        let s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 1000);
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(
            c.strategies,
            vec![Strategy::Http01],
            "an app with no Canopy type is not given a Canopy window"
        );
        assert_eq!(c.act, ChainAct::Wait, "the proxy carries out HTTP-01");
    }

    // spec: TLS#hostname-state
    #[test]
    fn manual_cert_auto_binds_without_policy() {
        // No policy bound, but a manual cert exists for this hostname.
        // compute_state surfaces the cert via active_cert and leaves it
        // alone until its renewal point.
        let mut cert = fake_cert("host.example.com", 7, 0, 100);
        cert.origin = TlsCertOrigin::Manual;
        let s = snap(vec![], vec![cert], vec![], vec![], vec![], "ops@x", 50);
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert!(matches!(c.cycle, chain::Cycle::Idle { next_cycle_at, .. } if next_cycle_at == 66));
        assert_eq!(st.active_cert.map(|c| c.id), Some(7));
    }

    fn canopy_env(hostname: &str, types: &[&str], canopy_not_enrolled: bool) -> ChainEnv {
        ChainEnv {
            known: true,
            canopy_not_enrolled,
            canopy_types: BTreeMap::from([(
                hostname.to_owned(),
                types.iter().map(|t| (*t).to_owned()).collect(),
            )]),
            proxy: proxy_holding_nothing(&[hostname]),
        }
    }

    // spec: TCAN#applicability-and-availability
    #[test]
    fn a_typed_app_puts_canopy_first_in_the_chain() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 1000);
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(c.strategies, vec![Strategy::Canopy, Strategy::Http01]);
        assert_eq!(c.act, ChainAct::AskCanopy);
        assert_eq!(
            c.canopy,
            CanopyStanding::Applies {
                app_type: Some("tamanu".to_owned())
            }
        );
    }

    // spec: TCAN#requests
    #[test]
    fn apps_of_different_types_on_one_hostname_send_no_type() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 1000);
        s.env = canopy_env("host.example.com", &["tamanu", "other"], false);
        let st = compute_state(&s, "host.example.com");
        assert_eq!(
            chain_of(&st).canopy,
            CanopyStanding::Applies { app_type: None }
        );
    }

    // spec: CHAIN#hostnames-with-no-certificate
    #[test]
    fn a_new_hostname_on_a_host_not_enrolled_goes_straight_to_the_proxy() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 1000);
        s.env = canopy_env("host.example.com", &["tamanu"], true);
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(c.act, ChainAct::Wait);
        assert!(matches!(&c.cycle, chain::Cycle::Running(r) if r.responsible == Strategy::Http01));
    }

    // spec: CHAIN#cycles
    #[test]
    fn a_proxy_held_certificate_is_left_alone_until_its_renewal_point() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 100);
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        s.env.proxy.insert(
            "host.example.com".to_owned(),
            ProxyHolding::Holds(ProxyCert {
                not_before: Some(0),
                not_after: Some(300),
                issuer_kind: "local".to_owned(),
                issuer: None,
                self_signed: false,
            }),
        );
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(c.serving, Some(ServingSource::Proxy));
        assert!(
            matches!(c.cycle, chain::Cycle::Idle { next_cycle_at, .. } if next_cycle_at == 200),
            "enrolling does not start a cycle for a working certificate"
        );
        assert_eq!(c.act, ChainAct::Wait);
    }

    // spec: CHAIN#fall-through
    #[test]
    fn a_proxy_held_certificate_past_its_renewal_point_starts_with_canopy() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 200);
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        s.env.proxy.insert(
            "host.example.com".to_owned(),
            ProxyHolding::Holds(ProxyCert {
                not_before: Some(0),
                not_after: Some(300),
                issuer_kind: "local".to_owned(),
                issuer: None,
                self_signed: false,
            }),
        );
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(c.act, ChainAct::AskCanopy);
        match &c.cycle {
            chain::Cycle::Running(r) => assert_eq!(r.fall_through_at, Some(250)),
            other => panic!("expected a running cycle, got {other:?}"),
        }
    }

    // spec: CHAIN#cycles
    #[test]
    fn an_unreadable_proxy_cache_is_not_a_certificate_and_not_an_absence() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 100);
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        s.env
            .proxy
            .insert("host.example.com".to_owned(), ProxyHolding::Unreadable);
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(c.serving, None);
        assert_eq!(c.proxy, Some(ProxyHolding::Unreadable));
        assert!(
            matches!(c.cycle, chain::Cycle::Idle { .. }),
            "no cycle starts on it, so Canopy is not asked to replace what the proxy may be serving"
        );
        assert_eq!(c.act, ChainAct::Wait);

        // A hostname the proxy holds nothing for is a different answer.
        s.env
            .proxy
            .insert("host.example.com".to_owned(), ProxyHolding::Nothing);
        assert_eq!(
            chain_of(&compute_state(&s, "host.example.com")).act,
            ChainAct::AskCanopy
        );

        // One that was not looked at is not a hostname the proxy holds nothing
        // for either.
        s.env.proxy.remove("host.example.com");
        let st = compute_state(&s, "host.example.com");
        assert!(matches!(chain_of(&st).cycle, chain::Cycle::Idle { .. }));
        assert_eq!(chain_of(&st).act, ChainAct::Wait);
    }

    // spec: TLS#retry-blocks-and-retries
    #[test]
    fn an_operator_retry_starts_a_cycle_the_unreadable_cache_was_deferring() {
        let mut s = snap(
            vec![],
            vec![],
            vec![],
            vec![],
            vec![TlsCertForceRetry {
                hostname: "host.example.com".to_owned(),
                requested_at: 90,
            }],
            "ops@x",
            100,
        );
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        s.env
            .proxy
            .insert("host.example.com".to_owned(), ProxyHolding::Unreadable);
        assert_eq!(
            chain_of(&compute_state(&s, "host.example.com")).act,
            ChainAct::AskCanopy
        );
    }

    // spec: CHAIN#pinned-chains
    #[test]
    fn a_hostname_pinned_to_canopy_never_leaves_it() {
        let mut s = snap(
            vec![policy("host.example.com", Strategy::Canopy)],
            vec![],
            vec![],
            vec![],
            vec![],
            "ops@x",
            1000,
        );
        s.env = canopy_env("host.example.com", &["tamanu"], true);
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(c.strategies, vec![Strategy::Canopy]);
        assert_eq!(c.act, ChainAct::CannotAsk(Obstacle::NotEnrolled));
        assert_eq!(certificate_status(&s, &st), Some(CertStatus::Error));
        s.env.proxy.remove("host.example.com");
        let st = compute_state(&s, "host.example.com");
        assert_eq!(certificate_status(&s, &st), None, "the proxy was not read");
    }

    // spec: CHAIN#pinned-chains
    #[test]
    fn a_hostname_pinned_to_canopy_that_nothing_puts_to_it_cannot_be_asked() {
        let s = snap(
            vec![policy("host.example.com", Strategy::Canopy)],
            vec![],
            vec![],
            vec![],
            vec![],
            "ops@x",
            1000,
        );
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(c.act, ChainAct::CannotAsk(Obstacle::CanopyDoesNotApply));
        assert_eq!(c.canopy, CanopyStanding::DoesNotApply);
    }

    // spec: TLS#retry-blocks-and-retries
    #[test]
    fn a_retry_block_pauses_asking_canopy() {
        let mut s = snap(
            vec![],
            vec![],
            vec![],
            vec![TlsCertRetryBlock {
                hostname: "host.example.com".to_owned(),
                set_at: 0,
                set_by: RetryBlockSource::Operator,
                reason: Some("paused".to_owned()),
            }],
            vec![],
            "ops@x",
            1000,
        );
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        let st = compute_state(&s, "host.example.com");
        assert_eq!(
            chain_of(&st).act,
            ChainAct::Blocked {
                reason: Some("paused".to_owned())
            }
        );
    }

    fn refused_row(open_order_since: Option<i64>) -> TlsChainRow {
        TlsChainRow {
            hostname: "host.example.com".to_owned(),
            row: chain::Row {
                identity: chain::Identity::NONE,
                strategy: Strategy::Canopy,
                since: 0,
                open_order_since,
                retry_not_before: Some(2000),
            },
            last_error: Some("refused".to_owned()),
            csr_rejected: false,
            updated_at: 1000,
        }
    }

    // spec: CHAIN#hostnames-with-no-certificate
    #[test]
    fn a_refused_hostname_is_asked_again_at_the_after_failure_cadence() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 1000);
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        s.chain_rows = vec![refused_row(None)];
        let st = compute_state(&s, "host.example.com");
        assert_eq!(chain_of(&st).act, ChainAct::Debounced { until: 2000 });

        s.now = 2000;
        let st = compute_state(&s, "host.example.com");
        assert_eq!(chain_of(&st).act, ChainAct::AskCanopy);
    }

    // spec: TCAN#collection
    #[test]
    fn an_open_order_is_asked_about_whatever_the_cadence() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 1000);
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        s.chain_rows = vec![refused_row(Some(900))];
        let st = compute_state(&s, "host.example.com");
        assert_eq!(chain_of(&st).act, ChainAct::AskCanopy);
    }

    // spec: TLS#retry-blocks-and-retries
    #[test]
    fn an_operator_retry_bypasses_the_cadence() {
        let mut s = snap(
            vec![],
            vec![],
            vec![],
            vec![],
            vec![TlsCertForceRetry {
                hostname: "host.example.com".to_owned(),
                requested_at: 990,
            }],
            "ops@x",
            1000,
        );
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        s.chain_rows = vec![refused_row(None)];
        let st = compute_state(&s, "host.example.com");
        assert_eq!(chain_of(&st).act, ChainAct::AskCanopy);
    }

    // spec: TLS#retry-blocks-and-retries
    #[test]
    fn a_queued_retry_starts_a_cycle_for_a_working_certificate() {
        let mut cert = fake_cert("host.example.com", 7, 0, 300);
        cert.origin = TlsCertOrigin::Canopy;
        let mut s = snap(
            vec![],
            vec![cert],
            vec![],
            vec![],
            vec![TlsCertForceRetry {
                hostname: "host.example.com".to_owned(),
                requested_at: 90,
            }],
            "ops@x",
            100,
        );
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        let st = compute_state(&s, "host.example.com");
        assert_eq!(chain_of(&st).act, ChainAct::AskCanopy);
    }

    // spec: CHAIN#cycles
    #[test]
    fn a_stored_certificate_outranks_one_the_proxy_holds() {
        let mut cert = fake_cert("host.example.com", 7, 0, 3000);
        cert.origin = TlsCertOrigin::Canopy;
        let mut s = snap(vec![], vec![cert], vec![], vec![], vec![], "ops@x", 100);
        s.env.proxy.insert(
            "host.example.com".to_owned(),
            ProxyHolding::Holds(ProxyCert {
                not_before: Some(0),
                not_after: Some(300),
                issuer_kind: "local".to_owned(),
                issuer: None,
                self_signed: false,
            }),
        );
        let st = compute_state(&s, "host.example.com");
        assert_eq!(
            chain_of(&st).serving,
            Some(ServingSource::Store {
                cert_id: 7,
                origin: TlsCertOrigin::Canopy
            }),
            "the endpoint is consulted ahead of the proxy's own cache"
        );
    }

    #[test]
    fn acme_dns_first_issuance_when_no_cert() {
        let s = snap(
            vec![policy_acme("*", "p")],
            vec![],
            vec![],
            vec![],
            vec![],
            "ops@x",
            1000,
        );
        let st = compute_state(&s, "host.example.com");
        assert_eq!(chain_of(&st).act, ChainAct::Issue);
    }

    #[test]
    fn no_contact_email_blocks_acme_dns() {
        let s = snap(
            vec![policy_acme("*", "p")],
            vec![],
            vec![],
            vec![],
            vec![],
            "",
            1000,
        );
        let st = compute_state(&s, "host.example.com");
        assert_eq!(chain_of(&st).act, ChainAct::NoContactEmail);
    }

    #[test]
    fn retry_block_supersedes_other_signals() {
        let s = snap(
            vec![policy_acme("*", "p")],
            vec![],
            vec![],
            vec![TlsCertRetryBlock {
                hostname: "host.example.com".to_owned(),
                set_at: 100,
                set_by: RetryBlockSource::Operator,
                reason: Some("paused".to_owned()),
            }],
            vec![TlsCertForceRetry {
                hostname: "host.example.com".to_owned(),
                requested_at: 200,
            }],
            "ops@x",
            1000,
        );
        let st = compute_state(&s, "host.example.com");
        assert_eq!(
            chain_of(&st).act,
            ChainAct::Blocked {
                reason: Some("paused".to_owned())
            }
        );
    }

    #[test]
    fn force_retry_overrides_debounce() {
        let now = 1_000_000;
        let last_failed_at = now - 60;
        let s = snap(
            vec![policy_acme("*", "p")],
            vec![],
            vec![attempt(
                "host.example.com",
                AttemptOutcome::Failure,
                last_failed_at,
            )],
            vec![],
            vec![TlsCertForceRetry {
                hostname: "host.example.com".to_owned(),
                requested_at: now - 1,
            }],
            "ops@x",
            now,
        );
        let st = compute_state(&s, "host.example.com");
        assert_eq!(chain_of(&st).act, ChainAct::Issue);
    }

    /// A freshly issued certificate whose `notBefore` has not arrived on this
    /// host's clock is stored but not serving. Reporting it as absent would
    /// have the coordinator issue another every tick — a successful issuance
    /// is never debounced — burning CA rate limits against a certificate that
    /// already exists.
    // spec: TLS#serving
    #[test]
    fn a_staged_cert_is_scheduled_not_reissued() {
        let now = 1_000_000;
        let mut staged = fake_cert("host.example.com", 1, 0, now + 90 * 86_400);
        staged.not_before = Some(now + 3_600);
        let s = snap(
            vec![policy_acme("*", "p")],
            vec![staged],
            vec![attempt(
                "host.example.com",
                AttemptOutcome::Success,
                now - 60,
            )],
            vec![],
            vec![],
            "ops@x",
            now,
        );
        let st = compute_state(&s, "host.example.com");
        assert!(
            st.active_cert.is_none(),
            "a staged cert is not serving, so it is not the active cert",
        );
        let c = chain_of(&st);
        assert_eq!(c.act, ChainAct::Wait);
        assert!(
            matches!(c.cycle, chain::Cycle::Idle { next_cycle_at, .. } if next_cycle_at == now + 3_600),
            "nothing to do until the staged start: {:?}",
            c.cycle
        );
    }

    /// A certificate staged weeks out is not cover: the hostname has no TLS in
    /// the meantime, so suppressing issuance for the whole staging period
    /// would be worse than the duplicate the short-circuit guards against.
    // spec: TLS#serving
    #[test]
    fn a_distantly_staged_cert_does_not_suppress_issuance() {
        let now = 1_000_000;
        let mut staged = fake_cert("host.example.com", 1, 0, now + 365 * 86_400);
        staged.not_before = Some(now + 30 * 86_400);
        let s = snap(
            vec![policy_acme("*", "p")],
            vec![staged],
            vec![],
            vec![],
            vec![],
            "ops@x",
            now,
        );
        assert_eq!(
            chain_of(&compute_state(&s, "host.example.com")).act,
            ChainAct::Issue,
            "the hostname is uncovered"
        );
    }

    /// The renewal path reaches the same re-issuance loop: a renewal whose
    /// `notBefore` the local clock has not reached leaves the expiring
    /// incumbent active and still due, so gating the staged short-circuit on
    /// the hostname being uncovered misses it entirely.
    // spec: TLS#serving
    #[test]
    fn a_staged_renewal_suppresses_reissuance_while_the_incumbent_is_due() {
        let now = 1_000_000;
        // Incumbent well past its renewal threshold.
        let incumbent = fake_cert("host.example.com", 1, now - 89 * 86_400, now + 86_400);
        let mut staged = fake_cert("host.example.com", 2, 0, now + 90 * 86_400);
        staged.not_before = Some(now + 600);
        staged.created_at = now;
        let s = snap(
            vec![policy_acme("*", "p")],
            vec![incumbent, staged],
            vec![attempt(
                "host.example.com",
                AttemptOutcome::Success,
                now - 60,
            )],
            vec![],
            vec![],
            "ops@x",
            now,
        );
        let st = compute_state(&s, "host.example.com");
        assert!(
            st.active_cert.is_some(),
            "the incumbent is still what serves the hostname",
        );
        let c = chain_of(&st);
        assert_eq!(c.act, ChainAct::Wait);
        assert!(
            matches!(c.cycle, chain::Cycle::Idle { next_cycle_at, .. } if next_cycle_at == now + 600),
            "nothing to do until the staged start: {:?}",
            c.cycle
        );
    }

    #[test]
    fn recent_failure_debounces_first_issuance() {
        let now = 1_000_000;
        let last_failed_at = now - 60; // well within 1h debounce
        let s = snap(
            vec![policy_acme("*", "p")],
            vec![],
            vec![attempt(
                "host.example.com",
                AttemptOutcome::Failure,
                last_failed_at,
            )],
            vec![],
            vec![],
            "ops@x",
            now,
        );
        let st = compute_state(&s, "host.example.com");
        assert_eq!(
            chain_of(&st).act,
            ChainAct::Debounced {
                until: last_failed_at + AUTO_RETRY_DEBOUNCE_SECS
            }
        );
    }

    #[test]
    fn cert_within_first_two_thirds_of_lifetime_is_scheduled() {
        let now = 1_000_000;
        // 90-day cert, 80 days remain → well below 1/3 mark, just renewed.
        let cert = fake_cert("host.example.com", 1, now - 10 * 86400, now + 80 * 86400);
        let s = snap(
            vec![policy_acme("host.example.com", "p")],
            vec![cert],
            vec![],
            vec![],
            vec![],
            "ops@x",
            now,
        );
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(c.act, ChainAct::Wait);
        assert!(matches!(c.renewal, Some((at, NextSource::Fallback)) if at > now));
    }

    #[test]
    fn cert_past_one_third_remaining_is_due_for_renewal() {
        let now = 1_000_000;
        // 90-day cert, 25 days remain → past the 1/3 mark, renew.
        let cert = fake_cert("host.example.com", 1, now - 65 * 86400, now + 25 * 86400);
        let s = snap(
            vec![policy_acme("host.example.com", "p")],
            vec![cert],
            vec![],
            vec![],
            vec![],
            "ops@x",
            now,
        );
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(c.act, ChainAct::Issue);
        assert!(matches!(c.renewal, Some((at, NextSource::Fallback)) if at <= now));
    }

    #[test]
    fn wildcard_policy_skips_caddy_internal_hostnames() {
        // A `*` wildcard catches every name in seedling's policy
        // resolver. For `.localhost` etc. that catch must be ignored so
        // Caddy's internal CA still serves the cert.
        let cases = [
            "servedir.localhost",
            "foo.local",
            "bar.internal",
            "single-label",
            "192.168.1.1",
            "::1",
        ];
        for host in cases {
            let s = snap(
                vec![policy_acme("*", "p")],
                vec![],
                vec![],
                vec![],
                vec![],
                "ops@x",
                1000,
            );
            let st = compute_state(&s, host);
            let c = chain_of(&st);
            assert_eq!(
                c.strategies,
                vec![Strategy::Internal],
                "{host} is the proxy's internal CA alone"
            );
            assert!(st.pin.is_none(), "{host} policy should be unresolved");
        }
    }

    // spec: TLS#policies
    #[test]
    fn nothing_moves_an_internal_name_off_the_internal_ca() {
        let s = snap(
            vec![policy_acme("servedir.localhost", "p")],
            vec![],
            vec![],
            vec![],
            vec![],
            "ops@x",
            1000,
        );
        let st = compute_state(&s, "servedir.localhost");
        assert_eq!(chain_of(&st).strategies, vec![Strategy::Internal]);
    }

    #[test]
    fn public_hostname_still_matched_by_wildcard() {
        // Sanity-check the inverse: a public hostname still resolves
        // through the wildcard. The skip is internal-only.
        let s = snap(
            vec![policy_acme("*", "p")],
            vec![],
            vec![],
            vec![],
            vec![],
            "ops@x",
            1000,
        );
        let st = compute_state(&s, "app.example.com");
        assert_eq!(chain_of(&st).act, ChainAct::Issue);
    }

    #[test]
    fn ari_window_takes_precedence_over_fallback() {
        let now = 1_000_000;
        // ARI says renew at now+1 day even though the cert is fresh.
        let mut cert = fake_cert("host.example.com", 1, now - 86400, now + 89 * 86400);
        cert.ari_window_start = Some(now + 86400);
        let s = snap(
            vec![policy_acme("host.example.com", "p")],
            vec![cert],
            vec![],
            vec![],
            vec![],
            "ops@x",
            now,
        );
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(c.act, ChainAct::Wait);
        assert_eq!(c.renewal, Some((now + 86400, NextSource::Ari)));
    }

    fn held_by_proxy(not_before: i64, not_after: i64) -> ProxyHolding {
        ProxyHolding::Holds(ProxyCert {
            not_before: Some(not_before),
            not_after: Some(not_after),
            issuer_kind: "acme-v02.api.letsencrypt.org-directory".to_owned(),
            issuer: None,
            self_signed: false,
        })
    }

    /// The endpoint must not serve a staged certificate before it starts, so
    /// holding the proxy back as well would leave the hostname with nothing at
    /// all for the whole staging window.
    // spec: CHAIN#proxy-strategies
    // spec: TLS#serving
    #[test]
    fn a_hostname_waiting_for_a_staged_certificate_is_not_held_back() {
        let now = 1_000_000;
        let mut staged = fake_cert("host.example.com", 1, 0, now + 90 * 86_400);
        staged.not_before = Some(now + 3_600);
        let mut s = snap(vec![], vec![staged], vec![], vec![], vec![], "ops@x", now);
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        s.env
            .proxy
            .insert("host.example.com".to_owned(), ProxyHolding::Nothing);

        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(
            c.proxy_from,
            chain::ProxyFrom::Always,
            "nothing is working on the hostname, so nothing is holding the proxy back"
        );
        assert_eq!(
            super::super::serve::endpoint_gate(c),
            super::super::serve::FallThrough::Allow,
            "withholding here would fail every handshake until the staged certificate started"
        );
    }

    // spec: CHAIN#proxy-strategies
    #[test]
    fn a_staged_certificate_lets_no_proxy_order_for_a_chain_without_a_proxy_strategy() {
        use super::super::serve::{FallThrough, endpoint_gate};

        let now = 1_000_000;
        let public = "host.example.com";
        let tailnet = "host.tail1234.ts.net";
        let cases = [
            (
                public,
                vec![policy(public, Strategy::Canopy)],
                Strategy::Canopy,
            ),
            (public, vec![policy_acme(public, "p")], Strategy::Acme),
            (tailnet, vec![], Strategy::Tailscale),
        ];
        for (host, policies, only) in cases {
            let mut staged = fake_cert(host, 1, 0, now + 90 * 86_400);
            staged.not_before = Some(now + 3_600);
            let mut s = snap(policies, vec![staged], vec![], vec![], vec![], "ops@x", now);
            s.env = canopy_env(host, &["tamanu"], false);
            s.sites = vec![site("tailscale", tailnet, TlsProvider::Tailscale)];
            s.env.proxy.insert(host.to_owned(), ProxyHolding::Nothing);

            let st = compute_state(&s, host);
            let c = chain_of(&st);
            assert_eq!(c.strategies, [only]);
            assert!(matches!(c.cycle, chain::Cycle::Idle { .. }));
            assert_eq!(c.proxy_from, chain::ProxyFrom::Never, "{only}");
            assert_eq!(
                endpoint_gate(c),
                FallThrough::Withhold,
                "the proxy would order over HTTP-01 for a chain of {only}"
            );
        }
    }

    // spec: CHAIN#proxy-strategies
    #[test]
    fn the_proxy_is_held_to_the_point_canopy_falls_through() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 100);
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        s.env
            .proxy
            .insert("host.example.com".to_owned(), held_by_proxy(0, 600));
        let st = compute_state(&s, "host.example.com");
        let ratio = chain_of(&st).proxy_renewal_ratio().expect("held back");
        // Renewal at 400, Canopy falls through at 500, a sixth of 600 left.
        assert!((ratio - 100.0 / 600.0).abs() < 1e-9);
    }

    // spec: CHAIN#proxy-strategies
    #[test]
    fn a_proxy_that_may_order_keeps_its_own_schedule() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 100);
        s.env = canopy_env("host.example.com", &[], false);
        s.env
            .proxy
            .insert("host.example.com".to_owned(), held_by_proxy(0, 600));
        let st = compute_state(&s, "host.example.com");
        assert_eq!(chain_of(&st).proxy_renewal_ratio(), None);
    }

    // spec: CHAIN#pinned-chains
    #[test]
    fn a_hostname_pinned_to_canopy_holds_the_proxy_to_the_last_moment() {
        let mut s = snap(
            vec![policy("host.example.com", Strategy::Canopy)],
            vec![],
            vec![],
            vec![],
            vec![],
            "ops@x",
            100,
        );
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        s.env
            .proxy
            .insert("host.example.com".to_owned(), held_by_proxy(0, 600));
        let st = compute_state(&s, "host.example.com");
        assert_eq!(chain_of(&st).proxy_renewal_ratio(), Some(MIN_RENEWAL_RATIO));
    }

    // spec: TCAN#collection
    // spec: CHAIN#refusal-handling
    #[test]
    fn a_renewal_canopy_refused_is_not_collected_on_every_tick() {
        let mut cert = fake_cert("host.example.com", 7, 0, 300);
        cert.origin = TlsCertOrigin::Canopy;
        let mut s = snap(vec![], vec![cert], vec![], vec![], vec![], "ops@x", 250);
        s.env = canopy_env("host.example.com", &["tamanu"], false);

        // At the renewal point and inside Canopy's window, the held chain is
        // collected on every tick.
        let st = compute_state(&s, "host.example.com");
        assert!(chain_of(&st).collect_canopy);

        // Once Canopy refuses, the hostname has passed on and stays there.
        s.chain_rows = vec![TlsChainRow {
            hostname: "host.example.com".to_owned(),
            row: chain::Row {
                identity: chain::Identity {
                    cert_id: Some(7),
                    not_after: Some(300),
                },
                strategy: Strategy::Http01,
                since: 240,
                open_order_since: None,
                retry_not_before: Some(3840),
            },
            last_error: Some("refused".to_owned()),
            csr_rejected: false,
            updated_at: 240,
        }];
        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert!(!c.collect_canopy);
        assert_eq!(c.act, ChainAct::Wait, "the proxy is responsible now");
    }

    // spec: TCAN#revocation
    // spec: CHAIN#return-to-the-first-strategy
    #[test]
    fn a_replacement_canopy_has_not_answered_for_is_asked_about_again() {
        // What a revocation leaves behind: the revoked certificate recorded as
        // the one being replaced, the hostname passed to the proxy, and the
        // replacement outstanding.
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 250);
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        s.chain_rows = vec![TlsChainRow {
            hostname: "host.example.com".to_owned(),
            row: chain::Row {
                identity: chain::Identity {
                    cert_id: Some(7),
                    not_after: Some(300),
                },
                strategy: Strategy::Http01,
                since: 240,
                open_order_since: Some(240),
                retry_not_before: None,
            },
            last_error: Some("revoked".to_owned()),
            csr_rejected: false,
            updated_at: 240,
        }];

        let st = compute_state(&s, "host.example.com");
        let c = chain_of(&st);
        assert_eq!(c.act, ChainAct::Wait, "the proxy serves the hostname now");
        assert!(
            c.collect_canopy,
            "but the replacement Canopy has not answered for is still asked about"
        );

        // Canopy refuses the replacement: the hostname stays where it is until
        // the next cycle rather than asking again for ever.
        s.chain_rows[0].row.open_order_since = None;
        s.chain_rows[0].row.retry_not_before = Some(3840);
        assert!(!chain_of(&compute_state(&s, "host.example.com")).collect_canopy);
        s.now = 4000;
        assert!(
            !chain_of(&compute_state(&s, "host.example.com")).collect_canopy,
            "nor once the after-failure cadence has lapsed"
        );
    }

    // spec: CHAIN#cycles
    // spec: TLS#retry-blocks-and-retries
    #[test]
    fn what_a_cycle_starting_now_replaces_is_one_answer() {
        let mut cert = fake_cert("host.example.com", 7, 0, 300);
        cert.origin = TlsCertOrigin::Canopy;

        // Nothing running: a retry replaces what is serving, so that the cycle
        // it records is the one the next decision resolves against.
        let mut s = snap(vec![], vec![cert], vec![], vec![], vec![], "ops@x", 100);
        s.env = canopy_env("host.example.com", &["tamanu"], false);
        let idle = chain_of(&compute_state(&s, "host.example.com")).replacing();
        assert_eq!(idle.cert_id, Some(7));

        // A cycle running replaces what it was already replacing, whether or not
        // that certificate is still being served.
        s.now = 250;
        let running = chain_of(&compute_state(&s, "host.example.com")).replacing();
        assert_eq!(running.cert_id, Some(7));

        // And a hostname that has never had one replaces nothing.
        let bare = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 100);
        assert_eq!(
            chain_of(&compute_state(&bare, "host.example.com")).replacing(),
            chain::Identity::NONE
        );
    }

    // spec: CHAIN#cycles
    #[test]
    fn a_snapshot_without_the_chains_facts_decides_no_chain() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 1000);
        s.env = ChainEnv::none();

        // A hostname that would be on the default chain, and one pinned to
        // Canopy: neither is decided from facts nobody gathered.
        assert!(matches!(
            compute_state(&s, "host.example.com").decision,
            Decision::Undecided
        ));
        s.policies = vec![policy("host.example.com", Strategy::Canopy)];
        assert!(matches!(
            compute_state(&s, "host.example.com").decision,
            Decision::Undecided
        ));
    }

    // spec: CHAIN#default-chain
    // spec: CHAIN#strategy-admission
    #[test]
    fn a_strategy_is_in_the_chain_where_it_admits_the_hostname() {
        let host = "shop.example.com";
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 1000);
        s.dns_providers = vec![provider("p", Some(&["example.com"]))];
        assert_eq!(
            chain_of(&compute_state(&s, host)).strategies,
            [Strategy::Acme, Strategy::Http01]
        );
        s.sites = vec![site("front", host, TlsProvider::Auto)];
        let st = compute_state(&s, host);
        assert_eq!(
            chain_of(&st).strategies,
            [Strategy::Canopy, Strategy::Acme, Strategy::Http01]
        );
        assert_eq!(
            chain_of(&st).canopy,
            CanopyStanding::Applies { app_type: None },
            "a site ingress has no type to send"
        );
        s.dns_providers = vec![provider("p", Some(&["example.net"]))];
        assert_eq!(
            chain_of(&compute_state(&s, host)).strategies,
            [Strategy::Canopy, Strategy::Http01]
        );
    }

    // spec: CHAIN#strategy-admission
    #[test]
    fn a_provider_never_read_is_waited_for_rather_than_passed_over() {
        let mut s = snap(vec![], vec![], vec![], vec![], vec![], "ops@x", 1000);
        s.dns_providers = vec![provider("p", None)];
        let st = compute_state(&s, "shop.example.com");
        let c = chain_of(&st);
        assert_eq!(c.strategies, [Strategy::Acme, Strategy::Http01]);
        assert_eq!(c.act, ChainAct::Undetermined);
        assert_eq!(
            c.proxy_from,
            chain::ProxyFrom::Unknown,
            "the proxy does not order meanwhile"
        );
    }

    // spec: TLS#dns-providers
    #[test]
    fn the_longest_zone_covering_the_hostname_decides_the_provider() {
        let zones: [(&str, Option<&[&str]>); 4] = [
            ("a", Some(&["example.com"])),
            ("b", Some(&["shop.example.com", "ample.com"])),
            ("c", Some(&["shop.example.com"])),
            ("d", None),
        ];
        let all: Vec<_> = zones.iter().map(|(n, z)| provider(n, *z)).collect();
        let cover = |only, host| dns_cover(&all, only, host);
        let held_by = |name: &str| DnsCover::Provider(name.to_owned());
        assert_eq!(cover(None, "www.SHOP.example.com"), held_by("b"));
        assert_eq!(cover(None, "shop.example.com"), held_by("b"));
        assert_eq!(cover(None, "myshop.example.com"), held_by("a"));
        assert_eq!(cover(Some("c"), "a.shop.example.com"), held_by("c"));
        assert_eq!(
            cover(Some("c"), "www.example.com"),
            DnsCover::None,
            "the one named was read and holds no covering zone"
        );
        assert_eq!(
            cover(None, "notexample.com"),
            DnsCover::Unread,
            "one that was never read may hold it"
        );
    }

    // spec: CHAIN#pinned-chains
    // spec: TLS#conflicting-pins
    #[test]
    fn a_site_ingresses_mode_pins_ahead_of_a_wildcard_policy() {
        let host = "shop.example.com";
        let mut s = snap(
            vec![policy("*", Strategy::Http01)],
            vec![],
            vec![],
            vec![],
            vec![],
            "ops@x",
            1000,
        );
        s.sites = vec![site("front", host, TlsProvider::Internal)];
        let st = compute_state(&s, host);
        assert_eq!(chain_of(&st).strategies, [Strategy::Internal]);
        let pin = st.pin.unwrap();
        assert!(matches!(pin.source, PinSource::SiteIngress(name) if name.as_str() == "front"));

        s.sites[0].mode = TlsProvider::Auto;
        let st = compute_state(&s, host);
        assert_eq!(chain_of(&st).strategies, [Strategy::Http01]);
        assert!(matches!(st.pin.unwrap().source, PinSource::Policy(p) if p.hostname == "*"));

        // One that declares nothing pins nothing.
        s.sites[0].mode = TlsProvider::Internal;
        s.sites[0].http = false;
        assert_eq!(
            chain_of(&compute_state(&s, host)).strategies,
            [Strategy::Http01]
        );
    }

    // spec: TLS#dns-providers
    #[test]
    fn the_provider_a_policy_names_holds_for_a_site_ingresses_pin_too() {
        let host = "shop.example.com";
        let mut s = snap(
            vec![policy_acme("*.example.com", "z")],
            vec![],
            vec![],
            vec![],
            vec![],
            "ops@x",
            1000,
        );
        s.dns_providers
            .insert(0, provider("a", Some(&["example.com"])));
        s.sites = vec![site("front", host, TlsProvider::Acme)];
        let st = compute_state(&s, host);
        assert_eq!(st.pin.unwrap().dns_provider, Some("z"));
        assert_eq!(chain_of(&st).dns, DnsCover::Provider("z".to_owned()));
    }

    // spec: TLS#tailnet-name
    // spec: TLS#tailscale-certificates
    #[test]
    fn a_tailnet_name_is_tailscales_whatever_pins_it() {
        let host = "host.tail1234.ts.net";
        let mut s = snap(
            vec![policy(host, Strategy::Http01)],
            vec![],
            vec![],
            vec![],
            vec![],
            "ops@x",
            1000,
        );
        s.sites = vec![site("tailscale", host, TlsProvider::Tailscale)];
        let st = compute_state(&s, host);
        assert!(st.pin.is_none());
        assert_eq!(chain_of(&st).strategies, [Strategy::Tailscale]);
        assert_eq!(chain_of(&st).act, ChainAct::Issue);

        s.sites[0].stale = true;
        assert_eq!(
            chain_of(&compute_state(&s, host)).act,
            ChainAct::CannotAsk(Obstacle::TailnetStale)
        );
    }

    // spec: CHAIN#proxy-strategies
    #[test]
    fn a_hostname_moved_to_the_internal_ca_keeps_its_public_certificate_until_due() {
        let host = "shop.example.com";
        let mut s = snap(
            vec![policy(host, Strategy::Internal)],
            vec![],
            vec![],
            vec![],
            vec![],
            "ops@x",
            100,
        );
        let ProxyHolding::Holds(held) = held_by_proxy(0, 600) else {
            unreachable!()
        };
        s.env.proxy.insert(
            host.to_owned(),
            ProxyHolding::Holds(ProxyCert {
                issuer_kind: "acme-v02.api.letsencrypt.org-directory".to_owned(),
                ..held
            }),
        );
        let st = compute_state(&s, host);
        assert_eq!(chain_of(&st).proxy_issuer(), ProxyIssuer::Public);
        assert_eq!(
            chain_of(&st).proxy_renewal_ratio(),
            Some(MIN_RENEWAL_RATIO),
            "the proxy must not renew it from the public CA"
        );
        s.now = 400;
        let st = compute_state(&s, host);
        assert_eq!(chain_of(&st).proxy_issuer(), ProxyIssuer::InternalCa);
    }

    fn store_cert(db: &Db, sans: &[&str]) -> i64 {
        store::insert_certificate(
            db,
            store::NewCertificate {
                hostname: "label.example.com",
                requested_hostnames: None,
                state: TlsCertState::Active,
                origin: TlsCertOrigin::Manual,
                cert_pem: Some(&super::super::test_support::self_signed_pem(sans)),
                csr_pem: None,
                key_ciphertext: b"key",
                key_type: KeyType::EcdsaP256,
                metadata: store::CertMetadata {
                    not_before: Some(Timestamp::now().as_second() - 86_400),
                    not_after: Some(Timestamp::now().as_second() + 86_400),
                    ..Default::default()
                },
                note: None,
                acme_account_id: None,
                renews: None,
            },
        )
        .unwrap()
    }

    /// The snapshot reads every active certificate row anyway, so one missing from
    /// the index is parsed there rather than going unseen until the sweep.
    // spec: TLS#serving
    #[test]
    fn a_snapshot_finds_an_active_certificate_missing_from_the_index() {
        let db = Db::open_in_memory().unwrap();
        let id = store_cert(&db, &["example.com"]);
        db.conn
            .execute("DELETE FROM tls_cert_index WHERE cert_id = ?1", [id])
            .unwrap();

        let snap = Snapshot::load(&db, ChainEnv::none()).unwrap();
        assert_eq!(
            find_active_for_hostname(&snap, "example.com", snap.now).map(|c| c.id),
            Some(id)
        );
    }

    /// The snapshot confirms the index's choice against the certificate, as
    /// the serving lookup does, and passes over one its PEM contradicts.
    // spec: TLS#serving
    // spec: TLS#coverage
    #[test]
    fn a_snapshot_passes_over_an_index_entry_the_pem_contradicts() {
        let db = Db::open_in_memory().unwrap();
        let covering = store_cert(&db, &["example.com"]);
        let other = store_cert(&db, &["other.example.com"]);
        db.conn
            .execute(
                "INSERT INTO tls_cert_sans (cert_id, san) VALUES (?1, 'example.com')",
                [other],
            )
            .unwrap();

        let snap = Snapshot::load(&db, ChainEnv::none()).unwrap();
        assert_eq!(
            find_active_for_hostname(&snap, "example.com", snap.now).map(|c| c.id),
            Some(covering)
        );
    }

    /// Self-issuance is read from the certificate, not the stored column, which
    /// rows written before its derivation was corrected hold wrongly. The
    /// serving lookup already read it from the certificate; the two matchers
    /// have to agree.
    // spec: TLS#certificate-selection
    #[test]
    fn a_snapshot_ranks_by_the_certificates_own_self_issuance() {
        let db = Db::open_in_memory().unwrap();
        let ca_issued = store::insert_certificate(
            &db,
            store::NewCertificate {
                hostname: "example.com",
                requested_hostnames: None,
                state: TlsCertState::Active,
                origin: TlsCertOrigin::Manual,
                cert_pem: Some(&super::super::test_support::ca_signed_pem(&["example.com"])),
                csr_pem: None,
                key_ciphertext: b"key",
                key_type: KeyType::EcdsaP256,
                metadata: store::CertMetadata {
                    not_before: Some(Timestamp::now().as_second() - 86_400),
                    not_after: Some(Timestamp::now().as_second() + 86_400),
                    ..Default::default()
                },
                note: None,
                acme_account_id: None,
                renews: None,
            },
        )
        .unwrap();
        // Newer and self-signed, but its column says otherwise.
        let legacy = store_cert(&db, &["example.com"]);
        db.conn
            .execute(
                "UPDATE tls_certificates SET self_signed = 0 WHERE id = ?1",
                [legacy],
            )
            .unwrap();

        let snap = Snapshot::load(&db, ChainEnv::none()).unwrap();
        assert_eq!(
            find_active_for_hostname(&snap, "example.com", snap.now).map(|c| c.id),
            Some(ca_issued)
        );
        assert_eq!(
            store::find_active_for_hostname(&db, "example.com")
                .unwrap()
                .map(|c| c.id),
            Some(ca_issued)
        );
    }

    /// History is never pruned, so a snapshot loads what a decision or the
    /// rollup can use rather than every certificate ever stored: the active
    /// ones, and whatever a loaded attempt produced, which the rollup reports
    /// as last issued even once it has been superseded.
    #[test]
    fn a_snapshot_loads_active_certificates_and_those_attempts_produced() {
        let db = Db::open_in_memory().unwrap();
        let forgotten = store_cert(&db, &["example.com"]);
        let issued = store_cert(&db, &["example.com"]);
        let attempt =
            store::insert_attempt(&db, "example.com", Strategy::Acme, AttemptTrigger::Manual)
                .unwrap();
        store::finalize_attempt(&db, attempt, AttemptOutcome::Success, Some(issued), None).unwrap();
        let current = store_cert(&db, &["example.com"]);
        db.conn
            .execute(
                "UPDATE tls_certificates SET state = 'superseded' WHERE id IN (?1, ?2)",
                [forgotten, issued],
            )
            .unwrap();

        let snap = Snapshot::load(&db, ChainEnv::none()).unwrap();
        let loaded: Vec<i64> = snap.certificates.iter().map(|c| c.id).collect();
        assert_eq!(loaded, vec![current, issued]);

        let state = compute_state(&snap, "example.com");
        assert_eq!(state.active_cert.map(|c| c.id), Some(current));
        assert_eq!(state.last_success_cert.map(|c| c.id), Some(issued));
    }
}
