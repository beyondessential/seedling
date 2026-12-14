//! Writes the daemon confines to a root it owns.
//!
//! A path the daemon resolves is resolved under the root at every
//! component, not only at the last: `openat2` with `RESOLVE_BENEATH` makes
//! the kernel atomically reject any component that would escape `root` via
//! `..`, a symlink, or a mount-point crossing. Requires Linux >= 5.6.

use std::{
    io::Write,
    os::unix::io::{AsFd, BorrowedFd, OwnedFd},
    path::{Component, Path, PathBuf},
};

use rustix::fs::{self, AtFlags, FileType, Gid, Mode, OFlags, ResolveFlags, Uid, mkdirat};
use seedling_core::system::volume_store::{
    ConfinedEntry, ConfinedPath, ConfinedWriteError, EscapeSnafu, IoSnafu, RmdirOutcome,
    VolumeOwner,
};
use snafu::IntoError;

/// Default file mode for written files: owner rw, group r (0640).
const FILE_MODE: Mode = Mode::from_raw_mode(0o640);

/// Default directory mode for created parent dirs: owner rwx, group rx (0750).
const DIR_MODE: Mode = Mode::from_raw_mode(0o750);

/// Write `contents` to `rel_path` beneath `root`, creating parent
/// directories as needed. Both directory creation and the final file
/// open are kernel-confined via `openat2(RESOLVE_BENEATH)`.
///
/// Each parent is created relative to a descriptor the kernel resolved
/// from `root` for the prefix above it, so the walk reaches exactly what
/// the final open would and a symlink part-way along the path can no
/// more place a directory outside `root` than it can place the file.
///
/// `rel_path` is interpreted relative to `root` — any leading `/` is
/// stripped. An empty path (or one that resolves to just the root) is
/// rejected.
///
/// Written files get mode 0640; created directories get mode 0750. Given an
/// `owner`, the file and each directory this call creates get that owner
/// before the contents are written; without one they keep the daemon's.
///
/// This is a blocking function; see [`write_async`] for the async wrapper.
pub fn write(
    root: &Path,
    rel_path: &str,
    contents: &[u8],
    owner: Option<VolumeOwner>,
) -> Result<(), ConfinedWriteError> {
    let rel = rel_path.trim_start_matches('/');
    if rel.is_empty() {
        return EscapeSnafu {
            path: root.join(rel_path),
        }
        .fail();
    }

    let dir_fd = fs::open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| {
        IoSnafu {
            path: root.to_path_buf(),
        }
        .into_error(std::io::Error::from(e))
    })?;

    // spec: ACTU#storage-confinement — create the parents one segment at a
    // time, each relative to a descriptor the kernel resolved beneath the
    // root for the prefix above it.
    let rel_obj = Path::new(rel);
    if let Some(parent) = rel_obj.parent() {
        let mut accum = PathBuf::new();
        let mut cursor = dir_fd.try_clone().map_err(|e| {
            IoSnafu {
                path: root.to_path_buf(),
            }
            .into_error(e)
        })?;
        for component in parent.components() {
            let mut made = false;
            match component {
                Component::Normal(seg) => {
                    // A single segment, so `mkdirat` has nothing to resolve
                    // through: it creates in the directory the cursor holds
                    // open, which is beneath the root by construction.
                    match mkdirat(cursor.as_fd(), seg, DIR_MODE) {
                        Ok(()) => made = true,
                        Err(rustix::io::Errno::EXIST) => {}
                        Err(e) => {
                            return Err(IoSnafu {
                                path: root.join(&accum).join(seg),
                            }
                            .into_error(std::io::Error::from(e)));
                        }
                    }
                    accum.push(seg);
                }
                Component::CurDir => continue,
                // Carried rather than resolved here: the kernel decides
                // where it lands, including where the prefix above it went
                // through a symlink, and refuses it if it leaves the root.
                Component::ParentDir => accum.push(".."),
                Component::RootDir | Component::Prefix(_) => {
                    return EscapeSnafu {
                        path: root.join(rel),
                    }
                    .fail();
                }
            }
            cursor = open_beneath(dir_fd.as_fd(), &accum, root)?;
            // spec: VOL#ownership — only a directory this call made; one the
            // app made is the app's.
            if made && let Some(owner) = owner {
                own(cursor.as_fd(), owner, &root.join(&accum))?;
            }
        }
    }

    // Open (or create) the target file with RESOLVE_BENEATH. Not truncated
    // by the open: a file standing there keeps its contents until the owner
    // is settled, so a chown that fails leaves what was there rather than an
    // empty file and an error.
    let fd = fs::openat2(
        dir_fd.as_fd(),
        rel,
        OFlags::WRONLY | OFlags::CREATE | OFlags::CLOEXEC,
        FILE_MODE,
        ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS,
    )
    .map_err(|e| resolve_error(e, root.join(rel)))?;

    // spec: RT#volume-writes
    if let Some(owner) = owner {
        own(fd.as_fd(), owner, &root.join(rel))?;
    }
    let mut file = std::fs::File::from(fd);
    file.set_len(0).map_err(|e| {
        IoSnafu {
            path: root.join(rel),
        }
        .into_error(e)
    })?;
    file.write_all(contents).map_err(|e| {
        IoSnafu {
            path: root.join(rel),
        }
        .into_error(e)
    })?;

    Ok(())
}

/// Open the directory at `rel` — a path relative to `dir_fd` — under the
/// same confinement the final open uses, so the walk and the open agree
/// on where the path lands.
fn open_beneath(
    dir_fd: BorrowedFd<'_>,
    rel: &Path,
    root: &Path,
) -> Result<OwnedFd, ConfinedWriteError> {
    fs::openat2(
        dir_fd,
        rel,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS,
    )
    .map_err(|e| resolve_error(e, root.join(rel)))
}

/// Give the open file or directory `fd` the owner and group `owner` names,
/// unless it has them already. `fd` may be opened with `O_PATH`.
// spec: VOL#ownership
fn own(fd: BorrowedFd<'_>, owner: VolumeOwner, path: &Path) -> Result<(), ConfinedWriteError> {
    let stat = fs::fstat(fd).map_err(|e| io_error(path.to_path_buf(), e))?;
    if stat.st_uid == owner.uid && stat.st_gid == owner.gid {
        return Ok(());
    }
    fs::chownat(
        fd,
        "",
        Some(Uid::from_raw(owner.uid)),
        Some(Gid::from_raw(owner.gid)),
        AtFlags::EMPTY_PATH,
    )
    .map_err(|e| io_error(path.to_path_buf(), e))
}

/// Give the volume root at `path` the owner and group `owner` names, without
/// following a symlink standing at `path`.
// spec: ACTU#volume-ownership
pub fn own_root(path: &Path, owner: VolumeOwner) -> Result<(), ConfinedWriteError> {
    let fd = fs::open(
        path,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| io_error(path.to_path_buf(), e))?;
    own(fd.as_fd(), owner, path)
}

/// Give everything under the directory at `path`, then the directory itself,
/// to `uid` and `gid`. Modes are left as they are.
///
/// Each directory is opened relative to the one above it, never through a
/// symlink, and each entry is given away through the directory it was read
/// from, so a name swapped for a symlink while the walk runs is given away
/// itself rather than followed out of the tree. An entry gone before it is
/// reached has nothing to give. The root goes last, so a walk cut short
/// leaves the root still someone else's and is done again in full.
// spec: PGCL#images
pub fn give_tree(path: &Path, uid: u32, gid: u32) -> std::io::Result<()> {
    let (uid, gid) = (Uid::from_raw(uid), Gid::from_raw(gid));
    let root = fs::open(path, TREE_DIR, Mode::empty())?;
    give_contents(root.as_fd(), uid, gid)?;
    fs::fchown(&root, Some(uid), Some(gid))?;
    Ok(())
}

/// How [`give_tree`] opens a directory: to read, and only where the name is a
/// directory and not a symlink to one.
const TREE_DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn give_contents(dir: BorrowedFd<'_>, uid: Uid, gid: Gid) -> std::io::Result<()> {
    for entry in fs::Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        let given = match fs::openat(dir, name, TREE_DIR, Mode::empty()) {
            Ok(child) => give_contents(child.as_fd(), uid, gid)
                .and_then(|()| fs::fchown(&child, Some(uid), Some(gid)).map_err(Into::into)),
            // Not a directory, or a symlink: given away itself.
            Err(rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP) => {
                fs::chownat(dir, name, Some(uid), Some(gid), AtFlags::SYMLINK_NOFOLLOW)
                    .map_err(Into::into)
            }
            Err(e) => Err(e.into()),
        };
        match given {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            other => other?,
        }
    }
    Ok(())
}

/// Classify what the kernel said about a confined resolution.
fn resolve_error(e: rustix::io::Errno, path: PathBuf) -> ConfinedWriteError {
    // EXDEV is returned when RESOLVE_BENEATH detects an escape.
    if e == rustix::io::Errno::XDEV {
        return EscapeSnafu { path }.build();
    }
    IoSnafu { path }.into_error(std::io::Error::from(e))
}

/// Async wrapper around [`write`] that runs the blocking syscalls on
/// Tokio's blocking thread pool.
pub async fn write_async(
    root: &Path,
    rel_path: &str,
    contents: &[u8],
    owner: Option<VolumeOwner>,
) -> Result<(), ConfinedWriteError> {
    let root = root.to_path_buf();
    let rel_path = rel_path.to_owned();
    let contents = contents.to_owned();

    tokio::task::spawn_blocking(move || write(&root, &rel_path, &contents, owner))
        .await
        .unwrap_or_else(|e| {
            Err(IoSnafu {
                path: PathBuf::from("<task join error>"),
            }
            .into_error(std::io::Error::other(e)))
        })
}

/// The directory a [`ConfinedPath`]'s last name is in, opened beneath the
/// root without following a symlink at any name along the way.
enum Parent {
    Open(OwnedFd),
    /// A directory above the path does not exist.
    Absent,
    /// A name above the path is not a directory, or is a symlink.
    BeneathNonDirectory,
}

fn io_error(path: PathBuf, e: rustix::io::Errno) -> ConfinedWriteError {
    IoSnafu { path }.into_error(std::io::Error::from(e))
}

fn open_parent(root: &Path, rel: &ConfinedPath) -> Result<Parent, ConfinedWriteError> {
    let root_fd = fs::open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| io_error(root.to_path_buf(), e))?;
    let parent: PathBuf = rel.parent_names().iter().collect();
    if parent.as_os_str().is_empty() {
        return Ok(Parent::Open(root_fd));
    }
    // spec: ACTU#storage-confinement
    match fs::openat2(
        root_fd.as_fd(),
        &parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    ) {
        Ok(fd) => Ok(Parent::Open(fd)),
        Err(rustix::io::Errno::NOENT) => Ok(Parent::Absent),
        Err(rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP) => Ok(Parent::BeneathNonDirectory),
        Err(e) => Err(resolve_error(e, root.join(parent))),
    }
}

/// The parent of `rel` when it is there to act in, or why it is not.
fn require_parent(root: &Path, rel: &ConfinedPath) -> Result<OwnedFd, ConfinedWriteError> {
    let path = root.join(rel.to_string());
    match open_parent(root, rel)? {
        Parent::Open(fd) => Ok(fd),
        Parent::Absent => Err(io_error(path, rustix::io::Errno::NOENT)),
        Parent::BeneathNonDirectory => Err(io_error(path, rustix::io::Errno::NOTDIR)),
    }
}

/// What `rel` beneath `root` holds, without following a symlink at any name
/// along it. A regular file is read only where its size is one of `sizes`,
/// so nothing at the path can make the daemon read more than it asked for.
pub fn inspect(
    root: &Path,
    rel: &ConfinedPath,
    sizes: &[u64],
) -> Result<ConfinedEntry, ConfinedWriteError> {
    let path = root.join(rel.to_string());
    let dir = match open_parent(root, rel)? {
        Parent::Open(fd) => fd,
        Parent::Absent => return Ok(ConfinedEntry::Absent),
        Parent::BeneathNonDirectory => return Ok(ConfinedEntry::BeneathNonDirectory),
    };
    let stat = match fs::statat(dir.as_fd(), rel.file_name(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(rustix::io::Errno::NOENT) => return Ok(ConfinedEntry::Absent),
        Err(e) => return Err(io_error(path, e)),
    };
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::Directory => Ok(ConfinedEntry::Directory),
        FileType::RegularFile => {
            let fd = match fs::openat(
                dir.as_fd(),
                rel.file_name(),
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                // Replaced since the look by something that is no file.
                Err(rustix::io::Errno::NOENT) => return Ok(ConfinedEntry::Absent),
                Err(rustix::io::Errno::LOOP) => return Ok(ConfinedEntry::Other),
                Err(e) => return Err(io_error(path, e)),
            };
            let opened = fs::fstat(&fd).map_err(|e| io_error(path.clone(), e))?;
            if FileType::from_raw_mode(opened.st_mode) != FileType::RegularFile {
                return Ok(ConfinedEntry::Other);
            }
            let size = u64::try_from(opened.st_size).unwrap_or(0);
            if !sizes.contains(&size) {
                return Ok(ConfinedEntry::FileOfOtherSize);
            }
            // Read to the size it had when opened, so a file something keeps
            // appending to is read once rather than followed.
            let mut contents = Vec::new();
            std::io::Read::read_to_end(
                &mut std::io::Read::take(std::fs::File::from(fd), size),
                &mut contents,
            )
            .map_err(|e| IoSnafu { path }.into_error(e))?;
            Ok(ConfinedEntry::File(contents))
        }
        _ => Ok(ConfinedEntry::Other),
    }
}

/// Replace the file at `rel` beneath `root` with `contents`, by writing them
/// to a file beside it and renaming that over it, so a reader finds either
/// the old contents or the new ones in full, and finds them owned by
/// `owner`.
pub fn replace(
    root: &Path,
    rel: &ConfinedPath,
    contents: &[u8],
    owner: VolumeOwner,
) -> Result<(), ConfinedWriteError> {
    let path = root.join(rel.to_string());
    let dir = require_parent(root, rel)?;
    // A name made fresh for each attempt and created exclusively, so staging
    // never opens a file the app or another declared write put there.
    let (staging, fd) = loop {
        let staging = format!(
            ".{}.seedling-{:016x}",
            rel.file_name(),
            rand::random::<u64>()
        );
        match fs::openat(
            dir.as_fd(),
            &staging,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            FILE_MODE,
        ) {
            Ok(fd) => break (staging, fd),
            Err(rustix::io::Errno::EXIST) => {}
            Err(e) => return Err(io_error(path, e)),
        }
    };
    // spec: ACTU#volume-ownership — owned before it is renamed into place,
    // so the contents are never there under another owner.
    let written = own(fd.as_fd(), owner, &path)
        .and_then(|()| {
            std::fs::File::from(fd)
                .write_all(contents)
                .map_err(|e| IoSnafu { path: path.clone() }.into_error(e))
        })
        .and_then(|()| {
            fs::renameat(dir.as_fd(), &staging, dir.as_fd(), rel.file_name())
                .map_err(|e| io_error(path, e))
        });
    if written.is_err() {
        let _ = fs::unlinkat(dir.as_fd(), &staging, AtFlags::empty());
    }
    written
}

/// Create the directory `rel` beneath `root`, owned by `owner`.
pub fn mkdir(
    root: &Path,
    rel: &ConfinedPath,
    owner: VolumeOwner,
) -> Result<(), ConfinedWriteError> {
    let path = root.join(rel.to_string());
    let dir = require_parent(root, rel)?;
    mkdirat(dir.as_fd(), rel.file_name(), DIR_MODE).map_err(|e| io_error(path.clone(), e))?;
    // spec: ACTU#volume-ownership
    let made = fs::openat(
        dir.as_fd(),
        rel.file_name(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| io_error(path.clone(), e))?;
    own(made.as_fd(), owner, &path)
}

/// Give the regular file or directory at `rel` beneath `root` the owner and
/// group `owner` names, without following a symlink at any name along it.
/// False, with nothing changed, when no regular file or directory is there.
// spec: ACTU#volume-ownership
pub fn own_existing(
    root: &Path,
    rel: &ConfinedPath,
    owner: VolumeOwner,
) -> Result<bool, ConfinedWriteError> {
    let path = root.join(rel.to_string());
    let dir = match open_parent(root, rel)? {
        Parent::Open(fd) => fd,
        Parent::Absent | Parent::BeneathNonDirectory => return Ok(false),
    };
    // `O_PATH` opens without reading, so a device or a FIFO standing at the
    // path is looked at rather than opened.
    let fd = match fs::openat(
        dir.as_fd(),
        rel.file_name(),
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(false),
        Err(e) => return Err(io_error(path, e)),
    };
    let stat = fs::fstat(&fd).map_err(|e| io_error(path.clone(), e))?;
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile | FileType::Directory => {
            own(fd.as_fd(), owner, &path)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Delete the file at `rel` beneath `root`.
pub fn unlink(root: &Path, rel: &ConfinedPath) -> Result<(), ConfinedWriteError> {
    let dir = require_parent(root, rel)?;
    fs::unlinkat(dir.as_fd(), rel.file_name(), AtFlags::empty())
        .map_err(|e| io_error(root.join(rel.to_string()), e))
}

/// Remove the directory at `rel` beneath `root` if it is empty.
pub fn rmdir(root: &Path, rel: &ConfinedPath) -> Result<RmdirOutcome, ConfinedWriteError> {
    let dir = match open_parent(root, rel)? {
        Parent::Open(fd) => fd,
        Parent::Absent | Parent::BeneathNonDirectory => return Ok(RmdirOutcome::NotADirectory),
    };
    match fs::unlinkat(dir.as_fd(), rel.file_name(), AtFlags::REMOVEDIR) {
        Ok(()) => Ok(RmdirOutcome::Removed),
        Err(rustix::io::Errno::NOTEMPTY | rustix::io::Errno::EXIST) => Ok(RmdirOutcome::NotEmpty),
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => {
            Ok(RmdirOutcome::NotADirectory)
        }
        Err(e) => Err(io_error(root.join(rel.to_string()), e)),
    }
}

/// Run one of the blocking confined operations on Tokio's blocking pool.
pub async fn blocking<T: Send + 'static>(
    root: &Path,
    rel: &ConfinedPath,
    op: impl FnOnce(&Path, &ConfinedPath) -> Result<T, ConfinedWriteError> + Send + 'static,
) -> Result<T, ConfinedWriteError> {
    let root = root.to_path_buf();
    let rel = rel.clone();
    tokio::task::spawn_blocking(move || op(&root, &rel))
        .await
        .unwrap_or_else(|e| {
            Err(IoSnafu {
                path: PathBuf::from("<task join error>"),
            }
            .into_error(std::io::Error::other(e)))
        })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    /// The test's own user and group, the one owner a test not run as root
    /// can give a file.
    fn me() -> VolumeOwner {
        let dir = tempfile::tempdir().unwrap();
        let (uid, gid) = owner_of(dir.path());
        VolumeOwner { uid, gid }
    }

    fn owner_of(path: &Path) -> (u32, u32) {
        let meta = std::fs::symlink_metadata(path).unwrap();
        (meta.uid(), meta.gid())
    }

    const OTHER: VolumeOwner = VolumeOwner {
        uid: 10001,
        gid: 10002,
    };

    #[test]
    fn rejects_empty_rel_path() {
        let dir = tempfile::tempdir().unwrap();
        let err = write(dir.path(), "", b"data", None).unwrap_err();
        assert!(matches!(err, ConfinedWriteError::Escape { .. }));
    }

    #[test]
    fn rejects_root_only_slash() {
        let dir = tempfile::tempdir().unwrap();
        let err = write(dir.path(), "/", b"data", None).unwrap_err();
        assert!(matches!(err, ConfinedWriteError::Escape { .. }));
    }

    #[test]
    fn writes_simple_file() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "hello.txt", b"world", None).unwrap();
        let contents = std::fs::read_to_string(dir.path().join("hello.txt")).unwrap();
        assert_eq!(contents, "world");
    }

    #[test]
    fn writes_with_leading_slash() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "/hello.txt", b"world", None).unwrap();
        let contents = std::fs::read_to_string(dir.path().join("hello.txt")).unwrap();
        assert_eq!(contents, "world");
    }

    #[test]
    fn creates_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a/b/c/file.txt", b"nested", None).unwrap();
        let contents = std::fs::read_to_string(dir.path().join("a/b/c/file.txt")).unwrap();
        assert_eq!(contents, "nested");
    }

    #[test]
    fn rejects_dotdot_escape() {
        let dir = tempfile::tempdir().unwrap();
        let err = write(dir.path(), "../escape.txt", b"evil", None).unwrap_err();
        assert!(matches!(err, ConfinedWriteError::Escape { .. }));
    }

    #[test]
    fn rejects_mid_path_dotdot_escape() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let err = write(dir.path(), "sub/../../escape.txt", b"evil", None).unwrap_err();
        assert!(matches!(err, ConfinedWriteError::Escape { .. }));
    }

    #[test]
    fn rejects_symlink_escape() {
        let dir = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(target.path(), dir.path().join("link")).unwrap();
        let err = write(dir.path(), "link/file.txt", b"evil", None).unwrap_err();
        // NO_MAGICLINKS + BENEATH blocks symlink traversal outside root.
        assert!(matches!(
            err,
            ConfinedWriteError::Escape { .. } | ConfinedWriteError::Io { .. }
        ));
    }

    // spec: ACTU#storage-confinement
    #[test]
    fn a_symlinked_parent_creates_nothing_outside_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("data")).unwrap();

        let err = write(dir.path(), "data/newdir/f.txt", b"evil", None).unwrap_err();

        assert!(matches!(err, ConfinedWriteError::Escape { .. }));
        assert!(
            !outside.path().join("newdir").exists(),
            "the parent walk must not create a directory the open would refuse to write in"
        );
    }

    // spec: ACTU#storage-confinement
    #[test]
    fn dotdot_inside_the_root_lands_where_the_open_would() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "sub/../sib/f.txt", b"inside", None).unwrap();
        let contents = std::fs::read_to_string(dir.path().join("sib/f.txt")).unwrap();
        assert_eq!(contents, "inside");
    }

    #[test]
    fn file_permissions_are_0640() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "secret.conf", b"key=value", None).unwrap();
        let meta = std::fs::metadata(dir.path().join("secret.conf")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o640);
    }

    #[test]
    fn overwrites_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "f.txt", b"first", None).unwrap();
        write(dir.path(), "f.txt", b"second", None).unwrap();
        let contents = std::fs::read_to_string(dir.path().join("f.txt")).unwrap();
        assert_eq!(contents, "second");
    }

    fn rel(path: &str) -> ConfinedPath {
        ConfinedPath::normalise(path).unwrap()
    }

    // spec: ACTU#storage-confinement
    #[test]
    fn inspect_tells_each_kind_of_entry_apart() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("d")).unwrap();
        std::os::unix::fs::symlink("f", dir.path().join("l")).unwrap();

        assert_eq!(
            inspect(dir.path(), &rel("f"), &[1]).unwrap(),
            ConfinedEntry::File(b"x".to_vec())
        );
        assert_eq!(
            inspect(dir.path(), &rel("f"), &[0, 2]).unwrap(),
            ConfinedEntry::FileOfOtherSize,
            "a file of no size asked for is left unread"
        );
        assert_eq!(
            inspect(dir.path(), &rel("d"), &[1]).unwrap(),
            ConfinedEntry::Directory
        );
        assert_eq!(
            inspect(dir.path(), &rel("l"), &[1]).unwrap(),
            ConfinedEntry::Other
        );
        assert_eq!(
            inspect(dir.path(), &rel("none"), &[1]).unwrap(),
            ConfinedEntry::Absent
        );
        assert_eq!(
            inspect(dir.path(), &rel("none/deeper"), &[1]).unwrap(),
            ConfinedEntry::Absent
        );
        assert_eq!(
            inspect(dir.path(), &rel("f/beneath"), &[1]).unwrap(),
            ConfinedEntry::BeneathNonDirectory
        );
    }

    // spec: ACTU#storage-confinement
    #[test]
    fn nothing_resolves_through_a_symlinked_directory() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("f"), b"outside").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();

        assert_eq!(
            inspect(dir.path(), &rel("link/f"), &[1]).unwrap(),
            ConfinedEntry::BeneathNonDirectory
        );
        assert!(replace(dir.path(), &rel("link/f"), b"evil", me()).is_err());
        assert!(unlink(dir.path(), &rel("link/f")).is_err());
        assert!(mkdir(dir.path(), &rel("link/new"), me()).is_err());
        assert_eq!(std::fs::read(outside.path().join("f")).unwrap(), b"outside");
        assert!(!outside.path().join("new").exists());
    }

    // spec: ACTU#bringing-a-directory-in-line
    #[test]
    fn replace_swaps_the_whole_file_and_leaves_nothing_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f"), b"before").unwrap();
        let reader = std::fs::File::open(dir.path().join("f")).unwrap();

        replace(dir.path(), &rel("f"), b"after", me()).unwrap();

        assert_eq!(std::fs::read(dir.path().join("f")).unwrap(), b"after");
        let mut held = String::new();
        std::io::Read::read_to_string(&mut &reader, &mut held).unwrap();
        assert_eq!(
            held, "before",
            "a reader holding the old file still reads it whole"
        );
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(names.len(), 1);
    }

    // spec: ACTU#bringing-a-directory-in-line
    #[test]
    fn replace_leaves_a_file_named_like_a_staging_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".f.seedling-new"), b"the app's").unwrap();

        replace(dir.path(), &rel("f"), b"declared", me()).unwrap();

        assert_eq!(std::fs::read(dir.path().join("f")).unwrap(), b"declared");
        assert_eq!(
            std::fs::read(dir.path().join(".f.seedling-new")).unwrap(),
            b"the app's"
        );
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(names.len(), 2);
    }

    #[test]
    fn replace_refuses_a_missing_parent() {
        let dir = tempfile::tempdir().unwrap();
        assert!(replace(dir.path(), &rel("a/f"), b"x", me()).is_err());
        assert!(!dir.path().join("a").exists());
    }

    #[test]
    fn rmdir_removes_only_an_empty_directory() {
        let dir = tempfile::tempdir().unwrap();
        mkdir(dir.path(), &rel("empty"), me()).unwrap();
        mkdir(dir.path(), &rel("full"), me()).unwrap();
        std::fs::write(dir.path().join("full/f"), b"x").unwrap();
        std::fs::write(dir.path().join("file"), b"x").unwrap();

        assert_eq!(
            rmdir(dir.path(), &rel("empty")).unwrap(),
            RmdirOutcome::Removed
        );
        assert_eq!(
            rmdir(dir.path(), &rel("full")).unwrap(),
            RmdirOutcome::NotEmpty
        );
        assert_eq!(
            rmdir(dir.path(), &rel("file")).unwrap(),
            RmdirOutcome::NotADirectory
        );
        assert_eq!(
            rmdir(dir.path(), &rel("gone")).unwrap(),
            RmdirOutcome::NotADirectory
        );
    }

    #[test]
    fn unlink_refuses_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        mkdir(dir.path(), &rel("d"), me()).unwrap();
        assert!(unlink(dir.path(), &rel("d")).is_err());
        assert!(dir.path().join("d").is_dir());
    }

    #[tokio::test]
    async fn async_write_works() {
        let dir = tempfile::tempdir().unwrap();
        write_async(dir.path(), "/a/b.txt", b"async", None)
            .await
            .unwrap();
        let contents = std::fs::read_to_string(dir.path().join("a/b.txt")).unwrap();
        assert_eq!(contents, "async");
    }

    // spec: RT#volume-writes
    #[test]
    fn a_write_with_its_own_owner_leaves_the_file_as_created() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a/f", b"x", Some(me())).unwrap();
        let mine = (me().uid, me().gid);
        assert_eq!(owner_of(&dir.path().join("a")), mine);
        assert_eq!(owner_of(&dir.path().join("a/f")), mine);
    }

    // spec: ACTU#volume-ownership
    #[test]
    fn owning_an_existing_entry_skips_symlinks_and_absent_paths() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("d")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();

        assert!(own_existing(dir.path(), &rel("f"), me()).unwrap());
        assert!(own_existing(dir.path(), &rel("d"), me()).unwrap());
        assert!(!own_existing(dir.path(), &rel("link"), me()).unwrap());
        assert!(!own_existing(dir.path(), &rel("link/x"), me()).unwrap());
        assert!(!own_existing(dir.path(), &rel("absent"), me()).unwrap());
    }

    // spec: ACTU#volume-ownership
    #[test]
    fn owning_a_root_refuses_a_symlink_standing_at_it() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = dir.path().join("vol");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        assert!(own_root(&link, me()).is_err());
        own_root(outside.path(), me()).unwrap();
    }

    // spec: VOL#ownership
    // spec: RT#volume-writes
    #[test]
    #[ignore = "needs CAP_CHOWN over IDs 10001 and 10002, as root or under `podman unshare`"]
    fn a_write_owns_the_file_and_the_directories_it_made_but_not_those_it_found() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("found")).unwrap();
        write(dir.path(), "found/made/f", b"x", Some(OTHER)).unwrap();
        let other = (OTHER.uid, OTHER.gid);
        assert_eq!(owner_of(&dir.path().join("found")), (me().uid, me().gid));
        assert_eq!(owner_of(&dir.path().join("found/made")), other);
        assert_eq!(owner_of(&dir.path().join("found/made/f")), other);
        let mode = std::fs::metadata(dir.path().join("found/made/f"))
            .unwrap()
            .mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    // spec: ACTU#volume-ownership
    #[test]
    #[ignore = "needs CAP_CHOWN over IDs 10001 and 10002, as root or under `podman unshare`"]
    fn replacing_and_making_directories_give_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f"), b"before").unwrap();
        replace(dir.path(), &rel("f"), b"after", OTHER).unwrap();
        mkdir(dir.path(), &rel("d"), OTHER).unwrap();
        let other = (OTHER.uid, OTHER.gid);
        assert_eq!(owner_of(&dir.path().join("f")), other);
        assert_eq!(owner_of(&dir.path().join("d")), other);
        assert_eq!(std::fs::read(dir.path().join("f")).unwrap(), b"after");
    }

    // spec: ACTU#volume-ownership
    #[test]
    #[ignore = "needs CAP_CHOWN over IDs 10001 and 10002, as root or under `podman unshare`"]
    fn owning_an_existing_entry_and_a_root_gives_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f"), b"x").unwrap();
        assert!(own_existing(dir.path(), &rel("f"), OTHER).unwrap());
        own_root(dir.path(), OTHER).unwrap();
        let other = (OTHER.uid, OTHER.gid);
        assert_eq!(owner_of(&dir.path().join("f")), other);
        assert_eq!(owner_of(dir.path()), other);
    }

    // spec: PGCL#images
    #[test]
    #[ignore = "needs CAP_CHOWN over IDs 10001 and 10002, as root or under `podman unshare`"]
    fn giving_a_tree_gives_everything_in_it_and_nothing_a_symlink_names() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("f"), b"x").unwrap();
        let root = dir.path().join("data");
        std::fs::create_dir_all(root.join("base/1")).unwrap();
        std::fs::write(root.join("base/1/f"), b"x").unwrap();
        std::fs::write(root.join("PG_VERSION"), b"18").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("base/out")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("f"), root.join("out-file")).unwrap();

        give_tree(&root, OTHER.uid, OTHER.gid).unwrap();

        let other = (OTHER.uid, OTHER.gid);
        for path in [
            "",
            "base",
            "base/1",
            "base/1/f",
            "PG_VERSION",
            "base/out",
            "out-file",
        ] {
            assert_eq!(owner_of(&root.join(path)), other, "{path}");
        }
        let mine = (me().uid, me().gid);
        assert_eq!(owner_of(outside.path()), mine);
        assert_eq!(owner_of(&outside.path().join("f")), mine);
    }

    #[test]
    fn giving_a_tree_refuses_a_symlink_standing_at_its_root() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = dir.path().join("data");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        assert!(give_tree(&link, me().uid, me().gid).is_err());
    }

    /// Both outcomes reach the `chownat`: with `CAP_CHOWN` over `OTHER` the
    /// write goes through, and without it the kernel refuses the chown. The
    /// tests above that assert the owner afterwards need the capability and
    /// are ignored without it; this one holds either way, so the syscall the
    /// ownership rests on is exercised wherever the suite runs.
    // spec: RT#volume-writes
    #[test]
    fn a_write_that_cannot_take_the_owner_leaves_the_old_contents() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("f"), b"before").unwrap();
        match write(dir.path(), "f", b"after", Some(OTHER)) {
            Ok(()) => {
                assert_eq!(owner_of(&dir.path().join("f")), (OTHER.uid, OTHER.gid));
                assert_eq!(std::fs::read(dir.path().join("f")).unwrap(), b"after");
            }
            Err(ConfinedWriteError::Io { source, .. }) => {
                assert_eq!(source.kind(), std::io::ErrorKind::PermissionDenied);
                assert_eq!(std::fs::read(dir.path().join("f")).unwrap(), b"before");
            }
            Err(e) => panic!("unexpected error: {e}"),
        }
    }

    /// As above: owning a root the test cannot give away is refused rather
    /// than passing silently, so the early return in [`own`] is not the only
    /// path the suite ever takes.
    // spec: ACTU#volume-ownership
    #[test]
    fn owning_a_root_as_another_user_reaches_the_chown() {
        let dir = tempfile::tempdir().unwrap();
        match own_root(dir.path(), OTHER) {
            Ok(()) => assert_eq!(owner_of(dir.path()), (OTHER.uid, OTHER.gid)),
            Err(ConfinedWriteError::Io { source, .. }) => {
                assert_eq!(source.kind(), std::io::ErrorKind::PermissionDenied);
                assert_eq!(owner_of(dir.path()), (me().uid, me().gid));
            }
            Err(e) => panic!("unexpected error: {e}"),
        }
    }
}
