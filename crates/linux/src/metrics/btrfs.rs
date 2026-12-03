//! A volume's use as the BTRFS quota group of its subvolume accounts it, read
//! from the filesystem's sysfs directory. Nothing here turns quotas on or reads
//! through files.

use std::{
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path,
};

use super::proc::single_u64;
use crate::volume_storage::is_btrfs;

/// The inode number of the root directory of every subvolume.
const SUBVOLUME_ROOT_INODE: u64 = 256;

const BTRFS_IOC_INO_LOOKUP: u64 = 0xd000_9412;
const BTRFS_IOC_FS_INFO: u64 = 0x8400_941f;

#[repr(C)]
struct InoLookupArgs {
    treeid: u64,
    objectid: u64,
    name: [u8; 4080],
}

#[repr(C)]
struct FsInfoArgs {
    max_id: u64,
    num_devices: u64,
    fsid: [u8; 16],
    nodesize: u32,
    sectorsize: u32,
    clone_alignment: u32,
    csum_type: u16,
    csum_size: u16,
    flags: u64,
    generation: u64,
    metadata_uuid: [u8; 16],
    reserved: [u8; 944],
}

const _: () = assert!(size_of::<InoLookupArgs>() == 4096);
const _: () = assert!(size_of::<FsInfoArgs>() == 1024);

/// The ID of the subvolume whose root is `file`'s directory, and the UUID of
/// the filesystem holding it.
fn subvolume_and_filesystem(file: &std::fs::File) -> Result<(u64, String), String> {
    let mut lookup = InoLookupArgs {
        treeid: 0,
        objectid: SUBVOLUME_ROOT_INODE,
        name: [0; 4080],
    };
    // SAFETY: the descriptor is open for the call, `lookup` is a writable
    // `btrfs_ioctl_ino_lookup_args` of the size the request encodes, and the
    // kernel writes within it.
    let status = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            BTRFS_IOC_INO_LOOKUP as _,
            &mut lookup as *mut InoLookupArgs,
        )
    };
    if status < 0 {
        return Err(format!(
            "cannot look up the subvolume: {}",
            std::io::Error::last_os_error()
        ));
    }

    let mut info = FsInfoArgs {
        max_id: 0,
        num_devices: 0,
        fsid: [0; 16],
        nodesize: 0,
        sectorsize: 0,
        clone_alignment: 0,
        csum_type: 0,
        csum_size: 0,
        flags: 0,
        generation: 0,
        metadata_uuid: [0; 16],
        reserved: [0; 944],
    };
    // SAFETY: as above, with a writable `btrfs_ioctl_fs_info_args`.
    let status = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            BTRFS_IOC_FS_INFO as _,
            &mut info as *mut FsInfoArgs,
        )
    };
    if status < 0 {
        return Err(format!(
            "cannot read the filesystem's UUID: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok((lookup.treeid, uuid_text(&info.fsid)))
}

fn uuid_text(bytes: &[u8; 16]) -> String {
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// The space the quota group of the subvolume at `path` references, under the
/// sysfs mounted at `sys`.
///
/// `None` where `path` is not on BTRFS, is a directory rather than a
/// subvolume's root, or its subvolume has no quota group, as it has not while
/// quotas are off.
// spec: MTR#volume-use
// spec: LINUX#metrics
pub(super) fn referenced_bytes(sys: &Path, path: &Path) -> Result<Option<u64>, String> {
    let on_btrfs = is_btrfs(path)
        .map_err(|e| format!("cannot tell the filesystem of {}: {e}", path.display()))?;
    if !on_btrfs {
        return Ok(None);
    }
    let metadata =
        std::fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if metadata.ino() != SUBVOLUME_ROOT_INODE {
        return Ok(None);
    }
    let file =
        std::fs::File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let (subvolume, fsid) = subvolume_and_filesystem(&file)?;
    qgroup_referenced(sys, &fsid, subvolume)
}

/// What `<sys>/fs/btrfs/<fsid>/qgroups/0_<subvolume>/referenced` holds.
fn qgroup_referenced(sys: &Path, fsid: &str, subvolume: u64) -> Result<Option<u64>, String> {
    let filesystem = sys.join("fs/btrfs").join(fsid);
    if !filesystem.is_dir() {
        return Err(format!(
            "the filesystem {fsid} has no directory in sysfs at {}",
            filesystem.display()
        ));
    }
    let file = filesystem
        .join("qgroups")
        .join(format!("0_{subvolume}"))
        .join("referenced");
    match std::fs::read_to_string(&file) {
        Ok(text) => single_u64(&text)
            .map(Some)
            .map_err(|e| format!("{} is unreadable: {e}", file.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", file.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FSID: &str = "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9";

    fn sysfs_with(qgroup: Option<(u64, &str)>) -> tempfile::TempDir {
        let sys = tempfile::tempdir().unwrap();
        let filesystem = sys.path().join("fs/btrfs").join(FSID);
        std::fs::create_dir_all(&filesystem).unwrap();
        if let Some((subvolume, body)) = qgroup {
            let group = filesystem.join("qgroups").join(format!("0_{subvolume}"));
            std::fs::create_dir_all(&group).unwrap();
            std::fs::write(group.join("referenced"), body).unwrap();
        }
        sys
    }

    #[test]
    fn a_filesystems_uuid_is_written_in_the_form_sysfs_names_it() {
        let bytes = [
            0x0a, 0x1b, 0x2c, 0x3d, 0x4e, 0x5f, 0x60, 0x71, 0x82, 0x93, 0xa4, 0xb5, 0xc6, 0xd7,
            0xe8, 0xf9,
        ];
        assert_eq!(uuid_text(&bytes), FSID);
    }

    // spec: MTR#volume-use
    #[test]
    fn a_quota_groups_referenced_space_is_the_volumes_use() {
        let sys = sysfs_with(Some((258, "1048576\n")));
        assert_eq!(
            qgroup_referenced(sys.path(), FSID, 258).unwrap(),
            Some(1_048_576)
        );
    }

    // spec: MTR#volume-use
    #[test]
    fn a_subvolume_without_a_quota_group_has_no_use() {
        let sys = sysfs_with(None);
        assert_eq!(qgroup_referenced(sys.path(), FSID, 258).unwrap(), None);
        let sys = sysfs_with(Some((259, "5\n")));
        assert_eq!(qgroup_referenced(sys.path(), FSID, 258).unwrap(), None);
    }

    // spec: MTR#volume-use
    #[test]
    fn an_unparsable_referenced_figure_is_an_error_not_zero() {
        let sys = sysfs_with(Some((258, "lots\n")));
        assert!(qgroup_referenced(sys.path(), FSID, 258).is_err());
    }

    #[test]
    fn a_filesystem_absent_from_sysfs_is_an_error_not_no_use() {
        let sys = tempfile::tempdir().unwrap();
        assert!(qgroup_referenced(sys.path(), FSID, 258).is_err());
    }

    // spec: MTR#volume-use
    #[test]
    fn a_plain_directory_has_no_use() {
        let dir = tempfile::tempdir().unwrap();
        let sys = sysfs_with(None);
        assert_eq!(referenced_bytes(sys.path(), dir.path()).unwrap(), None);
    }
}
