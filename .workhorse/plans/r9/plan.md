# Seedling-managed Postgres

R9 is the tracking card for managed Postgres. The specs from its working doc cover clusters, databases, roles, extensions, tuning, major upgrades, base backups, Canopy reporting, database shells and the console view. WAL archiving, point-in-time restore and cluster metrics follow as cards in R9's breakdown, redesigned from E5's entries for managed clusters (an issue on E5 asks for those entries to be dropped there).

Specs: PGDB (language/postgres.md), PGCL (runtime/postgres/clusters.md), PGDA (runtime/postgres/databases.md), PGM (interface/postgres.md), with edits to SHL, WIRE, EVT, FLT, BKP, CNR, SEC, POD, APP, CONST, UI and the root terminology. Mockup: the Postgres view.

## Design notes

### A cluster is a built-in app

- Each cluster runs as an app whose definition ships with Seedling, registered under its cluster key `_postgres/<name>`. The key holds `_` and `/`, which no app name can, so it never collides with an operator's app. Add the prefix to `crates/core/src/reserved.rs` and reject it at app creation only, per the reserved-names rule.
- The built-in definition takes the cluster's major, base image, extension images, computed settings and overrides as parameters. Reconciliation, crash-loop handling, lifecycle operations and gates come from the app machinery. An upgrade is a lifecycle operation of the cluster app.
- App listings (`/apps/list`, console app list, CLI) filter out cluster keys. Faults, logs and shells of the cluster's workloads carry the cluster key as their app.
- The cluster's data volume is a named app volume of the built-in app, so it is a snapshottable volume where the data directory is on btrfs, and cluster deletion holds it through the normal held-volume path.

### Connections

- The cluster exposes a service on 5432. `pod.mount(db)` adds a mount of that service at the database's own port, so the existing mount translation (`localmount`, per-pod prefix filtering) carries the connection with no new network path.
- Authentication: the runtime writes the cluster's `pg_hba.conf`. Pod connections use `scram-sha-256`, each role restricted to its own database. The runtime's own superuser connects over the cluster's local socket, which only the runtime's own containers mount. `REVOKE CONNECT ON DATABASE ... FROM PUBLIC` on every app database as well, so a role cannot reach another database even if the hba rules were looser.
- Overrides of `listen_addresses`, `port`, `hba_file`, `password_encryption`, `archive_*`, `restore_command`, `extension_control_path`, `dynamic_library_path`, `shared_preload_libraries` (the runtime adds to it for extensions that need it) and similar are refused. Keep the list in one place and test it.

### Allocation at generation commit

- Recorded names and passwords are an evaluation input, like parameter values. An evaluation that meets a declared database or role with no record proposes names (built from app, database and role names, `_`-joined, truncated to 63 bytes, numeric suffix on collision) and a fresh password, and returns the proposals with its resource graph.
- The proposals are committed in the same transaction as the generation. A unique index on the recorded names makes the check-and-take indivisible; a conflict aborts the commit and the change is rejected, per PGDA. Plans and dry runs discard proposals.
- Records are keyed `(app, database)` and `(app, database, role)`, so they outlive a definition that stops declaring them and are discarded on deregistration. Held databases carry their own copy of the names they were renamed to.
- Passwords go in the secret store beside secret parameters, under the secret key, and into `seedling-config` snapshots in plain form.

### Extensions

- PostgreSQL 18's `extension_control_path` and `dynamic_library_path` let the cluster load extensions from read-only mounts. Mount each needed extension image with podman's image mount (`--mount type=image`) at `/extensions/<name>`, and set both paths, as CloudNativePG does.
- The shipped catalog is a static table in the daemon, keyed `(extension, major)`. Operator entries live in the database and overlay it.
- Adding an extension to a running cluster changes the built-in app's parameters, so the cluster restarts as a stale instance. That is the restart PGCL requires.

### Tuning

- Use `bestool-postgres`'s `pgtune` module directly. Feed it a `HostResources` scaled by the cluster's weight share, with the cluster's major and `max_connections`.
- Reloadable settings go through `ALTER SYSTEM` + `pg_reload_conf()`. Report `awaiting_restart` from `pg_settings.pending_restart`.

### Major upgrades

- `pg_upgrade` needs both majors' binaries. Run it in a job using the target base image, with the old base image image-mounted read-only for its binaries, so no combined upgrade image needs building or shipping.
- Use `--clone` on btrfs (reflinks), falling back to `--copy`. The pre-upgrade snapshot is a btrfs snapshot of the data volume, held as a held volume on success.
- Run `ANALYZE` (`vacuumdb --all --analyze-in-stages`) after the cluster starts on the new major, before restarting app workloads.

### Backups and Canopy

- The cluster's backup source is `(postgres, _postgres/<name>)` in Canopy's `sources` registration. Runs reuse the own-type run driver from K8; only the freeze step differs (a btrfs snapshot of the data volume).
- Canopy reports the cluster as a `postgres` application keyed by the cluster key, with `health/app` from its instance.

### Database shells

- `psql`: run as an exec into a short-lived job on the cluster's image, mounting the cluster's socket.
- `bestool-psql`: embed the `bestool-psql` crate in the daemon, driving its REPL on the session's PTY streams. Pass the actor where the crate takes the OS user, and point its audit path at `<data dir>/postgres-shell-audit/`. This may need a small API addition in bestool-psql to take an attribution override; raise it there if so.
- Back the audit directory up as own type `bestool-sql-audit-logs`, directory whole, mapped to its absolute path, matching bestool's `simple` definition.

## Trade-offs

- **Managed clusters over app-run Postgres.** Every Postgres app otherwise repeats the container, tuning, upgrade and archiving work in its definition, and Seedling has to meet each through a generic interface. Owning the cluster gives Seedling the facts directly and shrinks the BSL and API surface.
- **Built-in app over native infrastructure.** Clusters need lifecycle operations, gated upgrades and faults, which the app machinery already has.
- **Generated, stored passwords over seed-derived ones, trust by address or client certificates.** Stored passwords survive seed rotation unchanged and leave room for Seedling to rotate them itself later. Client certificates are a follow-up.
- **Owner role over superuser or CREATEROLE.** A superuser app can read or break every other database on the cluster; CREATEROLE would let an app make role names Seedling has not allocated.
- **Names allocated at first declaration, not at mapping.** Evaluation needs the names, and mapping needs a registered app, so allocating at mapping would make evaluation depend on something that cannot exist yet. The mount makes the host and port cluster-independent too, so a remap changes no workload's configuration.
- **No name mapping at authentication.** Postgres maps user names only for peer, ident, certificate and GSS auth, and role names also appear in SQL grants.
- **Remap by adoption.** Seedling stays out of copying databases between clusters.
- **Explicit mounts.** Inferring mounts from use would break once a value is rebuilt by string formatting or passed through a volume.
- **Whole-cluster backups.** Restoring as a new cluster and remapping by adoption already recovers one database.
- **Named operator-made clusters.** One per host makes upgrades hit every app at once; one per app splits tuning and multiplies archives.

## Steps

- [ ] Reserved `_postgres/` keys, cluster records and storage (cluster create, list, delete with held data)
- [ ] Built-in cluster definition: base image, data volume, service, socket, computed settings, hba
- [ ] Shipped image and extension catalog tables; operator catalog entries; extension image mounts
- [ ] `app.postgres` BSL: builder methods, roles, connection details, `pod.mount(db)`, `ResourceType.PostgresDatabase`
- [ ] Allocation of names and passwords at generation commit, with the unique-name check
- [ ] Mappings: map, readiness loop (create database, roles, extensions, revoke public connect), unmap, remap by adoption, adoption on map
- [ ] Held databases: hold on uninstall, unmap, remap and deregistration; restore; drop
- [ ] Faults: `postgres_database_unavailable`, `postgres_database_not_ready`, `postgres_upgrade_failed`, cluster-key filing
- [ ] Tuning through `bestool-postgres`, weights, overrides with the refused list, restart and `awaiting_restart`
- [ ] Major upgrade operation with snapshot and rollback
- [ ] Canopy: cluster applications and the `postgres` backup source
- [ ] Database shells: `psql` and embedded `bestool-psql`, audit directory, `bestool-sql-audit-logs` own type
- [ ] Configuration backup: clusters, catalog entries, recorded names, passwords, mappings
- [ ] OI methods (PGM), events, CLI commands for each method
- [ ] Console Postgres view
- [ ] Docs in `docs/` for operators and definition authors

## Follow-on work

- Client certificate authentication for database roles, from Seedling's internal CA.
- Seedling rotating role passwords itself.
- WAL archiving, point-in-time restore and cluster metrics, as R9's breakdown entries.
