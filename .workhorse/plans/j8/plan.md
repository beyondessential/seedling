# Record and graph metrics

Seedling samples host, Seedling, app and ingress metrics every minute into a store of its own, keeps them in tiers, answers range queries over the operator interface and the CLI, and graphs them on the console's host and app pages. It also reports where the console is reached on the tailnet, as `metricsUrl` and `consoleUrl`, for Canopy to link to.

## Notes

- Storage-pressure pruning is not specced yet, but may come later: under disk pressure the store could drop series no live app owns, or coarse tiers, ahead of anything else. Once metrics are pushed to Canopy, local retention past the first week matters less, which makes pruning cheaper to add.
- The metrics store is a database file of its own beside the runtime's, so sampling writes never contend with the runtime's and the main database stays small (from E5's working doc).
- Backup metrics (`seedling_backup_*`, by backup type) are filed as an issue on K8, whose backups spec isn't on main yet. Whichever of J8 and K8 merges second adds the rows to the Seedling metrics table and samples them.

## Tech notes

- **Store layout.** `metrics.db` beside `seedling.db`, with its own schema version table, not `runtime/db.rs`'s migration chain. Tables: `metrics` (name, kind), `series` (metric, labels as canonical sorted JSON, unique), and one `points` table keyed `(series, resolution, at)` holding `min`, `max`, `avg` and `n`, the number of samples covered. A 1-minute point is one sample, with `min = max = avg` and `n = 1`. Counters are stored as rates per second from the start, so a roll-up and a query treat both kinds the same way.
- **Counter increases** live in memory in the sampler: the previous raw total per series, and per container for app metrics. The map is empty on start, so the first tick after a restart records no increase, as MTR requires. A raw total lower than the previous one records no point for that interval.
- **Roll-ups** run after each sampling run's write. Each coarser resolution rolls up every aligned UTC interval that has ended and has no point yet, reading the next finer resolution and weighting by `n`. Expired points are removed in the same transaction. Any failure files `metrics_unrecorded` through `sync_faults`, keyed `(_system, metrics_unrecorded, "")`. A run whose write, roll-up and removal all succeed clears it.
- **Percentiles** (`ingress_latency_seconds`, `seedling_dns_latency_seconds`) come from the change in a Prometheus histogram's buckets between two ticks, interpolated linearly within a bucket as `histogram_quantile` does. A hostname with no change in its count has no sample.
- **Proxy source.** Caddy's own metrics, with `metrics.per_host` set on the HTTP app, scraped from `/metrics` on the admin socket the runtime already uses. The `host` label is mapped to an app through the ingress hostnames the runtime has recorded, never by the shape of the name. A site ingress hostname maps to `app = ""`.
- **Resolver source.** CoreDNS's `prometheus` plugin, added to the generated Corefile on the resolver container's address, and scraped by the daemon across the resolver bridge. Adding it changes the Corefile fingerprint, so existing resolvers restart once on upgrade.
- **App resource source.** Each instance's transient unit has a cgroup v2 directory, which gives `cpu.stat` `usage_usec`, `memory.current` and `io.stat` `rbytes`/`wbytes`. The network figures come from the host-side link of each instance's pod network, with receive and send swapped, because the host side receives what the pod sends. Instances are found through recorded identity, not unit-name prefixes.
- **Volume use** is read from `/sys/fs/btrfs/<fsid>/qgroups/0_<subvolid>/referenced`. That directory exists only while quotas, full or simple, are enabled, so nothing is enabled or walked.
- **Bounds.** Each source read runs under its own timeout inside a run bound of 50 s. A source that fails or times out yields no samples for its series that tick (`Option`, never zero). The tick uses `MissedTickBehavior::Skip`, so runs never overlap.
- **Removed apps.** App deregistration and teardown must not touch `metrics.db`. Only retention removes their points.

- **Store handle.** `MetricsStore` opens `metrics.db` on the first run that can and again on each run while it has not, so a store that cannot be opened files `metrics_unrecorded` without stopping the daemon, and recovers without a restart.
- **Host filesystems** come from the `filesystems` fact of the latest host tick, passed to the platform, so sampling never repeats the machine-facts probe. No filesystem series exist before the first host tick.
- **Caddy request counts** read `caddy_http_request_duration_seconds_count` summed over `handler`, `method` and `server`, because Caddy instruments a route once however many handlers it holds.
- **No `docs/failure-modes.md` entry:** sampling follows the existing rule that an unreadable figure is left out, never zero.

## Decisions

- The console draws graphs with uPlot: bands, unjoined gaps and a cursor synced across graphs are built in. No hand-written charting. Another charting library such as d3 is acceptable if uPlot falls short, but the graphs are not drawn by hand.
- The daemon parses the Prometheus text exposition from Caddy and CoreDNS with the `prometheus-parse` crate (added with `cargo add`, full version pinned).

## Metric definitions and store

- [x] `crates/core/src/runtime/metrics.rs` with submodules: a static registry of every metric (name, kind, description, label keys) matching MTR's tables, used by sampling and by `/metrics/list`
- [x] `metrics/store.rs`: open or create `metrics.db`, schema version table, `series` upsert by canonical labels, batch insert of one run's 1-minute points in a single transaction
- [x] `metrics/store.rs`: roll-ups to 5 m, 1 h and 1 d over ended aligned UTC intervals, weighting by `n`, intervals with no point skipped
- [x] `metrics/store.rs`: retention removal per resolution (1 d, 9 d, 45 d, 450 d)
- [x] `metrics/store.rs`: the range query (finest resolution still kept for `from`, `step` combining to the smallest multiple, a 2000-point cap, weighted means, every matching series returned even with no points)
- [x] Unit tests: counter reset and first-sample handling, roll-up arithmetic and alignment, gaps staying gaps, retention edges, query resolution choice, step and cap combining, the label filter returning empty series
- [x] Open the store in `crates/daemon/src/main.rs` beside `seedling.db`, keeping the store's failure to open from stopping the daemon (log, file `metrics_unrecorded`, keep running)

## Sampling loop

- [x] `metrics/sampler.rs`: a 60 s tick spawned from the daemon, enrolled or not, with no overlapping runs and a 50 s run bound
- [x] Counter tracking: previous totals per series and per container, increases summed over containers present at both ticks, no point on reset or on the first tick
- [x] Write, roll up and remove on a blocking thread; on failure log an error and `sync_faults` `metrics_unrecorded`, clearing it on a fully successful run
- [x] Add `metrics_unrecorded` to the host fault kinds wherever `_system` fault kinds are enumerated
- [x] Tests with a fake source: a failed read leaves no sample, a stopped source leaves no sample, a write failure files and a later success clears the fault

## Host metrics (Linux)

- [x] A `MetricsSource` trait in `crates/core/src/system` (beside `HostSource`), with a stub implementation for tests and the stub system
- [x] `crates/linux`: `/proc/stat` CPU modes (`user` … `steal`) summed across processors, as seconds
- [x] Memory and swap from `/proc/meminfo`, with `host_memory_used_bytes` sharing the memory check's own calculation (extract it rather than duplicate it)
- [x] `/proc/loadavg` for `host_load{period}`
- [x] Filesystem size, free and inodes via `statvfs` for each filesystem the `filesystems` fact lists, using the same listing function under the run bound; no inode series when `f_files == 0`
- [x] `/proc/diskstats` for whole block devices, excluding loop, `ram`, `zram`, `sr` and `dm-` devices; sectors converted to bytes; busy time from the I/O-ticks field
- [x] `/sys/class/net/*/statistics` for interfaces other than loopback, bridges, veths and Seedling's pod network links (classified by link kind via the existing `netinfo` code, not by name)
- [x] Parser unit tests against captured `/proc` fixtures

## App and volume metrics

- [x] Find each Deployment's and Job's running instances and their unit cgroups from recorded identity (observer and DB), labelled `app` and `resource` as a fault's `resource` names it
- [x] Read `cpu.stat`, `memory.current` and `io.stat` per container cgroup; sum gauges over running containers and sum per-container increases for counters
- [x] Pod network traffic from each instance's host-side link statistics, with receive and send swapped
- [x] `app_volume_used_bytes` and `seedling_site_volume_used_bytes` from BTRFS qgroup sysfs `referenced`, only where the qgroup directory exists; reuse `crates/linux/src/volume_storage.rs` to find each volume's subvolume ID and filesystem UUID
- [x] Tests: replicas summed into one series, an upgrade that replaces containers recording no reset, a resource with no running container recording no sample, a volume without quotas having no series

## Ingress, proxy and resolver metrics

- [x] Enable Caddy metrics with `per_host` in `crates/core/src/system/caddy/config.rs`; update config tests
- [x] Scrape Caddy `/metrics` over the admin socket; parse it with `prometheus-parse`; derive `ingress_requests_total{app,hostname,class}`, `seedling_proxy_requests_total{class}` including unmatched hosts, and the proxy body byte totals from the request and response size `_sum`s
- [x] `ingress_latency_seconds` from request-duration histogram deltas per hostname; no sample for a hostname with no requests in the interval
- [x] Map hostnames to apps via the recorded ingress and site ingress tables; no series while Caddy is not running
- [x] Add the `prometheus` plugin to the Corefile in `crates/core/src/system/resolver/config.rs`; scrape it; derive `seedling_dns_queries_total{rcode}`, with codes outside the named four as `other`, `seedling_dns_cache_hits_total` and `seedling_dns_latency_seconds`; no series while the resolver is not running
- [x] Tests: the histogram quantile function, class and rcode bucketing, the host-to-app mapping including site ingresses

## Seedling metrics

- [x] `seedling_checks{source,result}` from the latest report tick's host and Seedling check results (keep them where the canopy reporting loop already holds them)
- [x] `seedling_apps{status}`, `seedling_active_faults` and `seedling_active_operations` from the same counts the Seedling detail reports
- [x] Add iteration count and cumulative duration counters to `crates/core/src/system/reconcile.rs` for `seedling_reconcile_iterations_total` and `seedling_reconcile_seconds_total`

## Operator interface and CLI

- [x] Protocol types for `/metrics/list` and `/metrics/query` in `crates/protocol`
- [x] `crates/core/src/oi/handler/metrics.rs`, routed in `oi/handler.rs`: refuse an unknown metric, an unknown label key or an end not after the start; `to` defaulting to now
- [x] Handler tests covering each refusal and a populated query
- [x] `crates/ctl/src/metrics.rs`: `metrics list` and `metrics query <metric>` with `--since`, or `--from`/`--to` (refusing both forms together), repeatable `--label key=value` and `--step`; print each series under its labels with time, min, max and average per point

## Console address

- [x] `/server/web-listeners` in `oi/handler/status.rs`: refuse actors whose `kind` isn't `web` and malformed socket addresses; hold the addresses per connection in OI state, replace them on each report, drop them when the connection closes
- [x] `crates/web/src/daemon.rs`: report the HTTP listener's bound addresses on each daemon connection; warn when the report fails, without counting it as a failed connection attempt
- [x] Read the Tailscale Serve configuration and the node's DNS name from the local API in `crates/core/src/runtime/tailscale.rs`
- [x] Derive the console address: an HTTPS handler whose proxy target matches a reported address (`localhost` matching a reported loopback address on the same port), giving `https://<name>:<port><path>` without a trailing `/`, first in byte order when several match, and absent when nothing matches or the read fails
- [x] Add the `metricsUrl` host fact (`<console address>/host`) and `consoleUrl` in the Seedling detail, both left out while there is no console address; extend the host report tests

## Console

- [x] API types and a `useMetricsQuery` hook in `crates/web/frontend/src/lib/api.ts` and `hooks/`
- [x] Add uPlot (`npm install`, version pinned) and a metric graph component on it with a min–max band behind the average, gaps left unjoined, counters as rates per second, one unit per axis, unit formatters (bytes, bytes/s, cores, seconds, counts and rates), and legends for two or more series
- [x] Page-level shared range (1 d default, plus 9 d, 45 d and 450 d) and a shared cursor across all graphs on a page via uPlot cursor sync, with the tooltip on the hovered graph only
- [x] Host page Metrics section (Host, Seedling and Site ingress groups, as in the host mockup), placed between Checks and Facts
- [x] App detail Metrics section per resource and per hostname (as in the app mockup), placed after Resources
- [x] Collapsible sections under their headings on `Host.tsx` and `AppDetail.tsx`, every section expanded on load; collapsing the Metrics section hides the range buttons
- [x] Vitest coverage: rendering with gaps, the shared cursor, a failed query showing its error rather than an empty graph, collapse toggling

## Docs and finish

- [x] `docs/runtime-overview.md`: the metrics store, sampling, and where `metrics.db` lives; `docs/deploying.md`: BTRFS quotas as the operator's choice for volume use, and the Tailscale Serve link
- [x] `docs/failure-modes.md`, if sampling surfaces a new failure pattern worth a rule
- [x] Draft the card's test cases
- [x] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`, and the frontend lint and tests
