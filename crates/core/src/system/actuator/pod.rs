use ipnet::Ipv6Net;
use snafu::ResultExt;

use crate::{
    defs::{
        container::VolumeMount, enums::OnExit, resource::ResourceKind, service::ServicePort,
        volume::VolumeDef,
    },
    runtime::{
        anonymous_volumes::{self, AnonymousVolume},
        db::DbHandle,
        identity::{InstanceId, ResourceInstance, VolumeName},
        registry::RegistryError,
    },
    system::{
        System, pod_bridge_name,
        priority::{UnitStanding, WorkloadStanding},
        startup_cleanup,
        tmpfs_writes::Standing,
        translate::container::podman_args,
        types::{
            ActiveState, ContainerSpec, MountSource, TransientRestart, TransientUnitSpec, UnitState,
        },
        volume_store::Mappability,
    },
};

use super::{
    ActuateError, Actuator, AnonymousVolumeRecordSnafu, ContainerSnafu, ImageIdUnmappedSnafu,
    ProcessSnafu, RegistrySnafu, UnfitPodNetworkSnafu, VolumeMappabilityUndeterminedSnafu,
    VolumeNotMappableSnafu,
};

pub(crate) fn pod_network_name(instance: &ResourceInstance) -> String {
    pod_network_name_of(&instance.display_name)
}

/// The name of the pod network of the instance displayed as `display_name`.
pub(crate) fn pod_network_name_of(display_name: &str) -> String {
    format!("seedling-{display_name}")
}

// spec: LINUX#supervised-units
pub(crate) fn unit_name(instance: &ResourceInstance) -> String {
    unit_name_of(&instance.display_name)
}

/// The name of the unit of the instance displayed as `display_name`.
// spec: LINUX#supervised-units
pub(crate) fn unit_name_of(display_name: &str) -> String {
    format!("seedling-{display_name}.service")
}

pub(super) fn map_on_exit(on_exit: OnExit) -> TransientRestart {
    match on_exit {
        OnExit::Restart => TransientRestart::Always,
        OnExit::Terminate => TransientRestart::No,
        OnExit::RestartOnFailure => TransientRestart::OnFailure,
    }
}

/// Collect the anonymous volume (name, def) pairs for a pod instance.
/// These are volumes declared in the BSL without a name that need to be
/// created and seeded before the container starts.
pub(crate) struct ContainerVolume {
    /// Podman volume name. For named bind-mounted volumes this equals
    /// `bind_name.as_str()`; for anonymous / podman-managed volumes it is the
    /// raw anon id or other podman-level name.
    pub(super) name: String,
    /// The canonical `VolumeName` when this is a named app volume bind-mounted
    /// through the `VolumeStore`. `None` for anonymous / podman-managed
    /// volumes.
    pub(super) bind_name: Option<VolumeName>,
    pub(super) def: VolumeDef,
    /// Whether to remove this volume when the container stops.
    /// True for anonymous volumes (ephemeral per-container), false for named
    /// volumes (static reconciler-managed or dynamic user-named).
    pub(super) remove_on_stop: bool,
    /// Host path for bind-mounted volumes (named non-tmpfs volumes managed
    /// by the VolumeStore). None for podman-managed volumes.
    pub(super) host_path: Option<std::path::PathBuf>,
}

impl ContainerVolume {
    /// Where the volume's storage is, for an anonymous volume.
    fn anonymous(&self) -> Option<AnonymousVolume> {
        self.remove_on_stop.then(|| AnonymousVolume {
            name: self.name.clone(),
            tmpfs: self.def.tmpfs,
        })
    }
}

/// The anonymous volumes among `volumes`.
pub(super) fn anonymous_volumes(volumes: &[ContainerVolume]) -> Vec<AnonymousVolume> {
    volumes
        .iter()
        .filter_map(ContainerVolume::anonymous)
        .collect()
}

/// Host path under which tmpfs volumes are bind-mounted. /run is tmpfs-backed
/// on systemd hosts, so volumes here satisfy the BSL spec's "RAM-based
/// filesystem" semantic without seedling having to mount its own tmpfs.
// spec: ACTU#volume-storage
pub const TMPFS_VOLUMES_DIR: &str = "/run/seedling/tmpfs-volumes";

/// Collect all volumes declared in the pod's container mounts.
///
/// Anonymous volumes (`v.name.is_none()`) get a deterministic podman name
/// derived from the instance and mount path; they are marked for removal when
/// the container stops. Named volumes use the app-prefixed BSL name and
/// persist after the container stops.
pub(super) fn collect_container_volumes(
    pod_def: &crate::defs::pod::PodDef,
    instance: &ResourceInstance,
    roots: crate::system::translate::container::VolumeRoots<'_>,
) -> Vec<ContainerVolume> {
    pod_def
        .container
        .lock()
        .volume_mounts
        .values()
        .filter_map(|vm| match vm {
            VolumeMount::Volume(v) => {
                let tmpfs = v.def.lock().tmpfs;
                let (name, bind_name, remove_on_stop, host_path) = match &v.name {
                    None => {
                        let vol_name = v
                            .anon_id
                            .clone()
                            .expect("anonymous volume must have an anon_id");
                        // spec: ACTU#volume-storage
                        // Anonymous tmpfs volumes get a host bind path under
                        // /run so that `volume.write` declarations actually
                        // propagate into the container — podman's own tmpfs
                        // volume driver creates a fresh tmpfs at every mount,
                        // wiping any data we'd written to its host _data path.
                        let host_path = if tmpfs {
                            Some(roots.tmpfs.join(&vol_name))
                        } else {
                            None
                        };
                        (vol_name, None, true, host_path)
                    }
                    Some(n) => {
                        let vol_name = VolumeName::for_app(instance.app.as_str(), n.as_str());
                        let host_path = if tmpfs {
                            // spec: ACTU#volume-storage
                            Some(roots.tmpfs.join(vol_name.as_str()))
                        } else {
                            roots.named.map(|dir| dir.join(vol_name.as_str()))
                        };
                        (
                            vol_name.as_str().to_owned(),
                            Some(vol_name),
                            false,
                            host_path,
                        )
                    }
                };
                Some(ContainerVolume {
                    name,
                    bind_name,
                    def: v.def.lock().clone(),
                    remove_on_stop,
                    host_path,
                })
            }
            _ => None,
        })
        .collect()
}

/// Materialise the volumes a pod's container mounts, before it starts.
///
/// The exists-then-create pattern here has an inherent TOCTOU gap. It is
/// benign for the anonymous volumes the container runtime manages, since the
/// reconciler is the only actor creating those. It is *not* benign for named
/// volumes: this phase and the volumes phase run concurrently and both reach
/// them, which is why creating one goes through `ensure_named_volume` rather
/// than being open-coded here. Losing that race once meant losing the
/// volume's declared writes for good.
async fn ensure_volumes(driver: &System, volumes: &[ContainerVolume]) -> Result<(), ActuateError> {
    for vol in volumes {
        if let Some(host_path) = &vol.host_path {
            if vol.def.tmpfs {
                // spec: ACTU#volume-storage
                // Tmpfs volumes are bind-mounted from a tmpfs-backed host
                // path under /run/seedling/tmpfs-volumes. The directory is
                // gone after a host restart, and an anonymous one after the
                // instance that used it stopped; whichever start finds it
                // absent creates and seeds it.
                if vol.bind_name.is_some() {
                    super::ensure_named_tmpfs_volume_dir(driver, host_path, &vol.def.declared())
                        .await?;
                    // spec: ACTU#ordering-and-workloads
                    let target = driver.tmpfs.target(&vol.name);
                    let standing = crate::system::tmpfs_writes::standing(
                        host_path,
                        target.as_ref().map(|t| t.writes.set_digest()),
                    )
                    .await;
                    let why = match standing {
                        Standing::InLine => None,
                        Standing::NotInLine => {
                            Some("its record names other writes, or none".to_owned())
                        }
                        Standing::Absent => Some("its directory is gone".to_owned()),
                        Standing::Unknown(why) => Some(why),
                    };
                    if let Some(why) = why {
                        return super::TmpfsVolumeNotInLineSnafu {
                            name: vol.name.clone(),
                            why,
                        }
                        .fail();
                    }
                } else {
                    super::ensure_tmpfs_volume_dir(
                        &driver.volume_store,
                        host_path,
                        &vol.def.declared(),
                    )
                    .await?;
                }
            } else {
                // spec: ACTU#volume-storage
                // spec: ACTU#volume-creation-and-seeding
                // Named non-tmpfs volume managed by VolumeStore. This phase
                // runs alongside the volumes phase, so it may well be the one
                // that finds the volume absent — in which case it owes the
                // volume its declared writes, which only ever land at
                // creation.
                let bind_name = vol
                    .bind_name
                    .as_ref()
                    .expect("named bind volume must carry a VolumeName");
                super::ensure_named_volume(&driver.volume_store, bind_name, &vol.def.declared())
                    .await?;
            }
        } else {
            ensure_anonymous_volume(driver, vol).await?;
        }
    }
    Ok(())
}

/// Create an anonymous container-runtime volume if it is absent, and seed it
/// with its declared writes when this call created it.
///
/// A volume already present was seeded by whoever created it, and holds what
/// the containers sharing it wrote since. A seed that fails takes the volume
/// back out, so the next attempt creates and seeds it afresh rather than
/// finding it present and never seeding it.
// spec: ACTU#deployment-and-job-instances
// spec: ACTU#volume-creation-and-seeding
async fn ensure_anonymous_volume(
    driver: &System,
    vol: &ContainerVolume,
) -> Result<(), ActuateError> {
    if driver
        .container
        .volume_exists(&vol.name)
        .await
        .context(ContainerSnafu)?
    {
        return Ok(());
    }
    driver
        .container
        // spec: ACTU#volume-ownership — owned at creation, so the container
        // runtime does not re-own it to the first container's user.
        .create_volume(&vol.name, false, Some(vol.def.owner))
        .await
        .context(ContainerSnafu)?;
    let seeded = async {
        let mountpoint = driver
            .container
            .volume_mountpoint(&vol.name)
            .await
            .context(ContainerSnafu)?;
        super::seed(&driver.volume_store, &mountpoint, &vol.def.declared()).await
    }
    .await;
    if seeded.is_err()
        && let Err(cleanup) = driver.container.remove_volume(&vol.name).await
    {
        tracing::error!(
            volume = %vol.name,
            "seeding failed and the volume it created could not be removed, \
             so the volume will stay unseeded: {cleanup}"
        );
    }
    seeded
}

/// Make sure the pod network `net_name` exists on the bridge the runtime names
/// for `net_prefix`, and return the bridge name if the network was created,
/// `None` if it already existed on that bridge and was [fit](crate::system::types::NetworkSummary::unfit)
/// to keep.
///
/// An existing network on any other bridge is one the isolation rules may not
/// match, and one the container runtime isolates from its other networks drops
/// traffic they admit, so either is removed with the containers on it and
/// created again; if it cannot be removed, the start fails rather than putting
/// a pod on it.
///
/// The check-then-create TOCTOU gap is benign because the reconciler is the sole actor managing
/// networks on this node. If concurrent reconciliation is ever introduced, call create
/// unconditionally and treat "already exists" as success.
async fn ensure_network(
    driver: &System,
    net_name: &str,
    net_prefix: Ipv6Net,
) -> Result<Option<String>, ActuateError> {
    let chosen = pod_bridge_name(&net_prefix);
    let existing = driver
        .container
        .list_networks(net_name)
        .await
        .context(ContainerSnafu)?
        .into_iter()
        .find(|n| n.name == net_name);
    if let Some(net) = existing {
        let Some(reason) = net.unfit(Some(&chosen)) else {
            return Ok(None);
        };
        tracing::warn!(
            network = %net_name,
            bridge = %net.bridge_name,
            %reason,
            "pod network is not fit to keep; replacing it"
        );
        if !startup_cleanup::remove_network_with_containers(&*driver.container, net_name).await {
            return UnfitPodNetworkSnafu {
                network: net_name,
                reason,
            }
            .fail();
        }
    }
    Ok(Some(
        driver
            .container
            .create_network(net_name, &chosen, net_prefix, None)
            .await
            .context(ContainerSnafu)?,
    ))
}

impl Actuator {
    /// Resolves `service_mounts` declared on a pod to `(mount_port, service_ip,
    /// service_port)` tuples, computing each service's stable IPv6 address from
    /// the node prefix and the service's persisted instance identity.
    pub(crate) fn resolve_service_mounts(
        &self,
        instance: &ResourceInstance,
        mounts: &[ServicePort],
    ) -> Result<Vec<(u16, std::net::Ipv6Addr, u16)>, RegistryError> {
        mounts
            .iter()
            .map(|sp| {
                let svc_instance = self.registry.get_or_create_singleton(
                    &instance.app,
                    ResourceKind::Service,
                    Some(sp.service.name().as_str()),
                )?;
                let service_ip = self
                    .registry
                    .service_address(&self.node_prefix, &svc_instance)?;
                Ok((sp.port.get(), service_ip, sp.port.get()))
            })
            .collect::<Result<Vec<_>, _>>()
    }

    // spec: ACTU#deployment-and-job-instances
    #[expect(
        clippy::too_many_arguments,
        reason = "single internal helper that fans out the per-instance start; \
                  packing into a config struct would just relocate the parameter list"
    )]
    pub(crate) async fn start_pod_instance(
        &self,
        instance: &ResourceInstance,
        image: &str,
        raw_mounts: &[ServicePort],
        restart: TransientRestart,
        volumes: &[ContainerVolume],
        kill_signal: Option<String>,
        timeout_stop_secs: Option<u32>,
        standing: WorkloadStanding,
        build_spec: impl FnOnce(String, Ipv6Net, &[(u16, std::net::Ipv6Addr, u16)]) -> ContainerSpec,
    ) -> Result<Option<String>, ActuateError> {
        self.ensure_image_available(image).await?;

        // spec: ACTU#deployment-and-job-instances
        // Each anonymous volume is recorded against the instance before its
        // storage exists, so a stop from the instance's recorded identity
        // alone still finds it.
        let anonymous = anonymous_volumes(volumes);
        if !anonymous.is_empty() {
            let recorded = instance.clone();
            self.db
                .call(move |db| anonymous_volumes::record(db, &recorded, &anonymous))
                .context(AnonymousVolumeRecordSnafu)?;
        }

        // Set up volumes and network concurrently — neither depends on the other.
        let net_name = pod_network_name(instance);
        let net_prefix = self.allocate_pod_prefix(instance)?;

        let ((), bridge_name) = tokio::try_join!(
            ensure_volumes(&self.driver, volumes),
            ensure_network(&self.driver, &net_name, net_prefix),
        )?;

        // Handle any pre-existing unit or orphaned container with this name.
        let unit = unit_name(instance);
        if let Some(state) = self
            .driver
            .process
            .unit_state(&unit)
            .await
            .context(ProcessSnafu)?
        {
            match state.active {
                ActiveState::Active | ActiveState::Activating => return Ok(bridge_name),
                _ => {
                    self.driver
                        .process
                        .reset_failed_unit(&unit)
                        .await
                        .context(ProcessSnafu)?;
                }
            }
        }

        // Remove any orphaned container left behind by a previous stop that
        // returned before cleanup finished (e.g. unit was Deactivating).
        // Ignore errors — the container may not exist, which is the common case.
        let _ = self
            .driver
            .container
            .remove_container(&instance.display_name, true)
            .await;

        // Resolve service mounts and build the container's spec.
        let mounts = self
            .resolve_service_mounts(instance, raw_mounts)
            .context(RegistrySnafu)?;
        let mut spec = build_spec(net_name, net_prefix, &mounts);
        check_mounts_mappable(&self.driver, &spec).await?;
        check_image_ids_mapped(&self.driver, &spec).await?;

        // spec: ACTU#user-namespaces
        // Recorded and published before the container is created, and kept
        // across the supervisor's restarts of it, which reuse this argv.
        spec.id_range = Some(self.ensure_id_range(crate::runtime::id_ranges::Holder::pod(
            instance.display_name.clone(),
        ))?);
        let argv = podman_args(&spec);

        let resource_kind_str = instance.kind.type_name();
        let unit_for_breadcrumb = unit.clone();
        self.driver
            .process
            .start_transient(TransientUnitSpec {
                name: unit,
                description: format!("seedling container {}", instance.display_name),
                exec_start: argv,
                restart,
                kill_signal,
                timeout_stop_secs,
                // spec: PRIO#resource-control-groups
                // spec: PRIO#kill-order
                standing: UnitStanding::Workload {
                    app: instance.app.clone(),
                    standing,
                },
                log_extra_fields: crate::system::journal::instance_log_fields(instance),
            })
            .await
            .context(ProcessSnafu)?;

        // Trace which rt.* call produced this systemd unit so the unit's
        // own log starts with a Seedling-side breadcrumb identifying it.
        // Anonymous resources fall back to the resource_kind/display_name
        // since they have no operator-facing BSL name.
        let source_call = match &instance.name {
            Some(name) => format!("rt.start({resource_kind_str}/{name})"),
            None => format!(
                "rt.start(anon-{resource_kind_str}/{})",
                instance.display_name
            ),
        };
        crate::system::breadcrumb::Breadcrumb {
            app: Some(&instance.app),
            kind: crate::system::breadcrumb::BreadcrumbKind::UnitCreate {
                unit: &unit_for_breadcrumb,
                source_call: &source_call,
            },
            script_pos: None,
        }
        .emit();

        Ok(bridge_name)
    }

    /// Create the instance's pod network again where it is missing, on the
    /// prefix recorded for it, for a unit the supervisor is restarting onto
    /// it. Returns the bridge of a network it created.
    // spec: INFRA#pod-networks
    pub(crate) async fn restore_pod_network(
        &self,
        instance: &ResourceInstance,
    ) -> Result<Option<String>, ActuateError> {
        let net_prefix = self.allocate_pod_prefix(instance)?;
        ensure_network(&self.driver, &pod_network_name(instance), net_prefix).await
    }

    // spec: RCN#reconciliation-loop
    /// Whether no unit and no container of the pod instance named
    /// `display_name` is established to remain. A check that fails is not
    /// established gone.
    // spec: ACTU#user-namespaces
    // Only once no unit and no container of the instance is left: a range
    // released while either remained could be handed to another holder with
    // this one's container still mapping it.
    pub(crate) async fn pod_holder_gone(&self, display_name: &str) -> bool {
        let unit_gone = matches!(
            self.driver
                .process
                .unit_state(&unit_name_of(display_name))
                .await,
            Ok(None)
                | Ok(Some(UnitState {
                    active: ActiveState::Inactive | ActiveState::Failed,
                    ..
                }))
        );
        unit_gone && matches!(self.driver.container.inspect(display_name).await, Ok(None))
    }

    /// Stop a pod instance and remove what it was set up with: its unit, its
    /// container, the anonymous volumes created for it, and its network.
    ///
    /// `declared` are the anonymous volumes its definition mounts, if it has
    /// one; those recorded against its identity are removed as well.
    pub(crate) async fn stop_pod_instance(
        &self,
        instance: &ResourceInstance,
        declared: &[AnonymousVolume],
    ) -> Result<(), ActuateError> {
        let unit = unit_name(instance);

        if let Some(state) = self
            .driver
            .process
            .unit_state(&unit)
            .await
            .context(ProcessSnafu)?
        {
            match state.active {
                ActiveState::Active | ActiveState::Activating | ActiveState::Deactivating => {
                    self.driver
                        .process
                        .stop_unit(&unit)
                        .await
                        .context(ProcessSnafu)?;
                }
                ActiveState::Inactive | ActiveState::Failed => {
                    self.driver
                        .process
                        .reset_failed_unit(&unit)
                        .await
                        .context(ProcessSnafu)?;
                }
            }
        }

        // Container may already be gone (podman --rm removes it on exit).
        // Ignore not-found errors so network and volume cleanup always proceeds.
        let _ = self
            .driver
            .container
            .remove_container(&instance.display_name, true)
            .await;

        // spec: ACTU#deployment-and-job-instances
        // Before the network: an instance whose network stands is stopped
        // again, so a removal that fails here is retried rather than left.
        remove_anonymous_volumes(&self.driver, &self.db, instance.id, declared).await?;

        let net_name = pod_network_name(instance);
        if self
            .driver
            .container
            .network_exists(&net_name)
            .await
            .context(ContainerSnafu)?
        {
            self.driver
                .container
                .remove_network(&net_name)
                .await
                .context(ContainerSnafu)?;
        }
        // The network is gone, so its prefix is free for another.
        self.release_pod_prefix(instance);

        if self.pod_holder_gone(&instance.display_name).await {
            match self.release_id_range(crate::runtime::id_ranges::Holder::pod(
                instance.display_name.clone(),
            )) {
                Ok(()) => {}
                // spec: ACTU#user-namespaces
                // The release is recorded and the stop is done: settling
                // removes the publication later, filing
                // `id_ranges_unpublished` while it cannot.
                Err(
                    e @ ActuateError::IdRange {
                        source: crate::runtime::id_ranges::RangeError::Publish { .. },
                        ..
                    },
                ) => {
                    tracing::warn!(instance = %instance.display_name, "the ID range is released, and its publication is left for settling: {e}");
                }
                // spec: ACTU#user-namespaces
                // Everything of the instance is gone, so the stop is done; a
                // range left held is released by the reconciler's sweep of
                // ended holders once the instance is not to run.
                Err(e) => {
                    tracing::warn!(instance = %instance.display_name, "the ID range could not be released, and is left for the sweep of ended holders: {e}");
                }
            }
        }

        Ok(())
    }
}

/// Refuse a container that mounts host storage on a filesystem that cannot be
/// ID-mapped, or whose filesystem cannot be probed.
// spec: ACTU#volume-mounts
pub(crate) async fn check_mounts_mappable(
    driver: &System,
    spec: &ContainerSpec,
) -> Result<(), ActuateError> {
    for mount in &spec.mounts {
        let MountSource::Bind(storage) = &mount.source else {
            continue;
        };
        match driver.volume_store.storage().id_mappable(storage).await {
            Ok(Mappability::Mappable) => {}
            Ok(Mappability::NotMappable { fstype }) => {
                return VolumeNotMappableSnafu {
                    target: mount.target.clone(),
                    storage: storage.clone(),
                    fstype,
                }
                .fail();
            }
            Err(source) => {
                return Err(source).context(VolumeMappabilityUndeterminedSnafu {
                    target: mount.target.clone(),
                    storage: storage.clone(),
                });
            }
        }
    }
    Ok(())
}

/// Refuse a container whose image would run it as a user, group or
/// supplementary group its user namespace does not map.
// spec: ACTU#user-namespaces
pub(crate) async fn check_image_ids_mapped(
    driver: &System,
    spec: &ContainerSpec,
) -> Result<(), ActuateError> {
    match driver.unmapped_image_id(spec).await {
        Some(unmapped) => ImageIdUnmappedSnafu {
            image: spec.image.clone(),
            unmapped,
        }
        .fail(),
        None => Ok(()),
    }
}

/// Remove the storage of every anonymous volume created for the pod instance
/// `instance`: those recorded against it, and `declared`, the ones its
/// definition mounts where it has one. The container using them must already
/// be gone.
///
/// A volume another pod instance is also recorded with is still that
/// instance's, so its storage is left for that instance's own stop. Each
/// record is dropped once its storage is gone, so a removal that fails keeps
/// the record for the next attempt.
// spec: ACTU#deployment-and-job-instances
pub async fn remove_anonymous_volumes(
    driver: &System,
    db: &DbHandle,
    instance: InstanceId,
    declared: &[AnonymousVolume],
) -> Result<(), ActuateError> {
    let mut volumes = db
        .call(move |db| anonymous_volumes::recorded_for(db, instance))
        .context(AnonymousVolumeRecordSnafu)?;
    for volume in declared {
        if !volumes.contains(volume) {
            volumes.push(volume.clone());
        }
    }
    for volume in volumes {
        let shared = {
            let volume = volume.clone();
            db.call(move |db| anonymous_volumes::held_by_another(db, instance, &volume))
                .context(AnonymousVolumeRecordSnafu)?
        };
        if !shared {
            remove_anonymous_storage(driver, &volume).await?;
        }
        let forgotten = volume.clone();
        db.call(move |db| anonymous_volumes::forget(db, instance, &forgotten))
            .context(AnonymousVolumeRecordSnafu)?;
    }
    Ok(())
}

/// Remove one anonymous volume's storage. Storage that is not there is not
/// an error.
async fn remove_anonymous_storage(
    driver: &System,
    volume: &AnonymousVolume,
) -> Result<(), ActuateError> {
    if volume.tmpfs {
        // spec: ACTU#volume-storage
        // Bind-mounted from /run: remove the host directory, and the tmpfs
        // backing under /run is reclaimed with it.
        super::remove_tmpfs_dir(&driver.tmpfs.volume_path(&volume.name)).await
    } else if driver
        .container
        .volume_exists(&volume.name)
        .await
        .context(ContainerSnafu)?
    {
        driver
            .container
            .remove_volume(&volume.name)
            .await
            .context(ContainerSnafu)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn system() -> (tempfile::TempDir, Arc<System>) {
        let data = tempfile::tempdir().unwrap();
        let (system, _) = System::setup_stubbed(
            data.path(),
            Arc::new(crate::system::stub::StubVolumeStorage::default()),
            Arc::new(crate::system::stub::StubJournal),
            Arc::new(crate::runtime::secrets::Cipher::for_tests()),
        )
        .unwrap();
        (data, system)
    }

    fn anonymous(writes: &[(&str, &str)]) -> ContainerVolume {
        ContainerVolume {
            name: "seedling-anon-op-vol-0".to_owned(),
            bind_name: None,
            def: VolumeDef {
                writes: writes
                    .iter()
                    .map(|(p, c)| ((*p).to_owned(), bytes::Bytes::from((*c).to_owned())))
                    .collect(),
                ..Default::default()
            },
            remove_on_stop: true,
            host_path: None,
        }
    }

    // spec: ACTU#volume-creation-and-seeding
    #[tokio::test]
    async fn an_anonymous_volume_is_seeded_by_the_start_that_creates_it_only() {
        let (_data, system) = system();
        let vol = anonymous(&[("note", "seed")]);

        ensure_anonymous_volume(&system, &vol).await.unwrap();
        let note = system
            .container
            .volume_mountpoint(&vol.name)
            .await
            .unwrap()
            .join("note");
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "seed");

        std::fs::write(&note, "a container's own").unwrap();
        ensure_anonymous_volume(&system, &vol).await.unwrap();
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "a container's own");
    }

    // spec: ACTU#volume-ownership
    #[tokio::test]
    async fn an_anonymous_volume_is_created_with_its_owner_throughout() {
        let data = tempfile::tempdir().unwrap();
        let stub = Arc::new(crate::system::stub::StubVolumeStorage::default());
        let (system, _) = System::setup_stubbed(
            data.path(),
            stub.clone(),
            Arc::new(crate::system::stub::StubJournal),
            Arc::new(crate::runtime::secrets::Cipher::for_tests()),
        )
        .unwrap();
        let owner = crate::system::volume_store::VolumeOwner {
            uid: 10001,
            gid: 10001,
        };
        let mut vol = anonymous(&[("a/note", "seed")]);
        vol.def.owner = owner;

        ensure_anonymous_volume(&system, &vol).await.unwrap();

        let root = system.container.volume_mountpoint(&vol.name).await.unwrap();
        assert_eq!(stub.owner(&root), Some(owner));
        assert_eq!(stub.owner(&root.join("a")), Some(owner));
        assert_eq!(stub.owner(&root.join("a/note")), Some(owner));
    }

    fn named_tmpfs(data: &std::path::Path, writes: &[(&str, &str)]) -> ContainerVolume {
        let name = VolumeName::for_app("app", "keys");
        ContainerVolume {
            name: name.as_str().to_owned(),
            host_path: Some(data.join("tmpfs-volumes").join(name.as_str())),
            bind_name: Some(name),
            def: VolumeDef {
                tmpfs: true,
                writes: writes
                    .iter()
                    .map(|(p, c)| ((*p).to_owned(), bytes::Bytes::from((*c).to_owned())))
                    .collect(),
                ..Default::default()
            },
            remove_on_stop: false,
        }
    }

    fn target(system: &System, vol: &ContainerVolume, writes: &[(&str, &str)]) {
        let writes: Vec<_> = writes
            .iter()
            .map(|(p, c)| ((*p).to_owned(), bytes::Bytes::from((*c).to_owned())))
            .collect();
        let writes = crate::system::tmpfs_writes::Writes::new(
            system.tmpfs.cipher(),
            &crate::system::volume_store::DeclaredWrites {
                owner: Default::default(),
                files: writes,
            },
        )
        .unwrap();
        system.tmpfs.set_targets(
            [(
                vol.name.clone(),
                crate::system::tmpfs_writes::Target {
                    writes: Arc::new(writes),
                    sensitive: Default::default(),
                },
            )]
            .into(),
        );
    }

    // spec: ACTU#ordering-and-workloads
    #[tokio::test]
    async fn a_start_waits_while_a_named_tmpfs_volume_is_not_in_line() {
        let (data, system) = system();
        let vol = named_tmpfs(data.path(), &[("/key", "one")]);

        // Created and seeded by the start, but the app's current writes are
        // not known yet.
        let err = ensure_volumes(&system, std::slice::from_ref(&vol))
            .await
            .unwrap_err();
        assert!(
            matches!(err, ActuateError::TmpfsVolumeNotInLine { .. }),
            "{err}"
        );

        target(&system, &vol, &[("/key", "one")]);
        ensure_volumes(&system, std::slice::from_ref(&vol))
            .await
            .unwrap();

        target(&system, &vol, &[("/key", "two")]);
        let err = ensure_volumes(&system, std::slice::from_ref(&vol))
            .await
            .unwrap_err();
        assert!(
            matches!(err, ActuateError::TmpfsVolumeNotInLine { .. }),
            "{err}"
        );
        let key = vol.host_path.as_ref().unwrap().join("key");
        assert_eq!(
            std::fs::read_to_string(key).unwrap(),
            "one",
            "a start does not bring the volume in line itself"
        );
    }

    // spec: ACTU#volume-creation-and-seeding
    #[tokio::test]
    async fn a_failed_seed_takes_the_anonymous_volume_back_out() {
        let (_data, system) = system();
        let vol = anonymous(&[("note", "seed"), ("../escape", "elsewhere")]);

        let err = ensure_anonymous_volume(&system, &vol).await.unwrap_err();
        assert!(
            matches!(err, ActuateError::VolumePathEscape { .. }),
            "{err}"
        );
        assert!(
            !system.container.volume_exists(&vol.name).await.unwrap(),
            "the next start must create and seed afresh"
        );
    }

    async fn bridge_of(system: &System, name: &str) -> Option<String> {
        system
            .container
            .list_networks(name)
            .await
            .unwrap()
            .into_iter()
            .find(|n| n.name == name)
            .map(|n| n.bridge_name)
    }

    // spec: INFRA#forwarding-policy
    #[tokio::test]
    async fn an_existing_pod_network_on_another_bridge_is_replaced() {
        let (_data, system) = system();
        let prefix: Ipv6Net = "fd5e:ed00:0:0401::/64".parse().unwrap();
        system
            .container
            .create_network("seedling-web", "podman3", prefix, None)
            .await
            .unwrap();

        let created = ensure_network(&system, "seedling-web", prefix)
            .await
            .unwrap();

        assert_eq!(created.as_deref(), Some("sdp-0401"));
        assert_eq!(
            bridge_of(&system, "seedling-web").await.as_deref(),
            Some("sdp-0401")
        );
    }

    // spec: INFRA#forwarding-policy
    #[tokio::test]
    async fn an_existing_pod_network_the_container_runtime_isolates_is_replaced() {
        let data = tempfile::tempdir().unwrap();
        let container = Arc::new(crate::system::stub::StubContainerRuntime::new(
            data.path().join("vols"),
        ));
        let process = Arc::new(crate::system::stub::StubProcessManager::new(Arc::clone(
            &container,
        )));
        let system = System::for_tests(
            crate::system::backends::Backends::working(Arc::clone(&container) as _, process),
            Arc::new(crate::system::stub::StubNetworkProxy),
            data.path(),
        );
        let prefix: Ipv6Net = "fd5e:ed00:0:0401::/64".parse().unwrap();
        container.seed_isolated_network("seedling-web", "sdp-0401");

        let created = ensure_network(&system, "seedling-web", prefix)
            .await
            .unwrap();

        assert_eq!(created.as_deref(), Some("sdp-0401"));
        let net = system
            .container
            .list_networks("seedling-web")
            .await
            .unwrap()
            .into_iter()
            .find(|n| n.name == "seedling-web")
            .unwrap();
        assert!(!net.runtime_isolated);
    }

    #[tokio::test]
    async fn an_existing_pod_network_on_its_bridge_is_reused() {
        let (_data, system) = system();
        let prefix: Ipv6Net = "fd5e:ed00:0:0401::/64".parse().unwrap();
        system
            .container
            .create_network("seedling-web", "sdp-0401", prefix, None)
            .await
            .unwrap();
        system
            .container
            .create_network("seedling-web-2", "podman3", prefix, None)
            .await
            .unwrap();

        assert_eq!(
            ensure_network(&system, "seedling-web", prefix)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            bridge_of(&system, "seedling-web-2").await.as_deref(),
            Some("podman3"),
            "a network whose name only starts the same is not the one ensured"
        );
    }
}
