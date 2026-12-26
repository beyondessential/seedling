use std::{
    collections::{BTreeMap, HashMap},
    net::Ipv6Addr,
    num::NonZeroU64,
    path::Path,
    sync::Arc,
};

use ipnet::Ipv6Net;
use parking_lot::Mutex as ParkingMutex;
use seedling_protocol::events::EventSender;
use seedling_protocol::names::{AppName, ExternalVolumeName, VolumeRef};
use snafu::{IntoError, ResultExt, Snafu};

use crate::{
    defs::{
        container::VolumeMount,
        enums::{OnExit, Priority},
        gate::GateKeyDigests,
        resource::{Resource, ResourceKind},
    },
    runtime::{
        db::DbHandle,
        external_volume_mappings,
        identity::{ResourceInstance, VolumeName},
        priority::AppPriority,
        registry::InstanceRegistry,
        restart_gens, site_volumes,
    },
    system::{
        System,
        priority::WorkloadStanding,
        translate::container::{ConfigStamp, deployment_spec, job_spec, spec_hash},
        volume_store::{
            ConfinedWriteError, DeclaredWrites, VolumeOwner, VolumeStore, owned_dir_async,
        },
    },
};

pub use pod::{TMPFS_VOLUMES_DIR, remove_anonymous_volumes};
use pod::{anonymous_volumes, collect_container_volumes, map_on_exit};
pub(crate) use pod::{pod_network_name, pod_network_name_of, unit_name};
pub(crate) use preconditions::{check_image_ids_mapped, check_mounts_mappable};
use pull::PullState;

mod pod;
mod preconditions;
mod pull;

// ---------------------------------------------------------------------------
// Error types
// ---------------------------------------------------------------------------

/// Actuation-time error. The backend variant is intentionally erased:
/// callers see `ActuateError::Container` but cannot match on internal types.
/// A volume a container mounts, as a failure to mount it names it: by its
/// name where it has one, and by where it is mounted.
// spec: FLT#workload-faults
fn mounted_volume(volume: Option<&str>, target: &str) -> String {
    match volume {
        Some(volume) => format!("the volume {volume} mounted at {target}"),
        None => format!("the anonymous volume mounted at {target}"),
    }
}

#[derive(Debug, Snafu)]
pub enum ActuateError {
    #[snafu(display("container backend: {source}"))]
    Container {
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("process manager: {source}"))]
    Process {
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("proxy: {source}"))]
    Proxy {
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("data plane: {source}"))]
    DataPlane {
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display(
        "pod network {network} is not fit to keep, as {reason}, and could not be removed to be created again"
    ))]
    UnfitPodNetwork {
        network: String,
        reason: super::types::Unfit,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("{source}"))]
    PodNetwork {
        source: crate::runtime::pod_networks::AllocationError,
        backtrace: snafu::Backtrace,
    },
    // spec: ACTU#failures-to-start
    // spec: ACTU#volume-mounts
    #[snafu(display(
        "{} cannot be ID-mapped: its storage, {}, is on a {fstype} filesystem",
        mounted_volume(volume.as_deref(), target),
        storage.display()
    ))]
    // Boxed, so the error stays small on hosts whose paths are wider.
    VolumeNotMappable {
        volume: Option<Box<str>>,
        target: Box<str>,
        storage: Box<std::path::Path>,
        fstype: Box<str>,
        backtrace: snafu::Backtrace,
    },
    // spec: ACTU#volume-mounts
    #[snafu(display(
        "cannot tell whether {}, stored at {}, can be ID-mapped: {source}",
        mounted_volume(volume.as_deref(), target),
        storage.display()
    ))]
    VolumeMappabilityUndetermined {
        volume: Option<Box<str>>,
        target: Box<str>,
        storage: Box<std::path::Path>,
        source: std::io::Error,
        backtrace: snafu::Backtrace,
    },
    // spec: ACTU#failures-to-start
    // spec: ACTU#user-namespaces
    #[snafu(display(
        "image {image} runs the container as {} ID {}, outside the IDs 0 to {} its user namespace maps",
        unmapped.kind, unmapped.id, super::image_users::HIGHEST_MAPPED_ID
    ))]
    ImageIdUnmapped {
        image: String,
        unmapped: super::image_users::UnmappedId,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("{source}"))]
    IdRange {
        source: crate::runtime::id_ranges::RangeError,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("image {reference} not found and pull failed"))]
    ImageUnavailable {
        reference: String,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("resource kind {kind:?} is not supported by this actuator"))]
    UnsupportedKind {
        kind: ResourceKind,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("volume write {path:?}: {source}"))]
    VolumeWrite {
        path: std::path::PathBuf,
        source: std::io::Error,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("volume write path escapes volume root: {path:?}"))]
    VolumePathEscape {
        path: std::path::PathBuf,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("instance registry error: {source}"))]
    Registry {
        source: crate::runtime::registry::RegistryError,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("anonymous volume record: {source}"))]
    AnonymousVolumeRecord {
        source: rusqlite::Error,
        backtrace: snafu::Backtrace,
    },
    // spec: FLT#workload-faults
    #[snafu(display("external volume '{name}' is not mapped"))]
    ExternalVolumeNotMapped {
        name: String,
        backtrace: snafu::Backtrace,
    },
    // spec: FLT#workload-faults
    #[snafu(display("Postgres database '{name}' {standing}"))]
    PostgresDatabaseUnavailable {
        name: String,
        /// Whether it is unmapped or not ready, and why: `is not mapped`, or
        /// `is not ready: <reason>`.
        standing: String,
        backtrace: snafu::Backtrace,
    },
    // spec: PGDA#mappings
    #[snafu(display("cannot read the mapping of Postgres database '{name}': {message}"))]
    PostgresMappingRead {
        name: String,
        message: String,
        backtrace: snafu::Backtrace,
    },
    // spec: PGCL#extensions
    #[snafu(display("{message}"))]
    ClusterExtensions {
        message: String,
        backtrace: snafu::Backtrace,
    },
    // spec: PGCL#reaching-a-cluster
    #[snafu(display("cannot read the Postgres cluster the app keys: {source}"))]
    ClusterLookup {
        source: rusqlite::Error,
        backtrace: snafu::Backtrace,
    },
    // spec: PGCL#reaching-a-cluster
    #[snafu(display("preparing the cluster's socket directory {path:?}: {source}"))]
    ClusterSocketDir {
        path: std::path::PathBuf,
        source: std::io::Error,
        backtrace: snafu::Backtrace,
    },
    // spec: PGCL#images
    #[snafu(display("cannot read the registry allowlist: {source}"))]
    RegistryAllowlist {
        source: rusqlite::Error,
        backtrace: snafu::Backtrace,
    },
    // spec: PGCL#settings
    #[snafu(display("writing the cluster's settings: {message}"))]
    ClusterSettings {
        message: String,
        backtrace: snafu::Backtrace,
    },
    // spec: PGCL#images
    #[snafu(display("giving the cluster's data to its base image's user: {source}"))]
    ClusterDataOwner {
        source: std::io::Error,
        backtrace: snafu::Backtrace,
    },
    // spec: UPD#spec-hash
    #[snafu(display("cannot start with a spec hash that leaves out a gate key: {source}"))]
    GateKeyUnavailable {
        source: crate::defs::gate::MissingGateKey,
        backtrace: snafu::Backtrace,
    },
    /// Told with the app's sensitive values masked, as a declared path can
    /// carry one.
    #[snafu(display("tmpfs volume: {message}"))]
    TmpfsWrites {
        message: String,
        backtrace: snafu::Backtrace,
    },
    // spec: ACTU#ordering-and-workloads
    #[snafu(display("tmpfs volume '{name}' is not in line with its declared writes: {why}"))]
    TmpfsVolumeNotInLine {
        name: String,
        why: String,
        backtrace: snafu::Backtrace,
    },
}

impl ActuateError {
    /// Whether allocating an ID range failed because the host's user database
    /// could not be read: a user namespace facility not established, which is
    /// reported against the host alone rather than against the holder.
    // spec: ACTU#failures-to-start
    pub(crate) fn is_facility_failure(&self) -> bool {
        matches!(
            self,
            Self::IdRange {
                source: crate::runtime::id_ranges::RangeError::Undetermined(_),
                ..
            }
        )
    }
}

/// Why the spec hash an instance would start with could not be worked out.
///
/// It is never "nothing to compare": the instance's drift is unknown, not
/// absent.
#[derive(Debug, Snafu)]
#[snafu(module)]
pub enum SpecHashError {
    #[snafu(display("gate key lookup failed: {source}"))]
    GateKey {
        source: crate::defs::gate::MissingGateKey,
    },
    #[snafu(display("cannot read the pod network record: {source}"))]
    PodNetwork { source: rusqlite::Error },
    #[snafu(display("registry lookup failed: {source}"))]
    Registry {
        source: crate::runtime::registry::RegistryError,
    },
    #[snafu(display("cannot read the restart generation: {source}"))]
    RestartGen { source: rusqlite::Error },
    #[snafu(display("cannot read the external volume mappings: {source}"))]
    ExternalVolumes { source: rusqlite::Error },
}

/// Remove the directory holding a tmpfs volume's data, not a stand-in for
/// it. A directory that is not there is not an error.
// spec: ACTU#volume-storage
async fn remove_tmpfs_dir(host_path: &Path) -> Result<(), ActuateError> {
    // spec: ACTU#storage-confinement — a symlink wearing the name is refused
    // rather than unlinked, so a stop never reports a cleanup that removed
    // only a link.
    if owned_dir_async(host_path)
        .await
        .context(VolumeWriteSnafu { path: host_path })?
        && let Err(e) = tokio::fs::remove_dir_all(host_path).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(VolumeWriteSnafu { path: host_path }.into_error(e));
    }
    Ok(())
}

// spec: VOL#write-paths
/// Write a file into a volume, confined beneath the volume's storage, owned
/// by `owner` along with each directory created on the way to it.
pub(crate) async fn safe_volume_write(
    vol_store: &VolumeStore,
    mountpoint: &Path,
    rel_path: &str,
    contents: &[u8],
    owner: VolumeOwner,
) -> Result<(), ActuateError> {
    vol_store
        .write_confined(mountpoint, rel_path, contents, owner)
        .await
        .map_err(confined_error)
}

fn confined_error(e: ConfinedWriteError) -> ActuateError {
    match e {
        ConfinedWriteError::Escape { path, .. } => VolumePathEscapeSnafu { path }.build(),
        ConfinedWriteError::Io { path, source, .. } => VolumeWriteSnafu { path }.into_error(source),
    }
}

/// Give a volume's freshly created root its owner, then apply its declared
/// writes, stopping at the first that fails.
// spec: ACTU#volume-ownership
// spec: ACTU#volume-creation-and-seeding
async fn seed(
    vol_store: &VolumeStore,
    mountpoint: &Path,
    writes: &DeclaredWrites,
) -> Result<(), ActuateError> {
    vol_store
        .own_root(mountpoint, writes.owner)
        .await
        .map_err(confined_error)?;
    for (path, contents) in &writes.files {
        safe_volume_write(vol_store, mountpoint, path, contents, writes.owner).await?;
    }
    Ok(())
}

/// Bring a named non-tmpfs volume's storage into existence and seed it with
/// its declared writes, as one step. Returns whether this call created it.
///
/// Both the volumes phase and the pods phase reach a named volume, and they
/// run concurrently, so either may be the one that finds it absent. Creation
/// and seeding therefore cannot live in separate places: a volume only ever
/// receives its declared writes at creation, so whichever phase got there
/// first would decide whether they were applied at all.
///
/// A write that fails takes the storage back out, so the next tick creates
/// and seeds afresh instead of finding a directory that counts as created and
/// will never be written to. Only storage this call created is taken back
/// out: the loser of a race must not tear out what the winner is seeding.
///
/// The whole step runs under the store's creation hold, so a call that finds
/// the storage present returns only once whoever created it has finished
/// seeding it. `create` still reports which call made the storage, and that
/// answer is what settles who owes the writes.
// spec: ACTU#volume-creation-and-seeding
pub(crate) async fn ensure_named_volume(
    vol_store: &VolumeStore,
    name: &VolumeName,
    writes: &DeclaredWrites,
) -> Result<bool, ActuateError> {
    let mountpoint = vol_store.path(name);
    let _creating = vol_store.hold_creation(&mountpoint).await;
    let created = vol_store.create(name).await.map_err(|e| {
        VolumeWriteSnafu {
            path: mountpoint.clone(),
        }
        .into_error(e)
    })?;
    if !created {
        return Ok(false);
    }

    if let Err(e) = seed(vol_store, &mountpoint, writes).await {
        if let Err(cleanup) = vol_store.remove(name).await {
            tracing::error!(
                volume = %name,
                path = %mountpoint.display(),
                "seeding failed and the storage it created could not be removed, \
                 so the volume will stay unseeded: {cleanup}"
            );
        }
        return Err(e);
    }

    Ok(true)
}

/// Bring a named volume's storage into being before something writes into
/// it outside a start, as `rt.write` does: storage that is absent is created
/// and seeded with the volume's declared writes, as starting the volume
/// would, and storage that is present is left as it is.
///
/// The legacy name is migrated first, so storage under it is found rather
/// than shadowed by a fresh, seeded copy.
// spec: ACTU#volume-creation-and-seeding
pub(crate) async fn ensure_named_volume_storage(
    vol_store: &VolumeStore,
    app: &str,
    name: &str,
    writes: &DeclaredWrites,
) -> Result<std::path::PathBuf, ActuateError> {
    let vol_name = VolumeName::for_app(app, name);
    let legacy = format!("{app}-{name}");
    vol_store
        .migrate_legacy(&legacy, &vol_name, app)
        .await
        .map_err(|e| {
            VolumeWriteSnafu {
                path: vol_store.path(&vol_name),
            }
            .into_error(e)
        })?;
    ensure_named_volume(vol_store, &vol_name, writes).await?;
    Ok(vol_store.path(&vol_name))
}

/// Create a named tmpfs volume's directory if it is absent, seeding it and
/// committing its applied write record as one step.
// spec: ACTU#volume-creation-and-seeding
// spec: ACTU#applied-write-record
pub(crate) async fn ensure_named_tmpfs_volume_dir(
    driver: &System,
    host_path: &Path,
    writes: &DeclaredWrites,
) -> Result<(), ActuateError> {
    crate::system::tmpfs_writes::ensure_dir(
        &driver.volume_store,
        driver.tmpfs.cipher(),
        host_path,
        writes,
    )
    .await
    .map_err(|e| {
        let name = host_path.file_name().unwrap_or_default().to_string_lossy();
        let target = driver.tmpfs.target(&name);
        // spec: SEC#withheld-values
        TmpfsWritesSnafu {
            message: e.describe(target.as_ref().map(|t| &t.sensitive)),
        }
        .build()
    })?;
    Ok(())
}

/// Create an anonymous tmpfs volume's directory if it is absent, and seed it
/// with the volume's declared writes when this call created it.
///
/// A directory already present is left as it is: whoever created it seeded
/// it, and writes the app made since are its own. A seed that fails takes
/// the directory back out, so the next attempt creates and seeds it afresh.
/// The step runs under the store's creation hold, so a directory found
/// present has finished being seeded.
// spec: ACTU#volume-creation-and-seeding
pub(crate) async fn ensure_tmpfs_volume_dir(
    vol_store: &VolumeStore,
    host_path: &Path,
    writes: &DeclaredWrites,
) -> Result<(), ActuateError> {
    let _creating = vol_store.hold_creation(host_path).await;
    // spec: ACTU#storage-confinement
    if owned_dir_async(host_path).await.context(VolumeWriteSnafu {
        path: host_path.to_path_buf(),
    })? {
        return Ok(());
    }
    if let Some(parent) = host_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .context(VolumeWriteSnafu {
                path: parent.to_path_buf(),
            })?;
    }
    match tokio::fs::create_dir(host_path).await {
        Ok(()) => {}
        // Made since the look by something outside the runtime, which holds
        // no creation hold; found present, so not seeded here.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => {
            return Err(VolumeWriteSnafu {
                path: host_path.to_path_buf(),
            }
            .into_error(e));
        }
    }
    if let Err(e) = seed(vol_store, host_path, writes).await {
        if let Err(cleanup) = tokio::fs::remove_dir_all(host_path).await {
            tracing::error!(
                path = %host_path.display(),
                "seeding failed and the directory it created could not be removed, \
                 so the volume will stay unseeded: {cleanup}"
            );
        }
        return Err(e);
    }
    Ok(())
}

/// What [`Actuator::update_tmpfs_volume`] did.
#[derive(Debug)]
pub enum TmpfsUpdate {
    /// The app's current declared writes for the volume are not known.
    NoCurrentWrites,
    /// A pass failed a short while ago, and the next is not due yet.
    NotDue,
    Pass(crate::system::tmpfs_writes::PassOutcome),
}

// ---------------------------------------------------------------------------
// Actuator
// ---------------------------------------------------------------------------

pub struct Actuator {
    driver: Arc<System>,
    node_prefix: Ipv6Net,
    registry: Arc<dyn InstanceRegistry>,
    dns_servers: Vec<Ipv6Addr>,
    /// Images currently being pulled or that have exhausted retries.
    pulling: Arc<ParkingMutex<HashMap<String, PullState>>>,
    db: DbHandle,
    event_tx: EventSender,
}

impl Actuator {
    pub fn new(
        driver: Arc<System>,
        node_prefix: Ipv6Net,
        registry: Arc<dyn InstanceRegistry>,
        dns_servers: Vec<Ipv6Addr>,
        db: DbHandle,
        event_tx: EventSender,
    ) -> Self {
        Self {
            driver,
            node_prefix,
            registry,
            dns_servers,
            pulling: Arc::new(ParkingMutex::new(HashMap::new())),
            db,
            event_tx,
        }
    }

    fn resolve_external_volumes(
        &self,
        app: &AppName,
    ) -> HashMap<ExternalVolumeName, crate::system::types::ResolvedExternalMount> {
        resolve_external_volumes(&self.db, &self.driver.volume_store, app)
    }

    // spec: ACTU#deployment-and-job-instances
    /// Ensure all primitives for this instance exist and are running.
    #[tracing::instrument(skip_all, fields(instance = %instance.display_name))]
    /// `app_priority` is the standing the reconciler resolved for this app on
    /// this tick. Passed in rather than read here so the weights the slices were
    /// given and the kill preference baked into the unit come from one read, and
    /// so a failed read is decided once per tick instead of once per instance.
    // spec: PRIO#kill-order
    pub async fn start(
        &self,
        instance: &ResourceInstance,
        resource: &Resource,
        app_priority: AppPriority,
        gate_keys: &GateKeyDigests,
    ) -> Result<Option<String>, ActuateError> {
        let gate_keys = gate_keys
            .directly_after(resource)
            .context(GateKeyUnavailableSnafu)?;
        match resource {
            Resource::Deployment(dep) => {
                let postgres_mounts;
                let (image, raw_mounts, restart, vols, required_ext_vols) = {
                    let def = dep.def.lock();
                    let pod = def.pod.lock();
                    let container = pod.container.lock();
                    let image = container.image.clone().unwrap_or_default();
                    let raw_mounts = pod.service_mounts.clone();
                    // spec: CTR#exit-strategy
                    let restart = map_on_exit(container.on_exit.unwrap_or(OnExit::Restart));
                    let required_ext_vols: Vec<String> = container
                        .volume_mounts
                        .values()
                        .filter_map(|m| match m {
                            VolumeMount::ExternalVolume(ev) if ev.operation_binding.is_none() => {
                                Some(ev.name.as_ref().to_string())
                            }
                            _ => None,
                        })
                        .collect();
                    drop(container);
                    let vols =
                        collect_container_volumes(&pod, instance, self.driver.volume_roots());
                    postgres_mounts = postgres_mount_names(&pod);
                    (image, raw_mounts, restart, vols, required_ext_vols)
                };
                let external_vols = self.resolve_external_volumes(&instance.app);
                // spec: FLT#workload-faults
                for name in &required_ext_vols {
                    if !external_vols.contains_key(name.as_str()) {
                        tracing::warn!(
                            app = %instance.app,
                            instance = %instance.display_name,
                            volume = %name,
                            "external volume not mapped, blocking start"
                        );
                        return Err(ExternalVolumeNotMappedSnafu { name: name.clone() }.build());
                    }
                }
                // spec: PGDA#mappings
                // Held to the end of the start, so that no mapping changes
                // between the check that the database is ready and the start.
                let _postgres = self
                    .hold_postgres_databases(instance, &postgres_mounts)
                    .await?;
                // spec: CTL#deployment-restart
                let restart_gen = {
                    let app_name = instance.app.clone();
                    let dep_name = instance.name.as_deref().unwrap_or("").to_owned();
                    self.db.call(move |db| {
                        restart_gens::load_restart_gen(db, &app_name, &dep_name).unwrap_or(0)
                    })
                };
                let stamp = ConfigStamp {
                    restart_gen,
                    gate_keys,
                };
                let (kill_signal, timeout_stop_secs, declared_priority) = {
                    let def = dep.def.lock();
                    let priority = def.priority;
                    let pod = def.pod.lock();
                    let c = pod.container.lock();
                    (c.stop_signal.clone(), c.stop_timeout_secs, priority)
                };
                let standing = WorkloadStanding::new(app_priority, declared_priority);
                self.start_pod_instance(
                    instance,
                    &image,
                    &raw_mounts,
                    restart,
                    &vols,
                    kill_signal,
                    timeout_stop_secs,
                    standing,
                    |net_name, net_prefix, mounts| {
                        let guard = dep.def.lock();
                        deployment_spec(
                            &guard,
                            instance,
                            &BTreeMap::new(),
                            &(net_name, net_prefix),
                            mounts,
                            &self.dns_servers,
                            self.driver.volume_roots(),
                            &external_vols,
                            &stamp,
                        )
                    },
                )
                .await
            }
            Resource::Job(job) => {
                let postgres_mounts;
                let (image, raw_mounts, restart, vols, required_ext_vols) = {
                    let def = job.def.lock();
                    let pod = def.pod.lock();
                    let container = pod.container.lock();
                    let image = container.image.clone().unwrap_or_default();
                    let raw_mounts = pod.service_mounts.clone();
                    // spec: CTR#exit-strategy
                    // Jobs default to Terminate so systemd does not restart them on completion.
                    let restart = map_on_exit(container.on_exit.unwrap_or(OnExit::Terminate));
                    let required_ext_vols: Vec<String> = container
                        .volume_mounts
                        .values()
                        .filter_map(|m| match m {
                            VolumeMount::ExternalVolume(ev) if ev.operation_binding.is_none() => {
                                Some(ev.name.as_ref().to_string())
                            }
                            _ => None,
                        })
                        .collect();
                    drop(container);
                    let vols =
                        collect_container_volumes(&pod, instance, self.driver.volume_roots());
                    postgres_mounts = postgres_mount_names(&pod);
                    (image, raw_mounts, restart, vols, required_ext_vols)
                };
                let external_vols = self.resolve_external_volumes(&instance.app);
                // spec: FLT#workload-faults
                for name in &required_ext_vols {
                    if !external_vols.contains_key(name.as_str()) {
                        tracing::warn!(
                            app = %instance.app,
                            instance = %instance.display_name,
                            volume = %name,
                            "external volume not mapped, blocking start"
                        );
                        return Err(ExternalVolumeNotMappedSnafu { name: name.clone() }.build());
                    }
                }
                // spec: PGDA#mappings
                // Held to the end of the start, so that no mapping changes
                // between the check that the database is ready and the start.
                let _postgres = self
                    .hold_postgres_databases(instance, &postgres_mounts)
                    .await?;
                let (kill_signal, timeout_stop_secs) = {
                    let def = job.def.lock();
                    let pod = def.pod.lock();
                    let c = pod.container.lock();
                    (c.stop_signal.clone(), c.stop_timeout_secs)
                };
                // spec: DEP#priority
                // Priority is declared on Deployments only; every other
                // workload stands at Normal within its app.
                let standing = WorkloadStanding::new(app_priority, Priority::Normal);
                let stamp = ConfigStamp {
                    restart_gen: 0,
                    gate_keys,
                };
                self.start_pod_instance(
                    instance,
                    &image,
                    &raw_mounts,
                    restart,
                    &vols,
                    kill_signal,
                    timeout_stop_secs,
                    standing,
                    |net_name, net_prefix, mounts| {
                        let guard = job.def.lock();
                        job_spec(
                            &guard,
                            instance,
                            &BTreeMap::new(),
                            &(net_name, net_prefix),
                            mounts,
                            &self.dns_servers,
                            self.driver.volume_roots(),
                            &external_vols,
                            &stamp,
                        )
                    },
                )
                .await
            }
            // Everything else has no unit and so no standing to carry.
            other => self.start_volume(instance, other).await,
        }
    }

    /// Start a resource that is not backed by a supervised unit, and so has
    /// no standing to carry: volumes, and the kinds that exist only as
    /// declarations.
    pub async fn start_volume(
        &self,
        instance: &ResourceInstance,
        resource: &Resource,
    ) -> Result<Option<String>, ActuateError> {
        match resource {
            // spec: ACTU#volume-creation-and-seeding
            Resource::Volume(vol) => {
                let (tmpfs, writes) = {
                    let def = vol.def.lock();
                    (def.tmpfs, def.declared())
                };
                if tmpfs {
                    // spec: ACTU#volume-storage
                    // The directory containers bind-mount *is* the volume, so
                    // it is what gets created and seeded here. Routing this
                    // through the container runtime's tmpfs driver instead
                    // would seed a mountpoint nothing ever mounts.
                    let host_path = self.driver.tmpfs.volume_path(&instance.display_name);
                    if vol.name.is_some() {
                        ensure_named_tmpfs_volume_dir(&self.driver, &host_path, &writes).await?;
                    } else {
                        ensure_tmpfs_volume_dir(&self.driver.volume_store, &host_path, &writes)
                            .await?;
                    }
                } else {
                    // spec: ACTU#volume-storage
                    let vol_store = &self.driver.volume_store;
                    let name = VolumeName::of_instance(instance);
                    if let Some(bsl_name) = instance.name.as_deref() {
                        let legacy = format!("{}-{}", instance.app, bsl_name);
                        vol_store
                            .migrate_legacy(&legacy, &name, instance.app.as_str())
                            .await
                            .map_err(|e| {
                                VolumeWriteSnafu {
                                    path: vol_store.path(&name),
                                }
                                .into_error(e)
                            })?;
                    }
                    ensure_named_volume(vol_store, &name, &writes).await?;
                }
                Ok(None)
            }
            // spec: PGDB#declaration
            // A Postgres database lives on a cluster, which an operator maps it
            // to; the host holds nothing for it.
            Resource::ExternalVolume(_)
            | Resource::ExternalService(_)
            | Resource::PostgresDatabase(_) => Ok(None),
            Resource::Service(_) => Ok(None),
            Resource::Ingress(_) => Ok(None),
            // A pod-backed workload is started through `start`, which
            // carries the standing its unit needs.
            Resource::Deployment(_) | Resource::Job(_) => UnsupportedKindSnafu {
                kind: instance.kind,
            }
            .fail(),
        }
    }

    // spec: RT#signal-delivery
    /// Send a POSIX signal to the running container's PID 1. Used to wire
    /// `rt.signal` in the BSL runtime to the underlying container runtime.
    /// Non-fatal if the container is already gone — caller can decide whether
    /// that constitutes failure.
    #[tracing::instrument(skip_all, fields(instance = %instance.display_name, signal))]
    pub async fn signal(
        &self,
        instance: &ResourceInstance,
        signal: &str,
    ) -> Result<bool, ActuateError> {
        self.driver
            .container
            .signal_container(&instance.display_name, signal)
            .await
            .map_err(|e| ContainerSnafu.into_error(e))
    }

    // spec: ACTU#deployment-and-job-instances
    // spec: ACTU#volume-removal
    /// Stop and remove all primitives for this instance.
    #[tracing::instrument(skip_all, fields(instance = %instance.display_name))]
    pub async fn stop(
        &self,
        instance: &ResourceInstance,
        resource: &Resource,
    ) -> Result<(), ActuateError> {
        match resource {
            Resource::Deployment(dep) => {
                let declared = {
                    let def = dep.def.lock();
                    let pod = def.pod.lock();
                    anonymous_volumes(&collect_container_volumes(
                        &pod,
                        instance,
                        self.driver.volume_roots(),
                    ))
                };
                self.stop_pod_instance(instance, &declared).await
            }
            Resource::Job(job) => {
                let declared = {
                    let def = job.def.lock();
                    let pod = def.pod.lock();
                    anonymous_volumes(&collect_container_volumes(
                        &pod,
                        instance,
                        self.driver.volume_roots(),
                    ))
                };
                self.stop_pod_instance(instance, &declared).await
            }
            Resource::Volume(vol) => {
                let tmpfs = vol.def.lock().tmpfs;
                if tmpfs {
                    self.remove_tmpfs_volume(instance).await
                } else {
                    self.hold_named_volume(instance).await
                }
            }
            Resource::ExternalVolume(_)
            | Resource::ExternalService(_)
            | Resource::PostgresDatabase(_) => Ok(()),
            Resource::Service(_) => Ok(()),
            Resource::Ingress(_) => Ok(()),
        }
    }

    /// Bring a named tmpfs volume's existing directory in line with the
    /// app's current declared writes, when a pass over it is due. A failed
    /// pass is told with the app's sensitive values masked, as a declared
    /// path can carry one.
    // spec: ACTU#tmpfs-declared-write-changes
    pub async fn update_tmpfs_volume(
        &self,
        instance: &ResourceInstance,
    ) -> Result<TmpfsUpdate, String> {
        use crate::system::tmpfs_writes::{PassOutcome, update};

        let tmpfs = &self.driver.tmpfs;
        let name = instance.display_name.as_str();
        // spec: ACTU#applied-write-record
        // Writes that cannot be determined leave the directory as it is.
        let Some(target) = tmpfs.target(name) else {
            return Ok(TmpfsUpdate::NoCurrentWrites);
        };
        let set = target.writes.set_digest();
        let now = std::time::Instant::now();
        // spec: ACTU#failed-passes
        if !tmpfs.due(name, set, now) {
            return Ok(TmpfsUpdate::NotDue);
        }
        let host_path = self.driver.tmpfs.volume_path(name);
        let outcome = match update(
            &self.driver.volume_store,
            tmpfs.cipher(),
            &host_path,
            &target.writes,
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(e) => {
                let delay = tmpfs.failed(name, set, now);
                let e = e.describe(Some(&target.sensitive));
                tracing::error!(
                    instance = %name,
                    retry_in = ?delay,
                    "a pass bringing a tmpfs volume in line with its declared writes failed: {e}"
                );
                return Err(e);
            }
        };
        tmpfs.completed(name);
        if let PassOutcome::Completed(report) = &outcome {
            let volume = instance.name.as_deref().unwrap_or(name);
            for path in &report.withheld {
                let path = path.to_string();
                // spec: ACTU#breadcrumbs
                let path = target.sensitive.mask(&path);
                crate::system::breadcrumb::Breadcrumb {
                    app: Some(&instance.app),
                    kind: crate::system::breadcrumb::BreadcrumbKind::VolumeWriteWithheld {
                        volume,
                        path: &path,
                    },
                    script_pos: None,
                }
                .emit();
            }
        }
        Ok(TmpfsUpdate::Pass(outcome))
    }

    /// Stop a volume instance nothing declares, which leaves nothing to say
    /// where its storage is: remove it at the tmpfs path its recorded identity
    /// gives it, and hold it from the volume store under the name that
    /// identity gives it, whichever of the two stands.
    // spec: TRD#teardown
    // spec: ACTU#volume-removal
    #[tracing::instrument(skip_all, fields(instance = %instance.display_name))]
    pub async fn stop_undeclared_volume(
        &self,
        instance: &ResourceInstance,
    ) -> Result<(), ActuateError> {
        self.remove_tmpfs_volume(instance).await?;
        self.hold_named_volume(instance).await
    }

    /// Remove a tmpfs volume's storage. Storage that is not there is not an
    /// error.
    async fn remove_tmpfs_volume(&self, instance: &ResourceInstance) -> Result<(), ActuateError> {
        // spec: ACTU#volume-storage
        // Remove the directory holding the data, not a stand-in for it: the
        // tmpfs backing under /run is reclaimed once the directory is gone.
        let host_path = self.driver.tmpfs.volume_path(&instance.display_name);
        remove_tmpfs_dir(&host_path).await?;
        // spec: ACTU#applied-write-record
        // The record goes after the directory, so a directory never outlives
        // its record and is adopted as one with none.
        crate::system::tmpfs_writes::forget_dir(&host_path)
            .await
            .context(VolumeWriteSnafu {
                path: crate::system::tmpfs_writes::record_path(&host_path),
            })?;
        // spec: ACTU#failed-passes
        // Its failed passes went with the directory.
        self.driver.tmpfs.completed(&instance.display_name);
        // Earlier releases stood a podman tmpfs-driver volume up beside the
        // directory. Reap it on the way past, by the exact name those releases
        // gave it.
        let podman_name = &instance.display_name;
        if self
            .driver
            .container
            .volume_exists(podman_name)
            .await
            .context(ContainerSnafu)?
        {
            self.driver
                .container
                .remove_volume(podman_name)
                .await
                .context(ContainerSnafu)?;
        }
        Ok(())
    }

    /// Hold a named volume's storage for operator review. Storage that is not
    /// there is not an error.
    // spec: ACTU#held-volumes
    async fn hold_named_volume(&self, instance: &ResourceInstance) -> Result<(), ActuateError> {
        let vol_store = &self.driver.volume_store;
        let name = VolumeName::of_instance(instance);
        let held = vol_store
            .hold(&name, instance.app.as_str(), "removed from app definition")
            .await
            .map_err(|e| {
                VolumeWriteSnafu {
                    path: vol_store.path(&name),
                }
                .into_error(e)
            })?;
        if let Some(meta) = held {
            self.event_tx.held_volume_created(
                meta.id,
                &instance.app,
                &meta.volume_name,
                &meta.reason,
                None,
            );
        }
        Ok(())
    }

    /// Hold a named volume's data for operator review instead of deleting it.
    ///
    /// Used when a volume's storage backend needs migration: the old data is
    /// held and a fresh volume will be created by a subsequent `start` call.
    // spec: ACTU#held-volumes
    #[tracing::instrument(skip_all, fields(instance = %instance.display_name))]
    pub async fn hold_volume(
        &self,
        instance: &ResourceInstance,
        resource: &Resource,
        reason: &str,
    ) -> Result<(), ActuateError> {
        if let Resource::Volume(vol) = resource {
            let tmpfs = vol.def.lock().tmpfs;
            if !tmpfs {
                let vol_store = &self.driver.volume_store;
                let name = crate::runtime::identity::VolumeName::of_instance(instance);
                let held = vol_store
                    .hold(&name, instance.app.as_str(), reason)
                    .await
                    .map_err(|e| {
                        VolumeWriteSnafu {
                            path: vol_store.path(&name),
                        }
                        .into_error(e)
                    })?;
                if let Some(meta) = held {
                    // spec: ACTU#held-volumes
                    self.event_tx.held_volume_created(
                        meta.id,
                        &instance.app,
                        &meta.volume_name,
                        &meta.reason,
                        None,
                    );
                }
            }
        }
        Ok(())
    }

    /// The /64 of the instance's pod network, allocated and recorded now if
    /// it has none.
    // spec: INFRA#pod-networks
    pub(crate) fn allocate_pod_prefix(
        &self,
        instance: &ResourceInstance,
    ) -> Result<ipnet::Ipv6Net, ActuateError> {
        let node_prefix = self.node_prefix;
        let net_name = format!("seedling-{}", instance.display_name);
        let kind = instance.kind;
        self.db
            .call(move |db| {
                crate::runtime::pod_networks::allocated_prefix(db, &node_prefix, &net_name, kind)
            })
            .context(PodNetworkSnafu)
    }

    /// The /64 recorded for the instance's pod network, or `None` when it has
    /// none or the record cannot be read.
    // spec: INFRA#pod-networks
    pub(crate) fn recorded_pod_prefix(
        &self,
        instance: &ResourceInstance,
    ) -> Option<ipnet::Ipv6Net> {
        let node_prefix = self.node_prefix;
        let net_name = format!("seedling-{}", instance.display_name);
        let kind = instance.kind;
        match self.db.call(move |db| {
            crate::runtime::pod_networks::recorded_prefix(db, &node_prefix, &net_name, kind)
        }) {
            Ok(prefix) => prefix,
            Err(e) => {
                tracing::warn!(instance = %instance.display_name, "cannot read the pod network record: {e}");
                None
            }
        }
    }

    /// The first ID of the range `holder`'s containers map onto, allocated,
    /// recorded and published now if it has none.
    // spec: ACTU#user-namespaces
    pub(crate) fn ensure_id_range(
        &self,
        holder: crate::runtime::id_ranges::Holder,
    ) -> Result<u32, ActuateError> {
        let users = Arc::clone(&self.driver.users);
        self.db
            .call(move |db| crate::runtime::id_ranges::ensure(db, &*users, &holder))
            .map(|range| range.base)
            .context(IdRangeSnafu)
    }

    /// Release `holder`'s ID range, once the caller has established that no
    /// unit and no container of the holder exists.
    // spec: ACTU#user-namespaces
    pub(crate) fn release_id_range(
        &self,
        holder: crate::runtime::id_ranges::Holder,
    ) -> Result<(), ActuateError> {
        let users = Arc::clone(&self.driver.users);
        self.db
            .call(move |db| crate::runtime::id_ranges::release(db, &*users, &holder))
            .context(IdRangeSnafu)
    }

    /// Free the instance's pod network prefix, once its network is gone.
    // spec: INFRA#pod-networks
    pub(crate) fn release_pod_prefix(&self, instance: &ResourceInstance) {
        let net_name = format!("seedling-{}", instance.display_name);
        if let Err(e) = self
            .db
            .call(move |db| crate::runtime::pod_networks::release(db, &net_name))
        {
            tracing::warn!(instance = %instance.display_name, "cannot free a pod network prefix: {e}");
        }
    }

    /// Compute the spec hash that would be used if this instance were started
    /// right now. Returns `Ok(None)` for resource kinds that have no container
    /// spec, and for an instance whose pod network has no recorded prefix.
    ///
    /// This mirrors the hash stamped on the container at start time and lets the
    /// observer detect config drift for any field — not just the image. The ID
    /// range is not part of it: see [`Actuator::recorded_pod_id_ranges`].
    ///
    /// `gate_keys` holds the digests of the keys of the app's gates, of which
    /// the hash carries those the workload is ordered directly after.
    // spec: UPD#spec-hash
    pub fn desired_spec_hash(
        &self,
        instance: &ResourceInstance,
        resource: &Resource,
        gate_keys: &GateKeyDigests,
    ) -> Result<Option<String>, SpecHashError> {
        if !matches!(resource, Resource::Deployment(_) | Resource::Job(_)) {
            return Ok(None);
        }
        let gate_keys = gate_keys
            .directly_after(resource)
            .context(spec_hash_error::GateKeySnafu)?;
        let net_name = format!("seedling-{}", instance.display_name);
        let (node_prefix, lookup, kind) = (self.node_prefix, net_name.clone(), instance.kind);
        // A pod network that has no recorded prefix has no container running
        // on it to have drifted from anything.
        let Some(net_prefix) = self
            .db
            .call(move |db| {
                crate::runtime::pod_networks::recorded_prefix(db, &node_prefix, &lookup, kind)
            })
            .context(spec_hash_error::PodNetworkSnafu)?
        else {
            return Ok(None);
        };
        let external =
            try_resolve_external_volumes(&self.db, &self.driver.volume_store, &instance.app)
                .context(spec_hash_error::ExternalVolumesSnafu)?;

        let spec = match resource {
            Resource::Deployment(dep) => {
                let def = dep.def.lock();
                let raw_mounts = def.pod.lock().service_mounts.clone();
                let mounts = self
                    .resolve_service_mounts(instance, &raw_mounts)
                    .context(spec_hash_error::RegistrySnafu)?;
                // spec: CTL#deployment-restart
                let dep_name = instance.name.as_deref().unwrap_or("").to_owned();
                let restart_gen = {
                    let app_name = instance.app.clone();
                    self.db
                        .call(move |db| restart_gens::load_restart_gen(db, &app_name, &dep_name))
                        .context(spec_hash_error::RestartGenSnafu)?
                };
                deployment_spec(
                    &def,
                    instance,
                    &std::collections::BTreeMap::new(),
                    &(net_name, net_prefix),
                    &mounts,
                    &self.dns_servers,
                    self.driver.volume_roots(),
                    &external,
                    &ConfigStamp {
                        restart_gen,
                        gate_keys,
                    },
                )
            }
            Resource::Job(job) => {
                let def = job.def.lock();
                let raw_mounts = def.pod.lock().service_mounts.clone();
                let mounts = self
                    .resolve_service_mounts(instance, &raw_mounts)
                    .context(spec_hash_error::RegistrySnafu)?;
                job_spec(
                    &def,
                    instance,
                    &std::collections::BTreeMap::new(),
                    &(net_name, net_prefix),
                    &mounts,
                    &self.dns_servers,
                    self.driver.volume_roots(),
                    &external,
                    &ConfigStamp {
                        restart_gen: 0,
                        gate_keys,
                    },
                )
            }
            _ => return Ok(None),
        };

        Ok(Some(spec_hash(&spec)))
    }

    /// The first ID of the range recorded for each pod instance, by display
    /// name: a pod's running container is fit only while it is on its own.
    // spec: ACTU#user-namespaces
    pub fn recorded_pod_id_ranges(&self) -> rusqlite::Result<HashMap<String, u32>> {
        let (ranges, _) = self.db.call(crate::runtime::id_ranges::all)?;
        Ok(ranges
            .into_iter()
            .filter_map(|range| match range.holder {
                crate::runtime::id_ranges::Holder::Pod(display_name) => {
                    Some((display_name, range.base))
                }
                _ => None,
            })
            .collect())
    }
}

/// Bring the socket directory of the Postgres cluster `app` is the key of
/// into being, owned by the cluster's recorded user, before a container that
/// mounts it starts, give the cluster's data to that user where it is
/// another's, and write the cluster's configuration file.
///
/// On the host the directory does not outlive a restart, and mounting it
/// does not make it: the first start after one would bind-mount a path
/// nothing had
/// made, the container runtime would make it as root, and the server, which
/// runs as the cluster's recorded user, could then neither create its socket
/// in it nor rest its local trust on a directory only that user may enter.
/// Every start therefore reads the directory and corrects it where it is
/// missing or not the cluster's; one that finds it as it should be writes
/// nothing, so the per-pass cost of the check is a look.
///
/// Returns the shared memory limit the cluster's container is to start with.
///
/// An app that keys no recorded cluster has no such directory and is left
/// alone, with no limit. A lookup that fails is not that answer: it fails the start, which
/// the caller reports, rather than passing for an app that is no cluster.
// spec: PGCL#reaching-a-cluster
pub(crate) async fn ensure_cluster_socket_dir(
    db: &DbHandle,
    vol_store: &VolumeStore,
    tuner: &crate::runtime::postgres::tuner::Tuner,
    app: &AppName,
) -> Result<Option<NonZeroU64>, ActuateError> {
    let lookup = app.clone();
    let cluster = db
        .call(move |db| crate::runtime::postgres::clusters::by_key(db, &lookup))
        .context(ClusterLookupSnafu)?;
    let Some(cluster) = cluster else {
        return Ok(None);
    };
    // spec: PGCL#extensions
    // Two images that set a variable differently are not run together.
    if let Err(conflict) =
        crate::runtime::postgres::extensions::environment(&cluster.extension_images)
    {
        return ClusterExtensionsSnafu {
            message: format!("cluster {} cannot start: {conflict}", cluster.name),
        }
        .fail();
    }
    let path = vol_store.postgres_socket_dir(&cluster.name);
    let prepared = vol_store
        .ensure_postgres_socket_dir(&cluster.name, cluster.uid, cluster.gid)
        .await;
    prepared.context(ClusterSocketDirSnafu { path })?;
    // spec: PGCL#images
    // A base image that runs PostgreSQL as another user than the last takes
    // the data over here, once the cluster's previous container has stopped:
    // the cluster's definition replaces rather than rolls.
    #[cfg(unix)]
    vol_store
        .ensure_postgres_data_given_to(&cluster.name, cluster.uid, cluster.gid)
        .await
        .context(ClusterDataOwnerSnafu)?;
    // spec: PGCL#settings
    // The configuration file is the cluster's to read when it starts, and on
    // the host it does not outlive a restart any more than the socket does.
    match tuner.prepare(db, vol_store, &cluster.name).await {
        Ok(shared_memory) => Ok(Some(shared_memory)),
        Err(message) => ClusterSettingsSnafu { message }.fail(),
    }
}

/// Resolve the external-volume mappings for an app into concrete
/// `ResolvedExternalMount` entries keyed by the BSL external-volume name.
///
/// Shared with the shell session path so an operator-opened shell mounts the
/// same bind sources the reconciler would use for a Job or Deployment.
// spec: ACN#shells
pub fn resolve_external_volumes(
    db: &DbHandle,
    vol_store: &VolumeStore,
    app: &AppName,
) -> HashMap<ExternalVolumeName, crate::system::types::ResolvedExternalMount> {
    try_resolve_external_volumes(db, vol_store, app).unwrap_or_else(|e| {
        tracing::warn!(app = %app, error = %e, "failed to load external volume mappings");
        HashMap::new()
    })
}

/// As [`resolve_external_volumes`], but a failed read is an error rather than
/// an app with no mappings.
// spec: VOL#external-volumes
pub fn try_resolve_external_volumes(
    db: &DbHandle,
    vol_store: &VolumeStore,
    app: &AppName,
) -> rusqlite::Result<HashMap<ExternalVolumeName, crate::system::types::ResolvedExternalMount>> {
    use crate::system::types::{MountSource, ResolvedExternalMount};

    let app_owned = app.clone();
    let (mappings, site_vols, cluster) = db.call(move |db| {
        let mappings = external_volume_mappings::list_for_app(db, &app_owned)?;
        let site_vols = site_volumes::list(db)?;
        let cluster = crate::runtime::postgres::clusters::by_key(db, &app_owned)?;
        Ok::<_, rusqlite::Error>((mappings, site_vols, cluster))
    })?;

    let mut resolved = HashMap::new();
    // spec: PGCL#clusters
    // spec: PGCL#reaching-a-cluster
    // A cluster's data and socket directory are bound by the runtime from the
    // cluster's record. No operator mapping can name a cluster's key.
    if let Some(cluster) = &cluster {
        use crate::runtime::postgres::paths;
        let data = vol_store.path(&paths::data_volume(&cluster.name));
        let socket = vol_store.postgres_socket_dir(&cluster.name);
        // spec: PGCL#settings
        // The configuration directory is the runtime's alone to write.
        let conf = vol_store.postgres_conf_dir(&cluster.name);
        for (volume, path, read_only) in [
            (paths::DATA_VOLUME, data, false),
            (paths::SOCKET_VOLUME, socket, false),
            (paths::CONF_VOLUME, conf, true),
        ] {
            resolved.insert(
                ExternalVolumeName::new_unchecked(volume),
                ResolvedExternalMount {
                    source: MountSource::Bind(path),
                    read_only,
                },
            );
        }
        // spec: PGCL#extensions
        for (index, image) in cluster.extension_images.iter().enumerate() {
            resolved.insert(
                ExternalVolumeName::new_unchecked(
                    crate::runtime::postgres::extensions::volume_name(index),
                ),
                ResolvedExternalMount {
                    source: MountSource::Image(image.image.clone()),
                    read_only: true,
                },
            );
        }
    }
    for mapping in mappings {
        let mount = match &mapping.target {
            VolumeRef::Site { name } => {
                let site_vol = site_vols.iter().find(|s| s.name == *name);
                match site_vol {
                    Some(sv) => {
                        let path = match &sv.kind {
                            site_volumes::SiteVolumeKind::Managed => {
                                vol_store.site_path(sv.name.as_str())
                            }
                            site_volumes::SiteVolumeKind::Bind { host_path } => {
                                std::path::PathBuf::from(host_path)
                            }
                            site_volumes::SiteVolumeKind::Snapshot { .. } => {
                                vol_store.site_path(sv.name.as_str())
                            }
                        };
                        // spec: SITE#site-volume-snapshots
                        // Snapshot volumes are inherently read-only at the filesystem level.
                        let effective_read_only = mapping.read_only || sv.is_read_only();
                        ResolvedExternalMount {
                            source: MountSource::Bind(path),
                            read_only: effective_read_only,
                        }
                    }
                    None => {
                        tracing::warn!(
                            app = %app,
                            external = %mapping.external_name,
                            target = %name,
                            "site volume not found for external volume mapping"
                        );
                        continue;
                    }
                }
            }
            VolumeRef::App {
                app: target_app,
                volume,
            } => {
                let vol_name = VolumeName::for_app(target_app.as_str(), volume.as_str());
                let path = vol_store.path(&vol_name);
                ResolvedExternalMount {
                    source: MountSource::Bind(path),
                    read_only: mapping.read_only,
                }
            }
        };
        resolved.insert(mapping.external_name, mount);
    }
    Ok(resolved)
}

/// The names of the Postgres databases `pod` mounts, each once, in order.
// spec: PGDB#mounting
fn postgres_mount_names(pod: &crate::defs::pod::PodDef) -> Vec<String> {
    let names: std::collections::BTreeSet<String> = pod
        .postgres_mounts
        .iter()
        .map(|mount| mount.database.as_str().to_owned())
        .collect();
    names.into_iter().collect()
}

impl Actuator {
    /// Hold every Postgres database `instance` mounts against a change of its
    /// mapping, and refuse to start while one of them is not mapped or not
    /// ready.
    ///
    /// The guards are taken before the check and returned for the caller to
    /// hold until the start is done, so that an unmapping, which checks that
    /// no instance is running and changes the mapping in one step, cannot slip
    /// between them.
    // spec: PGDB#mounting
    // spec: PGDA#mappings
    // spec: FLT#workload-faults
    async fn hold_postgres_databases(
        &self,
        instance: &ResourceInstance,
        databases: &[String],
    ) -> Result<Vec<tokio::sync::OwnedRwLockReadGuard<()>>, ActuateError> {
        let mut guards = Vec::with_capacity(databases.len());
        for name in databases {
            guards.push(
                self.driver
                    .postgres_databases
                    .hold_for_start(&instance.app, name)
                    .await,
            );
            let (app, database) = (instance.app.clone(), name.clone());
            let mapping = self
                .db
                .call(move |db| crate::runtime::postgres::mappings::get(db, &app, &database))
                .map_err(|e| {
                    PostgresMappingReadSnafu {
                        name: name.clone(),
                        message: e.to_string(),
                    }
                    .build()
                })?;
            let standing = if mapping.is_none() {
                Some("is not mapped".to_owned())
            } else {
                use crate::runtime::postgres::readiness::Standing;
                match self.driver.postgres_databases.standing(&instance.app, name) {
                    Some(Standing::Ready) => None,
                    Some(Standing::NotReady(reason)) => Some(format!("is not ready: {reason}")),
                    None => Some("is not ready: it has not been checked yet".to_owned()),
                }
            };
            if let Some(standing) = standing {
                tracing::warn!(
                    app = %instance.app,
                    instance = %instance.display_name,
                    database = %name,
                    %standing,
                    "Postgres database unavailable, blocking start"
                );
                return Err(PostgresDatabaseUnavailableSnafu {
                    name: name.clone(),
                    standing,
                }
                .build());
            }
        }
        Ok(guards)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POSTGRES_IMAGE: &str = "ghcr.io/cloudnative-pg/postgresql:18.1-minimal-trixie";

    /// A harness holding the cluster `main`, an actuator over its backends,
    /// and the cluster's socket directory.
    fn clustered() -> (
        crate::oi::test_support::TestOi,
        Actuator,
        std::path::PathBuf,
    ) {
        let oi = crate::oi::test_support::TestOi::new();
        oi.call(
            "/postgres/clusters/create",
            serde_json::json!({ "name": "main", "base_image": POSTGRES_IMAGE }),
        )
        .expect("the cluster is created");
        let actuator = Actuator::new(
            Arc::clone(&oi.state.driver),
            oi.state.node_prefix,
            Arc::new(crate::runtime::registry::DbInstanceRegistry::new(
                oi.state.db.clone(),
            )),
            Vec::new(),
            oi.state.db.clone(),
            oi.state.event_tx.clone(),
        );
        let name = seedling_protocol::names::PostgresClusterName::new("main").unwrap();
        let socket = oi.state.driver.volume_store.postgres_socket_dir(&name);
        (oi, actuator, socket)
    }

    /// Start a workload of the cluster's app, as the reconciler does each
    /// pass once the cluster is recorded.
    fn start_a_cluster_workload(
        oi: &crate::oi::test_support::TestOi,
        actuator: &Actuator,
    ) -> Result<Option<String>, ActuateError> {
        let job = crate::defs::job::Job {
            name: Arc::new("probe".to_owned()),
            def: Default::default(),
            frozen: false,
            anon_id: None,
        };
        job.def.lock().pod.lock().container.lock().image = Some(POSTGRES_IMAGE.to_owned());
        let key = seedling_protocol::names::PostgresClusterName::new("main")
            .unwrap()
            .key();
        let instance = ResourceInstance::new_singleton(key, ResourceKind::Job, "probe");
        oi.block_on(async {
            oi.state
                .container_runtime
                .pull_image(POSTGRES_IMAGE)
                .await
                .unwrap();
            actuator
                .start(
                    &instance,
                    &Resource::Job(job),
                    AppPriority::default(),
                    &GateKeyDigests::default(),
                )
                .await
        })
    }

    /// A cluster whose extension images set a variable to different values
    /// does not start, and the refusal names the variable and both images.
    // spec: PGCL#extensions
    #[test]
    fn a_cluster_whose_extension_images_conflict_is_not_started() {
        use crate::runtime::postgres::clusters::{self, RunningImage};

        let (oi, actuator, _socket) = clustered();
        let image = |name: &str, value: &str| RunningImage {
            name: name.to_owned(),
            image: format!("ghcr.io/example/{name}:1"),
            supplies: vec![name.to_owned()],
            library_dirs: Vec::new(),
            env: std::collections::BTreeMap::from([("GDAL_DATA".to_owned(), value.to_owned())]),
        };
        oi.state.db.call(move |db| {
            clusters::set_extension_images(
                db,
                &"main".parse().unwrap(),
                &[image("alpha", "/one"), image("beta", "/two")],
            )
            .unwrap()
        });

        let err = start_a_cluster_workload(&oi, &actuator).expect_err("the start is refused");

        let message = err.to_string();
        assert!(
            matches!(err, ActuateError::ClusterExtensions { .. }),
            "{message}"
        );
        for needle in ["GDAL_DATA", "alpha", "beta"] {
            assert!(message.contains(needle), "{message}");
        }
    }

    /// A pod mounting a Postgres database that no mapping places on a
    /// cluster is not started, and the refusal names the database.
    // spec: PGDB#mounting
    #[test]
    fn a_pod_mounting_an_unmapped_postgres_database_is_not_started() {
        let oi = crate::oi::test_support::TestOi::new();
        let actuator = Actuator::new(
            Arc::clone(&oi.state.driver),
            oi.state.node_prefix,
            Arc::new(crate::runtime::registry::DbInstanceRegistry::new(
                oi.state.db.clone(),
            )),
            Vec::new(),
            oi.state.db.clone(),
            oi.state.event_tx.clone(),
        );
        let job = crate::defs::job::Job {
            name: Arc::new("migrate".to_owned()),
            def: Default::default(),
            frozen: false,
            anon_id: None,
        };
        {
            let def = job.def.lock();
            let mut pod = def.pod.lock();
            pod.container.lock().image = Some(POSTGRES_IMAGE.to_owned());
            let db = crate::defs::postgres::PostgresDatabase::new(
                crate::defs::resource::ResourceName::new("orders".into()),
            );
            pod.postgres_mounts
                .push(crate::defs::postgres::PostgresMount::from(&db));
        }
        let instance = ResourceInstance::new_singleton(
            AppName::new("shop").unwrap(),
            ResourceKind::Job,
            "migrate",
        );
        let err = oi
            .block_on(async {
                actuator
                    .start(
                        &instance,
                        &Resource::Job(job),
                        AppPriority::default(),
                        &GateKeyDigests::default(),
                    )
                    .await
            })
            .expect_err("the start is withheld");
        assert!(
            matches!(&err, ActuateError::PostgresDatabaseUnavailable { name, standing, .. } if name == "orders" && standing == "is not mapped"),
            "{err}"
        );
    }

    /// The socket directory does not outlive a host restart, and the mount
    /// does not make it: the start after one must put it back, as the
    /// cluster's own, rather than leaving the container runtime to make it as
    /// root under the mount.
    // spec: PGCL#reaching-a-cluster
    #[cfg(unix)]
    #[test]
    fn a_start_puts_back_a_socket_directory_that_is_gone() {
        use std::os::unix::fs::PermissionsExt;

        let (oi, actuator, socket) = clustered();
        // As a host restart does, with nothing told about it.
        std::fs::remove_dir_all(&socket).unwrap();

        start_a_cluster_workload(&oi, &actuator).expect("the workload starts");

        let meta = std::fs::metadata(&socket).expect("the socket directory stands again");
        assert!(meta.is_dir());
        // The stub volume storage gives a directory away by its mode alone,
        // so the ownership the host would also set is not observable here.
        assert_eq!(
            meta.permissions().mode() & 0o7777,
            0o700,
            "the socket directory is open to the cluster's user alone"
        );
    }

    /// The cluster's socket directory belongs to an ID a host account can
    /// share, so the root holding it is what keeps that account from the
    /// socket the superuser is trusted over: a start closes it again where
    /// it has been opened up.
    // spec: PGCL#reaching-a-cluster
    #[cfg(unix)]
    #[test]
    fn a_start_closes_the_socket_root_to_everyone_but_the_daemon() {
        use std::os::unix::fs::PermissionsExt;

        let (oi, actuator, socket) = clustered();
        let root = socket.parent().unwrap().to_path_buf();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

        start_a_cluster_workload(&oi, &actuator).expect("the workload starts");

        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o7777,
            0o700,
            "the socket root is open to the daemon alone"
        );
    }

    /// A socket directory that could not be prepared leaves the cluster
    /// unreachable, so the start says so rather than running a container on
    /// whatever stands at the path.
    // spec: PGCL#reaching-a-cluster
    #[test]
    fn a_socket_directory_that_cannot_be_prepared_fails_the_start() {
        let (oi, actuator, socket) = clustered();
        std::fs::remove_dir_all(&socket).unwrap();
        // Storage the runtime did not make, which it may not hand to anybody.
        std::fs::write(&socket, b"not the cluster's").unwrap();

        let err = start_a_cluster_workload(&oi, &actuator).expect_err("the start fails");

        assert!(
            matches!(err, ActuateError::ClusterSocketDir { .. }),
            "the failure to prepare the socket directory was reported as {err}"
        );
    }

    fn declared(files: Vec<(String, bytes::Bytes)>) -> DeclaredWrites {
        DeclaredWrites {
            owner: VolumeOwner::default(),
            files,
        }
    }

    fn store() -> (tempfile::TempDir, VolumeStore) {
        let data = tempfile::tempdir().unwrap();
        let store = VolumeStore::new(
            data.path(),
            std::sync::Arc::new(crate::system::stub::StubVolumeStorage::default()),
        )
        .unwrap();
        (data, store)
    }

    // spec: ACTU#failures-to-start
    #[test]
    fn only_an_unreadable_user_database_is_a_facility_failure() {
        use crate::runtime::id_ranges::RangeError;

        let failure = |source| IdRangeSnafu.into_error(source);
        assert!(failure(RangeError::Undetermined("unreadable".to_owned())).is_facility_failure());
        assert!(!failure(RangeError::Exhausted).is_facility_failure());
        assert!(
            !failure(RangeError::Publish {
                name: "seedling-pod".to_owned(),
                source: std::io::Error::other("refused"),
            })
            .is_facility_failure()
        );
    }

    // spec: ACTU#volume-creation-and-seeding
    #[tokio::test]
    async fn creating_a_named_volume_seeds_it_in_the_same_step() {
        let (_data, store) = store();
        let name = VolumeName::for_app("app", "data");
        let writes = declared(vec![(
            "conf/app.toml".to_owned(),
            bytes::Bytes::from("port = 80"),
        )]);

        assert!(ensure_named_volume(&store, &name, &writes).await.unwrap());

        let seeded = store.path(&name).join("conf/app.toml");
        assert_eq!(std::fs::read_to_string(seeded).unwrap(), "port = 80");
    }

    /// Whichever phase reaches the volume second must leave its contents
    /// alone: the declared writes seed the volume, they do not own it.
    // spec: ACTU#volume-creation-and-seeding
    #[tokio::test]
    async fn a_volume_that_is_already_there_is_not_seeded_again() {
        let (_data, store) = store();
        let name = VolumeName::for_app("app", "data");
        let writes = declared(vec![(
            "conf/app.toml".to_owned(),
            bytes::Bytes::from("port = 80"),
        )]);

        ensure_named_volume(&store, &name, &writes).await.unwrap();
        let seeded = store.path(&name).join("conf/app.toml");
        std::fs::write(&seeded, "port = 8080").unwrap();

        assert!(!ensure_named_volume(&store, &name, &writes).await.unwrap());

        assert_eq!(
            std::fs::read_to_string(&seeded).unwrap(),
            "port = 8080",
            "the app owns the volume's contents once it has them"
        );
    }

    /// A volume only ever receives its writes at creation, so storage left
    /// behind by a failed seed would stay unseeded for good.
    // spec: ACTU#volume-creation-and-seeding
    #[tokio::test]
    async fn a_failed_write_takes_the_storage_it_created_back_out() {
        let (_data, store) = store();
        let name = VolumeName::for_app("app", "data");
        let writes = declared(vec![
            ("conf/app.toml".to_owned(), bytes::Bytes::from("port = 80")),
            ("../escape".to_owned(), bytes::Bytes::from("elsewhere")),
        ]);

        let err = ensure_named_volume(&store, &name, &writes)
            .await
            .unwrap_err();

        assert!(
            matches!(err, ActuateError::VolumePathEscape { .. }),
            "{err}"
        );
        assert!(
            !store.exists(&name),
            "the next attempt must create and seed afresh"
        );
    }

    /// Both phases can find the volume absent at once. The one whose create
    /// did not take effect owes the volume nothing — it must not report the
    /// name as an error, and above all must not take the winner's storage
    /// back out on a write it was never responsible for.
    // spec: ACTU#volume-creation-and-seeding
    #[tokio::test]
    async fn losing_the_race_to_create_is_not_a_failure_and_undoes_nothing() {
        let (_data, store) = store();
        let name = VolumeName::for_app("app", "data");

        assert!(store.create(&name).await.unwrap(), "the winner creates it");
        let seeded = store.path(&name).join("conf/app.toml");
        std::fs::create_dir_all(seeded.parent().unwrap()).unwrap();
        std::fs::write(&seeded, "port = 80").unwrap();

        let writes = declared(vec![(
            "../escape".to_owned(),
            bytes::Bytes::from("elsewhere"),
        )]);
        assert!(
            !ensure_named_volume(&store, &name, &writes).await.unwrap(),
            "the loser reports that it did not create the volume"
        );

        assert!(store.exists(&name));
        assert_eq!(std::fs::read_to_string(&seeded).unwrap(), "port = 80");
    }

    /// `create` is the decision about who owns seeding, so it has to answer
    /// that question rather than fail on a name already in use.
    // spec: ACTU#volume-creation-and-seeding
    #[tokio::test]
    async fn creating_a_volume_that_is_already_there_reports_no_creation() {
        let (_data, store) = store();
        let name = VolumeName::for_app("app", "data");

        assert!(store.create(&name).await.unwrap());
        assert!(!store.create(&name).await.unwrap());
    }

    /// A call that finds the volume while another is creating it must not
    /// hand it on half seeded, and must seed it itself if the other call's
    /// step failed and took the storage back out.
    // spec: ACTU#volume-creation-and-seeding
    #[tokio::test]
    async fn a_call_that_finds_a_named_volume_being_created_waits_for_that_step() {
        let (_data, store) = store();
        let name = VolumeName::for_app("app", "data");
        let writes = declared(vec![(
            "conf/app.toml".to_owned(),
            bytes::Bytes::from("port = 80"),
        )]);

        let creating = store.hold_creation(&store.path(&name)).await;
        let waiting = ensure_named_volume(&store, &name, &writes);
        tokio::pin!(waiting);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut waiting)
                .await
                .is_err(),
            "the call waits while another holds the volume's creation"
        );

        // The other call's step ended without leaving the volume behind.
        drop(creating);
        assert!(waiting.await.unwrap(), "so this call creates it");
        let seeded = store.path(&name).join("conf/app.toml");
        assert_eq!(std::fs::read_to_string(seeded).unwrap(), "port = 80");
    }

    // spec: ACTU#volume-creation-and-seeding
    #[tokio::test]
    async fn a_call_that_finds_a_tmpfs_directory_being_created_waits_for_that_step() {
        let (data, store) = store();
        let dir = data.path().join("tmpfs").join("app-volume-scratch");
        let writes = declared(vec![("note".to_owned(), bytes::Bytes::from("seed"))]);

        let creating = store.hold_creation(&dir).await;
        std::fs::create_dir_all(&dir).unwrap();
        let waiting = ensure_tmpfs_volume_dir(&store, &dir, &writes);
        tokio::pin!(waiting);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut waiting)
                .await
                .is_err(),
            "the call waits while another holds the directory's creation"
        );

        // The other call seeds the directory it created, then lets go.
        std::fs::write(dir.join("note"), "seed").unwrap();
        drop(creating);
        waiting.await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("note")).unwrap(), "seed");
    }

    // spec: ACTU#volume-creation-and-seeding
    #[tokio::test]
    async fn a_tmpfs_directory_is_seeded_only_by_the_call_that_creates_it() {
        let (data, store) = store();
        let dir = data.path().join("tmpfs").join("app-volume-scratch");
        let writes = declared(vec![("note".to_owned(), bytes::Bytes::from("seed"))]);

        ensure_tmpfs_volume_dir(&store, &dir, &writes)
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("note")).unwrap(), "seed");

        std::fs::write(dir.join("note"), "the app's own").unwrap();
        ensure_tmpfs_volume_dir(&store, &dir, &writes)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("note")).unwrap(),
            "the app's own"
        );
    }

    fn store_with_stub() -> (
        tempfile::TempDir,
        VolumeStore,
        std::sync::Arc<crate::system::stub::StubVolumeStorage>,
    ) {
        let data = tempfile::tempdir().unwrap();
        let stub = std::sync::Arc::new(crate::system::stub::StubVolumeStorage::default());
        let store = VolumeStore::new(data.path(), stub.clone()).unwrap();
        (data, store, stub)
    }

    const OWNER: VolumeOwner = VolumeOwner {
        uid: 10001,
        gid: 20,
    };

    fn owned(files: Vec<(String, bytes::Bytes)>) -> DeclaredWrites {
        DeclaredWrites {
            owner: OWNER,
            files,
        }
    }

    // spec: ACTU#volume-ownership
    // spec: VOL#ownership
    #[tokio::test]
    async fn a_named_volume_is_created_with_its_owner_throughout() {
        let (_data, store, stub) = store_with_stub();
        let name = VolumeName::for_app("app", "data");
        let writes = owned(vec![(
            "conf/app.toml".to_owned(),
            bytes::Bytes::from("port = 80"),
        )]);

        assert!(ensure_named_volume(&store, &name, &writes).await.unwrap());

        let root = store.path(&name);
        assert_eq!(stub.owner(&root), Some(OWNER));
        assert_eq!(stub.owner(&root.join("conf")), Some(OWNER));
        assert_eq!(stub.owner(&root.join("conf/app.toml")), Some(OWNER));
    }

    // spec: ACTU#volume-ownership
    #[tokio::test]
    async fn a_named_volume_without_writes_still_gets_its_owner() {
        let (_data, store, stub) = store_with_stub();
        let name = VolumeName::for_app("app", "data");

        assert!(
            ensure_named_volume(&store, &name, &owned(Vec::new()))
                .await
                .unwrap()
        );

        assert_eq!(stub.owner(&store.path(&name)), Some(OWNER));
    }

    // spec: ACTU#volume-ownership
    #[tokio::test]
    async fn a_non_tmpfs_volume_keeps_the_owner_it_was_created_with() {
        let (_data, store, stub) = store_with_stub();
        let name = VolumeName::for_app("app", "data");
        ensure_named_volume(&store, &name, &owned(Vec::new()))
            .await
            .unwrap();

        let changed = DeclaredWrites {
            owner: VolumeOwner { uid: 1, gid: 1 },
            files: Vec::new(),
        };
        assert!(!ensure_named_volume(&store, &name, &changed).await.unwrap());

        assert_eq!(stub.owner(&store.path(&name)), Some(OWNER));
    }

    // spec: ACTU#volume-ownership
    #[tokio::test]
    async fn an_anonymous_tmpfs_directory_is_created_with_its_owner_throughout() {
        let (data, store, stub) = store_with_stub();
        let dir = data.path().join("tmpfs").join("anon-scratch");
        let writes = owned(vec![("a/note".to_owned(), bytes::Bytes::from("seed"))]);

        ensure_tmpfs_volume_dir(&store, &dir, &writes)
            .await
            .unwrap();

        assert_eq!(stub.owner(&dir), Some(OWNER));
        assert_eq!(stub.owner(&dir.join("a")), Some(OWNER));
        assert_eq!(stub.owner(&dir.join("a/note")), Some(OWNER));
    }

    // spec: RT#volume-writes
    #[tokio::test]
    async fn a_runtime_write_gives_the_owner_to_a_file_it_overwrites() {
        let (data, store, stub) = store_with_stub();
        let root = data.path().join("vol");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("f"), "the app's").unwrap();

        safe_volume_write(&store, &root, "f", b"written", OWNER)
            .await
            .unwrap();

        assert_eq!(stub.owner(&root.join("f")), Some(OWNER));
    }
}
