---
id: MTR
---

# Metrics

Applies to the figures the [runtime](../overview.md#runtime) samples about its [host](../overview.md#host), the workloads of its [apps](../overview.md#app) and their [ingress](../overview.md#ingress) traffic, and how it keeps them.

## Borrowed terms

| term | meaning |
| --- | --- |
| MET | bestool's [doctor metrics](https://github.com/beyondessential/bestool/blob/main/.workhorse/specs/tamanu/metrics.md), whose naming and kinds the metrics here follow |

## Terminology

### Metric

A named figure the runtime samples, of one [kind](#metric-kinds), with a fixed set of label keys.

### Series

One metric with one value for each of its label keys, such as the free space of the filesystem mounted at `/`.

### Sample

The value of one series at one sampling tick.

## Metric naming

Each metric MUST have a name in `snake_case` that is valid as a Prometheus metric name.
A metric that measures a duration or a size MUST name its unit in its name, as `_seconds` or `_bytes`.
A metric's dimensions, such as a mount point or a network interface, MUST be labels, not parts of its name.
Each metric MUST carry a short description for an operator.

> [!NOTE]
> These are MET's conventions, so that the figures a Seedling host keeps read the same as those of a host running bestool's daemon when both reach Canopy.

### Metric kinds

A metric is a gauge, a value that rises and falls, or a counter, a cumulative total that only rises until whatever produces it restarts.
A counter's name MUST end in `_total`, and no gauge's name does.

Where the source of a figure keeps a cumulative total, the runtime MUST publish it as a counter rather than as a count over the sampling interval.
The runtime MUST record a counter as its increase over each interval between consecutive samples.
A counter whose value is lower than at the previous sample has been reset, and the runtime MUST record no increase for that interval rather than a negative one or the value itself.
The runtime MUST record no increase for the interval ending at the first sample of a counter after the runtime starts.

> [!NOTE]
> A reset reads as the gap in knowledge it is, rather than as a spike that would wreck the scale of every graph covering it.

## Sampling

The runtime MUST sample its metrics every 60 seconds for as long as it runs, whether or not the host is [enrolled](canopy.md#enrolled) in Canopy.
It MUST bound each sampling run to a time shorter than the interval between runs.
The runtime MUST NOT start a sampling run while an earlier one is still in progress.

A series whose value the runtime cannot read on a tick, because the read failed or passed its bound, MUST have no sample for that tick.
The runtime MUST NOT record a value it could not read as zero, or as the value of an earlier sample.

When the runtime cannot store a sampling run's samples, or roll them up or remove expired points as [retention](#retention) requires, it MUST log the failure and file a [`metrics_unrecorded`](faults.md#host-faults) fault.
A failure to store samples MUST NOT hold up any other work of the runtime.

A series whose source is not running, such as the proxy or the resolver while no app is installed, MUST have no sample while it is not.

> [!NOTE]
> A missing sample shows as a gap in a graph, which is what an operator needs to see: a zero would claim the host was idle when Seedling could not tell.

## Host metrics

| metric | kind | labels | meaning |
| --- | --- | --- | --- |
| `host_cpu_seconds_total` | counter | `mode` | time the host's logical processors have spent in each mode, summed across them |
| `host_memory_total_bytes` | gauge | | the host's total memory |
| `host_memory_used_bytes` | gauge | | memory used, as the [memory check](host.md#memory-and-load) reckons it |
| `host_memory_cached_bytes` | gauge | | memory holding the page cache |
| `host_swap_total_bytes` | gauge | | the host's swap space |
| `host_swap_used_bytes` | gauge | | swap space in use |
| `host_load` | gauge | `period` | the load average over `1m`, `5m` and `15m` |
| `host_filesystem_size_bytes` | gauge | `mountpoint` | a filesystem's size |
| `host_filesystem_free_bytes` | gauge | `mountpoint` | a filesystem's space available to unprivileged users |
| `host_filesystem_inodes` | gauge | `mountpoint` | a filesystem's inode count |
| `host_filesystem_inodes_used` | gauge | `mountpoint` | a filesystem's inodes in use |
| `host_disk_read_bytes_total` | counter | `device` | bytes read from a disk |
| `host_disk_written_bytes_total` | counter | `device` | bytes written to a disk |
| `host_disk_reads_total` | counter | `device` | read operations completed on a disk |
| `host_disk_writes_total` | counter | `device` | write operations completed on a disk |
| `host_disk_busy_seconds_total` | counter | `device` | time a disk has spent with operations in progress |
| `host_network_received_bytes_total` | counter | `interface` | bytes received on a network interface |
| `host_network_sent_bytes_total` | counter | `interface` | bytes sent on a network interface |

The [Linux platform](../platform/linux.md#metrics) settles the processor modes, and which block devices count as disks.

The filesystem metrics MUST have a series for each filesystem the [`filesystems` fact](host.md#host-facts) lists, labelled with the mount point that fact gives it.
The inode metrics MUST have no series for a filesystem without a fixed inode count.
The network metrics MUST have a series for each network interface on the host other than loopback interfaces and the bridges and virtual links of containers, Seedling's pod networks included.

## Seedling metrics

The Seedling metrics describe what Seedling runs for the host as a whole rather than for one app.

| metric | kind | labels | meaning |
| --- | --- | --- | --- |
| `seedling_checks` | gauge | `source`, `result` | the number of checks of each result on the latest [report tick](canopy-reporting.md#report-tick), `source` being `host` for the [host checks](host.md#host-checks) and `seedling` for the [Seedling checks](canopy-reporting.md#seedling-checks) |
| `seedling_apps` | gauge | `status` | the number of apps in each [status](../interface/apps.md#status-derivation) |
| `seedling_active_faults` | gauge | | the number of active [faults](../overview.md#fault) |
| `seedling_active_operations` | gauge | | the number of [lifecycle operations](../overview.md#lifecycle-operation) in progress |
| `seedling_reconcile_iterations_total` | counter | | iterations of the [reconciliation loop](reconciliation.md#reconciliation-loop) completed |
| `seedling_reconcile_seconds_total` | counter | | time spent in iterations of the reconciliation loop |
| `seedling_proxy_requests_total` | counter | `class` | every request the [proxy](proxy.md) has answered, by status class as for `ingress_requests_total`, requests for no known hostname and [direct requests](proxy.md#direct-request) to HTTP services included |
| `seedling_proxy_received_bytes_total` | counter | | bytes of request bodies the proxy has received |
| `seedling_proxy_sent_bytes_total` | counter | | bytes of response bodies the proxy has sent |
| `seedling_dns_queries_total` | counter | `rcode` | queries the [resolver](resolver.md) has answered, by response code: `NOERROR`, `NXDOMAIN`, `SERVFAIL`, `REFUSED`, or `other` |
| `seedling_dns_cache_hits_total` | counter | | queries the resolver answered from its cache |
| `seedling_dns_latency_seconds` | gauge | `quantile` | the 50th, 95th and 99th percentiles of the time the resolver took to answer over the sampling interval, as for `ingress_latency_seconds` |
| `seedling_site_volume_used_bytes` | gauge | `volume` | space a [managed site volume](site-resources.md#site-volumes) uses, labelled with its name |
| `seedling_backup_runs_total` | counter | `type`, `instance`, `outcome` | runs of each [own backup type](backups.md#own-backup-type) and each [app backup](backups.md#app-backups) that ended with an [outcome](backups.md#outcome), by that outcome: `success`, `failure` or `skipped` |
| `seedling_backup_last_success_age_seconds` | gauge | `type`, `instance` | time since the latest successful run of the backup source ended, as the runtime records it; no sample while the source has never succeeded |
| `seedling_backup_duration_seconds` | gauge | `type`, `instance` | how long the latest run of the backup source to end took, as the runtime records it; no sample while none has ended |
| `seedling_backup_uploaded_bytes_total` | counter | `type`, `instance` | bytes successful runs of the backup source uploaded, as each reported them |

The backup metrics MUST label an app backup's series `instance` with the app's name.
The backup metrics MUST leave an own backup type's series without the `instance` label.

## App metrics

The app metrics have a series for each Deployment and Job of an app, labelled `app` with the app's name and `resource` with the resource as a fault's [`resource`](canopy-reporting.md#application-health) names it.
A [Postgres cluster](postgres/clusters.md#cluster-workloads) has app metrics as an app does, labelled `app` with the cluster's key.
A resource's series carries the figures of all its instances' containers together, so that it continues across replicas, restarts and upgrades.

| metric | kind | labels | meaning |
| --- | --- | --- | --- |
| `app_cpu_seconds_total` | counter | `app`, `resource` | processor time the resource's containers have used |
| `app_memory_bytes` | gauge | `app`, `resource` | memory the resource's containers use, page cache included |
| `app_io_read_bytes_total` | counter | `app`, `resource` | bytes the resource's containers have read from storage |
| `app_io_written_bytes_total` | counter | `app`, `resource` | bytes the resource's containers have written to storage |
| `app_network_received_bytes_total` | counter | `app`, `resource` | bytes the resource's pods have received |
| `app_network_sent_bytes_total` | counter | `app`, `resource` | bytes the resource's pods have sent |
| `app_volume_used_bytes` | gauge | `app`, `volume` | space an app's [volume](../overview.md#volume) uses, labelled with the volume's name |

A gauge's sample for a resource MUST be the sum of the values of its containers running at the tick.
A counter's increase for a resource over an interval MUST be the sum of the increases of the containers running at both ends of it.
A resource with no container running at a tick MUST have no sample for that tick.

> [!NOTE]
> Summing increases rather than raw totals keeps an upgrade, which replaces every container, from reading as a reset of the resource's counters.

## Volume use

`app_volume_used_bytes` and `seedling_site_volume_used_bytes` MUST have a series only for a volume whose use the filesystem holding it already accounts for, as the [Linux platform](../platform/linux.md#metrics) settles.
The runtime MUST NOT turn that accounting on, or measure a volume's use by reading through its files.

> [!NOTE]
> Reading through a volume's files costs time and I/O in proportion to its size on every tick.
> Whether the filesystem accounts for each volume's use, and how, changes how the whole filesystem performs, so it is the operator's choice; where it does not, the filesystem metrics still show a filesystem filling up.

## Ingress metrics

| metric | kind | labels | meaning |
| --- | --- | --- | --- |
| `ingress_requests_total` | counter | `app`, `hostname`, `class` | requests the proxy has answered for a hostname, by the class of the status it answered with: `1xx`, `2xx`, `3xx`, `4xx` or `5xx` |
| `ingress_latency_seconds` | gauge | `app`, `hostname`, `quantile` | the 50th, 95th and 99th percentiles, as `0.5`, `0.95` and `0.99`, of the time the proxy took to answer the hostname's requests over the sampling interval |

The ingress metrics are read from the runtime's own [proxy](proxy.md).
The ingress metrics MUST have series for the hostnames of [site ingresses](../overview.md#site-ingress) as well as those of apps, with `app` empty for a hostname a site ingress serves.
A hostname that received no request over a sampling interval MUST have no latency sample for it.

> [!NOTE]
> A rolled-up percentile is an approximation: the greatest 99th percentile over an hour is the worst minute's, but the mean of the 50th percentiles is not the hour's median.

## Retention

The runtime MUST keep each series at these resolutions, each for its own period.

| resolution | kept for |
| --- | --- |
| 1 minute | 1 day |
| 5 minutes | 9 days |
| 1 hour | 45 days |
| 1 day | 450 days |

A point of a resolution coarser than a minute covers an interval of that length aligned to UTC, and is rolled up once that interval has ended.
It MUST hold the least, the greatest and the mean of the samples it covers, the mean weighted by the number of samples, and for a counter, those of the rates per second of the intervals it covers.
An interval with no sample MUST have no point.
The runtime MUST remove each point once it is older than its resolution's period.

> [!NOTE]
> Keeping the minimum and maximum lets a spike survive the roll-up, where an average alone would flatten it.
> The coarser tiers follow how Munin keeps its data, with full detail for the first day.

## Removed apps

The samples of an app that is deregistered MUST be kept for as long as samples of their age are kept, and MUST then be removed as any other samples are.

> [!NOTE]
> Metrics are not sensitive, so an app's history outlives it for as long as the host's does.
> An app registered again under the same name continues the same series.
