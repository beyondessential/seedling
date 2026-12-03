//! Parsers for the kernel's `/proc` and `/sys` text: each takes the text of one
//! file and either gives the figures in it or says why it cannot. A figure that
//! is missing or malformed is an `Err`, never a zero.

/// The processor modes `/proc/stat` accounts, in the order of its `cpu` line.
const CPU_MODES: [&str; 8] = [
    "user", "nice", "system", "idle", "iowait", "irq", "softirq", "steal",
];

/// The seconds the processors have spent in each mode, summed across them, from
/// the aggregate `cpu` line of `/proc/stat`.
///
/// A kernel that does not account a trailing mode, as old ones do not `steal`,
/// has no figure for it.
pub(super) fn cpu_seconds(
    stat: &str,
    ticks_per_second: u64,
) -> Result<Vec<(&'static str, f64)>, String> {
    if ticks_per_second == 0 {
        return Err("the kernel gave no clock tick rate".to_owned());
    }
    let line = stat
        .lines()
        .find(|line| line.split_whitespace().next() == Some("cpu"))
        .ok_or("no aggregate `cpu` line")?;
    let ticks: Vec<&str> = line.split_whitespace().skip(1).collect();
    if ticks.len() < 4 {
        return Err(format!("the `cpu` line has only {} figures", ticks.len()));
    }
    CPU_MODES
        .iter()
        .zip(ticks)
        .map(|(mode, ticks)| {
            let ticks: u64 = ticks
                .parse()
                .map_err(|e| format!("the `{mode}` time {ticks:?} is not a number: {e}"))?;
            Ok((*mode, ticks as f64 / ticks_per_second as f64))
        })
        .collect()
}

/// The bytes `/proc/meminfo` gives for `key`, which it states in kibibytes.
pub(super) fn meminfo_bytes(meminfo: &str, key: &str) -> Result<u64, String> {
    let value = meminfo
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
        .ok_or_else(|| format!("no `{key}` line"))?;
    let mut words = value.split_whitespace();
    let amount: u64 = words
        .next()
        .ok_or_else(|| format!("`{key}` has no value"))?
        .parse()
        .map_err(|e| format!("`{key}` is not a number: {e}"))?;
    match words.next() {
        Some("kB") => amount
            .checked_mul(1024)
            .ok_or_else(|| format!("`{key}` overflows")),
        Some(unit) => Err(format!("`{key}` is in {unit:?}, not kB")),
        None => Ok(amount),
    }
}

/// The 1, 5 and 15 minute load averages from `/proc/loadavg`.
pub(super) fn load_average(loadavg: &str) -> Result<[f64; 3], String> {
    let mut figures = loadavg.split_whitespace();
    let mut next = |period: &str| -> Result<f64, String> {
        let figure = figures
            .next()
            .ok_or_else(|| format!("no {period} figure"))?;
        figure
            .parse()
            .map_err(|e| format!("the {period} figure {figure:?} is not a number: {e}"))
    };
    Ok([next("1m")?, next("5m")?, next("15m")?])
}

/// One block device's cumulative counts from `/proc/diskstats`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DiskStats {
    pub device: String,
    pub reads: u64,
    pub sectors_read: u64,
    pub writes: u64,
    pub sectors_written: u64,
    pub busy_millis: u64,
}

/// The bytes in a sector as `/proc/diskstats` counts them, whatever the
/// device's own sector size.
pub(super) const SECTOR_BYTES: u64 = 512;

/// The devices of `/proc/diskstats`, each line either parsed or the reason it
/// could not be.
pub(super) fn diskstats(text: &str) -> Vec<Result<DiskStats, String>> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(disk_line)
        .collect()
}

fn disk_line(line: &str) -> Result<DiskStats, String> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let device = fields
        .get(2)
        .ok_or_else(|| format!("short line {line:?}"))?;
    let figure = |index: usize, what: &str| -> Result<u64, String> {
        let field = fields
            .get(index)
            .ok_or_else(|| format!("{device} has no {what}"))?;
        field
            .parse()
            .map_err(|e| format!("{device}'s {what} {field:?} is not a number: {e}"))
    };
    Ok(DiskStats {
        device: (*device).to_owned(),
        reads: figure(3, "reads completed")?,
        sectors_read: figure(5, "sectors read")?,
        writes: figure(7, "writes completed")?,
        sectors_written: figure(9, "sectors written")?,
        busy_millis: figure(12, "time doing I/O")?,
    })
}

/// Whether the kernel names `device` as a device that is not a disk the
/// metrics count: loop, RAM-backed, optical and device-mapper devices.
// spec: LINUX#metrics
pub(super) fn is_excluded_device(device: &str) -> bool {
    device.starts_with("loop")
        || device.starts_with("ram")
        || device.starts_with("zram")
        || device.starts_with("sr")
        || device.starts_with("dm-")
}

/// A counter file of `/sys`, which holds one number.
pub(super) fn single_u64(text: &str) -> Result<u64, String> {
    let text = text.trim();
    text.parse()
        .map_err(|e| format!("{text:?} is not a number: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "\
cpu  4705 150 1120 16250856 1306 91 205 12 0 0
cpu0 1393 76 410 4062714 650 40 100 6 0 0
cpu1 3312 74 710 12188142 656 51 105 6 0 0
intr 114930548 113199788 3 0 5 263 0 4 [... lots more numbers ...]
ctxt 1990473
btime 1062191376
";

    // spec: MTR#host-metrics
    #[test]
    fn busy_modes_are_summed_by_the_aggregate_line_and_given_in_seconds() {
        let seconds = cpu_seconds(STAT, 100).unwrap();
        assert_eq!(
            seconds,
            vec![
                ("user", 47.05),
                ("nice", 1.5),
                ("system", 11.2),
                ("idle", 162508.56),
                ("iowait", 13.06),
                ("irq", 0.91),
                ("softirq", 2.05),
                ("steal", 0.12),
            ]
        );
    }

    // spec: MTR#host-metrics
    #[test]
    fn a_kernel_without_steal_time_has_no_steal_figure() {
        let seconds = cpu_seconds("cpu  10 0 20 300 4 0 1\n", 100).unwrap();
        let modes: Vec<_> = seconds.iter().map(|(mode, _)| *mode).collect();
        assert_eq!(
            modes,
            ["user", "nice", "system", "idle", "iowait", "irq", "softirq"]
        );
    }

    // spec: MTR#host-metrics
    #[test]
    fn an_unreadable_stat_file_gives_no_cpu_figures() {
        assert!(cpu_seconds("intr 1 2 3\n", 100).is_err());
        assert!(cpu_seconds("cpu  1 2\n", 100).is_err());
        assert!(cpu_seconds("cpu  1 2 3 four 5\n", 100).is_err());
        assert!(cpu_seconds(STAT, 0).is_err());
    }

    const MEMINFO: &str = "\
MemTotal:       16384000 kB
MemFree:         1024000 kB
MemAvailable:    9000000 kB
Buffers:          200000 kB
Cached:          6000000 kB
SwapCached:            0 kB
SwapTotal:       2097148 kB
SwapFree:        2000000 kB
HugePages_Total:       0
";

    // spec: MTR#host-metrics
    #[test]
    fn meminfo_figures_are_kibibytes_given_as_bytes() {
        assert_eq!(meminfo_bytes(MEMINFO, "Cached").unwrap(), 6_000_000 * 1024);
        assert_eq!(meminfo_bytes(MEMINFO, "HugePages_Total").unwrap(), 0);
        assert_eq!(
            meminfo_bytes(MEMINFO, "SwapTotal").unwrap()
                - meminfo_bytes(MEMINFO, "SwapFree").unwrap(),
            97_148 * 1024
        );
    }

    // spec: MTR#host-metrics
    #[test]
    fn a_missing_or_malformed_meminfo_figure_is_an_error_not_zero() {
        assert!(meminfo_bytes(MEMINFO, "Missing").is_err());
        assert!(meminfo_bytes("Cached: lots kB\n", "Cached").is_err());
        assert!(meminfo_bytes("Cached: 5 MB\n", "Cached").is_err());
        assert!(meminfo_bytes("Cached:\n", "Cached").is_err());
        assert!(meminfo_bytes("SwapCached: 5 kB\n", "Cached").is_err());
    }

    // spec: MTR#host-metrics
    #[test]
    fn the_load_averages_are_the_first_three_figures() {
        assert_eq!(
            load_average("0.52 0.58 0.59 2/1203 40517\n").unwrap(),
            [0.52, 0.58, 0.59]
        );
        assert!(load_average("0.52 0.58\n").is_err());
        assert!(load_average("0.52 many 0.59 1/2 3\n").is_err());
    }

    const DISKSTATS: &str = "\
   7       0 loop0 100 0 800 10 0 0 0 0 0 20 10 0 0 0 0 0 0
   8       0 sda 5000 40 400000 1200 3000 90 240000 900 0 2500 2100 0 0 0 0 10 20
   8       1 sda1 4900 40 390000 1100 2900 90 230000 800 0 2400 1900 0 0 0 0 0 0
 259       0 nvme0n1 70 0 1400 5 30 0 600 2 0 8 7 0 0 0 0 0 0
 259       1 nvme0n1p1 60 0 1200 4 20 0 500 1 0 7 5 0 0 0 0 0 0
 252       0 dm-0 10 0 80 1 5 0 40 1 0 2 2 0 0 0 0 0 0
";

    // spec: MTR#host-metrics
    #[test]
    fn a_disks_counts_are_read_from_its_line() {
        let disks = diskstats(DISKSTATS);
        let sda = disks
            .into_iter()
            .map(Result::unwrap)
            .find(|d| d.device == "sda")
            .unwrap();
        assert_eq!(
            sda,
            DiskStats {
                device: "sda".to_owned(),
                reads: 5000,
                sectors_read: 400_000,
                writes: 3000,
                sectors_written: 240_000,
                busy_millis: 2500,
            }
        );
    }

    // spec: LINUX#metrics
    #[test]
    fn loop_ram_optical_and_device_mapper_devices_are_not_disks() {
        for excluded in ["loop0", "ram0", "zram0", "sr0", "dm-0", "dm-12"] {
            assert!(is_excluded_device(excluded), "{excluded}");
        }
        for counted in ["sda", "nvme0n1", "vda", "mmcblk0", "md0", "xvda"] {
            assert!(!is_excluded_device(counted), "{counted}");
        }
    }

    // spec: MTR#host-metrics
    #[test]
    fn a_malformed_disk_line_is_an_error_beside_the_others() {
        let disks = diskstats(
            "8 0 sda 1 0 2 0 3 0 4 0 0 5\n8 16 sdb 1 0 two\n\n8 32 sdc 1 0 2 0 3 0 4 0 0 6\n",
        );
        assert_eq!(disks.len(), 3);
        assert!(disks[0].is_ok());
        assert!(disks[1].is_err());
        assert_eq!(disks[2].as_ref().unwrap().busy_millis, 6);
    }

    #[test]
    fn a_counter_file_holds_one_number() {
        assert_eq!(single_u64("12345\n").unwrap(), 12345);
        assert!(single_u64("").is_err());
        assert!(single_u64("max\n").is_err());
    }
}
