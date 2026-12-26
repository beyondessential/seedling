# Back up apps through Canopy

An app declares backups of its volumes with `app.backup(type)`. The runtime registers each with Canopy as a source of that type with the app's name as its instance, and runs it on the path its own backups already use. Most of the work is in `crates/core/src/runtime/backups/`, which today keys everything by one of two own types and has to be keyed by backup source instead.

## Notes for the build

The specs are App backups (BKD), Backups (BKP), Backup management (BKPM), Faults (FLT), Canopy (CNPY), Metrics (MTR) and Events (EVT).

- Raise `bestool-canopy` to 0.9.0, `bestool-kopia` to 0.10.0 and `bestool-alertd` to 37.0.0 together. Raising `bestool-canopy` or `bestool-kopia` alone does not give one version of `bestool-canopy`, and `bestool-alertd` 33.0.0 would bring in a second, older copy of it.
- `bestool-alertd` 37.0.0 changes `host::disk_free::gather` to return a `Result`, whose error is a check to report as it stands. Uptime, load, memory and disks that cannot be read become broken checks, and LAN addresses are left out when the interfaces cannot be listed. `MachineInfo` gains an optional `pm2_version`, which the literal in the tests of `crates/core/src/system/host_report.rs` has to be given.
- `RunIdentity` in `bestool-kopia` takes an `instance`, so `KopiaRunner::start` in `crates/core/src/runtime/backups/runner.rs` does not compile until it is given one: the app's name for an app backup, `None` for the runtime's own types.
- `crates/core/src/runtime/backups/schedule.rs` registers `types` alone. App backups go in `sources`, each with the app's name as its instance.
- `crates/core/src/runtime/canopy.rs` hands `response.backup_now` to `host_reported`. Canopy names a source with an instance only in `backup_sources_now`, so reading the old member would never run an app backup and would report no error. This wants a test of its own.
- The driver leaves the snapshot path to its caller, and kopia records the real path of the directory it is given. The staged tree therefore goes at `<staging>/apps/<app>/<type>`, and the recorded path ends that way rather than being that.

### Backup sources

- `BackupSource` is `Own(OwnType)` or `App { app, backup_type }`, with `backup_type()` and `instance()`. The Postgres cluster backups card (planned under R9) then adds a variant rather than keying the state again. Postgres clusters and `bestool-sql-audit-logs` are in BKP but belong to R9's cards, and are not built here.
- Declarations are recorded in a table, as Canopy applications are, rather than read from the app registry. A definition that fails to evaluate when the daemon starts then keeps what it last declared, and is not mistaken for one that declares nothing.
- An app backup is a recorded declaration of an app that is installed and not uninstalling. That is one query, used by registration, the status, the metrics, starting a run and deciding on the fault.
- The runtime works out whether the sources changed by comparing the set it last registered with the set it reads now, on every pass of the scheduler. No place that changes an app has to remember to ask for a registration; waking the scheduler only makes it sooner.

### Runs that outlive their app

- A run takes the row of its source when it starts, and records its outcome with an update of that row by its identifier. Deregistration deletes the row, so the update then matches nothing, and a new app under the same name gets a new row. The identifier has to be `AUTOINCREMENT`, or SQLite could give the deleted one out again.
- Whether to file `backup_failed` is decided in the transaction that records the outcome, by asking whether the source is still an app backup.
- The end of an uninstall clears the app's faults, `backup_failed` among them and `canopy_not_enrolled` not. That agrees with what is done here, where `backup_failed` is also cleared by its own rule once a new generation stops declaring the backup.

### Freezing and live reads

- The staging directory is in the data directory, on the same filesystem as the volumes, so a snapshot of each volume can be made straight into the staged tree. A read-only snapshot has to be removed as a snapshot; removing it as a folder fails.
- kopia does not follow symlinks inside a source, and copying the volumes would double their disk use, so a live read bind mounts each volume read-only into the staged tree.
- **A bind mount left behind by a killed daemon is the danger here.** `sweep_staging` and `Cleanup` in `staging.rs` remove folders recursively, and through such a mount that would delete the app's live data. Clean-up has to unmount first and never recurse into a directory that is still a mount point. The mount being read-only is the second guard.
- Unmounting and removing snapshots are asynchronous, so they cannot be done in `Drop`. `execute` in `run.rs` cleans the staged tree after the run ends, is cancelled or panics, and gives the source's slot back only after that, so the next run cannot meet the last one's clean-up.

## Before it ships

- `bes-canopy-api` 4.1.1 has `backup_sources_now` as a required member of the status answer. Against a Canopy that does not send it, every host report fails to decode, for every host and not only those with app backups. The deployed Canopy has to be recent enough before a release carries this.
- The migration is numbered 103, R9's held databases having landed 102 first. Another branch that lands a migration first takes the number, and this one is then renumbered.
- `kopia` descending into a read-only bind mount, and recording a path that ends in `apps/<app>/<type>`, was checked by hand against a throwaway repository.

## Backup sources in place of own types

No change to how the runtime's own backups behave, other than the member of Canopy's answer that is read.

- [x] Raise `bestool-canopy`, `bestool-kopia` and `bestool-alertd` in `crates/core/Cargo.toml`, `bestool-alertd` in `crates/linux/Cargo.toml` as well, and the lockfile. Check that one version of `bestool-canopy` is left in it
- [x] Report the check `disk_free::gather` now returns on failure, in `crates/linux/src/host_report.rs`, and run the host check and host fact tests against the new version, comparing what it reports with Host (HOST). *`host_report.rs` needed no change: it calls `disk_free::run`, which reports the failed check itself. The other changes match HOST, which has an unreadable check as `broken` and an undeterminable fact left out*
- [x] Add `BackupSource` to `runtime/backups.rs`, and key `Live`'s maps, `Slot`, `Identity`, `start`, `execute`, `perform` and the logs by it. `OwnType` stays for what only own types have
- [x] Migration, numbered after the last on main when it is written: `backup_sources`, with an `AUTOINCREMENT` id, `type`, `instance` (empty for none, since a unique index lets `NULL` repeat) and the columns of `backup_types`, filled from `backup_types`, which is then dropped
- [x] `store.rs`: `load` and `record_outcome` by source, with the row made when a run starts and updated by id when it ends. An update that matches no row records nothing and files nothing
- [x] `runner.rs`: pass `instance` to `RunIdentity`, and to `failure_report` for runs that fail before the driver starts
- [x] `schedule.rs`: register every source in `sources`, and remember the set registered beside the registration it was made under
- [x] `canopy.rs` and `host_reported`: read `backup_sources_now`, matching type and instance together and ignoring what is not one of the runtime's sources. Update the fixture response in the `canopy.rs` tests, and test that a source named only in `backup_now` is not run

## Declaring a backup in BSL

- [x] `defs/backup.rs` with the `Backup` builder: `volume` for `Volume` and `ExternalVolume`, throwing on tmpfs and in the action context
- [x] `defs/app/backup.rs` with `app.backup(type)`: check the type's form, refuse own types and `postgres`, return the same backup for the same type, and throw in the action context and in a validator
- [x] `AppDef.backups`, by type, holding the names of the volumes and external volumes covered
- [x] Fail the evaluation when a declared backup covers no volume, naming its type, or a volume put on tmpfs after it was added. *In `finish_evaluation` (`defs.rs`), so `definitions check` finds it too*
- [x] Add `backups` to `/apps/show` in `oi/handler/apps.rs`

## The host's app backups

- [x] In the same migration, `app_backups`: app, type, and the volumes and external volumes covered
- [x] Record the declarations beside `sync_applications`, in `sync_fault_state` (`oi/handler/apps.rs`) and at startup in `crates/daemon/src/main.rs`, only where the definition evaluated. *The scheduler is not woken: it looks every five seconds anyway*
- [x] Delete the app's `app_backups` and `backup_sources` rows in `discard_app_state`, leaving `backup_unsent_reports` alone
- [x] The query for the host's app backups, returning an error rather than an empty set when it cannot be read
- [x] In `tick`, register again when the set of sources differs from the one registered, and not at all when it cannot be read. A failed attempt keeps the back-off it has now
- [x] Extend `not_enrolled::sync` to apps with a recorded declaration, installed or not, each app faulted once however it qualifies

## Freezing and reading volumes

- [x] `VolumeStorage` gains a read-only bind mount and its unmount, in `crates/linux/src/volume_storage.rs` and `system/stub.rs`. Give the stub a snapshotting form if the handler tests have none to reuse
- [x] Give `Backups` the volume store, in `Backups::new` and `crates/daemon/src/main.rs`
- [x] Resolve a backup's volumes to paths when the run freezes them. Own volumes come from `VolumeStore::path`, external ones from their mapping: managed and snapshot site volumes, and other apps' exported volumes. Fail the run, naming the volume, when it is unmapped, mapped to a bind site volume, or has nothing on disk. `try_resolve_external_volumes` in `system/actuator.rs` drops a mapping it cannot resolve and does not say which kind it was, so it is not enough as it is
- [x] Stage at `apps/<app>/<type>` with `volumes/<name>` and `external/<name>`: a read-only snapshot of each where every one is snapshottable, otherwise a read-only bind mount of every one
- [x] Make `Staged.taken_at` optional: the moment before the first snapshot, or none for a live read, which then sets none on the driver and records none
- [x] Move clean-up out of `Drop` as the notes describe, for every way a run can end, including a freeze that fails halfway
- [x] Rework `sweep_staging` to descend into `apps/`, unmount what is mounted, remove snapshots as snapshots, and leave and log anything it cannot unmount. Test it against a mount left behind, checking that the volume's files survive

## Outcomes and faults

- [x] `record_outcome` files `backup_failed` against the app with the type as subject for an app backup still declared by an installed app, and files nothing for one that has gone
- [x] In `tick`, enrolled or not, clear `backup_failed` against any app and type that is no longer an app backup, and do nothing when the set cannot be read
- [x] `store::discard` clears `backup_failed` for every app, not only `seedling`
- [x] Tests that sever memory: a back-off for an app backup found again after a restart, and a run that ends after its app is deregistered and registered again under the same name, which leaves the new app with no run

## Operator interface, events and metrics

- [x] `crates/protocol/src/backups.rs`: `apps` on `StatusResult` with its entry type, and `app` on `RunParams`
- [x] `instance` on `BackupStarted` and `BackupEnded` in `crates/protocol/src/events.rs`, left out for own types. `lib/events.ts` already shows it
- [x] `status` and `run_now` in `runtime/backups.rs`, and the refusals in `oi/handler/backups.rs`: `not_found` for an unregistered app, `requirements_invalid` for a type that is not one of its app backups
- [x] An `instance` label on the four backup metrics in `metrics/registry.rs` and `metrics/seedling.rs`, on app backups' series alone. Drop the in-memory counts of a source that has gone

## Command line and console

- [x] `--app` on `backups run` in `crates/ctl/src/backups.rs`, with its cases in `crates/ctl/tests/backups.rs`, and help text that no longer lists only the own types
- [x] `routes/Backups.tsx` and `lib/types.ts`: a panel for each app backup, headed by its app and type, reusing `BackupType`, with its own back-up-now control. A run of an app backup also has to keep the page polling
- [x] Cases for both in `Backups.test.tsx`

## Documentation and checks

- [x] `docs/bsl-scripting.md`: `app.backup` in the quick reference and a section of its own
- [x] `docs/deploying.md` and `docs/runtime-overview.md`: what app backups hold, that bind site volumes are left out, enabling the type in Canopy, `--app`, and restoring from the snapshot's folders
- [x] The module comments of `backups.rs`, `store.rs` and `schedule.rs`, which describe two own types
- [x] `cargo clippy`, `cargo fmt`, the frontend's lint and tests, `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh`, with only the Rust tests of the modules changed
