use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Instant,
};

use parking_lot::RwLock;

use seedling_protocol::names::PostgresClusterName;

use crate::runtime::apps::AppRegistry;

use super::forwards::ForwardRegistry;

/// Shared state for all OI request handlers.
pub struct OiState {
    pub registry: Arc<RwLock<AppRegistry>>,
    /// One lock per cluster, taken across every change to that cluster, so a
    /// check against it and the change the check permits are one step.
    ///
    /// Per cluster rather than host-wide, because a deletion holds its
    /// cluster's lock while it waits up to five minutes for the containers to
    /// stop, and no other cluster waits on that. Whoever waits on a name's
    /// lock must meet whoever holds it, which a lock replaced in the meantime
    /// would not, so a lock is only dropped from the map while nobody holds or
    /// waits on it; see [`Self::postgres_cluster_lock`].
    // spec: PGCL#cluster-deletion
    pub postgres_clusters:
        parking_lot::Mutex<BTreeMap<PostgresClusterName, Arc<parking_lot::Mutex<()>>>>,
    /// Set once by the server after key generation; never changes after that.
    pub spki_fingerprint: OnceLock<String>,
    pub start_time: Instant,
    /// When the daemon started, on the wall clock.
    pub started_at: jiff::Timestamp,
    pub db: crate::runtime::db::DbHandle,
    pub scheduler: Arc<parking_lot::Mutex<crate::runtime::Scheduler>>,
    pub tick_notify: Arc<tokio::sync::Notify>,
    pub db_path: PathBuf,
    /// In-memory set of authorized client SPKI fingerprints, shared with the
    /// TLS client cert verifier so additions/removals take effect immediately.
    pub trusted_keys: crate::oi::auth::TrustedKeys,
    pub shells: Arc<crate::oi::shells::ShellRegistry>,
    pub forwards: Arc<parking_lot::Mutex<ForwardRegistry>>,
    /// The HTTP listener addresses the connected web interfaces have reported.
    // spec: STS#web-interface-listeners
    pub web_listeners: super::web_listeners::WebListeners,
    /// The runtime's link to Canopy, under the registration it holds.
    // spec: CNPY#connection
    pub canopy: Arc<crate::runtime::canopy::link::CanopyLink>,
    /// The runtime's own backups, taken through Canopy.
    // spec: BKP#starting-a-run
    pub backups: Arc<crate::runtime::backups::Backups>,
    pub container_runtime: Arc<dyn crate::system::ContainerRuntime>,
    pub driver: Arc<crate::system::System>,
    /// Node-wide /48 IPv6 prefix, used to derive pod network addresses for
    /// shell session containers.
    pub node_prefix: ipnet::Ipv6Net,
    pub event_tx: seedling_protocol::events::EventSender,
    pub script_limits: crate::ScriptLimits,
    /// DNS servers injected into workload containers' /etc/resolv.conf.
    pub dns_servers: Vec<std::net::Ipv6Addr>,
    // spec: SEC#secret-key
    pub cipher: Arc<crate::runtime::secrets::Cipher>,
    /// The form the secret key is kept in, settled when the daemon started.
    pub secret_key: crate::runtime::secrets::key_file::KeyForm,
    /// TLS issuance coordinator. The OI uses it to run operator-driven
    /// `issue-acme-dns` calls and to enqueue retries with the persistent
    /// force-retry signal.
    // spec: TLS#issuance
    pub tls_coordinator: Arc<crate::runtime::tls::issuance::Coordinator>,
    /// Host-filesystem path of the Caddy data volume. Resolved lazily on
    /// the first OI request that needs to inspect Caddy's certificate
    /// cache (i.e. the TLS hostname rollup).
    // spec: TLS#hostname-state
    pub caddy_data_path: tokio::sync::OnceCell<PathBuf>,
    /// Tailscale discovery provider. `None` when Tailscale is not in use
    /// at all (e.g. in test harnesses); the discovery handler returns an
    /// empty status in that case.
    // spec: SITE#tailscale-discovery
    pub tailscale_provider: Option<Arc<crate::runtime::tailscale::TailscaleProvider>>,
    /// Background resolver for site-service DNS endpoints. Surfaced through
    /// the OI so handlers can refresh on add/remove and serve cache
    /// snapshots to operators. `None` in test harnesses.
    // spec: SITE#endpoint-addressing
    pub site_resolver: Option<Arc<crate::runtime::site_services::resolver::SiteServiceResolver>>,
    /// The OCI registry client definitions are fetched through.
    // spec: DEFN#fetching
    pub definition_registry: crate::runtime::definition::fetch::SharedRegistry,
    /// What the runtime holds in memory about its gates' checks, shared with
    /// the reconciler.
    // spec: GRUN#checks
    pub gate_runtime: Arc<crate::runtime::gates::GateRuntime>,
    /// The host checks and facts, and the latest report tick's results.
    // spec: HOST#host-checks
    // spec: STS#host-checks
    pub host: crate::runtime::host::HostReporting,
    /// The host's place in a mesh.
    // spec: MESH#mesh-process-lifetime
    pub mesh: Arc<crate::runtime::mesh::Mesh>,
    /// The metrics store and what is held in memory for sampling.
    // spec: MTR#sampling
    pub metrics: Arc<crate::runtime::metrics::MetricsState>,
    /// What operations and gates run with. The handles it shares with the
    /// fields above are the same ones, taken from it when the state is built.
    pub engine: Arc<crate::runtime::operations::Engine>,
}

/// The daemon's state as the source of the facts a TLS chain depends on.
///
/// Weak, because the state holds the coordinator that holds this.
pub struct OiEnvironment(std::sync::Weak<OiState>);

impl OiEnvironment {
    pub fn new(state: &Arc<OiState>) -> Self {
        Self(Arc::downgrade(state))
    }
}

impl crate::runtime::tls::env::Environment for OiEnvironment {
    fn gather(
        &self,
    ) -> Option<(
        Vec<crate::runtime::tls::state::ManagedIngress>,
        crate::runtime::tls::state::ChainEnv,
    )> {
        let state = self.0.upgrade()?;
        let managed = {
            let registry = state.registry.read();
            crate::runtime::tls::state::managed_ingresses(&registry)
        };
        match state.chain_env(&managed) {
            Ok(env) => Some((managed, env)),
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the facts a TLS chain depends on");
                None
            }
        }
    }

    fn holding(&self, hostname: &str) -> crate::runtime::tls::state::ProxyHolding {
        let Some(state) = self.0.upgrade() else {
            return crate::runtime::tls::state::ProxyHolding::Unreadable;
        };
        crate::runtime::tls::env::proxy_holding(
            state.resolve_caddy_data_path().as_deref(),
            hostname,
        )
    }
}

impl OiState {
    /// The lock for changes to the cluster `name`, made on first use.
    ///
    /// Every lock in the map that nobody else has a clone of is dropped first,
    /// so the map holds the names in use rather than every name ever asked
    /// about. Whoever holds a lock or waits on one keeps the clone this gave
    /// them meanwhile, and clones are only made here, under the map's lock, so
    /// a lock with no other clone has no holder and no waiter, and none can
    /// appear before it is dropped.
    // spec: PGCL#cluster-deletion
    pub(crate) fn postgres_cluster_lock(
        &self,
        name: &PostgresClusterName,
    ) -> Arc<parking_lot::Mutex<()>> {
        let mut clusters = self.postgres_clusters.lock();
        clusters.retain(|_, lock| Arc::strong_count(lock) > 1);
        Arc::clone(clusters.entry(name.clone()).or_default())
    }

    // spec: FWD#forward-lifetime
    // spec: SHL#session-end
    /// Ends every forward and shell session of `app`, as when it leaves
    /// `Installed`.
    pub(crate) fn end_sessions_of_app(&self, app: &str) {
        crate::oi::forwards::end_forwards_of_app(self, app);
        self.shells.stop_app(app);
    }

    // spec: CHAIN#hostnames-with-no-certificate
    // spec: CNPY#unreadable-registration
    /// Whether the host is known not to be enrolled in Canopy, which makes
    /// Canopy unavailable. A registration that cannot be read is neither
    /// enrolled nor not: Canopy stays available, and a hostname waiting on it
    /// waits, with no request made, until the registration is read, replaced
    /// or discarded.
    pub fn canopy_not_enrolled(&self) -> bool {
        matches!(
            self.canopy.standing(),
            crate::runtime::canopy::link::Standing::NotEnrolled
        )
    }

    /// Resolve (and cache) the host filesystem path of the Caddy data volume.
    /// Returns `None` if the volume can't be located right now, such as before
    /// Caddy has started or when the container driver's mount-point query
    /// failed. The cell is one-shot success; transient failures retry on the
    /// next call.
    pub fn resolve_caddy_data_path(&self) -> Option<PathBuf> {
        if let Some(p) = self.caddy_data_path.get() {
            return Some(p.clone());
        }
        let runtime = Arc::clone(&self.container_runtime);
        let resolved: Result<PathBuf, _> = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                runtime
                    .volume_mountpoint(crate::system::caddy::CADDY_DATA_VOLUME)
                    .await
            })
        });
        match resolved {
            Ok(p) => {
                // Best-effort fill; if another caller raced ahead and won we
                // use whatever they stored.
                let _ = self.caddy_data_path.set(p.clone());
                Some(p)
            }
            Err(e) => {
                tracing::debug!(
                    error = %e,
                    "caddy data volume unresolved; the proxy's certificates cannot be read"
                );
                None
            }
        }
    }

    /// The facts a hostname's strategy chain depends on, for an operator's view
    /// of them: the database read afresh, and what the proxy holds taken from
    /// the reading the coordinator already has.
    ///
    /// The proxy's certificates are read off disk and parsed per hostname, which
    /// is too much for a page that polls; they change on the scale of a renewal,
    /// so the coordinator's is as good an answer. What is stored is read fresh,
    /// since that is what an operator watches change.
    pub fn chain_env_for_display(
        &self,
        managed: &[crate::runtime::tls::state::ManagedIngress],
    ) -> rusqlite::Result<crate::runtime::tls::state::ChainEnv> {
        match self.tls_coordinator.proxy_holdings() {
            Some(proxy) => {
                let canopy_not_enrolled = self.canopy_not_enrolled();
                let managed = managed.to_vec();
                self.db.call(move |db| {
                    crate::runtime::tls::env::collect(db, &managed, canopy_not_enrolled, proxy)
                })
            }
            // The coordinator has none to give, so they are gathered here as
            // the runtime's own callers do.
            None => self.chain_env(managed),
        }
    }

    /// The facts a hostname's strategy chain depends on, for the TLS-terminating
    /// ingresses `managed`.
    pub fn chain_env(
        &self,
        managed: &[crate::runtime::tls::state::ManagedIngress],
    ) -> rusqlite::Result<crate::runtime::tls::state::ChainEnv> {
        let canopy_not_enrolled = self.canopy_not_enrolled();
        // The proxy's cache is read here, outside the database thread: see
        // `env::proxy_holdings`.
        let proxy = crate::runtime::tls::env::proxy_holdings(
            managed,
            self.resolve_caddy_data_path().as_deref(),
        );
        let managed = managed.to_vec();
        self.db.call(move |db| {
            crate::runtime::tls::env::collect(db, &managed, canopy_not_enrolled, proxy)
        })
    }
}
