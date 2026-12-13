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

- A lock per cluster, from `OiState::postgres_cluster_lock`, is held across every change to that cluster; the mapping card's map, remap and adoption take the same cluster's lock, which keeps "no mapping names it" and the delete one step. It is per cluster rather than host-wide because the delete holds it while waiting up to five minutes for the containers to stop, and no other cluster waits on that. A name's lock is kept once made, so whoever waits on it meets whoever holds it.
- Nothing that waits on a cluster runs under its lock: not the create's image pull or probe, not the restart's confirmation.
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

Candidate ids: A = altitude, D = duplication, U = reuse, S = structure (the two reports that both number R1 to R12 are U and S here). Estimates are net lines, checked against the code.

#### Decisions

| Candidate | Decision | Reason | Est. |
| --- | --- | --- | --- |
| A1 shared `NewRegistration` core with two closures | Leave | Changes the app path's transaction kind, the cluster's write order and how its installed flag is written; a generic two-closure commit is harder to read than either caller. D-3 and U3 take the duplication without that. | 0 |
| D-3 / U2 / S1b first breaker run recorded twice | Do | Same block bar the error argument, which becomes a parameter. | -20 |
| U3 / S1a four-statement registration persist | Do | One contract in two places, row order load-bearing; each caller keeps its own transaction and passes `installed`. | -3 |
| A4a / U1 `block` is `definition::block_on` | Do | Identical body, already `pub(crate)` and imported that way by `canopy.rs`. | -4 |
| D-2 hoist `block_on` to `handler.rs`, convert `volumes.rs` | Leave | `volumes.rs` is outside the card's diff. | 0 |
| A2 one decision for a cluster's state | Do | `observe`'s probe guard is a dispatch ahead of `state_of`'s decision; passing the probe as a closure removes `Observation`, the "not tried" case and list's second match. | -12 |
| D-5 accessors on `Reach` | Leave | A2 removes one of its two sites. | 0 |
| D-6 / S10 / A4c `socket_dir` or `reach` helper | Leave | Two of four sites shorten by two lines each and the helper costs four. | 0 |
| D-4 `phase_of` | Do | Three spellings of one registry read. | -4 |
| A4b `existing` split into `find` | Leave | The two internal messages differ; keeping both texts gives the saving back. | 0 |
| A4d / S9 restart's tuple bound twice | Do | Reads as a mistake. | -1 |
| U4 `name: PostgresClusterName` in params | Leave | Changes the refusal's message text. | 0 |
| U5 `crash_looping` through `list_active_faults_in_scope` | Leave in round 1, taken later | Judged a behaviour change at the time, because an unreadable fault row of another kind would no longer make the state `unknown`. Taken when Review Hero raised the listing's one query per cluster: the read answers whether the cluster holds a crash-loop fault, and a row of an unrelated kind that cannot be read says nothing about that, while a crash-loop row that cannot be read still makes the state `unknown`. | 0 |
| U8 shared `requirements_invalid` | Leave | Three lines, and it edits `definition.rs` and `metrics.rs` outside the diff. | 0 |
| A3a / S8 fold `paths.rs`; merge `state.rs` into `probe.rs` | Leave | About two lines for import churn in five files; connecting and deciding the reported state change for different reasons, and later cards reuse `connect` alone. | 0 |
| A3b `Undetermined` to `String` | Do | A newtype whose only use is `Display` into one message; `Result` already keeps failure apart. Text unchanged. | -9 |
| A3c template placeholders substituted once | Do with tests first | Output is byte-identical for every image reference that can be pulled; the bundle hash depends on it, so pin the text first. | -3 |
| A3d / D-7a shared `ClusterRecord` test fixture | Do | Same eleven lines in two inline test modules. | -9 |
| D-7b `TEST_BASE_IMAGE` const across four files | Leave | Couples unrelated test files over a literal. | 0 |
| A3e / S5 `major_of`, `SOCKET_MOUNT`, `connect` private | Do | No outside user; shows each module's real surface. | 0 |
| D-10 insert reuses `COLUMNS` | Do | Ties the third column list to the other two; statement text is identical. | -1 |
| D-12 `Default` for `ContainerSpec` | Leave | New fields would take silent defaults at security-relevant sites. | 0 |
| A5 / U7 / S2 / S3 `iter_all`, `is_operator_app` | Do | No caller. | -10 |
| A5 / U7 / S4 stub `one_shot_runs` recorder | Do (delete) | Never read. A probe-hardening test can call `probe_spec` directly and needs no recorder. | -8 |
| A7 / D-1 / S6a one parse for "app name or cluster key" | Do with tests first | Same parse twice outside the crate that owns the key; `faults.rs` keeps both message texts, which no test asserts today. | -8 |
| U12 / S6b SQL literal `'_postgres/'` from the const | Do | Closes a drift path; emitted SQL identical. | 0 |
| U6 podman `run_to_completion` copies `exec_command` | Do | Identical after argv construction; both spawn-failure prefixes kept. | -16 |
| A6a CLI sends one `json!` with nulls | Leave | Changes the request body. | 0 |
| D-9 / U10 / S11 one optional-param helper in the CLI module | Do | Two idioms for one job in adjacent arms; absent stays absent. Local to the file, not `main.rs`. | -4 |
| A6b `confirmed` helper for restart and delete | Leave | Six parameters to replace two nine-line arms; no net saving. | 0 |
| U9 hoist `refuse` to `main.rs` | Leave | Signatures differ; edits `canopy.rs` call sites for two lines. | 0 |
| A8a / U11 local event finder in the handler tests | Do | Same five lines three times. | -8 |
| D-8 event finder in `test_support.rs` | Leave | Its other users are outside the card; the local form is smaller. | 0 |
| A8b `refused` helper | Leave | Saves a line a site and moves the failing assertion away from the test. | 0 |
| D-11 merge the two probe-refusal tests | Leave | Two rules citing two spec sections; the test names say which broke. | 0 |
| S7 `with_postgres_sockets` taking the data directory | Leave | No net saving; three adjacent constructors in one file. | 0 |
| S12 comments | Do | `RESTART_WAIT`'s doc contradicts the code and spec; one missing word; two restatements. | -2 |

19 Do (2 with tests first), 18 Leave. About 122 lines net.

#### Packages

No two share a file. Entries are in order of saving against risk.

**P1 Handler** — `oi/handler/postgres.rs`, `oi/handler/apps.rs`, `runtime/postgres/state.rs`. About -46.

1. A4a: drop `block`, use `super::definition::block_on`. -4. Pinned by every handler test.
2. A4d and S12 (handler part): `let (record, before) = { … };`; reword `RESTART_WAIT`'s doc to say the request is answered with `internal` at the deadline; drop the "Stop the cluster" line in delete. -2. Compile only.
3. D-3: `pub(crate) fn record_initial_run(state, key, bundle, app_seed, generation, declared, error)` in `apps.rs`, called by `register_resolved` (its script error) and `create_cluster` (`None`). `Standing::Clear` stays inside. -20. Pinned by the `/apps/create` registration tests, `removing_an_app_discards_its_breakers`, the breaker tests; the cluster call is checked by reading (a fresh key leaves nothing to assert).
4. A2: `state::observe(phase, crash_looping, reach: impl FnOnce() -> Reach) -> Observed { state, version }` replaces `Observation` and `state_of`; the handler's `observe` gathers phase and fault state and passes the probe; list reads `observed.version`; the restart timeout reads `.state`. The crash-loop read still runs whatever the phase. -12. Pinned by the five `state.rs` tests reshaped to closures (same cases, minus the unrepresentable "not tried"; add that the closure is not called when stopped or failed) and the `state == "starting"`, `version == null` assertions.
6. D-4: `fn phase_of(state, key) -> Option<Arc<Mutex<AppPhase>>>` for `observe`, restart and delete; delete keeps its `ok_or_else` text. -4. Pinned by `a_cluster_runs_its_workloads_…`, `a_deleted_cluster_is_gone_…`, `deleting_or_restarting_an_unknown_cluster_is_not_found`.
7. U3: `pub(crate) fn persist_registration(db, cipher, key, bundle, source, seed, installed) -> rusqlite::Result<u64>` in `apps.rs`, opening no transaction, carrying the "app row first" comment. `register_resolved` keeps `unchecked_transaction` and passes `false`; `create_cluster` keeps `atomically`, its insert before and its three writes after, and passes `true`. -3. Pinned by the registration and reload tests, `a_cluster_is_reloaded_as_a_cluster`, `a_postgres_cluster_is_not_exported_as_an_app`.

**P2 Cluster runtime** — `runtime/postgres/{image,clusters,definition,probe}.rs`. About -22.

1. A3b: `parse_probe -> Result<ImageFacts, String>`; delete `Undetermined` and its `Display`. -9. Pinned by the `image.rs` tests and the two probe-refusal handler tests.
2. A3d: `#[cfg(test)] impl ClusterRecord { pub(crate) fn for_tests(name: &str) -> Self }` in `clusters.rs`; both inline test modules use it. -9.
3. D-10: `format!("INSERT INTO postgres_clusters ({COLUMNS}) VALUES (…) ON CONFLICT(name) DO NOTHING")`. -1. Pinned by the `clusters.rs` tests and `a_snapshot_reads_every_column_of_the_tables_it_reads`.
4. A3e: `major_of`, `SOCKET_MOUNT`, `probe::connect` lose `pub`. 0.
5. A3c, tests first: add a test pinning `script(&record)`'s full text for the fixture record, then substitute `@ENTRY@` into the template, the constants once, the record's values last. -3.

**P3 Registry and stub** — `runtime/apps.rs`, `system/stub.rs`. About -18.

1. Delete `AppRegistry::iter_all` and `is_operator_app`. -10.
2. Delete the stub's `one_shot_runs` field, initialiser, accessor and push; keep `set_one_shot_output`. -8.

**P4 Cluster key** — `protocol/src/names.rs`, `oi/handler/faults.rs`, `system/journal.rs`, `runtime/backups/config.rs`. About -8.

1. Tests first: in the handler tests for faults, assert the two refusal messages (`invalid cluster key "_postgres/../etc": …`, `invalid app name "Bad": …`) in full.
2. `AppName::from_app_or_cluster_key(raw) -> Result<AppName, InvalidName>` beside the prefix, returning the cluster name's own error on that branch. `journal.rs` drops `app_or_cluster_key` for `.ok()`; `requested_app` keeps its registry-first lookup and picks the message's noun by the prefix. -8. Pinned by step 1, `values_naming_no_app_or_component_own_nothing`, `faults_and_restarts_take_a_clusters_key`, the `names.rs` key tests.
3. U12: build the export's statement from `POSTGRES_CLUSTER_KEY_PREFIX`. 0. Pinned by `a_postgres_cluster_is_not_exported_as_an_app`.

**P5 Podman** — `crates/linux/src/podman.rs`. -16.

1. U6: `async fn podman_output(args, what: &str) -> Result<ExecOutput, BoxError>` holding the spawn, the `podman {what} spawn failed` wrap, the `128 + signal` fallback and its comment. `exec_command` passes `exec_argv(..)` and `"exec"`, `run_to_completion` passes `podman_args(&spec)` less its program name and `"run"`. No test covers either path; keep it mechanical and confirm `podman_args`' first element is `podman`.

**P6 CLI** — `crates/ctl/src/postgres.rs`. -4.

1. D-9: a local `fn set(params: &mut Value, key: &str, value: Option<impl Serialize>)` that writes nothing for `None`; create and update become runs of calls. No automated test; compare the built JSON by hand against the handler's update tests.

**P7 Handler tests** — `oi/handler/postgres/tests.rs`. -8.

1. A8a: local `fn announced(events, pick: fn(&OiEvent) -> bool, what: &str) -> Value`, the `expect` text passed per call.

**P8 Comments** — `protocol/src/events.rs`, `system/volume_store.rs`. -2.

1. S12: "Each member of the change set"; drop the wrapper `VolumeStore::give_to`'s doc that repeats the trait's.

#### Bugs

None of the candidates is a bug. One suspected, found while checking A4 and not covered by a test: `restart_cluster` takes `before` as `None` when the cluster does not answer at the time of the request, so the first poll that finds the old server answering satisfies `before != Some(now)` and the request answers `restarted: true` before the container has been replaced.

Coverage gap, not a bug: nothing asserts the image probe's container is on no network with no added capabilities (`PGCL#images`).

#### Round 1 result

19 entries done as 18 commits, 3 reverted during the work (U3 registration persist, D-10 insert columns, A8a test event finder): each came out larger than what it replaced, so the estimates were wrong rather than the work. D-3 (the shared first breaker run) saved 4 rather than 20, because the shared function costs about 40 lines of signature and call.

Measured against `origin/workhorse/r9`, `.workhorse/` and `Cargo.lock` excluded:

- Prod: +2297 / -77 → +2280 / -131, so 2220 → 2149 net (-71).
- Tests: +385 / -2 → +410 / -2, so 383 → 408 net (+25), being two guard tests (the definition's script text, the two faults refusal messages) less the fixture and probe-message savings.
- Overall net -46.

The adversarial review found no behaviour change in any production path, three suggestions and four nits. Fixed: the delete path's comment restored, a state test renamed to what it now asserts, and a note on the template's substitution order. Left: the podman PTY path taking its program name from argv[0] while the two other sites use a literal (outside the card's diff), and the faults noun chosen by a second prefix check (the text is pinned by a test).

Lesson for round 2: an extraction only pays when the shared body is long against its signature. Count the signature and both call sites before proposing one.

### Round 2

Three fresh surveys (altitude; duplication and reuse; structure and dead weight) over the code as round 1 left it. All three put the branch at or near its natural size: 15 candidates between them, worth about 50 lines of 2,150, with no area showing a design-level gap. The altitude survey put a from-scratch implementation about 35 lines smaller.

Done, as nine commits: the cluster's registry entry is now written through the borrow `insert_registered` returns, rather than patched through a `get_mut` branch that could not be `None` and would have left a cluster registered as an operator app if it ever were; `set_budget_weight` and `delete` return `()` rather than a bool nobody read; one tuple-valued match in the cluster-state decision; imports in place of full paths in the handler; two paths bound before the actuator's loop; unused derives dropped; an `ExecOutput::ok` constructor at four sites; and `Reach::Failed`'s message, which nothing read, is now logged at debug where the state is decided.

Left: `name_component` returning `String` (it would allocate on a naming path the runtime walks per unit), dropping `#[serde(default)]` from the optional params (a member becoming required is not worth six lines), lifting the image work out of create (costs lines), and `VolumeStore::hold` delegating to `hold_as` (a tie). One entry was reverted during the work: deciding cluster-or-app once in `requested_app` costs two lines rather than saving one, since neither arm fits on a line.

Refactor net under `crates/`: +64 / -103, so 39 lines fewer.

The branch's totals moved the other way over the same stretch, because Review Hero's round landed in between: prod 2149 → 2221 net and tests 408 → 479 net. That is ten issues fixed, two of them critical (clusters' containers swept at every daemon start; a restart answered before the container was replaced), each with the test that pins it. Fix work, not refactor work.

#### Round 2 proof and close

The adversarial review of round 2's commits found no behaviour change in any production path: it checked the state decision arm by arm (including which arms reach for the probe), both `insert_registered` call sites' lock scopes, the side-effect order in create, update and delete, and every `ExecOutput` field. Four suggestions, three acted on:

- `delete` and `set_budget_weight` had lost the row count that said whether anything was written, so a delete could answer `deleted` for a record that was not there. The weakness predates the refactor, since both callers already discarded the bool. Both statements now refuse a write that changes no row, and the caller's existing error path surfaces it.
- The failed-probe log moved from the pure state decision, which has no cluster name and whose unit tests then logged, to the handler's probe closure, which has both.
- The runtime registry and the apps handler were both reachable as `apps::` in the handler, 43 lines apart in create. Each call now says where it comes from.

Totals against `origin/workhorse/r9`, `.workhorse/` and `Cargo.lock` excluded: prod 2,220 → 2,256 net, tests 383 → 479 net. The refactor took about 110 lines out across the two rounds; Review Hero's round and the portable-core break put about 145 prod lines and 96 test lines back, as ten issues fixed with the tests that pin them.

The loop stops here: round 2's three surveys each judged the branch at or near its natural size, which is a clean survey at this rigour.

### Review Hero round 2

Eight suggestions, seven taken. The one of substance was mine: confirming a restart by the server's start time, with the first answering server as the baseline, meant a cluster that was not answering when the restart was asked for could never be confirmed. Its replacement became the baseline, no later start time arrived, and the request always timed out after five minutes though the restart had worked, which is to say restarting a cluster that is down never succeeded. A restart is now answered once a container carrying the generation the request recorded, or a later one, runs the deployment and its server answers. Only a container made since the bump can carry that generation, so no baseline is needed, and the containers read are those carrying the identity recorded for the deployment's instance.

Also taken: the cluster lock is per cluster (above); the restart's baseline probe is gone, so nothing that waits on a cluster runs under its lock; the listing probes concurrently, behind one decision function that `observe` is itself defined in terms of, so the filter and the decision cannot disagree; `by_key` strips the prefix to a candidate name and matches that exactly against the name index; the definition owns its deployment's name, which the handler now reads from it; and the probe container's isolation is pinned by a test.

Skipped: reading crash-loop faults in SQL. The ledger had recorded the opposite decision, and the ledger was what needed correcting (see round 1's U5).

### Review Hero round 3

Nine findings, one critical. Fixed: a cluster's socket directory sits where a host restart clears it and was made only at creation, so after a reboot the container runtime made it root-owned and the cluster crash-looped; every pod start now brings it into being as the cluster's own. Also fixed: the socket root defaults under the store's data directory, the image reference is filled into the definition last, an image's own output is cut down before going into a refusal, the probe no longer asks for a start time nothing reads, and every CLI cluster command validates the name.

Not fixed here:
- The superuser's trust over the socket rests on a uid the base image chooses, and a host account sharing it (the Debian image's 999 is a realistic case) gets superuser. Filed on R9, since how the superuser authenticates is R9's spec area.
- The built-in template is recorded as pushed by the operator who created the cluster. Putting it right is a new definition-source kind in DEFN; filed on R9, which decides whether it is a card of its own.
- Skipped as mistaken: that long waits pin a runtime worker. Dispatch runs under `block_in_place`, which starts a replacement worker.

A socket-directory requirement was drafted into PGCL during the fix and reverted, since PGCL is R9's; the wording is filed on R9.

### Review Hero round 4

Eight suggestions, all fixed:

- The image probe runs as 65534:65534 rather than the image's default user, refuses a postgres user or group of 0, and does not read a version carrying anything but printable ASCII.
- A restart's wait re-checks its cluster each pass: a deleted cluster answers `not_found`. One still uninstalling keeps the wait going, because a deletion that gives up starts it again on the restart's generation.
- The wait backs off from 500 ms to a 4 s cap. No reconcile-completion signal exists to wait on, since `tick_notify` only wakes the reconciler.
- Create bounds the pull at ten minutes and the probe at sixty seconds. The podman subprocess kills on drop, and a timed-out probe's container is force-removed by name.
- Storage a cut-off create left at a cluster's own data path, with no record, is held under the key and a fresh volume made. The path is the cluster's alone, since no app or site volume name begins with `_`.
- The per-cluster lock map drops entries nobody holds a clone of.
