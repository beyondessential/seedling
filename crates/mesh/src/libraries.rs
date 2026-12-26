//! Which of the libraries this process runs with the host has since replaced.

use std::{collections::BTreeSet, fs, io};

/// The file names of the libraries this process has loaded whose files are no
/// longer the ones on the host.
// spec: MPRC#versions
pub fn replaced() -> io::Result<BTreeSet<String>> {
    Ok(replaced_in(&fs::read_to_string("/proc/self/maps")?))
}

/// Each line of the map ends with the path of the file it is of, if any, and
/// the kernel marks one that has been deleted. A package's new file is put in
/// the place of the old, which deletes that one.
fn replaced_in(maps: &str) -> BTreeSet<String> {
    maps.lines()
        .filter_map(|line| {
            let path = line.get(line.find('/')?..)?.strip_suffix(" (deleted)")?;
            let (_, name) = path.rsplit_once('/')?;
            let is_library = name.ends_with(".so") || name.contains(".so.");
            is_library.then(|| name.to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: MPRC#versions
    #[test]
    fn only_libraries_whose_files_are_gone_count() {
        let maps = "\
63b0df731000-63b0e0362000 r--p 00000000 00:22 180849     /usr/bin/seedling-mesh (deleted)
70a1b2000000-70a1b2028000 r--p 00000000 00:22 5123       /usr/lib/x86_64-linux-gnu/libc.so.6 (deleted)
70a1b2028000-70a1b21b0000 r-xp 00028000 00:22 5123       /usr/lib/x86_64-linux-gnu/libc.so.6 (deleted)
70a1b2400000-70a1b2410000 r-xp 00000000 00:22 5200       /usr/lib/x86_64-linux-gnu/libgcc_s.so.1
70a1b2500000-70a1b2501000 rw-s 00000000 00:01 77         /dev/zero (deleted)
70a1b2600000-70a1b2601000 rw-p 00000000 00:00 0
7ffd11000000-7ffd11021000 rw-p 00000000 00:00 0          [stack]
";
        let replaced = replaced_in(maps);
        assert_eq!(replaced.iter().collect::<Vec<_>>(), ["libc.so.6"]);
    }

    #[test]
    fn its_own_map_can_be_read() {
        assert!(replaced().is_ok());
    }
}
