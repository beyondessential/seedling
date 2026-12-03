//! What the host's platform reads for the metrics: the host's own figures, a
//! unit's resource use, a network link's traffic, and a volume's use.

use std::path::Path;

use crate::{runtime::metrics::Reading, system::BoxFuture};

/// The resource use of one supervised unit's containers since they started.
///
/// Cumulative figures only rise until the unit restarts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnitUse {
    pub cpu_seconds: f64,
    pub memory_bytes: u64,
    pub io_read_bytes: u64,
    pub io_written_bytes: u64,
}

/// The traffic a network link has carried, as the link itself counts it: what
/// it received and what it sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkTraffic {
    pub received_bytes: u64,
    pub sent_bytes: u64,
}

/// Where the metrics' host-level readings come from: the host, through its
/// platform, or a test's stand-in.
///
/// Every future is `'static`, so the sampler can stop waiting for one at its
/// time limit. A figure that cannot be read is left out or is an `Err`, never
/// a zero.
// spec: MTR#sampling
pub trait PlatformMetrics: Send + Sync + 'static {
    /// The `host_*` readings, each left out where it could not be read.
    /// `filesystems` is the mount points the `filesystems` host fact lists,
    /// or `None` while it is not known, when no filesystem is read.
    // spec: MTR#host-metrics
    fn host(&self, filesystems: Option<Vec<String>>) -> BoxFuture<'static, Vec<Reading>>;

    /// What the containers of the transient service unit `unit` use.
    // spec: MTR#app-metrics
    fn unit_use(&self, unit: &str) -> BoxFuture<'static, Result<UnitUse, String>>;

    /// What the network link `link` has carried.
    // spec: MTR#app-metrics
    fn link_traffic(&self, link: &str) -> BoxFuture<'static, Result<LinkTraffic, String>>;

    /// The space the volume whose subvolume or directory is at `path` uses,
    /// or `None` where the filesystem holding it does not account for it.
    // spec: MTR#volume-use
    fn volume_use(&self, path: &Path) -> BoxFuture<'static, Result<Option<u64>, String>>;
}

/// A platform with nothing to read, as the stub backends have.
pub struct NoPlatformMetrics;

const NO_HOST: &str = "the stub backend has no host";

impl PlatformMetrics for NoPlatformMetrics {
    fn host(&self, _filesystems: Option<Vec<String>>) -> BoxFuture<'static, Vec<Reading>> {
        Box::pin(async { Vec::new() })
    }

    fn unit_use(&self, _unit: &str) -> BoxFuture<'static, Result<UnitUse, String>> {
        Box::pin(async { Err(NO_HOST.to_owned()) })
    }

    fn link_traffic(&self, _link: &str) -> BoxFuture<'static, Result<LinkTraffic, String>> {
        Box::pin(async { Err(NO_HOST.to_owned()) })
    }

    fn volume_use(&self, _path: &Path) -> BoxFuture<'static, Result<Option<u64>, String>> {
        Box::pin(async { Err(NO_HOST.to_owned()) })
    }
}
