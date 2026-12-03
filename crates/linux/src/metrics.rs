//! What the metrics read from a Linux host: its `/proc` and `/sys`, the
//! resource-control groups of the runtime's units, and the BTRFS quota groups
//! of its volumes.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use futures_util::FutureExt;
use seedling_core::{
    runtime::metrics::{Reading, registry::name},
    system::{
        BoxFuture,
        metrics::{LinkTraffic, PlatformMetrics, UnitUse},
    },
};

use crate::host_report::addresses::{self, Link};

mod btrfs;
mod cgroup;
mod proc;

/// Where the host's kernel interfaces are mounted.
#[derive(Debug, Clone)]
struct Roots {
    proc: PathBuf,
    sys: PathBuf,
    cgroup: PathBuf,
}

impl Roots {
    fn host() -> Self {
        Self {
            proc: PathBuf::from("/proc"),
            sys: PathBuf::from("/sys"),
            cgroup: PathBuf::from("/sys/fs/cgroup"),
        }
    }
}

/// The metrics' host-level readings, read from a Linux host.
// spec: LINUX#metrics
#[derive(Debug, Clone)]
pub struct LinuxMetrics {
    roots: Arc<Roots>,
    unit_groups: Arc<cgroup::UnitGroups>,
}

impl Default for LinuxMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxMetrics {
    pub fn new() -> Self {
        let roots = Roots::host();
        Self {
            unit_groups: Arc::new(cgroup::UnitGroups::new(roots.cgroup.clone())),
            roots: Arc::new(roots),
        }
    }

    #[cfg(test)]
    fn rooted(proc: &Path, sys: &Path, cgroup: &Path) -> Self {
        Self {
            roots: Arc::new(Roots {
                proc: proc.to_owned(),
                sys: sys.to_owned(),
                cgroup: cgroup.to_owned(),
            }),
            unit_groups: Arc::new(cgroup::UnitGroups::new(cgroup.to_owned())),
        }
    }
}

/// Read `path`, logging why when it cannot be, so the figures it would have
/// given are left out.
fn read_or_warn(path: &Path) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "cannot read a host metric source");
            None
        }
    }
}

fn warn_unparsed<T>(source: &str, parsed: Result<T, String>) -> Option<T> {
    match parsed {
        Ok(figures) => Some(figures),
        Err(why) => {
            tracing::warn!(source, error = %why, "cannot parse a host metric source");
            None
        }
    }
}

fn gauge(metric: &'static str, value: u64) -> Reading {
    Reading::new(metric, [], value as f64)
}

/// The processor time in each mode.
// spec: MTR#host-metrics
// spec: LINUX#metrics
fn cpu_readings(roots: &Roots) -> Vec<Reading> {
    // SAFETY: `sysconf` reads a system constant and has no preconditions.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let Some(stat) = read_or_warn(&roots.proc.join("stat")) else {
        return Vec::new();
    };
    let ticks = u64::try_from(ticks).unwrap_or(0);
    warn_unparsed("/proc/stat", proc::cpu_seconds(&stat, ticks))
        .into_iter()
        .flatten()
        .map(|(mode, seconds)| {
            Reading::new(name::HOST_CPU_SECONDS_TOTAL, [("mode", mode)], seconds)
        })
        .collect()
}

/// Total and used memory as the memory check reckons them.
// spec: MTR#host-metrics
fn memory_readings() -> Vec<Reading> {
    match bestool_alertd::host::memory::gather() {
        Ok(memory) => vec![
            gauge(name::HOST_MEMORY_TOTAL_BYTES, memory.total),
            gauge(name::HOST_MEMORY_USED_BYTES, memory.used),
        ],
        Err(check) => {
            tracing::warn!(summary = %check.summary, "cannot read the host's memory");
            Vec::new()
        }
    }
}

/// The page cache and swap, from the text of `/proc/meminfo`.
// spec: MTR#host-metrics
fn meminfo_readings(meminfo: &str) -> Vec<Reading> {
    let figure = |key| warn_unparsed("/proc/meminfo", proc::meminfo_bytes(meminfo, key));
    let mut readings = Vec::new();
    if let Some(cached) = figure("Cached") {
        readings.push(gauge(name::HOST_MEMORY_CACHED_BYTES, cached));
    }
    if let (Some(total), Some(free)) = (figure("SwapTotal"), figure("SwapFree")) {
        readings.push(gauge(name::HOST_SWAP_TOTAL_BYTES, total));
        match total.checked_sub(free) {
            Some(used) => readings.push(gauge(name::HOST_SWAP_USED_BYTES, used)),
            None => tracing::warn!(total, free, "the host's free swap exceeds its swap"),
        }
    }
    readings
}

// spec: MTR#host-metrics
fn load_readings(roots: &Roots) -> Vec<Reading> {
    let Some(text) = read_or_warn(&roots.proc.join("loadavg")) else {
        return Vec::new();
    };
    let Some(averages) = warn_unparsed("/proc/loadavg", proc::load_average(&text)) else {
        return Vec::new();
    };
    ["1m", "5m", "15m"]
        .into_iter()
        .zip(averages)
        .map(|(period, average)| Reading::new(name::HOST_LOAD, [("period", period)], average))
        .collect()
}

/// What `statvfs` gives for a filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FilesystemFigures {
    blocks: u64,
    fragment_bytes: u64,
    blocks_available: u64,
    inodes: u64,
    inodes_free: u64,
}

/// The readings for the filesystem mounted at `mountpoint`, with no inode
/// series for one without a fixed inode count.
// spec: MTR#host-metrics
fn filesystem_readings(mountpoint: &str, figures: FilesystemFigures) -> Vec<Reading> {
    let labels = [("mountpoint", mountpoint)];
    let mut readings = Vec::new();
    match figures.blocks.checked_mul(figures.fragment_bytes) {
        Some(size) => readings.push(Reading::new(
            name::HOST_FILESYSTEM_SIZE_BYTES,
            labels,
            size as f64,
        )),
        None => tracing::warn!(mountpoint, "a filesystem's size overflows"),
    }
    match figures.blocks_available.checked_mul(figures.fragment_bytes) {
        Some(free) => readings.push(Reading::new(
            name::HOST_FILESYSTEM_FREE_BYTES,
            labels,
            free as f64,
        )),
        None => tracing::warn!(mountpoint, "a filesystem's free space overflows"),
    }
    if figures.inodes != 0 {
        readings.push(Reading::new(
            name::HOST_FILESYSTEM_INODES,
            labels,
            figures.inodes as f64,
        ));
        match figures.inodes.checked_sub(figures.inodes_free) {
            Some(used) => readings.push(Reading::new(
                name::HOST_FILESYSTEM_INODES_USED,
                labels,
                used as f64,
            )),
            None => tracing::warn!(mountpoint, "a filesystem has more free inodes than inodes"),
        }
    }
    readings
}

/// The readings of every filesystem at `mountpoints`, which are the ones the
/// `filesystems` fact lists, none if the list is not known.
// spec: MTR#host-metrics
async fn all_filesystem_readings(mountpoints: Option<Vec<String>>) -> Vec<Reading> {
    let Some(mountpoints) = mountpoints else {
        return Vec::new();
    };
    let read = tokio::task::spawn_blocking(move || {
        mountpoints
            .into_iter()
            .flat_map(|mountpoint| match rustix::fs::statvfs(&mountpoint) {
                Ok(stat) => filesystem_readings(
                    &mountpoint,
                    FilesystemFigures {
                        blocks: stat.f_blocks,
                        fragment_bytes: stat.f_frsize,
                        blocks_available: stat.f_bavail,
                        inodes: stat.f_files,
                        inodes_free: stat.f_ffree,
                    },
                ),
                Err(e) => {
                    tracing::warn!(mountpoint, error = %e, "cannot read a filesystem's usage");
                    Vec::new()
                }
            })
            .collect()
    })
    .await;
    read.unwrap_or_else(|e| {
        tracing::warn!(error = %e, "reading the filesystems' usage did not finish");
        Vec::new()
    })
}

/// The counts of every whole block device that is a disk.
// spec: MTR#host-metrics
// spec: LINUX#metrics
fn disk_readings(roots: &Roots) -> Vec<Reading> {
    let Some(text) = read_or_warn(&roots.proc.join("diskstats")) else {
        return Vec::new();
    };
    let mut readings = Vec::new();
    for disk in proc::diskstats(&text) {
        let disk = match disk {
            Ok(disk) => disk,
            Err(why) => {
                tracing::warn!(error = %why, "cannot parse a line of /proc/diskstats");
                continue;
            }
        };
        if proc::is_excluded_device(&disk.device)
            || !roots.sys.join("block").join(&disk.device).is_dir()
        {
            continue;
        }
        let labels = [("device", disk.device.as_str())];
        let bytes = |sectors: u64| sectors.checked_mul(proc::SECTOR_BYTES).map(|b| b as f64);
        let figures = [
            (name::HOST_DISK_READ_BYTES_TOTAL, bytes(disk.sectors_read)),
            (
                name::HOST_DISK_WRITTEN_BYTES_TOTAL,
                bytes(disk.sectors_written),
            ),
            (name::HOST_DISK_READS_TOTAL, Some(disk.reads as f64)),
            (name::HOST_DISK_WRITES_TOTAL, Some(disk.writes as f64)),
            (
                name::HOST_DISK_BUSY_SECONDS_TOTAL,
                Some(disk.busy_millis as f64 / 1000.0),
            ),
        ];
        for (metric, value) in figures {
            match value {
                Some(value) => readings.push(Reading::new(metric, labels, value)),
                None => tracing::warn!(device = %disk.device, metric, "a disk's count overflows"),
            }
        }
    }
    readings
}

/// The bytes each interface that is not a loopback or a link of containers has
/// received and sent, classified by what the kernel says each link is.
// spec: MTR#host-metrics
// spec: LINUX#metrics
fn network_readings(roots: &Roots, links: &[Link]) -> Vec<Reading> {
    let mut readings = Vec::new();
    for link in links
        .iter()
        .filter(|link| !link.loopback && !addresses::of_containers(link, links))
    {
        let labels = [("interface", link.name.as_str())];
        for (metric, file) in [
            (name::HOST_NETWORK_RECEIVED_BYTES_TOTAL, "rx_bytes"),
            (name::HOST_NETWORK_SENT_BYTES_TOTAL, "tx_bytes"),
        ] {
            match link_statistic(&roots.sys, &link.name, file) {
                Ok(bytes) => readings.push(Reading::new(metric, labels, bytes as f64)),
                Err(why) => tracing::warn!(error = %why, "cannot read an interface's traffic"),
            }
        }
    }
    readings
}

/// The statistic `file` of the network link `link`, which the link counts.
fn link_statistic(sys: &Path, link: &str, file: &str) -> Result<u64, String> {
    if link.is_empty() || link == "." || link == ".." || link.contains('/') {
        return Err(format!("{link:?} is not a link name"));
    }
    let path = sys
        .join("class/net")
        .join(link)
        .join("statistics")
        .join(file);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    proc::single_u64(&text).map_err(|e| format!("{} is unreadable: {e}", path.display()))
}

async fn blocking<T: Send + 'static>(
    what: &'static str,
    run: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(run)
        .await
        .map_err(|e| format!("reading {what} did not finish: {e}"))?
}

impl PlatformMetrics for LinuxMetrics {
    fn host(&self, filesystems: Option<Vec<String>>) -> BoxFuture<'static, Vec<Reading>> {
        let roots = Arc::clone(&self.roots);
        async move {
            let proc_sources = {
                let roots = Arc::clone(&roots);
                tokio::task::spawn_blocking(move || {
                    let mut readings = cpu_readings(&roots);
                    readings.extend(memory_readings());
                    if let Some(meminfo) = read_or_warn(&roots.proc.join("meminfo")) {
                        readings.extend(meminfo_readings(&meminfo));
                    }
                    readings.extend(load_readings(&roots));
                    readings.extend(disk_readings(&roots));
                    readings
                })
            };
            let network = async {
                match addresses::links().await {
                    Ok(links) => {
                        let roots = Arc::clone(&roots);
                        tokio::task::spawn_blocking(move || network_readings(&roots, &links))
                            .await
                            .unwrap_or_else(|e| {
                                tracing::warn!(error = %e, "reading the interfaces' traffic did not finish");
                                Vec::new()
                            })
                    }
                    Err(why) => {
                        tracing::warn!(error = %why, "cannot list the host's interfaces");
                        Vec::new()
                    }
                }
            };
            let (proc_readings, filesystems, network) =
                tokio::join!(proc_sources, all_filesystem_readings(filesystems), network);
            let mut readings = proc_readings.unwrap_or_else(|e| {
                tracing::warn!(error = %e, "reading the host's kernel figures did not finish");
                Vec::new()
            });
            readings.extend(filesystems);
            readings.extend(network);
            readings
        }
        .boxed()
    }

    // spec: MTR#app-metrics
    fn unit_use(&self, unit: &str) -> BoxFuture<'static, Result<UnitUse, String>> {
        let unit_groups = Arc::clone(&self.unit_groups);
        let unit = unit.to_owned();
        async move {
            blocking("a unit's resource use", move || {
                let group = unit_groups.find(&unit)?;
                cgroup::read_unit_use(&group)
            })
            .await
        }
        .boxed()
    }

    // spec: MTR#app-metrics
    fn link_traffic(&self, link: &str) -> BoxFuture<'static, Result<LinkTraffic, String>> {
        let roots = Arc::clone(&self.roots);
        let link = link.to_owned();
        async move {
            blocking("a link's traffic", move || {
                Ok(LinkTraffic {
                    received_bytes: link_statistic(&roots.sys, &link, "rx_bytes")?,
                    sent_bytes: link_statistic(&roots.sys, &link, "tx_bytes")?,
                })
            })
            .await
        }
        .boxed()
    }

    // spec: MTR#volume-use
    fn volume_use(&self, path: &Path) -> BoxFuture<'static, Result<Option<u64>, String>> {
        let roots = Arc::clone(&self.roots);
        let path = path.to_owned();
        async move {
            blocking("a volume's use", move || {
                btrfs::referenced_bytes(&roots.sys, &path)
            })
            .await
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use seedling_core::runtime::metrics::Labels;

    use super::*;

    fn value(readings: &[Reading], metric: &str, labels: &[(&str, &str)]) -> Option<f64> {
        let labels: Labels = labels
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        readings
            .iter()
            .find(|r| r.metric == metric && r.labels == labels)
            .map(|r| r.value)
    }

    fn series(readings: &[Reading], metric: &str) -> usize {
        readings.iter().filter(|r| r.metric == metric).count()
    }

    fn write(root: &Path, relative: &str, body: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    fn link(index: u32, name: &str, kind: addresses::Kind, controller: Option<u32>) -> Link {
        Link {
            index,
            name: name.to_owned(),
            loopback: false,
            kind,
            controller,
        }
    }

    fn figures(inodes: u64, inodes_free: u64) -> FilesystemFigures {
        FilesystemFigures {
            blocks: 1000,
            fragment_bytes: 4096,
            blocks_available: 250,
            inodes,
            inodes_free,
        }
    }

    // spec: MTR#host-metrics
    #[test]
    fn a_filesystems_figures_are_in_bytes_under_its_mount_point() {
        let readings = filesystem_readings("/data", figures(500, 120));
        let at = [("mountpoint", "/data")];
        assert_eq!(
            value(&readings, name::HOST_FILESYSTEM_SIZE_BYTES, &at),
            Some(4_096_000.0)
        );
        assert_eq!(
            value(&readings, name::HOST_FILESYSTEM_FREE_BYTES, &at),
            Some(1_024_000.0)
        );
        assert_eq!(
            value(&readings, name::HOST_FILESYSTEM_INODES, &at),
            Some(500.0)
        );
        assert_eq!(
            value(&readings, name::HOST_FILESYSTEM_INODES_USED, &at),
            Some(380.0)
        );
    }

    // spec: MTR#host-metrics
    #[test]
    fn a_filesystem_without_a_fixed_inode_count_has_no_inode_series() {
        let readings = filesystem_readings("/mnt/pool", figures(0, 0));
        assert_eq!(series(&readings, name::HOST_FILESYSTEM_SIZE_BYTES), 1);
        assert_eq!(series(&readings, name::HOST_FILESYSTEM_FREE_BYTES), 1);
        assert_eq!(series(&readings, name::HOST_FILESYSTEM_INODES), 0);
        assert_eq!(series(&readings, name::HOST_FILESYSTEM_INODES_USED), 0);
    }

    // spec: MTR#host-metrics
    #[test]
    fn cache_and_swap_are_derived_from_meminfo() {
        let readings = meminfo_readings("Cached: 100 kB\nSwapTotal: 1000 kB\nSwapFree: 400 kB\n");
        assert_eq!(
            value(&readings, name::HOST_MEMORY_CACHED_BYTES, &[]),
            Some(102_400.0)
        );
        assert_eq!(
            value(&readings, name::HOST_SWAP_TOTAL_BYTES, &[]),
            Some(1_024_000.0)
        );
        assert_eq!(
            value(&readings, name::HOST_SWAP_USED_BYTES, &[]),
            Some(614_400.0)
        );
    }

    // spec: MTR#host-metrics
    #[test]
    fn a_host_without_swap_has_zero_swap_and_an_unreadable_cache_is_left_out() {
        let readings = meminfo_readings("Cached: lots kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n");
        assert_eq!(series(&readings, name::HOST_MEMORY_CACHED_BYTES), 0);
        assert_eq!(
            value(&readings, name::HOST_SWAP_TOTAL_BYTES, &[]),
            Some(0.0)
        );
        assert_eq!(value(&readings, name::HOST_SWAP_USED_BYTES, &[]), Some(0.0));

        let readings = meminfo_readings("SwapTotal: 10 kB\n");
        assert!(readings.is_empty());
    }

    // spec: MTR#host-metrics
    #[test]
    fn cpu_and_load_readings_come_from_the_proc_files() {
        let proc = tempfile::tempdir().unwrap();
        write(
            proc.path(),
            "stat",
            "cpu  100 0 50 800 10 0 0 0 0 0\ncpu0 1 1 1 1 1 1 1 1\n",
        );
        write(proc.path(), "loadavg", "0.10 0.20 0.30 1/100 999\n");
        let metrics = LinuxMetrics::rooted(proc.path(), proc.path(), proc.path());

        let cpu = cpu_readings(&metrics.roots);
        assert_eq!(series(&cpu, name::HOST_CPU_SECONDS_TOTAL), 8);
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
        assert_eq!(
            value(&cpu, name::HOST_CPU_SECONDS_TOTAL, &[("mode", "idle")]),
            Some(800.0 / hz)
        );

        let load = load_readings(&metrics.roots);
        assert_eq!(
            value(&load, name::HOST_LOAD, &[("period", "15m")]),
            Some(0.30)
        );
    }

    // spec: MTR#host-metrics
    #[test]
    fn an_unparseable_proc_file_leaves_out_its_series_and_no_other() {
        let proc = tempfile::tempdir().unwrap();
        write(proc.path(), "stat", "garbage\n");
        write(proc.path(), "loadavg", "0.10 0.20 0.30 1/100 999\n");
        let metrics = LinuxMetrics::rooted(proc.path(), proc.path(), proc.path());

        assert!(cpu_readings(&metrics.roots).is_empty());
        assert_eq!(load_readings(&metrics.roots).len(), 3);
        assert!(disk_readings(&metrics.roots).is_empty());
    }

    // spec: LINUX#metrics
    #[test]
    fn only_whole_disks_are_counted() {
        let root = tempfile::tempdir().unwrap();
        write(
            root.path(),
            "diskstats",
            "\
   7       0 loop0 100 0 800 10 0 0 0 0 0 20
   8       0 sda 5000 40 400000 1200 3000 90 240000 900 0 2500
   8       1 sda1 4900 40 390000 1100 2900 90 230000 800 0 2400
 259       0 nvme0n1 70 0 1400 5 30 0 600 2 0 8
 259       1 nvme0n1p1 60 0 1200 4 20 0 500 1 0 7
 252       0 dm-0 10 0 80 1 5 0 40 1 0 2
",
        );
        for device in ["loop0", "sda", "nvme0n1", "dm-0"] {
            std::fs::create_dir_all(root.path().join("block").join(device)).unwrap();
        }
        let metrics = LinuxMetrics::rooted(root.path(), root.path(), root.path());

        let readings = disk_readings(&metrics.roots);
        let mut devices: Vec<_> = readings
            .iter()
            .filter(|r| r.metric == name::HOST_DISK_READS_TOTAL)
            .map(|r| r.labels["device"].as_str())
            .collect();
        devices.sort_unstable();
        assert_eq!(devices, ["nvme0n1", "sda"]);

        let sda = [("device", "sda")];
        assert_eq!(
            value(&readings, name::HOST_DISK_READ_BYTES_TOTAL, &sda),
            Some(400_000.0 * 512.0)
        );
        assert_eq!(
            value(&readings, name::HOST_DISK_WRITTEN_BYTES_TOTAL, &sda),
            Some(240_000.0 * 512.0)
        );
        assert_eq!(
            value(&readings, name::HOST_DISK_WRITES_TOTAL, &sda),
            Some(3000.0)
        );
        assert_eq!(
            value(&readings, name::HOST_DISK_BUSY_SECONDS_TOTAL, &sda),
            Some(2.5)
        );
    }

    // spec: MTR#host-metrics
    #[test]
    fn container_links_and_loopback_are_left_out_by_link_kind_and_host_bridges_are_not() {
        use addresses::Kind;
        let sys = tempfile::tempdir().unwrap();
        for interface in ["eth0", "sdp-pods", "vethabc", "lo", "br-host", "wlan0"] {
            write(
                sys.path(),
                &format!("class/net/{interface}/statistics/rx_bytes"),
                "100\n",
            );
            write(
                sys.path(),
                &format!("class/net/{interface}/statistics/tx_bytes"),
                "200\n",
            );
        }
        let mut loopback = link(1, "lo", Kind::Other, None);
        loopback.loopback = true;
        let links = [
            loopback,
            link(2, "eth0", Kind::Other, None),
            link(3, "br-host", Kind::Bridge, None),
            link(4, "wlan0", Kind::Other, Some(3)),
            link(5, "sdp-pods", Kind::Bridge, None),
            link(6, "vethabc", Kind::Virtual, Some(5)),
        ];
        let metrics = LinuxMetrics::rooted(sys.path(), sys.path(), sys.path());

        let readings = network_readings(&metrics.roots, &links);
        let mut interfaces: Vec<_> = readings
            .iter()
            .filter(|r| r.metric == name::HOST_NETWORK_RECEIVED_BYTES_TOTAL)
            .map(|r| r.labels["interface"].as_str())
            .collect();
        interfaces.sort_unstable();
        assert_eq!(interfaces, ["br-host", "eth0", "wlan0"]);
        assert_eq!(
            value(
                &readings,
                name::HOST_NETWORK_SENT_BYTES_TOTAL,
                &[("interface", "eth0")]
            ),
            Some(200.0)
        );
    }

    // spec: MTR#host-metrics
    #[test]
    fn an_interface_whose_statistics_are_unreadable_is_left_out() {
        let sys = tempfile::tempdir().unwrap();
        write(sys.path(), "class/net/eth0/statistics/rx_bytes", "oops\n");
        write(sys.path(), "class/net/eth0/statistics/tx_bytes", "7\n");
        let metrics = LinuxMetrics::rooted(sys.path(), sys.path(), sys.path());

        let readings = network_readings(
            &metrics.roots,
            &[link(2, "eth0", addresses::Kind::Other, None)],
        );
        assert_eq!(
            series(&readings, name::HOST_NETWORK_RECEIVED_BYTES_TOTAL),
            0
        );
        assert_eq!(series(&readings, name::HOST_NETWORK_SENT_BYTES_TOTAL), 1);
    }

    // spec: MTR#app-metrics
    #[tokio::test]
    async fn a_links_traffic_is_as_the_link_counts_it() {
        let sys = tempfile::tempdir().unwrap();
        write(sys.path(), "class/net/vethabc/statistics/rx_bytes", "11\n");
        write(sys.path(), "class/net/vethabc/statistics/tx_bytes", "22\n");
        let metrics = LinuxMetrics::rooted(sys.path(), sys.path(), sys.path());

        assert_eq!(
            metrics.link_traffic("vethabc").await.unwrap(),
            LinkTraffic {
                received_bytes: 11,
                sent_bytes: 22,
            }
        );
        assert!(metrics.link_traffic("gone").await.is_err());
        assert!(metrics.link_traffic("../x").await.is_err());
    }

    // spec: MTR#app-metrics
    #[tokio::test]
    async fn a_units_use_is_read_from_its_group_and_an_absent_group_is_an_error() {
        let cgroup = tempfile::tempdir().unwrap();
        let unit = "seedling.slice/seedling-infra.slice/seedling-proxy.service";
        write(
            cgroup.path(),
            &format!("{unit}/cpu.stat"),
            "usage_usec 2000000\n",
        );
        write(cgroup.path(), &format!("{unit}/memory.current"), "8192\n");
        write(
            cgroup.path(),
            &format!("{unit}/io.stat"),
            "8:0 rbytes=5 wbytes=6\n",
        );
        let metrics = LinuxMetrics::rooted(cgroup.path(), cgroup.path(), cgroup.path());

        assert_eq!(
            metrics.unit_use("seedling-proxy.service").await.unwrap(),
            UnitUse {
                cpu_seconds: 2.0,
                memory_bytes: 8192,
                io_read_bytes: 5,
                io_written_bytes: 6,
            }
        );
        assert!(metrics.unit_use("seedling-gone.service").await.is_err());
    }

    // spec: MTR#volume-use
    #[tokio::test]
    async fn a_plain_directory_has_no_volume_use() {
        let dir = tempfile::tempdir().unwrap();
        let metrics = LinuxMetrics::rooted(dir.path(), dir.path(), dir.path());
        assert_eq!(metrics.volume_use(dir.path()).await.unwrap(), None);
    }
}
