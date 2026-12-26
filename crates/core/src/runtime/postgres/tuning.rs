//! What each cluster runs with: the host's Postgres budget, each cluster's
//! part of it, the connections a part can sustain, and the PostgreSQL settings
//! computed from them.
//!
//! The values start from the ones bestool's tuning gives a PostgreSQL server
//! (pgtune's, for an OLTP workload on SSD storage), with its headroom for the
//! workloads beside the server taken once from the host rather than from each
//! cluster's part.

use std::{collections::BTreeMap, num::NonZeroU64};

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const GIB: u64 = 1024 * MIB;

/// The memory a connection is allowed, beyond the shared buffers, when
/// counting how many connections a part can sustain.
const CONNECTION_MEMORY: u64 = 16 * MIB;

/// Connections kept for superusers: the runtime's own and operators'
/// superuser shells.
pub const SUPERUSER_RESERVED_CONNECTIONS: u32 = 3;

/// Every connection the runtime keeps for itself and for operators' shells,
/// beyond those the mapped databases declare. More than the superuser
/// reservation, which PostgreSQL requires to be below `max_connections`.
pub const KEPT_CONNECTIONS: u32 = SUPERUSER_RESERVED_CONNECTIONS + 2;

/// The host's memory and processors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostResources {
    /// Total memory, in bytes.
    pub memory: u64,
    /// Logical processors.
    pub processors: u32,
}

/// The memory and processors the host's clusters share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// Memory, in bytes.
    pub memory: u64,
    pub processors: u32,
}

/// What an operator has set of the host's Postgres budget, each value `None`
/// where it takes the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OperatorBudget {
    pub memory: Option<u64>,
    pub processors: Option<u32>,
}

/// The budget the host gives its clusters where no operator has set one: what
/// remains once headroom for the host and its apps is set aside.
// spec: PGCL#resource-parts
pub fn default_budget(host: HostResources) -> Budget {
    let memory = if host.memory >= 8 * GIB {
        host.memory - 4 * GIB
    } else {
        host.memory / 2
    };
    let processors = match host.processors {
        n if n >= 8 => n - 4,
        n if n >= 5 => 4,
        n if n >= 2 => 2,
        _ => 1,
    };
    Budget { memory, processors }
}

/// The host's Postgres budget: what the operator set, no more than the host
/// holds, and the default for what they did not.
// spec: PGCL#resource-parts
pub fn budget(host: HostResources, operator: OperatorBudget) -> Budget {
    let default = default_budget(host);
    Budget {
        memory: operator
            .memory
            .map_or(default.memory, |m| m.min(host.memory)),
        processors: operator
            .processors
            .map_or(default.processors, |p| p.min(host.processors)),
    }
}

/// A cluster's part of the Postgres budget.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    /// Memory, in bytes.
    pub memory: u64,
    pub processors: f64,
}

impl Part {
    /// The processors the part sizes worker settings for: whole ones, and at
    /// least one.
    fn whole_processors(self) -> u32 {
        (self.processors.floor() as u32).max(1)
    }
}

/// Each weight's part of `budget`, in the order given.
// spec: PGCL#resource-parts
pub fn parts(budget: Budget, weights: &[f64]) -> Vec<Part> {
    let total: f64 = weights.iter().sum();
    weights
        .iter()
        .map(|w| {
            let share = if total > 0.0 { w / total } else { 0.0 };
            Part {
                memory: (budget.memory as f64 * share) as u64,
                processors: f64::from(budget.processors) * share,
            }
        })
        .collect()
}

fn shared_buffers_kib(part: Part) -> u64 {
    part.memory / KIB / 4
}

/// The `shared_buffers` computed for `part`, which PostgreSQL does not take
/// below 128 kB.
fn computed_shared_buffers_kib(part: Part) -> u64 {
    shared_buffers_kib(part).max(128)
}

/// The most shared memory, in bytes, a cluster with `part` can hold beside
/// its shared buffers.
///
/// Never zero, which the container runtime takes as no limit.
// spec: PGCL#shared-memory
pub fn shared_memory_limit(part: Part) -> NonZeroU64 {
    let left = part
        .memory
        .saturating_sub(computed_shared_buffers_kib(part) * KIB);
    NonZeroU64::new(left).unwrap_or(NonZeroU64::MIN)
}

/// How many connections the cluster's databases can have within `part`, once
/// the connections the runtime keeps are taken.
// spec: PGCL#computed-settings
pub fn capacity(part: Part) -> u32 {
    let free = part.memory.saturating_sub(shared_buffers_kib(part) * KIB);
    let total = u32::try_from(free / CONNECTION_MEMORY).unwrap_or(u32::MAX);
    total.saturating_sub(KEPT_CONNECTIONS)
}

/// How many connections the cluster's databases can have, where an override
/// of `max_connections` is in force no more than it leaves.
// spec: PGCL#overrides
pub fn sustainable(part: Part, max_connections_override: Option<u32>) -> u32 {
    let by_memory = capacity(part);
    match max_connections_override {
        Some(o) => by_memory.min(o.saturating_sub(KEPT_CONNECTIONS)),
        None => by_memory,
    }
}

/// The connection bounds of the Postgres databases mapped to a cluster,
/// summed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Connections {
    pub minimum: u32,
    pub maximum: u32,
}

/// The cluster's connection count: what its databases may have at most, no
/// more than the part sustains, with the connections the runtime keeps.
// spec: PGCL#computed-settings
pub fn connection_count(part: Part, connections: Connections) -> u32 {
    connections.maximum.min(capacity(part)) + KEPT_CONNECTIONS
}

/// The lowest `max_connections` an override may set: the databases'
/// minimums with the connections the runtime keeps.
// spec: PGCL#overrides
pub fn lowest_max_connections(connections: Connections) -> u32 {
    connections.minimum.saturating_add(KEPT_CONNECTIONS)
}

/// Render a kibibyte quantity in the largest unit that divides it exactly.
fn render_kib(kib: u64) -> String {
    if kib.is_multiple_of(MIB) {
        format!("{}GB", kib / MIB)
    } else if kib.is_multiple_of(KIB) {
        format!("{}MB", kib / KIB)
    } else {
        format!("{kib}kB")
    }
}

/// The settings a cluster runs with for `part`, its major version and its
/// connection count, in a fixed order.
// spec: PGCL#computed-settings
pub fn compute(part: Part, major: u32, max_connections: u32) -> Vec<(&'static str, String)> {
    let ram_kib = part.memory / KIB;
    let cpus = part.whole_processors();
    let shared = shared_buffers_kib(part);
    let maintenance = (ram_kib / 16).min(8 * MIB);
    let wal_buffers = {
        let capped = (shared * 3 / 100).clamp(32, 16 * KIB);
        if capped > 14 * KIB && capped < 16 * KIB {
            16 * KIB
        } else {
            capped
        }
    };
    let work_mem = {
        let parallel = if cpus >= 4 { cpus } else { 8 };
        let divisor = (u64::from(max_connections) + u64::from(parallel)) * 3;
        (ram_kib.saturating_sub(shared) / divisor.max(1)).max(4 * KIB)
    };

    let mut out = vec![
        ("max_connections", max_connections.to_string()),
        (
            "shared_buffers",
            render_kib(computed_shared_buffers_kib(part)),
        ),
        ("effective_cache_size", render_kib((ram_kib * 3 / 4).max(8))),
        ("maintenance_work_mem", render_kib(maintenance.max(KIB))),
        ("checkpoint_completion_target", "0.9".to_owned()),
        ("wal_buffers", render_kib(wal_buffers)),
        ("default_statistics_target", "100".to_owned()),
        ("random_page_cost", "1.1".to_owned()),
        ("effective_io_concurrency", "200".to_owned()),
        ("work_mem", render_kib(work_mem)),
        (
            "huge_pages",
            if shared >= 2 * MIB { "try" } else { "off" }.to_owned(),
        ),
        ("min_wal_size", "2GB".to_owned()),
        ("max_wal_size", "8GB".to_owned()),
    ];
    if cpus >= 4 {
        let per_gather = cpus.div_ceil(2).min(4);
        out.push(("max_worker_processes", cpus.to_string()));
        out.push(("max_parallel_workers_per_gather", per_gather.to_string()));
        out.push(("max_parallel_workers", cpus.to_string()));
        out.push(("max_parallel_maintenance_workers", per_gather.to_string()));
    }
    if cpus >= 32 {
        out.push(("autovacuum_max_workers", "5".to_owned()));
    } else if cpus >= 16 {
        out.push(("autovacuum_max_workers", "4".to_owned()));
    }
    if maintenance >= 2 * MIB {
        out.push(("autovacuum_work_mem", "2GB".to_owned()));
    }
    if major >= 18 {
        let io_workers = (cpus / 4).clamp(3, 32);
        if io_workers > 3 {
            out.push(("io_workers", io_workers.to_string()));
        }
    }
    out.push(("jit", "off".to_owned()));
    out.push(("wal_compression", "on".to_owned()));
    out
}

/// Quote `value` as a configuration file string.
fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for c in value.chars() {
        match c {
            '\'' => out.push_str("''"),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// The configuration file text for `computed` settings with `overrides` in
/// place of the computed values they name.
// spec: PGCL#overrides
pub fn render(computed: &[(&'static str, String)], overrides: &BTreeMap<String, String>) -> String {
    let mut out = String::from("# Written by Seedling. Changes made here are overwritten.\n");
    for (name, value) in computed {
        if overrides.contains_key(*name) {
            continue;
        }
        out.push_str(&format!("{name} = {}\n", quote(value)));
    }
    for (name, value) in overrides {
        out.push_str(&format!("{name} = {}\n", quote(value)));
    }
    out
}

/// Whether `name` has the shape of a PostgreSQL setting name, so that it
/// cannot break out of its line in the configuration file.
pub fn is_setting_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// Whether `value` can be written as a configuration file string.
pub fn is_setting_value(value: &str) -> bool {
    !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(settings: &'a [(&'static str, String)], name: &str) -> Option<&'a str> {
        settings
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    fn host(gib: u64, processors: u32) -> HostResources {
        HostResources {
            memory: gib * GIB,
            processors,
        }
    }

    // spec: PGCL#resource-parts
    #[test]
    fn the_default_budget_holds_back_headroom_once() {
        assert_eq!(
            default_budget(host(16, 8)),
            Budget {
                memory: 12 * GIB,
                processors: 4
            }
        );
        assert_eq!(
            default_budget(host(4, 2)),
            Budget {
                memory: 2 * GIB,
                processors: 2
            }
        );
    }

    // spec: PGCL#resource-parts
    #[test]
    fn an_operator_budget_is_no_more_than_the_host_holds() {
        let set = OperatorBudget {
            memory: Some(64 * GIB),
            processors: None,
        };
        assert_eq!(
            budget(host(16, 8), set),
            Budget {
                memory: 16 * GIB,
                processors: 4
            }
        );
    }

    // spec: PGCL#resource-parts
    #[test]
    fn weights_split_the_budget_rather_than_the_host() {
        let split = parts(
            budget(host(16, 8), OperatorBudget::default()),
            &[1.0, 1.0, 2.0],
        );
        assert_eq!(split[0].memory, 3 * GIB);
        assert_eq!(split[2].memory, 6 * GIB);
        assert!((split[2].processors - 2.0).abs() < f64::EPSILON);
        assert_eq!(split.iter().map(|p| p.memory).sum::<u64>(), 12 * GIB);
    }

    /// One cluster with the whole budget runs the values bestool gives a host
    /// whose budget that is.
    // spec: PGCL#computed-settings
    #[test]
    fn a_whole_budget_gives_bestools_values() {
        let part = parts(budget(host(16, 8), OperatorBudget::default()), &[1.0])[0];
        let settings = compute(part, 18, 100);
        assert_eq!(get(&settings, "shared_buffers"), Some("3GB"));
        assert_eq!(get(&settings, "effective_cache_size"), Some("9GB"));
        assert_eq!(get(&settings, "maintenance_work_mem"), Some("768MB"));
        assert_eq!(get(&settings, "max_worker_processes"), Some("4"));
        assert_eq!(get(&settings, "huge_pages"), Some("try"));
        assert_eq!(get(&settings, "max_connections"), Some("100"));
    }

    // spec: PGCL#shared-memory
    #[test]
    fn the_shared_memory_limit_is_the_part_less_its_computed_shared_buffers() {
        let part = parts(budget(host(16, 8), OperatorBudget::default()), &[1.0])[0];
        assert_eq!(get(&compute(part, 18, 100), "shared_buffers"), Some("3GB"));
        assert_eq!(shared_memory_limit(part).get(), 9 * GIB);
    }

    #[test]
    fn the_smallest_part_still_has_a_shared_memory_limit() {
        for memory in [0, 1, 128 * KIB] {
            let part = Part {
                memory,
                processors: 1.0,
            };
            assert_eq!(shared_memory_limit(part), NonZeroU64::MIN);
        }
    }

    // spec: PGCL#computed-settings
    #[test]
    fn the_connection_count_is_the_declared_maximum_within_capacity() {
        let part = Part {
            memory: 4 * GIB,
            processors: 2.0,
        };
        let declared = Connections {
            minimum: 2,
            maximum: 40,
        };
        assert_eq!(connection_count(part, declared), 40 + KEPT_CONNECTIONS);
        let flood = Connections {
            minimum: 2,
            maximum: 1_000_000,
        };
        assert_eq!(
            connection_count(part, flood),
            capacity(part) + KEPT_CONNECTIONS
        );
        assert!(connection_count(part, Connections::default()) > SUPERUSER_RESERVED_CONNECTIONS);
    }

    // spec: PGCL#overrides
    #[test]
    fn an_override_of_max_connections_bounds_what_is_sustainable() {
        let part = Part {
            memory: 4 * GIB,
            processors: 2.0,
        };
        assert_eq!(sustainable(part, Some(25)), 25 - KEPT_CONNECTIONS);
        assert_eq!(sustainable(part, None), capacity(part));
    }

    // spec: PGCL#overrides
    #[test]
    fn an_override_replaces_the_computed_value() {
        let computed = vec![("work_mem", "4MB".to_owned()), ("jit", "off".to_owned())];
        let overrides = BTreeMap::from([("work_mem".to_owned(), "64MB".to_owned())]);
        let text = render(&computed, &overrides);
        assert!(text.contains("work_mem = '64MB'\n"));
        assert!(!text.contains("'4MB'"));
        assert!(text.contains("jit = 'off'\n"));
    }

    #[test]
    fn a_quote_or_backslash_stays_inside_its_string() {
        let overrides = BTreeMap::from([("search_path".to_owned(), r"a'b\c".to_owned())]);
        assert!(render(&[], &overrides).contains(r"search_path = 'a''b\\c'"));
    }

    #[test]
    fn setting_names_and_values_cannot_break_their_line() {
        assert!(is_setting_name("pg_stat_statements.max"));
        assert!(!is_setting_name("work_mem\nlisten_addresses"));
        assert!(!is_setting_name("1abc"));
        assert!(!is_setting_value("64MB\nport = 1"));
    }
}
