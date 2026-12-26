//! In-memory fakes for the system traits, used to boot the daemon without
//! the host's container runtime, process supervisor, packet filter or proxy.
//!
//! Constructed by [`System::setup_stubbed`] when the daemon is started with
//! `--stub-backends`. Every operation succeeds; observed state matches what
//! tests have asked for. The reconciler runs against this stub fleet
//! exactly as it would against the real one, so OI handlers, scheduling,
//! event emission, and DB persistence are all real — only the host-system
//! side effects are faked.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::SystemTime,
};

use futures_util::FutureExt;
use ipnet::Ipv4Net;
use parking_lot::Mutex;
use seedling_protocol::{host::HostFacts, names::AppName};

use super::{
    BoxError, BoxFuture, ContainerFilter, ContainerHealth, ContainerRuntime, ContainerSpec,
    ContainerState, ContainerStatus, ContainerSummary, DataPlane, DataPlaneRules, ExecHandle,
    ExecOutput, ImageSummary, MetadataSockets, NetworkProxy, NetworkSummary, ProcessManager,
    ProxyConfig, ServiceRoute, SessionTable, TransientUnitSpec, UnitState, UnitSummary,
    host_report::{BTRFS_CHECK, Check, HostCheck, HostSource, btrfs},
    priority::{AppStandings, UnitStanding},
    types::{
        ActiveState, Confinement, ID_RANGE_LABEL, ImageUserFiles, SPEC_HASH_LABEL, UnitExit,
        VERSION_LABEL,
    },
    volume_store::{ConfinedEntry, ConfinedPath, ConfinedWriteError, RmdirOutcome, VolumeOwner},
};

/// What a `podman run` argv says about the container it starts, read from
/// the flags before the image and from the image itself.
///
/// The image is the first positional argument: `podman_args` emits every
/// flag first, then the image, then entrypoint and command arguments. This
/// used to take the *last* element containing `/` or `:`, which is a command
/// argument whenever one has either — `["sh", "-c", "a/b"]` or
/// `["node", "server/index.js"]` — so a command argument was recorded as the
/// image and a phantom `StubImage` minted for it. Taking the first such
/// element is no better: a volume mount like `-v /host:/ctr` comes earlier.
///
/// So skip flags properly. A `-`-prefixed element is a flag; if it carries
/// `=` its value is attached, otherwise the next element is its value.
#[derive(Debug, Default)]
struct RunArgv {
    /// The `--name` the container is given, which podman names it by.
    name: Option<String>,
    /// The `--label key=value` pairs the container carries.
    labels: BTreeMap<String, String>,
    /// The `--network` the container joins.
    network: Option<String>,
    /// The `--shm-size` the container is given, in bytes.
    shm_size: Option<u64>,
    image: Option<String>,
}

impl RunArgv {
    fn parse(argv: &[String]) -> Self {
        let mut parsed = Self::default();
        let mut it = argv
            .iter()
            .skip_while(|a| a.as_str() != "run")
            .skip(1)
            .peekable();
        while let Some(a) = it.next() {
            if !a.starts_with('-') {
                parsed.image = Some(a.clone());
                break;
            }
            let (flag, value) = match a.split_once('=') {
                Some((flag, value)) => (flag, Some(value.to_owned())),
                // Separate value form: consume it, unless the next element is
                // itself a flag (a boolean flag such as `--rm`).
                None => (a.as_str(), it.next_if(|n| !n.starts_with('-')).cloned()),
            };
            let Some(value) = value else { continue };
            match flag {
                "--name" => parsed.name = Some(value),
                "--network" => parsed.network = Some(value),
                "--shm-size" => parsed.shm_size = value.parse().ok(),
                "--label" => {
                    let (key, value) = value.split_once('=').unwrap_or((&value, ""));
                    parsed.labels.insert(key.to_owned(), value.to_owned());
                }
                _ => {}
            }
        }
        parsed
    }
}

/// The shared memory size podman gives a container started without one.
const DEFAULT_SHM_SIZE: u64 = 64 * 1024 * 1024;

/// The spec a stub container records: what the stub tracks of one, with the
/// rest left empty.
fn recorded_spec(
    name: &str,
    image: &str,
    network: &str,
    labels: BTreeMap<String, String>,
) -> ContainerSpec {
    ContainerSpec {
        name: name.to_owned(),
        image: image.to_owned(),
        command: vec![],
        entrypoint: vec![],
        env: vec![],
        mounts: vec![],
        network: network.to_owned(),
        labels,
        health: None,
        hosts: vec![],
        dns_servers: vec![],
        memory: None,
        shm_size: None,
        cpus: None,
        extra_caps: vec![],
        writable_rootfs: false,
        pids_limit: 0,
        workdir: None,
        user: None,
        stop_signal: None,
        stop_timeout_secs: None,
        id_range: None,
    }
}

/// Stub `ContainerRuntime`. Pretends every started container is healthy and
/// running; tracks just enough state to answer the queries the reconciler
/// makes between actuation ticks.
pub struct StubContainerRuntime {
    state: Mutex<ContainerState_>,
    /// Where stub volumes' mountpoints live. One subdir per volume name; the
    /// runtime owns this dir for the duration of the daemon's lifetime.
    volumes_root: PathBuf,
    /// Whether removing a volume fails, as a container runtime refusing it
    /// does.
    refuse_volume_removal: std::sync::atomic::AtomicBool,
    /// Whether listing networks fails, as an unreadable listing does.
    refuse_network_listing: std::sync::atomic::AtomicBool,
    /// Whether creating a network fails.
    refuse_network_creation: std::sync::atomic::AtomicBool,
    /// Images whose pulls do not succeed, and how each goes instead.
    pull_faults: Mutex<HashMap<String, PullFault>>,
    /// The shell session containers asked for, in order.
    execs: Mutex<Vec<ContainerSpec>>,
    /// What each container run to completion writes and exits with.
    one_shot_output: Mutex<ExecOutput>,
    /// Whether a container run to completion never exits, standing until it
    /// is removed.
    hang_one_shots: std::sync::atomic::AtomicBool,
    /// What each image, by any reference to it, says about its user. An image
    /// without an entry names no user and has no user or group database.
    image_users: Mutex<HashMap<String, ImageUserFiles>>,
    /// How many times an image's user files were read.
    image_user_reads: AtomicUsize,
    /// Whether reading an image's user files fails.
    refuse_image_user_files: AtomicBool,
    /// How the host confines containers, or why that cannot be established.
    confinement: Mutex<Result<Confinement, String>>,
}

/// How a pull the stub is told to disturb goes instead of succeeding.
#[derive(Clone, Copy)]
pub enum PullFault {
    Refuse,
    Hang,
}

#[derive(Default)]
struct ContainerState_ {
    containers: HashMap<String, StubContainer>,
    networks: HashMap<String, StubNetwork>,
    volumes: HashSet<String>,
    images: HashMap<String, StubImage>,
    next_pid: u32,
}

struct StubContainer {
    spec: ContainerSpec,
    started_at: SystemTime,
    pid: u32,
    state: ContainerStatus,
    image_id: String,
    /// The shared memory size inspecting the container reports, or none for
    /// one whose size cannot be read.
    shm_size: Option<u64>,
}

struct StubNetwork {
    bridge_name: String,
    runtime_isolated: bool,
}

#[derive(Clone)]
struct StubImage {
    id: String,
    tags: Vec<String>,
    digests: Vec<String>,
    manifest_digest: Option<String>,
    size_bytes: i64,
    created_at_secs: i64,
}

impl StubContainerRuntime {
    pub fn new(volumes_root: PathBuf) -> Self {
        Self {
            state: Mutex::new(ContainerState_ {
                next_pid: 10_000,
                ..Default::default()
            }),
            volumes_root,
            refuse_volume_removal: std::sync::atomic::AtomicBool::new(false),
            refuse_network_listing: std::sync::atomic::AtomicBool::new(false),
            refuse_network_creation: std::sync::atomic::AtomicBool::new(false),
            pull_faults: Mutex::default(),
            execs: Mutex::default(),
            // What a PostgreSQL 18 image answers the cluster's image probe
            // with, so a stub host can create clusters.
            one_shot_output: Mutex::new(ExecOutput::ok("postgres (PostgreSQL) 18.1\n26\n26\n")),
            hang_one_shots: std::sync::atomic::AtomicBool::new(false),
            image_users: Mutex::default(),
            image_user_reads: AtomicUsize::new(0),
            refuse_image_user_files: AtomicBool::new(false),
            confinement: Mutex::new(Ok(Confinement::NotEnforced)),
        }
    }

    /// Set what every later container run to completion writes and exits with.
    pub fn set_one_shot_output(&self, output: ExecOutput) {
        *self.one_shot_output.lock() = output;
    }

    /// Make every later container run to completion never exit, as one whose
    /// program waits forever does not.
    #[cfg(test)]
    pub(crate) fn hang_one_shots(&self) {
        self.hang_one_shots
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Make the image `reference` name the user and carry the user and group
    /// databases in `files`.
    #[cfg(test)]
    pub(crate) fn set_image_user_files(&self, reference: &str, files: ImageUserFiles) {
        self.image_users.lock().insert(reference.to_owned(), files);
    }

    /// How many times an image's user files were read.
    #[cfg(test)]
    pub(crate) fn image_user_reads(&self) -> usize {
        self.image_user_reads.load(Ordering::SeqCst)
    }

    /// Set what the host answers about confining containers.
    #[cfg(test)]
    pub(crate) fn set_confinement(&self, confinement: Result<Confinement, String>) {
        *self.confinement.lock() = confinement;
    }

    /// Make every later read of an image's user files fail, or succeed again.
    #[cfg(test)]
    pub(crate) fn refuse_image_user_files(&self, refuse: bool) {
        self.refuse_image_user_files.store(refuse, Ordering::SeqCst);
    }

    /// How many shell session containers were asked for, though none starts.
    pub fn exec_attempts(&self) -> usize {
        self.execs.lock().len()
    }

    /// The shell session containers asked for, in order.
    pub fn exec_specs(&self) -> Vec<ContainerSpec> {
        self.execs.lock().clone()
    }

    /// Make every later volume removal fail, or succeed again.
    #[cfg(test)]
    pub(crate) fn refuse_volume_removal(&self, refuse: bool) {
        self.refuse_volume_removal
            .store(refuse, std::sync::atomic::Ordering::SeqCst);
    }

    /// Make every later network listing fail, or succeed again.
    #[cfg(test)]
    pub(crate) fn refuse_network_listing(&self, refuse: bool) {
        self.refuse_network_listing
            .store(refuse, std::sync::atomic::Ordering::SeqCst);
    }

    /// Make every later network creation fail, or succeed again.
    #[cfg(test)]
    pub(crate) fn refuse_network_creation(&self, refuse: bool) {
        self.refuse_network_creation
            .store(refuse, std::sync::atomic::Ordering::SeqCst);
    }

    /// Add a network whose bridge is named `bridge_name`, as one left behind
    /// by a previous daemon would be found.
    #[cfg(test)]
    pub(crate) fn seed_network(&self, name: &str, bridge_name: &str) {
        self.insert_network(name, bridge_name, false);
    }

    /// Add a network as [`Self::seed_network`] does, which the container
    /// runtime isolates from its other networks, as one created without
    /// turning that isolation off is.
    #[cfg(test)]
    pub(crate) fn seed_isolated_network(&self, name: &str, bridge_name: &str) {
        self.insert_network(name, bridge_name, true);
    }

    fn insert_network(&self, name: &str, bridge_name: &str, runtime_isolated: bool) {
        self.state.lock().networks.insert(
            name.to_owned(),
            StubNetwork {
                bridge_name: bridge_name.to_owned(),
                runtime_isolated,
            },
        );
    }

    /// Make every later pull of `image` go as `fault` says.
    #[cfg(test)]
    pub(crate) fn disturb_pulls_of(&self, image: &str, fault: PullFault) {
        self.pull_faults.lock().insert(image.to_owned(), fault);
    }

    /// Add a running container carrying `labels`, as one left behind by a
    /// previous daemon would be found.
    #[cfg(test)]
    pub(crate) fn seed_container(&self, name: &str, labels: &[(&str, &str)]) {
        self.seed_container_on(name, "", labels);
    }

    /// [`Self::seed_container`], from `image`.
    #[cfg(test)]
    pub(crate) fn seed_container_from(&self, name: &str, image: &str) {
        self.seed_container(name, &[]);
        let mut s = self.state.lock();
        let image_id = Self::ensure_image_for(&mut s, image);
        let container = s.containers.get_mut(name).expect("the container exists");
        container.spec.image = image.to_owned();
        container.image_id = image_id;
    }

    /// Set the label `key` of the container `name` to `value`, or remove it
    /// for `None`, as a container started with other labels would carry.
    #[cfg(test)]
    pub(crate) fn relabel(&self, name: &str, key: &str, value: Option<&str>) {
        let mut s = self.state.lock();
        let labels = &mut s
            .containers
            .get_mut(name)
            .expect("the container exists")
            .spec
            .labels;
        match value {
            Some(value) => labels.insert(key.to_owned(), value.to_owned()),
            None => labels.remove(key),
        };
    }

    /// [`Self::seed_container`], connected to `network`.
    #[cfg(test)]
    pub(crate) fn seed_container_on(&self, name: &str, network: &str, labels: &[(&str, &str)]) {
        let mut s = self.state.lock();
        let image_id = Self::ensure_image_for(&mut s, "seeded:latest");
        let pid = Self::next_pid(&mut s);
        s.containers.insert(
            name.to_owned(),
            StubContainer {
                spec: recorded_spec(
                    name,
                    "seeded:latest",
                    network,
                    labels
                        .iter()
                        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                        .collect(),
                ),
                started_at: SystemTime::now(),
                pid,
                state: ContainerStatus::Running,
                image_id,
                shm_size: Some(DEFAULT_SHM_SIZE),
            },
        );
    }

    /// Have inspecting the container `name` report `size` as its shared memory
    /// size, or report none.
    ///
    /// Only where the test that calls it runs: it needs a PostgreSQL server
    /// reached over a unix socket.
    #[cfg(all(test, unix))]
    pub(crate) fn set_shm_size(&self, name: &str, size: Option<u64>) {
        self.state
            .lock()
            .containers
            .get_mut(name)
            .expect("the container exists")
            .shm_size = size;
    }

    fn next_pid(state: &mut ContainerState_) -> u32 {
        let pid = state.next_pid;
        state.next_pid = state.next_pid.wrapping_add(1);
        pid
    }

    fn ensure_image_for(state: &mut ContainerState_, reference: &str) -> String {
        // Fast-resolve a reference to a stable image_id. Used both by
        // pull_image and by start paths so stub-actuated containers carry an
        // image_id the reconciler can pin against.
        if let Some(img) = state.images.values().find(|i| {
            i.tags.iter().any(|t| t == reference)
                || i.digests.iter().any(|d| d == reference)
                || i.id == reference
        }) {
            return img.id.clone();
        }
        let id = format!("sha256:{}", blake_short(reference));
        let img = StubImage {
            id: id.clone(),
            tags: if reference.contains("@sha256:") {
                vec![]
            } else {
                vec![reference.to_owned()]
            },
            digests: if reference.contains("@sha256:") {
                vec![reference.to_owned()]
            } else {
                vec![]
            },
            manifest_digest: Some(id.clone()),
            size_bytes: 1,
            created_at_secs: 0,
        };
        state.images.insert(id.clone(), img);
        id
    }
}

/// Tiny stable hash for stub image IDs. Not cryptographic; just needs to be
/// deterministic and reference-stable across daemon restarts within a test.
fn blake_short(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:016x}{h:016x}{h:016x}{h:016x}")
}

impl ContainerRuntime for StubContainerRuntime {
    fn inspect<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<ContainerState>, BoxError>> {
        async move {
            let s = self.state.lock();
            Ok(s.containers.get(name).map(|c| ContainerState {
                status: c.state,
                health: ContainerHealth::Healthy,
                pid: Some(c.pid),
                exit_code: None,
                started_at: Some(c.started_at),
                finished_at: None,
                pod_addr: None,
                pod_addr_v4: None,
                image: Some(c.spec.image.clone()),
                image_id: Some(c.image_id.clone()),
                spec_hash: c.spec.labels.get(SPEC_HASH_LABEL).cloned(),
                version: c.spec.labels.get(VERSION_LABEL).cloned(),
                id_range: c
                    .spec
                    .labels
                    .get(ID_RANGE_LABEL)
                    .and_then(|v| v.parse().ok()),
                shm_size: c.shm_size,
            }))
        }
        .boxed()
    }

    fn list<'a>(
        &'a self,
        filter: ContainerFilter<'a>,
    ) -> BoxFuture<'a, Result<Vec<ContainerSummary>, BoxError>> {
        async move {
            let s = self.state.lock();
            let mut out = Vec::new();
            for (name, c) in s.containers.iter() {
                if let Some(prefix) = filter.name_prefix
                    && !name.starts_with(prefix)
                {
                    continue;
                }
                if let Some((k, v)) = filter.label
                    && c.spec.labels.get(k).map(String::as_str) != Some(v)
                {
                    continue;
                }
                if let Some(k) = filter.label_key
                    && !c.spec.labels.contains_key(k)
                {
                    continue;
                }
                if let Some(network) = filter.network
                    && c.spec.network != network
                {
                    continue;
                }
                if filter.running && c.state != ContainerStatus::Running {
                    continue;
                }
                let labels: HashMap<String, String> = c
                    .spec
                    .labels
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                out.push(ContainerSummary {
                    name: name.clone(),
                    status: c.state,
                    labels,
                });
            }
            Ok(out)
        }
        .boxed()
    }

    fn image_exists<'a>(&'a self, reference: &'a str) -> BoxFuture<'a, Result<bool, BoxError>> {
        async move {
            let s = self.state.lock();
            Ok(s.images.values().any(|i| {
                i.tags.iter().any(|t| t == reference)
                    || i.digests.iter().any(|d| d == reference)
                    || i.id == reference
            }))
        }
        .boxed()
    }

    fn pull_image<'a>(&'a self, reference: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            let fault = self.pull_faults.lock().get(reference).copied();
            match fault {
                Some(PullFault::Refuse) => {
                    return Err(format!("pull of {reference} refused").into());
                }
                Some(PullFault::Hang) => std::future::pending::<()>().await,
                None => {}
            }
            let mut s = self.state.lock();
            Self::ensure_image_for(&mut s, reference);
            Ok(())
        }
        .boxed()
    }

    fn local_image_id<'a>(
        &'a self,
        reference: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, BoxError>> {
        async move {
            let s = self.state.lock();
            Ok(s.images
                .values()
                .find(|i| {
                    i.tags.iter().any(|t| t == reference)
                        || i.digests.iter().any(|d| d == reference)
                        || i.id == reference
                })
                .map(|i| i.id.clone()))
        }
        .boxed()
    }

    fn maps_images_without_copying<'a>(&'a self) -> BoxFuture<'a, Result<bool, BoxError>> {
        async move { Ok(true) }.boxed()
    }

    fn confinement<'a>(&'a self) -> BoxFuture<'a, Result<Confinement, BoxError>> {
        async move { self.confinement.lock().clone().map_err(Into::into) }.boxed()
    }

    fn image_user_files<'a>(
        &'a self,
        reference: &'a str,
    ) -> BoxFuture<'a, Result<ImageUserFiles, BoxError>> {
        async move {
            self.image_user_reads.fetch_add(1, Ordering::SeqCst);
            if self.refuse_image_user_files.load(Ordering::SeqCst) {
                return Err(format!("reading the user files of {reference} refused").into());
            }
            let s = self.state.lock();
            let image = s
                .images
                .values()
                .find(|i| {
                    i.tags.iter().any(|t| t == reference)
                        || i.digests.iter().any(|d| d == reference)
                        || i.id == reference
                })
                .ok_or_else(|| format!("no image {reference}"))?;
            let users = self.image_users.lock();
            Ok(image
                .tags
                .iter()
                .chain(&image.digests)
                .chain(std::iter::once(&image.id))
                .find_map(|r| users.get(r))
                .cloned()
                .unwrap_or_default())
        }
        .boxed()
    }

    fn list_images<'a>(&'a self) -> BoxFuture<'a, Result<Vec<ImageSummary>, BoxError>> {
        async move {
            let s = self.state.lock();
            Ok(s.images
                .values()
                .map(|i| ImageSummary {
                    image_id: i.id.clone(),
                    tags: i.tags.clone(),
                    digests: i.digests.clone(),
                    manifest_digest: i.manifest_digest.clone(),
                    size_bytes: i.size_bytes,
                    created_at_secs: i.created_at_secs,
                })
                .collect())
        }
        .boxed()
    }

    fn remove_image<'a>(
        &'a self,
        reference: &'a str,
        _force: bool,
    ) -> BoxFuture<'a, Result<bool, BoxError>> {
        async move {
            let mut s = self.state.lock();
            let id = s
                .images
                .values()
                .find(|i| {
                    i.tags.iter().any(|t| t == reference)
                        || i.digests.iter().any(|d| d == reference)
                        || i.id == reference
                })
                .map(|i| i.id.clone());
            if let Some(id) = id {
                s.images.remove(&id);
                Ok(true)
            } else {
                Ok(false)
            }
        }
        .boxed()
    }

    fn network_exists<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<bool, BoxError>> {
        async move { Ok(self.state.lock().networks.contains_key(name)) }.boxed()
    }

    fn create_network<'a>(
        &'a self,
        name: &'a str,
        bridge_name: &'a str,
        _prefix: ipnet::Ipv6Net,
        _ipv4: Option<Ipv4Net>,
    ) -> BoxFuture<'a, Result<String, BoxError>> {
        async move {
            if self
                .refuse_network_creation
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(format!("creating network {name} refused").into());
            }
            self.insert_network(name, bridge_name, false);
            Ok(bridge_name.to_owned())
        }
        .boxed()
    }

    fn remove_network<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            let mut s = self.state.lock();
            if s.containers.values().any(|c| c.spec.network == name) {
                return Err(format!("network {name} is in use").into());
            }
            s.networks.remove(name);
            Ok(())
        }
        .boxed()
    }

    fn list_networks<'a>(
        &'a self,
        prefix: &'a str,
    ) -> BoxFuture<'a, Result<Vec<NetworkSummary>, BoxError>> {
        async move {
            if self
                .refuse_network_listing
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("the network listing is refused".into());
            }
            let s = self.state.lock();
            Ok(s.networks
                .iter()
                .filter(|(n, _)| n.starts_with(prefix))
                .map(|(name, net)| NetworkSummary {
                    name: name.clone(),
                    bridge_name: net.bridge_name.clone(),
                    runtime_isolated: net.runtime_isolated,
                })
                .collect())
        }
        .boxed()
    }

    fn volume_exists<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<bool, BoxError>> {
        async move { Ok(self.state.lock().volumes.contains(name)) }.boxed()
    }

    fn create_volume<'a>(
        &'a self,
        name: &'a str,
        _tmpfs: bool,
        _owner: Option<VolumeOwner>,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            let dir = self.volumes_root.join(name);
            std::fs::create_dir_all(&dir)?;
            self.state.lock().volumes.insert(name.to_owned());
            Ok(())
        }
        .boxed()
    }

    fn remove_volume<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            if self
                .refuse_volume_removal
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(format!("volume {name} is refused removal").into());
            }
            self.state.lock().volumes.remove(name);
            let dir = self.volumes_root.join(name);
            if dir.exists() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            Ok(())
        }
        .boxed()
    }

    fn volume_mountpoint<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<PathBuf, BoxError>> {
        async move { Ok(self.volumes_root.join(name)) }.boxed()
    }

    fn remove_container<'a>(
        &'a self,
        name: &'a str,
        _force: bool,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            self.state.lock().containers.remove(name);
            Ok(())
        }
        .boxed()
    }

    fn exec<'a>(&'a self, spec: ContainerSpec) -> BoxFuture<'a, Result<ExecHandle, BoxError>> {
        self.execs.lock().push(spec);
        async move {
            // The shell-session OI handlers reach this when an operator opens
            // a shell. UI tests that exercise the shell page need an actual
            // process behind it; tests that only assert page-rendering behaviour
            // do not. We spawn `/bin/cat` so the test gets a working stdin/
            // stdout pair without depending on podman.
            Err::<ExecHandle, BoxError>(
                "stub ContainerRuntime does not support exec sessions yet"
                    .to_owned()
                    .into(),
            )
        }
        .boxed()
    }

    fn signal_container<'a>(
        &'a self,
        name: &'a str,
        _signal: &'a str,
    ) -> BoxFuture<'a, Result<bool, BoxError>> {
        async move { Ok(self.state.lock().containers.contains_key(name)) }.boxed()
    }

    fn exec_command<'a>(
        &'a self,
        _name: &'a str,
        _argv: &'a [String],
        _extra_env: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<ExecOutput, BoxError>> {
        async move { Ok(ExecOutput::ok("")) }.boxed()
    }

    fn run_to_completion<'a>(
        &'a self,
        spec: ContainerSpec,
    ) -> BoxFuture<'a, Result<ExecOutput, BoxError>> {
        async move {
            if self
                .hang_one_shots
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                {
                    let mut s = self.state.lock();
                    let image_id = Self::ensure_image_for(&mut s, &spec.image);
                    let pid = Self::next_pid(&mut s);
                    s.containers.insert(
                        spec.name.clone(),
                        StubContainer {
                            spec,
                            started_at: SystemTime::now(),
                            pid,
                            state: ContainerStatus::Running,
                            image_id,
                            shm_size: Some(DEFAULT_SHM_SIZE),
                        },
                    );
                }
                std::future::pending::<()>().await;
            }
            Ok(self.one_shot_output.lock().clone())
        }
        .boxed()
    }
}

/// Stub `ProcessManager`. Records transient and persistent unit state in
/// memory; every `start_*` call lands the unit immediately in `Active`.
pub struct StubProcessManager {
    state: Mutex<UnitState_>,
    container: Arc<StubContainerRuntime>,
}

#[derive(Default)]
struct UnitState_ {
    units: BTreeMap<String, UnitRecord>,
    persistent_units: BTreeMap<String, String>,
    /// The standings provided for so far, by app. Overwritten on each sync,
    /// so the map always holds the standings last applied.
    groups: BTreeMap<AppName, AppStandings>,
}

struct UnitRecord {
    state: ActiveState,
    sub: String,
    /// The container the unit runs, as its `podman run` named it. Podman
    /// removes it once it stops, since the unit runs it with `--rm`.
    container: Option<String>,
    /// The standing the unit was started with, where the spec carried one.
    standing: Option<UnitStanding>,
    /// Mirrors systemd's `NRestarts`: monotonic while the unit lives, reset
    /// when the unit is recreated. Driven directly by tests.
    restarts: u32,
    last_exit: Option<UnitExit>,
    /// The unit's `Result` property.
    result: Option<String>,
}

impl StubProcessManager {
    pub fn new(container: Arc<StubContainerRuntime>) -> Self {
        Self {
            state: Mutex::new(UnitState_::default()),
            container,
        }
    }

    /// Simulate the supervisor restarting a unit `times` times, the last run
    /// having ended with `exit`. The container keeps running throughout, as it
    /// does on a real host when the restart completes between two observe
    /// ticks — the only trace is the counter.
    pub fn simulate_restarts(&self, unit: &str, times: u32, exit: Option<UnitExit>) {
        if let Some(u) = self.state.lock().units.get_mut(unit) {
            u.restarts += times;
            u.last_exit = exit;
        }
    }

    /// Simulate the supervisor pausing before an automatic restart: the
    /// container has exited and the unit is activating again.
    pub fn simulate_auto_restart_pause(&self, unit: &str) {
        if let Some(u) = self.state.lock().units.get_mut(unit) {
            self.remove_container_of(u);
            u.state = ActiveState::Activating;
            u.sub = "auto-restart".to_owned();
        }
    }

    fn remove_container_of(&self, unit: &UnitRecord) {
        if let Some(name) = &unit.container {
            self.container.state.lock().containers.remove(name);
        }
    }

    /// Set the counter directly, for the reset case: systemd zeroes
    /// `NRestarts` when a unit is recreated or its failed state is cleared.
    pub fn set_restart_counter(&self, unit: &str, count: u32) {
        if let Some(u) = self.state.lock().units.get_mut(unit) {
            u.restarts = count;
        }
    }

    /// The standings provided for so far, as last applied for each app.
    pub fn groups(&self) -> BTreeMap<AppName, AppStandings> {
        self.state.lock().groups.clone()
    }

    /// The standing a unit was started with.
    pub fn standing(&self, unit: &str) -> Option<UnitStanding> {
        self.state
            .lock()
            .units
            .get(unit)
            .and_then(|u| u.standing.clone())
    }
}

impl ProcessManager for StubProcessManager {
    fn start_transient<'a>(
        &'a self,
        spec: TransientUnitSpec,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            // The transient unit's exec_start is a `podman run [...]` argv,
            // which names the container and gives it its labels and network.
            // A container run without a name gets one podman makes up; the
            // unit's, without its suffix, stands in for it.
            let run = RunArgv::parse(&spec.exec_start);
            let container_name = run.name.unwrap_or_else(|| {
                spec.name
                    .strip_suffix(".service")
                    .unwrap_or(&spec.name)
                    .to_owned()
            });
            let image = run
                .image
                .unwrap_or_else(|| "stub.local/none:latest".to_owned());

            {
                let mut cs = self.container.state.lock();
                let image_id = StubContainerRuntime::ensure_image_for(&mut cs, &image);
                let pid = StubContainerRuntime::next_pid(&mut cs);
                cs.containers.insert(
                    container_name.clone(),
                    StubContainer {
                        spec: recorded_spec(
                            &container_name,
                            &image,
                            run.network.as_deref().unwrap_or_default(),
                            run.labels,
                        ),
                        started_at: SystemTime::now(),
                        pid,
                        state: ContainerStatus::Running,
                        image_id,
                        shm_size: Some(run.shm_size.unwrap_or(DEFAULT_SHM_SIZE)),
                    },
                );
            }

            // A fresh transient unit starts its restart counter at zero,
            // exactly as systemd does.
            self.state.lock().units.insert(
                spec.name.clone(),
                UnitRecord {
                    state: ActiveState::Active,
                    sub: "running".to_owned(),
                    container: Some(container_name),
                    standing: Some(spec.standing.clone()),
                    restarts: 0,
                    last_exit: None,
                    result: None,
                },
            );
            drop(spec);
            Ok(())
        }
        .boxed()
    }

    fn sync_groups<'a>(
        &'a self,
        apps: Vec<AppStandings>,
        prune: bool,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            let mut s = self.state.lock();
            if prune {
                let wanted: std::collections::HashSet<&AppName> =
                    apps.iter().map(|app| &app.app).collect();
                s.groups.retain(|name, _| wanted.contains(name));
            }
            for app in apps {
                s.groups.insert(app.app.clone(), app);
            }
            Ok(())
        }
        .boxed()
    }

    fn stop_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            // systemd unloads a unit once it has stopped, so it is neither
            // listed nor has a state from then on.
            if let Some(u) = self.state.lock().units.remove(name) {
                self.remove_container_of(&u);
            }
            Ok(())
        }
        .boxed()
    }

    fn reset_failed_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            // A failed unit stays loaded until its failure is cleared, which
            // leaves it inactive and so unloads it.
            let mut s = self.state.lock();
            if s.units
                .get(name)
                .is_some_and(|u| u.state == ActiveState::Failed)
            {
                s.units.remove(name);
            }
            Ok(())
        }
        .boxed()
    }

    fn unit_state<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<UnitState>, BoxError>> {
        async move {
            Ok(self.state.lock().units.get(name).map(|u| UnitState {
                active: u.state,
                sub: u.sub.clone(),
                result: u.result.clone(),
                restarts: Some(u.restarts),
                last_exit: u.last_exit,
            }))
        }
        .boxed()
    }

    fn list_units<'a>(
        &'a self,
        prefix: &'a str,
    ) -> BoxFuture<'a, Result<Vec<UnitSummary>, BoxError>> {
        async move {
            Ok(self
                .state
                .lock()
                .units
                .iter()
                .filter(|(n, _)| n.starts_with(prefix))
                .map(|(name, u)| UnitSummary {
                    name: name.clone(),
                    state: UnitState {
                        active: u.state,
                        sub: u.sub.clone(),
                        ..Default::default()
                    },
                })
                .collect())
        }
        .boxed()
    }

    fn write_unit<'a>(
        &'a self,
        name: &'a str,
        content: &'a str,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            self.state
                .lock()
                .persistent_units
                .insert(name.to_owned(), content.to_owned());
            Ok(())
        }
        .boxed()
    }

    fn remove_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            self.state.lock().persistent_units.remove(name);
            Ok(())
        }
        .boxed()
    }

    fn daemon_reload<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>> {
        async move { Ok(()) }.boxed()
    }

    fn start_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        async move {
            let mut s = self.state.lock();
            s.units.entry(name.to_owned()).or_insert(UnitRecord {
                state: ActiveState::Active,
                sub: "running".to_owned(),
                container: None,
                standing: None,
                restarts: 0,
                last_exit: None,
                result: None,
            });
            Ok(())
        }
        .boxed()
    }
}

/// Stub `NetworkProxy`: pretends Caddy is up and accepts any config.
pub struct StubNetworkProxy;

impl NetworkProxy for StubNetworkProxy {
    fn is_healthy<'a>(&'a self) -> BoxFuture<'a, Result<bool, BoxError>> {
        async { Ok(true) }.boxed()
    }

    fn apply_config<'a>(&'a self, _config: &'a ProxyConfig) -> BoxFuture<'a, Result<(), BoxError>> {
        async { Ok(()) }.boxed()
    }

    fn dtls_refusals<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<std::collections::BTreeMap<String, jiff::Timestamp>, BoxError>> {
        async { Ok(Default::default()) }.boxed()
    }
}

type SessionWriteHook = Box<dyn Fn(&SessionTable) + Send + Sync>;

/// Stub `DataPlane`: no-ops everything. nftables / routing-table effects
/// aren't observable through any OI surface so there's nothing for tests
/// to assert against; the runtime still gets the trait so reconciliation
/// proceeds. It counts installs of the isolation rules, and ensures of the
/// metadata endpoint's address, either of which a test can make fail, and
/// reports whatever failure to follow the host's addresses a test sets. It
/// holds shell sessions' mount translations as the host does, records each
/// write of them, and can be made to fail those writes.
#[derive(Default)]
pub struct StubDataPlane {
    isolation_installs: AtomicUsize,
    refuse_isolation: AtomicBool,
    metadata_address_ensures: AtomicUsize,
    refuse_metadata_address: AtomicBool,
    refuse_loopback_replies: AtomicBool,
    host_addresses_failure: Mutex<Option<String>>,
    session_mounts: Mutex<SessionTable>,
    session_writes: Mutex<Vec<SessionTable>>,
    refuse_sessions: AtomicBool,
    on_session_write: Mutex<Option<SessionWriteHook>>,
}

impl StubDataPlane {
    /// How many times the isolation rules were installed, failed or not.
    pub fn isolation_installs(&self) -> usize {
        self.isolation_installs.load(Ordering::SeqCst)
    }

    /// Make installing the isolation rules fail, or succeed again.
    pub fn refuse_isolation(&self, refuse: bool) {
        self.refuse_isolation.store(refuse, Ordering::SeqCst);
    }

    /// How many times the metadata endpoint's address was ensured, failed or
    /// not.
    pub fn metadata_address_ensures(&self) -> usize {
        self.metadata_address_ensures.load(Ordering::SeqCst)
    }

    /// Make ensuring the metadata endpoint's address fail, or succeed again.
    pub fn refuse_metadata_address(&self, refuse: bool) {
        self.refuse_metadata_address.store(refuse, Ordering::SeqCst);
    }

    /// Make having the proxy's replies reach the loopback addresses fail, or
    /// succeed again.
    pub fn refuse_loopback_replies(&self, refuse: bool) {
        self.refuse_loopback_replies.store(refuse, Ordering::SeqCst);
    }

    /// Report following the host's addresses as failing for `failure`, or as
    /// working again for `None`.
    pub fn fail_host_addresses(&self, failure: Option<&str>) {
        *self.host_addresses_failure.lock() = failure.map(str::to_owned);
    }

    /// The mount translations each shell session holds: those of the last
    /// write that succeeded.
    pub fn session_mounts(&self) -> SessionTable {
        self.session_mounts.lock().clone()
    }

    /// Every write of shell sessions' mount translations so far, failed or
    /// not.
    pub fn session_writes(&self) -> Vec<SessionTable> {
        self.session_writes.lock().clone()
    }

    /// Make every later write of shell sessions' mount translations fail, or
    /// succeed again.
    pub fn refuse_sessions(&self, refuse: bool) {
        self.refuse_sessions.store(refuse, Ordering::SeqCst);
    }

    /// Call `hook` with each later write of shell sessions' mount
    /// translations, as it is made.
    pub fn on_session_write(&self, hook: impl Fn(&SessionTable) + Send + Sync + 'static) {
        *self.on_session_write.lock() = Some(Box::new(hook));
    }
}

/// Stub `MetadataSockets`: binds the listener on an ephemeral loopback port
/// whatever address it is asked for, as the endpoint's own address is not
/// held on this host, and keeps nothing across a restart. It counts binds and
/// keeps, either of which a test can make fail.
#[derive(Default)]
pub struct StubMetadataSockets {
    binds: AtomicUsize,
    refuse_binds: AtomicBool,
    keeps: AtomicUsize,
    refuse_keeps: AtomicBool,
}

impl StubMetadataSockets {
    /// A metadata endpoint served through a new stub.
    pub fn endpoint() -> super::metadata_endpoint::MetadataEndpoint {
        super::metadata_endpoint::MetadataEndpoint::new(
            super::metadata_endpoint::endpoint_addr(
                &"fd5e:5ee0:1::/48".parse().expect("a valid prefix"),
            ),
            Arc::new(Self::default()),
            None,
        )
    }

    /// How many times the listener was bound, failed or not.
    pub fn binds(&self) -> usize {
        self.binds.load(Ordering::SeqCst)
    }

    /// Make binding the listener fail, or succeed again.
    pub fn refuse_binds(&self, refuse: bool) {
        self.refuse_binds.store(refuse, Ordering::SeqCst);
    }

    /// How many times keeping the listener was asked for, failed or not.
    pub fn keeps(&self) -> usize {
        self.keeps.load(Ordering::SeqCst)
    }

    /// Make keeping the listener fail, or succeed again.
    pub fn refuse_keeps(&self, refuse: bool) {
        self.refuse_keeps.store(refuse, Ordering::SeqCst);
    }
}

impl MetadataSockets for StubMetadataSockets {
    fn bind(&self, _addr: std::net::SocketAddrV6) -> std::io::Result<std::net::TcpListener> {
        self.binds.fetch_add(1, Ordering::SeqCst);
        if self.refuse_binds.load(Ordering::SeqCst) {
            return Err(std::io::Error::from(std::io::ErrorKind::AddrNotAvailable));
        }
        crate::runtime::metadata::listener::bind(std::net::SocketAddrV6::new(
            Ipv6Addr::LOCALHOST,
            0,
            0,
            0,
        ))
    }

    fn keep(&self, _listener: &std::net::TcpListener) -> Result<(), BoxError> {
        self.keeps.fetch_add(1, Ordering::SeqCst);
        if self.refuse_keeps.load(Ordering::SeqCst) {
            return Err("keeping the listener was refused".into());
        }
        Ok(())
    }
}

impl DataPlane for StubDataPlane {
    fn apply_rules<'a>(
        &'a self,
        _rules: &'a DataPlaneRules,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        async { Ok(()) }.boxed()
    }

    fn apply_routes<'a>(
        &'a self,
        _routes: &'a [ServiceRoute],
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        async { Ok(()) }.boxed()
    }

    fn ensure_isolation<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>> {
        self.isolation_installs.fetch_add(1, Ordering::SeqCst);
        let refused = self.refuse_isolation.load(Ordering::SeqCst);
        async move {
            if refused {
                Err("the isolation rules were refused".into())
            } else {
                Ok(())
            }
        }
        .boxed()
    }

    fn ensure_metadata_address<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>> {
        self.metadata_address_ensures.fetch_add(1, Ordering::SeqCst);
        let refused = self.refuse_metadata_address.load(Ordering::SeqCst);
        async move {
            if refused {
                Err("the metadata endpoint's address was refused".into())
            } else {
                Ok(())
            }
        }
        .boxed()
    }

    fn ensure_loopback_replies<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>> {
        let refused = self.refuse_loopback_replies.load(Ordering::SeqCst);
        async move {
            if refused {
                Err("the loopback route was refused".into())
            } else {
                Ok(())
            }
        }
        .boxed()
    }

    fn host_addresses_failure(&self) -> Option<String> {
        self.host_addresses_failure.lock().clone()
    }

    fn write_sessions<'a>(
        &'a self,
        sessions: &'a SessionTable,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        if let Some(hook) = &*self.on_session_write.lock() {
            hook(sessions);
        }
        self.session_writes.lock().push(sessions.clone());
        let result = if self.refuse_sessions.load(Ordering::SeqCst) {
            Err("the session mount translations were refused".into())
        } else {
            *self.session_mounts.lock() = sessions.clone();
            Ok(())
        };
        async move { result }.boxed()
    }

    fn clear_all<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>> {
        async { Ok(()) }.boxed()
    }
}

/// Stub host side of the NAT64 translator: a device held in memory, with
/// nothing on the host overlapping its prefixes.
///
/// Nothing here makes the device: a host makes it by running the runtime's
/// one-shot, which is the translator's own business rather than this stand-in's
/// (`translator::tests` models a host that does).
#[derive(Default)]
pub struct StubTranslatorHost {
    link: Mutex<Option<(String, super::TranslatorLink)>>,
    /// Why reading the device fails, where it does: a host whose netlink
    /// cannot be read, which must not pass for a device that is not there.
    unreadable: Mutex<Option<String>>,
}

impl StubTranslatorHost {
    /// Make every later read of the device fail with `why`.
    pub fn make_unreadable(&self, why: &str) {
        *self.unreadable.lock() = Some(why.to_owned());
    }

    /// Put a device named `name` on the host.
    pub fn plant_device(&self, name: &str) {
        *self.link.lock() = Some((
            name.to_owned(),
            super::TranslatorLink {
                up: false,
                carrier: true,
                routes: Vec::new(),
            },
        ));
    }

    /// Set whether a translator is attached to the device the stub holds.
    pub fn set_carrier(&self, carrier: bool) {
        if let Some((_, link)) = self.link.lock().as_mut() {
            link.carrier = carrier;
        }
    }
}

impl super::TranslatorHost for StubTranslatorHost {
    fn ensure_forwarding(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        async { Ok(()) }.boxed()
    }

    fn conflicts<'a>(
        &'a self,
        _own: Option<&'a str>,
        _prefixes: &'a [ipnet::IpNet],
    ) -> BoxFuture<'a, Result<Vec<String>, BoxError>> {
        async { Ok(Vec::new()) }.boxed()
    }

    fn attached<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<bool>, BoxError>> {
        async move {
            Ok(super::TranslatorHost::link(self, name)
                .await?
                .map(|link| link.carrier))
        }
        .boxed()
    }

    fn link<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<super::TranslatorLink>, BoxError>> {
        if let Some(why) = self.unreadable.lock().clone() {
            return async move { Err(why.into()) }.boxed();
        }
        let link = self
            .link
            .lock()
            .as_ref()
            .filter(|(held, _)| held == name)
            .map(|(_, link)| link.clone());
        async move { Ok(link) }.boxed()
    }

    fn route_link<'a>(
        &'a self,
        name: &'a str,
        routes: &'a [ipnet::IpNet],
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        let result = match self.link.lock().as_mut() {
            Some((held, link)) if held == name => {
                link.up = true;
                link.routes = routes.to_vec();
                Ok(())
            }
            _ => Err(format!("no device named {name}").into()),
        };
        async move { result }.boxed()
    }

    fn remove_link<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        let mut link = self.link.lock();
        if link.as_ref().is_some_and(|(held, _)| held == name) {
            *link = None;
        }
        async { Ok(()) }.boxed()
    }
}

/// What a test runs as each range is published, given its record's name.
type PublishHook = Box<dyn Fn(&str) + Send + Sync>;

/// A user database that holds nothing and publishes ranges in memory. Tests
/// can make it not consult its publications, fail every read, or refuse
/// publications and their removal.
#[derive(Default)]
pub struct StubUserDatabase {
    published: Mutex<BTreeMap<String, u32>>,
    unconsulted: AtomicBool,
    unreadable: AtomicBool,
    unenumerable: AtomicBool,
    refuse_publish: AtomicBool,
    refuse_unpublish: AtomicBool,
    on_publish: Mutex<Option<PublishHook>>,
}

impl StubUserDatabase {
    /// Run `hook` with each record's name as it is published.
    #[cfg(test)]
    pub(crate) fn on_publish(&self, hook: impl Fn(&str) + Send + Sync + 'static) {
        *self.on_publish.lock() = Some(Box::new(hook));
    }

    /// Make lookups ignore what is published, or consult it again.
    #[cfg(test)]
    pub(crate) fn set_unconsulted(&self, unconsulted: bool) {
        self.unconsulted.store(unconsulted, Ordering::SeqCst);
    }

    /// Make every publication fail, or succeed again.
    #[cfg(test)]
    pub(crate) fn refuse_publish(&self, refuse: bool) {
        self.refuse_publish.store(refuse, Ordering::SeqCst);
    }

    /// Make every removal of a publication fail, or succeed again.
    #[cfg(test)]
    pub(crate) fn refuse_unpublish(&self, refuse: bool) {
        self.refuse_unpublish.store(refuse, Ordering::SeqCst);
    }

    /// Make every read fail, or succeed again.
    #[cfg(test)]
    pub(crate) fn set_unreadable(&self, unreadable: bool) {
        self.unreadable.store(unreadable, Ordering::SeqCst);
    }

    /// Make reading every ID the database holds fail while single lookups
    /// still answer, or succeed again.
    #[cfg(test)]
    pub(crate) fn set_unenumerable(&self, unenumerable: bool) {
        self.unenumerable.store(unenumerable, Ordering::SeqCst);
    }

    fn readable(&self) -> Result<(), String> {
        if self.unreadable.load(Ordering::SeqCst) {
            Err("the user database cannot be read".to_owned())
        } else {
            Ok(())
        }
    }
}

impl crate::runtime::id_ranges::UserDatabase for StubUserDatabase {
    fn lock(&self) -> std::io::Result<Box<dyn std::any::Any>> {
        Ok(Box::new(()))
    }

    fn taken(&self) -> Result<crate::runtime::id_ranges::TakenIds, String> {
        self.readable()?;
        if self.unenumerable.load(Ordering::SeqCst) {
            return Err("the user database cannot be enumerated".to_owned());
        }
        let mut taken = crate::runtime::id_ranges::TakenIds::new();
        taken.add(0, 65536);
        Ok(taken)
    }

    fn name_resolves(&self, name: &str) -> Result<bool, String> {
        self.readable()?;
        Ok(self.published.lock().contains_key(name))
    }

    fn uid_name(&self, uid: u32) -> Result<Option<String>, String> {
        self.readable()?;
        Ok(self
            .published
            .lock()
            .iter()
            .find(|&(_, &base)| base == uid)
            .map(|(name, _)| name.clone()))
    }

    fn gid_name(&self, gid: u32) -> Result<Option<String>, String> {
        self.uid_name(gid)
    }

    fn publish(&self, name: &str, base: u32) -> std::io::Result<()> {
        if let Some(hook) = &*self.on_publish.lock() {
            hook(name);
        }
        if self.refuse_publish.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(
                "the user database refused the publication",
            ));
        }
        self.published.lock().insert(name.to_owned(), base);
        Ok(())
    }

    fn unpublish(&self, name: &str, _base: u32) -> std::io::Result<()> {
        if self.refuse_unpublish.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(
                "the user database refused the removal",
            ));
        }
        self.published.lock().remove(name);
        Ok(())
    }

    fn consults_published_records(&self) -> Result<bool, String> {
        self.readable()?;
        Ok(!self.unconsulted.load(Ordering::SeqCst))
    }
}

/// A resolver that answers healthy wherever it is asked.
pub struct StubResolverHealth;

impl super::resolver::ResolverHealth for StubResolverHealth {
    fn is_healthy<'a>(&'a self, _addr: &'a Ipv6Addr) -> BoxFuture<'a, bool> {
        async { true }.boxed()
    }
}

/// Stub volume storage: plain directories, none of them snapshottable.
/// Confinement refuses a path whose `..` or symlinks would leave the root, as
/// a host's storage does, though it judges the path before writing rather than
/// as one step, and does not look for mount crossings. Storage at a path with a
/// component named [`UNMAPPABLE_COMPONENT`] is on a filesystem that cannot be
/// ID-mapped, and at one named [`UNPROBEABLE_COMPONENT`] cannot be probed.
/// Whether storage at a path with one named [`UNKNOWN_STORAGE_COMPONENT`] is
/// snapshottable cannot be told.
///
/// Ownership is recorded rather than given, so a test not run as root can
/// see who the runtime meant a path to belong to.
#[derive(Default)]
pub struct StubVolumeStorage {
    owners: Mutex<HashMap<PathBuf, VolumeOwner>>,
    /// Where this stands in for a snapshotting volume store, the snapshottable
    /// volumes and snapshots it holds.
    snapshottable: Option<Mutex<HashSet<PathBuf>>>,
}

impl StubVolumeStorage {
    /// Storage that snapshots, by copying.
    pub fn snapshotting() -> Self {
        Self {
            owners: Mutex::default(),
            snapshottable: Some(Mutex::default()),
        }
    }

    /// The owner the runtime last gave `path`, if it gave it one.
    pub fn owner(&self, path: &std::path::Path) -> Option<VolumeOwner> {
        self.owners.lock().get(path).copied()
    }

    fn own(&self, path: &std::path::Path, owner: VolumeOwner) {
        self.owners.lock().insert(path.to_path_buf(), owner);
    }

    fn disown(&self, path: &std::path::Path) {
        self.owners.lock().retain(|held, _| !held.starts_with(path));
    }
}

fn copy_tree(source: &std::path::Path, dest: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir(dest)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let to = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

/// A path component marking stub storage as on an unmappable filesystem.
pub const UNMAPPABLE_COMPONENT: &str = "stub-unmappable";

/// A path component marking stub storage whose mount is one that cannot be
/// taken away, though unmounting it reports no error. A host's storage reports
/// one; this is for what is done where an unmount wrongly says it worked.
pub const STUCK_MOUNT_COMPONENT: &str = "stub-stuck-mount";

/// Whether `path` carries `marker` as one of its components.
fn marked(path: &std::path::Path, marker: &str) -> bool {
    path.components().any(|c| c.as_os_str() == marker)
}

/// A path component marking stub storage as one whose mappability cannot be
/// probed.
pub const UNPROBEABLE_COMPONENT: &str = "stub-unprobeable";

/// A path component marking stub storage as one that cannot be asked whether
/// it is snapshottable.
pub const UNKNOWN_STORAGE_COMPONENT: &str = "stub-unknown-storage";

impl super::volume_store::VolumeStorage for StubVolumeStorage {
    fn snapshotting(&self) -> bool {
        self.snapshottable.is_some()
    }

    /// Only the mode: a test runs as a user who cannot give files away.
    fn give_to<'a>(
        &'a self,
        path: &'a std::path::Path,
        _uid: u32,
        _gid: u32,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            async move {
                tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).await
            }
            .boxed()
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            todo!("a cluster's directories are given away by Unix ownership and mode")
        }
    }

    /// Nothing: a test runs as a user who cannot give files away.
    fn give_tree_to<'a>(
        &'a self,
        _path: &'a std::path::Path,
        _uid: u32,
        _gid: u32,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        async { Ok(()) }.boxed()
    }

    fn id_mappable<'a>(
        &'a self,
        path: &'a std::path::Path,
    ) -> BoxFuture<'a, std::io::Result<super::volume_store::Mappability>> {
        async move {
            let marked = |marker: &str| marked(path, marker);
            if marked(UNPROBEABLE_COMPONENT) {
                Err(std::io::Error::other("the filesystem cannot be probed"))
            } else if marked(UNMAPPABLE_COMPONENT) {
                Ok(super::volume_store::Mappability::NotMappable {
                    fstype: "nfs4".to_owned(),
                })
            } else {
                Ok(super::volume_store::Mappability::Mappable)
            }
        }
        .boxed()
    }

    fn create<'a>(&'a self, path: &'a std::path::Path) -> BoxFuture<'a, std::io::Result<()>> {
        async move {
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::create_dir(path).await?;
            if let Some(held) = &self.snapshottable {
                held.lock().insert(path.to_path_buf());
            }
            Ok(())
        }
        .boxed()
    }

    fn remove<'a>(&'a self, path: &'a std::path::Path) -> BoxFuture<'a, std::io::Result<()>> {
        async move {
            tokio::fs::remove_dir_all(path).await?;
            if let Some(held) = &self.snapshottable {
                held.lock().remove(path);
            }
            self.disown(path);
            Ok(())
        }
        .boxed()
    }

    fn is_snapshottable<'a>(
        &'a self,
        path: &'a std::path::Path,
    ) -> BoxFuture<'a, std::io::Result<bool>> {
        async move {
            if marked(path, UNKNOWN_STORAGE_COMPONENT) {
                return Err(std::io::Error::other("the storage cannot be probed"));
            }
            Ok(self
                .snapshottable
                .as_ref()
                .is_some_and(|held| held.lock().contains(path)))
        }
        .boxed()
    }

    fn snapshot<'a>(
        &'a self,
        source: &'a std::path::Path,
        dest: &'a std::path::Path,
        _writable: bool,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        async move {
            let Some(held) = &self.snapshottable else {
                return Err(std::io::Error::other("stub volume storage cannot snapshot"));
            };
            if !held.lock().contains(source) {
                return Err(std::io::Error::other("not a snapshottable volume"));
            }
            copy_tree(source, dest)?;
            held.lock().insert(dest.to_path_buf());
            Ok(())
        }
        .boxed()
    }

    /// A symlink stands in for the mount, since a test cannot make one.
    fn mount_read_only<'a>(
        &'a self,
        source: &'a std::path::Path,
        dest: &'a std::path::Path,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        #[cfg(unix)]
        {
            async move {
                tokio::fs::remove_dir(dest).await?;
                tokio::fs::symlink(source, dest).await
            }
            .boxed()
        }
        #[cfg(not(unix))]
        {
            let _ = (source, dest);
            todo!("a symlink stands in for a mount on Unix alone")
        }
    }

    fn unmount<'a>(&'a self, path: &'a std::path::Path) -> BoxFuture<'a, std::io::Result<()>> {
        async move {
            if marked(path, STUCK_MOUNT_COMPONENT) {
                return Ok(());
            }
            if tokio::fs::symlink_metadata(path).await?.is_symlink() {
                tokio::fs::remove_file(path).await?;
                tokio::fs::create_dir(path).await?;
            }
            Ok(())
        }
        .boxed()
    }

    /// The symlink standing in for a mount is what being mounted is here.
    fn is_mounted<'a>(&'a self, path: &'a std::path::Path) -> BoxFuture<'a, std::io::Result<bool>> {
        async move { Ok(tokio::fs::symlink_metadata(path).await?.is_symlink()) }.boxed()
    }

    fn write_confined<'a>(
        &'a self,
        root: &'a std::path::Path,
        rel_path: &'a str,
        contents: &'a [u8],
        owner: VolumeOwner,
    ) -> BoxFuture<'a, Result<(), super::volume_store::ConfinedWriteError>> {
        use snafu::IntoError;
        use std::path::Component;

        use super::volume_store::{EscapeSnafu, IoSnafu};

        async move {
            let rel = rel_path.trim_start_matches('/');
            let mut depth = 0_usize;
            for component in std::path::Path::new(rel).components() {
                match component {
                    Component::Normal(_) => depth += 1,
                    Component::CurDir => {}
                    Component::ParentDir if depth > 0 => depth -= 1,
                    _ => {
                        return EscapeSnafu {
                            path: root.join(rel),
                        }
                        .fail();
                    }
                }
            }
            if depth == 0 {
                return EscapeSnafu {
                    path: root.join(rel),
                }
                .fail();
            }
            let path = root.join(rel);
            // A symlink along the path, or at its end, is followed to where it
            // leads, which must still be beneath the root.
            let escape = || EscapeSnafu { path: path.clone() }.build();
            let io = |e: std::io::Error| IoSnafu { path: path.clone() }.into_error(e);
            let canonical_root = tokio::fs::canonicalize(root).await.map_err(io)?;
            let mut existing = path.as_path();
            while tokio::fs::symlink_metadata(existing).await.is_err() {
                existing = existing.parent().ok_or_else(escape)?;
            }
            match tokio::fs::canonicalize(existing).await {
                Ok(resolved) if resolved.starts_with(&canonical_root) => {}
                Ok(_) => return Err(escape()),
                // A link whose target is gone leads nowhere the root holds.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(escape()),
                Err(e) => return Err(io(e)),
            }
            if let Some(parent) = path.parent() {
                let made: Vec<PathBuf> = parent
                    .ancestors()
                    .take_while(|dir| dir.starts_with(root) && !dir.exists())
                    .map(std::path::Path::to_path_buf)
                    .collect();
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| IoSnafu { path: parent }.into_error(e))?;
                for dir in made {
                    self.own(&dir, owner);
                }
            }
            tokio::fs::write(&path, contents)
                .await
                .map_err(|e| IoSnafu { path: &path }.into_error(e))?;
            self.own(&path, owner);
            Ok(())
        }
        .boxed()
    }

    fn own_root<'a>(
        &'a self,
        path: &'a std::path::Path,
        owner: VolumeOwner,
    ) -> BoxFuture<'a, Result<(), ConfinedWriteError>> {
        async move {
            match std::fs::symlink_metadata(path) {
                Ok(meta) if meta.is_dir() => {
                    self.own(path, owner);
                    Ok(())
                }
                Ok(_) => Err(stub_io(path, std::io::ErrorKind::NotADirectory.into())),
                Err(e) => Err(stub_io(path, e)),
            }
        }
        .boxed()
    }

    fn own_confined<'a>(
        &'a self,
        root: &'a std::path::Path,
        rel: &'a ConfinedPath,
        owner: VolumeOwner,
    ) -> BoxFuture<'a, Result<bool, ConfinedWriteError>> {
        async move {
            let path = match stub_parent(root, rel)? {
                Ok(dir) => dir.join(rel.file_name()),
                Err(_) => return Ok(false),
            };
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() || meta.is_file() => {
                    self.own(&path, owner);
                    Ok(true)
                }
                Ok(_) => Ok(false),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(stub_io(&path, e)),
            }
        }
        .boxed()
    }

    fn inspect_confined<'a>(
        &'a self,
        root: &'a std::path::Path,
        rel: &'a ConfinedPath,
        sizes: &'a [u64],
    ) -> BoxFuture<'a, Result<ConfinedEntry, ConfinedWriteError>> {
        async move {
            let path = match stub_parent(root, rel)? {
                Ok(dir) => dir.join(rel.file_name()),
                Err(entry) => return Ok(entry),
            };
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(ConfinedEntry::Absent);
                }
                Err(e) => return Err(stub_io(&path, e)),
            };
            Ok(if meta.is_dir() {
                ConfinedEntry::Directory
            } else if meta.is_file() && !sizes.contains(&meta.len()) {
                ConfinedEntry::FileOfOtherSize
            } else if meta.is_file() {
                ConfinedEntry::File(std::fs::read(&path).map_err(|e| stub_io(&path, e))?)
            } else {
                ConfinedEntry::Other
            })
        }
        .boxed()
    }

    fn replace_confined<'a>(
        &'a self,
        root: &'a std::path::Path,
        rel: &'a ConfinedPath,
        contents: &'a [u8],
        owner: VolumeOwner,
    ) -> BoxFuture<'a, Result<(), ConfinedWriteError>> {
        async move {
            let dir = stub_require_parent(root, rel)?;
            let staging = dir.join(format!(
                ".{}.seedling-{:016x}",
                rel.file_name(),
                rand::random::<u64>()
            ));
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staging)
                .and_then(|mut file| std::io::Write::write_all(&mut file, contents))
                .map_err(|e| stub_io(&staging, e))?;
            let path = dir.join(rel.file_name());
            std::fs::rename(&staging, &path).map_err(|e| stub_io(&path, e))?;
            self.own(&path, owner);
            Ok(())
        }
        .boxed()
    }

    fn mkdir_confined<'a>(
        &'a self,
        root: &'a std::path::Path,
        rel: &'a ConfinedPath,
        owner: VolumeOwner,
    ) -> BoxFuture<'a, Result<(), ConfinedWriteError>> {
        async move {
            let path = stub_require_parent(root, rel)?.join(rel.file_name());
            std::fs::create_dir(&path).map_err(|e| stub_io(&path, e))?;
            self.own(&path, owner);
            Ok(())
        }
        .boxed()
    }

    fn unlink_confined<'a>(
        &'a self,
        root: &'a std::path::Path,
        rel: &'a ConfinedPath,
    ) -> BoxFuture<'a, Result<(), ConfinedWriteError>> {
        async move {
            let path = stub_require_parent(root, rel)?.join(rel.file_name());
            std::fs::remove_file(&path).map_err(|e| stub_io(&path, e))?;
            self.disown(&path);
            Ok(())
        }
        .boxed()
    }

    fn rmdir_confined<'a>(
        &'a self,
        root: &'a std::path::Path,
        rel: &'a ConfinedPath,
    ) -> BoxFuture<'a, Result<RmdirOutcome, ConfinedWriteError>> {
        async move {
            let path = match stub_parent(root, rel)? {
                Ok(dir) => dir.join(rel.file_name()),
                Err(_) => return Ok(RmdirOutcome::NotADirectory),
            };
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return Ok(RmdirOutcome::NotADirectory),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(RmdirOutcome::NotADirectory);
                }
                Err(e) => return Err(stub_io(&path, e)),
            }
            match std::fs::remove_dir(&path) {
                Ok(()) => {
                    self.disown(&path);
                    Ok(RmdirOutcome::Removed)
                }
                Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => {
                    Ok(RmdirOutcome::NotEmpty)
                }
                Err(e) => Err(stub_io(&path, e)),
            }
        }
        .boxed()
    }
}

fn stub_io(path: &std::path::Path, e: std::io::Error) -> ConfinedWriteError {
    use snafu::IntoError;
    super::volume_store::IoSnafu { path }.into_error(e)
}

/// The directory `rel`'s last name is in, or what stands in the way of it:
/// nothing, or something that is not a directory. A symlink along the way is
/// not followed.
fn stub_parent(
    root: &std::path::Path,
    rel: &ConfinedPath,
) -> Result<Result<std::path::PathBuf, ConfinedEntry>, ConfinedWriteError> {
    let mut dir = root.to_path_buf();
    for name in rel.parent_names() {
        dir.push(name);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(Err(ConfinedEntry::BeneathNonDirectory)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Err(ConfinedEntry::Absent));
            }
            Err(e) => return Err(stub_io(&dir, e)),
        }
    }
    Ok(Ok(dir))
}

fn stub_require_parent(
    root: &std::path::Path,
    rel: &ConfinedPath,
) -> Result<std::path::PathBuf, ConfinedWriteError> {
    stub_parent(root, rel)?.map_err(|entry| {
        let kind = match entry {
            ConfinedEntry::Absent => std::io::ErrorKind::NotFound,
            _ => std::io::ErrorKind::NotADirectory,
        };
        stub_io(&root.join(rel.to_string()), kind.into())
    })
}

/// Stub journal source: a journal with nothing in it.
pub struct StubJournal;

impl super::journal::JournalSource for StubJournal {
    fn open(
        &self,
        _opts: super::journal::LogStreamOptions,
    ) -> Result<tokio::sync::mpsc::Receiver<super::journal::LogEntry>, BoxError> {
        let (_, rx) = tokio::sync::mpsc::channel(1);
        Ok(rx)
    }

    /// There is no journal, so there is nothing to follow.
    fn follow(
        &self,
        _after: Option<String>,
    ) -> Result<tokio::sync::mpsc::Receiver<super::journal::Followed>, BoxError> {
        let (_, rx) = tokio::sync::mpsc::channel(1);
        Ok(rx)
    }
}

/// Stub host: there is no host to check, so every check skips and no fact is
/// determined.
pub struct StubHostSource;

const NO_HOST: &str = "the stub backend has no host";

impl HostSource for StubHostSource {
    fn check(&self, check: HostCheck) -> BoxFuture<'static, Check> {
        async move { Check::skip(check.name(), NO_HOST, NO_HOST) }.boxed()
    }

    fn btrfs(&self) -> BoxFuture<'static, Result<Vec<btrfs::Filesystem>, Check>> {
        async { Err(Check::skip(BTRFS_CHECK, NO_HOST, NO_HOST)) }.boxed()
    }

    fn machine_facts(&self) -> BoxFuture<'static, HostFacts> {
        async { HostFacts::default() }.boxed()
    }

    fn munin(&self) -> BoxFuture<'static, Result<bool, String>> {
        async { Err(NO_HOST.to_owned()) }.boxed()
    }

    fn local_addresses(&self) -> BoxFuture<'static, Result<Vec<IpAddr>, String>> {
        async { Err(NO_HOST.to_owned()) }.boxed()
    }

    fn public_ipv4(&self) -> BoxFuture<'static, Result<Ipv4Addr, String>> {
        async { Err(NO_HOST.to_owned()) }.boxed()
    }

    fn public_ipv6(&self) -> BoxFuture<'static, Result<Ipv6Addr, String>> {
        async { Err(NO_HOST.to_owned()) }.boxed()
    }
}

#[cfg(all(test, unix))]
mod volume_storage_tests {
    use super::StubVolumeStorage;
    use crate::system::volume_store::{ConfinedWriteError, VolumeOwner, VolumeStorage};

    // spec: ACTU#storage-confinement
    #[tokio::test]
    async fn a_symlink_leaving_the_root_is_refused_and_creates_nothing_outside() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("data")).unwrap();

        let err = StubVolumeStorage::default()
            .write_confined(
                dir.path(),
                "data/newdir/f.txt",
                b"evil",
                VolumeOwner::default(),
            )
            .await
            .unwrap_err();

        assert!(matches!(err, ConfinedWriteError::Escape { .. }), "{err}");
        assert!(!outside.path().join("newdir").exists());
    }

    // spec: ACTU#storage-confinement
    #[tokio::test]
    async fn a_symlinked_file_leaving_the_root_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("f.txt");
        std::fs::write(&target, b"theirs").unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join("f.txt")).unwrap();

        let err = StubVolumeStorage::default()
            .write_confined(dir.path(), "f.txt", b"evil", VolumeOwner::default())
            .await
            .unwrap_err();

        assert!(matches!(err, ConfinedWriteError::Escape { .. }), "{err}");
        assert_eq!(std::fs::read(&target).unwrap(), b"theirs");
    }

    // spec: ACTU#storage-confinement
    #[tokio::test]
    async fn a_symlink_within_the_root_and_dotdot_inside_it_are_followed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("real")).unwrap();
        std::os::unix::fs::symlink("real", dir.path().join("link")).unwrap();

        StubVolumeStorage::default()
            .write_confined(dir.path(), "link/f.txt", b"inside", VolumeOwner::default())
            .await
            .unwrap();
        StubVolumeStorage::default()
            .write_confined(
                dir.path(),
                "sub/../sib/g.txt",
                b"inside",
                VolumeOwner::default(),
            )
            .await
            .unwrap();

        assert_eq!(
            std::fs::read(dir.path().join("real/f.txt")).unwrap(),
            b"inside"
        );
        assert_eq!(
            std::fs::read(dir.path().join("sib/g.txt")).unwrap(),
            b"inside"
        );
    }

    // spec: ACTU#storage-confinement
    #[tokio::test]
    async fn dotdot_leaving_the_root_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let err = StubVolumeStorage::default()
            .write_confined(
                dir.path(),
                "sub/../../escape",
                b"evil",
                VolumeOwner::default(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ConfinedWriteError::Escape { .. }), "{err}");
    }
}

#[cfg(test)]
mod image_argv_tests {
    use super::RunArgv;

    fn image_from_run_argv(argv: &[String]) -> Option<String> {
        RunArgv::parse(argv).image
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| (*s).to_owned()).collect()
    }

    // Taking the last element containing `/` or `:` picked up a command
    // argument whenever one had either, minting a phantom image for it.
    #[test]
    fn a_command_argument_is_not_mistaken_for_the_image() {
        let a = argv(&[
            "podman",
            "run",
            "--rm",
            "--log-driver=none",
            "ghcr.io/acme/app:1.2",
            "node",
            "server/index.js",
        ]);
        assert_eq!(
            image_from_run_argv(&a).as_deref(),
            Some("ghcr.io/acme/app:1.2")
        );
    }

    // Taking the first such element instead is no better: a volume mount
    // comes earlier and contains both characters.
    #[test]
    fn a_volume_mount_is_not_mistaken_for_the_image() {
        let a = argv(&[
            "podman",
            "run",
            "--rm",
            "-v",
            "/host/data:/data",
            "--entrypoint",
            "[]",
            "docker.io/library/nginx:latest",
            "sh",
            "-c",
            "exec nginx -g 'daemon off;'",
        ]);
        assert_eq!(
            image_from_run_argv(&a).as_deref(),
            Some("docker.io/library/nginx:latest")
        );
    }

    #[test]
    fn an_argv_with_no_image_yields_nothing() {
        assert_eq!(image_from_run_argv(&argv(&["podman", "run", "--rm"])), None);
    }

    // The runtime looks a container up by the name its argv gave it, and
    // reads its configuration from its labels.
    #[test]
    fn the_name_labels_and_network_are_read_as_podman_args_writes_them() {
        let mut labels = std::collections::BTreeMap::new();
        labels.insert("seedling.spec-hash".to_owned(), "abc".to_owned());
        labels.insert("seedling.app".to_owned(), "app".to_owned());
        let mut spec = super::recorded_spec(
            "app-web-1",
            "docker.io/library/nginx:1.29",
            "seedling-app-web-1",
            labels.clone(),
        );
        spec.id_range = Some(524288);
        spec.shm_size = std::num::NonZeroU64::new(1 << 30);
        spec.command = vec!["--name".to_owned(), "elsewhere".to_owned()];

        let run = RunArgv::parse(&crate::system::translate::container::podman_args(&spec));
        assert_eq!(run.name.as_deref(), Some("app-web-1"));
        assert_eq!(run.network.as_deref(), Some("seedling-app-web-1"));
        assert_eq!(run.shm_size, Some(1 << 30));
        labels.insert(super::ID_RANGE_LABEL.to_owned(), "524288".to_owned());
        assert_eq!(run.labels, labels);
        assert_eq!(run.image.as_deref(), Some("docker.io/library/nginx:1.29"));
    }

    #[test]
    fn a_flag_with_its_value_attached_is_read() {
        let run = RunArgv::parse(&argv(&[
            "podman",
            "run",
            "--name=web",
            "--label=a=b=c",
            "img:1",
        ]));
        assert_eq!(run.name.as_deref(), Some("web"));
        assert_eq!(run.labels.get("a").map(String::as_str), Some("b=c"));
    }
}
