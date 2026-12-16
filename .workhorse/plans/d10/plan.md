# Map Postgres databases to clusters

D10 puts apps' Postgres databases onto clusters. It records each app's declarations from its latest successful evaluation, adds map, unmap, remap and adoption with their indivisible checks, and keeps every live database ready on its cluster: database, roles, extensions, the role rules, the connection limit and the authentication rules. Pods reach their database through the mount translation, clusters run the extension images their databases need from their next restart, and the connection minimums gate mappings and declaration changes. D10 builds on S9's clusters, W9's catalog, X9's tuning and Y9's declarations and recorded names.

Specs: PGDA (runtime/postgres/databases.md) Declarations, Mappings, Readiness, Roles, Removing a mapping, Remapping and Adoption; PGDB Mounting and the connection maximum in Builder methods; PGCL Extensions (running extension images, awaiting a restart), Cluster deletion (the mapping check) and the connection parts of Resource parts and Overrides; PGM Databases and the `databases`, `extensions`, `awaiting_restart.extensions` and `connections.minimum` members of Listing clusters; `postgres_database_unavailable` (not-ready case) and `postgres_database_not_ready` in FLT; `PostgresDatabaseMapped`, `PostgresDatabaseRemapped` and `PostgresDatabaseUnmapped` in EVT; `postgres databases` in CLI.

## Left to other cards

- **Hold card:** every hold (unmap, remap, uninstall, deregistration), restore through `held_database_id`, `/postgres/held/*`, `held_databases` in the cluster listing, and the held-database names in a deletion's held volume reason. Until it lands, D10 takes the interim below (asked on R9).
- **Upgrade card:** the upgrade guards on mapping changes, and the not-ready exception while a cluster upgrades.
- **Backup card:** mappings and declarations in the configuration backup.
- **Shells card:** owner-role shells. D10's hba rules leave room for them.
- **Console card:** the databases in the Postgres view.

### Interim until the hold card

Agreed on R9. The interim never reaches main, since R9 lands as one pull request once every work card is in.

- Unmap determines whether the cluster holds the database, rejecting while it cannot. Where none exists it removes the mapping and answers `held_database_id: null`; where one exists it rejects with `requirements_invalid`, saying holding is not available yet.
- Remap rejects the same way where the previous cluster holds the database.
- Deregistration rejects while the app has any mapping.
- Uninstall leaves the database on its cluster under its recorded names, still recorded as the Postgres database's, so a reinstall carries on with it.
- Every rejection message names holding specifically, so the hold card can find and replace each one.
- The uninstall path is a single branch, so the hold card can swap the hold in there.

## Design notes

### Declarations

- Migration v99 adds `postgres_database_declarations`, keyed `(app, database)`: `declared` (whether the latest successful evaluation declares it), `min_major`, `port`, `connections_min`, `connections_max`, and the declared extensions and additional roles as JSON. A database the definition stops declaring keeps its row with `declared = 0`, so the listing can give what was last recorded.
- Declarations are written at the same commits that record Y9's proposals: generation commits (register, update, parameter change), `reload`'s out-of-lock commit, and startup load. `reload` currently publishes directly when an evaluation proposed nothing; it hands back for a commit whenever the declarations differ from those recorded as well.
- A failed evaluation, or one a breaker withholds, publishes nothing and so records nothing. Readiness, mounts and connection sums read this table, never the registry's in-memory definition, so they go on as recorded.

### Mappings and what the runtime holds on a cluster

- The same migration adds `postgres_database_mappings`, keyed `(app, database)`, with `cluster` referencing `postgres_clusters(name)` with no cascade, and `adopted` and `created_at`.
- It adds `postgres_database_objects`, keyed `(app, database, role)` like the names table: which database and roles on the mapped cluster the runtime has recorded as this Postgres database's. A row is written before the `CREATE` it covers, so a crash between the two leaves an object the runtime recognises as its own rather than one it refuses as an operator's. Adoption writes rows for what it takes over. Rows go with the mapping when it is removed.
- Locks: map, remap and adoption take the cluster's lock from `OiState::postgres_cluster_lock` (remap takes both clusters', in name order), which is what makes S9's "no mapping names it" check on deletion one step with the delete. Admission also takes `Tuner::hold_changes`, so the connection check and the mapping are one step against weight, budget and cluster changes. Check the order against the registry lock on the generation path before relying on it.
- No mounting instance starts between the check and the change: a per-database `RwLock` in a shared map, which the actuator holds for reading from the readiness check to the end of `start_pod_instance` for each database a pod mounts, and unmap and remap hold for writing while they check that no mounting unit is active and change the mapping.

### Readiness

- One pass per reconcile iteration, before pod actuation, so a database that becomes ready starts its pods in the same iteration. It works per cluster over one superuser connection (`probe::connect`), connecting to each database where it needs to.
- Live: mapped, declared, and the app installed or installing. Nothing is created for a database that is not live.
- Per live database: the cluster is running and at least the minimum major; every declared extension is one the cluster runs (base image or a running extension image); the database and each declared role exist and are recorded in `postgres_database_objects` (an object under a recorded name with no row is not ready, naming adoption or removal); each role has `LOGIN`, the role attributes PGDA#roles requires and its recorded password; each declared extension is created; the database's connection limit is the declared maximum. Missing pieces are created or corrected, then checked again.
- Password check: compare the recorded password with the role's SCRAM verifier in `pg_authid` (PBKDF2 with the verifier's salt and iterations, then StoredKey), and `ALTER ROLE ... PASSWORD` only where it differs, so a pass changes nothing on a ready database.
- Role rules: `NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS`; `REVOKE CONNECT ... FROM PUBLIC` on every app database, and once per cluster on `postgres` and `template1`; `GRANT CONNECT` to each of the database's roles. An additional role no longer declared gets `NOLOGIN` and keeps everything else.
- `ALTER DATABASE ... CONNECTION LIMIT <max>` enforces PGDB's maximum across all the database's roles, since none of them can connect anywhere else.
- A pass that cannot observe a database reports it not ready, saying it could not be checked, with the error. That withholds new starts and stops nothing that runs.
- `postgres_database_not_ready` is converged with `sync_faults` over `FaultScope::Kind`, keyed `(app, kind, database)`, from the pass's full result. A pass that did not cover every live database (a cluster could not be listed) withholds the sync, so absent is never read as ready.
- The actuator's `unmapped_postgres_databases` becomes a lookup against the pass's last result: unmapped, not ready (with the reason) or ready. `postgres_database_unavailable` names which.

### Authentication rules

- The hba file moves from the entry script into the runtime-written configuration directory beside `postgresql.conf`, and `hba_file` on the command line points there. The runtime renders it from the mappings: `local all postgres trust`, one `host <dbname> <role> all scram-sha-256` line for each role of each live database on the cluster, then `reject` for the rest.
- It is rewritten and reloaded with the settings file in `Tuner::apply`, and written by `prepare` before a start.

### Mount translation

- `BackendView` gains the Postgres mappings, `(app, database) → cluster key`, read with the external mappings. A Postgres mount resolves to the cluster app's `postgres` service on 5432 through `external_backends`, as an external service mapped to another app's service does, translated from `localmount:<db port>`.
- `pod_service_mounts` (rules and routes) includes Postgres mounts alongside service mounts.
- Where the mappings cannot be read, the rule build withholds the apply, as for unreadable site services: a missing mapping is not an unmapped one.
- Check that `BackendView::by_app` is built from `all_names()` so the cluster key's pool is in it.

### Extensions

- `MountSource::Image(reference)` in the container spec, rendered by the podman backend as `--mount type=image,source=<ref>,destination=<path>` (read-only), with the image pulled and pin-checked like the workload's own.
- Resolving a declared SQL extension name: a `ContainerRuntime` method lists the `.control` files under a directory of a pulled image (podman image mount, read, unmount). The index is cached in a table keyed by image reference, for each catalog extension image and for each cluster's base image (`share/postgresql/<major>/extension`), filled on demand and never across a failed read.
- A cluster's running extension set is recorded as JSON on `postgres_clusters` and rendered into its built-in definition: an external volume per image, mounted at `/extensions/<name>`, `extension_control_path` and `dynamic_library_path` on the command line, `LD_LIBRARY_PATH` from the entries' library directories and their environment with `${image_root}` written as the mount point.
- The set is computed only when a restart is recorded (operator restart, base image change): the extensions mapped databases declare, plus those present in `pg_extension` of every database on the cluster (held ones included, since they are databases on the cluster), less those the base image holds, each resolved through the host catalog. A conflict between two images' environment variables fails the start in the actuator's pre-start step, naming the variable and both images, so it reaches the cluster's start-failure fault and `failed` state.
- A declared extension the running set lacks leaves the database not ready naming it, and adds it to `awaiting_restart.extensions`.
- `disallowed_registry` for a cluster takes in its extension images.

### Connections

- `tuner::mapped_connections` sums `connections_min` and `connections_max` over the declarations of declared databases mapped to the cluster. A failed read stays an error, so `Inputs::read` and everything after it fails rather than tuning for none.
- Admission: under `hold_changes`, tune the current inputs and the inputs with the change (a new mapping, a remap's target, a request's new declarations), and refuse where `tuner::shortfalls` names a cluster, naming it with `Tuned::sustainable` and the minimum.
- A request's declaration change (register, update, parameter change) is refused at its generation commit. A re-evaluation the runtime made of its own accord cannot be refused: its declarations are recorded, and `Tuner::apply` already holds `postgres_connections_unsustainable` for any cluster short of its minimums whatever the cause. PGCL and FLT say only "host resources change" today, so the spec step widens the fault's trigger to that case.

## Steps

### Specs

- [x] PGDA Mappings: refuse a mapping, remap or request's declaration change that would take the cluster below sustaining its databases' connection minimums; the database's connection limit from its maximum
- [x] PGCL Resource parts and FLT: `postgres_connections_unsustainable` also held when a re-evaluation of the runtime's own accord raises a mapped database's minimum
- [x] Run `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh`

### Storage and declarations

- [x] Migration v99: `postgres_database_declarations`, `postgres_database_mappings`, `postgres_database_objects`, the extension control-file index, and the running extension set on `postgres_clusters`
- [x] `runtime/postgres/declarations.rs`: record from an evaluation's resource graph, read per app and per cluster, `declared` flag
- [x] Record declarations at generation commits, `reload`'s commit (handing back when declarations changed) and startup load; tests that a failed or breaker-withheld evaluation leaves them as recorded

### Mapping methods

- [x] `runtime/postgres/mappings.rs`: map, unmap, remap and adoption records, cluster lookups, `databases` count
- [x] Per-database start guard shared by the actuator and the mapping handlers
- [x] `/postgres/databases/map` with `adopt`, the min-major check, connection admission, `held_database_id` rejected until the hold card
- [x] `/postgres/databases/unmap` and `/postgres/databases/remap` with the running-instance check and the interim hold rejections
- [x] Adoption: precondition query, record objects, bring roles in line, reassign ownership (`REASSIGN OWNED` plus `ALTER DATABASE OWNER`), set passwords, create extensions
- [x] Cluster deletion refuses while a mapping names it; deregistration refuses while the app has a mapping
- [x] `/postgres/databases/list`, events, audit entries, a reconcile iteration after each change
- [x] CLI `postgres databases list|map|remap|unmap`

### Readiness

- [x] Readiness pass in the reconcile iteration before actuation, with creation, role rules, connection limit and password check
- [x] `postgres_database_not_ready` converged from the pass, withheld when the pass is incomplete
- [x] Actuator withholding from the pass's result, with `postgres_database_unavailable` naming unmapped or not ready
- [x] Runtime-rendered hba file, reloaded in `Tuner::apply` and written in `prepare`; entry script and `hba_file` updated

### Mount translation

- [x] Postgres mappings in `BackendView`, Postgres mounts in `pod_service_mounts` for rules and routes, withheld apply on an unreadable mapping
- [x] Shell sessions' mount translations take Postgres mounts too (`session_mounts.rs`, `oi/shells/session.rs`)

### Extensions

- [x] `MountSource::Image` and its podman rendering; stub runtime support
- [x] Control-file listing, and the cached index (done by running the base image with the extension image mounted, so the trait is unchanged)
- [x] Running extension set computed on restart and base image change, rendered into the built-in definition; the environment conflict refused at pre-start
- [x] `extensions` and `awaiting_restart.extensions` in the cluster listing; extension images under `disallowed_registry`

### Connections

- [x] `tuner::mapped_connections` summing the mapped databases' recorded bounds; `connections.minimum` in the listing follows
- [x] Admission through `tuner::shortfalls` for map, remap and request declaration changes
- [x] Test: a `max_connections` override below the mapped minimums is refused
- [x] Test: a host shrinking below a cluster's minimums files `postgres_connections_unsustainable`, cleared once it can sustain them or is deleted

### Wrap-up

- [x] Docs: Postgres databases for operators (mapping, adoption, readiness reasons) and for definition authors (`pod.mount(db)`, connection bounds)
- [x] `cargo clippy`, `cargo fmt`, the spec checks
