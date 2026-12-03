//! The host metrics, read through the platform.

use std::sync::Arc;

use futures_util::future::{BoxFuture, FutureExt};

use super::{MetricSource, Reading};
use crate::{oi::state::OiState, system::metrics::PlatformMetrics};

pub struct HostSource {
    state: Arc<OiState>,
    platform: Arc<dyn PlatformMetrics>,
}

impl HostSource {
    pub fn new(state: Arc<OiState>, platform: Arc<dyn PlatformMetrics>) -> Self {
        Self { state, platform }
    }
}

impl MetricSource for HostSource {
    fn name(&self) -> &'static str {
        "host"
    }

    /// The filesystems read are the ones the `filesystems` fact of the latest
    /// host tick lists, none until there is one.
    // spec: MTR#host-metrics
    fn read(&self) -> BoxFuture<'static, Vec<Reading>> {
        let filesystems = self
            .state
            .host
            .latest()
            .facts
            .filesystems
            .as_ref()
            .map(|list| {
                list.iter()
                    .map(|filesystem| filesystem.mountpoint.clone())
                    .collect()
            });
        self.platform.host(filesystems).boxed()
    }
}
