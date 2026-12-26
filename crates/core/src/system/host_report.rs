//! The host's checks and facts as its platform gives them, for the host report
//! and the operator interface.
//!
//! The checks are bestool's own, so Canopy grades a Seedling host and an
//! alertd host by one implementation. The platform supplies Seedling's inputs
//! to them; grading `btrfs` against the runtime's volume records, bounding
//! each run, and the facts Seedling determines itself are the runner's.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use bestool_alertd::server_info::MachineInfo;
pub use bestool_alertd::{check::Check, host::btrfs};
use seedling_protocol::host::{HostFacts, HostFilesystem};

use crate::{sysconst::SystemFacts, system::BoxFuture};

/// A host check the platform grades whole. `btrfs` is not one: the platform
/// only gathers it, through [`HostSource::btrfs`], and the runner grades it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HostCheck {
    DiskFree,
    Inodes,
    Memory,
    Load,
    TimeSync,
    DistrustedRoots,
    TailscaleConfig,
}

impl HostCheck {
    pub const ALL: [Self; 7] = [
        Self::DiskFree,
        Self::Inodes,
        Self::Memory,
        Self::Load,
        Self::TimeSync,
        Self::DistrustedRoots,
        Self::TailscaleConfig,
    ];

    /// The check's name in the host report, which is the name bestool's
    /// result for it carries.
    // spec: HOST#host-checks
    pub fn name(self) -> &'static str {
        match self {
            Self::DiskFree => "disk_free",
            Self::Inodes => "inodes",
            Self::Memory => "memory",
            Self::Load => "load",
            Self::TimeSync => "time_sync",
            Self::DistrustedRoots => "distrusted_roots",
            Self::TailscaleConfig => "tailscale_config",
        }
    }
}

/// The name of the `btrfs` check in the host report.
// spec: HOST#btrfs
pub const BTRFS_CHECK: &str = "btrfs";

/// Where the host's checks and facts come from: the host, through its
/// platform, or a test's stand-in.
///
/// Every future is `'static`, so the runner can spawn each on a task of its
/// own and stop waiting for it at a time limit while it runs on. A failure to
/// take a check's readings is that check's own `broken` or `skipped` result;
/// a fact that cannot be determined is an `Err`, never a negative value.
pub trait HostSource: Send + Sync + 'static {
    /// Run `check` on the host and grade it.
    fn check(&self, check: HostCheck) -> BoxFuture<'static, Check>;

    /// Read every mounted BTRFS filesystem, or the check's own outcome where
    /// none could be read or the check does not apply.
    fn btrfs(&self) -> BoxFuture<'static, Result<Vec<btrfs::Filesystem>, Check>>;

    /// The facts the host's platform determines about the machine in one
    /// pass, each left out where it is not determined. Holds none of the
    /// facts the other methods give, nor those the runtime determines itself.
    fn machine_facts(&self) -> BoxFuture<'static, HostFacts>;

    /// Whether Munin's node agent is installed on the host.
    fn munin(&self) -> BoxFuture<'static, Result<bool, String>>;

    /// The host's local addresses.
    fn local_addresses(&self) -> BoxFuture<'static, Result<Vec<IpAddr>, String>>;

    /// The host's public IPv4 address, as a service outside the host sees it.
    fn public_ipv4(&self) -> BoxFuture<'static, Result<Ipv4Addr, String>>;

    /// The host's public IPv6 address, as a service outside the host sees it.
    fn public_ipv6(&self) -> BoxFuture<'static, Result<Ipv6Addr, String>>;
}

/// The facts bestool determines about the machine as HOST has them.
///
/// Its reachability and time zone are left out: the runtime determines those
/// itself, and bestool's would stand in for them while undetermined. So is its
/// hostname, which the runtime gives as its server status does.
// spec: HOST#host-facts
pub fn facts_from_machine(machine: MachineInfo) -> HostFacts {
    HostFacts {
        uptime_secs: machine.uptime_secs,
        os_kind: Some(machine.os_kind.to_owned()),
        os_name: machine.os_name,
        os_version: machine.os_version,
        kernel: machine.kernel,
        arch: Some(machine.arch),
        cpu_cores: machine.cpu_cores.map(|cores| cores as u64),
        total_memory_bytes: machine.total_memory_bytes,
        virtualised: machine.virtualised,
        virtualisation: machine.virtualisation,
        filesystems: Some(
            machine
                .filesystems
                .into_iter()
                .map(|fs| HostFilesystem {
                    mountpoint: fs.mountpoint,
                    fs_type: fs.fs_type,
                })
                .collect(),
        ),
        instance_tags: machine.instance_tags,
        ..HostFacts::default()
    }
}

/// Take whether the host has IPv4 and IPv6 egress, its time zone, and whether
/// its network provides NAT64, as the runtime determined them, each left out
/// while undetermined rather than given the value its host constant or NAT64's
/// activation stands in with.
// spec: HOST#host-facts
pub fn take_system_facts(facts: &mut HostFacts, system: &SystemFacts) {
    facts.ipv4 = system.ipv4_egress;
    facts.ipv6 = system.ipv6_egress;
    facts.os_timezone = system.timezone.clone();
    facts.nat64 = system.external_nat64;
}

#[cfg(test)]
mod tests {
    use bestool_alertd::server_info::Filesystem;

    use super::*;

    fn machine() -> MachineInfo {
        MachineInfo {
            bestool_version: None,
            hostname: Some("from-bestool".to_owned()),
            os_timezone: Some("UTC".to_owned()),
            uptime_secs: Some(42),
            cpu_cores: Some(4),
            total_memory_bytes: Some(1 << 30),
            os_kind: "linux",
            os_name: Some("Debian GNU/Linux".to_owned()),
            os_version: None,
            kernel: Some("6.12.0".to_owned()),
            arch: "x86_64".to_owned(),
            virtualised: Some(false),
            virtualisation: Some("none".to_owned()),
            filesystems: vec![Filesystem {
                mountpoint: "/".to_owned(),
                fs_type: "ext4".to_owned(),
                encryption: None,
                unlock: None,
            }],
            ipv4: Some(false),
            ipv6: Some(false),
            nat64: Some(false),
            instance_tags: None,
            pm2_version: None,
        }
    }

    // spec: HOST#host-facts
    #[test]
    fn undetermined_reachability_and_time_zone_are_left_out() {
        let mut facts = facts_from_machine(machine());
        take_system_facts(&mut facts, &SystemFacts::default());

        let json = serde_json::to_value(&facts).unwrap();
        let members = json.as_object().unwrap();
        for left_out in ["ipv4", "ipv6", "nat64", "osTimezone", "hostname"] {
            assert!(!members.contains_key(left_out), "{left_out} in {json}");
        }
        assert!(!members.contains_key("osVersion"), "{json}");
        assert_eq!(json["uptimeSecs"], 42);
        assert_eq!(json["cpuCores"], 4);
        assert_eq!(json["virtualised"], false);
        assert_eq!(
            json["filesystems"],
            serde_json::json!([{ "mountpoint": "/", "fsType": "ext4" }])
        );
    }

    // spec: HOST#host-facts
    #[test]
    fn determined_reachability_and_time_zone_are_reported() {
        let mut facts = HostFacts::default();
        take_system_facts(
            &mut facts,
            &SystemFacts {
                ipv4_egress: Some(false),
                ipv6_egress: Some(true),
                timezone: Some("Pacific/Auckland".to_owned()),
                external_nat64: Some(false),
                ..SystemFacts::default()
            },
        );

        assert_eq!(
            serde_json::to_value(&facts).unwrap(),
            serde_json::json!({
                "osTimezone": "Pacific/Auckland",
                "ipv4": false,
                "ipv6": true,
                "nat64": false,
            })
        );
    }

    // spec: HOST#host-facts
    #[test]
    fn nat64_is_left_out_while_detection_is_undetermined() {
        let mut facts = HostFacts::default();
        take_system_facts(
            &mut facts,
            &SystemFacts {
                nat64_active: true,
                external_nat64: None,
                ..SystemFacts::default()
            },
        );
        assert_eq!(facts.nat64, None);
        assert_eq!(serde_json::to_value(&facts).unwrap(), serde_json::json!({}));
    }

    // spec: HOST#host-checks
    #[test]
    fn each_check_is_named_as_bestool_names_its_result() {
        use bestool_alertd::host::{
            disk_free, distrusted_roots, inodes, load, memory, tailscale_config, time_sync,
        };

        let graded = |check: HostCheck| match check {
            HostCheck::DiskFree => disk_free::grade(&[]),
            HostCheck::Inodes => inodes::grade(&[]),
            HostCheck::Memory => memory::grade(memory::Reading { total: 1, used: 0 }),
            HostCheck::Load => load::grade(load::Reading {
                one: 0.0,
                five: 0.0,
                fifteen: 0.0,
                cores: 1,
            }),
            HostCheck::TimeSync => time_sync::grade(time_sync::Reading {
                service: "timedatectl",
                synchronized: true,
                source: None,
            }),
            HostCheck::DistrustedRoots => {
                distrusted_roots::grade(&distrusted_roots::Reading::Trusts(Vec::new()))
            }
            HostCheck::TailscaleConfig => {
                tailscale_config::grade(&tailscale_config::Reading::Systemd {
                    unit_file_state: "enabled".to_owned(),
                })
            }
        };
        for check in HostCheck::ALL {
            assert_eq!(graded(check).name, check.name());
        }
        assert_eq!(btrfs::grade(&[], &|_| true).name, BTRFS_CHECK);
    }
}
