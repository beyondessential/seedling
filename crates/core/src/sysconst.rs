//! Host-level system facts surfaced to BSL as `const.*` constants.
//!
//! Values populated here back constants defined in `spec: CONST`.
//! Some values (IPv4/IPv6 egress, snapshot support, etc.) can only be
//! determined asynchronously or from runtime daemon state, so they are
//! cached here once at daemon startup and read synchronously from
//! `defs::constants()` each time an engine is set up for a script.

use std::fmt;

use ipnet::{IpNet, Ipv6Net};
use parking_lot::RwLock;

/// Snapshot of host facts captured at daemon startup.
///
/// Non-daemon callers (tests, `ctl`, `web`) never populate this; they see
/// the [`Default`] value, which models a minimally-capable environment.
#[derive(Debug, Clone)]
pub struct SystemFacts {
    /// Whether the host has a default IPv4 route; `None` while undetermined.
    pub ipv4_egress: Option<bool>,
    /// Whether the host has IPv6 egress (default route plus a global-unicast
    /// source); `None` while undetermined.
    pub ipv6_egress: Option<bool>,
    /// Seedling has activated its own NAT64 translator on this node.
    pub nat64_active: bool,
    /// Whether the host's network provides NAT64, as detection found it;
    /// `None` while detection is undetermined, and when it did not run
    /// because NAT64 was not decided by detection.
    pub external_nat64: Option<bool>,
    /// Compute threads available to the app; `None` while undetermined.
    pub available_threads: Option<i64>,
    /// Memory available to the app in bytes, or why it is undetermined.
    pub available_memory: Result<i64, String>,
    /// The node's volume storage supports copy-on-write snapshots.
    pub has_snapshots: bool,
    /// Human-readable identifier for the node, or why it is undetermined.
    pub node_name: Result<String, String>,
    /// The processor architecture, as Rust names it (e.g. `x86_64`).
    pub cpu_architecture: String,
    /// The subnets from which the proxy connects to pods, never empty.
    pub proxy_source_subnets: Vec<IpNet>,
    /// IANA timezone name of the host (e.g. `Pacific/Auckland`); `None` while
    /// the host's local timezone is undetermined.
    pub timezone: Option<String>,
    /// What an undetermined memory or node name does to an evaluation.
    pub undetermined: Undetermined,
}

/// What an undetermined host constant that has no stand-in value does to an
/// evaluation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Undetermined {
    /// The evaluation fails before the script runs, as the runtime has it.
    #[default]
    FailsEvaluation,
    /// The constant is left out of the scope, and the script fails where it
    /// reads it, as a definition check has it.
    FailsRead,
}

/// The proxy's source subnet outside a running daemon: the proxy network of an
/// all-zero host prefix.
// spec: CLI#check-host-constants
pub const CHECK_PROXY_SOURCE_SUBNET: Ipv6Net = Ipv6Net::new_assert(
    std::net::Ipv6Addr::new(0xfd5e, 0, 0, 0xff00, 0, 0, 0, 0),
    64,
);

/// The host constants that have no stand-in value while undetermined.
pub const UNDETERMINABLE: [&str; 2] = ["AVAILABLE_MEMORY", "NODE_NAME"];

/// The value of a host constant.
#[derive(Clone, PartialEq, Eq)]
pub enum HostConstant {
    Int(i64),
    Bool(bool),
    Text(String),
    Subnets(Vec<IpNet>),
}

/// The canonical text of the value, which is what a script reads.
///
/// Breaker inputs are the debug form of each constant, so deriving this
/// would hash the shape of the types behind a value: a dependency bump or a
/// new variant would churn every app's inputs without the host changing.
impl fmt::Debug for HostConstant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(n) => write!(f, "{n}"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Text(t) => write!(f, "{t}"),
            Self::Subnets(nets) => {
                for (i, net) in nets.iter().enumerate() {
                    if i > 0 {
                        f.write_str(",")?;
                    }
                    write!(f, "{net}")?;
                }
                Ok(())
            }
        }
    }
}

impl SystemFacts {
    /// Each host constant a script can read, by name, as these facts give it.
    ///
    /// A constant that is undetermined and has no stand-in value is left out.
    /// This is the one list of what a script sees of the host, which both an
    /// evaluation's scope and the inputs a breaker is judged against are
    /// made from.
    // spec: CONST#host-constants
    pub fn host_constants(&self) -> Vec<(&'static str, HostConstant)> {
        let mut constants = vec![(
            "AVAILABLE_THREADS",
            HostConstant::Int(self.available_threads.unwrap_or(1)),
        )];
        if let Ok(memory) = self.available_memory {
            constants.push(("AVAILABLE_MEMORY", HostConstant::Int(memory)));
        }
        constants.push((
            "CPU_ARCHITECTURE",
            HostConstant::Text(self.cpu_architecture.clone()),
        ));
        constants.push((
            "HOST_HAS_IPV4",
            HostConstant::Bool(self.ipv4_egress.unwrap_or(false)),
        ));
        constants.push((
            "HOST_HAS_IPV6",
            HostConstant::Bool(self.ipv6_egress.unwrap_or(false)),
        ));
        constants.push(("NAT64_ACTIVE", HostConstant::Bool(self.nat64_active)));
        constants.push(("HAS_SNAPSHOTS", HostConstant::Bool(self.has_snapshots)));
        if let Ok(name) = &self.node_name {
            constants.push(("NODE_NAME", HostConstant::Text(name.clone())));
        }
        constants.push((
            "PROXY_SOURCE_SUBNETS",
            HostConstant::Subnets(self.proxy_source_subnets.clone()),
        ));
        constants.push((
            "TIMEZONE",
            HostConstant::Text(self.timezone.clone().unwrap_or_else(|| "UTC".to_owned())),
        ));
        constants
    }

    /// Why the host constant `name` has no value, where it is one of
    /// [`UNDETERMINABLE`] and is undetermined.
    pub fn why_undetermined(&self, name: &str) -> Option<String> {
        let why = match name {
            "AVAILABLE_MEMORY" => self.available_memory.as_ref().err(),
            "NODE_NAME" => self.node_name.as_ref().err(),
            _ => None,
        }?;
        Some(format!("{name} cannot be determined: {why}"))
    }
}

impl Default for SystemFacts {
    /// Outside a running daemon the host's identity has no meaning, so the
    /// node name is empty; the compute figure is still the host's. Memory,
    /// egress and the time zone are read through a platform, which a
    /// non-daemon caller does not have, so they are undetermined.
    fn default() -> Self {
        Self {
            ipv4_egress: None,
            ipv6_egress: None,
            nat64_active: false,
            external_nat64: None,
            available_threads: detect_available_threads().ok(),
            available_memory: Err("the host's memory is read only by the daemon".to_owned()),
            has_snapshots: false,
            node_name: Ok(String::new()),
            cpu_architecture: std::env::consts::ARCH.to_owned(),
            proxy_source_subnets: vec![IpNet::V6(CHECK_PROXY_SOURCE_SUBNET)],
            timezone: None,
            undetermined: Undetermined::FailsEvaluation,
        }
    }
}

/// The number of compute threads available to the daemon process.
///
/// `std::thread::available_parallelism` honours cgroup CPU quotas, sched
/// affinity, and platform limits, which matches the spec's framing (the
/// threads available to the app, not the cores on the host).
// spec: CONST#host-constants
pub fn detect_available_threads() -> Result<i64, String> {
    let n = std::thread::available_parallelism()
        .map_err(|e| format!("cannot read the compute threads available: {e}"))?;
    Ok(i64::try_from(n.get()).unwrap_or(i64::MAX))
}

/// The host's name: its pretty name where one is configured, otherwise its
/// hostname. Most hosts configure no pretty name.
// spec: CONST#host-constants
pub fn detect_node_name() -> Result<String, String> {
    whoami::devicename()
        .or_else(|_| whoami::hostname())
        .map_err(|e| format!("cannot read the host's name: {e}"))
}

/// The host's IANA timezone name, or why it cannot be determined (e.g. an
/// unusual `/etc/localtime` configuration). An undetermined time zone is not
/// `UTC`: the caller decides what stands for it.
// spec: CONST#determining-host-constants
pub fn detect_timezone() -> Result<String, String> {
    let zone = iana_time_zone::get_timezone()
        .map_err(|e| format!("cannot read the host's time zone: {e}"))?;
    if zone.is_empty() {
        return Err("the host's time zone name is empty".to_owned());
    }
    Ok(zone)
}

static FACTS: RwLock<Option<SystemFacts>> = RwLock::new(None);

/// Record the host facts. First call wins; subsequent calls are ignored.
pub fn set(facts: SystemFacts) {
    let mut held = FACTS.write();
    if held.is_none() {
        *held = Some(facts);
    }
}

/// The recorded facts, or a default snapshot if [`set`] was never called.
pub fn get() -> SystemFacts {
    FACTS.read().clone().unwrap_or_else(unset)
}

/// What a caller that never recorded facts sees.
#[cfg(not(test))]
fn unset() -> SystemFacts {
    SystemFacts::default()
}

/// Core's own tests stand for a host whose memory is known, as the daemon's
/// is, so that the scripts they evaluate can read it.
#[cfg(test)]
fn unset() -> SystemFacts {
    SystemFacts {
        available_memory: Ok(1 << 30),
        ..SystemFacts::default()
    }
}

/// Host facts determined since the rest were set, each `None` where it
/// has not moved.
#[derive(Debug, Default)]
pub struct Determined {
    pub external_nat64: Option<bool>,
    pub ipv4_egress: Option<bool>,
    pub ipv6_egress: Option<bool>,
    pub timezone: Option<String>,
    pub available_threads: Option<i64>,
    pub available_memory: Option<i64>,
    pub node_name: Option<String>,
}

/// Record host facts that were undetermined when the rest were set and have
/// since been determined. A fact is only ever moved out of undetermined,
/// never changed once it holds.
// spec: CONST#determining-host-constants
pub fn determined(found: Determined) {
    let mut held = FACTS.write();
    let facts = held.get_or_insert_with(unset);
    if let Some(external) = found.external_nat64 {
        facts.external_nat64 = Some(external);
    }
    if let Some(v4) = found.ipv4_egress {
        facts.ipv4_egress = Some(v4);
    }
    if let Some(v6) = found.ipv6_egress {
        facts.ipv6_egress = Some(v6);
    }
    if let Some(zone) = found.timezone {
        facts.timezone = Some(zone);
    }
    if let Some(threads) = found.available_threads {
        facts.available_threads = Some(threads);
    }
    if let Some(memory) = found.available_memory {
        facts.available_memory = Ok(memory);
    }
    if let Some(name) = found.node_name {
        facts.node_name = Ok(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: CONST#host-constants
    #[test]
    fn outside_the_daemon_memory_is_undetermined() {
        assert!(SystemFacts::default().available_memory.is_err());
    }

    // spec: CONST#host-constants
    #[test]
    fn undetermined_egress_and_time_zone_take_their_stand_ins() {
        let facts = SystemFacts::default();
        assert_eq!((facts.ipv4_egress, facts.ipv6_egress), (None, None));
        assert_eq!(facts.timezone, None);
        let constants = facts.host_constants();
        let value = |name| {
            constants
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(value("HOST_HAS_IPV4"), Some(HostConstant::Bool(false)));
        assert_eq!(value("HOST_HAS_IPV6"), Some(HostConstant::Bool(false)));
        assert_eq!(
            value("TIMEZONE"),
            Some(HostConstant::Text("UTC".to_owned()))
        );
    }
}
