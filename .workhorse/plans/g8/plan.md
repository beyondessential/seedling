# Report the host to Canopy

Build the host facts and checks (HOST), run them on every report tick, send them to Canopy as a second report under the `alertd` source (CNR#host-report), and show them through `/server/host`, `seedling-ctl host` and the console's host page. The Seedling report keeps what it sends today; its outcome and failure fault become one of two kinds.

## Decided: use bestool's check code

bestool's `bestool-alertd` crate (28.6.2, GPL-3.0-or-later like `bestool-canopy`, which Seedling already depends on) has every check and fact this card needs, in `src/checks/{disk_free,inodes,memory,load,btrfs,time_sync,distrusted_roots,tailscale_config,munin}.rs` and `src/server_info.rs`.

- **Depend on it.** One implementation of thresholds, members and parsing. But the crate brings in its daemon, `tokio-postgres`, `bestool-tamanu` and miette. Its checks take its own `MachineCx` and return its own `Check`. Seedling's checks also differ by design: undetermined is `broken`, not `skipped`; btrfs counts unrecorded subvolumes against Seedling's records; workload mounts are excluded. Until bestool card U4 lands, its `inodes` and `tailscale_config` grade differently too. So most checks would be wrapped or replaced rather than called.
- **Port now, converge later.** Write the checks in `crates/linux`, following bestool's structure, names and parsers closely, and cite bestool's file in each module doc so the two can be compared. Once U4 lands, ask bestool to split its host checks and facts into a small crate with no daemon or database dependencies, then switch to it.
- **Ask bestool for feature gates and seams, and depend on it.** Feature gates alone fix the weight but not the fit. bestool's checks choose their own inputs inside `run(MachineCx)`: `disk_free` finds the Tamanu root through `ctx.tamanu`, a missing mount is a `warning`, and its grading functions are private. So the ask to bestool is:
  - feature-gate the daemon, Postgres and Tamanu parts so the host checks and `server_info` build alone;
  - split each host check into gather and grade, with the inputs passed in: the paths `disk_free` covers, the mounts `inodes` and `filesystems` leave out, and whether a subvolume is recorded;
  - grade a check it cannot determine as `broken` with a `reason`, which is what HOST requires and what Canopy reads correctly;
  - U4's `inodes` and `tailscale_config` corrections.

Decided: feature gates and seams, asked for in bestool card U4. One implementation of the checks serves both daemons, so Canopy's picture stays consistent without a later convergence. The rest of this plan does not depend on bestool: the runner, the reports, outcome storage, OI, CLI and console build against the `HostSource` trait below, with the bestool-backed implementation added once its release is out.

## Design notes

### Where things live

- **Platform probes** go in a new `crates/linux/src/host_report/` module, with one file per check and one for the facts: `disk.rs`, `inodes.rs`, `memory.rs`, `load.rs`, `btrfs.rs`, `time_sync.rs`, `trust_store.rs`, `tailscale.rs`, `facts.rs`, `mounts.rs`.
  - Each returns typed results, not JSON.
  - `btrfs` uses the `btrfs` command, as `volume_storage.rs` already does.
- **Core** reaches the probes through a `HostSource` trait in `crates/core/src/system/host_report.rs`. It follows the pattern of `ProbeSource` in `host_probes.rs`, and the stub backends and tests supply their own.
- **Grading, the runner and the held results** go in `crates/core/src/runtime/host.rs` (spec HOST).
  - Grading is pure functions from the typed results to Canopy check values, so the thresholds are unit-tested without a host.

### Undetermined values

Following the repo's rules (`docs/failure-modes.md`):

- **Probe results.** Each probe returns `Result<T, String>`. Grading maps `Err` to `broken` with the error as `reason`. No probe returns a default value in place of an error.
- **Facts.**
  - A fact is `Option` in the facts struct and serialised with `skip_serializing_if`, so an undetermined fact is never sent as empty, zero or false.
  - `sysconst::SystemFacts` keeps `ipv4_egress`, `ipv6_egress` and `timezone` as their script stand-ins. The facts need to know whether each is determined, so split those fields (e.g. `ipv4_egress: Option<bool>`, with `host_constants` applying the stand-in itself) rather than adding a parallel flag.
  - `nat64` is determined only when NAT64 detection ran and decided (`Activation::undetermined` is `None`, in `auto` mode). Outside `auto` mode it is left out.
- **Unrecorded subvolumes.**
  - Unreadable records give `Err`, which leaves `unrecorded_subvolumes` out and grades the instance at least `warning`.
  - It is a separate type from "zero unrecorded", so the compiler keeps the two apart.

### Runner (HOST#host-checks)

- **One task per check.** Each check runs in its own spawned task. Probes that touch the filesystem (`statvfs` on a hung network mount) use `spawn_blocking`, and those cannot be cancelled.
- **Time limit.** The runner waits on each task's `JoinHandle` with a timeout, not on the future itself, so a probe past its limit keeps running detached.
  - The limit is shorter than the tick: 20 seconds per check, 10 seconds per fact lookup, held as constants beside `REPORT_INTERVAL`.
- **No overlap.** The runner keeps each check's in-flight handle. On a tick where the previous handle has not finished, the check is not started and grades `broken`, with the reason saying its earlier run has not finished. It is dropped once finished.
- **Concurrency.** All checks and fact lookups run concurrently.
- **Held results.** The tick's results are swapped in whole as one `HostSnapshot { checked_at, facts, checks }`, behind a lock on `OiState`. `/server/host` reads that lock and never runs a check.
  - Before the first tick it holds `checked_at: None`, with empty facts and checks.
- **Public addresses.** Looked up at most hourly, and only while enrolled. A small state machine holds the last found address per family and when it was looked up.
  - A family with no egress clears its address.
  - A failed lookup keeps the last found address.
  - The lookup endpoints and the IMDS address follow bestool's `server_info.rs` (`169.254.169.254`, IMDSv2 token first).

### The tick (CNR#report-schedule)

Each tick runs in this order:

1. Renew, reload and the existing standing checks, unchanged.
2. Concurrently:
   - (a) the host checks and facts, then the host report if enrolled;
   - (b) the Seedling report if enrolled.

   The Seedling report does not wait for the checks, and the host report waits on them by construction, since it is built from the tick's own results.
3. Each report produces its own `Outcome`. Each outcome is recorded under its kind, and files or clears `canopy_report_failed` with its own subject, `seedling` or `host`.
4. Certificates still run only off the Seedling report's response.
5. The host report's response, including any backups list, is discarded. A comment cites CNR#report-response.

`report_once` becomes generic over the payload builder. The `Outcome` and fault code are shared by both kinds, not copied (AGENTS.md: one wire contract, one implementation).

### Outcome storage (CNR#report-outcome, CNPY deregistration)

- **Migration.** A new migration at the bottom of `db.rs` (`v87.sql`) adds `host_report_at`, `host_report_ok` and `host_report_error` to `canopy_registration`. The existing `report_*` columns are the Seedling report's.
  - Both kinds live on the registration's row, so deregistration discards both with it, as CNPY requires, with no extra delete.
  - Never edit `v86.sql`.
- **Reading and recording.** `registration::Held.last_report` becomes `last_reports: LastReports { seedling, host }`. Reading checks each kind for a half-recorded outcome, as now. `record_report` takes the kind.

## Checklist

### Host probes (crates/linux)

On the bestool route, the probes below become a `HostSource` implementation over bestool's gather and grade functions. The inputs only Seedling knows (the data directory, workload mounts, recorded subvolumes, pod networks) still come from here. Build this section last, after the bestool release.

- [ ] `host_report/mounts.rs`: read the mount table. Classify each mount as storage-device-backed, read-only, network or workload. Workload mounts are those under the runtime's data directory that it mounts for workloads; use the existing session-mount records rather than path shape. Pick the key mount point per filesystem: the shortest, ties in byte order (HOST#host-checks).
- [ ] `disk.rs`: `statvfs` the root and the data directory filesystems, de-duplicated by device. Report `free_bytes` as space available to unprivileged users (`f_bavail`) and `total_bytes` (HOST#disk-space).
- [ ] `inodes.rs`: `statvfs` each qualifying filesystem. Exclude BTRFS, zero-inode, read-only, network and workload mounts (HOST#inodes, LINUX#host-reporting).
- [ ] `memory.rs` and `load.rs`: read `/proc/meminfo` (`MemTotal`, `MemAvailable`), `/proc/loadavg`, and the logical processor count.
- [ ] `btrfs.rs`: per distinct BTRFS filesystem, read usage (`filesystem usage --raw`), device stats, and the subvolume list with each subvolume's host-reachable path. Port bestool's parsers and their tests.
- [ ] `time_sync.rs`: read systemd's NTP synchronisation property (LINUX#host-reporting) over D-Bus or `timedatectl show`, whichever the systemd module already uses.
- [ ] `trust_store.rs`: read the distribution's CA bundle. Fingerprint each certificate with SHA-256, and report the distrusted roots it holds, or why it is unreadable.
- [ ] `tailscale.rs`: report whether `tailscaled.service` exists, and whether its enablement is exactly `enabled`. `enabled-runtime` is not.
- [ ] `facts.rs`:
  - OS name and version from os-release.
  - Kernel release, architecture, CPU count, total memory and uptime.
  - Virtualisation identifier.
  - Local addresses, excluding loopback, link-local, tailnet (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`), container bridges and pod networks.
  - Munin detection (`munin-node.service` installed, or `munin-node` on the search path).
  - Cloud instance tags via IMDSv2, and public address lookups, each bounded.
- [ ] Implement `HostSource` for the Linux backend, and a stub in `crates/core/src/system/stub.rs`.

### Grading and runner (crates/core)

- [ ] `system/host_report.rs`: the `HostSource` trait and the typed probe results.
- [ ] `runtime/host.rs`: grading functions per check, producing single-result or instance values in the CNR#report-payload shape. A check that is `broken` overall is sent as a single result with no instances. Add `summary` on single-result checks, and `reason` on every non-`passed` result and instance.
- [ ] `runtime/host.rs`: unrecorded subvolume counting. List the subvolumes first, then read the records, matching paths exactly (HOST#unrecorded-subvolumes). The record set is:
  - app volume paths from the volume store;
  - `site_volumes` rows, managed, snapshot and promoted;
  - held volumes (`VolumeStore::list_held`);
  - paths under creation or removal (the store's creation holds).

  Confirm during the build that this covers every subvolume the runtime makes.
- [ ] `runtime/host.rs`: the runner, with per-check tasks, time limits, in-flight handles and the `HostSnapshot` swap.
- [ ] `sysconst.rs`: split `ipv4_egress`, `ipv6_egress` and `timezone` into determined-or-not. `host_constants` keeps the stand-ins. Update `determined()` and the daemon's start-up in `crates/daemon/src/main.rs`.
- [ ] `OiState`: hold the `HostSource`, the runner and the latest `HostSnapshot`. Wire them up in the daemon and in `oi/test_support.rs`.

### Reports (crates/core/src/runtime/canopy.rs)

- [ ] Split the tick into the two concurrent branches above. The host checks run whether or not the host is enrolled.
- [ ] `build_host_payload`: `source: "alertd"`, and `machine: { health, detail }` from the tick's snapshot.
- [ ] Make `report_once`, the outcome recording and the fault filing take a report kind. `file_report_fault` and `clear_report_fault` use `FaultKey::new(seedling_app, REPORT_FAILED_FAULT, kind)` (FLT#reporting-faults).
- [ ] Discard the host report's response, citing CNR#report-response.
- [ ] Keep the certificate step on the Seedling report's outcome only.

### Outcome storage

- [ ] `db/migrations/v87.sql` and its `MIGRATIONS` entry: add the host report outcome columns.
- [ ] `canopy/registration.rs`: `LastReports`, read both kinds, and `record_report(db, id, kind, outcome)`.
- [ ] `canopy/link.rs`: hold both outcomes in memory, keyed by kind. `last_report()` becomes `last_reports()`.

### Operator interface

- [ ] `crates/protocol/src/canopy.rs`: `last_report` becomes `last_reports { seedling, host }` (CNPM#status).
- [ ] `oi/handler/canopy.rs`: return `last_reports`.
- [ ] New `crates/protocol/src/host.rs`: the `/server/host` response type, keeping the report's own member names (STS#host-checks).
- [ ] `oi/handler/status.rs`: a `get_host` handler reading the snapshot, routed as `/server/host` in `oi/handler.rs` at read mode, as `/server/status` is.

### CLI (crates/ctl)

- [ ] `main.rs`: a `Host` command. New `host.rs` renders when the checks last ran, then each check's result, each instance's key and result, and the facts (CLI#host-checks).
- [ ] `canopy.rs`: render both report outcomes in `canopy status`.

### Console (crates/web/frontend)

- [ ] `lib/types.ts`: the host response and the `last_reports` types.
- [ ] `routes/Host.tsx`: add the Checks and Facts tables from the host page mockup, with when the checks last ran (UI host page).
- [ ] `routes/Canopy.tsx`: show the latest Seedling and host report outcomes.

### Docs

- [ ] `docs/`: add `seedling-ctl host` wherever the CLI's commands are listed. Check that `docs/deploying.md` matches the built behaviour (its spec-level text was updated with the specs).

### Tests

- [ ] `crates/linux` unit tests, each against fixture text:
  - the ported btrfs parsers;
  - meminfo and loadavg parsing;
  - mount classification (read-only, network, workload, key mount point choice);
  - os-release parsing;
  - tailnet and pod-network address exclusion;
  - the trust store fingerprint match against a fixture bundle holding the emSign root.
- [ ] `runtime/host.rs` grading tests:
  - each check's thresholds at and around their edges;
  - instance shape, with no `result` beside `instances`;
  - broken-overall sent as a single result;
  - `reason` on every non-`passed` result;
  - btrfs unreadable records keep `failed` and otherwise give `warning`;
  - `distrusted_roots` unreadable is `broken`.
- [ ] Runner tests with a stub source:
  - a probe past its limit grades `broken` that tick;
  - the next tick does not restart it and grades it `broken` with the earlier-run reason;
  - once it finishes, it runs again;
  - the snapshot swaps whole;
  - `/server/host` before the first tick.
- [ ] Facts tests:
  - undetermined `ipv4`, `ipv6`, `osTimezone` and `nat64` are left out, not false or `UTC`;
  - a fact lookup past its limit is left out;
  - public address held across a failed lookup, cleared without egress, and not looked up while not enrolled.
- [ ] Unrecorded subvolume tests:
  - records read after listing;
  - exact path match;
  - a subvolume under a `@` root matched by its host path;
  - held and site volumes counted as recorded.
- [ ] `canopy.rs` tests:
  - both reports sent per tick;
  - one failing to build or send does not stop the other;
  - each outcome recorded under its kind;
  - `canopy_report_failed` filed and cleared per subject;
  - the host report carries `source: "alertd"` and this tick's checks;
  - nothing is sent while not enrolled, yet the checks still run.
- [ ] Registration tests: both outcomes survive a restart, a half-recorded host outcome is unreadable, and deregistration discards both.
- [ ] OI handler tests for `/server/host` and `last_reports`. CLI render tests for `host` and `canopy status`. `Host.test.tsx` and `Canopy.test.tsx` for the new tables and outcomes.
