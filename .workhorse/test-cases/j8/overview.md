# Record and graph metrics: test cases

Cases marked with an automated test are covered by one; the rest are for a tester on a real host.

## Sampling and storage

- [x] A first tick after the daemon starts records no point for any counter, and the next tick records a rate (verifies spec: MTR#metric-kinds)
- [x] A counter that drops between ticks records no point for that interval, and the one after it does (verifies spec: MTR#metric-kinds)
- [x] A source that reads nothing, or passes its time limit, leaves no sample and does not stop the other sources (verifies spec: MTR#sampling)
- [x] A store that cannot be opened files `metrics_unrecorded`, and the next run that stores samples clears it (verifies spec: MTR#sampling)
- [x] Five 1-minute points roll up to one 5-minute point holding the least, greatest and mean; an interval with no sample has no point (verifies spec: MTR#retention)
- [x] A point is removed once older than its resolution's period, and exactly that old is kept (verifies spec: MTR#retention)
- [ ] Restart the daemon: points from before the restart are still queryable and the first tick after it shows a gap in every counter
- [ ] Deregister an app, then query one of its metrics: its points are still returned until they expire (verifies spec: MTR#removed-apps)

## Host and app figures

- [x] Processor, memory, load, disk and network figures parse from captured `/proc` and `/sys` text, with an unreadable file leaving its series out (verifies spec: MTR#host-metrics)
- [x] Replicas of one resource are summed into one series, and an upgrade that replaces every container records no spike (verifies spec: MTR#app-metrics)
- [x] A container whose unit cannot be read leaves no reading, and a resource with no container running has none (verifies spec: MTR#sampling)
- [x] A volume has a series only where the filesystem accounts for its use, and the network figures are the link's with receive and send swapped (verifies spec: MTR#volume-use)
- [ ] On a host, `seedling-ctl metrics query host_filesystem_free_bytes --since 1h` returns a series for each mount point in `seedling-ctl host`'s filesystems fact
- [ ] Stop an app's Deployment: its `app_memory_bytes` series has a gap while it is stopped
- [ ] On a host without BTRFS quotas, no `app_volume_used_bytes` series exists; after `btrfs quota enable --simple` on the data filesystem, one appears for each volume within two minutes (verifies spec: MTR#volume-use)

## Ingress, proxy and resolver

- [x] Requests are counted per hostname and status class with the owning app, and a hostname that is not recorded counts only towards the proxy's totals (verifies spec: MTR#ingress-metrics)
- [x] Latency percentiles come from the change between two scrapes, and a hostname with no new request has none (verifies spec: MTR#ingress-metrics)
- [x] Response codes outside NOERROR, NXDOMAIN, SERVFAIL and REFUSED are counted as `other` (verifies spec: MTR#seedling-metrics)
- [ ] Send requests through an ingress hostname: its `ingress_requests_total` rate and `ingress_latency_seconds` show up within two minutes
- [ ] Upgrade a host that already has apps: the resolver restarts once and `seedling_dns_queries_total` has points afterwards

## Queries and CLI

- [x] `/metrics/query` refuses an unknown metric, an unknown label key and an end not after the start, and returns every matching series including those with no point (verifies spec: MTRM#range-queries)
- [x] A range of more than 2000 points is combined into the smallest multiple that fits, and a step combines to the smallest multiple no shorter (verifies spec: MTRM#range-queries)
- [x] `metrics query` refuses `--since` together with `--from`, and shows each series apart with its labels (verifies spec: CLI#metrics)

## Console

- [x] A graph shows a gap where points are missing, and a failed query shows its error rather than an empty graph (verifies spec: UI#metric-graphs)
- [x] Every page section is expanded on load and can be collapsed (verifies spec: UI)
- [ ] Open the host page: the Metrics section sits between Checks and Facts, the 1 d range is selected, and hovering one graph marks the same time on all the others
- [ ] Open an app's page: each Deployment and Job has its own graphs, and each ingress hostname has request and latency graphs

## Console address

- [x] `/server/web-listeners` is refused for a client that is not the web interface, and the addresses are dropped when its connection closes (verifies spec: STS#web-interface-listeners)
- [x] A Tailscale Serve handler proxying to a reported address gives the console address, and the first in byte order wins (verifies spec: HOST#console-address)
- [ ] On a host with `tailscale serve` pointed at seedling-web, `seedling-ctl host` shows a Metrics URL ending in `/host` and the Canopy report carries `consoleUrl`
