//! The modes of files only the daemon's own user may read, and of the
//! directories that hold them.
//!
//! Unix permission bits throughout: the daemon runs on Unix hosts only, so the
//! other platforms the crate builds for never reach these.

use std::{
    fs::{File, Metadata, OpenOptions},
    io,
    path::Path,
};

/// The mode of `path` when its group or others have any access to it, which a
/// private file must not give them; `None` when it is private.
// spec: INFRA#file-permissions
#[cfg(unix)]
pub fn exposed_mode(path: &Path) -> io::Result<Option<u32>> {
    use std::os::unix::fs::PermissionsExt;
    let mode = path.metadata()?.permissions().mode() & 0o777;
    Ok((mode & 0o077 != 0).then_some(mode))
}

#[cfg(not(unix))]
pub fn exposed_mode(_path: &Path) -> io::Result<Option<u32>> {
    todo!("private file modes on a platform without Unix permissions")
}

/// Ready the database file at `path` for opening: create it empty and private
/// when it does not exist, and refuse it when it does and is exposed.
// spec: INFRA#file-permissions
pub fn prepare_private_database(path: &Path) -> io::Result<()> {
    if !path.try_exists()? {
        // SQLite creates the journal, WAL and shared-memory files with the
        // database file's own mode, so creating it owner-only here makes them
        // owner-only from creation too.
        return seedling_protocol::keys::write_new_private_file(path, &[]);
    }
    match exposed_mode(path)? {
        Some(mode) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "database file {} has insecure permissions (0{mode:o}); expected 0600",
                path.display()
            ),
        )),
        None => Ok(()),
    }
}

/// Give the directory at `path` to its owner, and let its group read it.
#[cfg(unix)]
pub(crate) fn restrict_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o750))
}

#[cfg(not(unix))]
pub(crate) fn restrict_dir(_path: &Path) -> io::Result<()> {
    todo!("private directory modes on a platform without Unix permissions")
}

/// Open `path` for appending, creating it readable and writable by its owner
/// alone when it does not exist.
#[cfg(unix)]
pub(crate) fn open_private_append(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
pub(crate) fn open_private_append(_path: &Path) -> io::Result<File> {
    todo!("private file modes on a platform without Unix permissions")
}

/// Create the directory at `path`, and any above it that is missing, readable
/// and writable by its owner alone.
#[cfg(unix)]
pub fn create_private_dir_all(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

#[cfg(not(unix))]
pub fn create_private_dir_all(_path: &Path) -> io::Result<()> {
    todo!("private directory modes on a platform without Unix permissions")
}

/// Write `contents` to a new file at `path`, readable and writable by its
/// owner alone. Fails when `path` exists.
#[cfg(unix)]
pub(crate) fn write_private_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(contents)
}

#[cfg(not(unix))]
pub(crate) fn write_private_file(_path: &Path, _contents: &[u8]) -> io::Result<()> {
    todo!("private file modes on a platform without Unix permissions")
}

/// What identifies the file `meta` describes, so a file renamed away and
/// replaced at the same path can be told from the one opened there.
#[cfg(unix)]
pub(crate) fn file_identity(meta: &Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.ino()
}

#[cfg(not(unix))]
pub(crate) fn file_identity(_meta: &Metadata) -> u64 {
    todo!("file identity on a platform without inodes")
}

/// Whether anything is at `path`, a link included, so that a link planted where
/// a private file belongs is never written through.
pub fn exists(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Write `contents` to `path` readable and writable by its owner alone, such
/// that once this returns the file survives a crash, and before then `path`
/// holds either nothing or what it held before.
///
/// The contents go to a temporary file beside `path`, which is synced and
/// renamed over it, and the directory is synced after the rename.
// spec: INFRA#file-permissions
#[cfg(unix)]
pub(crate) fn write_private_file_durably(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let temporary = temporary_path(path);
    remove_if_present(&temporary)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(contents)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)?;
    sync_parent(path)
}

#[cfg(not(unix))]
pub(crate) fn write_private_file_durably(_path: &Path, _contents: &[u8]) -> io::Result<()> {
    todo!("private file modes on a platform without Unix permissions")
}

/// Remove `path` such that the removal survives a crash once this returns.
pub(crate) fn remove_durably(path: &Path) -> io::Result<()> {
    std::fs::remove_file(path)?;
    sync_parent(path)
}

/// The temporary file [`write_private_file_durably`] writes before renaming it
/// over `path`.
pub(crate) fn temporary_path(path: &Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    name.into()
}

/// Remove `path`, if anything is there.
pub fn remove_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn sync_parent(path: &Path) -> io::Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    File::open(parent)?.sync_all()
}
