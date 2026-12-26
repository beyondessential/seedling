//! Every metric the runtime samples: its name, kind, description and label
//! keys.

// spec: MTR#metric-naming
// spec: MTRM#metric-listing

/// Whether a metric rises and falls, or only rises until its source restarts.
// spec: MTR#metric-kinds
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Gauge,
    Counter,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gauge => "gauge",
            Self::Counter => "counter",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricDef {
    pub name: &'static str,
    pub kind: Kind,
    pub description: &'static str,
    pub labels: &'static [&'static str],
}

macro_rules! metrics {
    ($($ident:ident: $name:literal, $kind:ident, $labels:expr, $description:literal;)*) => {
        /// The metrics' names.
        pub mod name {
            $(pub const $ident: &str = $name;)*
        }

        /// Every metric, in the order the specs list them.
        pub static ALL: &[MetricDef] = &[
            $(MetricDef {
                name: $name,
                kind: Kind::$kind,
                description: $description,
                labels: &$labels,
            },)*
        ];
    };
}

metrics! {
    HOST_CPU_SECONDS_TOTAL: "host_cpu_seconds_total", Counter, ["mode"],
        "Time the host's logical processors have spent in each mode, summed across them";
    HOST_MEMORY_TOTAL_BYTES: "host_memory_total_bytes", Gauge, [],
        "The host's total memory";
    HOST_MEMORY_USED_BYTES: "host_memory_used_bytes", Gauge, [],
        "Memory used, as the memory check reckons it";
    HOST_MEMORY_CACHED_BYTES: "host_memory_cached_bytes", Gauge, [],
        "Memory holding the page cache";
    HOST_SWAP_TOTAL_BYTES: "host_swap_total_bytes", Gauge, [],
        "The host's swap space";
    HOST_SWAP_USED_BYTES: "host_swap_used_bytes", Gauge, [],
        "Swap space in use";
    HOST_LOAD: "host_load", Gauge, ["period"],
        "The load average over 1m, 5m and 15m";
    HOST_FILESYSTEM_SIZE_BYTES: "host_filesystem_size_bytes", Gauge, ["mountpoint"],
        "A filesystem's size";
    HOST_FILESYSTEM_FREE_BYTES: "host_filesystem_free_bytes", Gauge, ["mountpoint"],
        "A filesystem's space available to unprivileged users";
    HOST_FILESYSTEM_INODES: "host_filesystem_inodes", Gauge, ["mountpoint"],
        "A filesystem's inode count";
    HOST_FILESYSTEM_INODES_USED: "host_filesystem_inodes_used", Gauge, ["mountpoint"],
        "A filesystem's inodes in use";
    HOST_DISK_READ_BYTES_TOTAL: "host_disk_read_bytes_total", Counter, ["device"],
        "Bytes read from a disk";
    HOST_DISK_WRITTEN_BYTES_TOTAL: "host_disk_written_bytes_total", Counter, ["device"],
        "Bytes written to a disk";
    HOST_DISK_READS_TOTAL: "host_disk_reads_total", Counter, ["device"],
        "Read operations completed on a disk";
    HOST_DISK_WRITES_TOTAL: "host_disk_writes_total", Counter, ["device"],
        "Write operations completed on a disk";
    HOST_DISK_BUSY_SECONDS_TOTAL: "host_disk_busy_seconds_total", Counter, ["device"],
        "Time a disk has spent with operations in progress";
    HOST_NETWORK_RECEIVED_BYTES_TOTAL: "host_network_received_bytes_total", Counter, ["interface"],
        "Bytes received on a network interface";
    HOST_NETWORK_SENT_BYTES_TOTAL: "host_network_sent_bytes_total", Counter, ["interface"],
        "Bytes sent on a network interface";

    SEEDLING_CHECKS: "seedling_checks", Gauge, ["source", "result"],
        "The number of checks of each result on the latest report tick";
    SEEDLING_APPS: "seedling_apps", Gauge, ["status"],
        "The number of apps in each status";
    SEEDLING_ACTIVE_FAULTS: "seedling_active_faults", Gauge, [],
        "The number of active faults";
    SEEDLING_ACTIVE_OPERATIONS: "seedling_active_operations", Gauge, [],
        "The number of lifecycle operations in progress";
    SEEDLING_RECONCILE_ITERATIONS_TOTAL: "seedling_reconcile_iterations_total", Counter, [],
        "Iterations of the reconciliation loop completed";
    SEEDLING_RECONCILE_SECONDS_TOTAL: "seedling_reconcile_seconds_total", Counter, [],
        "Time spent in iterations of the reconciliation loop";
    SEEDLING_PROXY_REQUESTS_TOTAL: "seedling_proxy_requests_total", Counter, ["class"],
        "Every request the proxy has answered, by status class, requests for no known hostname included";
    SEEDLING_PROXY_RECEIVED_BYTES_TOTAL: "seedling_proxy_received_bytes_total", Counter, [],
        "Bytes of request bodies the proxy has received";
    SEEDLING_PROXY_SENT_BYTES_TOTAL: "seedling_proxy_sent_bytes_total", Counter, [],
        "Bytes of response bodies the proxy has sent";
    SEEDLING_DNS_QUERIES_TOTAL: "seedling_dns_queries_total", Counter, ["rcode"],
        "Queries the resolver has answered, by response code";
    SEEDLING_DNS_CACHE_HITS_TOTAL: "seedling_dns_cache_hits_total", Counter, [],
        "Queries the resolver answered from its cache";
    SEEDLING_DNS_LATENCY_SECONDS: "seedling_dns_latency_seconds", Gauge, ["quantile"],
        "The 50th, 95th and 99th percentiles of the time the resolver took to answer over the sampling interval";
    SEEDLING_SITE_VOLUME_USED_BYTES: "seedling_site_volume_used_bytes", Gauge, ["volume"],
        "Space a managed site volume uses";
    SEEDLING_BACKUP_RUNS_TOTAL: "seedling_backup_runs_total", Counter, ["type", "instance", "outcome"],
        "Runs of each own backup type and each app backup that ended with an outcome, by that outcome";
    SEEDLING_BACKUP_LAST_SUCCESS_AGE_SECONDS: "seedling_backup_last_success_age_seconds", Gauge, ["type", "instance"],
        "Time since the latest successful run of the type ended";
    SEEDLING_BACKUP_DURATION_SECONDS: "seedling_backup_duration_seconds", Gauge, ["type", "instance"],
        "How long the latest run of the type to end took";
    SEEDLING_BACKUP_UPLOADED_BYTES_TOTAL: "seedling_backup_uploaded_bytes_total", Counter, ["type", "instance"],
        "Bytes successful runs of the type uploaded";

    APP_CPU_SECONDS_TOTAL: "app_cpu_seconds_total", Counter, ["app", "resource"],
        "Processor time the resource's containers have used";
    APP_MEMORY_BYTES: "app_memory_bytes", Gauge, ["app", "resource"],
        "Memory the resource's containers use, page cache included";
    APP_IO_READ_BYTES_TOTAL: "app_io_read_bytes_total", Counter, ["app", "resource"],
        "Bytes the resource's containers have read from storage";
    APP_IO_WRITTEN_BYTES_TOTAL: "app_io_written_bytes_total", Counter, ["app", "resource"],
        "Bytes the resource's containers have written to storage";
    APP_NETWORK_RECEIVED_BYTES_TOTAL: "app_network_received_bytes_total", Counter, ["app", "resource"],
        "Bytes the resource's pods have received";
    APP_NETWORK_SENT_BYTES_TOTAL: "app_network_sent_bytes_total", Counter, ["app", "resource"],
        "Bytes the resource's pods have sent";
    APP_VOLUME_USED_BYTES: "app_volume_used_bytes", Gauge, ["app", "volume"],
        "Space an app's volume uses";

    INGRESS_REQUESTS_TOTAL: "ingress_requests_total", Counter, ["app", "hostname", "class"],
        "Requests the proxy has answered for a hostname, by the class of the status it answered with";
    INGRESS_LATENCY_SECONDS: "ingress_latency_seconds", Gauge, ["app", "hostname", "quantile"],
        "The 50th, 95th and 99th percentiles of the time the proxy took to answer the hostname's requests over the sampling interval";
}

/// The metric named `name`.
pub fn find(name: &str) -> Option<&'static MetricDef> {
    ALL.iter().find(|m| m.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: MTR#metric-naming
    #[test]
    fn every_name_is_a_snake_case_prometheus_name() {
        for m in ALL {
            assert!(
                m.name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                    && !m.name.starts_with(|c: char| c.is_ascii_digit()),
                "{}",
                m.name
            );
            assert!(!m.description.is_empty(), "{}", m.name);
        }
    }

    // spec: MTR#metric-kinds
    #[test]
    fn a_counters_name_ends_in_total_and_no_gauges_does() {
        for m in ALL {
            assert_eq!(
                m.name.ends_with("_total"),
                m.kind == Kind::Counter,
                "{}",
                m.name
            );
        }
    }

    #[test]
    fn names_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for m in ALL {
            assert!(seen.insert(m.name), "{} twice", m.name);
        }
    }
}
