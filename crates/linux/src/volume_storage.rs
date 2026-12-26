//! Volume storage on Linux: BTRFS subvolumes when the data directory is on
//! BTRFS, the snapshotting volume store, and plain directories otherwise.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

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
            //
            // A symlink is looked at as itself: `btrfs subvolume delete`
            // follows one, and would delete the subvolume behind it.
            // spec: ACTU#storage-confinement
            let subvolume = blocking([path], |[path]| {
                is_btrfs_subvolume(&path, &std::fs::symlink_metadata(&path)?)
            });
            if subvolume.await? {
                btrfs_delete_subvolume(path).await
            } else {
                tokio::fs::remove_dir_all(path).await
            }
        }
        .boxed()
    }

    fn is_snapshottable<'a>(&'a self, path: &'a Path) -> BoxFuture<'a, std::io::Result<bool>> {
        blocking([path], |[path]| {
            is_btrfs_subvolume(&path, &std::fs::metadata(&path)?)
        })
        .boxed()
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

    fn mount_read_only<'a>(
        &'a self,
        source: &'a Path,
        dest: &'a Path,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        blocking([source, dest], |[source, dest]| {
            mount_read_only(&source, &dest)
        })
        .boxed()
    }

    fn unmount<'a>(&'a self, path: &'a Path) -> BoxFuture<'a, std::io::Result<()>> {
        blocking([path], |[path]| unmount_all(&path)).boxed()
    }

    fn is_mounted<'a>(&'a self, path: &'a Path) -> BoxFuture<'a, std::io::Result<bool>> {
        let path = path.to_path_buf();
        async move {
            tokio::task::spawn_blocking(move || is_mount_point(&path))
                .await
                .map_err(std::io::Error::other)?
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

/// Whether what `found` describes, which was found at `path`, is a subvolume.
/// Whether a symlink to one counts is the caller's to say, by how it looked.
/// An `Err` is an answer that could not be had, never a "no".
///
/// The `btrfs` command is not asked: it exits the same way for a path that is
/// not a subvolume as for one it was not permitted to look at.
fn is_btrfs_subvolume(path: &Path, found: &std::fs::Metadata) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    /// The inode number of every subvolume's root directory, and of nothing
    /// else on the filesystem (`BTRFS_FIRST_FREE_OBJECTID`).
    const SUBVOLUME_ROOT_INODE: u64 = 256;
    Ok(found.is_dir() && found.ino() == SUBVOLUME_ROOT_INODE && is_btrfs(path)?)
}

async fn blocking<const N: usize, T: Send + 'static>(
    paths: [&Path; N],
    work: impl FnOnce([PathBuf; N]) -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    let paths = paths.map(Path::to_path_buf);
    tokio::task::spawn_blocking(move || work(paths))
        .await
        .map_err(std::io::Error::other)?
}

/// Bind the directory at `source` over the one at `dest`, read-only in this
/// mount namespace and with no symlink within it followed. Nothing is left
/// mounted where it fails.
///
/// Where the mount holding `dest` is shared, each of its peers in another
/// namespace gets a bind of `source` there too, which is as writable as
/// `source` is and follows symlinks as `source` does. Unmounting this one
/// takes those away with it.
fn mount_read_only(source: &Path, dest: &Path) -> std::io::Result<()> {
    use rustix::mount::{
        MountFlags, MountPropagationFlags, mount_bind, mount_change, mount_remount,
    };

    mount_bind(source, dest)?;
    // A bind mount takes its flags from the mount it is of, and only a remount
    // gives it others.
    let made = mount_change(dest, MountPropagationFlags::PRIVATE).and_then(|()| {
        mount_remount(
            dest,
            MountFlags::BIND
                | MountFlags::RDONLY
                | MountFlags::NOSUID
                | MountFlags::NODEV
                | MountFlags::NOEXEC
                // The app is still running, and could swap a file for a
                // symlink between the reader's look at it and its open, which
                // would have a file of the host's read as the volume's.
                // spec: BKP#freezing-app-volumes
                | MountFlags::NOSYMFOLLOW,
            "",
        )
    });
    if let Err(e) = made {
        unmount_all(dest)?;
        return Err(e.into());
    }
    Ok(())
}

/// Whether something is mounted at `path`. An `Err` is a kernel that does not
/// say, never a "no".
fn is_mount_point(path: &Path) -> std::io::Result<bool> {
    use rustix::fs::{AtFlags, CWD, StatxAttributes, StatxFlags, statx};

    let stat = statx(
        CWD,
        path,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
        StatxFlags::empty(),
    )?;
    if !stat
        .stx_attributes_mask
        .contains(StatxAttributes::MOUNT_ROOT)
    {
        return Err(std::io::Error::other(format!(
            "the kernel does not say whether anything is mounted at {}",
            path.display()
        )));
    }
    Ok(stat.stx_attributes.contains(StatxAttributes::MOUNT_ROOT))
}

/// Take away every mount over `path`, one over another included. Each leaves
/// the path at once, even while a process still has files open in it.
fn unmount_all(path: &Path) -> std::io::Result<()> {
    use rustix::{
        io::Errno,
        mount::{UnmountFlags, unmount},
    };

    while is_mount_point(path)? {
        match unmount(path, UnmountFlags::DETACH | UnmountFlags::NOFOLLOW) {
            Ok(()) => {}
            // The same answer as for a path nothing is mounted on, which the
            // kernel has just said is not this one: the mount is one this
            // namespace may not take away.
            Err(Errno::INVAL) => {
                return Err(std::io::Error::other(format!(
                    "{} is still mounted and this cannot take the mount away",
                    path.display()
                )));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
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
        assert!(store.is_backend_match(&name).await.unwrap());
    }

    // spec: LINUX#volume-storage
    #[tokio::test]
    async fn only_a_subvolume_is_snapshottable_and_a_missing_path_is_no_answer() {
        let data = tempfile::tempdir().unwrap();
        let storage = HostVolumeStorage::new(true);
        let plain = data.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert!(!storage.is_snapshottable(&plain).await.unwrap());

        let missing = data.path().join("missing");
        for error in [
            storage.is_snapshottable(&missing).await.unwrap_err(),
            storage.remove(&missing).await.unwrap_err(),
        ] {
            assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        }

        let subvolume = data.path().join("subvolume");
        if !is_btrfs(data.path()).unwrap() || storage.create(&subvolume).await.is_err() {
            eprintln!("skipped: no subvolume can be made in the temporary directory");
            return;
        }
        assert!(storage.is_snapshottable(&subvolume).await.unwrap());
        let within = subvolume.join("within");
        std::fs::create_dir(&within).unwrap();
        assert!(!storage.is_snapshottable(&within).await.unwrap());
        let link = data.path().join("link");
        std::os::unix::fs::symlink(&subvolume, &link).unwrap();
        assert!(storage.is_snapshottable(&link).await.unwrap());
    }

    // spec: LINUX#volume-storage
    #[tokio::test]
    async fn a_link_to_a_plain_directory_is_not_snapshottable_and_a_dangling_one_is_no_answer() {
        let data = tempfile::tempdir().unwrap();
        let storage = HostVolumeStorage::new(true);
        let (plain, link) = (data.path().join("plain"), data.path().join("link"));
        std::fs::create_dir(&plain).unwrap();
        std::os::unix::fs::symlink(&plain, &link).unwrap();
        assert!(!storage.is_snapshottable(&link).await.unwrap());

        std::fs::remove_dir(&plain).unwrap();
        let error = storage.is_snapshottable(&link).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    // spec: ACTU#storage-confinement
    // spec: BKP#freezing-app-volumes
    #[tokio::test]
    async fn removing_a_link_leaves_the_subvolume_it_points_at() {
        let data = tempfile::tempdir().unwrap();
        let storage = HostVolumeStorage::new(true);
        let subvolume = data.path().join("subvolume");
        if !is_btrfs(data.path()).unwrap() || storage.create(&subvolume).await.is_err() {
            eprintln!("skipped: no subvolume can be made in the temporary directory");
            return;
        }
        let kept = subvolume.join("kept");
        std::fs::write(&kept, "live").unwrap();
        let link = data.path().join("link");
        std::os::unix::fs::symlink(&subvolume, &link).unwrap();

        store(data.path())
            .remove_view(&link)
            .await
            .expect_err("a link is not a view");
        assert!(link.is_symlink(), "the link was taken for a view");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "live");

        storage.remove(&link).await.unwrap();
        assert!(!link.is_symlink());
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "live");
    }

    /// Whether this is the run of `test` that is root of a mount namespace of
    /// its own, which this starts, and passes on the failure of, where it is
    /// not. A process with threads cannot give itself one.
    fn in_a_mount_namespace(test: &str) -> bool {
        const INSIDE: &str = "SEEDLING_TEST_MOUNT_NAMESPACE";
        if std::env::var_os(INSIDE).is_some() {
            return true;
        }
        let unshare = |program: &std::ffi::OsStr| {
            let mut command = std::process::Command::new("unshare");
            command
                .args(["--user", "--map-root-user", "--mount"])
                .arg(program);
            command
        };
        if !unshare("true".as_ref())
            .status()
            .is_ok_and(|status| status.success())
        {
            eprintln!("skipped: this user cannot have a mount namespace of its own");
            return false;
        }
        let status = unshare(std::env::current_exe().unwrap().as_os_str())
            .args(["--exact", test, "--nocapture"])
            .env(INSIDE, "1")
            .status()
            .unwrap();
        assert!(status.success(), "the test failed in its mount namespace");
        false
    }

    // spec: BKP#freezing-app-volumes
    #[test]
    fn a_live_view_can_be_read_but_not_written_and_removing_it_leaves_the_volume() {
        if !in_a_mount_namespace(
            "volume_storage::tests::a_live_view_can_be_read_but_not_written_and_removing_it_leaves_the_volume",
        ) {
            return;
        }
        let data = tempfile::tempdir().unwrap();
        let (volume, view) = (data.path().join("volume"), data.path().join("view"));
        std::fs::create_dir_all(&volume).unwrap();
        std::fs::create_dir_all(&view).unwrap();
        std::fs::write(volume.join("kept"), "live").unwrap();

        mount_read_only(&volume, &view).unwrap();
        assert_eq!(std::fs::read_to_string(view.join("kept")).unwrap(), "live");
        std::fs::write(view.join("new"), "x").expect_err("the view is read-only");
        std::fs::write(volume.join("later"), "x").expect("the volume is not");
        assert!(is_mount_point(&view).unwrap());
        std::fs::remove_dir(&view).expect_err("a mount point is not removed");

        // One mount over another, as an interrupted run could leave.
        mount_read_only(&volume, &view).unwrap();
        unmount_all(&view).unwrap();
        assert!(!is_mount_point(&view).unwrap());
        std::fs::remove_dir(&view).unwrap();
        assert_eq!(
            std::fs::read_to_string(volume.join("kept")).unwrap(),
            "live"
        );
    }

    // spec: BKP#freezing-app-volumes
    #[test]
    fn a_live_view_follows_no_symlink() {
        if !in_a_mount_namespace("volume_storage::tests::a_live_view_follows_no_symlink") {
            return;
        }
        let data = tempfile::tempdir().unwrap();
        let (volume, view) = (data.path().join("volume"), data.path().join("view"));
        let outside = data.path().join("outside");
        for made in [&volume, &view, &outside] {
            std::fs::create_dir(made).unwrap();
        }
        let secret = outside.join("secret");
        std::fs::write(&secret, "the host's").unwrap();
        std::fs::write(volume.join("ordinary"), "live").unwrap();
        std::os::unix::fs::symlink(&secret, volume.join("file")).unwrap();
        std::os::unix::fs::symlink(&outside, volume.join("folder")).unwrap();

        mount_read_only(&volume, &view).unwrap();
        for through in ["file", "folder/secret"] {
            assert_eq!(
                std::fs::read_to_string(volume.join(through)).unwrap(),
                "the host's"
            );
            let error = std::fs::read(view.join(through)).expect_err("a symlink was followed");
            assert_eq!(
                error.raw_os_error(),
                Some(rustix::io::Errno::LOOP.raw_os_error())
            );
        }
        assert_eq!(std::fs::read_link(view.join("file")).unwrap(), secret);
        assert_eq!(
            std::fs::read_to_string(view.join("ordinary")).unwrap(),
            "live"
        );
        unmount_all(&view).unwrap();
    }

    // spec: BKP#freezing-app-volumes
    #[test]
    fn a_mount_that_cannot_be_taken_away_is_not_reported_gone_or_removed() {
        if !in_a_mount_namespace(
            "volume_storage::tests::a_mount_that_cannot_be_taken_away_is_not_reported_gone_or_removed",
        ) {
            return;
        }
        // A mount namespace owned by a user namespace of its own cannot take
        // away the mounts it was given, which the kernel refuses as though
        // nothing were mounted there.
        let locked = Path::new("/proc");
        assert!(is_mount_point(locked).unwrap());

        unmount_all(locked).expect_err("it is still mounted");
        assert!(is_mount_point(locked).unwrap());

        let data = tempfile::tempdir().unwrap();
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(store(data.path()).remove_view(locked))
            .expect_err("it is still mounted");
        assert!(is_mount_point(locked).unwrap());
        assert!(locked.join("self").exists());
    }

    // spec: BKP#freezing-app-volumes
    #[tokio::test]
    async fn removing_a_view_never_deletes_what_is_in_it() {
        let data = tempfile::tempdir().unwrap();
        let store = store(data.path());
        let view = data.path().join("view");
        std::fs::create_dir(&view).unwrap();
        std::fs::write(view.join("kept"), "live").unwrap();

        store.remove_view(&view).await.expect_err("it is not empty");
        assert_eq!(std::fs::read_to_string(view.join("kept")).unwrap(), "live");

        std::fs::remove_file(view.join("kept")).unwrap();
        store.remove_view(&view).await.unwrap();
        assert!(!view.exists());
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
