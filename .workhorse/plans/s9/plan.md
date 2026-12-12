# Run Postgres clusters

S9 builds the cluster foundation of R9's specs: operator-made clusters, run as built-in apps under their cluster key and kept apart from apps. It covers create, list, update (priority and budget weight), restart and delete, cluster states, the data volume and its hold on deletion, the cluster's service and superuser, and the hardening, logs, container metrics and priority clusters share with apps. The faults, restarts and logs methods learn to take a cluster key.

Specs: PGCL (runtime/postgres/clusters.md) sections Clusters, Cluster states, Cluster workloads, Reaching a cluster and Cluster deletion; PGM (interface/postgres.md) for the cluster methods named above; the cluster-key edits to FLT, FLTS (faults and restarts methods), LOG, PRIO, MTR, ACTU and VOLM; the Postgres events in EVT; the `postgres clusters` CLI rows in CLI.

## Left to other cards

- **Catalog card:** default major and base image, `behind`, the registry allowlist check at creation, changing a base image (`base_image` on `/postgres/clusters/update`), extension images. Until then `/postgres/clusters/create` requires `base_image`, `behind` is `null` and `behind_known` is `false`.
- **Tuning card:** computed settings, overrides, `awaiting_restart`. Here `budget_weight` is recorded and reported but changes nothing; `overrides` is `{}` and `awaiting_restart` is `false`, both true while no setting can change.
- **Mapping card:** the mapping check on deletion and the database mount. Here no mapping can exist, so `databases` is `0`; deletion takes the cluster lock the mapping card's changes will also take (see below).
- **Hold card:** naming held databases in the deletion's held volume reason. `held_databases` is `0` here.
- **Backup and Canopy card:** the backup source, `/postgres/clusters/backup`, Canopy reporting, the configuration backup. Here `backup` reports no runs, and cluster entries are kept out of Canopy app reports and the configuration backup's apps.
- **Upgrade card:** `upgrading` state and the upgrade guards.

## Design notes

### A cluster is a registry entry under its key

- Each cluster is an `AppEntry` in the `AppRegistry`, named `AppName::new_unchecked("_postgres/<name>")`, so the reconciler, desired state, crash-loop detection, restart records, faults, priority and app metrics take it as they take an app. `AppName` validation rejects `_` and `/`, so no operator app can share the key.
- The entry carries a recorded kind (`AppKind::PostgresCluster(name)`, `AppKind::Operator` for the rest). Everything that tells clusters from apps reads the kind, never the key's shape.
- Cluster entries are registered in `registered_apps` like an app's (generations, seed, install, set-up), so every per-app table keeps working. A `postgres_clusters` row (name, major, base image, uid, gid, budget weight, created at) is the record that the key is a cluster's, and `load_from_db` sets the kind from it.
- `AppRegistry::names()` and `iter()` yield operator apps only, so a caller nobody sorted keeps clusters out. The reconciler, reconcile state and app metrics use `all_names()` / `iter_all()`. The config export's `registered_apps` query excludes cluster keys.
- `AppName`'s serde `Deserialize` validates, so a cluster key fails to read back from any JSON that holds one. Audit persisted JSON and OI params that cluster entries can reach before relying on them.

### Names built from the key

- Unit names, pod network names, slice names and volume directories are formatted from the app name, and `/` is invalid in all of them. One function turns an app name into its name component: operator apps unchanged, cluster keys with `/` replaced by `.` (`_postgres.main`). App names hold neither `_` nor `.`, so the mapping is injective, and `slice_component`'s `-`→`_` substitution stays unambiguous because only cluster components start with `_`.
- Every call site that formats an app name into a runtime name goes through it: `runtime/identity.rs` display names and volume directories, `linux/src/systemd/priority.rs` slices, `system/actuator/pod.rs` units and networks. Add a test that no cluster component equals any operator app's.
- `AppName::name_component()` and `PostgresClusterName::key()` live beside `AppName` in the protocol crate, so the linux crate's slice naming shares them.

### The built-in definition

- The cluster's definition is a BSL script template built into the binary, rendered from the cluster's record (base image, user, major). A record change will make a new generation. It declares one Deployment, a Service on 5432, and two external volumes, `data` and `run`.
- The data volume and socket directory are runtime-managed, not BSL volumes: an app uninstall holds named volumes under their display name, and PGCL wants the data held as `data` under the key. `try_resolve_external_volumes` binds `data` and `run` for a recorded cluster, so no translation special case is needed.
- `/dev/shm` stays at podman's default; sizing it belongs with the tuning card, which sets the shared-memory settings.
- Hardening comes from `podman_args` as for apps: no added capabilities, running as the image's postgres user, with the data volume and socket directory owned by that user. `writable_rootfs` stays off; PostgreSQL writes only to the data volume, the socket directory and `/tmp`.
- The container's entry runs `initdb` when `pgdata/PG_VERSION` is missing (superuser `postgres`, UTF-8, builtin `C.UTF-8` locale), writes `pg_hba.conf` beside `pgdata`, then execs `postgres` with `hba_file`, `unix_socket_directories`, `listen_addresses`, `port` and `password_encryption` on the command line.
- The base image's major, version and postgres uid/gid are read once at creation by running it (`ContainerRuntime::run_to_completion`), and the uid/gid recorded so the runtime gives the data and socket directories to that user (`VolumeStorage::give_to`) without adding container privileges.

### Superuser and reaching the cluster

- The runtime connects as `postgres` over the cluster's Unix socket (`tokio-postgres`). The socket directory is `/run/seedling/postgres/<name>` (under `/run` so a socket path fits the platform limit), mode 0700, owned by the cluster's user, mounted only into the cluster's own container (and, later, the shell card's jobs). Stub systems keep it under their data dir.
- The entry script writes `pg_hba.conf`: `local all postgres trust`, then `reject` for everything else. Trust over the socket rests on the directory's permissions; anyone who can open it can already read the secret store. The mapping card adds the `host` lines for app roles.
- The Service gives the cluster an address on its pod network, and no ingress or forward reaches it from outside the host.

### Creation without the catalog

- `/postgres/clusters/create` takes `base_image` as required here. The runtime pulls it, then runs the image's `postgres --version` in a short-lived hardened container to determine its major. An image whose major cannot be determined, or that differs from a given `major`, or is below 18, is rejected with `requirements_invalid`.
- The method answers once the record is committed and the entry is registered and installed, without waiting for the cluster to run.

### States

- `starting`: installed, not crash-looping, and the socket refuses or is absent, or the server says it is starting. `running`: a superuser connection answers its version. `stopped`: deletion is stopping it. `failed`: the key holds `crash_loop`. `unknown`: no registry entry, unreadable faults, or any other connection error. An earlier observation never stands in for a failed one.
- A restart bumps the Deployment's restart generation and waits until `pg_postmaster_start_time()` differs from before.

### Deletion

- `OiState::postgres_clusters` is held across every cluster change; the mapping card's map, remap and adoption take the same lock, which keeps "no mapping names it" and the delete one step.
- Order: move the entry to `Uninstalling` and wait (up to 5 minutes) for the reconciler's teardown to reach `NotInstalled`, hold the data with `VolumeStore::hold_as(.., "data", key, ..)`, then in one transaction delete the record and every piece of the key's state (`discard_app_state`, shared with app deregistration, which clears its faults), drop the entry and the socket directory. A timeout or a failed hold puts the cluster back to installed and answers `internal`.
- ACTU lets an operator restore any held volume as a site volume, a cluster's data included, so nothing refuses it.

### Priority

- Write the cluster's priority to `app_priorities` under its key at creation (default `high`), so the reconciler reads it as for an app. `/apps/priority` keeps rejecting keys through `AppName` validation; clusters change theirs through `/postgres/clusters/update`.

## Steps

### Identity and storage

- [x] Migration v94: `postgres_clusters` table; spec citation on the `const`.
- [x] `PostgresClusterName`, its `key()`, and `AppName::name_component()`; tests that a cluster's component matches no app name.
- [x] Route `identity.rs` display names and volume directories, slice names, unit and network names through the name component; tests for a cluster key's instance and slice names.
- [x] `AppKind` on `AppEntry`; operator-only `names()` / `iter()`; runtime callers moved to the `_all` variants; config export excludes clusters.
- [x] Cluster keys through serde-validated `AppName`s: `/restarts/list` takes a string; journal export attributes cluster logs; CLI logs go through `postgres clusters logs`.

### The cluster app

- [x] Built-in definition template (Deployment, Service on 5432, `data` and `run` external volumes); evaluation test.
- [x] External volume resolution binds a recorded cluster's data and socket directory.
- [x] Socket directory and data volume creation, handed to the image's user.
- [x] Entry command: `initdb` on an empty data directory, `pg_hba.conf`, then `postgres` with the managed settings.
- [x] `tokio-postgres` and a superuser socket connection (`runtime/postgres/probe.rs`).
- [x] Image probe: pull, run hardened, parse version and uid/gid; tests for parse, below-18 and mismatch rejections.
- [x] State observation; tests that a failed observation gives `unknown`.
- [x] Deletion with hold under `data`, state discard and fault clearing; a timeout or failed hold restarts the cluster.

### Interface

- [x] OI handlers in `crates/core/src/oi/handler/postgres.rs` for list, create, update (priority, budget weight), restart, delete, with the PGM answers.
- [x] Events `PostgresClusterCreated`, `PostgresClusterUpdated`, `PostgresClusterRestarted`, `PostgresClusterDeleted`; audit entries follow from the events.
- [x] `/faults/list`, `/faults/clear` and `/restarts/list` accept a cluster key; `/logs/stream` already does through the registry.
- [x] CLI `postgres clusters list|create|update|restart|delete|logs`; `restart` and `delete` send only with `--yes`.
- [x] Handler tests pass (`oi/handler/postgres/tests.rs`), and the config export test.

### Finish

- [ ] Run the daemon on a btrfs dev host: create a cluster from a PostgreSQL 18 image, connect as superuser, restart, kill the postmaster to see crash-loop handling, read its logs, faults, restarts and metrics by key, delete and find the held volume.
- [x] `docs/`: operator guide for clusters and the runtime overview's section.
- [x] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`.

## Refactor ledger

Base: `origin/workhorse/r9` (the card is based on R9). Counts are `git diff --numstat` against the merge base, `.workhorse/` excluded. "Prod" includes inline `#[cfg(test)]` modules in product files; "tests" is the separate test files.

### Baseline

- Prod: +2297 / -77 (Cargo.lock's +109 excluded), of which about 220 lines are inline test modules (`runtime/postgres/*`).
- Tests (separate files): +385 / -2.
- Docs: +34.
- Largest: `oi/handler/postgres.rs` 703, `oi/handler/postgres/tests.rs` 349, `runtime/postgres/image.rs` 165, `ctl/src/postgres.rs` 163, `runtime/postgres/definition.rs` 158, `runtime/postgres/clusters.rs` 153, `protocol/src/events.rs` +143, `runtime/postgres/state.rs` 137, `runtime/postgres/probe.rs` 103.
- New files: 11 (one module tree `runtime/postgres/` of 7 files, the OI handler and its tests, the CLI module, migration v94).

### Round 1
