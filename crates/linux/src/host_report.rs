//! The host's checks and facts on Linux: bestool's host checks and machine
//! facts, given the runtime's own inputs, and the addresses bestool does not
//! determine.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::PathBuf,
    sync::Arc,
};

use bestool_alertd::{
    host::{disk_free, distrusted_roots, inodes, load, memory, munin, tailscale_config, time_sync},
    server_info::gather_machine,
};
use futures_util::FutureExt;
use ipnet::Ipv6Net;
use seedling_core::{
    sysconst,
    system::{
        BoxFuture,
        host_report::{Check, HostCheck, HostSource, btrfs, facts_from_machine},
    },
};
use seedling_protocol::host::HostFacts;

use crate::podman::PodmanRuntime;

pub mod addresses;

/// The host, as the runtime running on it sees it.
pub struct HostReportSource {
    data_dir: Arc<PathBuf>,
    own_networks: Arc<addresses::OwnNetworks>,
}

impl HostReportSource {
    /// `data_dir` is the runtime's data directory, and `host_prefix` the
    /// prefix its pod and infrastructure networks are allocated within.
    pub fn new(data_dir: PathBuf, host_prefix: Ipv6Net) -> Self {
        Self {
            data_dir: Arc::new(data_dir),
            own_networks: Arc::new(addresses::OwnNetworks::new(host_prefix)),
        }
    }
}

/// The directories at or below which every filesystem mounted for the
/// runtime's workloads is: the container runtime's storage roots. The runtime
/// mounts nothing for its workloads itself.
// spec: HOST#inodes
// spec: LINUX#host-reporting
async fn workload_mounts() -> Result<Vec<PathBuf>, String> {
    let podman = PodmanRuntime::new()
        .await
        .map_err(|e| format!("cannot reach podman: {e}"))?;
    podman
        .storage_roots()
        .await
        .map_err(|e| format!("cannot read podman's storage roots: {e}"))
}

/// Run `check` on a thread that may block, as a read of a hung mount does.
async fn blocking(check: HostCheck, run: impl FnOnce() -> Check + Send + 'static) -> Check {
    tokio::task::spawn_blocking(run).await.unwrap_or_else(|e| {
        Check::broken(
            check.name(),
            "the check did not finish",
            format!("the check's run failed: {e}"),
        )
    })
}

impl HostSource for HostReportSource {
    fn check(&self, check: HostCheck) -> BoxFuture<'static, Check> {
        let data_dir = Arc::clone(&self.data_dir);
        async move {
            match check {
                // spec: HOST#disk-space
                HostCheck::DiskFree => {
                    blocking(check, move || {
                        disk_free::run(&[disk_free::system_root(), (*data_dir).clone()])
                    })
                    .await
                }
                // spec: HOST#inodes
                HostCheck::Inodes => match workload_mounts().await {
                    Ok(mounts) => inodes::run(&mounts).await,
                    Err(why) => Check::broken(
                        check.name(),
                        "the workload mounts are unknown",
                        format!("cannot tell which mounts are the workloads': {why}"),
                    ),
                },
                HostCheck::Memory => blocking(check, memory::run).await,
                HostCheck::Load => blocking(check, load::run).await,
                // spec: LINUX#host-reporting
                HostCheck::TimeSync => time_sync::run().await,
                // spec: LINUX#host-reporting
                HostCheck::DistrustedRoots => blocking(check, distrusted_roots::run).await,
                // spec: LINUX#host-reporting
                HostCheck::TailscaleConfig => tailscale_config::run().await,
            }
        }
        .boxed()
    }

    fn btrfs(&self) -> BoxFuture<'static, Result<Vec<btrfs::Filesystem>, Check>> {
        btrfs::gather().boxed()
    }

    // spec: HOST#host-facts
    fn machine_facts(&self) -> BoxFuture<'static, HostFacts> {
        async {
            let mounts = workload_mounts().await;
            let excluded = mounts.clone().unwrap_or_default();
            let runtime = tokio::runtime::Handle::current();
            // Listing the filesystems reads each mount, which blocks on a hung
            // one.
            let machine = tokio::task::spawn_blocking(move || {
                runtime.block_on(gather_machine(None, &excluded))
            })
            .await;
            let mut facts = match machine {
                Ok(machine) => facts_from_machine(machine),
                Err(e) => {
                    tracing::error!(error = %e, "gathering the machine's facts failed");
                    HostFacts::default()
                }
            };
            if mounts.is_err() {
                facts.filesystems = None;
            }
            // spec: HOST#host-facts
            facts.hostname = sysconst::detect_node_name().ok();
            facts
        }
        .boxed()
    }

    // spec: LINUX#host-reporting
    fn munin(&self) -> BoxFuture<'static, Result<bool, String>> {
        async { Ok(munin::gather().await) }.boxed()
    }

    fn local_addresses(&self) -> BoxFuture<'static, Result<Vec<IpAddr>, String>> {
        let own = Arc::clone(&self.own_networks);
        async move { addresses::local_addresses(&own).await }.boxed()
    }

    fn public_ipv4(&self) -> BoxFuture<'static, Result<Ipv4Addr, String>> {
        addresses::public_ipv4().boxed()
    }

    fn public_ipv6(&self) -> BoxFuture<'static, Result<Ipv6Addr, String>> {
        addresses::public_ipv6().boxed()
    }
}
