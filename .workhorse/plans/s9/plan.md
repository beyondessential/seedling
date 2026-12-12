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
- The entry carries a recorded kind (`AppKind::Cluster`, `AppKind::Operator` for the rest). Everything that tells clusters from apps reads the kind, never the key's shape.
- Cluster entries are not written to `registered_apps`. A `postgres_clusters` table (name, major, base image, budget weight, created at) is the record, and startup builds the entries from it.
- Operator-facing iteration goes through a registry method that yields operator apps only; the reconciler, metrics and gates keep iterating everything. Each existing `names()` / `iter()` caller is sorted into one or the other (services list, volumes list, registries, app status, `/apps/list`, Canopy reporting, configuration backup are operator-only).
- `AppName`'s serde `Deserialize` validates, so a cluster key fails to read back from any JSON that holds one. Audit persisted JSON and OI params that cluster entries can reach before relying on them.

### Names built from the key

- Unit names, pod network names, slice names and volume directories are formatted from the app name, and `/` is invalid in all of them. One function turns an app name into its name component: operator apps unchanged, cluster keys with `/` replaced by `.` (`_postgres.main`). App names hold neither `_` nor `.`, so the mapping is injective, and `slice_component`'s `-`→`_` substitution stays unambiguous because only cluster components start with `_`.
- Every call site that formats an app name into a runtime name goes through it: `runtime/identity.rs` display names and volume directories, `linux/src/systemd/priority.rs` slices, `system/actuator/pod.rs` units and networks. Add a test that no cluster component equals any operator app's.
- The `_postgres/` prefix and its component form live in `crates/core/src/reserved.rs`, with a note on why no app can collide.

### The built-in definition

- The cluster's definition is a BSL bundle embedded in the binary, evaluated with parameters for the base image and major. It declares one Deployment with one container, the `data` volume, and a Service on 5432. Parameters change only through cluster methods.
- What BSL cannot express is added at translation for entries of kind `Cluster`: the socket directory bind mount, the config file bind mounts and a larger `/dev/shm`. Kept to that list; nothing reaches it from a definition.
- Hardening comes from `podman_args` as for apps: no added capabilities, running as the image's postgres user, with the data volume and socket directory owned by that user. `writable_rootfs` stays off; PostgreSQL writes only to the data volume, the socket directory and `/tmp`.
- The container's entry runs `initdb` when the data directory holds no `PG_VERSION` (superuser `postgres`, UTF-8, `C.UTF-8` locale), then execs `postgres` with `hba_file`, `unix_socket_directories`, `listen_addresses`, `port` and `password_encryption` set on the command line. Settings the runtime manages are not written to `postgresql.conf`.

### Superuser and reaching the cluster

- The runtime connects as `postgres` over the cluster's Unix socket. The socket directory is a host directory under the data dir, mode 0700, owned by the cluster's user, mounted only into the cluster's own container (and, later, the shell card's jobs).
- The runtime writes `pg_hba.conf`: `local all postgres trust`, then `reject` for everything else. Trust over the socket rests on the directory's permissions; anyone who can open it can already read the secret store. The mapping card adds the `host` lines for app roles.
- The Service gives the cluster an address on its pod network, and no ingress or forward reaches it from outside the host.
- The Postgres client is the one `bestool-postgres` builds on, so the tuning card shares it. Confirm with `cargo tree` when adding it.

### Creation without the catalog

- `/postgres/clusters/create` takes `base_image` as required here. The runtime pulls it, then runs the image's `postgres --version` in a short-lived hardened container to determine its major. An image whose major cannot be determined, or that differs from a given `major`, or is below 18, is rejected with `requirements_invalid`.
- The method answers once the record is committed and the entry is registered and installed, without waiting for the cluster to run.

### States

- `starting`: the instance is starting, or running but a connection over the socket fails. `running`: a connection over the socket succeeds and `SELECT version()` answers; record the observed version for `version`. `stopped`: deletion is stopping it. `failed`: the entry holds `crash_loop`, or the unit has failed. `unknown`: any step of observing fails (registry entry unreadable, instance status unreadable, probe error other than "not accepting connections"). An earlier observation never stands in for a failed one.

### Deletion

- A per-host cluster lock (one async mutex over cluster records) is held across the check and the deletion; the mapping card's map, remap and adoption take the same lock, which keeps "no mapping names it" and the delete one step.
- Order: mark `stopped`, uninstall the entry and wait for its instances to stop, hold the `data` volume with `VolumeStore::hold(name, "_postgres/<name>", reason)`, delete the record and the `app_priorities` row, drop the entry, clear every fault filed against the key, emit `HeldVolumeCreated` and `PostgresClusterDeleted`. A failure to hold answers `internal` and leaves the record and the entry in place, so the delete can be retried.
- Check that `/volumes/held/restore` (and its CLI) refuse a held volume whose app is a cluster key rather than restoring it into nothing; restoring clusters is a later card.

### Priority

- Write the cluster's priority to `app_priorities` under its key at creation (default `high`), so the reconciler reads it as for an app. `/apps/priority` keeps rejecting keys through `AppName` validation; clusters change theirs through `/postgres/clusters/update`.

## Steps

### Identity and storage

- [ ] Migration v94: `postgres_clusters` table; spec citation on the `const`.
- [ ] `reserved.rs`: cluster key prefix, `ClusterKey` constructor from a validated cluster name, name-component function; tests for injectivity against operator names.
- [ ] Route `identity.rs` display names and volume directories, slice names, unit and network names through the name-component function; unit test that a cluster key yields valid unit, slice and network names.
- [ ] `AppKind` on `AppEntry`; operator-only iteration on `AppRegistry`; sort every existing `names()` / `iter()` caller; test that `/apps/list`, services list and volumes list omit a cluster entry.
- [ ] Audit serde-deserialised `AppName` in persisted state and OI params reachable by cluster entries; fix any that would fail on a key.

### The cluster app

- [ ] Embedded cluster bundle (Deployment, `data` volume, Service on 5432) with `base_image` and `major` parameters; evaluation test.
- [ ] Translation additions for `AppKind::Cluster`: socket directory bind mount, `pg_hba.conf` bind mount, shm size; test the podman args for a cluster entry against an app's (same hardening, only those additions).
- [ ] Socket directory creation and ownership; `pg_hba.conf` writer.
- [ ] Entry command: `initdb` on an empty data directory, then `postgres` with the managed settings.
- [ ] Postgres client dependency (via `cargo add`, full version) and a socket connection helper for the superuser.
- [ ] Cluster subsystem in `crates/core/src/runtime/postgres/`: load records at startup and register entries, create, update, restart, delete, the cluster lock.
- [ ] Image major detection: pull, run `postgres --version` hardened, parse; tests for parse, below-18 and mismatch rejections.
- [ ] State observation per the rules above; tests that a failed observation gives `unknown`.
- [ ] Deletion with hold, fault clearing and the held-volume restore refusal; test that a failed hold leaves the cluster intact.

### Interface

- [ ] Protocol types for `/postgres/clusters/list`, `create`, `update` (priority, budget weight), `restart`, `delete`.
- [ ] OI handlers in `crates/core/src/oi/handler/postgres.rs`, dispatched from `handler.rs`; name validation and the `not_found`, `requirements_invalid` and `internal` answers PGM gives; restart waits for `running` or answers `internal` after 5 minutes.
- [ ] Events `PostgresClusterCreated`, `PostgresClusterUpdated`, `PostgresClusterRestarted`, `PostgresClusterDeleted` in `protocol/src/events.rs`, with `EventSender` helpers and event tests; audit entries follow from the events.
- [ ] `/faults/list` and `/faults/clear` accept the key of an existing cluster (`oi/handler/faults.rs` `fault_app`); `/restarts/list` takes a string and accepts cluster keys; `/logs/stream` accepts cluster keys (`oi/logs.rs`); `journal::owner()` attributes cluster log entries. Tests for each, including `not_found` for the key of a cluster that does not exist.
- [ ] Keep cluster entries out of Canopy app reports and the configuration backup's apps.
- [ ] CLI `postgres clusters list|create|update|restart|delete` in `crates/ctl/src/postgres.rs`; `restart` and `delete` send only with `--yes` and otherwise print the console's consequence.

### Finish

- [ ] Run the daemon on a btrfs dev host: create a cluster from a PostgreSQL 18 image, connect as superuser, restart, kill the postmaster to see crash-loop handling, read its logs, faults, restarts and metrics by key, delete and find the held volume.
- [ ] `docs/`: operator guide for clusters (create, list, restart, delete, held data) and the runtime overview's note on built-in apps.
- [ ] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`.
