//! The runtime's own issuance: ACME DNS-01 and Tailscale.
//!
//! Seedling (not Caddy) is in control of when certs get issued. This module
//! acts on what [`super::state`] decides, for the strategies the runtime
//! carries out itself, and serialises the flows through a single mutex so we
//! never run parallel orders against the CA. Canopy is asked on its report
//! tick instead, from the same decisions.
//!
//! Two entry points:
//!
//! - [`Coordinator::drive`]: the reconciler calls it every tick. It records how
//!   far each hostname has got, and starts the issuances that are due.
//! - [`Coordinator::issue_now`]: operator-driven, awaitable, so the operator
//!   gets an immediate pass or fail back.
//!
//! Failures land in the attempt log and as a `cert_issue_failed` fault.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

use futures_util::future::BoxFuture;
use parking_lot::Mutex;
use snafu::{ResultExt, Snafu};
use tokio::sync::Notify;

use super::{
    AttemptOutcome, AttemptTrigger, DnsProviderEntry, TlsCertOrigin,
    acme::{self, IssueParams, Issued},
    chain::Strategy,
    dns,
    env::Environment,
    state::{self, ChainAct, ChainDecision, Decision, DnsCover, Obstacle, ProxyIssuer},
    store, tailscale_issuer,
};
use crate::runtime::{canopy::tidy, db::DbHandle, secrets::Cipher};

pub use zones::delete_provider;

mod drive;
mod faults;
mod zones;

#[cfg(test)]
mod tests;

#[derive(Debug, Snafu)]
pub enum CoordinatorError {
    #[snafu(display("storage error: {source}"))]
    Storage { source: rusqlite::Error },

    #[snafu(display("the TLS state could not be read"))]
    StateUnreadable,

    #[snafu(display("no contact email is configured; set one via /tls/settings/set"))]
    NoContactEmail,

    #[snafu(display("acme is not a strategy for {hostname}: its chain is {}", join(chain)))]
    NotAStrategy {
        hostname: String,
        chain: Vec<Strategy>,
    },

    #[snafu(display("{}", faults::no_zone(hostname)))]
    NoZone { hostname: String },

    #[snafu(display(
        "whether a DNS provider holds a zone covering {hostname} is not known, because the zones \
         of one could not be read"
    ))]
    Undetermined { hostname: String },

    #[snafu(display("issuance is paused for {hostname}: {reason}"))]
    Paused { hostname: String, reason: String },

    #[snafu(display("an issuance for {hostname} is already running"))]
    IssuanceRunning { hostname: String },

    #[snafu(display("{message}"))]
    Failed { message: String },
}

pub type Result<T, E = CoordinatorError> = std::result::Result<T, E>;

fn join(chain: &[Strategy]) -> String {
    let names: Vec<&str> = chain.iter().map(|s| s.as_str()).collect();
    names.join(", ")
}

/// What the coordinator reaches outside the host.
///
/// Failures come back as the message to record, since nothing here tells one
/// from another.
pub(crate) trait Authorities: Send + Sync {
    fn acme<'a>(
        &'a self,
        db: &'a DbHandle,
        cipher: &'a Cipher,
        params: IssueParams<'a>,
    ) -> BoxFuture<'a, Result<Issued, String>>;

    fn tailscale<'a>(
        &'a self,
        db: &'a DbHandle,
        cipher: &'a Arc<Cipher>,
        hostname: &'a str,
    ) -> BoxFuture<'a, Result<Issued, String>>;

    /// The names of the zones a DNS provider holds, as [`dns::read_zones`]
    /// gives them.
    fn zones<'a>(
        &'a self,
        provider: &'a DnsProviderEntry,
    ) -> BoxFuture<'a, Result<Vec<String>, String>>;
}

struct Live;

impl Authorities for Live {
    fn acme<'a>(
        &'a self,
        db: &'a DbHandle,
        cipher: &'a Cipher,
        params: IssueParams<'a>,
    ) -> BoxFuture<'a, Result<Issued, String>> {
        Box::pin(async move {
            acme::issue(db, cipher, params)
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn tailscale<'a>(
        &'a self,
        db: &'a DbHandle,
        cipher: &'a Arc<Cipher>,
        hostname: &'a str,
    ) -> BoxFuture<'a, Result<Issued, String>> {
        Box::pin(async move {
            let issued = tailscale_issuer::issue(db, cipher, hostname, None)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Issued {
                cert_id: issued.cert_id,
                not_after: issued.not_after.unwrap_or(0),
            })
        })
    }

    fn zones<'a>(
        &'a self,
        provider: &'a DnsProviderEntry,
    ) -> BoxFuture<'a, Result<Vec<String>, String>> {
        Box::pin(async move { dns::read_zones(provider).await.map_err(|e| e.to_string()) })
    }
}

/// The hostnames an issuance is running for.
///
/// Released only through the [`InFlightClaim`] that took it, so an issuance that
/// errors, panics or is cancelled still gives its hostname back.
#[derive(Default)]
struct InFlight(Mutex<HashMap<String, usize>>);

impl InFlight {
    /// Claim `hostname` unless an issuance for it is already running.
    fn claim_if_idle(self: &Arc<Self>, hostname: &str) -> Option<InFlightClaim> {
        let mut running = self.0.lock();
        if running.contains_key(hostname) {
            return None;
        }
        running.insert(hostname.to_owned(), 1);
        Some(InFlightClaim {
            in_flight: Arc::clone(self),
            hostname: hostname.to_owned(),
        })
    }

    #[cfg(test)]
    fn is_running(&self, hostname: &str) -> bool {
        self.0.lock().contains_key(hostname)
    }
}

/// One running issuance's share of [`InFlight`], given back when dropped, so
/// an issuance that errors, panics or is cancelled still releases it.
struct InFlightClaim {
    in_flight: Arc<InFlight>,
    hostname: String,
}

impl Drop for InFlightClaim {
    fn drop(&mut self) {
        let mut running = self.in_flight.0.lock();
        if let Some(count) = running.get_mut(&self.hostname) {
            *count -= 1;
            if *count == 0 {
                running.remove(&self.hostname);
            }
        }
    }
}

/// Runtime-managed issuance coordinator.
pub struct Coordinator {
    db: DbHandle,
    cipher: Arc<Cipher>,
    authorities: Arc<dyn Authorities>,
    /// Hostnames for which an issuance task is currently running. Prevents
    /// the reconciler from queuing duplicates.
    in_flight: Arc<InFlight>,
    /// Process-wide issuance lock. A single ACME flow at a time keeps us
    /// well inside CA rate limits and avoids racing on the ACME account
    /// state during account bootstrap.
    issue_lock: tokio::sync::Mutex<()>,
    /// Where the facts a hostname's strategy chain depends on come from. Set
    /// once the daemon's state exists, after the coordinator has to; until then
    /// no chain decision can be made.
    environment: std::sync::OnceLock<Arc<dyn Environment>>,
    /// The state chain decisions are made against, and when it was built. See
    /// [`Coordinator::chain_state`].
    chain_state: Mutex<Option<(std::time::Instant, Arc<ChainState>)>>,
    /// Asks for the DNS providers' zones to be read now.
    zones_wanted: Notify,
    /// Tells the zone reader of a read that failed outside its own rounds.
    zone_read_failed: Notify,
}

/// How long one reading of the world serves every chain decision made against
/// it.
///
/// Long enough that an idle reconciler tick, every few seconds, costs nothing;
/// short enough that a certificate reaching its renewal point is acted on well
/// inside the ladder, whose steps are days. What an operator does is not left to
/// it: the writes that change a decision call
/// [`Coordinator::forget_chain_state`].
const CHAIN_STATE_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// What is known of a hostname's certificate acquisition, each fact `None`
/// where it could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostnameFacts {
    pub status: Option<state::CertStatus>,
    pub in_progress: Option<bool>,
}

/// Everything a chain decision is made from, for every hostname at once.
struct ChainState {
    managed: Vec<state::ManagedIngress>,
    snapshot: state::Snapshot,
}

impl ChainState {
    /// Every managed hostname, once each.
    fn hostnames(&self) -> BTreeSet<&str> {
        hostnames(&self.managed)
    }
}

fn hostnames(managed: &[state::ManagedIngress]) -> BTreeSet<&str> {
    managed.iter().map(|m| m.hostname.as_str()).collect()
}

/// How the proxy is to treat the hostnames it serves TLS for, as the chains
/// have it.
// spec: CHAIN#proxy-strategies
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProxyDirections {
    /// Every hostname there was a decision for. The rest say nothing of any
    /// other, which is not the same as having nothing to say.
    pub decided: BTreeSet<String>,
    /// How much of the certificate it holds may be left before it renews it, for
    /// each hostname it must be held back on.
    pub renewal_ratios: BTreeMap<String, f64>,
    /// The hostnames whose certificates come from its internal CA.
    pub internal_ca: BTreeSet<String>,
}

/// An issuance to carry out, with everything it needs lifted out of the state
/// it was decided from.
struct Plan {
    hostname: String,
    trigger: AttemptTrigger,
    by: By,
    /// The cycle an operator's queued retry starts with this issuance: what it
    /// replaces, and when it starts.
    retry: Option<(super::chain::Identity, i64)>,
}

enum By {
    Tailscale,
    Acme {
        provider: String,
        contact_email: String,
        cert_profile: Option<String>,
        /// The certificate serving the hostname, as its chain and, when it was
        /// issued through ACME, the account that issued it.
        previous: Option<(String, Option<i64>)>,
    },
}

impl By {
    fn strategy(&self) -> Strategy {
        match self {
            Self::Tailscale => Strategy::Tailscale,
            Self::Acme { .. } => Strategy::Acme,
        }
    }
}

impl Coordinator {
    pub fn new(db: DbHandle, cipher: Arc<Cipher>) -> Arc<Self> {
        Self::with_authorities(db, cipher, Arc::new(Live))
    }

    pub(crate) fn with_authorities(
        db: DbHandle,
        cipher: Arc<Cipher>,
        authorities: Arc<dyn Authorities>,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            cipher,
            authorities,
            in_flight: Arc::default(),
            issue_lock: tokio::sync::Mutex::new(()),
            environment: std::sync::OnceLock::new(),
            chain_state: Mutex::new(None),
            zones_wanted: Notify::new(),
            zone_read_failed: Notify::new(),
        })
    }

    /// Hold `hostname` as having an issuance running, until the returned value
    /// is dropped.
    #[cfg(test)]
    pub(crate) fn hold_running_for_tests(&self, hostname: &str) -> Option<Box<dyn std::any::Any>> {
        self.in_flight
            .claim_if_idle(hostname)
            .map(|claim| Box::new(claim) as Box<dyn std::any::Any>)
    }

    /// Whether the zones have been asked to be read since this was last asked.
    #[cfg(test)]
    pub(crate) fn zones_asked_for_since(&self) -> bool {
        use futures_util::FutureExt;
        self.zones_wanted.notified().now_or_never().is_some()
    }

    /// Say where the facts a chain depends on come from. Takes effect once.
    pub fn set_environment(&self, environment: Arc<dyn Environment>) {
        let _ = self.environment.set(environment);
    }

    /// The decision for `hostname`, for the endpoint the proxy asks for its
    /// certificate.
    ///
    /// `None` when there is none: the state could not be read, or the hostname
    /// is not one the runtime manages.
    // spec: CHAIN#proxy-strategies
    pub fn proxy_standing(&self, hostname: &str) -> Option<ChainDecision> {
        self.chain_decisions(Some(hostname))?.remove(hostname)
    }

    /// What the proxy holds for each hostname, from the reading already taken.
    ///
    /// For a caller that wants the facts rather than the decisions, so that a
    /// request on an operator's screen does not walk the proxy's certificate
    /// cache itself. `None` when they could not be read, which is not an empty
    /// answer.
    pub fn proxy_holdings(&self) -> Option<BTreeMap<String, state::ProxyHolding>> {
        Some(self.chain_state()?.snapshot.env.proxy.clone())
    }

    /// What the proxy holds for one hostname, read now rather than from the
    /// state the decisions are made against.
    ///
    /// `None` when there is nothing to read it with, which is not the proxy
    /// holding nothing.
    // spec: CHAIN#proxy-strategies
    pub fn proxy_holding_now(&self, hostname: &str) -> Option<state::ProxyHolding> {
        Some(self.environment.get()?.holding(hostname))
    }

    /// Forget the state chain decisions are made against, so the next one is
    /// made afresh. For a caller that has just written something a decision
    /// rests on and wants it acted on now rather than within the window.
    pub fn forget_chain_state(&self) {
        *self.chain_state.lock() = None;
    }

    /// Have the state chain decisions are made against read again now if it was
    /// read for other hostnames than those of `managed`, so that one just
    /// declared is decided for before the proxy is configured with it.
    ///
    /// For the reconciler, which knows what is managed. The certificate endpoint
    /// must not do the same for a name it does not know, since any client can
    /// send any name. When the read fails, the state already held stays.
    // spec: CHAIN#proxy-strategies
    pub fn follow_hostnames(&self, managed: &[state::ManagedIngress]) {
        let mut cached = self.chain_state.lock();
        if let Some((_, state)) = cached.as_ref()
            && state.hostnames() != hostnames(managed)
            && let Some(state) = self.read_chain_state()
        {
            *cached = Some((std::time::Instant::now(), Arc::new(state)));
        }
    }

    /// How the proxy is to treat each hostname it serves TLS for.
    ///
    /// `None` when the decisions could not be made, which is not the same as
    /// nothing to say: the proxy's configuration is applied whole, and saying
    /// nothing tells it that it may renew whenever it likes, from a public CA.
    // spec: CHAIN#proxy-strategies
    pub fn proxy_directions(&self) -> Option<ProxyDirections> {
        let mut directions = ProxyDirections::default();
        for (hostname, c) in self.chain_decisions(None)? {
            if let Some(ratio) = c.proxy_renewal_ratio() {
                directions.renewal_ratios.insert(hostname.clone(), ratio);
            }
            if c.proxy_issuer() == ProxyIssuer::InternalCa {
                directions.internal_ca.insert(hostname.clone());
            }
            directions.decided.insert(hostname);
        }
        Some(directions)
    }

    /// The chain decision for every managed hostname, or for the one named.
    ///
    /// `None` when the decisions could not be made, which is not the same as
    /// there being no hostname to decide for: a caller that withholds anything on the
    /// strength of a decision must withhold nothing on `None`.
    // spec: CHAIN#cycles
    pub fn chain_decisions(&self, only: Option<&str>) -> Option<BTreeMap<String, ChainDecision>> {
        let state = self.chain_state()?;
        let mut out = BTreeMap::new();
        for hostname in state.hostnames() {
            if only.is_some_and(|host| host != hostname) {
                continue;
            }
            if let Decision::Chain(c) = state::compute_state(&state.snapshot, hostname).decision {
                out.insert(hostname.to_owned(), *c);
            }
        }
        Some(out)
    }

    /// What the certificate-status observation records for each managed
    /// hostname, from the one state every chain decision is made against.
    ///
    /// `None` when the decisions could not be made, which says nothing about any
    /// hostname.
    // spec: OBS#ingresses
    pub fn hostname_facts(&self) -> Option<BTreeMap<String, HostnameFacts>> {
        let state = self.chain_state()?;
        let mut out = BTreeMap::new();
        for hostname in state.hostnames() {
            let st = state::compute_state(&state.snapshot, hostname);
            out.insert(
                hostname.to_owned(),
                HostnameFacts {
                    status: state::certificate_status(&state.snapshot, &st),
                    in_progress: state::acquisition_in_progress(&state.snapshot, &st),
                },
            );
        }
        Some(out)
    }

    /// The state every chain decision is made against, built at most once per
    /// [`CHAIN_STATE_TTL`].
    ///
    /// One state for every hostname rather than one per hostname asked about:
    /// the proxy asks the certificate endpoint at each handshake it has no
    /// certificate for, so building it per hostname would rebuild the whole TLS
    /// state per name under traffic, on the one thread every database call in
    /// the daemon is serialised through.
    ///
    /// The state is shared and so is as old as the moment it was built, which is
    /// of the same order as the endpoint's own memory of what it answered: a
    /// policy set or a certificate stored is acted on within the window, not
    /// within the tick.
    fn chain_state(&self) -> Option<Arc<ChainState>> {
        // Held across the build, so a burst of handshakes that all find it
        // stale waits on the one rebuild instead of each starting its own and
        // contending on the database thread.
        let mut cached = self.chain_state.lock();
        if let Some((at, state)) = cached.as_ref()
            && at.elapsed() < CHAIN_STATE_TTL
        {
            return Some(Arc::clone(state));
        }
        let state = Arc::new(self.read_chain_state()?);
        *cached = Some((std::time::Instant::now(), Arc::clone(&state)));
        Some(state)
    }

    fn read_chain_state(&self) -> Option<ChainState> {
        let (managed, env) = self.environment.get()?.gather()?;
        match self.db.call(move |db| state::Snapshot::load(db, env)) {
            Ok(snapshot) => Some(ChainState { managed, snapshot }),
            Err(e) => {
                tracing::error!(error = %e, "cannot read the TLS state to decide a chain");
                None
            }
        }
    }

    /// Issue over DNS-01 for a hostname because an operator asked for it,
    /// whether or not its certificate is due.
    // spec: TLSM#operator-driven-issuance
    pub async fn issue_now(self: &Arc<Self>, hostname: &str) -> Result<Issued> {
        // spec: TLS#issuance
        // An issuance already running for the hostname, whoever started it, is
        // not joined or queued behind: the operator is told.
        let Some(_claim) = self.in_flight.claim_if_idle(hostname) else {
            return Err(CoordinatorError::IssuanceRunning {
                hostname: hostname.to_owned(),
            });
        };
        let _guard = self.issue_lock.lock().await;
        let plan = self.plan(hostname, plan_asked_for).await?;
        self.carry_out(plan).await
    }

    /// Carry out the issuance due for `hostname` in the background, unless one
    /// is running for it already.
    fn start_issuance(self: &Arc<Self>, hostname: &str) {
        // spec: TLS#issuance
        let Some(claim) = self.in_flight.claim_if_idle(hostname) else {
            return;
        };
        let (host, me) = (hostname.to_owned(), Arc::clone(self));
        tokio::spawn(async move {
            let _claim = claim;
            let _guard = me.issue_lock.lock().await;
            // Decided again now that it is this hostname's turn: the state it
            // was started from may be as old as the issuances ahead of it.
            let outcome = match me.plan(&host, plan_due).await {
                Ok(Some(plan)) => me.carry_out(plan).await.map(drop),
                Ok(None) => Ok(()),
                Err(e) => Err(e),
            };
            if let Err(e) = outcome {
                tracing::warn!(hostname = %host, error = %e, "issuance did not complete");
            }
        });
    }

    /// Decide what to issue for `hostname`, from the state as it is now and the
    /// zones of the DNS provider it would use as they are now.
    async fn plan<T: Planned>(
        self: &Arc<Self>,
        hostname: &str,
        decide: fn(&state::Snapshot, &str) -> Result<T>,
    ) -> Result<T> {
        let mut read = BTreeSet::new();
        loop {
            let (me, host) = (Arc::clone(self), hostname.to_owned());
            // The proxy's certificate cache is walked and the database thread
            // waited on, neither of which belongs on an async worker.
            let plan = tokio::task::spawn_blocking(move || {
                let state = me
                    .read_chain_state()
                    .ok_or(CoordinatorError::StateUnreadable)?;
                decide(&state.snapshot, &host)
            })
            .await
            .map_err(|e| CoordinatorError::Failed {
                message: format!("deciding the issuance for {hostname} did not complete: {e}"),
            })??;
            // spec: TLS#dns-providers
            // Which provider covers the hostname can change with what the read
            // finds, so the decision is made again after each one, which a
            // provider is given once. A read that fails leaves the zones last
            // read to go by.
            match plan.dns_provider() {
                Some(provider) if read.insert(provider.to_owned()) => {
                    if self.read_provider(provider).await == zones::Read::Failed {
                        self.zone_read_failed.notify_one();
                    }
                }
                _ => return Ok(plan),
            }
        }
    }

    /// Carry out an issuance, recording the attempt and its outcome.
    // spec: TLS#attempt-log
    async fn carry_out(self: &Arc<Self>, plan: Plan) -> Result<Issued> {
        let Plan {
            hostname,
            trigger,
            by,
            retry,
        } = plan;
        let strategy = by.strategy();

        // Opened before the flow runs, so that a panic mid-flight still leaves
        // a trace, and in one transaction with consuming the retry that asked
        // for it.
        // spec: TLS#retry-blocks-and-retries
        let host = hostname.clone();
        let attempt = self
            .db
            .call(move |db| {
                db.atomically(|db| {
                    if let Some((replacing, now)) = retry {
                        store::start_cycle_for_force_retry(db, &host, replacing, strategy, now)?;
                    }
                    store::insert_attempt(db, &host, strategy, trigger)
                })
            })
            .context(StorageSnafu)?;
        tracing::info!(%hostname, %strategy, trigger = trigger.as_str(), "issuance starting");

        let result = match &by {
            By::Tailscale => {
                self.authorities
                    .tailscale(&self.db, &self.cipher, &hostname)
                    .await
            }
            By::Acme {
                provider,
                contact_email,
                cert_profile,
                previous,
            } => {
                self.authorities
                    .acme(
                        &self.db,
                        &self.cipher,
                        IssueParams {
                            hostname: &hostname,
                            contact_email,
                            directory_url: &acme::default_directory_url(),
                            dns_provider_name: provider,
                            previous: previous.as_ref().map(|(chain_pem, account)| {
                                acme::PreviousCert {
                                    chain_pem,
                                    acme_account_id: *account,
                                }
                            }),
                            cert_profile: cert_profile.as_deref(),
                        },
                    )
                    .await
            }
        };
        let result = result.map_err(|e| {
            format!(
                "obtaining a certificate for {hostname} over {strategy}: {}",
                tidy(e)
            )
        });

        let (outcome, cert_id, error) = match &result {
            Ok(issued) => (AttemptOutcome::Success, Some(issued.cert_id), None),
            Err(e) => (AttemptOutcome::Failure, None, Some(e.clone())),
        };
        if let Err(e) = self.db.call(move |db| {
            store::finalize_attempt(db, attempt, outcome, cert_id, error.as_deref())
        }) {
            tracing::error!(%hostname, error = %e, "cannot record how an issuance ended");
        }
        // What was just written is what the next decision rests on.
        self.forget_chain_state();
        match result {
            Ok(issued) => {
                faults::clear_issue_failed(&self.db, &hostname);
                tracing::info!(
                    %hostname,
                    %strategy,
                    cert_id = issued.cert_id,
                    not_after = issued.not_after,
                    "issuance succeeded"
                );
                Ok(issued)
            }
            Err(message) => {
                tracing::error!(%hostname, "{message}");
                faults::file_issue_failed(&self.db, &hostname, &message);
                Err(CoordinatorError::Failed { message })
            }
        }
    }
}

/// What deciding an issuance gave, as far as the zones to read for it go.
trait Planned: Send + 'static {
    fn dns_provider(&self) -> Option<&str>;
}

impl Planned for Plan {
    fn dns_provider(&self) -> Option<&str> {
        match &self.by {
            By::Acme { provider, .. } => Some(provider),
            By::Tailscale => None,
        }
    }
}

impl Planned for Option<Plan> {
    fn dns_provider(&self) -> Option<&str> {
        self.as_ref()?.dns_provider()
    }
}

/// The issuance due for `hostname`, if one is.
// spec: TLS#issuance
fn plan_due(snap: &state::Snapshot, hostname: &str) -> Result<Option<Plan>> {
    let st = state::compute_state(snap, hostname);
    let Decision::Chain(c) = &st.decision else {
        return Err(CoordinatorError::StateUnreadable);
    };
    let super::chain::Cycle::Running(running) = &c.cycle else {
        return Ok(None);
    };
    if c.act != ChainAct::Issue {
        return Ok(None);
    }
    let by = match (running.responsible, &c.dns) {
        (Strategy::Tailscale, _) => By::Tailscale,
        (Strategy::Acme, DnsCover::Provider(provider)) => by_acme(snap, &st, provider),
        _ => return Ok(None),
    };
    // spec: TLS#attempt-log
    let trigger = if st.force_retry_at.is_some() {
        AttemptTrigger::Manual
    } else if running.identity.is_none() {
        AttemptTrigger::OnDemand
    } else {
        AttemptTrigger::Renewal
    };
    Ok(Some(Plan {
        hostname: hostname.to_owned(),
        trigger,
        by,
        retry: st.force_retry_at.map(|_| (running.identity, snap.now)),
    }))
}

/// The DNS-01 issuance an operator asked for, or why there can be none.
// spec: TLSM#operator-driven-issuance
fn plan_asked_for(snap: &state::Snapshot, hostname: &str) -> Result<Plan> {
    let st = state::compute_state(snap, hostname);
    let Decision::Chain(c) = &st.decision else {
        return Err(CoordinatorError::StateUnreadable);
    };
    let hostname = hostname.to_owned();
    if !c.strategies.contains(&Strategy::Acme) {
        return Err(CoordinatorError::NotAStrategy {
            hostname,
            chain: c.strategies.clone(),
        });
    }
    if let Some(block) = st.retry_block {
        return Err(CoordinatorError::Paused {
            hostname,
            reason: block
                .reason
                .clone()
                .unwrap_or_else(|| "no reason given".to_owned()),
        });
    }
    let provider = match &c.dns {
        DnsCover::Provider(provider) => provider,
        DnsCover::None => return Err(CoordinatorError::NoZone { hostname }),
        DnsCover::Unread => return Err(CoordinatorError::Undetermined { hostname }),
    };
    if snap.settings.contact_email.is_empty() {
        return Err(CoordinatorError::NoContactEmail);
    }
    // A queued retry is this issuance where the issuance is what the retry
    // would have started, and otherwise is still to be acted on.
    let retry = match &c.cycle {
        super::chain::Cycle::Running(running)
            if c.act == ChainAct::Issue
                && running.responsible == Strategy::Acme
                && st.force_retry_at.is_some() =>
        {
            Some((running.identity, snap.now))
        }
        _ => None,
    };
    Ok(Plan {
        by: by_acme(snap, &st, provider),
        hostname,
        trigger: AttemptTrigger::Manual,
        retry,
    })
}

fn by_acme(snap: &state::Snapshot, st: &state::HostnameState<'_>, provider: &str) -> By {
    By::Acme {
        provider: provider.to_owned(),
        contact_email: snap.settings.contact_email.clone(),
        cert_profile: snap.settings.cert_profile.clone(),
        previous: st.active_cert.and_then(|c| {
            let account = (c.origin == TlsCertOrigin::AcmeDns)
                .then_some(c.acme_account_id)
                .flatten();
            c.cert_pem.clone().map(|pem| (pem, account))
        }),
    }
}
