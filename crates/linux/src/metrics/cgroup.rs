//! What a supervised unit's resource-control group says it has used.

use std::{
    collections::{HashMap, VecDeque},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use seedling_core::system::metrics::UnitUse;

use super::proc::single_u64;

/// The group the runtime's slices nest within, and how many levels below it a
/// unit's group can be: the runtime's slice, its priority tier, and the unit.
const RUNTIME_SLICE: (&str, usize) = ("seedling.slice", 4);

/// The group a unit in no slice of the runtime's is in, and how deep.
const SYSTEM_SLICE: (&str, usize) = ("system.slice", 1);

/// Where the group of each transient unit is, found by name below the groups a
/// unit of the runtime can be in.
///
/// The groups are walked once and every unit found is remembered, so a sampling
/// run reading many units walks them once rather than once per unit. A unit
/// not found where it was remembered, or not remembered, has the groups walked
/// again.
#[derive(Debug)]
pub(super) struct UnitGroups {
    root: PathBuf,
    found: Mutex<HashMap<OsString, PathBuf>>,
}

impl UnitGroups {
    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            root,
            found: Mutex::default(),
        }
    }

    /// The directory of the group of the unit `unit`.
    // spec: LINUX#metrics
    pub(super) fn find(&self, unit: &str) -> Result<PathBuf, String> {
        if unit.is_empty() || unit == "." || unit == ".." || unit.contains('/') {
            return Err(format!("{unit:?} is not a unit name"));
        }
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(group) = found.get(OsStr::new(unit))
            && group.is_dir()
        {
            return Ok(group.clone());
        }
        *found = unit_dirs(&self.root);
        found
            .get(OsStr::new(unit))
            .cloned()
            .ok_or_else(|| format!("{unit} has no resource-control group"))
    }
}

/// Every directory below the groups a unit of the runtime can be in, by name,
/// the runtime's slice before the system slice and nearest first. Only slices
/// are descended into, as no unit's group holds another unit's. A directory
/// that cannot be read is passed over.
fn unit_dirs(root: &Path) -> HashMap<OsString, PathBuf> {
    let mut found = HashMap::new();
    for (slice, depth) in [RUNTIME_SLICE, SYSTEM_SLICE] {
        let mut queue = VecDeque::from([(root.join(slice), 1)]);
        while let Some((dir, level)) = queue.pop_front() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                let name = entry.file_name();
                if level < depth && name.as_encoded_bytes().ends_with(b".slice") {
                    queue.push_back((entry.path(), level + 1));
                }
                found.entry(name).or_insert_with(|| entry.path());
            }
        }
    }
    found
}

/// What the group at `group` has used, across the processes in it and below
/// it.
// spec: MTR#app-metrics
pub(super) fn read_unit_use(group: &Path) -> Result<UnitUse, String> {
    let read = |file: &str| {
        std::fs::read_to_string(group.join(file))
            .map_err(|e| format!("cannot read {}: {e}", group.join(file).display()))
    };
    let cpu_seconds = cpu_usage_seconds(&read("cpu.stat")?)?;
    let memory_bytes = single_u64(&read("memory.current")?)?;
    let (io_read_bytes, io_written_bytes) = io_totals(&read("io.stat")?)?;
    Ok(UnitUse {
        cpu_seconds,
        memory_bytes,
        io_read_bytes,
        io_written_bytes,
    })
}

/// The processor time `cpu.stat` gives as `usage_usec`, in seconds.
fn cpu_usage_seconds(cpu_stat: &str) -> Result<f64, String> {
    let usec = cpu_stat
        .lines()
        .find_map(|line| line.strip_prefix("usage_usec "))
        .ok_or("cpu.stat has no usage_usec")?;
    let usec: u64 = usec
        .trim()
        .parse()
        .map_err(|e| format!("usage_usec {usec:?} is not a number: {e}"))?;
    Ok(usec as f64 / 1_000_000.0)
}

/// The bytes read and written, summed over the devices `io.stat` lists. A group
/// that has done no I/O lists none.
fn io_totals(io_stat: &str) -> Result<(u64, u64), String> {
    let (mut read, mut written) = (0u64, 0u64);
    for line in io_stat.lines().filter(|line| !line.trim().is_empty()) {
        let mut device = line.split_whitespace();
        let name = device.next().unwrap_or_default();
        let (mut rbytes, mut wbytes) = (None, None);
        for field in device {
            if let Some(value) = field.strip_prefix("rbytes=") {
                rbytes = Some(value);
            } else if let Some(value) = field.strip_prefix("wbytes=") {
                wbytes = Some(value);
            }
        }
        let figure = |value: Option<&str>, what: &str| -> Result<u64, String> {
            let value = value.ok_or_else(|| format!("io.stat gives {name} no {what}"))?;
            value.parse().map_err(|e| {
                format!("io.stat's {what} for {name}, {value:?}, is not a number: {e}")
            })
        };
        read = read
            .checked_add(figure(rbytes, "rbytes")?)
            .ok_or("io.stat's bytes read overflow")?;
        written = written
            .checked_add(figure(wbytes, "wbytes")?)
            .ok_or("io.stat's bytes written overflow")?;
    }
    Ok((read, written))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CPU_STAT: &str = "\
usage_usec 1500000
user_usec 1000000
system_usec 500000
nr_periods 0
nr_throttled 0
";

    const IO_STAT: &str = "\
8:0 rbytes=1000 wbytes=2000 rios=5 wios=6 dbytes=0 dios=0
259:0 rbytes=30 wbytes=40 rios=1 wios=2 dbytes=0 dios=0
";

    // spec: MTR#app-metrics
    #[test]
    fn processor_time_is_the_usage_in_seconds() {
        assert_eq!(cpu_usage_seconds(CPU_STAT).unwrap(), 1.5);
        assert!(cpu_usage_seconds("user_usec 5\n").is_err());
        assert!(cpu_usage_seconds("usage_usec lots\n").is_err());
    }

    // spec: MTR#app-metrics
    #[test]
    fn storage_io_is_summed_over_devices() {
        assert_eq!(io_totals(IO_STAT).unwrap(), (1030, 2040));
        assert_eq!(io_totals("").unwrap(), (0, 0));
    }

    // spec: MTR#app-metrics
    #[test]
    fn a_device_line_missing_a_figure_is_an_error_not_a_smaller_sum() {
        assert!(io_totals("8:0 rbytes=1 rios=2\n").is_err());
        assert!(io_totals("8:0 rbytes=1 wbytes=x\n").is_err());
    }

    fn group(root: &Path, relative: &str, files: &[(&str, &str)]) {
        let dir = root.join(relative);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, body) in files {
            std::fs::write(dir.join(name), body).unwrap();
        }
    }

    const FILES: [(&str, &str); 3] = [
        ("cpu.stat", CPU_STAT),
        ("memory.current", "4096\n"),
        ("io.stat", IO_STAT),
    ];

    // spec: MTR#app-metrics
    #[test]
    fn a_unit_nested_in_its_apps_slices_is_found_and_read() {
        let root = tempfile::tempdir().unwrap();
        group(
            root.path(),
            "seedling.slice/seedling-app.slice/seedling-app-normal.slice/seedling-app-web.service",
            &FILES,
        );
        group(
            root.path(),
            "seedling.slice/seedling-app.slice/seedling-app-normal.slice/seedling-app-db.service",
            &[],
        );

        let found = UnitGroups::new(root.path().to_owned())
            .find("seedling-app-web.service")
            .unwrap();
        assert_eq!(
            read_unit_use(&found).unwrap(),
            UnitUse {
                cpu_seconds: 1.5,
                memory_bytes: 4096,
                io_read_bytes: 1030,
                io_written_bytes: 2040,
            }
        );
    }

    #[test]
    fn a_unit_directly_in_the_system_slice_is_found() {
        let root = tempfile::tempdir().unwrap();
        group(root.path(), "system.slice/seedling-x.service", &FILES);
        assert!(
            UnitGroups::new(root.path().to_owned())
                .find("seedling-x.service")
                .is_ok()
        );
    }

    // spec: MTR#app-metrics
    #[test]
    fn a_unit_with_no_group_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        group(root.path(), "seedling.slice/seedling-infra.slice", &[]);
        let groups = UnitGroups::new(root.path().to_owned());
        assert!(groups.find("seedling-gone.service").is_err());
        assert!(groups.find("../etc").is_err());
        assert!(groups.find("").is_err());
    }

    // spec: MTR#app-metrics
    #[test]
    fn a_unit_that_starts_or_moves_after_a_walk_is_found_where_it_is() {
        let root = tempfile::tempdir().unwrap();
        let normal = "seedling.slice/seedling-app.slice/seedling-app-normal.slice";
        let high = "seedling.slice/seedling-app.slice/seedling-app-high.slice";
        group(
            root.path(),
            &format!("{normal}/seedling-app-web.service"),
            &[],
        );
        let groups = UnitGroups::new(root.path().to_owned());
        assert_eq!(
            groups.find("seedling-app-web.service").unwrap(),
            root.path().join(normal).join("seedling-app-web.service")
        );

        group(
            root.path(),
            &format!("{normal}/seedling-app-db.service"),
            &[],
        );
        assert_eq!(
            groups.find("seedling-app-db.service").unwrap(),
            root.path().join(normal).join("seedling-app-db.service")
        );

        std::fs::remove_dir(root.path().join(normal).join("seedling-app-web.service")).unwrap();
        group(
            root.path(),
            &format!("{high}/seedling-app-web.service"),
            &[],
        );
        assert_eq!(
            groups.find("seedling-app-web.service").unwrap(),
            root.path().join(high).join("seedling-app-web.service")
        );
    }

    // spec: MTR#app-metrics
    #[test]
    fn a_group_missing_a_file_is_an_error_not_zero() {
        let root = tempfile::tempdir().unwrap();
        group(
            root.path(),
            "g",
            &[("cpu.stat", CPU_STAT), ("memory.current", "1\n")],
        );
        assert!(read_unit_use(&root.path().join("g")).is_err());
    }
}
