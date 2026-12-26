# Product research: what Seedling already has

Research row for card A9 ("Change migration approach"). Describes the current state only.

## 1. The mechanism as it stands

All in `crates/core/src/runtime/db.rs`.

### Types and data

| item | shape |
| --- | --- |
| `struct Migration` | `version: i64`, `sql: &'static str`, `custom_run: Option<fn(&Connection) -> SqlResult<()>>` |
| `const SQL_V<n>` | one per migration, `include_str!("db/migrations/vNN.sql")`, or `migrations::vNN::SQL` for the four Rust-backed ones; `// spec:` citations sit on these constants (and on a few `Migration` entries) |
| `const MIGRATIONS: &[Migration]` | 100 entries, versions 2 to 101 contiguous, in ascending order; there is no version 1 |
| `migration_hash(sql)` | lowercase hex SHA-256 of the `sql` text only |

### `schema_version` table

Created by `apply_migrations` (not by a migration) with `CREATE TABLE IF NOT EXISTS`:

| column | type | written as |
| --- | --- | --- |
| `version` | `INTEGER NOT NULL` | the migration's `version`; no primary key or unique constraint |
| `migrated_at` | `TEXT` (nullable) | `jiff::Timestamp::now().to_string()` at the moment the row is inserted, or `'(pre-hash-tracking)'` when sealed later |
| `hash` | `TEXT` (nullable) | `migration_hash(m.sql)` |

`migrated_at` and `hash` are also added on every run by `ALTER TABLE schema_version ADD COLUMN ...`, whose errors (column already exists) are discarded with `let _ =`. This is the pre-hash-tracking upgrade path, and it runs on every open.

One row per applied migration. `v02.sql` itself runs `DELETE FROM schema_version` (the "identity overhaul" that dropped pre-v2 tables), so it is the one migration that writes to the table it is tracked in.

### Call graph

- `Db::open(path)`: `prepare_private_database` (mode 0600, INFRA#file-permissions), `Connection::open`, `busy_timeout(5s)`, `PRAGMA journal_mode=WAL`, `PRAGMA foreign_keys=ON`, then `migrate()`.
- `Db::open_in_memory()`: same without the file steps and WAL.
- `migrate()` = `apply_migrations(None)` then `verify_migrations()`.
- `DbHandle::open(path)` calls `Db::open`, so every `DbHandle::open` runs `migrate()` too.

### What decides that a migration runs

1. Outside any transaction: create `schema_version` if absent, try the two `ALTER`s.
2. Outside any transaction: `SELECT COALESCE(MAX(version), 0) FROM schema_version`, with `.unwrap_or(0)`, so a failed read is taken as version 0.
3. `self.conn.unchecked_transaction()` (rusqlite, a deferred `BEGIN`).
4. For each `m` in `MIGRATIONS` in array order: stop if `last` is set and `m.version > last`; run it if `MAX(version) < m.version`.
5. Running is `custom_run(&self.conn)` if set, else `execute_batch(m.sql)`; then `record_migration(version, sql)` inserts one `schema_version` row.
6. `tx.commit()`.

The comparison is against the single high-water mark `MAX(version)`, not against which versions have rows. A database holding a row for version N skips every migration numbered N or lower, whether or not that one ran. The hash plays no part in deciding to run.

### `verify_migrations` (after the transaction, in autocommit)

For each `m` in the binary's `MIGRATIONS`, read `hash` for `version = m.version`:

| row state | outcome |
| --- | --- |
| hash equals `migration_hash(m.sql)` | nothing |
| hash differs | `panic!("Migration {n} has been tampered with! ...")`, not an error return |
| row present, hash NULL | `UPDATE` sets the hash and `migrated_at = COALESCE(migrated_at, '(pre-hash-tracking)')` ("seal it now") |
| no row | nothing ("not yet applied") |
| other query error | returned as `Err` |

Rows for versions the binary does not know are never looked at.

### Failure part way through

- Every migration of one run shares one transaction. A failing statement returns `Err` through `?`; the rusqlite `Transaction` is dropped uncommitted and rolls back (its default drop behaviour). All migrations of that run are undone, including earlier ones that succeeded, and none of their `schema_version` rows survive. The `CREATE TABLE schema_version` and `ALTER`s from step 1 are outside the transaction and stay.
- `custom_run` gets `&self.conn`, the same connection, so Rust backfills are inside the transaction.
- `PRAGMA foreign_keys=ON` is set before the transaction, and SQLite ignores that pragma inside one, so every migration runs with foreign keys enforced. No migration file contains a `PRAGMA`.
- In the daemon, `Db::open` failing is `fatal!("cannot open database ...")` at `crates/daemon/src/main.rs:329`; the process exits, and `seedling.service` has `Restart=always`, `RestartSec=5`, so it retries every 5 seconds indefinitely. A hash mismatch is a panic, with the same restart loop. No fault is filed (the fault store is in the same database), only the log line.

### Database newer than the binary (downgrade, daemon rollback)

- `MAX(version)` is above every `m.version`, so nothing runs.
- `verify_migrations` checks only the versions the binary knows. If those files are byte-identical in both builds the hashes match and the open succeeds.
- The daemon then runs against a schema with tables, columns, triggers and data shapes it does not know. Nothing refuses, warns or records it.
- If the newer build's migration N had different content from the older build's migration N (two branches that both took the same number), `verify_migrations` panics on start.

Contrast inside the same codebase: the metrics store (`crates/core/src/runtime/metrics/store.rs`, `fn migrate`) keeps a `store_version` table with one row, runs in an `IMMEDIATE` transaction that includes creating the version table, and returns an error ("the metrics store is at schema version {v}, which this runtime does not know") for any version other than its own `SCHEMA_VERSION`. It has tests for both the unknown-version refusal and part-way failure leaving nothing behind.

## 2. The migrations themselves

- Layout: `crates/core/src/runtime/db/migrations/` holds `v02.sql` to `v99.sql`, `v100.sql`, `v101.sql` (zero-padded to two digits below 100, so the lexical and numeric orders differ above 99), plus `v14.rs`, `v20.rs`, `v58.rs`, `v67.rs`. 100 `.sql` files, 4 `.rs` files. The `.rs` modules are declared in `db.rs` as `mod migrations { pub mod v14; ... }`.
- Each file is self-contained SQL with a leading comment on why. Several carry `-- r[impl ...]` tracey-style tags (v52, v58, v64, v67).
- History: migrations were moved into one file each by `d1f9b771b` ("refactor(db): move each migration into its own file under db/migrations/", 2026-04-20). 107 commits touch the directory.

### Rust-backed migrations

Each has `pub const SQL = include_str!("vNN.sql")` (what is hashed) and `pub fn run(&Connection)`. The Rust code is not hashed; each `.sql` says so in its first line.

| version | SQL part | Rust part | depends on live code |
| --- | --- | --- | --- |
| v14 | create `app_versions`, add `registered_apps.current_version_id` | copy each `registered_apps.script` into an `app_versions` row with a new UUID, point the app at it | no (uuid, jiff) |
| v20 | split at `-- [backfill]\n`; before it, create `script_bodies`, `generations`, an index, add `current_generation`; after it, drop `current_version_id` and `app_versions` | for each app with a current version, store the script by SHA-256 in `script_bodies`, write generation 1 (`register`) and one `param_set` generation per stored parameter, set `current_generation` | no (sha2, local hex) |
| v58 | split at `-- [backfill]`; before, create `definition_bundles`, rename `generations.script_hash` to `bundle_hash`, add `provenance` columns; after, drop `script_bodies` and `templates.body` | convert every stored script and template body into a one-file bundle, store it by bundle hash, repoint generations and templates, set provenance to "unknown push" | yes: `seedling_bundle::Bundle::{from_stored_script, hash, canonical_bytes}` and `runtime::definition::Source::unknown_push().to_db()` |
| v67 | create `tls_cert_index`, `tls_cert_sans`, an index, and the trigger `tls_certificates_pem_changed` | parse every stored certificate PEM, index its SAN DNS names; an unparseable PEM is logged with `tracing::warn!` and indexed as covering nothing | yes: `runtime::tls::parse::leaf_facts`; its doc comment says it writes rows with its own SQL rather than the runtime's indexing code, "which follows the schema as it is now and not as it was at this version" |

v58 and v67 call into current crate code, so their result on an old database depends on that code as it is in the binary running them, not as it was when the migration shipped.

### Data-only migrations

Pure DML, no schema change:

| version | does |
| --- | --- |
| v52 | `DELETE FROM caddy_proxy_config` (cached proxy config format changed) |
| v64 | delete external volume and service mappings whose app is not registered |
| v75 | rename resource-type values `externalvolume`/`externalservice` in `stopped_resources`, `faults`, `instance_restarts` |
| v84 | rename fault kind `nftables_failed` to `packet_filter_failed` |
| v94 | `DELETE FROM params WHERE value = ''` |

Many others mix DDL with `INSERT`/`UPDATE`/`DELETE` backfills (v08, v11, v15, v27, v31, v40, v42 to v44, v46, v50, v53 to v57, v59, v61, v65, v68, v69, v74, v76, v82, v83, v86 to v88, v89, v90). Several rebuild tables (create, copy, drop, rename), e.g. v08, v31, v40, v50, v61, v82, v86.

### Migrations that set up obligations for later ones

- v89 (`BKP#configuration-changes`) creates `backup_config_state` and 81 `AFTER INSERT/UPDATE/DELETE` triggers on every configuration table, bumping `change_seq`. A later migration that adds a configuration table, or rebuilds one, has to add or recreate its triggers. `db/tests.rs` (`a_write_to_each_table_that_holds_configuration_marks_it_changed`) lists every such table.
- v67's comment says a migration that rebuilds `tls_certificates` must recreate the trigger.
- v83 creates a marker table `app_seed_backfill`; `runtime::apps::seeds::backfill_app_seeds` (called from `main.rs` after the secret key is loaded) seeds unseeded apps and then empties the marker. This is a post-migration backfill that needs the cipher, which `migrate()` does not have. It is the one deferred-backfill pattern found.

## 3. Who else touches this

### Readers and writers of `schema_version` or the migration list

| place | what it does |
| --- | --- |
| `crates/core/src/runtime/db.rs` | everything in section 1 |
| `crates/core/src/runtime/db/migrations/v02.sql` | `DELETE FROM schema_version` |
| `crates/core/src/runtime/db/tests.rs` | `open_in_memory_succeeds` and `params_table_exists` assert `MAX(version) == 101` (a literal bumped with each migration); `migrate_twice_is_idempotent` calls `db.migrate()` twice; `all_tables_exist_after_migration` lists `schema_version` |
| `Db::open_in_memory_through(last)` (`#[cfg(test)]`) | applies migrations up to and including `last` via `apply_migrations(Some(last))`, with no verify; no busy timeout |
| `Db::finish_migrations()` (`#[cfg(test)]`) | calls `migrate()` |
| callers of those two | all in `db/tests.rs`, at versions 57, 58, 60, 66, 81 (nine tests), 83, 85, 86: seed rows under the old schema, migrate to latest, assert the transformed data. These tests name migration numbers directly |

Nothing else in the repository reads `schema_version`. No `etc/ci/` script, build script (`crates/ctl/build.rs`, `crates/licences/build.rs`, `crates/web/build.rs`) or GitHub workflow refers to it or to `db/migrations`. `etc/ci/check-insert-or-replace.sh` exempts any path containing `/migrations/` ("Migrations are exempt: they run once against a known schema").

### Other opens of `seedling.db`

| place | how | runs migrations |
| --- | --- | --- |
| `crates/daemon/src/main.rs:329` | `Db::open`, first open at startup, after data-dir and btrfs checks, before the secret key is loaded | yes |
| `crates/daemon/src/main.rs:651`, `:656` | two more `DbHandle::open` (instance registry, observations) | yes, again |
| `crates/core/src/runtime/operations.rs:68` (`open_operation_dbs`) | `DbHandle::open` per operation | yes, again |
| `crates/core/src/runtime/gates/run.rs:574` | `DbHandle::open` per gate run | yes, again |
| `crates/core/src/system/caddy/startup.rs:114` (`caddy_db_open`) | raw `rusqlite::Connection::open(data_dir.join("seedling.db"))`, WAL, busy timeout | no |
| `crates/core/src/system/resolver/startup.rs:84` (`resolver_db_open`) | raw connection; also runs `CREATE TABLE IF NOT EXISTS resolver_state (...)` itself, a table created outside the migration list | no |

So `migrate()` and `verify_migrations()` run many times in a daemon's life, not only at start. On an up-to-date database they write nothing except the discarded `ALTER` attempts.

Several tests reproduce schema shapes by hand: `crates/core/src/oi/test_support.rs` drops and recreates `queued_operations` with its full column list; tests in `system/reconcile.rs` and `runtime/schedules.rs` rename tables to simulate failures.

### CLI, web interface, other crates

- `crates/ctl` and `crates/web` have no `rusqlite` dependency and never open the database. Neither exposes a schema version, and the OI has no endpoint reporting one.
- `crates/protocol` uses `rusqlite` only for `ToSql`/`FromSql` on name types.
- `crates/linux` and `crates/bundle` do not touch the database (`crates/bundle` is used by v58).

### Backup and restore

- `seedling.db` is not backed up. `docs/deploying.md`: "The runtime's state and the Canopy registration are not backed up."
- `seedling-config` (BKP) exports configuration as a directory tree of JSON and native-format files with a `FORMAT` file reading `seedling-config 1`; its version is the layout's, independent of `schema_version` (BKP#configuration-layout).
- No restore is implemented. `docs/deploying.md`: "Restoring is by hand until Seedling does it."
- A whole `seedling.db` can still arrive by hand. SEC#app-seeds's note speaks of "Restoring a host from its database and secret key", and `docs/deploying.md` describes `canopy_registration_unreadable` "for instance in a database restored beside a different `seedling.db.key`". Such a file brings its own `schema_version` rows; the next open migrates forward from its `MAX(version)`, or, if it is newer than the binary, runs on as in section 1.
- `postinst`'s comment on `bootstrap_identity` also anticipates "a wiped or restored data directory".

## 4. How a host gets a new Seedling

- Supported path: the `seedling` Debian package from the BES APT repository (`docs/deploying.md`, DEB). Built by `etc/ci/build-deb.sh`, which installs `/usr/bin/seedling`, `seedling-ctl`, `seedling-web` and the units, and writes `postinst`, `prerm`, `postrm`. There is no `preinst`.
- On upgrade, dpkg unpacks the new binary over the old (the running daemon keeps the old inode), then `postinst configure <old-version>` runs `systemctl try-restart seedling.service` and `seedling-web.service`. systemd stops the old daemon before starting the new one, so two daemons do not overlap through this path.
- The new daemon opens the database once at `main.rs:329`, early in `main`, after creating the data directory and checking btrfs, and before the secret key, the registry, the reconciler and the OI. Migrations run there.
- Nothing else is running against the database at that moment through the package path: the web interface and CLI never open it, and the old daemon has been stopped. There is no lock file or other guard against a second daemon started by hand on the same data directory.
- Rollback: nothing in the package or the daemon prevents installing an older version (`apt-get install seedling=<older>`); `postinst` sees a non-empty `$2` and takes the same try-restart branch. The daemon then behaves as in section 1's "newer than the binary". No spec or doc mentions downgrade.
- Standalone tarballs (`docs/deploying.md`, "Standalone binaries (no APT)") are replaced by the operator, with their own unit; same daemon behaviour.
- Packaging spec: DEB#upgrade, "On upgrade, the package MUST restart `seedling.service` and `seedling-web.service` where they are running, and MUST leave whether each is enabled as the operator set it." Note: "Workloads keep running while the daemon restarts, so an upgrade does not interrupt the host's apps."
- DEB#removal note: "Removal without purge keeps the data directory, so reinstalling the package brings the host back with its apps, keys and secrets." A reinstall can be a different, older or newer, version than the one that last wrote the database.

## 5. What the specs already say

### The daemon's own database

| spec | quote |
| --- | --- |
| INFRA#database | "The runtime MUST keep its database in the file `seedling.db` in its [data directory](actuation.md#data-directory)." |
| INFRA#database | "A writer that updates a stored record that another writer also updates MUST change only the fields it owns. It MUST leave every other field as it was, including fields added to the record after the writer was written." |
| INFRA#database | "The runtime MUST wait for a database write that is blocked by a concurrent writer, rather than failing it immediately. It SHOULD wait at least five seconds before failing such a write." |
| INFRA#file-permissions | "The runtime MUST create every private key file, every database file, and every file kept beside a database file for that database's own use, with permissions ... (mode `0600`)." and "The runtime MUST refuse to use a key file or database file whose group or other permission bits are set ..." |
| INFRA#unavailable-backends | "It MUST still bring up the [Operator Interface], the database and the reconciliation loop." (the database is something the runtime always brings up) |
| HIST#durability | "The runtime MUST store the world observation history, the autonomous operations log, the action execution log and the event history durably. Every record MUST survive a restart of the runtime, including one after unexpected termination or loss of power to the host." (cited on `DB_FILE` and on the `open_in_memory_succeeds` and `migrate_twice_is_idempotent` tests) |
| ACTU#data-directory | "The host directory, named by the daemon's `--data-dir` option, in which the runtime keeps its persistent state ..." |
| CNPY#registration-storage | "The runtime MUST store the registration durably in its database." |
| SEC#secret-key | "If neither key file exists when the runtime starts and the database holds no value protected under the secret key, the runtime MUST create one ..." / "If neither key file exists while the database holds a value protected under the secret key, the runtime MUST NOT start, and MUST report an error naming the missing key files." |
| SEC#app-seeds (note) | "Restoring a host from its database and secret key keeps every app's seed, on other hardware only once the key has been [unsealed](#changing-form)." |

No spec mentions `schema_version`, a schema version, migration of the daemon's database, refusing a database from a newer runtime, or downgrade. The migration mechanism itself has no spec; the citations in `db.rs` point at the specs each table serves.

### Persisted state across runtime versions

| spec | quote |
| --- | --- |
| PRX#proxy-upgrades | "A configuration persisted by an earlier version of the runtime MUST remain applicable, reproducing the serving behaviour that version configured." (implemented in code, e.g. `backfill_vhost_ports` and `backfill_redirect_targets` in `system/caddy/startup.rs`, not by a schema migration) |
| BKP#configuration-layout and BKP#log-contents | "The runtime MUST change the version in `FORMAT` whenever it changes the layout or the shape of a file in a way an earlier version of the runtime could not read." |
| RND#derivation (note) | "A derivation that changed between runtime versions would change every derived value on upgrade, as if every seed had been rotated." |
| DEB#upgrade, DEB#removal, DEB#install-after-removal | as in section 4 |
| `.workhorse/rules.md` line 44 | spec text has no "migration narration" (house style, not a requirement on the product) |

The metrics store's version check has no spec text either (MTR does not mention it).

### Existing uses of the word "migration"

| where | meaning |
| --- | --- |
| SEC#migration (`runtime/secrets.md`, `## Migration`) | moving one parameter's stored value between non-secret and secret storage when its secret flag changes, after every applied evaluation; referenced from PARAM#provisional-declarations ("as [migration](../runtime/secrets.md#migration) specifies"). A runtime behaviour on app data, unrelated to schema |
| GATE#body (note) | "A version that moved twice while a migration kept failing is still upgraded from the release the database was last migrated to." An app's own database migration, run by an app's gate |
| GATE#check (note) | "a database restored from a backup taken before a migration" (app database) |
| GRUN#preparation (note) | "a migration that fails part way keeps the selection stopped" (app migration as a gate run) |
| CTL#gate-runs (note) | "re-running a migration after restoring a database the gate's check cannot see" (app migration) |
| RT#resources-a-gate-holds (note) | "leaves a failed migration's selection stopped, and starts no release the database has not been migrated to" (app migration) |
| RCN#desired-state (note) | "the rest of the app goes on being maintained while a migration runs" (app migration) |
| PGDB#roles (note) | "grants it access in its own migrations" (an app's own Postgres migrations) |
| `docs/failure-modes.md` | "workloads that wait on a migration" (gate), "when a migration added `cancel_requested`" (daemon schema migration) |
| code: `db.rs`, `db/migrations/` | the daemon's own schema migrations, the subject of A9 |

In the specs, "migration" so far means either an app's database migration run through a gate (GATE, GRUN, CTL, RT, RCN, PGDB, all in notes) or the secret-storage move (SEC#migration, a heading and an anchor). The daemon's own schema migrations appear only in code and `docs/failure-modes.md`. A spec section headed `## Migration` would collide with the `#migration` anchor only within the same spec, but the word is already loaded in the reader's mind with the gate sense across the language and runtime specs.

Related vocabulary: "generation" (SEED, GEN) is the per-app versioned record, "version" is used for definition and package versions (`runtime::definition::version::running()` is the running Seedling's version, used to reconverge faults "when ... the runtime starts as another version" in `main.rs`), "backfill" is used in code and `.sql` comments for data fill-ins.

## 6. Rules that constrain a new scheme

### AGENTS.md (verbatim)

- "NEVER edit or delete an existing migration block in `crates/core/src/runtime/db.rs`. Once a migration has shipped, its schema_version row exists in real databases and that block will never run again. Editing it silently diverges the live schema from what the version number promises. Always add a new `version < N` block at the bottom." (The code no longer has `version < N` blocks; it has `Migration` entries in an array. `db.rs` repeats the rule in two comments, above the `SQL_V*` constants and above `migrate`.)
- "Prefer using small dependencies instead of reimplementing the wheel. Ask the user to pick a dependency if there is no obvious choice."
- "Unless explicitly excluded, everything available in the OI and the web UI should have a CLI command."
- "When adding or changing features, or when fixing bugs, first change the spec in `.workhorse/specs/`, then implement, then add tests whenever possible."
- "Specs in `.workhorse/specs/` must describe **what** the system requires, not **how** the code achieves it."
- "Never write documentation files or readmes unless specifically told to"; "Update docs and guides in docs/ when making changes."

Card A9 itself says the properties to keep are "embedded in the seedling binary/install" and "doesn't need manual intervention on upgrade", the problem to avoid is "colliding migrations on merges", and enforcing that migrations do not change is no longer wanted. The first AGENTS.md rule and the hash check are the two places that property is enforced today.

### `docs/failure-modes.md`

- §1 "'Could not determine' is not an answer": "Never let a failed query, an unreadable row, an unparseable value, or a skipped action become a definite result." The `MAX(version)` read's `.unwrap_or(0)` is this shape; it is saved today only because re-running from v2 fails later in the same transaction and rolls back.
- §2 "On failure, observable state is unchanged": "A handler that mutates memory and the database: commit durably *before* the change becomes observable, and make sure every early `return Err` leaves both untouched."
- §5 "Every retry needs a back-off and a way back": "No terminal give-up state without an expiry or an operator reset." A failing migration today retries through systemd every 5 seconds with nothing but a log line.
- §7 "Anything persisted for crash recovery answers four questions": "Who else writes this row? Which restart path reads it? What happens on every abort branch of that path? Which test severs in-memory state between the write and the read?" And "Never `INSERT OR REPLACE` a row another writer touches ... It was correct when written and became wrong when a migration added `cancel_requested`". Enforced by `etc/ci/check-insert-or-replace.sh`, which exempts migrations.
- AGENTS.md short form: "Never match a runtime identity by the shape of its name ... Use a prefix scan only to enumerate candidates, then match exactly against recorded identity." Bears on any scheme that identifies migrations by file name.

### Collisions as they stand on the remote today

Branches off `origin/main` (which ends at v101) that add a migration file:

| branch | file | content |
| --- | --- | --- |
| `workhorse/n11` | `v101.sql` | held Postgres databases |
| `workhorse/m10` | `v101.sql` | held Postgres databases (same text) |
| `workhorse/r9` | `v102.sql` | held Postgres databases, renumbered after main took v101 for published events |
| `workhorse/l11` | `v102.sql` | `mesh_settings` |

n11 and m10 collide with main's v101, and r9 and l11 collide with each other. Any host or developer database that ran one branch's v101 or v102 would, on main, either panic in `verify_migrations` (different content under the same number) or silently skip main's migration of that number (the `MAX(version)` comparison).

## Not established

- Whether any production host has ever been downgraded, or holds `schema_version` rows from a branch build.
- Whether any deployed database still has rows with `migrated_at = '(pre-hash-tracking)'` or duplicate `version` rows (the table has no uniqueness constraint).
- The exact ordering of the caddy and resolver startup opens against `main.rs:329`; they are reached later in startup from the system layer, but this was not traced call by call.
