# Round 1 — structure and dead weight

Survey of everything S9 changed against `origin/workhorse/r9`, excluding `.workhorse/`.
Lenses: structure (pass-through layers, state in two places, unread fields and params, defensive
handling of impossible states, module granularity) and dead weight (uncalled `pub` items, leftovers
from an earlier design, narrating comments, restated inference, duplicated doc text).

Line numbers are as the files stand on the branch now. Estimates are net product lines, honest
rather than flattering: several candidates are worth doing for the contract they fix, not the
lines they save, and those are marked.

Total: 12 candidates, about 76 net lines.

---

## R1 — The registration sequence is written twice

**Files** `crates/core/src/oi/handler/apps.rs:1550-1601` (`register_resolved`),
`crates/core/src/oi/handler/postgres.rs:333-417` (`create_cluster`).

`create_cluster` re-implements the whole of `register_resolved`'s registration: draw a seed, build
`AppSeed::Ready`, `evaluate`, then a transaction of `persist_app_fields(.., 0, false, false)` →
`store_app_seed` → `bump_register` → `persist_app_fields(.., generation, ..)`, then a
`DefinitionRun::new(..) / tracked.record(..)` block, then `insert_registered` and
`sync_fault_state`. The only differences are that the cluster's transaction also writes the
`postgres_clusters` row, the priority, the install record and the set-up gate; that its `installed`
flag is `true`; and that a script error is fatal rather than stored.

This is exactly the case AGENTS.md names: several call sites implementing one contract, with the
per-caller variation belonging after the handshake rather than inside it.

**What to do** Two extractions in `oi/handler/apps.rs`, both called by `create_cluster`:

- `persist_registration(db, &key, &bundle, &source, &cipher, &seed, installed) -> rusqlite::Result<u64>`
  for the four-statement core. The caller keeps providing its own transaction, so `register_resolved`
  keeps `unchecked_transaction` and `create_cluster` keeps `db.atomically`, and the cluster's extra
  statements stay in its own closure around the call.
- `record_definition_run(state, &key, &bundle, &app_seed, generation, &app, script_error)` for the
  breaker block, which is textually the same in both bar `error.as_ref()` / `None`.

**Net** about 18 lines (the breaker block is the bulk; the transaction core is near-neutral on lines
and is worth doing for the contract).

**Risk** Low on the breaker block — pure duplication, same arguments. Low-to-moderate on the
transaction core: the `installed` flag and the surrounding transaction kind must stay as each caller
has them, and the ordering within the four statements is load-bearing (the app row exists first so
the generation rows can key against it). Keep the comment explaining that ordering on the extracted
function.

**Pinned by** `oi/handler/postgres/tests.rs::a_created_cluster_is_listed_with_its_image_major_and_defaults`,
`::a_cluster_is_reloaded_as_a_cluster`, `::an_image_whose_major_cannot_be_determined_is_refused_and_leaves_nothing`
(nothing is left behind when the transaction never runs), and the existing `/apps/create` registration tests.

---

## R2 — `AppRegistry::is_operator_app` has no callers

**Files** `crates/core/src/runtime/apps.rs:595-598`.

Added for the config export, which ended up excluding clusters in SQL instead
(`runtime/backups/config.rs:236-241`). Nothing calls it.

**What to do** Delete.

**Net** 6 lines (4 plus the blank and doc line).

**Risk** None.

**Pinned by** Nothing — that is the finding.

---

## R3 — `AppRegistry::iter_all` has no callers

**Files** `crates/core/src/runtime/apps.rs:569-573`.

The runtime callers the plan moved to the `_all` variants all went to `all_names()`
(`metrics/apps.rs:58,213`, `system/reconcile.rs:997,1031,1035`, `system/reconcile/state.rs:673`).
`iter_all` was never taken up.

**What to do** Delete. Keep the doc on `iter()` that says a cluster's entry is not an operator
app's — that is the distinction readers need, and it survives on its own.

**Net** 6 lines.

**Risk** None. If a later card needs it, it is three lines to restore.

**Pinned by** Nothing.

---

## R4 — The stub's `one_shot_runs` recorder is never read

**Files** `crates/core/src/system/stub.rs:92-93, 149, 160-163, 636`.

`set_one_shot_output` is used (`oi/handler/postgres/tests.rs:35`); `one_shot_runs()` is not, so the
field, its initialiser and the `push` in `run_to_completion` are all dead. No test asserts anything
about the spec the image probe runs.

**What to do** Either delete the field, the accessor and the push, or — better, since the probe
container's hardening is a spec requirement (`PGCL#images`: no added capabilities, no network) —
keep them and add one test asserting `one_shot_runs()[0]` has `network == "none"`,
`extra_caps` empty and `writable_rootfs` false. Deleting is the dead-weight answer; adding the test
is the one that pays for the field.

**Net** 8 lines if deleted; about -6 if the test is added instead.

**Risk** None either way.

**Pinned by** Nothing today.

---

## R5 — `pub` wider than any caller

**Files** `crates/core/src/runtime/postgres/image.rs:112` (`major_of`),
`crates/core/src/runtime/postgres/definition.rs:16` (`SOCKET_MOUNT`),
`crates/core/src/runtime/postgres/probe.rs:27` (`connect`).

Each is used only inside its own module (`major_of` by `parse_probe` and an inline test,
`SOCKET_MOUNT` by `script`, `connect` by `reach`). `connect` reads as kept for the shell card, but
nothing on this branch calls it.

**What to do** Make all three private. They are inline-tested, so the tests are unaffected.

**Net** 0 lines; the gain is that a later reader can see the module's real surface, which is
`probe_spec` / `parse_probe` / `ImageFacts`, `script` / `bundle`, and `reach` / `Reach`.

**Risk** None.

**Pinned by** The inline tests in each module, which keep compiling.

---

## R6 — The cluster-key parse is written three times, once as a bare string

**Files** `crates/core/src/oi/handler/faults.rs:22-41` (`requested_app`),
`crates/core/src/system/journal.rs:146-155` (`app_or_cluster_key`),
`crates/core/src/runtime/backups/config.rs:236-241` (the SQL literal `'_postgres/'`).

The first two are the same function with different error handling. The third spells the prefix out
as a SQL string rather than using `POSTGRES_CLUSTER_KEY_PREFIX`, so the constant and the export can
drift apart silently.

**What to do** Put one function beside `PostgresClusterName` in `crates/protocol/src/names.rs`:
`pub fn app_or_cluster_key(raw: &str) -> Option<AppName>` (or `PostgresClusterName::from_key`,
with `app_or_cluster_key` built on it). `journal.rs` calls it directly; `faults.rs::requested_app`
calls it and supplies the two error messages, keeping its registry-first lookup and its distinct
"invalid cluster key" / "invalid app name" wording. In `config.rs`, build the statement with
`format!` from the constant rather than inlining the prefix — the query is already a runtime
argument to `rows()`.

**Net** about 8 lines, plus one class of drift removed.

**Risk** Low. The error messages must stay as they are — `faults.rs` distinguishes a malformed
cluster key from a malformed app name, and the two wordings are reached from different branches.
Do not fold `requested_app`'s registry-first branch into the shared function: it answers a different
question (what is recorded) from the parse (what is well formed).

**Pinned by** `system/journal.rs::owner_tests::values_naming_no_app_or_component_own_nothing`
(which covers `_postgres/main` and `_postgres/../etc`),
`oi/handler/postgres/tests.rs::faults_and_restarts_take_a_clusters_key`,
`runtime/backups/config/tests.rs::a_postgres_cluster_is_not_exported_as_an_app`.

---

## R7 — `with_postgres_sockets` is a builder with one argument, written out three times

**Files** `crates/core/src/system.rs:728-729, 771-772, 815-816`,
`crates/core/src/system/volume_store.rs:175-180`.

All three call sites are the non-host stores (stub, unavailable, test), and all three pass the same
`data_dir.join("postgres-run")`. The literal appears three times.

**What to do** Keep the builder but give it the data directory rather than the joined path, so the
`"postgres-run"` component lives once in `volume_store.rs` next to `SOCKET_ROOT` — or add
`VolumeStore::new_under_data_dir(data_dir, storage)` that does both steps and have the three sites
call it.

**Net** about 4 lines, and one repeated magic string.

**Risk** None. The host path (`SOCKET_ROOT`) must stay the default for `VolumeStore::new`, since
that is what the daemon gets.

**Pinned by** `oi/handler/postgres/tests.rs::a_cluster_runs_its_workloads_under_its_key_with_its_data_and_socket_bound`,
which asserts the socket directory exists under the test store.

---

## R8 — `runtime/postgres/` is seven files for 400 product lines

**Files** `crates/core/src/runtime/postgres.rs` (14 lines, module declarations and the module doc),
`postgres/paths.rs` (27), `postgres/state.rs` (62 product lines),
and `postgres/probe.rs`, `clusters.rs`, `definition.rs`, `image.rs`.

`paths.rs` holds four constants and one three-line function; `state.rs` holds `ClusterState`,
`Observation` and `state_of`, which exist only to interpret a `Reach` from `probe.rs` alongside an
`AppPhase`. Changing what a cluster's socket directory is, or what makes it `running`, currently
touches a file that holds nothing else.

**What to do** Move `paths.rs`'s contents into `postgres.rs` (the module file is otherwise just
`mod` lines, and the paths are the module's vocabulary), and merge `state.rs` into `probe.rs` under
its existing "what can be observed of a cluster" subject. That leaves `postgres.rs` plus `clusters`,
`definition`, `image`, `probe` — one file per thing a reader looks for.

**Net** about 12 lines (module docs, `use` lines at four import sites, two `#[cfg(test)] mod tests`
scaffolds becoming one).

**Risk** None to behaviour; it is import churn across `oi/handler/postgres.rs`,
`system/actuator.rs` and `system/volume_store.rs`. Worth doing in its own commit so a reviewer sees
it is a move.

**Pinned by** The inline tests move with the code; nothing else changes.

---

## R9 — `restart_cluster` binds its result, then re-binds it

**Files** `crates/core/src/oi/handler/postgres.rs:539-567`.

```rust
let record = {
    ...
    (record, before)
};
let (record, before) = record;
```

The block's value is bound to a name that is not what it holds, then immediately destructured.

**What to do** `let (record, before) = { ... };`.

**Net** 2 lines.

**Risk** None — the point of the block is to drop the cluster lock before the wait loop, and that is
unchanged.

**Pinned by** `oi/handler/postgres/tests.rs::deleting_or_restarting_an_unknown_cluster_is_not_found`
(the only restart coverage; the wait loop itself is not tested).

---

## R10 — The socket directory is spelled out at four call sites

**Files** `crates/core/src/oi/handler/postgres.rs:110-112, 212, 239, 523-525`.

`state.driver.volume_store.postgres_socket_dir(&record.name)` appears in `observe`, `started_at`,
`prepare_storage` and `remove_socket_dir`, twice broken across three lines by formatting.

**What to do** One `fn socket_dir(state: &OiState, name: &PostgresClusterName) -> PathBuf` at the
top of the module.

**Net** about 4 lines.

**Risk** None.

**Pinned by** `::a_cluster_runs_its_workloads_under_its_key_with_its_data_and_socket_bound`.

---

## R11 — The CLI builds optional parameters two different ways

**Files** `crates/ctl/src/postgres.rs:101-111` (create, a loop over four tuples),
`:119-125` (update, two `if let`s).

Two shapes for one job, in adjacent arms.

**What to do** One helper — `fn params(name: &str, opts: [(&str, Option<Value>); N]) -> Value` — used
by both arms.

**Net** about 8 lines.

**Risk** None. The wire shape must stay: a parameter the operator did not give is absent, not
`null`, because both handlers use `deny_unknown_fields` with `Option` defaults and
`/postgres/clusters/update` refuses a request that changes nothing.

**Pinned by** Nothing automated — `ctl` has no tests over these arms. The handler tests
(`an_update_changes_priority_and_weight_and_announces_them`,
`an_update_refuses_a_weight_of_zero_and_an_unknown_cluster`) pin the server side of the contract,
so check the built JSON by hand against them.

---

## R12 — Comments that narrate or misdescribe

**Files**

- `crates/protocol/src/events.rs:445-446`: "Each member the change set, keyed as the request names
  it" — a word is missing ("member of the change set").
- `crates/core/src/oi/handler/postgres.rs:36-38`: `RESTART_WAIT` is documented as "how long a restart
  is waited on before the request is answered without it", but the code returns an `internal` error
  at the deadline rather than answering. Say that.
- `crates/core/src/system/volume_store.rs:69-71 / 190-191`: `VolumeStorage::give_to` and
  `VolumeStore::give_to` carry near-identical doc text. Keep the full wording on the trait and let
  the wrapper be bare, as the neighbouring wrappers are.
- `crates/core/src/oi/handler/postgres.rs:627`: "Stop the cluster: its app's teardown stops its
  instances" restates the two lines under it.

**What to do** Fix the two wrong ones, drop the two redundant ones.

**Net** 0 lines (3 removed, 3 reworded).

**Risk** None.

---

# Considered and not proposed

- **`EventSender` / `EventSenderWithActor` pass-through pairs** (`crates/protocol/src/events.rs:1199-1259`
  and `:1980-2017`, about 68 lines for four events). This is a pass-through layer by the letter of
  the lens, but it is the file's pattern for every event there is. Collapsing four of a hundred
  would make the file less uniform, not more; collapsing all of them is a separate card.

- **`AppKind::PostgresCluster(PostgresClusterName)`'s payload** (`runtime/apps.rs:284-291`). No
  production code reads the name out of the variant — only
  `oi/handler/postgres/tests.rs:342-345` does — so the variant could be a unit and `load_from_db`
  could carry a `HashSet` instead of a `HashMap` (about 4 lines). Not proposed: the mapping and
  backup cards need the cluster's name from an entry, and the kind is where it belongs.

- **`ClusterRecord::created_at`** (`runtime/postgres/clusters.rs:17`). Written at creation, read back
  by `from_row`, surfaced nowhere; dropping it from the struct, `COLUMNS` and three test builders
  saves about 8 lines while leaving the column (which the export's column test already covers).
  Not proposed: it is a plain record field that the catalog and backup cards are likely to report,
  and the column has to keep being written regardless.

- **The two `MIN_MAJOR` checks in `create_cluster`** (`oi/handler/postgres.rs:255-261` and `:306-311`).
  They look like one check done twice, but the first refuses `major: 17` before pulling an image and
  gives a different message. Both are reachable and both messages are observable.

- **`observe`'s gate duplicating `state_of`'s precedence** (`oi/handler/postgres.rs:108-112` against
  `runtime/postgres/state.rs:44-62`). `observe` probes only when the phase is `Installed` and the
  crash-loop answer is a definite `false`; `state_of` then re-reads both. Collapsing them would
  either probe a cluster that is being torn down or fold "not tried" into "failed to observe", and
  `reach: None` meaning "not tried" is exactly the distinction AGENTS.md says to keep.

- **`started_at` probing rather than reusing `observe`** (`oi/handler/postgres.rs:522-529`). It looks
  like a third probe path, but routing it through `observe` would add a faults query to each of the
  up-to-600 polls in the restart wait. Leave it.

- **`VolumeStore::hold` and `hold_as`** (`system/volume_store.rs:367-389`). `hold` is `hold_as` with
  the volume name defaulted; making it delegate saves one line and costs a reader the symmetry of
  the two doc comments.

- **`VolumeStore::give_to`** (`system/volume_store.rs:191-194`) is a one-line pass-through to
  `self.storage`, but `storage` is private, so the wrapper is the access.
