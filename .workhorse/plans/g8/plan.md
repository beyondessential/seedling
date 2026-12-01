# Report the host to Canopy

Build the host facts and checks (HOST), run them on every report tick, send them to Canopy as a second report under the `alertd` source (CNR#host-report), and show them through `/server/host`, `seedling-ctl host` and the console's host page. The Seedling report keeps what it sends today; its outcome and failure fault become one of two kinds.

## Decided: bestool's host checks, as a library

Seedling runs `bestool-alertd`'s own host checks and machine facts rather than a port, so Canopy grades a Seedling host and an alertd host by one implementation. bestool card U4 made them a library: the `host` module has a public `gather` and `grade` per check, the consumer passes its own inputs, a check that applies but cannot be determined is `broken`, and the default `daemon` feature gates everything else.

- **Dependency.** Until a release carrying U4 is out, `bestool-alertd` comes from git, pinned to U4's merge commit on main (`1e4bc752`), with default features off. `bestool-canopy` moves to the same git source, so the `HealthCheck` that `Check::to_health_check` returns is the type Seedling's payload already uses. Both move to their published versions once the release is out.
- **bestool owns** each check's thresholds, detail members, parsers, the read-only and network filesystem rules, and each check's wire form (`Check::to_health_check`, which gives a single result or instances with no result).
- **Seedling owns** the inputs (the paths `disk_free` covers, the workload mounts `inodes` and `filesystems` leave out, the recorded-subvolume predicate), the runner, the facts bestool lacks or determines differently, and grading `btrfs` when its own volume records are unreadable.
- **A difference from HOST found in bestool's output** (a member name, a threshold, `filesystems` listing a filesystem more than once) is filed on U4 while it is open, or on a new bestool card after, and is not patched over in Seedling.

### Explicitly rejected

- Porting the checks into `crates/linux`: two implementations drift.
- Depending on the crate with its daemon features: it brings in the daemon, Postgres, Tamanu and miette.

## Design notes

### Where things live

- **Core** reaches the host through a `HostSource` trait in `crates/core/src/system/host_report.rs`. It follows the pattern of `ProbeSource` in `host_probes.rs`, so the stub backend and tests supply their own. Its methods return bestool's `Check` for each check, `btrfs::gather`'s filesystems for `btrfs`, and the facts.
- **The Linux backend** in `crates/linux/src/host_report.rs` calls bestool with Seedling's inputs, and adds the facts bestool does not give, in `host_report/addresses.rs` (local and public addresses).
- **The runner, the `btrfs` grade and the held results** go in `crates/core/src/runtime/host.rs` (spec HOST).

### Undetermined values

Following the repo's rules (`docs/failure-modes.md`):

- **Check results.** bestool's gathers return the check's own `broken` or `skipped` outcome when they cannot take readings, and Seedling passes it through. Seedling builds a `broken` check itself only for a check past its time limit or still running from an earlier tick.
- **Facts.**
  - Seedling's own `HostFacts` holds every fact as an `Option`, serialised with `skip_serializing_if`, so an undetermined fact is never sent as empty, zero or false.
  - It copies from bestool's `server_info::gather_machine(None, &workload_mounts)` the facts bestool determines the way HOST describes: uptime, the OS facts, kernel, architecture, CPU count, total memory, virtualisation, `filesystems` and instance tags. `bestoolVersion` is not a HOST fact, so Seedling passes `None`.
  - `MachineInfo` holds `ipv4`, `ipv6` and `nat64` as plain booleans and reads the time zone itself, so Seedling ignores those four and takes them from its own determinations. `gather_machine` runs no network probes (U4, c7e4c908).
  - `hostname` comes from Seedling's own node name, as server status gives it (HOST), not from `gather_machine`.
  - `munin` comes from `host::munin::gather()`.
  - `gather_machine` is one future, so it runs under one fact bound, and its facts are left out together on a tick where it runs past it.
  - `sysconst::SystemFacts` keeps `ipv4_egress`, `ipv6_egress` and `timezone` as their script stand-ins. The facts need to know whether each is determined, so split those fields (e.g. `ipv4_egress: Option<bool>`, with `host_constants` applying the stand-in itself) rather than adding a parallel flag.
  - `nat64` is determined only when NAT64 detection ran and decided, in `auto` mode. `SystemFacts::external_nat64` holds it: start-up sets it from `Activation::external`, and the reconciler's retry sets it once a detection undetermined at start succeeds. Outside `auto` mode it is left out.
- **Unrecorded subvolumes.**
  - Reading the records gives `Result`, a separate type from "zero unrecorded", so the compiler keeps the two apart.
  - When the records are unreadable, core grades with a predicate that counts every subvolume as recorded, then on each instance removes `unrecorded_subvolumes`, adds an `error` member, and raises a `passed` instance to `warning` (HOST#unrecorded-subvolumes). A `warning` or `failed` instance keeps its result.

### Runner (HOST#host-checks)

- **One task per check.** Each check runs in its own spawned task. bestool's synchronous gathers (`disk_free`, `memory`, `load`, `distrusted_roots`) run under `spawn_blocking`, since `statvfs` on a hung network mount blocks and cannot be cancelled.
- **Time limit.** The runner waits on each task's `JoinHandle` with a timeout, not on the future itself, so a probe past its limit keeps running detached.
  - The limit is shorter than the tick: 20 seconds per check, 10 seconds per fact lookup, held as constants beside `REPORT_INTERVAL`.
- **No overlap.** The runner keeps each check's in-flight handle. On a tick where the previous handle has not finished, the check is not started and grades `broken`, with the reason saying its earlier run has not finished. It is dropped once finished.
- **Concurrency.** All checks and fact lookups run concurrently.
- **Held results.** The tick's results are swapped in whole as one `HostSnapshot { checked_at, facts, checks }`, behind a lock on `OiState`. `/server/host` reads that lock and never runs a check.
  - Before the first tick it holds `checked_at: None`, with empty facts and checks.
- **Public addresses.** Looked up at most hourly, and only while enrolled. A small state machine holds the last found address per family and when it was looked up.
  - A family with no egress clears its address.
  - A failed lookup keeps the last found address.
  - The instance tags come from `gather_machine`; bestool has no public address lookup, so that is Seedling's own.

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

### Dependency

- [x] `cargo add` `bestool-alertd` to `crates/core` and `crates/linux` from `https://github.com/beyondessential/bestool`, branch `workhorse/u4`, with default features off. Move `crates/core`'s `bestool-canopy` to the same git source, and check `Cargo.lock` holds one `bestool-canopy`.
- [x] Build against it and compare bestool's output with HOST: check names, detail members, thresholds, and `filesystems` listing each filesystem once at its key mount point. File each difference on U4.
  - Six differences filed on U4 and fixed there; HOST aligned to bestool on btrfs with no inspectable filesystem, and on the `empty` member of an empty trust store.
- [x] Move to U4's merge commit on main once the branch was deleted, and adapt to its fixes: uptime, cores and memory undetermined rather than zero, and Munin's lookup a `Result`.

### Host source (crates/linux)

- [x] `host_report.rs`: `HostSource` for the Linux backend.
  - `disk_free`: `disk_free::run` over `disk_free::system_root()` and the data directory.
  - `inodes`: `inodes::run` leaving out every mount at or below Podman's storage roots (graph root and run root), as Podman reports them (HOST#inodes, LINUX#host-reporting). Seedling mounts nothing for its workloads itself, and Podman's storage roots hold every mount it makes for a container. While Podman cannot report them, `inodes` is `broken` and the `filesystems` fact is left out.
  - `btrfs`: `btrfs::gather` only, graded in core.
  - `memory`, `load`, `time_sync`, `distrusted_roots` and `tailscale_config`: their `run`.
  - Facts: `gather_machine(None, &storage_roots)`, Seedling's node name for `hostname`, `munin::gather()`, and the addresses below.
- [x] `host_report/addresses.rs`:
  - Local addresses, leaving out loopback, link-local, the tailnet (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`), container bridges and pod networks.
  - The public address lookup per family, bounded: the services bestool's alertd asks, in its order (`ipv4.icanhazip.com`, `api4.ipify.org`, `ifconfig.me/ip`; `ipv6.icanhazip.com`, `api6.ipify.org`, `ifconfig.me/ip`), each tried after the one before fails, over the family asked about.
- [x] A stub `HostSource` in `crates/core/src/system/stub.rs`.

### Runner (crates/core)

- [x] `system/host_report.rs`: the `HostSource` trait and `HostFacts`.
- [x] `runtime/host.rs`: grade `btrfs`. Gather the filesystems first, then read the records, then call `btrfs::grade` with a predicate matching host paths exactly (HOST#unrecorded-subvolumes). The record set is:
  - app volume paths from the volume store;
  - `site_volumes` rows, managed, snapshot and promoted;
  - held volumes (`VolumeStore::list_held`);
  - paths under creation or removal (the store's creation holds).

  Confirm during the build that this covers every subvolume the runtime makes. Grade unreadable records as set out under undetermined values.
- [x] `runtime/host.rs`: the runner, with per-check tasks, time limits, in-flight handles and the `HostSnapshot` swap.
- [x] `sysconst.rs`: split `ipv4_egress`, `ipv6_egress` and `timezone` into determined-or-not. `host_constants` keeps the stand-ins. Update `determined()` and the daemon's start-up in `crates/daemon/src/main.rs`.
- [x] `OiState`: hold the `HostSource`, the runner and the latest `HostSnapshot`. Wire them up in the daemon and in `oi/test_support.rs`.

### Reports (crates/core/src/runtime/canopy.rs)

- [x] Split the tick into the two concurrent branches above. The host checks run whether or not the host is enrolled.
- [x] `build_host_payload`: `source: "alertd"`, and `machine: { health, detail }` from the tick's snapshot, each check through `Check::to_health_check`.
- [x] Make `report_once`, the outcome recording and the fault filing take a report kind. `file_report_fault` and `clear_report_fault` use `FaultKey::new(seedling_app, REPORT_FAILED_FAULT, kind)` (FLT#reporting-faults).
- [x] Discard the host report's response, citing CNR#report-response.
- [x] Keep the certificate step on the Seedling report's outcome only.

### Outcome storage

- [x] `db/migrations/v87.sql` and its `MIGRATIONS` entry: add the host report outcome columns.
- [x] `canopy/registration.rs`: `LastReports`, read both kinds, and `record_report(db, id, kind, outcome)`.
- [x] `canopy/link.rs`: hold both outcomes in memory, keyed by kind. `last_report()` becomes `last_reports()`.

### Operator interface

- [x] `crates/protocol/src/canopy.rs`: `last_report` becomes `last_reports { seedling, host }` (CNPM#status).
- [x] `oi/handler/canopy.rs`: return `last_reports`.
- [x] New `crates/protocol/src/host.rs`: the `/server/host` response type, keeping the report's own member names (STS#host-checks).
- [x] `oi/handler/status.rs`: a `get_host` handler reading the snapshot, routed as `/server/host` in `oi/handler.rs` at read mode, as `/server/status` is.

### CLI (crates/ctl)

- [x] `main.rs`: a `Host` command. New `host.rs` renders when the checks last ran, then each check's result, each instance's key and result, and the facts (CLI#host-checks).
- [x] `canopy.rs`: render both report outcomes in `canopy status`.

### Console (crates/web/frontend)

- [x] `lib/types.ts`: the host response and the `last_reports` types.
- [x] `routes/Host.tsx`: add the Checks and Facts tables from the host page mockup, with when the checks last ran (UI host page).
- [x] `routes/Canopy.tsx`: show the latest Seedling and host report outcomes.

### Release

- [ ] Once bestool publishes U4, move `bestool-alertd` and `bestool-canopy` to the published versions with `cargo add`, pinned.
  - bestool-alertd 29.0.0 and bestool-canopy 0.7.23 predate U4's merge. The release after it failed: `bestool-systemd` is a new crate, and crates.io's trusted publishing cannot create one, so it has to be published by hand first.

### Docs

- [x] `docs/`: add `seedling-ctl host` wherever the CLI's commands are listed. Check that `docs/deploying.md` matches the built behaviour (its spec-level text was updated with the specs).

### Tests

- [x] `crates/linux` unit tests:
  - tailnet, link-local, container bridge and pod-network address exclusion;
  - workload mounts taken from Podman's storage roots, and undetermined while Podman reports neither.
- [x] `runtime/host.rs` `btrfs` tests, over fixture filesystems:
  - records read after gathering;
  - exact path match, and a subvolume under a `@` root matched by its host path;
  - held and site volumes counted as recorded;
  - unreadable records: `unrecorded_subvolumes` left out, `error` added, `passed` raised to `warning`, `failed` kept.
- [x] Runner tests with a stub source:
  - a check past its limit grades `broken` that tick, as a single result with a `reason`;
  - the next tick does not restart it and grades it `broken` with the earlier-run reason;
  - once it finishes, it runs again;
  - the snapshot swaps whole;
  - `/server/host` before the first tick.
- [x] Facts tests:
  - undetermined `ipv4`, `ipv6`, `osTimezone` and `nat64` are left out, not false or `UTC`;
  - a fact lookup past its limit is left out;
  - public address held across a failed lookup, cleared without egress, and not looked up while not enrolled.
- [x] `canopy.rs` tests:
  - both reports sent per tick;
  - one failing to build or send does not stop the other;
  - each outcome recorded under its kind;
  - `canopy_report_failed` filed and cleared per subject;
  - the host report carries `source: "alertd"` and this tick's checks;
  - nothing is sent while not enrolled, yet the checks still run.
- [x] Registration tests: both outcomes survive a restart, a half-recorded host outcome is unreadable, and deregistration discards both.
- [x] OI handler tests for `/server/host` and `last_reports`. CLI render tests for `host` and `canopy status`. `Host.test.tsx` and `Canopy.test.tsx` for the new tables and outcomes.
