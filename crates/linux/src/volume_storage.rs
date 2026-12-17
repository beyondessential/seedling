//! Volume storage on Linux: BTRFS subvolumes when the data directory is on
//! BTRFS, the snapshotting volume store, and plain directories otherwise.

use std::{collections::HashMap, path::Path, sync::Mutex};

use futures_util::FutureExt;
use seedling_core::system::{
    BoxFuture,
    volume_store::{
        ConfinedEntry, ConfinedPath, ConfinedWriteError, Mappability, RmdirOutcome, VolumeOwner,
        VolumeStorage,
    },
};
use snafu::IntoError;

/// Volumes as BTRFS subvolumes or plain directories.
pub struct HostVolumeStorage {
    btrfs: bool,
    /// Whether each mounted filesystem, by its device and unique mount ID, can
    /// be ID-mapped, once probed; a filesystem whose unique mount ID the kernel
    /// does not give is probed each time. Device numbers are given out again once a
    /// filesystem is unmounted, so a filesystem mounted later on a reused one
    /// is still another mount, and is probed afresh.
    mappable: Mutex<HashMap<MountIdentity, Mappability>>,
}

/// A mounted filesystem: its device number and mount ID.
type MountIdentity = (u32, u32, u64);

/// How many filesystems' mappability [`HostVolumeStorage`] keeps. A unique
/// mount ID is never given out again, so every remount adds an entry; the
/// bound is well above the filesystems a host's volumes sit on at once, and a
/// full cache is emptied, each filesystem then probed again as it is next
/// needed.
const CACHED_MOUNTS: usize = 256;

/// `STATX_MNT_ID_UNIQUE`: ask for the mount ID that is never given out again,
/// where the kernel has one, rather than the one reused after an unmount.
const STATX_MNT_ID_UNIQUE: u32 = 0x4000;

/// Which mounted filesystem `path` is on, where the kernel gives the mount ID
/// that is never given out again. Without it the mount ID is one an unmount
/// frees, which cannot tell a later mount from an earlier one.
fn mount_identity(path: &Path) -> std::io::Result<Option<MountIdentity>> {
    use rustix::fs::{AtFlags, CWD, StatxFlags, statx};

    let unique = StatxFlags::from_bits_retain(STATX_MNT_ID_UNIQUE);
    let stat = statx(CWD, path, AtFlags::empty(), StatxFlags::MNT_ID | unique)?;
    Ok(StatxFlags::from_bits_retain(stat.stx_mask)
        .contains(unique)
        .then_some((stat.stx_dev_major, stat.stx_dev_minor, stat.stx_mnt_id)))
}

impl HostVolumeStorage {
    /// Storage that creates subvolumes when `btrfs` is set, as it is when the
    /// data directory is on BTRFS, and plain directories otherwise.
    pub fn new(btrfs: bool) -> Self {
        Self {
            btrfs,
            mappable: Mutex::default(),
        }
    }
}

impl VolumeStorage for HostVolumeStorage {
    // spec: LINUX#volume-storage
    fn snapshotting(&self) -> bool {
        self.btrfs
    }

    fn give_to<'a>(
        &'a self,
        path: &'a Path,
        uid: u32,
        gid: u32,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        use std::os::unix::fs::PermissionsExt;
        async move {
            let path = path.to_owned();
            tokio::task::spawn_blocking(move || {
                std::os::unix::fs::lchown(&path, Some(uid), Some(gid))?;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            })
            .await
            .map_err(std::io::Error::other)?
        }
        .boxed()
    }

    fn give_tree_to<'a>(
        &'a self,
        path: &'a Path,
        uid: u32,
        gid: u32,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        async move {
            let path = path.to_owned();
            tokio::task::spawn_blocking(move || crate::confined::give_tree(&path, uid, gid))
                .await
                .map_err(std::io::Error::other)?
        }
        .boxed()
    }

    // spec: ACTU#volume-mounts
    fn id_mappable<'a>(&'a self, path: &'a Path) -> BoxFuture<'a, std::io::Result<Mappability>> {
        async move {
            let owned = path.to_owned();
            let mount = tokio::task::spawn_blocking(move || mount_identity(&owned))
                .await
                .map_err(std::io::Error::other)??;
            if let Some(known) = mount.as_ref().and_then(|mount| {
                self.mappable
                    .lock()
                    .expect("not poisoned")
                    .get(mount)
                    .cloned()
            }) {
                return Ok(known);
            }
            let owned = path.to_owned();
            let probed = tokio::task::spawn_blocking(move || crate::idmap_probe::probe(&owned))
                .await
                .map_err(std::io::Error::other)??;
            if let Some(mount) = mount {
                let mut mappable = self.mappable.lock().expect("not poisoned");
                if mappable.len() >= CACHED_MOUNTS {
                    mappable.clear();
                }
                mappable.insert(mount, probed.clone());
            }
            Ok(probed)
        }
        .boxed()
    }

    // spec: LINUX#volume-storage
    fn create<'a>(&'a self, path: &'a Path) -> BoxFuture<'a, std::io::Result<()>> {
        async move {
            if self.btrfs {
                btrfs_create_subvolume(path).await
            } else {
                if let Some(parent) = path.parent() {
                    tokio::fs::create_dir_all(parent).await?;
                }
                tokio::fs::create_dir(path).await
            }
        }
        .boxed()
    }

    // spec: LINUX#volume-storage
    fn remove<'a>(&'a self, path: &'a Path) -> BoxFuture<'a, std::io::Result<()>> {
        async move {
            // Always check whether the path is actually a BTRFS subvolume,
            // whatever this storage creates. A volume created on BTRFS must be
            // removed by deleting the subvolume even if seedling was restarted
            // with --without-btrfs.
            if is_btrfs_subvolume(path).await {
                btrfs_delete_subvolume(path).await
            } else {
                tokio::fs::remove_dir_all(path).await
            }
        }
        .boxed()
    }

    fn is_snapshottable<'a>(&'a self, path: &'a Path) -> BoxFuture<'a, bool> {
        is_btrfs_subvolume(path).boxed()
    }

    // spec: LINUX#volume-storage
    fn snapshot<'a>(
        &'a self,
        source: &'a Path,
        dest: &'a Path,
        writable: bool,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        async move {
            let mut args = vec!["subvolume", "snapshot"];
            if !writable {
                args.push("-r");
            }
            let output = tokio::process::Command::new("btrfs")
                .args(args)
                .arg(source)
                .arg(dest)
                .output()
                .await?;
            if !output.status.success() {
                return Err(std::io::Error::other(format!(
                    "btrfs subvolume snapshot failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
            Ok(())
        }
        .boxed()
    }

    // spec: ACTU#storage-confinement
    fn write_confined<'a>(
        &'a self,
        root: &'a Path,
        rel_path: &'a str,
        contents: &'a [u8],
        owner: VolumeOwner,
    ) -> BoxFuture<'a, Result<(), ConfinedWriteError>> {
        crate::confined::write_async(root, rel_path, contents, Some(owner)).boxed()
    }

    fn own_root<'a>(
        &'a self,
        path: &'a Path,
        owner: VolumeOwner,
    ) -> BoxFuture<'a, Result<(), ConfinedWriteError>> {
        let path = path.to_path_buf();
        async move {
            tokio::task::spawn_blocking(move || crate::confined::own_root(&path, owner))
                .await
                .unwrap_or_else(|e| {
                    Err(seedling_core::system::volume_store::IoSnafu {
                        path: std::path::PathBuf::from("<task join error>"),
                    }
                    .into_error(std::io::Error::other(e)))
                })
        }
        .boxed()
    }

    fn own_confined<'a>(
        &'a self,
        root: &'a Path,
        rel: &'a ConfinedPath,
        owner: VolumeOwner,
    ) -> BoxFuture<'a, Result<bool, ConfinedWriteError>> {
        crate::confined::blocking(root, rel, move |root, rel| {
            crate::confined::own_existing(root, rel, owner)
        })
        .boxed()
    }

    fn inspect_confined<'a>(
        &'a self,
        root: &'a Path,
        rel: &'a ConfinedPath,
        sizes: &'a [u64],
    ) -> BoxFuture<'a, Result<ConfinedEntry, ConfinedWriteError>> {
        let sizes = sizes.to_vec();
        crate::confined::blocking(root, rel, move |root, rel| {
            crate::confined::inspect(root, rel, &sizes)
        })
        .boxed()
    }

    fn replace_confined<'a>(
        &'a self,
        root: &'a Path,
        rel: &'a ConfinedPath,
        contents: &'a [u8],
        owner: VolumeOwner,
    ) -> BoxFuture<'a, Result<(), ConfinedWriteError>> {
        let contents = contents.to_vec();
        crate::confined::blocking(root, rel, move |root, rel| {
            crate::confined::replace(root, rel, &contents, owner)
        })
        .boxed()
    }

    fn mkdir_confined<'a>(
        &'a self,
        root: &'a Path,
        rel: &'a ConfinedPath,
        owner: VolumeOwner,
    ) -> BoxFuture<'a, Result<(), ConfinedWriteError>> {
        crate::confined::blocking(root, rel, move |root, rel| {
            crate::confined::mkdir(root, rel, owner)
        })
        .boxed()
    }

    fn unlink_confined<'a>(
        &'a self,
        root: &'a Path,
        rel: &'a ConfinedPath,
    ) -> BoxFuture<'a, Result<(), ConfinedWriteError>> {
        crate::confined::blocking(root, rel, crate::confined::unlink).boxed()
    }

    fn rmdir_confined<'a>(
        &'a self,
        root: &'a Path,
        rel: &'a ConfinedPath,
    ) -> BoxFuture<'a, Result<RmdirOutcome, ConfinedWriteError>> {
        crate::confined::blocking(root, rel, crate::confined::rmdir).boxed()
    }
}

/// Whether `path` is on a BTRFS filesystem, as the data directory must be to
/// be on the snapshotting volume store.
// spec: LINUX#volume-storage
pub fn is_btrfs(path: &Path) -> std::io::Result<bool> {
    const BTRFS_SUPER_MAGIC: u64 = 0x9123683E;
    let stat = rustix::fs::statfs(path).map_err(std::io::Error::from)?;
    Ok(stat.f_type as u64 == BTRFS_SUPER_MAGIC)
}

async fn is_btrfs_subvolume(path: &Path) -> bool {
    // `btrfs subvolume show` exits 0 only for subvolumes.
    tokio::process::Command::new("btrfs")
        .args(["subvolume", "show"])
        .arg(path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

async fn btrfs_create_subvolume(path: &Path) -> std::io::Result<()> {
    let output = tokio::process::Command::new("btrfs")
        .args(["subvolume", "create"])
        .arg(path)
        .output()
        .await?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "btrfs subvolume create failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

async fn btrfs_delete_subvolume(path: &Path) -> std::io::Result<()> {
    let output = tokio::process::Command::new("btrfs")
        .args(["subvolume", "delete"])
        .arg(path)
        .output()
        .await?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "btrfs subvolume delete failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use seedling_core::{runtime::identity::VolumeName, system::volume_store::VolumeStore};

    use super::*;

    fn store(data: &Path) -> VolumeStore {
        VolumeStore::new(data, std::sync::Arc::new(HostVolumeStorage::new(false))).unwrap()
    }

    // spec: ACTU#volume-creation-and-seeding
    #[tokio::test]
    async fn plain_directories_report_which_create_made_the_volume() {
        let data = tempfile::tempdir().unwrap();
        let store = store(data.path());
        let name = VolumeName::for_app("app", "data");

        assert!(store.create(&name).await.unwrap());
        assert!(!store.create(&name).await.unwrap());
        assert!(store.is_backend_match(&name).await);
    }

    // spec: ACTU#storage-confinement
    #[tokio::test]
    async fn a_seed_write_that_escapes_the_volume_is_refused() {
        let data = tempfile::tempdir().unwrap();
        let store = store(data.path());
        let name = VolumeName::for_app("app", "data");
        store.create(&name).await.unwrap();

        let err = store
            .write_confined(
                &store.path(&name),
                "../escape",
                b"elsewhere",
                Default::default(),
            )
            .await
            .unwrap_err();

        assert!(matches!(err, ConfinedWriteError::Escape { .. }), "{err}");
    }
}
