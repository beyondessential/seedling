use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use ipnet::{Ipv4Net, Ipv6Net};
use sha2::{Digest, Sha256};

use crate::system::{
    priority::AppStandings,
    types::{
        Confinement, ContainerFilter, ContainerSpec, ContainerState, ContainerSummary,
        DataPlaneRules, ExecHandle, ExecOutput, ImageSummary, ImageUserFiles, NetworkSummary,
        ProxyConfig, ServiceRoute, TransientUnitSpec, UnitState, UnitSummary,
    },
};

pub mod actuator;
pub mod backends;
pub mod endpoint_checks;
pub mod host_probes;
pub mod host_report;
pub mod image_users;
pub mod isolation;
pub mod metadata_endpoint;
pub mod metrics;
pub mod nat64;
pub mod observer;
pub mod priority;
pub mod reconcile;
pub mod translate;
pub mod types;

pub mod breadcrumb;
pub(crate) mod caddy;
pub mod journal;
pub mod resolver;
pub mod session_mounts;
pub mod startup_cleanup;
pub mod stub;
pub mod tmpfs_writes;
pub mod translator;
pub(crate) mod unavailable;
pub mod volume_store;

pub use actuator::{ActuateError, Actuator, TMPFS_VOLUMES_DIR};
pub use observer::{ObserveError, Observer};

/// Returns whether `network_name` is one of the infrastructure networks
/// managed by the daemon's own ensure_*_running paths (Caddy proxy,
/// CoreDNS resolver, mount-namespace nets) rather than a per-app pod
/// network. The daemon's startup orphan-network sweep uses this to skip
/// infra networks: their containers may legitimately be down at the
/// moment the sweep runs (we're about to recreate them on the first
/// reconciler tick), so name-prefix correlation against live containers
/// would mistake them for orphans and tear them down.
pub fn is_infra_network(network_name: &str) -> bool {
    network_name == caddy::PROXY_NETWORK
        || network_name == resolver::RESOLVER_NETWORK
        || network_name.starts_with("seedling-mount-")
}

/// Returns the host-side bridge gateway IP for the seedling-proxy network,
/// derived from the node's /48 prefix. The daemon binds local services that
/// only Caddy + host processes should reach (e.g. the TLS cert endpoint) to
/// this address, and the isolation rules drop what comes from anywhere else.
pub fn proxy_bridge_gateway(node_prefix: &Ipv6Net) -> std::net::Ipv6Addr {
    first_host_v6(&caddy::proxy_network_prefix(node_prefix)).expect("the proxy network is a /64")
}

/// The subnets from which the proxy connects to pods. Pod networks have no
/// IPv4, so this is the proxy network's IPv6 prefix alone.
// spec: PRX#proxy-addresses
// spec: CONST#host-constants
pub fn proxy_source_subnets(node_prefix: &Ipv6Net) -> Vec<ipnet::IpNet> {
    vec![ipnet::IpNet::V6(caddy::proxy_network_prefix(node_prefix))]
}

/// The gateway of a bridge network the runtime creates: the first host
/// address of its prefix. Network creation assigns it, and the host binds
/// services on it, so both sides use this one derivation.
///
/// Follows from the prefix rather than from where an allocator happens to put
/// the host part. `None` for a prefix too small to hold a gateway and a host.
// spec: INFRA#pod-networks
pub fn first_host_v6(prefix: &Ipv6Net) -> Option<std::net::Ipv6Addr> {
    (prefix.prefix_len() <= 126).then(|| std::net::Ipv6Addr::from(u128::from(prefix.network()) + 1))
}

/// The start of every pod network's bridge name. Packet filter rules match pod
/// bridges by it.
pub const POD_BRIDGE_PREFIX: &str = "sdp-";

/// The bridge name of the proxy network.
pub const PROXY_BRIDGE: &str = "sdl-proxy";

/// The TCP port the certificate endpoint listens at, on the proxy network's
/// gateway ([`proxy_bridge_gateway`]).
// spec: INFRA#runtime-endpoints
pub const CERTIFICATE_ENDPOINT_PORT: u16 = 7892;

/// The proxy network's IPv4 subnet, which it has whatever the host's uplink,
/// so the proxy always has an IPv4 address to redirect IPv4 traffic to.
// spec: PRX#proxy-addresses
pub fn proxy_ipv4_subnet() -> ipnet::Ipv4Net {
    "10.89.255.0/24".parse().expect("valid IPv4 subnet")
}

/// The bridge name of the resolver network.
pub const RESOLVER_BRIDGE: &str = "sdl-resolver";

/// The bridge name of the pod network holding `prefix`: [`POD_BRIDGE_PREFIX`]
/// and the /64's subnet ID, the bits between the host's /48 and the /64, as
/// four hex digits.
///
/// Unique because the prefix is allocated and recorded, and within Linux's
/// 15-character limit on interface names.
pub fn pod_bridge_name(prefix: &Ipv6Net) -> String {
    format!("{POD_BRIDGE_PREFIX}{:04x}", prefix.network().segments()[3])
}

// spec: INFRA#pod-networks
pub fn first_host_v4(prefix: &ipnet::Ipv4Net) -> Option<std::net::Ipv4Addr> {
    (prefix.prefix_len() <= 30).then(|| std::net::Ipv4Addr::from(u32::from(prefix.network()) + 1))
}
pub use types::{
    ActiveState, ContainerHealth, ContainerStatus, DataPlaneRules as SystemDataPlaneRules,
    ExecHandle as SystemExecHandle, ForwardProto, HealthCheckSpec, HttpRedirect, IngressRule,
    Mount, MountRule, MountSource, ObservationFact, ProxyConfig as SystemProxyConfig,
    ProxyListener, ProxyListenerProto, ProxyRoute, ResolvedExternalMount,
    ServiceRoute as SystemServiceRoute, TransientRestart, VirtualHost,
};

// ---------------------------------------------------------------------------
// Shared error / future aliases
// ---------------------------------------------------------------------------

/// Boxed, type-erased error returned by all backend trait methods.
pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// The mount translations of every shell session, keyed by each session's pod
/// network name.
pub type SessionTable = std::collections::BTreeMap<String, Vec<MountRule>>;

/// Heap-allocated, Send future returned by dyn-compatible async trait methods.
pub use futures_util::future::BoxFuture;

// ---------------------------------------------------------------------------
// Backend traits
// ---------------------------------------------------------------------------

pub trait ContainerRuntime: Send + Sync + 'static {
    fn inspect<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<ContainerState>, BoxError>>;
    fn list<'a>(
        &'a self,
        filter: ContainerFilter<'a>,
    ) -> BoxFuture<'a, Result<Vec<ContainerSummary>, BoxError>>;

    // Images
    fn image_exists<'a>(&'a self, reference: &'a str) -> BoxFuture<'a, Result<bool, BoxError>>;
    fn pull_image<'a>(&'a self, reference: &'a str) -> BoxFuture<'a, Result<(), BoxError>>;
    /// Returns the image ID (config digest, e.g. `sha256:…`) for a locally-stored image.
    /// Returns `None` if the image is not present locally.
    fn local_image_id<'a>(
        &'a self,
        reference: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, BoxError>>;
    /// Enumerate every image in local storage, with size and references.
    fn list_images<'a>(&'a self) -> BoxFuture<'a, Result<Vec<ImageSummary>, BoxError>>;
    /// Whether the runtime gives a user-namespaced container its image by
    /// mapping the image's content rather than copying it re-owned. An `Err`
    /// is a runtime that could not say, never a "no".
    // spec: ACTU#user-namespace-facilities
    fn maps_images_without_copying<'a>(&'a self) -> BoxFuture<'a, Result<bool, BoxError>>;
    /// Whether the host confines containers, and whether the runtime's own
    /// policy is confining them. An `Err` is a host whose state could not be
    /// established, never one without the policy.
    // spec: ACTU#container-confinement
    fn confinement<'a>(&'a self) -> BoxFuture<'a, Result<Confinement, BoxError>>;
    /// The user the locally stored image `reference` is configured to run as,
    /// and its own user and group databases. A file the image does not have
    /// is `None`; an `Err` is a runtime that could not read the image, never
    /// an image without the files.
    // spec: ACTU#user-namespaces
    fn image_user_files<'a>(
        &'a self,
        reference: &'a str,
    ) -> BoxFuture<'a, Result<ImageUserFiles, BoxError>>;
    /// Remove an image by reference (tag, digest ref, or image ID).
    /// Returns `true` when the image was removed, `false` when it was not
    /// present locally.
    fn remove_image<'a>(
        &'a self,
        reference: &'a str,
        force: bool,
    ) -> BoxFuture<'a, Result<bool, BoxError>>;

    // Networks — one IPv6 /64 per pod instance.
    // The host bridge is assigned ::1 (gateway) and ::2 (mount endpoint).
    fn network_exists<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<bool, BoxError>>;
    /// Create the network with its bridge interface named `bridge_name`, and
    /// return the bridge name the runtime reports for it.
    fn create_network<'a>(
        &'a self,
        name: &'a str,
        bridge_name: &'a str,
        prefix: Ipv6Net,
        ipv4: Option<Ipv4Net>,
    ) -> BoxFuture<'a, Result<String, BoxError>>;
    fn remove_network<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>>;
    /// List all networks whose name starts with `prefix`.
    /// Returns the name and bridge interface name for each.
    fn list_networks<'a>(
        &'a self,
        prefix: &'a str,
    ) -> BoxFuture<'a, Result<Vec<NetworkSummary>, BoxError>>;

    // Volumes
    fn volume_exists<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<bool, BoxError>>;
    /// Create a container-runtime volume. Given an `owner`, its root is
    /// created owned by it and the container runtime does not re-own it when
    /// a container first mounts it.
    fn create_volume<'a>(
        &'a self,
        name: &'a str,
        tmpfs: bool,
        owner: Option<volume_store::VolumeOwner>,
    ) -> BoxFuture<'a, Result<(), BoxError>>;
    fn remove_volume<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>>;
    /// Returns the host filesystem path where the named volume is mounted.
    fn volume_mountpoint<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<std::path::PathBuf, BoxError>>;

    // Forced cleanup (e.g. seedling crashed while container was running)
    fn remove_container<'a>(
        &'a self,
        name: &'a str,
        force: bool,
    ) -> BoxFuture<'a, Result<(), BoxError>>;

    // Interactive shell sessions — runs a fresh ephemeral container with a PTY.
    fn exec<'a>(&'a self, spec: ContainerSpec) -> BoxFuture<'a, Result<ExecHandle, BoxError>>;

    // spec: RT#signal-delivery
    /// Send a POSIX signal to the running container's PID 1.
    /// Returns `Ok(true)` when the signal was delivered, `Ok(false)` when the
    /// container did not exist (already terminated). Other errors propagate.
    fn signal_container<'a>(
        &'a self,
        name: &'a str,
        signal: &'a str,
    ) -> BoxFuture<'a, Result<bool, BoxError>>;

    // spec: RT#command-execution
    /// Run a command (`argv`) inside the running container `name` and wait
    /// for it to exit. `extra_env` is layered on top of the container's
    /// environment. Returns what the command wrote and its exit code; the
    /// caller records the output with the container's logs.
    fn exec_command<'a>(
        &'a self,
        name: &'a str,
        argv: &'a [String],
        extra_env: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<ExecOutput, BoxError>>;

    /// Run a container from `spec` to completion and return what it wrote and
    /// its exit code. The container is removed once it exits.
    fn run_to_completion<'a>(
        &'a self,
        spec: ContainerSpec,
    ) -> BoxFuture<'a, Result<ExecOutput, BoxError>>;
}

pub trait ProcessManager: Send + Sync + 'static {
    // Transient units — container lifecycle; no unit file written to disk.
    /// Start a transient unit. The process manager paces the unit's automatic
    /// restarts, whatever its standing.
    // spec: AUTO#restart-pacing
    fn start_transient<'a>(
        &'a self,
        spec: TransientUnitSpec,
    ) -> BoxFuture<'a, Result<(), BoxError>>;
    /// Sends the stop signal; returns immediately without waiting.
    fn stop_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>>;
    /// Clears the failed state of a unit (equivalent to `systemctl reset-failed`).
    /// Required before re-starting a unit that hit its start rate limit.
    fn reset_failed_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>>;
    fn unit_state<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<UnitState>, BoxError>>;
    fn list_units<'a>(
        &'a self,
        prefix: &'a str,
    ) -> BoxFuture<'a, Result<Vec<UnitSummary>, BoxError>>;

    // Resource-control groups — the grouping the runtime owns.
    /// Make the resource-control groups this runtime owns provide for `apps`
    /// and for the runtime's infrastructure, creating, reweighting and
    /// forgetting as needed.
    ///
    /// Takes the whole set rather than one app at a time because the
    /// supervisor may re-read its configuration as global work: deciding once
    /// for the batch costs a single re-read instead of one per group. The
    /// implementation compares against what already exists, so a call that
    /// changes nothing costs nothing.
    ///
    /// `prune` is false when the caller could not account for every app this
    /// tick, so a short `apps` set never forgets a live app's group.
    // spec: PRIO#resource-control-groups
    fn sync_groups<'a>(
        &'a self,
        apps: Vec<AppStandings>,
        prune: bool,
    ) -> BoxFuture<'a, Result<(), BoxError>>;

    // Persistent units — written to the unit drop-in path.
    fn write_unit<'a>(
        &'a self,
        name: &'a str,
        content: &'a str,
    ) -> BoxFuture<'a, Result<(), BoxError>>;
    fn remove_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>>;
    fn daemon_reload<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>>;
    fn start_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>>;
}

pub trait NetworkProxy: Send + Sync + 'static {
    fn is_healthy<'a>(&'a self) -> BoxFuture<'a, Result<bool, BoxError>>;
    fn apply_config<'a>(&'a self, config: &'a ProxyConfig) -> BoxFuture<'a, Result<(), BoxError>>;

    /// When the proxy last refused a session of each DTLS-terminating ingress,
    /// by ingress name, for want of a flow to its service. An error is "could
    /// not be read", which is not "none refused".
    // spec: PRX#dtls-terminating-ingresses
    fn dtls_refusals<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<std::collections::BTreeMap<String, jiff::Timestamp>, BoxError>>;

    /// The proxy's own metrics, in the Prometheus text exposition format.
    // spec: MTR#ingress-metrics
    fn metrics_text<'a>(&'a self) -> BoxFuture<'a, Result<String, BoxError>> {
        Box::pin(async { Err("this proxy reports no metrics".into()) })
    }
}

pub trait DataPlane: Send + Sync + 'static {
    /// Atomically replace the packet rules the runtime holds as absolute
    /// state. Idempotent. Covers ingress redirection, service translation and
    /// mount translation.
    fn apply_rules<'a>(&'a self, rules: &'a DataPlaneRules) -> BoxFuture<'a, Result<(), BoxError>>;

    /// Replace the complete set of IPv6 service routes in the routing table.
    /// Each route maps a service IP to one or more pod instance IPs (ECMP).
    fn apply_routes<'a>(
        &'a self,
        routes: &'a [ServiceRoute],
    ) -> BoxFuture<'a, Result<(), BoxError>>;

    /// Install the isolation rules, which keep pods apart from one another
    /// and from the host, replacing them atomically if they are installed.
    /// Idempotent. Nothing removes them: workload containers outlive the
    /// runtime.
    fn ensure_isolation<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>>;

    /// Hold the metadata endpoint's address on a host interface, so the host
    /// delivers a pod's connections to it locally, adding it unless it is
    /// held already. Idempotent, and cheap enough to call on every
    /// reconciliation pass, which restores an address something else on the
    /// host removed. Nothing removes it: workload containers outlive the
    /// runtime, and their connections to the endpoint with them.
    // spec: INFRA#metadata-endpoint-addressing
    fn ensure_metadata_address<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>>;

    /// Have the proxy's replies to connections the host makes to its own
    /// loopback addresses reach them, which the host refuses of its own
    /// accord. Idempotent, and called on every reconciliation pass the proxy
    /// is up in, as what it sets goes with the proxy network's interface.
    /// Called only once the isolation rules are installed, which keep the
    /// proxy network from the loopback addresses otherwise.
    // spec: INFRA#host-originated-traffic
    fn ensure_loopback_replies<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>>;

    /// Why the rules that depend on the host's own addresses are not following
    /// changes to them, or `None` while they are. The rules held as absolute
    /// state take the addresses the host holds whenever they are applied, and
    /// follow them between applies.
    fn host_addresses_failure(&self) -> Option<String>;

    /// Replace the mount translations of every shell session with
    /// `sessions`, each session's translations keyed by its pod network name,
    /// atomically. Whatever was held before, an earlier failed write's
    /// leftovers or the sessions of an earlier run included, is gone once
    /// this succeeds, and on failure what was held is unchanged.
    fn write_sessions<'a>(
        &'a self,
        sessions: &'a SessionTable,
    ) -> BoxFuture<'a, Result<(), BoxError>>;

    /// Remove the rules held as absolute state, and the routes.
    fn clear_all<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>>;
}

/// Where the metadata endpoint's listener comes from, and where it is kept
/// across a restart of the runtime.
pub trait MetadataSockets: Send + Sync + 'static {
    /// A listening socket bound at `addr`, sending with a hop limit of 1.
    /// The runtime binds only when it adopted no kept listener, so whatever
    /// was kept is of no use to it and is let go first: a socket kept at
    /// `addr` would otherwise hold the address the bind needs.
    // spec: INFRA#metadata-endpoint-addressing
    fn bind(&self, addr: std::net::SocketAddrV6) -> std::io::Result<std::net::TcpListener>;

    /// Have `listener` handed back to the next run of the runtime, in place
    /// of whatever was kept before. Where nothing keeps sockets across a
    /// restart, this does nothing and succeeds.
    // spec: INFRA#metadata-endpoint-addressing
    fn keep(&self, listener: &std::net::TcpListener) -> Result<(), BoxError>;
}

/// The translator's network device as the host holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslatorLink {
    /// Whether the device is administratively up.
    pub up: bool,
    /// Whether a translator process is attached to the device.
    pub carrier: bool,
    /// The destinations the main routing table routes through the device.
    pub routes: Vec<ipnet::IpNet>,
}

/// The host side of the NAT64 translator: its network device, the routes
/// through it, and the forwarding it relies on. The translator itself runs as
/// an infrastructure container, which [`translator`] manages.
// spec: NAT64#translator-lifecycle
pub trait TranslatorHost: Send + Sync + 'static {
    /// Enable the host's IPv4 and IPv6 forwarding.
    // spec: NAT64#translator
    fn ensure_forwarding(&self) -> BoxFuture<'_, Result<(), BoxError>>;

    /// Each address the host holds within, and each route other than a
    /// default route that overlaps, any of `prefixes`, described for an
    /// operator. Those on the device named `own` are left out.
    // spec: NAT64#translator-addresses
    fn conflicts<'a>(
        &'a self,
        own: Option<&'a str>,
        prefixes: &'a [ipnet::IpNet],
    ) -> BoxFuture<'a, Result<Vec<String>, BoxError>>;

    /// Whether a translator is attached to the device named `name`, or `None`
    /// when the host has no such device. Read from the device alone, as the
    /// wait for a translator to attach asks this many times over and needs
    /// nothing else of it. A listing that cannot be read is an error, never
    /// `None`.
    fn attached<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<bool>, BoxError>>;

    /// The device named `name`, with the routes through it, or `None` when
    /// the host has none. A listing that cannot be read is an error, never
    /// `None`.
    fn link<'a>(&'a self, name: &'a str)
    -> BoxFuture<'a, Result<Option<TranslatorLink>, BoxError>>;

    /// Bring the device named `name` up and route each of `routes` through it.
    fn route_link<'a>(
        &'a self,
        name: &'a str,
        routes: &'a [ipnet::IpNet],
    ) -> BoxFuture<'a, Result<(), BoxError>>;

    /// Delete the device named `name`, and with it the routes through it.
    /// Deleting a device that does not exist is not an error.
    fn remove_link<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>>;
}

/// Makes sockets in the networks of running containers.
pub trait ContainerNetworks: Send + Sync + 'static {
    /// Sockets in the network of the process `pid`.
    fn sockets(&self, pid: u32) -> BoxFuture<'_, Result<NetworkSockets, BoxError>>;
}

/// Unconnected IPv6 sockets. A socket stays in the network it was made in,
/// whichever thread goes on to use it.
pub struct NetworkSockets {
    pub tcp: tokio::net::TcpSocket,
    pub udp: std::net::UdpSocket,
}

impl NetworkSockets {
    /// Make the sockets in the network of the calling thread.
    pub fn create() -> std::io::Result<Self> {
        let udp = std::net::UdpSocket::bind((std::net::Ipv6Addr::UNSPECIFIED, 0))?;
        udp.set_nonblocking(true)?;
        Ok(Self {
            tcp: tokio::net::TcpSocket::new_v6()?,
            udp,
        })
    }
}

// ---------------------------------------------------------------------------
// System
// ---------------------------------------------------------------------------

pub struct System {
    pub container: Arc<dyn ContainerRuntime>,
    pub process: Arc<dyn ProcessManager>,
    pub proxy: Arc<dyn NetworkProxy>,
    pub data_plane: Arc<dyn DataPlane>,
    pub volume_store: Arc<volume_store::VolumeStore>,
    /// Where log streams are read from.
    pub journal: Arc<dyn journal::JournalSource>,
    /// The host side of the NAT64 translator.
    pub translator: Arc<dyn TranslatorHost>,
    /// The host's user database, in which ID ranges are checked free and
    /// published.
    pub users: Arc<dyn crate::runtime::id_ranges::UserDatabase>,
    /// How the resolver is asked whether it is healthy.
    pub resolver_health: Arc<dyn resolver::ResolverHealth>,
    /// Whether the container runtime and process manager are reachable.
    /// While either is not, the daemon runs degraded: the
    /// backend is an erroring stub (see [`unavailable`]), the OI, database and
    /// reconciler run so the operator can see the fault, and no workloads are
    /// actuated. The reconciler probes the backends again, and
    /// [`Self::container`] and [`Self::process`] become the working ones when
    /// a probe reaches them.
    pub backends: backends::Backends,
    /// Whether the isolation rules are installed. While they are not, no
    /// workload container and no shell session starts.
    pub isolation: isolation::Isolation,
    /// What the reconciler last found of the NAT64 translator, for what
    /// reports it rather than acts on it.
    pub nat64_seen: translator::Observed,
    /// Whether the metadata endpoint is served. While it is not, no workload
    /// container and no shell session starts.
    pub metadata: metadata_endpoint::MetadataEndpoint,
    /// The mount translations of live shell sessions.
    pub session_mounts: session_mounts::SessionMounts,
    /// Where the proxy sends apps' traffic, for checking that it can.
    // spec: INFRA#runtime-endpoint-checks
    pub app_addrs: endpoint_checks::AppAddrs,
    /// The current declared writes of the named tmpfs volumes, and the keyed
    /// digests their records are compared by.
    // spec: ACTU#tmpfs-declared-write-changes
    pub tmpfs: tmpfs_writes::TmpfsVolumes,
    /// Whether this run has checked the existing networks and replaced each
    /// one unfit to keep. Until it has, a network created before an upgrade
    /// may be on a bridge the isolation rules do not match, so a pod can be on
    /// an unfiltered bridge, or one the container runtime isolates, dropping
    /// traffic the isolation rules admit.
    networks_checked: AtomicBool,
    /// Applies each Postgres cluster's tuning.
    // spec: PGCL#settings
    pub postgres_tuner: crate::runtime::postgres::tuner::Tuner,
    /// How each live Postgres database stood at the last readiness pass, and
    /// the guards that hold a mapping still while an instance starts.
    // spec: PGDA#readiness
    pub postgres_databases: crate::runtime::postgres::running::Databases,
    /// What each image resolves each container user to.
    image_users: image_users::ImageUsers,
}

impl System {
    /// Where the host keeps the storage containers' volumes are bound from.
    pub fn volume_roots(&self) -> translate::container::VolumeRoots<'_> {
        translate::container::VolumeRoots {
            named: Some(self.volume_store.volumes_dir()),
            tmpfs: self.tmpfs.root(),
        }
    }

    /// The ID the container `spec` would run as that its user namespace does
    /// not map, resolved through its image's own user and group databases.
    /// `None` where every ID is mapped, or where the image's databases could
    /// not be read: the container runtime then refuses such a container
    /// itself as it starts it, naming no ID, so an unreadable image does not
    /// hold back a container that would run.
    // spec: ACTU#user-namespaces
    pub async fn unmapped_image_id(
        &self,
        spec: &types::ContainerSpec,
    ) -> Option<image_users::UnmappedId> {
        let image_id = match self.container.local_image_id(&spec.image).await {
            Ok(Some(id)) => id,
            Ok(None) => return None,
            Err(e) => {
                tracing::warn!(image = %spec.image, "cannot tell which image to resolve the container's user in: {e}");
                return None;
            }
        };
        let user = spec.user.as_deref();
        if let Some(unmapped) = self.image_users.get(&image_id, user) {
            return unmapped;
        }
        match self.container.image_user_files(&image_id).await {
            Ok(files) => {
                let unmapped = image_users::unmapped_id(user, &files);
                self.image_users.insert(&image_id, user, unmapped);
                unmapped
            }
            Err(e) => {
                tracing::warn!(image = %spec.image, "cannot read the image's user and group databases: {e}");
                None
            }
        }
    }

    /// Whether the existing networks have been checked; see
    /// [`startup_cleanup::replace_unfit_networks`].
    pub fn networks_checked(&self) -> bool {
        self.networks_checked.load(Ordering::Acquire)
    }

    /// Record whether the existing networks have been checked.
    pub fn set_networks_checked(&self, checked: bool) {
        self.networks_checked.store(checked, Ordering::Release);
    }

    /// Install the isolation rules unless they are installed, or the delay
    /// since the last failed install has yet to pass.
    pub async fn ensure_isolation(&self) -> Result<(), isolation::IsolationMissing> {
        self.isolation.ensure(&*self.data_plane).await
    }

    /// Apply the isolation rules again if they are installed, restoring any
    /// that something else on the host removed; otherwise as
    /// [`Self::ensure_isolation`].
    pub async fn reassert_isolation(&self) -> Result<(), isolation::IsolationMissing> {
        self.isolation.reassert(&*self.data_plane).await
    }

    /// Serve the metadata endpoint unless it is served, or the delay since
    /// the last failed attempt has yet to pass.
    pub async fn ensure_metadata_endpoint(
        &self,
    ) -> Result<(), metadata_endpoint::MetadataEndpointDown> {
        self.metadata.ensure(&*self.data_plane).await
    }

    /// Ensure the metadata endpoint's address again if the endpoint is served,
    /// restoring it if something else on the host removed it; otherwise as
    /// [`Self::ensure_metadata_endpoint`].
    pub async fn reassert_metadata_endpoint(
        &self,
    ) -> Result<(), metadata_endpoint::MetadataEndpointDown> {
        self.metadata.reassert(&*self.data_plane).await
    }

    /// Determine whether each user namespace facility is present, as a range
    /// holder's container needs.
    // spec: ACTU#user-namespace-facilities
    pub async fn user_namespace_facilities(
        &self,
        db: &crate::runtime::db::DbHandle,
    ) -> UserNamespaceFacilities {
        const IMAGES: &str = "the container runtime giving user-namespaced containers their \
                              images without copying them";
        const USERS: &str = "the host's user database resolving the published ID ranges";

        let images = self
            .container
            .maps_images_without_copying()
            .await
            .map_err(|e| e.to_string());
        // spec: ACTU#user-namespaces
        // The allocator reads every ID the database holds, so a database that
        // answers single lookups but cannot be read in full is not
        // established either.
        let users = Arc::clone(&self.users);
        let readable = tokio::task::spawn_blocking(move || users.taken().map(drop))
            .await
            .map_err(|e| e.to_string())
            .flatten()
            .map_err(|e| format!("reading every ID it holds: {e}"));
        let resolves = match readable {
            Ok(()) => {
                let users = Arc::clone(&self.users);
                db.call(move |db| crate::runtime::id_ranges::user_database_resolves(db, &*users))
            }
            Err(e) => Err(e),
        };

        let mut found = UserNamespaceFacilities::default();
        for (facility, present) in [(IMAGES, images), (USERS, resolves)] {
            match present {
                Ok(true) => {}
                Ok(false) => found.missing.push(facility),
                Err(e) => found.undetermined.push(format!("{facility} ({e})")),
            }
        }
        found
    }

    /// The reason the daemon is running in degraded mode, if it is.
    pub fn degraded_reason(&self) -> Option<String> {
        self.backends.unavailable_reason()
    }

    /// Probe an unavailable backend again, if the delay since the last probe
    /// has passed, and say why one is still unavailable.
    pub async fn probe_backends(&self) -> Option<String> {
        self.backends.probe_unavailable().await
    }
}

/// What one determination of the user namespace facilities found. A facility
/// in neither list was established present.
#[derive(Debug, Default)]
pub struct UserNamespaceFacilities {
    /// The facilities established missing.
    pub missing: Vec<&'static str>,
    /// The facilities that could not be established, each with why.
    pub undetermined: Vec<String>,
}

impl UserNamespaceFacilities {
    /// Why no range holder's container may start, or `None` when both
    /// facilities were established present.
    // spec: ACTU#user-namespace-facilities
    pub fn withheld(&self) -> Option<String> {
        if !self.missing.is_empty() {
            Some(format!(
                "user namespace facilities missing: {}",
                self.missing.join("; ")
            ))
        } else if !self.undetermined.is_empty() {
            Some(format!(
                "user namespace facilities could not be established: {}",
                self.undetermined.join("; ")
            ))
        } else {
            None
        }
    }
}

// spec: INFRA#host-prefix-derivation
/// Derive the node's /48 ULA prefix from the host's machine identifier, as
/// the platform reads it.
///
/// The identifier (whitespace-trimmed) is hashed with SHA-256; the first four
/// bytes of the digest fill octets 2–5 of the prefix:
///
/// ```text
/// fd5e : <hash[0]><hash[1]> : <hash[2]><hash[3]> :: /48
/// ```
///
/// Hashing instead of direct interpretation means the derivation is
/// agnostic to the identifier's format (plain hex, UUID with dashes, etc.).
pub fn node_prefix_from_machine_id(machine_id: &str) -> std::io::Result<Ipv6Net> {
    let trimmed = machine_id.trim();
    if trimmed.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "machine-id is empty",
        ));
    }

    let digest = Sha256::digest(trimmed.as_bytes());

    let mut octets = [0u8; 16];
    octets[0] = 0xfd;
    octets[1] = 0x5e;
    octets[2] = digest[0];
    octets[3] = digest[1];
    octets[4] = digest[2];
    octets[5] = digest[3];

    Ok(Ipv6Net::new(std::net::Ipv6Addr::from(octets), 48)
        .expect("48 is a valid IPv6 prefix length"))
}

/// What the host platform provides the runtime with, beyond what the runtime
/// builds itself.
pub struct Platform {
    pub connector: Arc<dyn backends::Connector>,
    pub data_plane: Arc<dyn DataPlane>,
    pub journal: Arc<dyn journal::JournalSource>,
    pub storage: Arc<dyn volume_store::VolumeStorage>,
    pub translator: Arc<dyn TranslatorHost>,
    pub users: Arc<dyn crate::runtime::id_ranges::UserDatabase>,
    pub metadata_sockets: Arc<dyn MetadataSockets>,
    /// The sockets the service manager handed back at start, which an
    /// earlier run kept.
    pub inherited_sockets: Vec<crate::runtime::metadata::listener::InheritedSocket>,
    /// The cipher under the host's secret key.
    pub cipher: Arc<crate::runtime::secrets::Cipher>,
}

/// Result of `System::setup` / `System::setup_stubbed`: the assembled system
/// handle alongside the live Caddy admin client (or a placeholder under stub
/// mode).
pub type SystemSetup = (Arc<System>, Arc<tokio::sync::RwLock<reqwest::Client>>);

impl System {
    // spec: PRX#proxy-lifecycle
    /// Initialize all system backends, ensure Caddy is running, and return the
    /// assembled `System` handle alongside the Caddy admin client handle.
    ///
    /// `recorded_pod_prefixes` is the prefix recorded for each pod network, or
    /// `None` when the records could not be read; see
    /// [`startup_cleanup::replace_unfit_networks`].
    ///
    /// Errors from individual backends are returned as boxed trait objects so
    /// callers do not need to depend on internal error types.
    pub async fn setup(
        platform: Platform,
        node_prefix: Ipv6Net,
        data_dir: &Path,
        recorded_pod_prefixes: Option<HashMap<String, Ipv6Net>>,
    ) -> Result<SystemSetup, BoxError> {
        // spec: INFRA#pod-network-sources
        // spec: INFRA#forwarding-policy
        // spec: INFRA#pod-traffic-to-the-host
        // spec: INFRA#access-to-runtime-endpoints
        // Before anything that might start a container on a pod network. A
        // failure is retried from the reconciliation loop, which starts no
        // workload until an install succeeds.
        let isolation = isolation::Isolation::default();
        let _ = isolation.ensure(&*platform.data_plane).await;
        // spec: INFRA#metadata-endpoint-addressing
        // Workloads outlive the runtime, so the endpoint is served again as
        // soon as it can be. A failure is retried from the reconciliation
        // loop, which starts no workload until the endpoint is served.
        let metadata_addr = metadata_endpoint::endpoint_addr(&node_prefix);
        let metadata = metadata_endpoint::MetadataEndpoint::new(
            metadata_addr,
            platform.metadata_sockets,
            crate::runtime::metadata::listener::adopt(platform.inherited_sockets, metadata_addr),
        );
        let _ = metadata.ensure(&*platform.data_plane).await;
        let session_mounts = session_mounts::SessionMounts::default();

        // spec: INFRA#unavailable-backends — bring up the container runtime
        // and process manager best-effort. If either connection fails
        // the daemon must NOT crash-loop: either being down is a
        // recoverable host-configuration problem, and a crash-loop hides it
        // behind restart churn with no operator-visible signal. Instead we swap
        // in erroring backends, record the reason, and let the OI, database, and
        // reconciler come up so the operator sees a system-wide fault explaining
        // what is broken.
        let connector = platform.connector;
        let backends = backends::Backends::new(
            Arc::clone(&connector),
            connector.container().await,
            connector.process().await,
        );
        if let Some(reason) = backends.unavailable_reason() {
            tracing::error!(
                "{reason} — starting in degraded mode; the operator interface will \
                 report a system fault and no workloads will be actuated until the \
                 backend is reachable again"
            );
        }
        let (container, process) = (backends.container(), backends.process());

        // spec: INFRA#pod-networks
        // Before Caddy comes up, so that a proxy network it would otherwise
        // run on is replaced first. A check that could not run or finish is
        // retried from the reconciliation loop.
        let networks_checked = backends.unavailable_reason().is_none()
            && startup_cleanup::replace_unfit_networks(&*container, recorded_pod_prefixes.as_ref())
                .await;

        // spec: PRX#proxy-lifecycle
        // spec: ACTU#user-namespaces
        // The proxy is brought up by the reconciler, which checks the user
        // namespace facilities and allocates the proxy's ID range first, then
        // swaps the admin client to the live socket. Until its first pass the
        // daemon holds a placeholder client; a proxy still running from the
        // previous run keeps serving meanwhile.
        let caddy_proxy = Arc::new(caddy::CaddyProxy::placeholder()?);
        let caddy_admin_client = caddy_proxy.admin_client_handle();
        let proxy: Arc<dyn NetworkProxy> = caddy_proxy;

        // The host keeps clusters' socket directories under its run
        // directory, so a socket path fits the platform's limit whatever the
        // data directory is. Only the host's store does: every other one
        // keeps them under its own data directory.
        // spec: PGCL#reaching-a-cluster
        let volume_store = volume_store::VolumeStore::new(data_dir, platform.storage)?
            .with_postgres_sockets(std::path::PathBuf::from(
                crate::runtime::postgres::paths::SOCKET_ROOT,
            ))
            .with_postgres_conf(std::path::PathBuf::from(
                crate::runtime::postgres::paths::CONF_ROOT,
            ));

        let system = Arc::new(Self {
            tmpfs: tmpfs_writes::TmpfsVolumes::new(platform.cipher, TMPFS_VOLUMES_DIR.into()),
            container,
            process,
            proxy,
            data_plane: platform.data_plane,
            volume_store: Arc::new(volume_store),
            journal: platform.journal,
            translator: platform.translator,
            users: platform.users,
            resolver_health: Arc::new(resolver::HttpResolverHealth::default()),
            backends,
            isolation,
            nat64_seen: translator::Observed::default(),
            metadata,
            session_mounts,
            app_addrs: endpoint_checks::AppAddrs::default(),
            networks_checked: AtomicBool::new(networks_checked),
            postgres_tuner: Default::default(),
            postgres_databases: Default::default(),
            image_users: image_users::ImageUsers::default(),
        });
        Ok((system, caddy_admin_client))
    }

    /// Setup variant that uses in-memory stubs for every backend. Lets the
    /// daemon boot without podman / systemd / nftables / Caddy. The
    /// `caddy_admin_client` is a vestigial reqwest::Client that points at
    /// nowhere — fine because the stub `NetworkProxy` doesn't use it. Every
    /// host-system effect is faked; OI handlers, reconciliation, DB, and
    /// event emission remain real. Intended for end-to-end UI tests
    /// (Playwright) and as a foundation for future integration tests of
    /// individual subsystems. Volumes are kept in `storage` and logs are read
    /// from `journal`, so the daemon can still keep volumes as the host does
    /// and show the breadcrumbs it writes.
    pub fn setup_stubbed(
        data_dir: &Path,
        storage: Arc<dyn volume_store::VolumeStorage>,
        journal: Arc<dyn journal::JournalSource>,
        cipher: Arc<crate::runtime::secrets::Cipher>,
    ) -> Result<SystemSetup, BoxError> {
        let volumes_root = data_dir.join("stub-volumes");
        std::fs::create_dir_all(&volumes_root)?;

        let container = Arc::new(stub::StubContainerRuntime::new(volumes_root));
        let process = Arc::new(stub::StubProcessManager::new(Arc::clone(&container)));
        let data_plane_arc: Arc<dyn DataPlane> = Arc::new(stub::StubDataPlane::default());
        let proxy: Arc<dyn NetworkProxy> = Arc::new(stub::StubNetworkProxy);

        let volume_store = volume_store::VolumeStore::new(data_dir, storage)?;

        // The caddy_admin_client field on Reconciler holds the live HTTP
        // client used during blue/green Caddy upgrades. Stub mode never
        // upgrades Caddy, so a placeholder client suffices.
        let placeholder_client = reqwest::Client::builder()
            .build()
            .expect("default reqwest client builds");
        let caddy_admin_client = Arc::new(tokio::sync::RwLock::new(placeholder_client));

        let backends = backends::Backends::working(
            container as Arc<dyn ContainerRuntime>,
            process as Arc<dyn ProcessManager>,
        );
        let system = Arc::new(Self {
            // Beside the stub volumes rather than in /run, so a stubbed
            // runtime keeps nothing outside its data directory.
            tmpfs: tmpfs_writes::TmpfsVolumes::new(cipher, data_dir.join("tmpfs-volumes")),
            container: backends.container(),
            process: backends.process(),
            proxy,
            data_plane: data_plane_arc,
            volume_store: Arc::new(volume_store),
            journal,
            translator: Arc::new(stub::StubTranslatorHost::default()),
            users: Arc::new(stub::StubUserDatabase::default()),
            // The stub runtime's resolver container serves nothing to ask.
            resolver_health: Arc::new(stub::StubResolverHealth),
            backends,
            isolation: isolation::Isolation::default(),
            nat64_seen: translator::Observed::default(),
            metadata: stub::StubMetadataSockets::endpoint(),
            session_mounts: session_mounts::SessionMounts::default(),
            app_addrs: endpoint_checks::AppAddrs::default(),
            // No network here predates an upgrade.
            networks_checked: AtomicBool::new(true),
            postgres_tuner: Default::default(),
            postgres_databases: Default::default(),
            image_users: image_users::ImageUsers::default(),
        });
        Ok((system, caddy_admin_client))
    }

    /// A `System` whose container runtime and process manager fail every call,
    /// as they do when neither could be reached at startup and the daemon came
    /// up in degraded mode.
    ///
    /// The counterpart to [`Self::setup_stubbed`], which fakes success: this
    /// one lets a test exercise what the daemon does when the world will not
    /// answer, rather than only what it does when the world agrees.
    pub fn setup_unavailable(
        data_dir: &Path,
        cipher: Arc<crate::runtime::secrets::Cipher>,
    ) -> Result<SystemSetup, BoxError> {
        let volume_store =
            volume_store::VolumeStore::new(data_dir, Arc::new(stub::StubVolumeStorage::default()))?;
        let placeholder_client = reqwest::Client::builder()
            .build()
            .expect("default reqwest client builds");
        let caddy_admin_client = Arc::new(tokio::sync::RwLock::new(placeholder_client));

        let backends = backends::Backends::unreachable("backends unavailable");
        let system = Arc::new(Self {
            tmpfs: tmpfs_writes::TmpfsVolumes::new(cipher, TMPFS_VOLUMES_DIR.into()),
            container: backends.container(),
            process: backends.process(),
            proxy: Arc::new(stub::StubNetworkProxy),
            data_plane: Arc::new(stub::StubDataPlane::default()),
            volume_store: Arc::new(volume_store),
            journal: Arc::new(stub::StubJournal),
            translator: Arc::new(stub::StubTranslatorHost::default()),
            users: Arc::new(stub::StubUserDatabase::default()),
            resolver_health: Arc::new(resolver::HttpResolverHealth::default()),
            backends,
            isolation: isolation::Isolation::default(),
            nat64_seen: translator::Observed::default(),
            metadata: stub::StubMetadataSockets::endpoint(),
            session_mounts: session_mounts::SessionMounts::default(),
            app_addrs: endpoint_checks::AppAddrs::default(),
            // No network here predates an upgrade.
            networks_checked: AtomicBool::new(true),
            postgres_tuner: Default::default(),
            postgres_databases: Default::default(),
            image_users: image_users::ImageUsers::default(),
        });
        Ok((system, caddy_admin_client))
    }

    /// A `System` on `backends` and `proxy`, with stubs for everything else,
    /// for tests that need a backend of their own.
    #[cfg(test)]
    pub(crate) fn for_tests(
        backends: backends::Backends,
        proxy: Arc<dyn NetworkProxy>,
        data_dir: &Path,
    ) -> Self {
        Self {
            tmpfs: tmpfs_writes::TmpfsVolumes::new(
                Arc::new(crate::runtime::secrets::Cipher::for_tests()),
                data_dir.join("tmpfs-volumes"),
            ),
            container: backends.container(),
            process: backends.process(),
            proxy,
            data_plane: Arc::new(stub::StubDataPlane::default()),
            volume_store: Arc::new(
                volume_store::VolumeStore::new(
                    data_dir,
                    Arc::new(stub::StubVolumeStorage::default()),
                )
                .expect("the volume store opens"),
            ),
            journal: Arc::new(stub::StubJournal),
            translator: Arc::new(stub::StubTranslatorHost::default()),
            users: Arc::new(stub::StubUserDatabase::default()),
            resolver_health: Arc::new(stub::StubResolverHealth),
            backends,
            isolation: isolation::Isolation::default(),
            nat64_seen: translator::Observed::default(),
            metadata: stub::StubMetadataSockets::endpoint(),
            session_mounts: session_mounts::SessionMounts::default(),
            app_addrs: endpoint_checks::AppAddrs::default(),
            // No network here predates an upgrade.
            networks_checked: AtomicBool::new(true),
            postgres_tuner: Default::default(),
            postgres_databases: Default::default(),
            image_users: image_users::ImageUsers::default(),
        }
    }
}

#[cfg(test)]
mod infrastructure_credits_tests;

#[cfg(test)]
mod gateway_tests {
    use super::{first_host_v4, first_host_v6};

    // spec: INFRA#pod-networks
    #[test]
    fn the_gateway_is_the_first_host_address_of_the_prefix() {
        let gw = |p: &str| first_host_v6(&p.parse().unwrap());
        assert_eq!(
            gw("fd5e:ed12:3456:4a07::/64"),
            Some("fd5e:ed12:3456:4a07::1".parse().unwrap())
        );
        // Carved from one /64, two networks do not share a gateway.
        assert_ne!(
            gw("fd5e:ed12:3456:4a07::/80"),
            gw("fd5e:ed12:3456:4a07:1::/80")
        );
        // The gateway lies inside the subnet, off its network address.
        let p: ipnet::Ipv6Net = "fd5e:ed12:3456:4a07:1::/80".parse().unwrap();
        let g = first_host_v6(&p).unwrap();
        assert!(p.contains(&g) && g != p.network());
        assert_eq!(
            first_host_v4(&"10.89.4.0/24".parse().unwrap()),
            Some("10.89.4.1".parse().unwrap())
        );
    }

    // spec: INFRA#pod-networks
    #[test]
    fn a_prefix_with_no_room_for_a_gateway_is_refused() {
        assert_eq!(first_host_v6(&"fd5e::1/128".parse().unwrap()), None);
        assert_eq!(first_host_v6(&"fd5e::/127".parse().unwrap()), None);
        assert_eq!(first_host_v4(&"10.0.0.0/31".parse().unwrap()), None);
    }

    // spec: PRX#proxy-addresses
    #[test]
    fn the_proxy_source_subnets_are_the_proxy_networks_prefix() {
        let node: ipnet::Ipv6Net = "fd5e:ed12:3456::/48".parse().unwrap();
        assert_eq!(
            super::proxy_source_subnets(&node),
            vec!["fd5e:ed12:3456:ff00::/64".parse::<ipnet::IpNet>().unwrap()]
        );
    }

    // The proxy and resolver bridges are created like any pod network, so the
    // address the host binds on is the gateway that creation assigns.
    #[test]
    fn infra_bridge_gateways_are_their_networks_first_host() {
        let node: ipnet::Ipv6Net = "fd5e:ed12:3456::/48".parse().unwrap();
        assert_eq!(
            super::proxy_bridge_gateway(&node),
            "fd5e:ed12:3456:ff00::1"
                .parse::<std::net::Ipv6Addr>()
                .unwrap()
        );
        assert_eq!(
            super::resolver::resolver_gateway_addr(&node),
            "fd5e:ed12:3456:fd00::1"
                .parse::<std::net::Ipv6Addr>()
                .unwrap()
        );
    }
}

#[cfg(test)]
mod bridge_name_tests {
    use super::{POD_BRIDGE_PREFIX, PROXY_BRIDGE, RESOLVER_BRIDGE, pod_bridge_name};

    /// Linux refuses interface names longer than this.
    const IFNAMSIZ_CHARS: usize = 15;

    #[test]
    fn a_pod_bridge_is_named_after_its_subnet_id() {
        let name = |p: &str| pod_bridge_name(&p.parse().unwrap());
        assert_eq!(name("fd5e:1234:5678:0a1b::/64"), "sdp-0a1b");
        assert_eq!(name("fd5e:1234:5678:4::/64"), "sdp-0004");
        assert_eq!(name("fd5e:1234:5678:ffff::/64"), "sdp-ffff");
        assert_ne!(
            name("fd5e:1234:5678:0400::/64"),
            name("fd5e:1234:5678:0401::/64")
        );
    }

    #[test]
    fn every_bridge_name_fits_an_interface_name() {
        let widest = pod_bridge_name(&"fd5e:1234:5678:ffff::/64".parse().unwrap());
        for name in [widest.as_str(), PROXY_BRIDGE, RESOLVER_BRIDGE] {
            assert!(name.len() <= IFNAMSIZ_CHARS, "{name} is too long");
        }
        assert!(widest.starts_with(POD_BRIDGE_PREFIX));
        assert!(!PROXY_BRIDGE.starts_with(POD_BRIDGE_PREFIX));
        assert!(!RESOLVER_BRIDGE.starts_with(POD_BRIDGE_PREFIX));
    }
}

#[cfg(test)]
mod node_prefix_tests {
    use super::node_prefix_from_machine_id;

    // spec: INFRA#host-prefix-derivation
    #[test]
    fn the_prefix_is_a_ula_48_derived_from_the_trimmed_identifier() {
        let prefix = node_prefix_from_machine_id("0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(prefix.prefix_len(), 48);
        assert_eq!(prefix.network().segments()[0], 0xfd5e);
        assert_eq!(
            node_prefix_from_machine_id("  0123456789abcdef0123456789abcdef\n").unwrap(),
            prefix
        );
        assert_ne!(
            node_prefix_from_machine_id("fedcba9876543210fedcba9876543210").unwrap(),
            prefix
        );
    }

    // spec: INFRA#host-prefix-derivation
    #[test]
    fn an_empty_identifier_is_refused() {
        assert!(node_prefix_from_machine_id(" \n").is_err());
    }
}

#[cfg(test)]
mod is_infra_network_tests {
    use super::*;

    #[test]
    fn excludes_proxy_and_resolver_networks_by_exact_name() {
        // Both networks are bare ("seedling-proxy", "seedling-resolver");
        // earlier filters using "seedling-caddy-" / "seedling-resolver-"
        // prefixes did not match these names — letting the orphan sweep
        // delete them on every startup.
        assert!(is_infra_network("seedling-proxy"));
        assert!(is_infra_network("seedling-resolver"));
    }

    #[test]
    fn excludes_mount_networks_by_prefix() {
        assert!(is_infra_network("seedling-mount-foo"));
        assert!(is_infra_network("seedling-mount-"));
    }

    #[test]
    fn accepts_app_pod_networks_as_non_infra() {
        assert!(!is_infra_network("seedling-myapp"));
        assert!(!is_infra_network(
            "seedling-postgres-tamanu-postgres-0746d008"
        ));
    }

    #[test]
    fn does_not_match_infra_container_names() {
        // The container slot names used to be the basis of the prefix
        // filter; they must not be confused with the network names.
        assert!(!is_infra_network("seedling-resolver-blue"));
        assert!(!is_infra_network("seedling-caddy-green"));
    }
}
