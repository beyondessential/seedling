# Back up Seedling's own state

Builds the backup path Seedling's later backup cards run on: two own types registered with Canopy, runs started by Canopy's `backup_now`, settled configuration changes and operators, driven through bestool's shared run driver, with status, ctl and a console page. Specs: Backups (BKP), Backup management (BKPM), plus edits to CNR, FLT, EVT, WIRE, CLI and UI.

## Tech notes

- **Reuse bestool's library crates wherever they already do the job.** `bestool-canopy` for the backup endpoints' typed client and target handling, over the connection Seedling already holds. `bestool-kopia` for building kopia commands, the S3 environment, the loopback re-signing proxy that refreshes short-lived credentials, progress-line parsing, cache limits and cache sweeping, and snapshot output parsing.
- **The run driver comes from bestool card C5.** It lifts the driver into `bestool-kopia` behind a `canopy` feature as `bestool_kopia::canopy::BackupRun`: `start(client, RunIdentity { backup_type, server_id, device_id, run_id })` fetches the target and starts the proxy and a progress reporter (a sample every 30 s), `set_taken_at` records the snapshot moment, `snapshot(Source { path, tags, ignore }, lines)` connects and snapshots, and `finish(outcome)` reports. `start` returns `None` when Canopy answers the target with 409 or 412. It pulls bestool-canopy 0.8.1; Seedling is on 0.7.24.
- **C5 has to take Seedling's transport.** C5 takes `Arc<CanopyClient>`, which defaults to `CanopyClient<ReqwestTransport>`. Seedling's requests go through `link::Session`, which carries deregistration cancellation and contact recording, so the driver has to be generic over `CanopyTransport`. That's filed on C5.
- **kopia may run as the `kopia` account.** C5 drops to the `kopia` account with `setpriv` when that account exists and the caller is root, with `HOME=/var/lib/kopia`, so the cache lives at `/var/lib/kopia/.cache/kopia`. Whatever kopia snapshots has to be readable by that account (see open decisions).
- **Configuration changes are tracked by SQLite triggers.** A new migration adds `AFTER INSERT/UPDATE/DELETE` triggers on each configuration table, setting a changed-at mark in a backup state row. This catches every writer without touching every call site, and it commits in the writer's own transaction, so a change is never recorded without being made, or the reverse. Tables that mix configuration and runtime columns use `UPDATE OF <columns>` so runtime writes don't count.
- **No Canopy change needed.** Seedling's host report goes out under the `alertd` source, which is the source Canopy returns `backup_now` to, and capability registration carries no source. Canopy Q5 (per-source backup ownership) was cancelled.
- **kopia on the host:** backups only run while enrolled, an optional facility, so the deb recommends kopia under the existing package-relations rule in the Debian packaging spec rather than depending on it. A missing binary fails the run with `backup_failed`.
- **Rotated audit logs:** `etc/logrotate.d/seedling` rotates daily, keeps 90, and compresses beside the live file, so the log snapshot carries the `.gz` files, which kopia deduplicates between runs.
- **Web:** the backups page G5 removed comes back at `/backups`, rewritten around the own backup types and the new status method.

### Open decisions

Asked on the card's interview conversation, not yet answered. The steps below follow the recommended option and are marked where they depend on one.

- **(9) Who kopia reads files as.** Recommended: stage both types into fixed per-type folders the `kopia` account owns, copying the audit log directory, and leave C5 as it is. The other option: C5 lets the caller run kopia as itself.
- **(10) Unsent reports.** Recommended: C5's `finish` hands back the built report when sending fails, so Seedling stores and resends it. The other option: drop that requirement from BKP.
- **(11) Passphrase rotation.** Recommended: drop BKP's retry clause; a rotation-refused run fails and the normal back-off retries it. The other option: C5 retries rotation 503s itself.
- **(12) Dormant target.** Proposed: a run whose target is 409 or 412 ends with no report and no fault, shows as `last_run.outcome: skipped` with the reason, keeps a pending change pending, and is retried on the back-off.

## Checklist

### Dependencies

- [ ] Wait for C5 to merge and release, with the driver generic over `CanopyTransport` (and the report handed back on a failed send, if decision 10 goes that way)
- [ ] `cargo add bestool-canopy@<0.8.x> -p seedling-core` and `cargo add bestool-kopia@<release> -p seedling-core -F canopy`, overriding the publish age for these internal crates; fix whatever the bestool-canopy bump breaks in `runtime/canopy`, `tls/canopy` and their tests

### Specs settled

- [ ] Fold decisions 9 to 12 into BKP and BKPM (staging ownership wording, unsent reports, the rotation clause, the `skipped` outcome) and the test cases, then re-run the spec checks

### Database

- [ ] `crates/core/src/runtime/db/migrations/v88.sql`, registered as `SQL_V88` in `db.rs`: a `backup_types` table keyed by type (latest run id, start, end, trigger, outcome, snapshot id, snapshot moment, error; last success; consecutive failures; retry-after), a `backup_unsent_reports` table (run id, registration id, report JSON), and a single-row `backup_config_state` (changed-at, settled-at, under-registration)
- [ ] In the same migration, triggers on every configuration table BKP lists (`registered_apps`, `definition_bundles`, `script_bodies`, `params`, `secret_params`, `app_seeds`, `app_priorities`, `scaling_decisions`, `stopped_resources`, `action_schedules`, `image_pins`, `templates`, `site_volumes`, `site_services`, `site_service_endpoints`, `site_ingresses`, `site_ingress_attachments`, `external_volume_mappings`, `external_service_mappings`, `tls_policies`, `tls_settings`, `tls_dns_providers`, the operator-supplied and CSR rows of `tls_certificates`, `allowed_registries`, `authorized_keys`, `revoked_keys`), checking each table's columns for runtime-only writes that need `UPDATE OF`
- [ ] Migration tests in `db/tests.rs`: a write to each listed table sets changed-at; a write to a runtime table (`resource_instances`, `faults`, `world_observations`) does not

### Runtime module

- [ ] `crates/core/src/runtime/backups.rs` with `backups/` submodules: `OwnBackupType` (`seedling-config`, `seedling-logs`), `Trigger` (`canopy`, `change`, `operator`), and the durable store over the v88 tables
- [ ] Registration: post both types to `/backup-capabilities` after each new registration and at start while enrolled, retrying with the crate's back-off helper until accepted (`runtime/retry.rs`)
- [ ] Scheduler task, spawned beside the Canopy report loop: one in-flight run per type, starts from `backup_now`, operator requests and settled configuration changes, a back-off of 1 minute doubling to 1 hour from consecutive failures kept in the store, and the operator path ignoring the back-off
- [ ] Configuration settling: watch changed-at, start a `seedling-config` run 5 minutes after the last change, queue exactly one follow-up when a change lands mid-run, keep a change pending while not enrolled or unreachable, and count configuration as changed until a run succeeds under the current registration
- [ ] Run driver glue: mint a v4 run id, `BackupRun::start` over `CanopyClient<Session>`, stage, `set_taken_at`, `snapshot` from the type's fixed source path, `finish`, record the outcome, emit the events; the dormant path per decision 12
- [ ] Unsent reports: store a report `finish` could not send, resend it after the next contact, and drop it on deregistration (decision 10)
- [ ] Deregistration: cancel runs through the session's cancellation token, discard unsent reports and per-registration state, clear `backup_failed`, and reset configuration to changed; hook into the existing deregistration commit in `canopy/registration.rs`

### Staging

- [ ] Configuration export in `backups/config.rs`: one read transaction over the listed tables, writing `FORMAT`, `apps/<app>/definition/`, `apps/<app>/seed` (raw bytes), and the per-app and `host/` JSON and PEM files; secret values, seeds, DNS provider credentials and certificate keys decrypted through `runtime/secrets`; any unreadable or undecryptable part fails the run naming it
- [ ] Log staging in `backups/logs.rs`: copy the audit log's directory (from the daemon's `--audit-log` path) into the staging folder and record the copy's moment as the snapshot moment
- [ ] Staging folders at fixed per-type paths, owned by the account kopia runs as and closed to everyone else (decision 9); removed at the end of every run, and left-overs removed at start

### Canopy reporting and faults

- [ ] `runtime/canopy.rs`: hand the host report response's `backup_now` to the backups scheduler, ignoring types that aren't own types, and replace the comment that says it is not acted on
- [ ] `backup_failed` in `runtime/faults.rs` against `seedling` with the type as subject, filed through `file_once` with the latest failure and logged, cleared on the type's next success and on deregistration; check whether it needs a place in the fault kind tables in `seedling-protocol`

### Operator interface

- [ ] `seedling-protocol`: the `/backups/status` result types, `/backups/run` params and result, and the `BackupStarted` and `BackupEnded` events with their emitters in `events.rs` and shape tests in `events/tests.rs`
- [ ] `crates/core/src/oi/handler/backups.rs` with `status` and `run`, routed in `oi/handler.rs`; `run` refuses an unknown type with `requirements_invalid`, `not_enrolled`, and `operation_in_progress` naming the running run; handler tests beside it
- [ ] `crates/ctl/src/backups.rs`: `backups status` and `backups run <type>`, wired in `main.rs`, with tests in `crates/ctl/tests/backups.rs`

### Console

- [ ] `crates/web/frontend/src/routes/Backups.tsx` and its route in `App.tsx`, with a Navbar entry beside Canopy: each type's latest run, progress while running, back-off end and pending change; following `BackupStarted` and `BackupEnded`, and polling status while a run is in flight; "Back up now" in `write` mode while enrolled and idle; the not-enrolled state linking to `/canopy`; read errors shown as errors
- [ ] `Backups.test.tsx`, plus the Navbar test and `e2e/tests/navigation.spec.ts` entries G5 removed

### Packaging and docs

- [ ] `.github/workflows/release.yml`: add `kopia` to the deb's `Recommends`
- [ ] `docs/`: describe the two backup types, what configuration holds, how to start a run and read its status, and that restoring is by kopia by hand until the restore card lands, in the deployment and runtime overview docs

### Tests and checks

- [ ] Put the calls into `BackupRun` behind a small runner trait in `backups/`, so the scheduler, staging and outcome code is tested with a fake runner; C5's driver always connects to S3 through its proxy, so it can't be pointed at a local filesystem repository
- [ ] Automated tests for the cases in `.workhorse/test-cases/k8/overview.md` that don't need a real Canopy, against a fake Canopy over `link/testing.rs` and the fake runner, ticking each case as it is covered
- [ ] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh` and the other `etc/ci/` greps clean
