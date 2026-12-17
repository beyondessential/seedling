//! The host's user database on Linux: the name service switch for lookups, the
//! subordinate ID files, glibc's password file lock, and systemd's user record
//! drop-ins in `/run/userdb/` for publishing ID ranges.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write as _},
    os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    sync::Mutex,
};

use nix::{
    errno::Errno,
    unistd::{Group, User},
};
use seedling_core::runtime::id_ranges::{TakenIds, UserDatabase};

/// Where systemd reads runtime user record drop-ins from.
// spec: LINUX#container-id-ranges
pub const USERDB_DIR: &str = "/run/userdb";

unsafe extern "C" {
    fn lckpwdf() -> libc::c_int;
    fn ulckpwdf() -> libc::c_int;
}

/// The host's password file lock, released when dropped.
struct PasswordFileLock;

impl Drop for PasswordFileLock {
    fn drop(&mut self) {
        // SAFETY: ulckpwdf takes no arguments and only releases the lock this
        // process took with lckpwdf.
        if unsafe { ulckpwdf() } != 0 {
            tracing::warn!(
                "cannot release the password file lock: {}",
                io::Error::last_os_error()
            );
        }
    }
}

/// The user database of the host this daemon runs on.
pub struct HostUserDatabase {
    dir: PathBuf,
    subuid: PathBuf,
    subgid: PathBuf,
    nsswitch: PathBuf,
}

impl Default for HostUserDatabase {
    fn default() -> Self {
        Self {
            dir: PathBuf::from(USERDB_DIR),
            subuid: PathBuf::from("/etc/subuid"),
            subgid: PathBuf::from("/etc/subgid"),
            nsswitch: PathBuf::from("/etc/nsswitch.conf"),
        }
    }
}

impl HostUserDatabase {
    fn paths(&self, name: &str, base: u32) -> [PathBuf; 5] {
        [
            self.dir.join(format!("{name}.user")),
            self.dir.join(format!("{name}.group")),
            self.dir.join(format!("{base}.user")),
            self.dir.join(format!("{base}.group")),
            self.dir.join(format!("{name}:{name}.membership")),
        ]
    }
}

/// Write `contents` to `path` world-readable, replacing it in one step.
fn write_replacing(path: &Path, contents: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("seedling-tmp");
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(&tmp)?;
    file.write_all(contents)?;
    file.sync_all()?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644))?;
    fs::rename(&tmp, path)
}

/// Point `link` at `target`, replacing whatever stands at `link` in one step.
fn link_replacing(target: &str, link: &Path) -> io::Result<()> {
    let tmp = link.with_extension("seedling-tmp");
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    symlink(target, &tmp)?;
    fs::rename(&tmp, link)
}

/// The subordinate ID ranges a `/etc/subuid`-style file lists, as
/// `(first, count)`. A missing file lists none; a line that does not parse is
/// skipped, as the tools that read the file skip it.
// spec: LINUX#container-id-ranges
pub fn parse_subordinate_ids(contents: &str) -> Vec<(u32, u32)> {
    contents
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let mut parts = line.split(':');
            let _owner = parts.next()?;
            let first = parts.next()?.trim().parse::<u32>().ok()?;
            let count = parts.next()?.trim().parse::<u32>().ok()?;
            Some((first, count))
        })
        .collect()
}

/// Whether the name service switch configuration has both the `passwd` and
/// the `group` database consult systemd's user database (the `systemd`
/// service), through which the records in [`USERDB_DIR`] resolve.
// spec: LINUX#user-namespace-facilities
pub fn nsswitch_consults_systemd(contents: &str) -> bool {
    let consults = |database: &str| {
        contents.lines().any(|line| {
            let line = line.split('#').next().unwrap_or_default();
            let Some((name, services)) = line.split_once(':') else {
                return false;
            };
            name.trim() == database
                && services
                    .split_whitespace()
                    .filter(|service| !service.starts_with('['))
                    .any(|service| service == "systemd")
        })
    };
    consults("passwd") && consults("group")
}

fn read_subordinate_ids(path: &Path, taken: &mut TakenIds) -> Result<(), String> {
    match fs::read_to_string(path) {
        Ok(contents) => {
            for (first, count) in parse_subordinate_ids(&contents) {
                taken.add(first, count);
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("reading {}: {e}", path.display())),
    }
}

/// Held across each enumeration of the host's users and groups: the
/// enumeration functions keep one cursor for the whole process, and the
/// password file lock does not keep this process's own threads apart.
static ENUMERATION: Mutex<()> = Mutex::new(());

/// Every user ID and primary group ID, then every group ID, the name service
/// switch enumerates.
///
/// The enumeration functions report the end and an error alike with a null
/// entry, told apart only by `errno`; an error is returned as one, so a
/// database that could not be read in full is never taken for one holding
/// fewer IDs.
fn enumerate_ids(taken: &mut TakenIds) -> Result<(), String> {
    let _enumeration = ENUMERATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: the enumeration functions keep process-wide state, which this
    // daemon touches only here, under `ENUMERATION`, so on one thread at a
    // time; each returned pointer is read before the next call.
    unsafe {
        libc::setpwent();
        let users = loop {
            Errno::clear();
            let entry = libc::getpwent();
            if entry.is_null() {
                break match Errno::last() {
                    Errno::UnknownErrno | Errno::ENOENT => Ok(()),
                    e => Err(format!("enumerating users: {e}")),
                };
            }
            taken.add_id((*entry).pw_uid);
            // A user's primary group is held even where the group database
            // lists no entry for it.
            taken.add_id((*entry).pw_gid);
        };
        libc::endpwent();
        users?;

        libc::setgrent();
        let groups = loop {
            Errno::clear();
            let entry = libc::getgrent();
            if entry.is_null() {
                break match Errno::last() {
                    Errno::UnknownErrno | Errno::ENOENT => Ok(()),
                    e => Err(format!("enumerating groups: {e}")),
                };
            }
            taken.add_id((*entry).gr_gid);
        };
        libc::endgrent();
        groups
    }
}

impl UserDatabase for HostUserDatabase {
    // spec: LINUX#container-id-ranges
    fn lock(&self) -> io::Result<Box<dyn std::any::Any>> {
        // SAFETY: lckpwdf takes no arguments; it waits for, then takes, the
        // host's password file lock.
        if unsafe { lckpwdf() } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Box::new(PasswordFileLock))
    }

    // spec: LINUX#container-id-ranges
    fn taken(&self) -> Result<TakenIds, String> {
        let mut taken = TakenIds::new();
        enumerate_ids(&mut taken)?;
        read_subordinate_ids(&self.subuid, &mut taken)?;
        read_subordinate_ids(&self.subgid, &mut taken)?;
        Ok(taken)
    }

    // spec: LINUX#container-id-ranges
    fn name_resolves(&self, name: &str) -> Result<bool, String> {
        let user = User::from_name(name).map_err(|e| format!("looking up user {name}: {e}"))?;
        if user.is_some() {
            return Ok(true);
        }
        let group = Group::from_name(name).map_err(|e| format!("looking up group {name}: {e}"))?;
        Ok(group.is_some())
    }

    fn uid_name(&self, uid: u32) -> Result<Option<String>, String> {
        User::from_uid(uid.into())
            .map(|user| user.map(|u| u.name))
            .map_err(|e| format!("looking up user {uid}: {e}"))
    }

    fn gid_name(&self, gid: u32) -> Result<Option<String>, String> {
        Group::from_gid(gid.into())
            .map(|group| group.map(|g| g.name))
            .map_err(|e| format!("looking up group {gid}: {e}"))
    }

    // spec: LINUX#user-namespace-facilities
    fn consults_published_records(&self) -> Result<bool, String> {
        let contents = fs::read_to_string(&self.nsswitch)
            .map_err(|e| format!("reading {}: {e}", self.nsswitch.display()))?;
        Ok(nsswitch_consults_systemd(&contents))
    }

    // spec: LINUX#container-id-ranges
    fn publish(&self, name: &str, base: u32) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let user = serde_json::json!({
            "userName": name,
            "uid": base,
            "gid": base,
            "disposition": "container",
            "realName": "Seedling container ID range",
            "homeDirectory": "/",
            "shell": "/usr/sbin/nologin",
            "locked": true,
        });
        let group = serde_json::json!({
            "groupName": name,
            "gid": base,
            "disposition": "container",
        });
        let [user_path, group_path, uid_link, gid_link, membership] = self.paths(name, base);
        write_replacing(&user_path, format!("{user}\n").as_bytes())?;
        write_replacing(&group_path, format!("{group}\n").as_bytes())?;
        write_replacing(&membership, b"{}\n")?;
        link_replacing(&format!("{name}.user"), &uid_link)?;
        link_replacing(&format!("{name}.group"), &gid_link)?;
        Ok(())
    }

    // spec: LINUX#container-id-ranges
    fn unpublish(&self, name: &str, base: u32) -> io::Result<()> {
        let [user_path, group_path, uid_link, gid_link, membership] = self.paths(name, base);
        // A link under the range's first ID is removed only while it points at
        // this record, so one another publisher has put there since stays.
        for (link, target) in [(uid_link, "user"), (gid_link, "group")] {
            match fs::read_link(&link) {
                Ok(points_at) if points_at == Path::new(&format!("{name}.{target}")) => {
                    remove_if_present(&link)?;
                }
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                // Not a link, so not one this runtime wrote.
                Err(e) if e.kind() == io::ErrorKind::InvalidInput => {}
                Err(e) => return Err(e),
            }
        }
        for path in [membership, user_path, group_path] {
            remove_if_present(&path)?;
        }
        Ok(())
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests;
