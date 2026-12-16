//! What every range holder's container is checked for before it starts,
//! whatever starts it.

use snafu::ResultExt;

use super::{
    ActuateError, ImageIdUnmappedSnafu, VolumeMappabilityUndeterminedSnafu, VolumeNotMappableSnafu,
};
use crate::system::{
    System,
    types::{ContainerSpec, MountSource},
    volume_store::Mappability,
};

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
        match driver.volume_store.id_mappable(storage).await {
            Ok(Mappability::Mappable) => {}
            Ok(Mappability::NotMappable { fstype }) => {
                return VolumeNotMappableSnafu {
                    volume: mount.volume.as_deref().map(Box::from),
                    target: mount.target.as_str(),
                    storage: storage.clone(),
                    fstype,
                }
                .fail();
            }
            Err(source) => {
                return Err(source).context(VolumeMappabilityUndeterminedSnafu {
                    volume: mount.volume.as_deref().map(Box::from),
                    target: mount.target.as_str(),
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
