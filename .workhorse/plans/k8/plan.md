# Back up Seedling's own state

Builds the backup path Seedling's later backup cards run on: two own types registered with Canopy, runs started by Canopy's `backup_now`, settled configuration changes and operators, driven through bestool's shared run driver, with status, ctl and a console page. Specs: Backups (BKP), Backup management (BKPM), plus edits to CNR, FLT, EVT, WIRE, CLI and UI.

## Tech notes

- **Reuse bestool's library crates wherever they already do the job.** `bestool-canopy` for the backup endpoints' typed client and target handling, over the connection Seedling already holds. `bestool-kopia` for building kopia commands, the S3 environment, the loopback re-signing proxy that refreshes short-lived credentials, progress-line parsing, cache limits and cache sweeping, and snapshot output parsing.
- **The run driver comes from bestool card C5**, merged in bestool, built here from a git pin of bestool-kopia at the C5 merge (crate version 0.6.0 there, with no `canopy` feature on crates.io's 0.6.0), with a `[patch.crates-io]` for bestool-canopy so one copy is used. bestool-canopy is 0.8.1, whose errors are snafu rather than miette. `bestool_kopia::canopy::BackupRun<T: CanopyTransport>`:
  - `start(Arc<CanopyClient<T>>, RunIdentity { backup_type, server_id, device_id, run_id, rotation_retry })` fetches the target and starts the proxy and a progress reporter that samples every 30 s. It returns `Start::Started(run)`, or `Start::Dormant(Dormant { status, title, detail })` from Canopy's problem details on a 409 or 412.
  - `set_taken_at` records the snapshot moment.
  - `snapshot(Source { path, tags, ignore, run_as }, lines)` connects and snapshots.
  - `into_report(outcome) -> ReportArgs` stops sampling and builds the report without sending it. `ReportArgs` is serde-serialisable, so it can be stored, and `finish` builds and sends in one go.
  - `RotationRetry::default()` retries 503 `backup-rotation-in-progress` on the target and on every credential fetch, waiting 5 s doubling to 5 minutes, and gives up after an hour, which is BKP's rule.
- **kopia runs as the daemon.** Seedling passes `RunAs::CurrentUser`, so kopia reads the root-only staging folder and `/var/log/seedling` whether or not the host has a `kopia` account. kopia's home is still pinned to `/var/lib/kopia`, so its cache lands in `/var/lib/kopia/.cache/kopia`. `services/seedling.service` applies no filesystem sandboxing that would block that.
- **Configuration changes are tracked by SQLite triggers.** A new migration adds `AFTER INSERT/UPDATE/DELETE` triggers on each configuration table, setting a changed-at mark in a backup state row. This catches every writer without touching every call site, and it commits in the writer's own transaction, so a change is never recorded without being made, or the reverse. Tables that mix configuration and runtime columns use `UPDATE OF <columns>` so runtime writes don't count.
- **No Canopy change needed.** Seedling's host report goes out under the `alertd` source, which is the source Canopy returns `backup_now` to, and capability registration carries no source. Canopy Q5 (per-source backup ownership) was cancelled.
- **kopia on the host:** backups only run while enrolled, an optional facility, so the deb recommends kopia under the existing package-relations rule in the Debian packaging spec rather than depending on it. A missing binary fails the run with `backup_failed`.
- **Rotated audit logs:** `etc/logrotate.d/seedling` rotates daily, keeps 90, and compresses beside the live file, so the log snapshot carries the `.gz` files, which kopia deduplicates between runs.
- **Web:** the backups page G5 removed comes back at `/backups`, rewritten around the own backup types and the new status method.

### Asked of C5

Five changes, all on C5's branch: a generic transport, the caller's choice of account for kopia, `into_report` for resendable reports, rotation retries, and a reason for a dormant start.

## Checklist

### Dependencies

- [x] Wait for C5 to merge
- [ ] Replace the git pin and `[patch.crates-io]` with `bestool-kopia = "0.6.1"` once bestool releases it
- [x] `cargo add bestool-canopy@0.8.1 -p seedling-core` and `cargo add bestool-kopia@0.6.0 -p seedling-core -F canopy`, overriding the publish age for these internal crates; fix whatever the bestool-canopy bump breaks in `runtime/canopy`, `tls/canopy` and their tests

### Specs settled

- [x] Fold the decisions taken against C5 into BKP, BKPM, the events spec and the test cases (skipped runs; staging stays readable by root only; the rotation retry and unsent reports stay as specced)

### Database

- [x] `crates/core/src/runtime/db/migrations/v88.sql`, registered as `SQL_V88` in `db.rs`: a `backup_types` table keyed by type (latest run id, start, end, trigger, outcome, snapshot id, snapshot moment, error; last success; consecutive failures; retry-after), a `backup_unsent_reports` table (run id, registration id, report JSON), and a single-row `backup_config_state` (changed-at, settled-at, under-registration)
- [x] In the same migration, triggers on every configuration table BKP lists (`registered_apps`, `definition_bundles`, `script_bodies`, `params`, `secret_params`, `app_seeds`, `app_priorities`, `scaling_decisions`, `stopped_resources`, `action_schedules`, `image_pins`, `templates`, `site_volumes`, `site_services`, `site_service_endpoints`, `site_ingresses`, `site_ingress_attachments`, `external_volume_mappings`, `external_service_mappings`, `tls_policies`, `tls_settings`, `tls_dns_providers`, the operator-supplied and CSR rows of `tls_certificates`, `allowed_registries`, `authorized_keys`, `revoked_keys`), checking each table's columns for runtime-only writes that need `UPDATE OF`
- [x] Migration tests in `db/tests.rs`: a write to each listed table sets changed-at; a write to a runtime table (`resource_instances`, `faults`, `world_observations`) does not

### Runtime module

- [x] `crates/core/src/runtime/backups.rs` with `backups/` submodules: `OwnBackupType` (`seedling-config`, `seedling-logs`), `Trigger` (`canopy`, `change`, `operator`), and the durable store over the v88 tables
- [x] Registration: post both types to `/backup-capabilities` after each new registration and at start while enrolled, retrying with the crate's back-off helper until accepted (`runtime/retry.rs`)
- [x] Scheduler task, spawned beside the Canopy report loop: one in-flight run per type, starts from `backup_now`, operator requests and settled configuration changes, a back-off of 1 minute doubling to 1 hour from consecutive failures kept in the store, and the operator path ignoring the back-off
- [x] Configuration settling: watch changed-at, start a `seedling-config` run 5 minutes after the last change, queue exactly one follow-up when a change lands mid-run, keep a change pending while not enrolled or unreachable, and count configuration as changed until a run succeeds under the current registration
- [x] Run driver glue: mint a v4 run id, `BackupRun::start` over `CanopyClient<Session>` with `RotationRetry::default()`, stage, `set_taken_at`, `snapshot` from the type's fixed source path with `RunAs::CurrentUser`, `into_report`, send it, record the outcome, emit the events; `Start::Dormant` ends the run skipped with the `Dormant`'s text as its reason, no report and no fault, and counts towards the back-off
- [x] Unsent reports: store the `ReportArgs` as JSON when sending it fails, resend it after the next contact, and drop it on deregistration
- [x] Deregistration: cancel runs through the session's cancellation token, discard unsent reports and per-registration state, clear `backup_failed`, and reset configuration to changed; hook into the existing deregistration commit in `canopy/registration.rs`

### Staging

- [x] Configuration export in `backups/config.rs`: one read transaction over the listed tables, writing `FORMAT`, `apps/<app>/definition/`, `apps/<app>/seed` (raw bytes), and the per-app and `host/` JSON and PEM files; secret values, seeds, DNS provider credentials and certificate keys decrypted through `runtime/secrets`; any unreadable or undecryptable part fails the run naming it
- [x] Log source in `backups/logs.rs`: snapshot the audit log's directory (the parent of the daemon's `--audit-log` path) in place, recording the moment the snapshot starts as the snapshot moment
- [x] The configuration staging folder at a fixed path under the data directory, readable by root only, removed at the end of every run, and left-overs removed at start

### Canopy reporting and faults

- [x] `runtime/canopy.rs`: hand the host report response's `backup_now` to the backups scheduler, ignoring types that aren't own types, and replace the comment that says it is not acted on
- [x] `backup_failed` in `runtime/faults.rs` against `seedling` with the type as subject, filed through `file_once` with the latest failure and logged, cleared on the type's next success and on deregistration; check whether it needs a place in the fault kind tables in `seedling-protocol`

### Operator interface

- [x] `seedling-protocol`: the `/backups/status` result types, `/backups/run` params and result, and the `BackupStarted` and `BackupEnded` events with their emitters in `events.rs` and shape tests in `events/tests.rs`
- [x] `crates/core/src/oi/handler/backups.rs` with `status` and `run`, routed in `oi/handler.rs`; `run` refuses an unknown type with `requirements_invalid`, `not_enrolled`, and `operation_in_progress` naming the running run; handler tests beside it
- [x] `crates/ctl/src/backups.rs`: `backups status` and `backups run <type>`, wired in `main.rs`, with tests in `crates/ctl/tests/backups.rs`

### Console

- [x] `crates/web/frontend/src/routes/Backups.tsx` and its route in `App.tsx`, with a Navbar entry beside Canopy: each type's latest run, progress while running, back-off end and pending change; following `BackupStarted` and `BackupEnded`, and polling status while a run is in flight; "Back up now" in `write` mode while enrolled and idle; the not-enrolled state linking to `/canopy`; read errors shown as errors
- [x] `Backups.test.tsx`, plus the Navbar test and `e2e/tests/navigation.spec.ts` entries G5 removed

### Packaging and docs

- [x] `.github/workflows/release.yml`: add `kopia` to the deb's `Recommends`
- [x] `docs/`: describe the two backup types, what configuration holds, how to start a run and read its status, and that restoring is by kopia by hand until the restore card lands, in the deployment and runtime overview docs

### Tests and checks

- [x] Put the calls into `BackupRun` behind a small runner trait in `backups/`, so the scheduler, staging and outcome code is tested with a fake runner; C5's driver always connects to S3 through its proxy, so it can't be pointed at a local filesystem repository
- [x] Automated tests for the cases in `.workhorse/test-cases/k8/overview.md` that don't need a real Canopy, against a fake Canopy over `link/testing.rs` and the fake runner, ticking each case as it is covered
- [ ] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh` and the other `etc/ci/` greps clean
