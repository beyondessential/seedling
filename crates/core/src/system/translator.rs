//! The NAT64 translator: its addresses, its configuration, the record of what
//! it owns on the host, and its lifecycle as an infrastructure container.
//!
//! The translator is stateless: it maps one IPv6 source to one IPv4 address.
//! Pod traffic is source-translated to one of two fixed IPv6 sources before it
//! reaches the translator, the pod source or, for a connection a mount
//! translation rewrote, the mount source, and each is mapped to an address of
//! its own in the translator's IPv4 network. The packet rules tell pod traffic
//! from mount traffic after translation by those addresses, and masquerade
//! what leaves the host, which together make the translation stateful.

use std::{
    net::{Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    time::Duration,
};

use ipnet::{IpNet, Ipv4Net, Ipv6Net};
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};
use snafu::{ResultExt, Snafu};

use crate::{
    runtime::{db::DbHandle, nat64_prefix::NAT64_PREFIX_NET},
    system::{
        BoxError, ContainerRuntime, ProcessManager, TranslatorHost,
        journal::{INFRA_FIELD, InfraComponent},
        priority::UnitStanding,
        types::{
            ActiveState, ContainerState, ContainerStatus, SPEC_HASH_LABEL, TransientRestart,
            TransientUnitSpec, version_label,
        },
    },
};

/// The image the translator runs from: Tayga 0.9.6, by the digest of its
/// multi-architecture index.
///
/// Pinned by digest rather than by tag because the translator runs with
/// `NET_ADMIN` on the host's network, so a repushed tag in a repository that
/// is not ours would be host-networking code of someone else's choosing. To
/// move to a later release, read the new index digest from the registry
/// (`podman manifest inspect ghcr.io/apalrd/tayga:<tag>`) rather than writing
/// one from memory, and give the release in `seedling_licences::INFRASTRUCTURE`.
pub const TRANSLATOR_IMAGE: &str =
    "ghcr.io/apalrd/tayga@sha256:57d60923429d5ca6f488b8d6caba110cf43470bf68fade5ae442ffce2a12232d";

/// The translator's container, matched by this exact name.
pub const TRANSLATOR_CONTAINER: &str = "seedling-nat64";

/// The unit that runs the translator's container.
const TRANSLATOR_UNIT: &str = "seedling-nat64.service";

/// The unit of the one-shot run that creates the translator's device.
pub const MKTUN_UNIT: &str = "seedling-nat64-mktun.service";

/// The translator's network device on the host.
pub const TRANSLATOR_LINK: &str = "sdl-nat64";

/// Where the translator's configuration is mounted in its container.
pub const CONTAINER_CONFIG_PATH: &str = "/etc/tayga.conf";

/// The translator's program inside its image.
pub const TRANSLATOR_PROGRAM: &str = "/app/tayga";

/// How long set-up waits for the translator to attach to its device.
const READY_TIMEOUT: Duration = Duration::from_secs(30);

/// How long set-up waits for the one-shot run to leave the device behind.
const DEVICE_TIMEOUT: Duration = Duration::from_secs(30);

/// The subnet discriminant of the translator network within the host prefix,
/// beside the resolver's `fd` and the proxy's `ff`.
const TRANSLATOR_SUBNET: u8 = 0xfc;

/// The translator network's IPv4 side: the IPv4 service continuity prefix.
// spec: NAT64#translator-addresses
pub fn translator_network_v4() -> Ipv4Net {
    Ipv4Net::new(Ipv4Addr::new(192, 0, 0, 0), 29).expect("29 is a valid IPv4 prefix length")
}

/// The translator address's IPv4 side.
// spec: NAT64#translator-addresses
pub const TRANSLATOR_ADDR_V4: Ipv4Addr = Ipv4Addr::new(192, 0, 0, 1);

/// The IPv4 address pod traffic leaves the translator from.
pub const POD_SOURCE_V4: Ipv4Addr = Ipv4Addr::new(192, 0, 0, 2);

/// The IPv4 address traffic of a connection a mount translation rewrote
/// leaves the translator from.
pub const MOUNT_SOURCE_V4: Ipv4Addr = Ipv4Addr::new(192, 0, 0, 3);

fn in_translator_network(host_prefix: &Ipv6Net, last: u8) -> Ipv6Addr {
    let mut octets = [0u8; 16];
    octets[..6].copy_from_slice(&host_prefix.network().octets()[..6]);
    octets[6] = TRANSLATOR_SUBNET;
    octets[15] = last;
    Ipv6Addr::from(octets)
}

/// The translator network's IPv6 side: `<host prefix>:fc00::/64`.
// spec: NAT64#translator-addresses
pub fn translator_network_v6(host_prefix: &Ipv6Net) -> Ipv6Net {
    Ipv6Net::new(in_translator_network(host_prefix, 0), 64)
        .expect("64 is a valid IPv6 prefix length")
}

/// The translator address's IPv6 side: `<host prefix>:fc00::64`.
// spec: NAT64#translator-addresses
pub fn translator_addr_v6(host_prefix: &Ipv6Net) -> Ipv6Addr {
    in_translator_network(host_prefix, 0x64)
}

/// The IPv6 source pod traffic to the NAT64 prefix is translated to before it
/// reaches the translator.
pub fn pod_source_v6(host_prefix: &Ipv6Net) -> Ipv6Addr {
    in_translator_network(host_prefix, 2)
}

/// The IPv6 source traffic of a connection a mount translation rewrote is
/// translated to before it reaches the translator.
pub fn mount_source_v6(host_prefix: &Ipv6Net) -> Ipv6Addr {
    in_translator_network(host_prefix, 3)
}

/// The destinations routed through the translator's device.
pub fn translator_routes(host_prefix: &Ipv6Net) -> Vec<IpNet> {
    vec![
        IpNet::V6(*NAT64_PREFIX_NET),
        IpNet::V6(translator_network_v6(host_prefix)),
        IpNet::V4(translator_network_v4()),
    ]
}

/// The prefixes nothing else on the host may hold an address within or route
/// to, other than by a default route, while the translator is set up.
// spec: NAT64#translator-addresses
fn exclusive_prefixes() -> [IpNet; 2] {
    [
        IpNet::V4(translator_network_v4()),
        IpNet::V6(*NAT64_PREFIX_NET),
    ]
}

/// The translator's configuration.
// spec: NAT64#translator
// spec: NAT64#translator-addresses
pub fn render_config(host_prefix: &Ipv6Net) -> String {
    format!(
        "# Written by Seedling, and replaced whenever it sets the NAT64 translator up.\n\
         tun-device {TRANSLATOR_LINK}\n\
         ipv4-addr {TRANSLATOR_ADDR_V4}\n\
         ipv6-addr {addr6}\n\
         prefix {NAT64_PREFIX_NET}\n\
         wkpf-strict no\n\
         map {POD_SOURCE_V4} {pod}\n\
         map {MOUNT_SOURCE_V4} {mount}\n",
        NAT64_PREFIX_NET = *NAT64_PREFIX_NET,
        addr6 = translator_addr_v6(host_prefix),
        pod = pod_source_v6(host_prefix),
        mount = mount_source_v6(host_prefix),
    )
}

/// Fingerprint of everything the translator container is started with: its
/// configuration, the image reference, and the privileges and mounts it is
/// given. The image is also compared by id.
///
/// The privileges are in it because they are what a release may tighten:
/// a translator whose configuration has not changed would otherwise keep the
/// capabilities, mounts and security options it was started with for as long
/// as it runs, which is until the host restarts.
fn spec_hash(config: &str, config_path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(config.as_bytes());
    hasher.update([0]);
    hasher.update(TRANSLATOR_IMAGE.as_bytes());
    for flag in container_flags(config_path) {
        hasher.update([0]);
        hasher.update(flag.as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Debug, Snafu)]
pub enum TranslatorError {
    #[snafu(display("{action}: {source}"))]
    Host {
        action: &'static str,
        source: BoxError,
    },
    #[snafu(display("{action}: {source}"))]
    Container {
        action: &'static str,
        source: BoxError,
    },
    #[snafu(display("translator record: {source}"))]
    Record { source: rusqlite::Error },
    #[snafu(display("writing the translator configuration: {source}"))]
    Config { source: std::io::Error },
    #[snafu(display(
        "the host already holds addresses or routes the translator needs: {}",
        found.join("; ")
    ))]
    Conflict { found: Vec<String> },
    #[snafu(display(
        "a network device named {TRANSLATOR_LINK} exists that the runtime did not set up"
    ))]
    ForeignLink,
    #[snafu(display("image {TRANSLATOR_IMAGE} not found after pull"))]
    ImageMissing,
    #[snafu(display("{action} took longer than {seconds}s"))]
    TimedOut { action: &'static str, seconds: u64 },
    #[snafu(display("the translator did not attach to its device in time"))]
    NotReady,
    #[snafu(display("{what} remains after the teardown"))]
    Remains { what: &'static str },
    #[snafu(display(
        "the run that creates the translator's device ended without making it; \
         its logs are in the journal under the {} component",
        InfraComponent::Nat64.as_str()
    ))]
    DeviceUnmade,
}

/// What the runtime records it set up for the translator, before setting it
/// up, so that a teardown after a restart knows what is the translator's own.
///
/// The device is the whole of it: the addresses and routes the runtime sets
/// up are on that device and go when it does, so naming the device names them
/// too. Nothing is recorded that no decision reads.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    link: String,
}

// Persisted for crash recovery:
// - Only this module writes the row.
// - Every inspection, set-up and teardown reads it, including the first after
//   a restart, which is how a device left by an earlier run is recognised.
// - It is written before the device is created and cleared only after a
//   teardown has confirmed the device is gone, so an abort at any point
//   leaves it naming whatever may exist.
// - The tests below read it through a fresh handle on the same database.
fn read_record(db: &DbHandle) -> Result<Option<Record>, TranslatorError> {
    Ok(db
        .call(|db| {
            db.conn
                .query_row(
                    "SELECT link FROM nat64_translator WHERE singleton = 1",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .optional()
        })
        .context(RecordSnafu)?
        .map(|link| Record { link }))
}

fn write_record(db: &DbHandle, record: &Record) -> Result<(), TranslatorError> {
    let link = record.link.clone();
    db.call(move |db| {
        db.conn.execute(
            "INSERT INTO nat64_translator (singleton, link) VALUES (1, ?1)
             ON CONFLICT(singleton) DO UPDATE SET link = excluded.link",
            rusqlite::params![link],
        )
    })
    .context(RecordSnafu)?;
    Ok(())
}

fn clear_record(db: &DbHandle) -> Result<(), TranslatorError> {
    db.call(|db| db.conn.execute("DELETE FROM nat64_translator", []))
        .context(RecordSnafu)?;
    Ok(())
}

/// Everything the translator's lifecycle reaches.
pub struct TranslatorEnv<'a> {
    pub container: &'a dyn ContainerRuntime,
    pub process: &'a dyn ProcessManager,
    pub host: &'a dyn TranslatorHost,
    pub db: &'a DbHandle,
    pub data_dir: &'a Path,
    pub host_prefix: &'a Ipv6Net,
}

impl TranslatorEnv<'_> {
    fn config_path(&self) -> PathBuf {
        self.data_dir.join("tayga.conf")
    }

    /// The translator the runtime now runs: its configuration, where that
    /// is written, and the fingerprint a running one is kept or replaced by.
    ///
    /// Inspection and set-up both judge a running translator against this, so
    /// it is worked out in one place: two derivations that drifted apart would
    /// have one keep a translator the other replaces.
    // spec: NAT64#translator-replacement
    fn desired(&self) -> Desired {
        let config = render_config(self.host_prefix);
        let path = self.config_path();
        let hash = spec_hash(&config, &path);
        Desired { config, path, hash }
    }
}

/// The translator the runtime now runs, as [`TranslatorEnv::desired`] works
/// it out.
struct Desired {
    config: String,
    path: PathBuf,
    hash: String,
}

/// What an inspection finds of the translator on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inspection {
    /// Nothing of the translator is on the host.
    Absent,
    /// The translator is set up. `current` is whether it runs the image and
    /// configuration the runtime now runs it with.
    SetUp { current: bool },
    /// Part of the translator is on the host, but it is not set up.
    Partial(String),
}

/// What the reconciler last found of the translator.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Seen {
    /// Not yet looked at in this run, or last looked at by a check that could
    /// not be made.
    #[default]
    Unknown,
    SetUp,
    NotSetUp,
}

/// The reconciler's latest finding about the translator, kept for those who
/// report the translator's state rather than act on it.
///
/// An inspection reads the database, the container runtime and the host's
/// networking, which the reconciler does once an iteration anyway; a status
/// request that did it again would pay that every time, for an answer the
/// reconciler has just given.
#[derive(Default)]
pub struct Observed(parking_lot::Mutex<Seen>);

impl Observed {
    pub fn get(&self) -> Seen {
        *self.0.lock()
    }

    pub fn set(&self, seen: Seen) {
        *self.0.lock() = seen;
    }
}

/// Whether the translator is set up, from the record, its device and its
/// container. Any of them that cannot be read is an error, never absence.
// spec: NAT64#set-up-translator
pub async fn inspect(env: &TranslatorEnv<'_>) -> Result<Inspection, TranslatorError> {
    let record = read_record(env.db)?;
    let container = env
        .container
        .inspect(TRANSLATOR_CONTAINER)
        .await
        .context(ContainerSnafu {
            action: "inspecting the translator container",
        })?;
    let link = match &record {
        Some(record) => env.host.link(&record.link).await.context(HostSnafu {
            action: "reading the translator device",
        })?,
        None => None,
    };

    // Whether the translator is the one the runtime now runs is asked only of
    // a translator that is there and running, so a host whose translator is
    // down, which is inspected on every iteration and on every status
    // request, does not pay to read what it is running instead.
    let running = container
        .as_ref()
        .filter(|c| matches!(c.status, ContainerStatus::Running));
    let (desired_image, desired_config) = if record.is_some() && link.is_some() && running.is_some()
    {
        (
            env.container
                .local_image_id(TRANSLATOR_IMAGE)
                .await
                .context(ContainerSnafu {
                    action: "reading the translator image",
                })?,
            env.desired().hash,
        )
    } else {
        (None, String::new())
    };

    Ok(assess(
        record.as_ref(),
        link.as_ref(),
        container.as_ref(),
        &translator_routes(env.host_prefix),
        desired_image.as_deref(),
        &desired_config,
    ))
}

/// Whether a running container is the one the runtime now runs: the image it
/// was started from and the configuration it was started with.
///
/// Inspection and set-up both ask this, and must ask it the same way, or one
/// keeps a translator the other would replace.
// spec: NAT64#translator-replacement
fn is_current(running: &ContainerState, desired_image: &str, desired_config: &str) -> bool {
    running.image_id.as_deref() == Some(desired_image)
        && running.spec_hash.as_deref() == Some(desired_config)
}

fn assess(
    record: Option<&Record>,
    link: Option<&super::TranslatorLink>,
    container: Option<&ContainerState>,
    routes: &[IpNet],
    desired_image: Option<&str>,
    desired_config: &str,
) -> Inspection {
    let running = container.filter(|c| matches!(c.status, ContainerStatus::Running));
    match (record, link, container) {
        (None, _, None) => Inspection::Absent,
        (None, _, Some(_)) => Inspection::Partial(if running.is_some() {
            "its container runs without its device".into()
        } else {
            "its container is there without its device, and not running".into()
        }),
        (Some(_), None, _) => Inspection::Partial("its device is missing".into()),
        (Some(_), Some(link), _) => {
            let Some(running) = running else {
                return Inspection::Partial("its container is not running".into());
            };
            if !link.up {
                return Inspection::Partial("its device is down".into());
            }
            if !link.carrier {
                return Inspection::Partial("it is not attached to its device".into());
            }
            if let Some(missing) = routes.iter().find(|r| !link.routes.contains(r)) {
                return Inspection::Partial(format!("its route to {missing} is missing"));
            }
            let current =
                desired_image.is_some_and(|image| is_current(running, image, desired_config));
            Inspection::SetUp { current }
        }
    }
}

/// What one attempt at having the translator set up may spend.
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    /// Having the image on the host, which waits on the network.
    pub pull: Duration,
    /// The host work: the device, its routes, the container, and the wait for
    /// a translator to attach.
    pub set_up: Duration,
}

/// How long past its budget set-up is left before it is taken for wedged
/// rather than slow. Set-up keeps its own deadline, so the budget running out
/// is an ordinary error it returns, having tidied up after itself; this is
/// only for host work that never comes back at all, which no deadline inside
/// set-up can answer for.
const WEDGED: Duration = Duration::from_secs(15);

/// Have the translator set up within `budget`: its image on the host, then
/// its device, routes and container.
///
/// The budgets are spent here rather than by the caller, so that set-up can
/// be given its deadline instead of being cancelled at one: a cancelled
/// set-up never runs the cleanup it does on its way out, and would leave a
/// translator that failed to attach running behind it.
// spec: NAT64#translator-lifecycle
pub async fn ensure(env: &TranslatorEnv<'_>, budget: Budget) -> Result<(), TranslatorError> {
    let image = match tokio::time::timeout(budget.pull, ensure_image(env)).await {
        Ok(image) => image?,
        Err(_) => {
            return TimedOutSnafu {
                action: "pulling the translator image",
                seconds: budget.pull.as_secs(),
            }
            .fail();
        }
    };

    let deadline = tokio::time::Instant::now() + budget.set_up;
    match tokio::time::timeout(budget.set_up + WEDGED, set_up(env, &image, deadline)).await {
        Ok(result) => result,
        Err(_) => TimedOutSnafu {
            action: "setting the NAT64 translator up",
            seconds: (budget.set_up + WEDGED).as_secs(),
        }
        .fail(),
    }
}

/// Have the translator's image on the host, pulling it if it is not, and
/// answer with its id.
///
/// This is where a set-up waits on the network, so it is done on its own:
/// the rest of set-up is host work that either moves or is wrong, while a
/// pull on a slow link legitimately takes minutes.
// spec: NAT64#translator-lifecycle
pub async fn ensure_image(env: &TranslatorEnv<'_>) -> Result<String, TranslatorError> {
    if !env
        .container
        .image_exists(TRANSLATOR_IMAGE)
        .await
        .context(ContainerSnafu {
            action: "looking for the translator image",
        })?
    {
        env.container
            .pull_image(TRANSLATOR_IMAGE)
            .await
            .context(ContainerSnafu {
                action: "pulling the translator image",
            })?;
    }
    env.container
        .local_image_id(TRANSLATOR_IMAGE)
        .await
        .context(ContainerSnafu {
            action: "reading the translator image",
        })?
        .ok_or(TranslatorError::ImageMissing)
}

/// Set the translator up from the image [`ensure_image`] put on the host,
/// replacing a running one whose image or configuration is not current and
/// keeping one that is.
// spec: NAT64#translator
// spec: NAT64#translator-lifecycle
// spec: NAT64#translator-replacement
pub async fn set_up(
    env: &TranslatorEnv<'_>,
    desired_image: &str,
    deadline: tokio::time::Instant,
) -> Result<(), TranslatorError> {
    env.host.ensure_forwarding().await.context(HostSnafu {
        action: "enabling forwarding",
    })?;

    // spec: NAT64#translator-replacement
    // Only the recorded device is the translator's own: one by the same name
    // that the record does not name is someone else's.
    let record = read_record(env.db)?;
    let own = record.as_ref().map(|r| r.link.as_str());
    if own.is_none()
        && env
            .host
            .link(TRANSLATOR_LINK)
            .await
            .context(HostSnafu {
                action: "reading the translator device",
            })?
            .is_some()
    {
        return ForeignLinkSnafu.fail();
    }

    // spec: NAT64#translator-addresses
    let found = env
        .host
        .conflicts(own, &exclusive_prefixes())
        .await
        .context(HostSnafu {
            action: "checking for overlapping addresses and routes",
        })?;
    if !found.is_empty() {
        return ConflictSnafu { found }.fail();
    }

    let routes = translator_routes(env.host_prefix);
    write_record(
        env.db,
        &Record {
            link: TRANSLATOR_LINK.to_owned(),
        },
    )?;

    let Desired {
        config,
        path: config_path,
        hash: desired_config,
    } = env.desired();
    std::fs::write(&config_path, &config).context(ConfigSnafu)?;

    let created = env
        .host
        .link(TRANSLATOR_LINK)
        .await
        .context(HostSnafu {
            action: "reading the translator device",
        })?
        .is_none();
    if created {
        create_device(env, &config_path, deadline).await?;
    }
    env.host
        .route_link(TRANSLATOR_LINK, &routes)
        .await
        .context(HostSnafu {
            action: "routing through the translator device",
        })?;

    let running = env
        .container
        .inspect(TRANSLATOR_CONTAINER)
        .await
        .context(ContainerSnafu {
            action: "inspecting the translator container",
        })?
        .filter(|c| matches!(c.status, ContainerStatus::Running));
    let current = running
        .as_ref()
        .is_some_and(|c| is_current(c, desired_image, &desired_config));
    // A translator attaches to the device that was there when it started, and
    // holds it for as long as it runs. One that outlived its device, which an
    // operator or a host's own networking can delete, cannot attach to the
    // device just made in its place, so a new device needs a new translator
    // however current the one running is.
    if !current || created {
        if running.is_some() {
            let why = if current {
                "whose device was made again under it"
            } else {
                "whose image or configuration changed"
            };
            tracing::info!("replacing the NAT64 translator, {why}");
        }
        stop_container(env).await;
        start_container(env, &config_path, &desired_config).await?;
    }

    match wait_until_attached(env, deadline).await {
        Ok(()) => Ok(()),
        // A translator that has not attached by now will not: it is stopped,
        // so the next iteration starts one that can, rather than waiting on
        // this one for as long as it runs. A read that failed says nothing
        // about the translator, and leaves it alone.
        Err(e @ (TranslatorError::NotReady | TranslatorError::TimedOut { .. })) => {
            stop_container(env).await;
            Err(e)
        }
        Err(e) => Err(e),
    }
}

/// Create the translator's device by running the translator's own one-shot,
/// which leaves the device behind and exits.
///
/// It is run as the translator itself is, through the process manager, so the
/// device is made by the same image with the same privileges and what it says
/// goes to the journal with the translator's other logs. What is waited for is
/// the device, not the process: the device is what the rest of set-up needs,
/// and a one-shot that exits having made nothing has failed whatever its
/// status says.
// spec: NAT64#translator-lifecycle
async fn create_device(
    env: &TranslatorEnv<'_>,
    config_path: &Path,
    deadline: tokio::time::Instant,
) -> Result<(), TranslatorError> {
    // An earlier attempt may have left the unit behind, failed or lingering.
    let _ = env.process.stop_unit(MKTUN_UNIT).await;
    let _ = env.process.reset_failed_unit(MKTUN_UNIT).await;

    env.process
        .start_transient(TransientUnitSpec {
            name: MKTUN_UNIT.to_owned(),
            description: "seedling NAT64 translator device".to_owned(),
            exec_start: mktun_command(config_path),
            restart: TransientRestart::No,
            // spec: ACTU#container-logs
            log_extra_fields: vec![(
                INFRA_FIELD.to_owned(),
                InfraComponent::Nat64.as_str().to_owned(),
            )],
            kill_signal: None,
            timeout_stop_secs: None,
            // spec: PRIO#kill-order
            standing: UnitStanding::Infrastructure,
        })
        .await
        .context(ContainerSnafu {
            action: "running the translator's device creation",
        })?;

    let deadline = deadline.min(tokio::time::Instant::now() + DEVICE_TIMEOUT);
    let mut pause = FIRST_PAUSE;
    loop {
        if env
            .host
            .attached(TRANSLATOR_LINK)
            .await
            .context(HostSnafu {
                action: "reading the translator device",
            })?
            .is_some()
        {
            let _ = env.process.reset_failed_unit(MKTUN_UNIT).await;
            tracing::info!(
                device = TRANSLATOR_LINK,
                "created the NAT64 translator device"
            );
            return Ok(());
        }
        // A one-shot that has ended cannot leave the device behind later,
        // so there is nothing to wait for: it is read once more, in case it
        // made the device as it ended, and then given up on. Why it failed
        // is in the journal under the translator's own logs.
        let running = env
            .process
            .unit_state(MKTUN_UNIT)
            .await
            .context(ContainerSnafu {
                action: "reading the translator's device creation",
            })?
            .is_some_and(|unit| {
                matches!(unit.active, ActiveState::Active | ActiveState::Activating)
            });
        if !running {
            return match env
                .host
                .attached(TRANSLATOR_LINK)
                .await
                .context(HostSnafu {
                    action: "reading the translator device",
                })? {
                Some(_) => Ok(()),
                None => DeviceUnmadeSnafu.fail(),
            };
        }
        if tokio::time::Instant::now() >= deadline {
            return TimedOutSnafu {
                action: "creating the translator device",
                seconds: DEVICE_TIMEOUT.as_secs(),
            }
            .fail();
        }
        pause = back_off(pause).await;
    }
}

/// The first pause between two looks at the host while set-up waits, and the
/// longest. Each pause is twice the one before, up to the longest: a
/// translator is usually there within the first few, and one that is not is
/// not worth asking after twice a second for half a minute.
const FIRST_PAUSE: Duration = Duration::from_millis(100);
const LONGEST_PAUSE: Duration = Duration::from_secs(2);

async fn back_off(pause: Duration) -> Duration {
    tokio::time::sleep(pause).await;
    (pause * 2).min(LONGEST_PAUSE)
}

async fn stop_container(env: &TranslatorEnv<'_>) {
    if let Err(e) = env.process.stop_unit(TRANSLATOR_UNIT).await {
        tracing::debug!(error = %e, "stopping the translator unit");
    }
    let _ = env.process.reset_failed_unit(TRANSLATOR_UNIT).await;
    if let Err(e) = env
        .container
        .remove_container(TRANSLATOR_CONTAINER, true)
        .await
    {
        tracing::debug!(error = %e, "removing the translator container");
    }
}

async fn start_container(
    env: &TranslatorEnv<'_>,
    config_path: &Path,
    config_hash: &str,
) -> Result<(), TranslatorError> {
    // spec: NAT64#translator-lifecycle
    env.process
        .start_transient(TransientUnitSpec {
            name: TRANSLATOR_UNIT.to_owned(),
            description: "seedling NAT64 translator".to_owned(),
            exec_start: translator_command(config_path, config_hash),
            restart: TransientRestart::Always,
            // spec: ACTU#container-logs
            log_extra_fields: vec![(
                INFRA_FIELD.to_owned(),
                InfraComponent::Nat64.as_str().to_owned(),
            )],
            kill_signal: None,
            timeout_stop_secs: None,
            // spec: PRIO#kill-order
            standing: UnitStanding::Infrastructure,
        })
        .await
        .context(ContainerSnafu {
            action: "starting the translator",
        })
}

/// How the translator's image is run, up to the image itself: the privileges
/// it is given, the device it reaches the host's networking through, and its
/// configuration.
///
/// The translator is run twice, as the long-lived translator and as the
/// one-shot that creates its device, and both runs are its image with these
/// same privileges. Stating them once keeps the device from being made by a
/// run the translator itself would not be given.
fn container_flags(config_path: &Path) -> Vec<String> {
    ["run", "--rm", "--cap-drop=ALL", "--cap-add=NET_ADMIN"]
        .into_iter()
        .map(str::to_owned)
        .chain([
            "--security-opt".to_owned(),
            "no-new-privileges".to_owned(),
            "--read-only".to_owned(),
            "--pids-limit".to_owned(),
            "16".to_owned(),
            // The device the translator makes and attaches to is the host's,
            // so it runs in the host's network namespace.
            "--network".to_owned(),
            "host".to_owned(),
            "--device".to_owned(),
            "/dev/net/tun".to_owned(),
            "--volume".to_owned(),
            format!("{}:{CONTAINER_CONFIG_PATH}:ro", config_path.display()),
            "--entrypoint".to_owned(),
            TRANSLATOR_PROGRAM.to_owned(),
        ])
        .collect()
}

/// The command that runs the translator itself.
fn translator_command(config_path: &Path, config_hash: &str) -> Vec<String> {
    let mut argv = vec!["podman".to_owned()];
    argv.extend(container_flags(config_path));
    argv.extend([
        "--name".to_owned(),
        TRANSLATOR_CONTAINER.to_owned(),
        "--label".to_owned(),
        format!("{SPEC_HASH_LABEL}={config_hash}"),
        // spec: STS#infrastructure-status
        "--label".to_owned(),
        version_label("Tayga"),
        TRANSLATOR_IMAGE.to_owned(),
        "--config".to_owned(),
        CONTAINER_CONFIG_PATH.to_owned(),
        "--nodetach".to_owned(),
        "--stdout".to_owned(),
    ]);
    argv
}

/// The one-shot command that creates the translator's device and exits.
///
/// The device is made by the translator's own `--mktun` rather than by the
/// platform, so it carries exactly the flags the translator attaches with.
/// It is unnamed: the long-lived translator holds the container name, and
/// this run may happen while it is up.
pub fn mktun_command(config_path: &Path) -> Vec<String> {
    let mut argv = vec!["podman".to_owned()];
    argv.extend(container_flags(config_path));
    argv.extend([
        TRANSLATOR_IMAGE.to_owned(),
        "--config".to_owned(),
        CONTAINER_CONFIG_PATH.to_owned(),
        "--mktun".to_owned(),
    ]);
    argv
}

/// Wait until the translator is running and attached to its device.
///
/// A read that fails is reported as it is, rather than waited out: a dead
/// container runtime or an unreadable device says nothing about whether the
/// translator is starting, and an operator told only that it "did not attach
/// in time" would go looking in the wrong place.
async fn wait_until_attached(
    env: &TranslatorEnv<'_>,
    deadline: tokio::time::Instant,
) -> Result<(), TranslatorError> {
    let deadline = deadline.min(tokio::time::Instant::now() + READY_TIMEOUT);
    let mut pause = FIRST_PAUSE;
    loop {
        let running = env
            .container
            .inspect(TRANSLATOR_CONTAINER)
            .await
            .context(ContainerSnafu {
                action: "waiting for the translator container to run",
            })?
            .is_some_and(|c| matches!(c.status, ContainerStatus::Running));
        let attached = env
            .host
            .attached(TRANSLATOR_LINK)
            .await
            .context(HostSnafu {
                action: "waiting for the translator to attach to its device",
            })?
            .unwrap_or(false);
        if running && attached {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return NotReadySnafu.fail();
        }
        pause = back_off(pause).await;
    }
}

/// Tear down every part of the translator found on the host, and confirm
/// none of it remains before forgetting the record.
// spec: NAT64#translator-lifecycle
pub async fn tear_down(env: &TranslatorEnv<'_>) -> Result<(), TranslatorError> {
    // The one-shot that makes the device goes first: one still running, as a
    // set-up that ran out of time can leave it, would make the device again
    // after the teardown had confirmed it gone, and leave a device nothing
    // names, which the next set-up would refuse as someone else's.
    let _ = env.process.stop_unit(MKTUN_UNIT).await;
    let _ = env.process.reset_failed_unit(MKTUN_UNIT).await;
    if env
        .process
        .unit_state(MKTUN_UNIT)
        .await
        .context(ContainerSnafu {
            action: "reading the translator's device creation",
        })?
        .is_some_and(|unit| matches!(unit.active, ActiveState::Active | ActiveState::Activating))
    {
        return RemainsSnafu {
            what: "the translator's device creation",
        }
        .fail();
    }

    stop_container(env).await;
    if env
        .container
        .inspect(TRANSLATOR_CONTAINER)
        .await
        .context(ContainerSnafu {
            action: "inspecting the translator container",
        })?
        .is_some()
    {
        return RemainsSnafu {
            what: "the translator container",
        }
        .fail();
    }

    let Some(record) = read_record(env.db)? else {
        return Ok(());
    };
    env.host
        .remove_link(&record.link)
        .await
        .context(HostSnafu {
            action: "deleting the translator device",
        })?;
    if env
        .host
        .link(&record.link)
        .await
        .context(HostSnafu {
            action: "reading the translator device",
        })?
        .is_some()
    {
        return RemainsSnafu {
            what: "the translator device",
        }
        .fail();
    }
    clear_record(env.db)
}

#[cfg(test)]
mod tests;
