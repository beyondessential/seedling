# Back up apps through Canopy

## Notes for the build

The specs are App backups (BKD), Backups (BKP), Backup management (BKPM), Faults (FLT), Canopy (CNPY), Metrics (MTR) and Events (EVT).

- Raise `bestool-canopy` to 0.9.0 and `bestool-kopia` to 0.10.0 together in `crates/core/Cargo.toml`; one alone does not resolve.
- `RunIdentity` in `bestool-kopia` takes an `instance`, so `KopiaRunner::start` in `crates/core/src/runtime/backups/runner.rs` does not compile until it is given one: the app's name for an app backup, `None` for the runtime's own types.
- `crates/core/src/runtime/backups/schedule.rs` registers `types` alone. App backups go in `sources`, each with the app's name as its instance.
- `crates/core/src/runtime/canopy.rs` hands `response.backup_now` to `host_reported`. Canopy names a source with an instance only in `backup_sources_now`, so reading the old member would never run an app backup and would report no error. This wants a test of its own.
- The driver leaves the snapshot path to its caller: `apps/<app>/<type>`.
