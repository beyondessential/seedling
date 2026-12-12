//! Whether a filesystem can be mounted through an ID mapping: a clone of the
//! mount at a path is given an ID mapping from a throwaway user namespace, and
//! the kernel's answer is the filesystem's.

use std::{
    ffi::CStr,
    fs::File,
    io,
    os::fd::{AsRawFd as _, OwnedFd},
    os::unix::process::CommandExt as _,
    path::Path,
    process::{Child, Command, Stdio},
};

use rustix::mount::{OpenTreeFlags, open_tree};
use seedling_core::system::volume_store::Mappability;

/// `MOUNT_ATTR_IDMAP`, from `linux/mount.h`.
const MOUNT_ATTR_IDMAP: u64 = 0x0010_0000;

/// `struct mount_attr`, from `linux/mount.h`.
#[repr(C)]
struct MountAttr {
    attr_set: u64,
    attr_clr: u64,
    propagation: u64,
    userns_fd: u64,
}

/// A child process in a user namespace of its own, killed when dropped.
struct UsernsHolder(Child);

impl Drop for UsernsHolder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A user namespace, held open by its file, mapping one ID onto the overflow
/// ID. What it maps does not matter: only whether the filesystem accepts a
/// mapping at all.
fn throwaway_user_namespace() -> io::Result<File> {
    let mut command = Command::new("sleep");
    command
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: unshare(2) is async-signal-safe, and the closure touches no
    // memory of the parent.
    unsafe {
        command.pre_exec(|| {
            if libc::unshare(libc::CLONE_NEWUSER) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let holder = UsernsHolder(command.spawn()?);
    let pid = holder.0.id();
    std::fs::write(format!("/proc/{pid}/uid_map"), "0 65534 1\n")?;
    std::fs::write(format!("/proc/{pid}/gid_map"), "0 65534 1\n")?;
    File::open(format!("/proc/{pid}/ns/user"))
}

/// The name of a filesystem type, from its `statfs` magic number.
fn fstype_name(magic: i64) -> String {
    let name = match magic {
        0x6969 => "nfs",
        0xff53_4d42 => "cifs",
        0xfe53_4d42 => "smb2",
        0x6573_5546 => "fuse",
        0x00c3_6400 => "ceph",
        0x0102_1997 => "9p",
        0x9123_683e => "btrfs",
        0x0102_1994 => "tmpfs",
        0xef53 => "ext4",
        0x5846_5342 => "xfs",
        0x794c_7630 => "overlay",
        _ => return format!("unknown (0x{magic:x})"),
    };
    name.to_owned()
}

/// Whether the filesystem holding `path` can be mounted through an ID mapping.
// spec: LINUX#user-namespace-facilities
// spec: ACTU#volume-mounts
pub fn probe(path: &Path) -> io::Result<Mappability> {
    let tree: OwnedFd = open_tree(
        rustix::fs::CWD,
        path,
        OpenTreeFlags::OPEN_TREE_CLONE | OpenTreeFlags::OPEN_TREE_CLOEXEC,
    )?;
    let userns = throwaway_user_namespace()?;
    let attr = MountAttr {
        attr_set: MOUNT_ATTR_IDMAP,
        attr_clr: 0,
        propagation: 0,
        userns_fd: userns.as_raw_fd() as u64,
    };
    let empty: &CStr = c"";
    // SAFETY: mount_setattr(2) reads `size_of::<MountAttr>()` bytes from a
    // live `MountAttr` laid out as the kernel's `struct mount_attr`, and the
    // path is a NUL-terminated empty string.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            tree.as_raw_fd(),
            empty.as_ptr(),
            libc::AT_EMPTY_PATH,
            &attr as *const MountAttr,
            std::mem::size_of::<MountAttr>(),
        )
    };
    if rc == 0 {
        return Ok(Mappability::Mappable);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::EINVAL) {
        let stat = rustix::fs::statfs(path)?;
        return Ok(Mappability::NotMappable {
            fstype: fstype_name(stat.f_type as i64),
        });
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_network_filesystems() {
        assert_eq!(fstype_name(0x6969), "nfs");
        assert_eq!(fstype_name(0x6573_5546), "fuse");
        assert_eq!(fstype_name(0x1234), "unknown (0x1234)");
    }

    // Needs root, for open_tree and the ID mapping.
    // spec: ACTU#volume-mounts
    #[test]
    #[ignore = "needs root"]
    fn a_tmpfs_directory_is_mappable() {
        let dir = tempfile::tempdir_in("/dev/shm").unwrap();
        assert_eq!(probe(dir.path()).unwrap(), Mappability::Mappable);
    }
}
