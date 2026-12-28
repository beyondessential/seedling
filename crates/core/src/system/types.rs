use std::{
    collections::{BTreeMap, HashMap},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4},
    num::NonZeroU64,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use ipnet::Ipv6Net;
use seedling_protocol::{env::EnvVar, names::AppName};
use serde::{Deserialize, Serialize};

use crate::defs::service::ServiceId;

// ---------------------------------------------------------------------------
// Container observation
// ---------------------------------------------------------------------------

/// Label carrying the hash of the configuration a container was started with,
/// so a later observation can tell whether it is still what is wanted. Written
/// by the translation that builds a container's spec and read back off the
/// running container, so both sides name it from here.
pub const SPEC_HASH_LABEL: &str = "seedling.spec-hash";

/// Label carrying the first host ID of the ID range a container was started
/// on, in decimal. Written wherever a container is given its user namespace and
/// read back off the running container, so a later observation can tell
/// whether it is still on its range holder's recorded range.
// spec: ACTU#user-namespaces
pub const ID_RANGE_LABEL: &str = "seedling.id-range";

/// Label carrying the version of the software an infrastructure container was
/// started for, as the [infrastructure credits](seedling_licences::INFRASTRUCTURE)
/// give it. Written by the runtime as it starts the container and read back off
/// it, so an instance left running from an earlier image still names its own.
// spec: STS#infrastructure-status
pub const VERSION_LABEL: &str = "seedling.version";

/// The `--label` value recording that a container runs the version of
/// `software` the infrastructure credits give.
///
/// # Panics
///
/// Where the credits give `software` no version, which they do for all the
/// software the runtime runs in containers of its own.
pub fn version_label(software: &str) -> String {
    let version = seedling_licences::infrastructure_version(software)
        .expect("the runtime's own software is credited with its version");
    format!("{VERSION_LABEL}={version}")
}

/// Label naming the app a workload container belongs to. Written by the
/// translation that builds a container's spec and read by the startup sweep,
/// which keeps a pod network only while a container of a registered app uses
/// it, so both sides name it from here.
pub const APP_LABEL: &str = "seedling.app";

/// Label carrying the identity of the resource instance a container runs, as
/// its hexadecimal form. Written by the translation that builds a container's
/// spec and read by whoever looks for the container of a known instance, so
/// both sides name it from here.
pub const INSTANCE_LABEL: &str = "seedling.instance";

/// Label carrying the names of the Postgres databases a container's pod
/// mounts, comma separated, absent where it mounts none. Written by the
/// translation that builds a container's spec and read by whoever looks for a
/// running pod that mounts a database, so both sides name it from here.
// spec: PGDA#removing-a-mapping
pub const POSTGRES_DATABASES_LABEL: &str = "seedling.postgres-databases";

/// Label carrying the restart generation a container was started with, absent
/// where no restart has been recorded for its deployment. Written by the
/// translation that builds a container's spec and read back off the running
/// container by whoever waits for a restart to be applied, so both sides name
/// it from here.
// spec: CTL#deployment-restart
pub const RESTART_GEN_LABEL: &str = "seedling.restart-gen";

/// Label marking an operator session's container, and which kind of session.
/// Written when a shell is opened and read by the sweeps that remove sessions
/// a daemon restart left behind, and by the startup sweep, which keeps a pod
/// network while a live session uses it.
pub const SESSION_LABEL: &str = "seedling.session";

/// The label carrying a shell session's id on its container, by which a sweep
/// tells whether an ended session's container is gone before releasing its
/// ID range.
// spec: ACTU#user-namespaces
pub const SESSION_ID_LABEL: &str = "seedling.session-id";

#[derive(Debug, Clone)]
pub struct ContainerState {
    pub status: ContainerStatus,
    pub health: ContainerHealth,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub started_at: Option<SystemTime>,
    pub finished_at: Option<SystemTime>,
    /// The container's IPv6 address on its pod network, if known.
    pub pod_addr: Option<Ipv6Addr>,
    /// The container's IPv4 address on its pod network, if known.
    pub pod_addr_v4: Option<Ipv4Addr>,
    /// The reference of the image the container was started from, if known.
    pub image: Option<String>,
    /// The image ID (config digest) the container was started from, if known.
    pub image_id: Option<String>,
    /// The [`SPEC_HASH_LABEL`] value from the running container, if present.
    /// Used to detect config drift without re-running the spec computation.
    pub spec_hash: Option<String>,
    /// The [`VERSION_LABEL`] value from the container, if present.
    pub version: Option<String>,
    /// The [`ID_RANGE_LABEL`] value from the container, if present and a
    /// number: the first host ID of the range it was started on.
    // spec: ACTU#user-namespaces
    pub id_range: Option<u32>,
    /// The most the container can hold in shared memory segments, in bytes,
    /// if known.
    pub shm_size: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerStatus {
    Created,
    Running,
    Paused,
    Exited,
    /// Draining: podman's `stopping` / `removing`. The container still exists
    /// and may still hold its volumes and network — a long `stop_timeout_secs`
    /// keeps it here for as long as the workload takes to shut down.
    ///
    /// Distinct from `Exited` and emphatically not from `Unknown`: this used
    /// to fall through the catch-all into `Unknown`, which the observer mapped
    /// to "container missing", so a draining postgres was recorded as removed
    /// and barriers sequenced after the stop released while it still held its
    /// volumes.
    Stopping,
    /// A state podman reports that this build does not model. The container
    /// exists — the inspect returned it — but nothing more can be said.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerHealth {
    None,
    Starting,
    Healthy,
    Unhealthy,
}

#[derive(Debug, Clone)]
pub struct ContainerSummary {
    pub name: String,
    pub status: ContainerStatus,
    pub labels: HashMap<String, String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ContainerFilter<'a> {
    pub label: Option<(&'a str, &'a str)>,
    /// Match containers that have this label key, regardless of value.
    pub label_key: Option<&'a str>,
    pub name_prefix: Option<&'a str>,
    /// Match containers connected to the network with exactly this name.
    pub network: Option<&'a str>,
    /// Match only containers that are running, leaving every other state out
    /// of the listing the runtime sends.
    pub running: bool,
}

/// Returned by `ContainerRuntime::list_networks`; carries what a check of the
/// existing networks needs to tell whether one is fit to keep.
#[derive(Debug, Clone)]
pub struct NetworkSummary {
    pub name: String,
    pub bridge_name: String,
    /// Whether the container runtime isolates the network from its other
    /// bridge networks by rules of its own, which drop traffic the isolation
    /// rules admit.
    pub runtime_isolated: bool,
}

/// Why an existing network is not fit to keep, and is replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unfit {
    /// Its bridge is not named as the runtime names it, so the isolation
    /// rules may not match it. `chosen` is the name, or the pattern of names,
    /// it should have.
    Misnamed { bridge: String, chosen: String },
    /// The container runtime isolates it from its other networks by rules of
    /// its own, which drop traffic the isolation rules admit.
    RuntimeIsolated,
}

impl std::fmt::Display for Unfit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Misnamed { bridge, chosen } => {
                write!(f, "it is on bridge {bridge}, not {chosen}")
            }
            Self::RuntimeIsolated => {
                f.write_str("the container runtime isolates it from its other networks")
            }
        }
    }
}

impl NetworkSummary {
    /// Why this network is not fit to keep, or `None` when it is.
    ///
    /// `chosen` is the bridge name it should have, or `None` when that cannot
    /// be told, in which case any bridge within the pod bridge namespace,
    /// which the isolation rules cover, is fit.
    pub fn unfit(&self, chosen: Option<&str>) -> Option<Unfit> {
        let pod_bridges = crate::system::POD_BRIDGE_PREFIX;
        // spec: INFRA#pod-network-sources
        // spec: INFRA#forwarding-policy
        // spec: INFRA#pod-traffic-to-the-host
        let misnamed = match chosen {
            Some(chosen) => self.bridge_name != chosen,
            None => !self.bridge_name.starts_with(pod_bridges),
        };
        if misnamed {
            return Some(Unfit::Misnamed {
                bridge: self.bridge_name.clone(),
                chosen: chosen.map_or_else(|| format!("{pod_bridges}*"), str::to_owned),
            });
        }
        // spec: INFRA#forwarding-policy
        self.runtime_isolated.then_some(Unfit::RuntimeIsolated)
    }
}

/// Returned by `ContainerRuntime::list_images`. Drives the `/images/list`
/// OI endpoint and the autonomous GC's size/age book-keeping.
#[derive(Debug, Clone)]
pub struct ImageSummary {
    /// Content-addressable digest, e.g. `"sha256:..."`.
    pub image_id: String,
    /// Named tag references (e.g. `"docker.io/library/node:latest"`).
    pub tags: Vec<String>,
    /// Pinned-digest references (e.g. `"docker.io/library/node@sha256:..."`).
    /// May contain both the image-manifest digest and the manifest-list
    /// digest of the multi-arch tag the image was pulled from; use
    /// [`Self::manifest_digest`] to tell them apart.
    pub digests: Vec<String>,
    /// The image's own manifest digest (e.g. `"sha256:..."`), when the
    /// container runtime reports one. A digest reference in `digests`
    /// whose hash matches this is the image manifest; any others are
    /// manifest-list digests for the multi-arch tag the image came from.
    pub manifest_digest: Option<String>,
    pub size_bytes: i64,
    /// Image creation time as reported by the runtime, Unix seconds.
    pub created_at_secs: i64,
}

impl ImageSummary {
    /// Flat list of every reference (tags + digests) that currently
    /// resolves to this image. Used for DB bookkeeping.
    pub fn all_references(&self) -> impl Iterator<Item = &str> {
        self.tags
            .iter()
            .chain(self.digests.iter())
            .map(String::as_str)
    }
}

// ---------------------------------------------------------------------------
// Container spec
// ---------------------------------------------------------------------------

/// Intermediate representation produced by the translate layer.
/// `podman_args` turns it into the ExecStart argv for the transient systemd unit.
#[derive(Debug, Clone)]
pub struct ContainerSpec {
    pub name: String,
    pub image: String,
    pub command: Vec<String>,
    pub entrypoint: Vec<String>,
    pub env: Vec<EnvVar>,
    pub mounts: Vec<Mount>,
    /// Pod network name.
    pub network: String,
    pub labels: BTreeMap<String, String>,
    pub health: Option<HealthCheckSpec>,
    /// Entries injected into /etc/hosts inside the container.
    /// Used to map `localmeta` to the metadata endpoint, and `localmount` to
    /// the mount endpoint where the pod mounts a service.
    pub hosts: Vec<(String, IpAddr)>,
    /// DNS servers to inject into the container's /etc/resolv.conf.
    pub dns_servers: Vec<Ipv6Addr>,
    /// The memory limit, in bytes.
    pub memory: Option<i64>,
    /// The most the container can hold in shared memory segments, in bytes,
    /// or none for the container runtime's default. Never zero, which the
    /// container runtime takes as no limit.
    ///
    /// Translation leaves it unset for the actuator to fill in.
    pub shm_size: Option<NonZeroU64>,
    pub cpus: Option<f64>,
    pub extra_caps: Vec<String>,
    pub writable_rootfs: bool,
    pub pids_limit: u32,
    pub workdir: Option<String>,
    pub user: Option<String>,
    pub stop_signal: Option<String>,
    pub stop_timeout_secs: Option<u32>,
    /// The first host ID of the range holder's [ID range], onto which the
    /// container's user namespace maps its IDs 0 to 65535, once allocated.
    /// A container is only started with one; translation leaves it unset for
    /// the actuator to fill in.
    ///
    /// [ID range]: crate::runtime::id_ranges
    pub id_range: Option<u32>,
}

/// Whether the host confines its programs by a mandatory access control
/// policy, and whether the runtime's own is confining the containers it names.
// spec: ACTU#container-confinement
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confinement {
    /// The host enforces no such policy.
    NotEnforced,
    /// The runtime's own policy is loaded, and denies what it specifies.
    Enforcing,
    /// The runtime's own policy is loaded, in a mode that denies containers
    /// nothing. They are started under it all the same.
    NotEnforcing {
        /// The policy's own name, as an operator would look for it.
        policy: String,
        /// The mode it is loaded in, in the host's word for that mode.
        mode: String,
    },
    /// The host enforces such a policy, and the runtime's own is not loaded.
    NotLoaded {
        /// The policy's own name, as an operator would look for it.
        policy: String,
    },
}

/// What an image says about the user its containers run as: the user its
/// configuration names, and its own user and group databases, through which
/// the container runtime resolves a named user or group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageUserFiles {
    /// The user the image's configuration names, if it names one.
    pub configured_user: Option<String>,
    /// The content of the image's `/etc/passwd`, or `None` where the image
    /// has no such file.
    pub passwd: Option<Vec<u8>>,
    /// The content of the image's `/etc/group`, or `None` where the image has
    /// no such file.
    pub group: Option<Vec<u8>>,
}

/// What a command run inside a container wrote and how it ended.
#[derive(Debug, Clone)]
pub struct ExecOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl ExecOutput {
    /// A run that succeeded, writing `stdout` and nothing to stderr.
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            exit_code: 0,
            stdout: stdout.into(),
            stderr: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Mount {
    pub source: MountSource,
    pub target: String,
    pub read_only: bool,
    /// The name of the volume mounted, as its definition names it, where the
    /// mount is of a volume: what a failure to mount it names it by.
    pub volume: Option<String>,
}

#[derive(Debug, Clone)]
pub enum MountSource {
    Volume(String),
    Bind(PathBuf),
    Tmpfs,
    /// The root of an image, mounted read-only.
    // spec: PGCL#extensions
    Image(String),
}

#[derive(Debug, Clone)]
pub struct ResolvedExternalMount {
    pub source: MountSource,
    pub read_only: bool,
}

#[derive(Debug, Clone)]
pub struct HealthCheckSpec {
    pub command: Vec<String>,
    pub interval: Duration,
    pub timeout: Duration,
    pub retries: u32,
    pub start_period: Duration,
}

// ---------------------------------------------------------------------------
// Exec handle
// ---------------------------------------------------------------------------

/// Handle returned by `ContainerRuntime::exec` for an interactive PTY session.
///
/// `stdin` writes to the PTY master (input to the container process).
/// `stdout` reads from the PTY master (output from the container process; stderr
/// is merged into stdout by the PTY).
/// `pty_master_fd` is the raw fd of the PTY master for `TIOCSWINSZ` resize ioctls.
/// It remains valid for as long as `stdin`/`stdout` are alive.
/// `child` is the subprocess running `podman run`.
///
/// The I/O halves are backed by `AsyncFd` with `O_NONBLOCK` so that reads and
/// writes integrate with the tokio event loop via epoll rather than blocking
/// thread-pool tasks.  Using `tokio::fs::File` for a PTY fd is incorrect: it
/// uses `spawn_blocking` and a single-operation state machine, which prevents
/// concurrent reads and writes — causing stdin to stall while waiting for
/// stdout data.
pub struct ExecHandle {
    pub stdin: Box<dyn tokio::io::AsyncWrite + Send + Unpin>,
    pub stdout: Box<dyn tokio::io::AsyncRead + Send + Unpin>,
    pub pty_master_fd: RawPty,
    pub child: tokio::process::Child,
}

/// The raw handle of a PTY master.
#[cfg(unix)]
pub type RawPty = std::os::fd::RawFd;

/// The raw handle of a PTY master, which only a Unix container runtime gives.
#[cfg(not(unix))]
pub type RawPty = i32;

// ---------------------------------------------------------------------------
// Transient unit spec
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct TransientUnitSpec {
    /// App containers: `"seedling-{display_name}.service"`
    /// Caddy:          `"seedling-caddy.service"` / `"seedling-caddy-next.service"`
    pub name: String,
    pub description: String,
    /// Full `podman run [...]` argv — produced by `translate::container::podman_args`.
    pub exec_start: Vec<String>,
    pub restart: TransientRestart,
    /// Structured journal fields attached to every log entry from this unit.
    /// Each pair is `(KEY, VALUE)`, emitted as `KEY=VALUE`.
    pub log_extra_fields: Vec<(String, String)>,
    /// Signal systemd sends to the unit's main process on stop. When `None`,
    /// systemd's default applies (`SIGTERM`). Maps to the `KillSignal=`
    /// property of the transient unit.
    pub kill_signal: Option<String>,
    /// Seconds systemd waits between sending `kill_signal` and `SIGKILL`.
    /// Maps to `TimeoutStopSec`. `None` leaves systemd's default (90s).
    pub timeout_stop_secs: Option<u32>,
    /// Where the unit stands against every other on the host, which the
    /// process manager realises as the unit's resource-control group and its
    /// kill preference.
    // spec: PRIO#resource-control-groups
    // spec: PRIO#kill-order
    pub standing: crate::system::priority::UnitStanding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransientRestart {
    No,
    OnFailure,
    Always,
}

// ---------------------------------------------------------------------------
// systemd unit observation
// ---------------------------------------------------------------------------

/// `unit_state` returns `None` when the unit does not exist or is masked.
#[derive(Debug, Clone, Default)]
pub struct UnitState {
    pub active: ActiveState,
    pub sub: String,
    /// The unit's `Result` property: why it last ended, such as `success`,
    /// `exit-code` or `start-limit-hit`, where the supervisor reports one.
    /// `start-limit-hit` is read from here and not from the sub-state, which
    /// reads `failed` for it as for any other failure.
    // spec: LINUX#restart-pacing
    pub result: Option<String>,
    /// The supervisor's own count of how many times it has restarted this
    /// unit. Monotonic while the unit lives, but reset when the unit is
    /// recreated or its failed state is cleared, so a decrease is a reset
    /// rather than a negative delta.
    ///
    /// `None` when the supervisor does not report one (a non-service unit, or
    /// a listing that does not carry per-unit properties).
    // spec: AUTO#restart-record
    pub restarts: Option<u32>,
    /// How the unit's main process last exited, where the supervisor reports
    /// it. This is what makes a restart record diagnostic rather than a tally.
    // spec: AUTO#restart-record
    pub last_exit: Option<UnitExit>,
}

/// The exit status of a unit's main process on its most recent run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitExit {
    pub kind: UnitExitKind,
    /// The exit status for [`UnitExitKind::Exited`], the signal number
    /// otherwise.
    pub code: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitExitKind {
    Exited,
    Signalled,
    Dumped,
}

#[derive(Debug, Clone)]
pub struct UnitSummary {
    pub name: String,
    pub state: UnitState,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ActiveState {
    Active,
    Activating,
    Deactivating,
    #[default]
    Inactive,
    Failed,
}

// ---------------------------------------------------------------------------
// DataPlane types
// ---------------------------------------------------------------------------

/// The complete desired state for all nftables rules in `seedling_net`.
/// Applied atomically; replaces the previous rule set entirely.
#[derive(Debug, Clone, Default)]
pub struct DataPlaneRules {
    /// External ingress: host port → Caddy's IPv6 address.
    pub ingress: Vec<IngressRule>,
    /// Service mount DNAT6: per-pod localmount:port → backend pod_ip:pod_port.
    pub mounts: Vec<MountRule>,
    /// Service DNAT6: service_ip:service_port → backend pod_ip:pod_port.
    pub service_dnat: Vec<ServiceDnatRule>,
}

/// Redirects an external host port to Caddy's container address.
/// All ingress traffic (HTTP and L4) flows through Caddy.
/// Applied in both prerouting and output nftables chains.
#[derive(Debug, Clone)]
pub struct IngressRule {
    pub external_port: u16,
    pub proto: ForwardProto,
    /// Caddy's IPv6 address:port on the proxy network.
    pub caddy_v6: SocketAddr,
    /// Caddy's IPv4 address:port on the proxy network.
    pub caddy_v4: SocketAddrV4,
}

/// DNAT6 rule translating a mount endpoint to a backing pod's address and
/// pod-side port. Scoped to traffic from a specific pod's /64 destined for
/// that pod's mount endpoint address (::1000).
// spec: INFRA#mount-endpoint-addressing
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountRule {
    /// The mounting pod's /64 prefix.
    pub pod_prefix: Ipv6Net,
    /// pod-prefix::1000 — the mount endpoint address on the bridge.
    pub mount_addr: Ipv6Addr,
    /// Port declared in `.mount()`.
    pub mount_port: u16,
    /// Backend pod addresses and pod-side ports.
    pub backends: Vec<(Ipv6Addr, u16)>,
    pub proto: ForwardProto,
}

/// DNAT6 rule translating service_ip:service_port to a backing pod's
/// address and pod-side port. When multiple backends exist, connections are
/// distributed round-robin via nftables `numgen`.
///
/// Applied in the nftables prerouting chain.
// spec: INFRA#service-translation
#[derive(Debug, Clone)]
pub struct ServiceDnatRule {
    /// The service's stable IPv6 address.
    pub service_ip: Ipv6Addr,
    /// The endpoint-side (service) port.
    pub service_port: u16,
    /// Backend pod addresses and pod-side ports.
    pub backends: Vec<(Ipv6Addr, u16)>,
    pub proto: ForwardProto,
}

/// Maps a service IP to one or more backing pod instance addresses via ECMP.
/// Applied to the host routing table via rtnetlink.
#[derive(Debug, Clone)]
pub struct ServiceRoute {
    pub service_ip: Ipv6Addr,
    /// Pod instance addresses. Empty = blackhole route.
    pub backends: Vec<Ipv6Addr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ForwardProto {
    Tcp,
    Udp,
    /// Emits one TCP rule and one UDP rule.
    Both,
}

// ---------------------------------------------------------------------------
// Proxy config
// ---------------------------------------------------------------------------

/// Full-replacement config document sent to Caddy's admin API.
/// Upstreams reference service IPv6 addresses; Caddy reaches them through
/// the host routing table. Caddy does not join pod networks.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProxyConfig {
    /// Ports Caddy should bind inside its container.
    // Every field defaults: the document is persisted, and one a version
    // before this wrote has to go on reading back whole rather than failing
    // over a field that version did not have.
    // spec: PRX#proxy-upgrades
    #[serde(default)]
    pub listeners: Vec<ProxyListener>,
    #[serde(default)]
    pub virtual_hosts: Vec<VirtualHost>,
    /// Layer-4 (TCP/UDP) routes for non-HTTP ingresses proxied via Caddy L4.
    #[serde(default)]
    pub l4_routes: Vec<L4Route>,
    /// Ingresses on which the proxy terminates DTLS.
    // spec: PRX#dtls-terminating-ingresses
    #[serde(default)]
    pub dtls_routes: Vec<DtlsRoute>,
    /// One listener for each HTTP service, answering for it wherever its
    /// traffic comes from.
    // spec: PRX#http-service-serving
    #[serde(default)]
    pub service_listeners: Vec<ServiceListener>,
    /// Hostnames whose TLS certificates should be pre-provisioned without
    /// adding routes (`rt.warm_certs`). Translated to
    /// `tls.certificates.automate` plus matching policy subjects so that Caddy
    /// acquires the certs eagerly, not lazily on first request.
    // spec: RT#certificate-warming
    #[serde(default)]
    pub warm_cert_hostnames: std::collections::BTreeSet<String>,
    /// URL of the daemon's `get_certificate` endpoint. When set,
    /// emitted into the Caddy config as a `tls.certificates.get_certificate`
    /// entry so Caddy fetches runtime-managed certs (acme-dns, manual,
    /// CSR-derived) by SNI at handshake time. The daemon's endpoint
    /// returns 404 for hostnames without a stored cert, causing Caddy
    /// to fall back to its default ACME-HTTP-01 automation.
    // spec: TLS#serving
    #[serde(default)]
    pub cert_endpoint_url: Option<String>,
    /// For a hostname the proxy already holds a certificate for, the fraction of
    /// that certificate's lifetime that is left when the proxy may renew it.
    ///
    /// A hostname absent from the map renews on the proxy's own schedule, a third
    /// of the lifetime from the end. A hostname whose chain puts a strategy ahead
    /// of the proxy's is given a later point, so the proxy does not renew over
    /// HTTP-01 at the moment the strategy ahead of it begins its own attempt.
    // spec: CHAIN#proxy-strategies
    #[serde(default)]
    pub renewal_ratios: std::collections::BTreeMap<String, f64>,
    /// The hostnames whose certificates the proxy issues from its internal CA,
    /// beside those no public CA can issue for.
    // spec: CHAIN#proxy-strategies
    #[serde(default)]
    pub internal_ca: std::collections::BTreeSet<String>,
}

impl ProxyConfig {
    /// The hostnames the proxy obtains a certificate for: those it serves TLS
    /// for through a virtual host, and those it is only to have one for.
    pub fn certificate_subjects(&self) -> std::collections::BTreeSet<&str> {
        self.virtual_hosts
            .iter()
            .filter(|vh| vh.tls_acme)
            .map(|vh| vh.hostname.as_str())
            .chain(self.warm_cert_hostnames.iter().map(String::as_str))
            .collect()
    }
}

/// An HTTP service, as the rest of the proxy's configuration and the
/// translation rules name it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct HttpServiceRef {
    pub app: AppName,
    pub service: ServiceId,
}

impl std::fmt::Display for HttpServiceRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.app, self.service)
    }
}

/// Where the proxy answers for one HTTP service: a port of its own, which tells
/// the service's traffic from everything else the proxy is sent.
// spec: PRX#http-service-serving
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceListener {
    pub service: HttpServiceRef,
    /// The port the proxy listens at, which translation sends the service's
    /// traffic to.
    pub port: u16,
    /// The service's own port, which is the one its clients connect to.
    pub service_port: u16,
    pub routes: Vec<ProxyRoute>,
}

/// A layer-4 (TCP/UDP) proxy route for non-HTTP ingresses.
/// Caddy L4 listens on the port and forwards to service upstreams.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct L4Route {
    pub port: u16,
    pub proto: L4Proto,
    /// Upstream addresses: `"[fd5e:...]:port"` format. Where the route's
    /// service is an HTTP service, the listener the proxy serves it at, which
    /// the configuration's build fills in.
    pub upstreams: Vec<String>,
    /// The HTTP service the connection is for, which the proxy hands to that
    /// service's own listener along with the client's address.
    // spec: ING#declaration
    #[serde(default)]
    pub http_service: Option<HttpServiceRef>,
    /// The proxy terminates TLS on the connection and forwards the plaintext
    /// stream inside it.
    // spec: ING#termination
    #[serde(default)]
    pub terminate_tls: bool,
    /// The hostname a TLS-terminating route answers to. The proxy routes a
    /// connection to it by SNI, which is what lets several such routes share
    /// a port. Absent on a route that passes traffic through.
    // spec: PRX#shared-ports
    #[serde(default)]
    pub hostname: Option<String>,
}

/// An ingress that terminates DTLS: the proxy accepts DTLS on the UDP port
/// and forwards the plaintext datagrams inside each session to the upstream.
// spec: PRX#dtls-terminating-ingresses
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DtlsRoute {
    pub port: u16,
    /// The hostname whose certificate every session is given, whatever name
    /// the client sends.
    pub hostname: String,
    /// Upstream address: `"[fd5e:...]:port"` format.
    pub upstream: String,
    /// The ingress's name, which the proxy reports a refused session against.
    pub ingress: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum L4Proto {
    Tcp,
    Udp,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProxyListener {
    pub port: u16,
    pub proto: ProxyListenerProto,
}

/// Protocol type for a Caddy listener.
/// Distinct from `ForwardProto` (nftables); Caddy's model is HTTP/HTTPS/QUIC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ProxyListenerProto {
    Http,
    Https,
    /// HTTP/3 over QUIC (UDP).
    Quic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualHost {
    pub hostname: String,
    /// The listener port the ingress behind this vhost was declared on. Two
    /// vhosts of one hostname on different ports are independent: a request is
    /// routed by the port it arrived on as well as the name it asked for.
    // spec: PRX#port-scope
    pub port: u16,
    pub tls_acme: bool,
    /// If present, add an HTTP→HTTPS redirect server block.
    pub redirect: Option<HttpRedirect>,
    pub routes: Vec<ProxyRoute>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpRedirect {
    pub from_port: u16,
    /// The HTTPS port the redirect sends clients to: the port of the ingress
    /// that declared it, which is the one serving this hostname over TLS.
    pub to_port: u16,
    pub code: u16,
}

/// Wire form of the resolved proxy settings for one route. Mirrors
/// `defs::service::ResolvedRouteProxy`, which is the BSL-facing type; this
/// copy is what crosses into the system layer and is persisted with the
/// proxy config.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteProxy {
    /// `None` when compression is off for this route.
    pub compress: Option<RouteCompress>,
    pub balance: RouteBalance,
    /// `None` when this route is not rate limited, which is the default: a
    /// limit exists only where an app declared one.
    // spec: PRX#rate-limiting
    pub rate_limit: Option<RouteRateLimit>,
    /// Header operations in force on this route, already resolved against the
    /// service's. Empty for the routes that declare none, which is most.
    ///
    /// Defaulted on the wire: the config is cached as JSON and read back on
    /// startup, so a document written before header manipulation existed must
    /// still load rather than stranding the cache.
    // spec: PRX#header-operations
    #[serde(default, skip_serializing_if = "RouteHeaders::is_empty")]
    pub headers: RouteHeaders,
}

/// Header operations for one route, in both directions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteHeaders {
    pub request: RouteHeaderOps,
    pub response: RouteHeaderOps,
}

/// The operations applied in one direction.
///
/// Grouped by operation rather than by header because that is the shape the
/// proxy takes them in, and because each header appears under exactly one
/// group — resolution leaves one operation per name, so the groups partition
/// the headers rather than overlapping.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteHeaderOps {
    /// Header name to the values it is set to, discarding whatever the message
    /// carried.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub replace: BTreeMap<String, Vec<String>>,
    /// Header name to values added alongside whatever the message carried.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub add: BTreeMap<String, Vec<String>>,
    /// Header names discarded entirely.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
}

impl RouteHeaders {
    pub fn is_empty(&self) -> bool {
        self.request.is_empty() && self.response.is_empty()
    }
}

impl RouteHeaderOps {
    pub fn is_empty(&self) -> bool {
        self.replace.is_empty() && self.add.is_empty() && self.remove.is_empty()
    }
}

impl From<crate::defs::service::GroupedHeaderOps> for RouteHeaderOps {
    fn from(grouped: crate::defs::service::GroupedHeaderOps) -> Self {
        Self {
            replace: grouped.replace,
            add: grouped.add,
            remove: grouped.remove,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteCompress {
    /// Content encodings offered, in descending order of preference.
    pub encodings: Vec<String>,
    pub minimum_length: u64,
    /// `None` leaves the proxy's own default set of text-like content types.
    pub content_types: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteRateLimit {
    /// Names the budget this limit counts against.
    ///
    /// The name is the identity of the *declaration*: its level and scope, not
    /// the path a request took to arrive. A limit declared on a service is one
    /// budget shared by every route that inherits it; the same settings
    /// declared on a route are that route's own budget. Neither depends on
    /// which virtual host served the request, and one route can be served by
    /// several — two ingresses on one hostname at different ports, or an app's
    /// own ingress alongside a site ingress.
    ///
    /// The module pools zones process-wide by name, so a name that is too
    /// specific splits one declared budget into several (a client gets each in
    /// turn, admitting a multiple of the limit) and one that is too general
    /// merges budgets that were declared apart. The naming lives in
    /// `reconcile::proxy`, which knows the declaration.
    pub zone: RouteZone,
    /// Requests one client may make within each window.
    pub max_events: u64,
    /// Length of the sliding window, in seconds.
    pub window_secs: f64,
}

/// The name of a rate-limit budget. A newtype so it cannot be transposed with
/// the other strings that describe a route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteZone(pub String);

impl std::fmt::Display for RouteZone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteBalance {
    pub policy: String,
    pub try_duration_secs: f64,
    pub interval_secs: f64,
}

impl RouteProxy {
    /// Wire form of `resolved`. The caller supplies the rate limit's zone
    /// because naming it needs the declaring level, which the reconcile layer
    /// knows and these settings do not carry.
    ///
    /// There is deliberately no `From` conversion: it would have to invent a
    /// zone, and a placeholder would put unrelated routes in one bucket while
    /// still emitting a valid document.
    /// Wire form of settings that carry no rate limit, so there is no zone to
    /// name. Panics if they do carry one, rather than dropping it.
    pub fn unlimited(resolved: crate::defs::service::ResolvedRouteProxy) -> Self {
        assert!(
            resolved.rate_limit.is_none(),
            "a limited route needs a zone; use from_resolved"
        );
        Self::from_resolved(resolved, || RouteZone(String::new()))
    }

    pub fn from_resolved(
        resolved: crate::defs::service::ResolvedRouteProxy,
        zone: impl FnOnce() -> RouteZone,
    ) -> Self {
        Self {
            compress: resolved.compress.map(|c| RouteCompress {
                encodings: c.encodings.iter().map(|e| e.as_str().to_string()).collect(),
                minimum_length: c.minimum_length,
                content_types: c.content_types,
            }),
            balance: RouteBalance {
                policy: resolved.balance.policy.as_str().to_string(),
                try_duration_secs: resolved.balance.try_duration_secs,
                interval_secs: resolved.balance.interval_secs,
            },
            // Called only when there is a limit, so the majority of routes —
            // which declare none — build no zone name at all.
            rate_limit: resolved.rate_limit.map(|rl| RouteRateLimit {
                zone: zone(),
                max_events: rl.settings.max_events,
                window_secs: rl.settings.window_secs,
            }),
            // Moved rather than copied: this runs for every route on every
            // reconciliation tick.
            headers: RouteHeaders {
                request: resolved.headers.request.into_grouped().into(),
                response: resolved.headers.response.into_grouped().into(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyRoute {
    pub prefix: String,
    pub handler: ProxyRouteHandler,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ProxyRouteHandler {
    /// Forward to one or more upstream services via reverse proxy.
    ReverseProxy {
        /// One upstream per service: `"http://[fd5e:ed...]:3000"`.
        /// ECMP at the kernel distributes connections across instances.
        upstreams: Vec<String>,
        /// Compression and balancing in force on this route, already resolved
        /// against the service's values. Only reverse-proxy routes carry
        /// these: a redirect has nothing to compress and no pool to choose
        /// from.
        // Boxed: the settings are much larger than the redirect variant, and
        // every route in a config pays the enum's size whichever variant it
        // is. Serde treats a box transparently, so the cached document is
        // unchanged by it.
        // spec: PRX#compression
        // spec: PRX#balancing
        proxy: Box<RouteProxy>,
    },
    /// Answer with a redirect built from the request, as one route of a
    /// service that serves its other prefixes normally.
    ///
    /// Distinct from [`ProxyRouteHandler::Redirect`], which answers for a
    /// whole hostname with a URL fixed at declaration: this one is bound to a
    /// prefix, builds its target out of the request that arrived, and carries
    /// the response header operations of the route it belongs to.
    // spec: PRX#redirect-routes
    RouteRedirect {
        /// The target, already settled into literal text and the parts of the
        /// request that carry over into it.
        target: Vec<RedirectSegment>,
        /// HTTP status code (301 / 302 / 307 / 308).
        code: u16,
        /// Response header operations in force on this route. A redirect
        /// sends no request onward, so there are no request operations to
        /// carry.
        ///
        /// Defaulted on the wire like the rest of the route settings: the
        /// config is cached as JSON and read back on startup.
        // spec: PRX#header-operations
        #[serde(default, skip_serializing_if = "RouteHeaderOps::is_empty")]
        headers: RouteHeaderOps,
    },
    /// Answer with a static HTTP redirect to a fixed URL. Used by
    /// site-ingress redirect attachments to migrate hostnames without
    /// shipping an app.
    // spec: SITE#attachments
    Redirect {
        /// Target URL. Must include scheme + host (e.g.
        /// `"https://new.example.com"`).
        url: String,
        /// HTTP status code (301 / 302 / 307 / 308).
        code: u16,
        /// When `true`, append the original request URI to the target
        /// URL so paths and query strings carry over.
        preserve_path: bool,
    },
}

/// One piece of a route redirect's target.
///
/// A copy of the defs layer's [`RedirectSegment`] rather than a re-export of
/// it, as every other wire type here is a copy of the declaration it carries:
/// this one is serialised into the cached proxy document, so a rename made for
/// the declaration surface's convenience must not silently change what a
/// cached document has to deserialise as.
///
/// [`RedirectSegment`]: crate::defs::service::RedirectSegment
// spec: PRX#redirect-routes
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RedirectSegment {
    Literal(String),
    /// The request path following the matched prefix, carrying its leading `/`.
    Tail,
    /// The request's query string, carrying its leading `?`.
    Query,
}

impl From<&crate::defs::service::RedirectSegment> for RedirectSegment {
    fn from(segment: &crate::defs::service::RedirectSegment) -> Self {
        use crate::defs::service::RedirectSegment as Declared;
        match segment {
            Declared::Literal(text) => Self::Literal(text.clone()),
            Declared::Tail => Self::Tail,
            Declared::Query => Self::Query,
        }
    }
}

// ---------------------------------------------------------------------------
// Observation facts
// ---------------------------------------------------------------------------

/// Bridge between the system layer and the runtime history.
/// `Observer` produces these; the reconciler loop persists them to
/// `world_observations`. Each call to `observe` is scoped to one
/// `ResourceInstance`; facts are subject-identified by the call site.
#[derive(Debug, Clone)]
pub enum ObservationFact {
    // Container
    ContainerMissing,
    ContainerCreated,
    ContainerRunning {
        pid: u32,
    },
    ContainerExited {
        exit_code: i32,
    },
    ContainerHealthy,
    ContainerUnhealthy,
    /// A health check is declared and none has passed since the container
    /// started.
    ContainerHealthStarting,
    /// The container exists but its state does not correspond to any
    /// lifecycle transition — it is draining, or podman reported a state this
    /// build does not model.
    ///
    /// In-tick only: it maps to no persisted observation, so the lifecycle
    /// oracle keeps the last state it did derive rather than being told the
    /// container went away.
    // spec: OBS#failed-observation
    ContainerPresentIndeterminate,
    /// The spec hash label read from the running container.
    ContainerSpecHash(String),
    /// The first host ID of the ID range the running container was started
    /// on, read from its label.
    // spec: ACTU#user-namespaces
    ContainerIdRange(u32),

    // Network
    NetworkPresent,
    NetworkMissing,

    // Volume
    VolumePresent,
    VolumeMissing,
    VolumeBackendMismatch,

    // Systemd unit
    UnitActive,
    /// The unit is on its way up: the supervisor's own first start, or the
    /// pause before an automatic restart. Distinct from [`UnitActive`]
    /// because a unit that is not up *yet* is not a unit that is up with
    /// nothing running under it, and only the latter is broken.
    // spec: AUTO#restart-pacing
    UnitActivating,
    /// The unit is stopping; the supervisor has not yet given its result.
    UnitDeactivating,
    /// The unit is inactive, or gone: with failed units kept loaded until
    /// their result is recorded, either is the supervisor reporting success.
    // spec: LINUX#exit-status
    UnitInactive,
    UnitFailed,
    /// The unit reached `failed` state with sub-state `start-limit-hit`:
    /// systemd has given up restarting the unit because it has burned
    /// through its `StartLimitBurst` budget within `StartLimitIntervalSec`.
    /// Treated as a hard fault by the reconciler — it does not auto-recover
    /// from this state until the operator clears the resulting crash_loop
    /// fault (typically by redeploying the app or fixing the root cause).
    // spec: AUTO#restart-pacing
    UnitStartLimitHit,
    /// The unit is not loaded by systemd at all (unit_state returned None).
    UnitGone,
    /// The supervisor's restart counter for this unit, plus how the main
    /// process last exited. The reconciler diffs the counter against the
    /// baseline it recorded on the previous tick, so a restart that completed
    /// between two observations is still counted — polling container state
    /// alone would miss it entirely.
    // spec: AUTO#restart-record
    UnitRestartCounter {
        count: u32,
        exit: Option<UnitExit>,
    },

    // Proxy
    ProxyReachable,
    ProxyUnreachable,
    RoutePresent {
        hostname: String,
    },
    RouteAbsent {
        hostname: String,
    },
}

impl ObservationFact {
    // spec: OBS#recording
    /// Maps this observation to the `(obs_kind, payload)` pairs written to
    /// `world_observations`. Returns multiple entries when one fact advances
    /// several oracle states simultaneously (e.g. VolumePresent → created +
    /// ready). Returns an empty slice when this fact has no oracle mapping.
    pub fn to_obs_kinds(&self) -> Vec<(&'static str, serde_json::Value)> {
        use serde_json::json;
        match self {
            ObservationFact::ContainerCreated => vec![("container_created", json!({}))],
            ObservationFact::ContainerRunning { pid } => {
                vec![("container_running", json!({ "pid": pid }))]
            }
            ObservationFact::ContainerExited { exit_code } => {
                vec![("container_exited", json!({ "exit_code": exit_code }))]
            }
            ObservationFact::ContainerHealthy => vec![("health_check_pass", json!({}))],
            // spec: LCY#containers
            ObservationFact::ContainerUnhealthy => vec![("health_check_fail", json!({}))],
            // spec: APPS#resources
            ObservationFact::ContainerHealthStarting => {
                vec![("health_check_starting", json!({}))]
            }
            ObservationFact::ContainerMissing => vec![("container_removed", json!({}))],
            // A present volume is both created and ready.
            ObservationFact::VolumePresent => {
                vec![("volume_created", json!({})), ("volume_ready", json!({}))]
            }
            ObservationFact::VolumeMissing => vec![("volume_cleaned_up", json!({}))],
            ObservationFact::VolumeBackendMismatch => {
                vec![("volume_backend_mismatch", json!({}))]
            }
            // spec: RT#termination
            // UnitFailed is persisted because termination_success needs to
            // distinguish "container exited but we didn't capture the exit
            // code (e.g. --rm removed it before we inspected)" from "the
            // systemd unit actually failed". The ContainerExited fact is the
            // primary signal when we catch it; unit_failed is a reliable
            // secondary signal from systemd for crashes/OOMs/signals that
            // podman --rm cleans up before we can observe them.
            ObservationFact::UnitFailed => vec![("unit_failed", json!({}))],
            // spec: RT#termination
            // The supervisor's success, which decides how a run ended when
            // its exit status was never captured.
            ObservationFact::UnitInactive | ObservationFact::UnitGone => {
                vec![("unit_inactive", json!({}))]
            }
            // spec: AUTO#restart-pacing
            // Persisted so the per-instance crash_loop fault path can identify
            // the cause distinctly from a one-off unit failure.
            ObservationFact::UnitStartLimitHit => {
                vec![("unit_start_limit_hit", json!({}))]
            }
            // Ingress observations are emitted by proxy::apply, not here.
            // Network observations are used only for pod actuation decisions.
            // The remaining unit facts are consumed only within a single tick
            // for actuation decisions and have no oracle mapping.
            ObservationFact::ContainerSpecHash(_)
            | ObservationFact::ContainerIdRange(_)
            | ObservationFact::ContainerPresentIndeterminate
            | ObservationFact::NetworkPresent
            | ObservationFact::NetworkMissing
            | ObservationFact::ProxyReachable
            | ObservationFact::ProxyUnreachable
            | ObservationFact::RoutePresent { .. }
            | ObservationFact::RouteAbsent { .. }
            | ObservationFact::UnitActive
            | ObservationFact::UnitActivating
            | ObservationFact::UnitDeactivating
            // Restart counters are reconciled against a stored baseline and
            // written to instance_restarts, not to the observation oracle.
            | ObservationFact::UnitRestartCounter { .. } => vec![],
        }
    }
}

#[cfg(test)]
mod observation_fact_tests {
    use super::*;

    // spec: OBS#failed-observation
    // Present-but-indeterminate is in-tick only: it must map to no persisted
    // observation, so the lifecycle oracle keeps the state it last derived
    // rather than being told the container went away. Recording it as
    // `container_removed` is what let a barrier sequenced after a stop release
    // while the container was still draining and still held its volumes.
    #[test]
    fn indeterminate_presence_persists_no_observation() {
        assert!(
            ObservationFact::ContainerPresentIndeterminate
                .to_obs_kinds()
                .is_empty()
        );
    }

    // spec: OBS#failed-observation
    // By contrast, a container confirmed absent by a successful query is a
    // real observation and must keep driving teardown.
    #[test]
    fn confirmed_absence_still_records_a_removal() {
        let kinds = ObservationFact::ContainerMissing.to_obs_kinds();
        assert_eq!(kinds.len(), 1);
        assert_eq!(kinds[0].0, "container_removed");
    }

    // spec: LCY#containers
    #[test]
    fn container_unhealthy_maps_to_health_check_fail() {
        let kinds = ObservationFact::ContainerUnhealthy.to_obs_kinds();
        assert_eq!(kinds.len(), 1);
        assert_eq!(kinds[0].0, "health_check_fail");
    }

    // spec: APPS#resources
    #[test]
    fn container_health_starting_maps_to_health_check_starting() {
        let kinds = ObservationFact::ContainerHealthStarting.to_obs_kinds();
        assert_eq!(kinds.len(), 1);
        assert_eq!(kinds[0].0, "health_check_starting");
    }

    #[test]
    fn container_healthy_maps_to_health_check_pass() {
        let kinds = ObservationFact::ContainerHealthy.to_obs_kinds();
        assert_eq!(kinds.len(), 1);
        assert_eq!(kinds[0].0, "health_check_pass");
    }
}

#[cfg(test)]
mod network_summary_tests {
    use super::{NetworkSummary, Unfit};
    use crate::system::POD_BRIDGE_PREFIX;

    // spec: INFRA#forwarding-policy
    #[test]
    fn a_misnamed_network_is_unfit_for_its_bridge_before_its_isolation() {
        let net = NetworkSummary {
            name: "seedling-web".to_owned(),
            bridge_name: "podman3".to_owned(),
            runtime_isolated: true,
        };

        assert_eq!(
            net.unfit(None),
            Some(Unfit::Misnamed {
                bridge: "podman3".to_owned(),
                chosen: format!("{POD_BRIDGE_PREFIX}*"),
            })
        );
        assert_eq!(
            NetworkSummary {
                bridge_name: "sdp-0401".to_owned(),
                ..net.clone()
            }
            .unfit(Some("sdp-0401")),
            Some(Unfit::RuntimeIsolated)
        );
        assert_eq!(
            NetworkSummary {
                bridge_name: "sdp-0401".to_owned(),
                runtime_isolated: false,
                ..net
            }
            .unfit(Some("sdp-0401")),
            None
        );
    }
}
