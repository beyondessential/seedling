use std::{
    net::{Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    time::Duration,
};

use ipnet::Ipv6Net;
use rusqlite::OptionalExtension;
use snafu::{ResultExt, Snafu};

use super::config::build_caddy_config;
use super::proxy::{CaddyAddrs, CaddyProxy};
use crate::system::{
    ContainerRuntime, NetworkProxy, PROXY_BRIDGE, ProcessManager, proxy_ipv4_subnet,
    translate::container::{id_map_args, volume_arg},
    types::{
        ContainerState, ContainerStatus, ProxyConfig, TransientRestart, TransientUnitSpec,
        version_label,
    },
};
use crate::system::{journal::INFRA_FIELD, priority::UnitStanding};

pub(crate) const CADDY_BLUE: &str = "seedling-caddy-blue";
pub(crate) const CADDY_GREEN: &str = "seedling-caddy-green";
// Prebuilt Caddy image, published to GHCR by the caddy-image workflow and
// pulled at runtime — the daemon does not build it. The tag is the Caddy
// version plus a build serial; keep it in sync with TAG in that workflow.
// What the image must provide is declared in docker/caddy/required-modules.txt
// and checked against the built image before it is published.
pub(crate) const CADDY_IMAGE: &str = "ghcr.io/beyondessential/seedling-caddy:2.11.9-2";
pub(crate) const CADDY_DATA_VOLUME: &str = "seedling-caddy-data";
pub(crate) const PROXY_NETWORK: &str = "seedling-proxy";

/// Caddy JSON config that binds the admin API on the per-slot Unix socket.
const CADDY_ADMIN_JSON: &str = r#"{"admin":{"listen":"unix//run/caddy-admin/admin.sock"}}"#;

/// Returns the host-side directory that is bind-mounted into the container
/// as `/run/caddy-admin/`. The socket file (`admin.sock`) is created inside
/// this directory by the Caddy process.
fn socket_run_dir(data_dir: &Path, container_name: &str) -> PathBuf {
    let slot = if container_name.ends_with("-blue") {
        "blue"
    } else {
        "green"
    };
    data_dir.join("caddy-run").join(slot)
}

/// Returns the host-side path of the admin Unix socket for `container_name`.
pub(crate) fn admin_socket_path(data_dir: &Path, container_name: &str) -> PathBuf {
    socket_run_dir(data_dir, container_name).join("admin.sock")
}

// spec: PRX#proxy-lifecycle
/// Returns the /64 infrastructure prefix for the seedling-proxy network.
///
/// The network sits at `fd5e:edXX:XXXX:ff00::/64` within the node's /48,
/// using `0xff` as the subnet discriminant (above the resource-kind range 0–9).
pub(crate) fn proxy_network_prefix(node_prefix: &Ipv6Net) -> Ipv6Net {
    let bytes = node_prefix.network().octets();
    let mut addr = [0u8; 16];
    addr[..6].copy_from_slice(&bytes[..6]);
    addr[6] = 0xff;
    Ipv6Net::new(std::net::Ipv6Addr::from(addr), 64).expect("64 is a valid IPv6 prefix length")
}

#[derive(Debug, Snafu)]
pub(crate) enum CaddyStartupError {
    #[snafu(display("container runtime error: {source}"))]
    Container {
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("process manager error: {source}"))]
    Process {
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("I/O error writing admin config: {source}"))]
    Io {
        source: std::io::Error,
        backtrace: snafu::Backtrace,
    },
    // spec: FLT#host-faults
    #[snafu(display("Caddy did not become ready within the timeout: {waiting_for}"))]
    Timeout {
        waiting_for: &'static str,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("database error: {source}"))]
    Db {
        source: rusqlite::Error,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("image ID unavailable for {reference}"))]
    ImageId {
        reference: String,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("failed to build caddy admin HTTP client: {source}"))]
    ClientBuild {
        source: reqwest::Error,
        backtrace: snafu::Backtrace,
    },
    // spec: PRX#proxy-upgrades
    #[snafu(display("{message}; the running proxy cannot serve, as {missing}"))]
    UpgradeRejected {
        message: String,
        missing: &'static str,
        backtrace: snafu::Backtrace,
    },
}

fn caddy_db_open(data_dir: &std::path::Path) -> Result<rusqlite::Connection, rusqlite::Error> {
    let conn = rusqlite::Connection::open(data_dir.join("seedling.db"))?;
    // spec: INFRA#database
    // Another connection holds the write lock for moments at a time; waiting
    // for it is not a failure.
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA journal_mode=WAL;")?;
    Ok(conn)
}

/// The proxy container traffic is directed to, if one has been.
pub(crate) fn read_active_container(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT active_container FROM caddy_state WHERE singleton = 1",
        [],
        |r| r.get(0),
    )
    .optional()
}

fn write_active_container(conn: &rusqlite::Connection, name: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO caddy_state (singleton, active_container)
         VALUES (1, ?1)
         ON CONFLICT(singleton) DO UPDATE SET active_container = excluded.active_container",
        rusqlite::params![name],
    )?;
    Ok(())
}

/// The proxy container a run started and has yet to report what came of.
fn read_started_unreported(conn: &rusqlite::Connection) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT started_unreported FROM caddy_state WHERE singleton = 1",
        [],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .map(Option::flatten)
}

/// Record that a proxy is being started in `started`, the active container
/// being `active`, before it is started.
///
/// An iteration that does not get as far as reporting what came of the proxy
/// it started, because the bring-up failed after the container came up or ran
/// past the iteration's budget, leaves the next iteration finding a proxy that
/// is running and was given nothing. Without this it would take that proxy for
/// one that was already running, and so for one serving the configuration last
/// recorded.
// spec: INFRA#what-the-proxy-serves
pub(crate) fn mark_slot_starting(
    data_dir: &Path,
    active: &str,
    started: &str,
) -> Result<(), CaddyStartupError> {
    let conn = caddy_db_open(data_dir).context(DbSnafu)?;
    conn.execute(
        "INSERT INTO caddy_state (singleton, active_container, started_unreported)
         VALUES (1, ?1, ?2)
         ON CONFLICT(singleton) DO UPDATE SET started_unreported = excluded.started_unreported",
        rusqlite::params![active, started],
    )
    .context(DbSnafu)?;
    Ok(())
}

/// Take up the record of the proxy a run started, this run having applied a
/// configuration to the proxy and recorded it, so that the record describes
/// what the proxy serves once more.
///
/// It is not taken up when the bring-up returns: the iteration may not get as
/// far as reading what the bring-up reports, and a runtime that starts again
/// has only this to tell a proxy given nothing from one serving the record.
// spec: INFRA#what-the-proxy-serves
pub(crate) fn clear_proxy_started_unreported(data_dir: &Path) {
    let cleared = caddy_db_open(data_dir).and_then(|conn| {
        conn.execute(
            "UPDATE caddy_state SET started_unreported = NULL WHERE singleton = 1",
            [],
        )
    });
    if let Err(e) = cleared {
        tracing::warn!(
            error = %e,
            "could not take up the record of the proxy started; it is reported as serving \
             nothing again until the record is taken up"
        );
    }
}

/// What a proxy found already running serves.
///
/// It serves what the run that gave it its configuration last gave it, unless
/// a run started it without reporting what came of that: such a proxy was
/// given nothing, whatever the record holds.
// spec: INFRA#what-the-proxy-serves
fn serving_of_running(data_dir: &Path, container: &str) -> ProxyServing {
    match caddy_db_open(data_dir).and_then(|conn| read_started_unreported(&conn)) {
        Ok(Some(started)) if started == container => {
            tracing::info!(
                container = %container,
                "this proxy was started by an iteration that did not report what came of it; \
                 it was given no configuration, so it serves nothing"
            );
            ProxyServing::StartedUnreported
        }
        Ok(_) => ProxyServing::FromBefore,
        // Which it is cannot be told, so the proxy is taken to serve nothing:
        // what it serves may then be understated, which holds back rules, where
        // taking it for one still serving would send traffic to listeners it
        // may not have.
        Err(e) => {
            tracing::warn!(
                error = %e,
                container = %container,
                "could not read whether this proxy was started without its outcome reported; \
                 taking it to serve nothing"
            );
            ProxyServing::StartedUnreported
        }
    }
}

/// Why the configuration last given to the proxy could not be read.
#[derive(Debug, Snafu)]
pub(crate) enum CachedConfigError {
    #[snafu(display("the recorded proxy configuration could not be read: {source}"))]
    Read {
        source: rusqlite::Error,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("the recorded proxy configuration does not parse: {source}"))]
    Parse {
        source: serde_json::Error,
        backtrace: snafu::Backtrace,
    },
}

/// The configuration last given to the proxy, whichever run of the runtime
/// gave it, or `None` where none has been.
///
/// The record holds the runtime's own form of the configuration rather than
/// the proxy's, so it is rendered afresh each time it is applied and an
/// upgraded proxy is never handed a document in the format the one before it
/// took.
///
/// This is the one reading of the record. A document that cannot be read is an
/// error and never an absent configuration: read as absent by one caller while
/// another refuses it, the record would say both that the proxy serves nothing
/// and that what it serves is unknown.
// spec: PRX#proxy-upgrades
// spec: INFRA#what-the-proxy-serves
pub(crate) fn read_cached_proxy_config(
    data_dir: &std::path::Path,
) -> Result<Option<ProxyConfig>, CachedConfigError> {
    let conn = caddy_db_open(data_dir).context(ReadSnafu)?;
    let json_str: Option<String> = conn
        .query_row(
            "SELECT config_json FROM caddy_proxy_config WHERE singleton = 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .context(ReadSnafu)?;
    json_str
        .map(|json| parse_cached_proxy_config(&json).context(ParseSnafu))
        .transpose()
}

// spec: PRX#proxy-upgrades
pub(crate) fn parse_cached_proxy_config(json: &str) -> Result<ProxyConfig, serde_json::Error> {
    let mut doc: serde_json::Value = serde_json::from_str(json)?;
    backfill_redirect_targets(&mut doc);
    backfill_vhost_ports(&mut doc);
    serde_json::from_value(doc)
}

/// A document cached before vhosts carried a port is expanded to one vhost per
/// listener port of its class, because that is what the daemon that wrote it
/// was serving: every vhost answered on every port of its protocol. Replaying
/// it therefore reproduces what was running rather than narrowing it to a
/// guess, and the next reconciliation tick, which rebuilds the document from
/// the declarations, narrows it to what was declared.
///
/// A vhost whose class has no listener was served nowhere, and expands to
/// nothing.
// spec: PRX#proxy-upgrades
fn backfill_vhost_ports(doc: &mut serde_json::Value) {
    let ports_of = |doc: &serde_json::Value, protos: &[&str]| -> Vec<u64> {
        let mut ports: Vec<u64> = doc["listeners"]
            .as_array()
            .map(|ls| {
                ls.iter()
                    .filter(|l| l["proto"].as_str().is_some_and(|p| protos.contains(&p)))
                    .filter_map(|l| l["port"].as_u64())
                    .collect()
            })
            .unwrap_or_default();
        ports.sort_unstable();
        ports.dedup();
        ports
    };
    let tls_ports = ports_of(doc, &["Https", "Quic"]);
    let plain_ports = ports_of(doc, &["Http"]);

    let Some(vhosts) = doc
        .get_mut("virtual_hosts")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    let expanded: Vec<serde_json::Value> = std::mem::take(vhosts)
        .into_iter()
        .flat_map(|vhost| {
            if vhost.get("port").is_some() {
                return vec![vhost];
            }
            let ports = if vhost["tls_acme"].as_bool().unwrap_or(false) {
                &tls_ports
            } else {
                &plain_ports
            };
            ports
                .iter()
                .map(|port| {
                    let mut copy = vhost.clone();
                    copy["port"] = (*port).into();
                    copy
                })
                .collect()
        })
        .collect();
    *vhosts = expanded;
}

/// A document cached before HTTP redirects recorded their target port renders
/// them to the first HTTPS listener it lists, as the daemon that wrote it did,
/// so that replaying it reproduces what was running rather than a guess.
fn backfill_redirect_targets(doc: &mut serde_json::Value) {
    let first_https = doc["listeners"]
        .as_array()
        .and_then(|ls| ls.iter().find(|l| l["proto"] == "Https"))
        .and_then(|l| l["port"].as_u64())
        .unwrap_or(443);
    let Some(vhosts) = doc
        .get_mut("virtual_hosts")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    for vhost in vhosts {
        if let Some(redirect) = vhost
            .get_mut("redirect")
            .and_then(serde_json::Value::as_object_mut)
        {
            redirect
                .entry("to_port")
                .or_insert_with(|| first_https.into());
        }
    }
}

// spec: PRX#proxy-upgrades
pub(crate) fn write_cached_proxy_config(
    data_dir: &std::path::Path,
    config: &ProxyConfig,
) -> Result<(), rusqlite::Error> {
    let conn = caddy_db_open(data_dir)?;
    let json_str = serde_json::to_string(config).unwrap_or_default();
    conn.execute(
        "INSERT INTO caddy_proxy_config (singleton, config_json)
         VALUES (1, ?1)
         ON CONFLICT(singleton) DO UPDATE SET config_json = excluded.config_json",
        rusqlite::params![json_str],
    )?;
    Ok(())
}

/// Returns the name of the other caddy slot.
fn other_slot(active: &str) -> &'static str {
    if active == CADDY_BLUE {
        CADDY_GREEN
    } else {
        CADDY_BLUE
    }
}

/// Returns the systemd unit name for a caddy container slot.
fn slot_unit(container: &str) -> String {
    format!("{container}.service")
}

/// Start a Caddy container in the given slot (container name) as a transient
/// systemd unit, and return once the unit has been successfully started.
/// Does not wait for health — the caller polls separately.
#[tracing::instrument(skip_all, fields(%container_name))]
async fn start_slot(
    container_name: &str,
    _container: &dyn ContainerRuntime,
    process: &dyn ProcessManager,
    data_dir: &Path,
    id_range: u32,
) -> Result<(), CaddyStartupError> {
    let unit_name = &slot_unit(container_name);

    // StartTransientUnit fails with UnitExists if the unit is still loaded in
    // systemd's memory. Two cases:
    // - transient units linger briefly after reaching inactive (GC delay)
    // - unit hit its start rate limit and is stuck in failed/start-limit-hit;
    //   reset_failed_unit clears that so it can be unloaded.
    if process.unit_state(unit_name).await.ok().flatten().is_some() {
        let _ = process.reset_failed_unit(unit_name).await;
        let _ = process.stop_unit(unit_name).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            if process.unit_state(unit_name).await.ok().flatten().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    let admin_config_path = data_dir.join("caddy-admin.json");
    let admin_config_str = admin_config_path.to_string_lossy().into_owned();

    // Create the per-slot socket directory on the host so podman can
    // bind-mount it into the container as /run/caddy-admin/.
    let run_dir = socket_run_dir(data_dir, container_name);
    std::fs::create_dir_all(&run_dir).context(IoSnafu)?;
    let run_dir_str = run_dir.to_string_lossy().into_owned();

    process
        .start_transient(TransientUnitSpec {
            name: unit_name.clone(),
            description: "seedling Caddy proxy".to_owned(),
            exec_start: [
                "podman".to_owned(),
                "run".to_owned(),
                "--rm".to_owned(),
                "--cap-drop=ALL".to_owned(),
                "--cap-add=NET_BIND_SERVICE".to_owned(),
                "--security-opt".to_owned(),
                "no-new-privileges".to_owned(),
                "--read-only".to_owned(),
                "--tmpfs".to_owned(),
                "/tmp".to_owned(),
                "--tmpfs".to_owned(),
                "/config".to_owned(),
                "--pids-limit".to_owned(),
                "64".to_owned(),
                "--ulimit".to_owned(),
                "nofile=65536:65536".to_owned(),
            ]
            .into_iter()
            // spec: ACTU#user-namespaces
            .chain(id_map_args(id_range))
            .chain([
                "--name".to_owned(),
                container_name.to_owned(),
                // spec: STS#infrastructure-status
                "--label".to_owned(),
                version_label("Caddy"),
                "--network".to_owned(),
                PROXY_NETWORK.to_owned(),
                // spec: ACTU#volume-mounts
                "--volume".to_owned(),
                volume_arg(CADDY_DATA_VOLUME, "/data", false, true),
                "--volume".to_owned(),
                volume_arg(&admin_config_str, "/etc/caddy/admin.json", true, true),
                "--volume".to_owned(),
                volume_arg(&run_dir_str, "/run/caddy-admin", false, true),
                CADDY_IMAGE.to_owned(),
                "caddy".to_owned(),
                "run".to_owned(),
                "--config".to_owned(),
                "/etc/caddy/admin.json".to_owned(),
            ])
            .collect(),
            restart: TransientRestart::Always,
            log_extra_fields: vec![(INFRA_FIELD.to_owned(), "proxy".to_owned())],
            kill_signal: None,
            timeout_stop_secs: None,
            // spec: PRIO#kill-order
            // Infrastructure ranks above every app workload: a host under
            // memory pressure must not lose the components that route to
            // whatever survives.
            standing: UnitStanding::Infrastructure,
        })
        .await
        .context(ProcessSnafu)
}

/// Stop and remove a Caddy container slot. Errors are ignored — the caller
/// is doing cleanup and should not fail if the unit or container is already gone.
#[tracing::instrument(skip_all, fields(%container_name))]
async fn stop_slot(
    container_name: &str,
    process: &dyn ProcessManager,
    container: &dyn ContainerRuntime,
) {
    let unit = slot_unit(container_name);
    let _ = process.stop_unit(&unit).await;
    let _ = container.remove_container(container_name, true).await;
}

/// Tear down all Caddy infrastructure: stop both blue/green slots and remove
/// the proxy network. Called when no apps are installed so the system is fully
/// clean. The data volume is intentionally kept — it holds ACME certificates
/// that are expensive to re-obtain.
#[tracing::instrument(skip_all)]
pub(crate) async fn teardown_caddy(container: &dyn ContainerRuntime, process: &dyn ProcessManager) {
    for slot in [CADDY_BLUE, CADDY_GREEN] {
        if container.inspect(slot).await.ok().flatten().is_some() {
            tracing::info!(container = slot, "tearing down caddy slot");
            stop_slot(slot, process, container).await;
        }
    }

    if container
        .network_exists(PROXY_NETWORK)
        .await
        .unwrap_or(false)
    {
        let _ = container.remove_network(PROXY_NETWORK).await;
    }
}

/// The proxy's IPv6 and IPv4 addresses on the proxy network, or what it
/// lacks of them. A proxy without both cannot take the traffic redirected to
/// it from either family.
// spec: PRX#proxy-addresses
// spec: INFRA#ingress-redirection
fn proxy_addrs(state: &ContainerState) -> Result<(Ipv6Addr, Ipv4Addr), &'static str> {
    match (state.pod_addr, state.pod_addr_v4) {
        (Some(v6), Some(v4)) => Ok((v6, v4)),
        (None, Some(_)) => Err("it has no IPv6 address on the proxy network"),
        (Some(_), None) => Err("it has no IPv4 address on the proxy network"),
        (None, None) => Err("it has neither an IPv6 nor an IPv4 address on the proxy network"),
    }
}

/// Poll `container_name` until it is running with both of its addresses and
/// Caddy's admin API responds on the Unix socket, or until the deadline
/// elapses, when the error names what it was still waiting for.
#[tracing::instrument(skip_all, fields(%container_name))]
async fn poll_until_healthy(
    container_name: &str,
    container: &dyn ContainerRuntime,
    deadline: tokio::time::Instant,
    socket_path: &Path,
) -> Result<CaddyAddrs, CaddyStartupError> {
    let proxy = CaddyProxy::new(socket_path).context(ClientBuildSnafu)?;
    let mut waiting_for = "its container has not been inspected";
    loop {
        if tokio::time::Instant::now() >= deadline {
            return TimeoutSnafu { waiting_for }.fail();
        }
        waiting_for = match container.inspect(container_name).await {
            Ok(Some(state)) if matches!(state.status, ContainerStatus::Running) => {
                match proxy_addrs(&state) {
                    Ok((v6, v4)) => {
                        if proxy.is_healthy().await.unwrap_or(false) {
                            return Ok(CaddyAddrs {
                                v6,
                                v4,
                                admin_socket: socket_path.to_owned(),
                            });
                        }
                        "its admin API does not answer"
                    }
                    Err(missing) => missing,
                }
            }
            Ok(Some(_)) => "it is not running",
            Ok(None) => "its container does not exist",
            Err(_) => "its container cannot be inspected",
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Whether a running proxy is the one wanted: of the desired image, and on the
/// proxy's recorded ID range starting at `id_range`.
fn running_proxy_is_current(state: &ContainerState, desired_image_id: &str, id_range: u32) -> bool {
    // spec: ACTU#user-namespaces
    // A proxy on another range, or in no user namespace, is unfit and
    // replaced through an upgrade, as one on another image is.
    state.image_id.as_deref() == Some(desired_image_id)
        && crate::runtime::id_ranges::on_recorded_range(state.id_range, Some(id_range))
}

/// What [`ensure_caddy_running`] did about the proxy's image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProxyImageOutcome {
    /// The running proxy already ran the desired image.
    Current,
    /// A proxy of the desired image now runs, started fresh or by upgrade.
    Replaced,
    /// The replacement rejected the persisted configuration and the upgrade
    /// was aborted; the previous proxy stays active and serving. Carries the
    /// rejection.
    UpgradeRejected(String),
}

/// What the proxy serves as [`ensure_caddy_running`] hands it over.
///
/// This says what the proxy serves and nothing about what the rules in force
/// may direct to it: those are in the kernel whatever became of the proxy, and
/// the record is what names the listeners they may send a service's traffic
/// to.
// spec: INFRA#what-the-proxy-serves
#[derive(Debug, Clone)]
pub(crate) enum ProxyServing {
    /// The proxy was started or replaced, and serves exactly these listeners:
    /// those of the configuration replayed into it, and none where there was
    /// nothing to replay, the record could not be read, or the proxy would not
    /// take it.
    Given {
        listeners: Vec<crate::system::types::ServiceListener>,
        /// Whether those listeners are the record's own content: the record
        /// was read, and the proxy took what it held. Where they are not, the
        /// record is still the one thing naming the listeners the rules in
        /// force may send a service's traffic to, and has to be read for them.
        // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
        from_record: bool,
    },
    /// The proxy was found already running, started by an iteration that never
    /// reported what came of it, so it was given no configuration and serves
    /// nothing, whatever the record holds.
    ///
    /// Unlike a proxy this run has just started, this says nothing about the
    /// record: a configuration this run applied and could not record is still
    /// unrecorded, and the hold on the rules that follows stands.
    // spec: INFRA#what-the-proxy-serves
    StartedUnreported,
    /// The proxy was already running, from a run of the runtime before this
    /// one, and serves whatever that run last gave it.
    FromBefore,
}

/// A running, healthy proxy.
pub(crate) struct EnsuredCaddy {
    /// The proxy that serves.
    pub addrs: CaddyAddrs,
    pub image: ProxyImageOutcome,
    /// What it serves as it is handed over, which the rules translating
    /// traffic to its listeners follow.
    pub serving: ProxyServing,
}

/// What a proxy being started or replaced was given.
// spec: PRX#proxy-upgrades
enum Replay {
    /// It took the configuration the record holds, which may hold none.
    Took(Option<Box<ProxyConfig>>),
    /// It was given nothing, the record being unreadable or what it holds
    /// refused, so what the proxy serves is not what the record holds.
    Nothing,
}

impl Replay {
    fn config(&self) -> Option<&ProxyConfig> {
        match self {
            Self::Took(config) => config.as_deref(),
            Self::Nothing => None,
        }
    }

    /// Why a replacement given this must not be switched to, where it must
    /// not.
    ///
    /// Nothing to replay is not an empty configuration: the rules in force and
    /// the mount translations held for live shell sessions go on directing
    /// traffic to the listeners the record names, and a replacement given none
    /// of them answers none of it. The upgrade waits for a later read, as it
    /// waits on a replacement that refuses the configuration.
    // spec: PRX#proxy-upgrades
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    fn refuses_upgrade(&self) -> Option<&'static str> {
        match self {
            Self::Took(_) => None,
            Self::Nothing => Some(
                "the configuration last recorded for the proxy could not be read, so the \
                 replacement was given none of it",
            ),
        }
    }

    /// What the proxy it was replayed into serves.
    // spec: INFRA#what-the-proxy-serves
    fn serving(self) -> ProxyServing {
        match self {
            Self::Took(config) => ProxyServing::Given {
                listeners: config.map(|c| c.service_listeners).unwrap_or_default(),
                from_record: true,
            },
            Self::Nothing => ProxyServing::Given {
                listeners: Vec::new(),
                from_record: false,
            },
        }
    }
}

/// The configuration to replay into a proxy being started or replaced, and
/// nothing where the record cannot be read: the proxy is given no
/// configuration then, so it serves nothing, which is what is reported.
// spec: PRX#proxy-upgrades
fn config_to_replay(data_dir: &Path) -> Replay {
    match read_cached_proxy_config(data_dir) {
        Ok(cached) => Replay::Took(cached.map(Box::new)),
        Err(e) => {
            tracing::warn!(
                error = %e,
                "the configuration last given to the proxy cannot be read; \
                 the proxy it is replayed into starts serving nothing"
            );
            Replay::Nothing
        }
    }
}

// spec: PRX#proxy-lifecycle
/// Ensure the Caddy proxy container is running and healthy.
///
/// Implements a blue/green upgrade strategy: if the active container is running
/// but uses a different image digest than the locally-available image, a new
/// container is started in the other slot, the cached proxy config is applied
/// to it, and the database is updated to record the new active slot.
///
/// 1. Creates the `seedling-proxy` network if absent.
/// 2. Writes a minimal admin-API config to `{data_dir}/caddy-admin.json`.
/// 3. Creates the `seedling-caddy-data` volume if absent.
/// 4. Reads the active slot from the database (defaults to `seedling-caddy-blue`).
/// 5. Cleans up any stale container in the non-active slot.
/// 6. Ensures the Caddy image is present locally.
/// 7. If the active container is running with the correct image and is healthy,
///    returns its admin `SocketAddr` immediately.
/// 8. If the active container is running but with a different image, starts the
///    new image in the other slot and performs a blue/green handoff.
/// 9. Otherwise, force-removes any stale container and starts fresh.
#[tracing::instrument(skip_all, level = "debug")]
pub(crate) async fn ensure_caddy_running(
    container: &dyn ContainerRuntime,
    process: &dyn ProcessManager,
    node_prefix: &Ipv6Net,
    data_dir: &Path,
    id_range: u32,
) -> Result<EnsuredCaddy, CaddyStartupError> {
    // 1. Ensure the proxy network exists.
    let proxy_prefix = proxy_network_prefix(node_prefix);
    if !container
        .network_exists(PROXY_NETWORK)
        .await
        .context(ContainerSnafu)?
    {
        let _ = container
            .create_network(
                PROXY_NETWORK,
                PROXY_BRIDGE,
                proxy_prefix,
                Some(proxy_ipv4_subnet()),
            )
            .await
            .context(ContainerSnafu)?;
    }

    // 2. Write admin config so Caddy binds the admin API on all interfaces.
    let admin_config_path = data_dir.join("caddy-admin.json");
    std::fs::write(&admin_config_path, CADDY_ADMIN_JSON).context(IoSnafu)?;

    // 3. Ensure the data volume exists.
    if !container
        .volume_exists(CADDY_DATA_VOLUME)
        .await
        .context(ContainerSnafu)?
    {
        container
            .create_volume(CADDY_DATA_VOLUME, false, None)
            .await
            .context(ContainerSnafu)?;
    }

    // 4. Read active container name from DB (default to blue slot).
    //    Normalize legacy names ("seedling-caddy", "seedling-caddy-next")
    //    to the blue/green scheme so upgrades from older installations
    //    converge cleanly.
    let active = {
        let conn = caddy_db_open(data_dir).context(DbSnafu)?;
        let raw = read_active_container(&conn)
            .context(DbSnafu)?
            .unwrap_or_else(|| CADDY_BLUE.to_owned());
        if raw != CADDY_BLUE && raw != CADDY_GREEN {
            tracing::info!(
                old = %raw,
                new = CADDY_BLUE,
                "migrating legacy caddy slot name to blue/green"
            );
            // Stop the legacy container so it doesn't linger.
            if container.inspect(&raw).await.ok().flatten().is_some() {
                stop_slot(&raw, process, container).await;
            }
            // Persist the normalized name.
            let conn = caddy_db_open(data_dir).context(DbSnafu)?;
            write_active_container(&conn, CADDY_BLUE).context(DbSnafu)?;
            CADDY_BLUE.to_owned()
        } else {
            raw
        }
    };

    // 5. Determine the other slot.
    let other = other_slot(&active);

    // 6. Clean up stale other-slot container (from a previously completed upgrade).
    if container.inspect(other).await.ok().flatten().is_some() {
        stop_slot(other, process, container).await;
    }

    // 7. Ensure the image is present; pull the prebuilt image from the registry
    //    if missing. The image is built and published out of band (see
    //    docker/caddy + the caddy-image workflow); the daemon never builds it at
    //    runtime, so there is no host Go toolchain / docker.io / Go-proxy
    //    dependency at deploy time.
    if !container
        .image_exists(CADDY_IMAGE)
        .await
        .context(ContainerSnafu)?
    {
        tracing::info!(image = CADDY_IMAGE, "pulling Caddy image");
        container
            .pull_image(CADDY_IMAGE)
            .await
            .context(ContainerSnafu)?;
    }

    // 8. Get the desired image ID.
    let desired_id = container
        .local_image_id(CADDY_IMAGE)
        .await
        .context(ContainerSnafu)?
        .ok_or_else(|| {
            ImageIdSnafu {
                reference: CADDY_IMAGE.to_owned(),
            }
            .build()
        })?;

    // 9. Inspect the active container.
    let active_state = container.inspect(&active).await.context(ContainerSnafu)?;

    match active_state {
        Some(state) if matches!(state.status, ContainerStatus::Running) => {
            if running_proxy_is_current(&state, &desired_id, id_range) {
                // Correct image — check if already healthy.
                let socket_path = admin_socket_path(data_dir, &active);
                match proxy_addrs(&state) {
                    Ok((v6, v4)) => {
                        let healthy = match CaddyProxy::new(&socket_path) {
                            Ok(p) => p.is_healthy().await.unwrap_or(false),
                            Err(_) => false,
                        };
                        if healthy {
                            return Ok(EnsuredCaddy {
                                addrs: CaddyAddrs {
                                    v6,
                                    v4,
                                    admin_socket: socket_path,
                                },
                                image: ProxyImageOutcome::Current,
                                // spec: INFRA#what-the-proxy-serves
                                serving: serving_of_running(data_dir, &active),
                            });
                        }
                        tracing::warn!(
                            container = %active,
                            "caddy running with correct image but health check failed; restarting"
                        );
                    }
                    Err(missing) => tracing::warn!(
                        container = %active,
                        "caddy running with correct image but {missing}; restarting"
                    ),
                }
                // Not healthy — stop and fall through to fresh start.
                stop_slot(&active, process, container).await;
            } else {
                tracing::info!(
                    container = %active,
                    running_image = ?state.image_id,
                    desired_image = %desired_id,
                    running_id_range = ?state.id_range,
                    desired_id_range = id_range,
                    "caddy image or ID range mismatch; performing blue/green upgrade"
                );
                // spec: PRX#proxy-upgrades
                // spec: INFRA#what-the-proxy-serves
                // Recorded before the container is started: a replacement that
                // comes up and is never reported serves nothing, and the next
                // iteration has only this to tell it from a proxy that was
                // already running and serving.
                mark_slot_starting(data_dir, &active, other)?;
                start_slot(other, container, process, data_dir, id_range).await?;
                let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
                let other_socket = admin_socket_path(data_dir, other);
                let new_addrs =
                    poll_until_healthy(other, container, deadline, &other_socket).await?;

                // spec: PRX#proxy-upgrades
                // Replay the cached proxy config against the new container,
                // rebuilt fresh via build_caddy_config so the JSON we POST
                // is in whatever format the current daemon emits — not
                // whatever was cached against the previous Caddy version.
                let replayed = config_to_replay(data_dir);
                // spec: PRX#proxy-upgrades
                // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
                // Nothing to replay is not an empty configuration: switching
                // to a replacement that was given none of the record would
                // drop every listener and claim the data plane in force
                // directs to the proxy, so it counts as a refusal.
                let refused = match replayed.refuses_upgrade() {
                    Some(why) => Some(format!("the upgrade was not carried out: {why}")),
                    None => match replayed.config() {
                        None => None,
                        Some(cached) => {
                            let caddy_json = build_caddy_config(cached);
                            let proxy = CaddyProxy::new(&new_addrs.admin_socket)
                                .context(ClientBuildSnafu)?;
                            // spec: PRX#proxy-upgrades
                            proxy.apply_raw_json(&caddy_json).await.err().map(|e| {
                                format!("upgraded Caddy rejected the replayed proxy config: {e}")
                            })
                        }
                    },
                };
                if let Some(rejection) = refused {
                    tracing::warn!(
                        rejection,
                        "the replacement was not given the recorded configuration; rolling back"
                    );
                    stop_slot(other, process, container).await;
                    // The running proxy stays active and serving, so it is
                    // reported as the proxy to use along with the rejection.
                    return match proxy_addrs(&state) {
                        Ok((v6, v4)) => Ok(EnsuredCaddy {
                            addrs: CaddyAddrs {
                                v6,
                                v4,
                                admin_socket: admin_socket_path(data_dir, &active),
                            },
                            image: ProxyImageOutcome::UpgradeRejected(rejection),
                            // The running proxy stays active, serving what
                            // the run that gave it the configuration did.
                            // spec: INFRA#what-the-proxy-serves
                            serving: serving_of_running(data_dir, &active),
                        }),
                        Err(missing) => Err(CaddyStartupError::UpgradeRejected {
                            message: rejection,
                            missing,
                            backtrace: snafu::Backtrace::capture(),
                        }),
                    };
                }

                // Record the new active slot.
                let conn = caddy_db_open(data_dir).context(DbSnafu)?;
                write_active_container(&conn, other).context(DbSnafu)?;
                // spec: INFRA#what-the-proxy-serves
                // The record of the proxy started stands until this run has
                // applied a configuration and recorded it: the iteration may
                // not get as far as reading what is reported here.

                return Ok(EnsuredCaddy {
                    addrs: new_addrs,
                    image: ProxyImageOutcome::Replaced,
                    // spec: INFRA#what-the-proxy-serves
                    serving: replayed.serving(),
                });
            }
        }
        Some(state) => {
            tracing::warn!(
                container = %active,
                status = ?state.status,
                "caddy container exists but is not running; removing and restarting"
            );
            let _ = container.remove_container(&active, true).await;
        }
        None => {
            tracing::info!(container = %active, "caddy container not found; starting fresh");
        }
    }

    // 10. Fresh start.
    // spec: INFRA#what-the-proxy-serves
    // Recorded before the container is started, as for a replacement: a proxy
    // that comes up and is never reported serves nothing.
    mark_slot_starting(data_dir, &active, &active)?;
    start_slot(&active, container, process, data_dir, id_range).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let active_socket = admin_socket_path(data_dir, &active);
    let addrs = poll_until_healthy(&active, container, deadline, &active_socket).await?;

    // spec: PRX#proxy-upgrades
    // Replay the cached proxy config, rebuilt fresh via build_caddy_config
    // so the POSTed JSON is in the format the running daemon emits. A
    // rejection here is non-fatal — the next reconciler tick will push the
    // current config — but we still warn so it is visible in logs.
    let mut replayed = config_to_replay(data_dir);
    if let Some(cached) = replayed.config() {
        match CaddyProxy::new(&addrs.admin_socket) {
            Ok(proxy) => {
                let caddy_json = build_caddy_config(cached);
                if let Err(e) = proxy.apply_raw_json(&caddy_json).await {
                    tracing::warn!(
                        error = %e,
                        "fresh Caddy rejected replayed config; reconciler will push current state"
                    );
                    // It took none of it, so it serves nothing, and what it
                    // serves is not what the record holds.
                    replayed = Replay::Nothing;
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot reach the fresh Caddy to replay its config");
                replayed = Replay::Nothing;
            }
        }
    }

    let conn = caddy_db_open(data_dir).context(DbSnafu)?;
    write_active_container(&conn, &active).context(DbSnafu)?;
    // spec: INFRA#what-the-proxy-serves
    // The record of the proxy started stands until this run has applied a
    // configuration and recorded it, as for a replacement above.

    Ok(EnsuredCaddy {
        addrs,
        image: ProxyImageOutcome::Replaced,
        // spec: INFRA#what-the-proxy-serves
        serving: replayed.serving(),
    })
}

#[cfg(test)]
mod addr_tests {
    use super::*;
    use crate::system::types::ContainerHealth;

    fn proxy_state(v6: Option<Ipv6Addr>, v4: Option<Ipv4Addr>) -> ContainerState {
        ContainerState {
            status: ContainerStatus::Running,
            health: ContainerHealth::Healthy,
            pid: None,
            exit_code: None,
            started_at: None,
            finished_at: None,
            pod_addr: v6,
            pod_addr_v4: v4,
            image: None,
            image_id: None,
            spec_hash: None,
            version: None,
            id_range: None,
            shm_size: None,
        }
    }

    // spec: STS#infrastructure-status
    #[tokio::test]
    async fn a_started_proxy_records_the_version_it_runs() {
        use std::sync::Arc;

        use crate::system::stub::{StubContainerRuntime, StubProcessManager};

        let dir = tempfile::tempdir().unwrap();
        let container = Arc::new(StubContainerRuntime::new(dir.path().join("vols")));
        let process = StubProcessManager::new(Arc::clone(&container));
        start_slot(CADDY_GREEN, &*container, &process, dir.path(), 524288)
            .await
            .unwrap();
        let started = container.inspect(CADDY_GREEN).await.unwrap().unwrap();
        assert_eq!(
            started.version.as_deref(),
            seedling_licences::infrastructure_version("Caddy")
        );
    }

    // spec: ACTU#user-namespaces
    // spec: PRX#proxy-upgrades
    #[test]
    fn a_running_proxy_on_another_range_or_none_is_replaced() {
        let on = |image: &str, id_range| ContainerState {
            image_id: Some(image.to_owned()),
            id_range,
            ..proxy_state(None, None)
        };
        assert!(running_proxy_is_current(
            &on("img", Some(524288)),
            "img",
            524288
        ));
        assert!(!running_proxy_is_current(
            &on("img", Some(589824)),
            "img",
            524288
        ));
        assert!(!running_proxy_is_current(&on("img", None), "img", 524288));
        assert!(!running_proxy_is_current(
            &on("old-img", Some(524288)),
            "img",
            524288
        ));
    }

    // spec: PRX#proxy-addresses
    // spec: INFRA#ingress-redirection
    #[test]
    fn the_proxy_is_ready_only_with_both_of_its_addresses() {
        let v6: Ipv6Addr = "fd5e:1234:5678:ff00::2".parse().unwrap();
        let v4: Ipv4Addr = "10.89.255.2".parse().unwrap();
        assert_eq!(proxy_addrs(&proxy_state(Some(v6), Some(v4))), Ok((v6, v4)));
        for (state, family) in [
            (proxy_state(Some(v6), None), "IPv4"),
            (proxy_state(None, Some(v4)), "IPv6"),
        ] {
            let missing = proxy_addrs(&state).unwrap_err();
            assert!(missing.contains(family), "{missing}");
        }
        assert!(proxy_addrs(&proxy_state(None, None)).is_err());
    }

    // spec: FLT#host-faults
    #[test]
    fn a_proxy_that_never_became_ready_says_what_it_lacked() {
        let missing = proxy_addrs(&proxy_state(Some(Ipv6Addr::LOCALHOST), None)).unwrap_err();
        let e = TimeoutSnafu {
            waiting_for: missing,
        }
        .build();
        assert!(e.to_string().contains("no IPv4 address"), "{e}");
    }
}

#[cfg(test)]
mod db_tests {
    // spec: PRX#proxy-upgrades
    // spec: INFRA#what-the-proxy-serves
    // The configuration last given to the proxy is what a restarted runtime
    // knows it serves. The record has one reading: a document it cannot read
    // is not "no configuration", which would say both that the proxy serves
    // nothing and that what it serves cannot be established.
    #[test]
    fn the_configuration_last_given_to_the_proxy_reads_back_whole_or_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let write = |json: &str| {
            let conn = super::caddy_db_open(data_dir).unwrap();
            conn.execute(
                "INSERT INTO caddy_proxy_config (singleton, config_json)
                 VALUES (1, ?1)
                 ON CONFLICT(singleton) DO UPDATE SET config_json = excluded.config_json",
                rusqlite::params![json],
            )
            .unwrap();
        };
        crate::runtime::db::Db::open(&data_dir.join("seedling.db")).unwrap();

        assert!(
            super::read_cached_proxy_config(data_dir)
                .expect("nothing recorded is nothing applied")
                .is_none()
        );

        // A document from a runtime before listeners existed.
        write(r#"{"listeners":[],"virtual_hosts":[],"l4_routes":[]}"#);
        assert!(
            super::read_cached_proxy_config(data_dir)
                .expect("it reads back")
                .expect("a configuration")
                .service_listeners
                .is_empty(),
            "a document without the field is a runtime that served no listener"
        );

        write(
            &serde_json::json!({
                "listeners": [],
                "virtual_hosts": [],
                "l4_routes": [],
                "service_listeners": [{
                    "service": { "app": "shop", "service": { "Named": "web" } },
                    "port": 61000,
                    "service_port": 80,
                    "routes": [],
                }]
            })
            .to_string(),
        );
        let listeners = super::read_cached_proxy_config(data_dir)
            .expect("it reads back")
            .expect("a configuration")
            .service_listeners;
        assert_eq!(listeners.len(), 1);
        assert_eq!(listeners[0].port, 61000);

        write("{not json");
        assert!(super::read_cached_proxy_config(data_dir).is_err());

        write(r#"{"service_listeners":"all of them"}"#);
        assert!(
            super::read_cached_proxy_config(data_dir).is_err(),
            "a malformed document is not an absent one"
        );
    }

    // spec: PRX#proxy-upgrades
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    // A replacement is given the configuration last recorded, which names
    // every listener the rules in force and the live sessions' mount
    // translations direct traffic to. Where the record cannot be read there is
    // nothing to replay, and switching to the replacement would drop all of
    // them, so the upgrade waits as it does for a replacement that refuses the
    // configuration.
    #[test]
    fn nothing_to_replay_refuses_an_upgrade_and_an_empty_record_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        crate::runtime::db::Db::open(&data_dir.join("seedling.db")).unwrap();

        assert!(
            super::config_to_replay(data_dir)
                .refuses_upgrade()
                .is_none(),
            "no configuration has ever been recorded, which is not a failed read"
        );

        super::write_cached_proxy_config(
            data_dir,
            &crate::system::types::ProxyConfig {
                service_listeners: vec![crate::system::types::ServiceListener {
                    service: crate::system::types::HttpServiceRef {
                        app: seedling_protocol::names::AppName::new_unchecked("shop"),
                        service: crate::defs::service::ServiceId::named("web"),
                    },
                    port: 61000,
                    service_port: 80,
                    routes: Vec::new(),
                }],
                ..Default::default()
            },
        )
        .expect("record a configuration");
        assert!(
            super::config_to_replay(data_dir)
                .refuses_upgrade()
                .is_none()
        );

        super::caddy_db_open(data_dir)
            .unwrap()
            .execute(
                "UPDATE caddy_proxy_config SET config_json = 'nonsense' WHERE singleton = 1",
                [],
            )
            .unwrap();
        assert!(
            super::config_to_replay(data_dir)
                .refuses_upgrade()
                .is_some(),
            "the replacement would be given none of the listeners the rules in force reach"
        );
    }

    // spec: INFRA#what-the-proxy-serves
    // A bring-up that fails, or runs past the iteration's budget, after the
    // container has come up leaves a proxy running that was given no
    // configuration. The iteration that finds it running and healthy must take
    // it for the proxy this run started and gave nothing, not for one that was
    // already running and serving the configuration last recorded: the ledger
    // would otherwise keep listeners it does not serve, and rules naming them
    // could be applied after a later failed apply.
    //
    // The record is what a runtime that starts again reads, so the fact stands
    // until this run has applied a configuration and recorded it. Taking it up
    // on the first read would leave it in memory alone, and lose it where the
    // iteration never gets as far as reading it.
    #[test]
    fn a_proxy_started_whose_outcome_was_never_reported_is_given_nothing() {
        use super::ProxyServing;

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        crate::runtime::db::Db::open(&data_dir.join("seedling.db")).unwrap();
        super::write_cached_proxy_config(
            data_dir,
            &crate::system::types::ProxyConfig {
                service_listeners: vec![crate::system::types::ServiceListener {
                    service: crate::system::types::HttpServiceRef {
                        app: seedling_protocol::names::AppName::new_unchecked("shop"),
                        service: crate::defs::service::ServiceId::named("web"),
                    },
                    port: 61000,
                    service_port: 80,
                    routes: Vec::new(),
                }],
                ..Default::default()
            },
        )
        .expect("the run before recorded what it gave the proxy");
        let conn = super::caddy_db_open(data_dir).unwrap();
        super::write_active_container(&conn, super::CADDY_BLUE).unwrap();
        assert!(
            matches!(
                super::serving_of_running(data_dir, super::CADDY_BLUE),
                ProxyServing::FromBefore
            ),
            "a proxy no run of this runtime started serves what it was last given"
        );

        // The bring-up records the slot before starting it, and the iteration
        // ends without reporting what came of the proxy.
        super::mark_slot_starting(data_dir, super::CADDY_BLUE, super::CADDY_BLUE).unwrap();

        for _ in 0..2 {
            assert!(
                matches!(
                    super::serving_of_running(data_dir, super::CADDY_BLUE),
                    ProxyServing::StartedUnreported
                ),
                "the proxy this run started, reported for as long as the record overstates it"
            );
        }
        assert_eq!(
            super::read_active_container(&conn).unwrap().as_deref(),
            Some(super::CADDY_BLUE),
            "which the record of the active slot is untouched by"
        );

        // This run applies a configuration and records it, so the record holds
        // what the proxy serves again.
        super::clear_proxy_started_unreported(data_dir);
        assert!(matches!(
            super::serving_of_running(data_dir, super::CADDY_BLUE),
            ProxyServing::FromBefore
        ));

        // A slot started in the other half of an upgrade says nothing about
        // the proxy that is active.
        super::mark_slot_starting(data_dir, super::CADDY_BLUE, super::CADDY_GREEN).unwrap();
        assert!(matches!(
            super::serving_of_running(data_dir, super::CADDY_BLUE),
            ProxyServing::FromBefore
        ));
        assert!(matches!(
            super::serving_of_running(data_dir, super::CADDY_GREEN),
            ProxyServing::StartedUnreported
        ));
    }

    // spec: INFRA#database
    #[test]
    fn the_proxys_database_connection_waits_for_a_lock() {
        let dir = tempfile::tempdir().unwrap();
        let conn = super::caddy_db_open(dir.path()).unwrap();
        let ms: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert!(ms > 0);
    }
}
