# Refactor round 1: altitude

Scope: `git diff origin/workhorse/r9...HEAD -- . ':!.workhorse'`.
Line counts are product lines unless marked as tests.
Savings are net: new shared code is counted against what it replaces.

## Size by area, as written against a from-scratch estimate

| Area | Now | From scratch | Gap |
| --- | --- | --- | --- |
| OI handler `oi/handler/postgres.rs` | 703 | ~590 | ~110 |
| - preamble and helpers (1-84) | 84 | ~70 | |
| - list (89-177) | 89 | ~75 | |
| - create (183-447) | 265 | ~195 | |
| - update (453-509) | 57 | ~55 | |
| - restart (515-585) | 71 | ~66 | |
| - delete (591-700) | 110 | ~108 | |
| `runtime/postgres/*` (product, without tests) | ~470 | ~435 | ~35 |
| Events (`protocol/events.rs`) | 145 | 145 | 0 |
| CLI (`ctl/postgres.rs`) | 163 | ~140 | ~23 |
| Registry, naming, system edits | ~330 | ~305 | ~25 |
| Handler tests | 349 | ~335 | ~14 |

The handler's create flow is the only place with a large gap.
Everything else is within 10-15% of its natural size, and the candidates there are small tidy-ups.

## Candidates

### A1. Share the registration core between `register_resolved` and `create_cluster`

Files: `crates/core/src/oi/handler/apps.rs` (1503-1615), `crates/core/src/oi/handler/postgres.rs` (332-439).

`create_cluster` re-types the body of `register_resolved` step for step: draw the seed, evaluate against an empty parameter map, persist the generation-0 row, store the seed, `bump_register`, persist the row again, record the breaker's `DefinitionRun`, `insert_registered`, `sync_fault_state`.
The cluster adds four writes inside the transaction (cluster row, priority, install sequence, set-up mark) and three field assignments on the entry.
The copy was made because `register_resolved` also checks installability, syncs action schedules, emits `app_registered` and returns the handler's JSON.

Sketch, in `apps.rs`:

```rust
/// A definition evaluated for a key that is not yet registered.
pub(crate) struct NewRegistration {
    bundle: Arc<Bundle>,
    source: Source,
    seed: Seed,
    app_seed: AppSeed,
    app: EvaluatedApp,                // whatever `evaluate` returns
    pub script_error: Option<ScriptError>,
}

/// Draw the seed and evaluate. Nothing is written.
pub(crate) fn evaluate_new(state, key: &AppName, bundle, source) -> Result<NewRegistration, OiError>;

impl NewRegistration {
    /// Commit the registration rows and `with` in one atomic step, then record
    /// the breaker run, insert the entry (after `finish` has set its fields)
    /// and sync its faults.
    pub(crate) fn commit<T: Send + 'static>(
        self,
        state: &OiState,
        key: &AppName,
        with: impl FnOnce(&Db, &AppName, u64) -> rusqlite::Result<T> + Send + 'static,
        finish: impl FnOnce(&mut AppEntry, &T),
    ) -> rusqlite::Result<(u64, T)>;
}
```

`register_resolved` becomes: `check_installable`, `evaluate_new`, `commit(|_, _, _| Ok(()), |_, _| {})`, schedules, log, event (about 20 lines in place of 110).
`create_cluster` becomes: `evaluate_new`, refuse on `script_error`, `prepare_storage`, then

```rust
let committed = registration.commit(state, &key,
    move |db, key, _generation| {
        if !clusters::insert(db, &record)? { return Err(StatementChangedRows(0)); }
        crate::runtime::apps::write_phase(db, key, &AppPhase::Installed)?;
        priority::save_app_priority(db, key, priority)?;
        let seq = AppRegistry::record_install_completed(db, key)?;
        gates::store::mark_set_up(db, key)?;
        Ok(seq)
    },
    |entry, seq| { entry.kind = ...; *entry.phase.lock() = Installed; entry.install_seq = Some(*seq); });
```

with `discard_storage` on `Err` as now.
That replaces lines 332-439 (108 lines) with about 35, and removes the `(record_owned, key_owned, bundle_owned, source_owned, cipher)` clone tuple.

Net saving: about 55 lines (cluster -73, `apps.rs` -90, shared code +108 including docs).

Risk: medium.
It edits the app registration path, which is not otherwise in this card's scope.
Points to hold fixed: `register_resolved` opens a transaction and the cluster uses `db.atomically` (a savepoint); pick `atomically` for both, which commits on return when no transaction is open.
The cluster currently writes its row with `installed = true` through `persist_app_fields`; `write_phase` after the shared writes leaves the same row.
The entry must receive its kind, phase and install sequence under the same write lock as the insert, which `finish` keeps.
The cluster insert moves from first to after the registration rows inside the same atomic step; a duplicate name still rolls everything back, and the handler has already checked under the cluster lock.

Pinned by: `oi/handler/apps` tests (registration, persistence, failed persist leaves nothing), `postgres/tests.rs` `a_created_cluster_is_listed_…`, `a_cluster_runs_its_workloads_under_its_key_…`, `a_cluster_is_reloaded_as_a_cluster`, `no_two_clusters_share_a_name`, `an_image_whose_major_cannot_be_determined_…leaves_nothing`, and `backups/config/tests.rs` `a_postgres_cluster_is_not_exported_as_an_app`.
Not pinned: a commit failure after `prepare_storage` discarding the storage (no test severs the database there).

### A2. One decision for a cluster's state, instead of `observe` deciding what `state_of` then re-decides

Files: `runtime/postgres/state.rs` (28-61), `oi/handler/postgres.rs` (99-118, 145-149, 577).

The rule "connect only when installed and not crash-looping" is written twice: as the `.then(..)` guard in the handler's `observe`, and as the match order plus the `None => Unknown` arm in `state_of`.
`Observation` exists to carry three values between the two, and list then matches on `reach` again to pull out the version.

Sketch, in `state.rs`:

```rust
pub struct Observed { pub state: ClusterState, pub version: Option<String> }

/// `reach` is called only where the phase and faults leave the answer to it.
pub fn observe(
    phase: Option<AppPhase>,
    crash_looping: Result<bool, String>,
    reach: impl FnOnce() -> Reach,
) -> Observed
```

The handler's `observe` shrinks to gathering phase and fault state and passing `|| block_on(probe::reach(..))`.
The `Observation` struct, the guard, the `reach: None` case and list's version match all go.
The unit tests keep their five cases, passing closures (and can assert the closure is not called for the stopped and failed cases, which nothing asserts now).

Net saving: about 15 lines.
Risk: low; the same inputs give the same state.
A crash-looping cluster is not probed today and still would not be.
Pinned by: the five `state.rs` tests (reshaped, same cases), `postgres/tests.rs` assertions on `state == "starting"` and `version == null`.

### A3. Module tree: fold `paths.rs`, merge `probe.rs` with `state.rs`, drop `Undetermined`, one test fixture

Files: `runtime/postgres/{paths,probe,state,image,definition,clusters}.rs`, `runtime/postgres.rs`.

- `paths.rs` (27 lines) holds four unrelated items with no module doc.
  `DATA_VOLUME`, `SOCKET_VOLUME` and `PORT` are facts of the built-in definition and belong beside `DATA_MOUNT` and `SOCKET_MOUNT` in `definition.rs`.
  `data_volume(name)` belongs on `ClusterRecord`/`clusters.rs`.
  `SOCKET_ROOT` has one user, `VolumeStore::new`, and can live there.
- `probe.rs` (71 product lines) and `state.rs` (62) are one job, observing a cluster: `state.rs` imports `Reach` and nothing else uses it apart from the handler.
  One `observe.rs` with `Reach`, `connect`, `reach`, `ClusterState` and A2's `observe`.
- `image::Undetermined` is a `String` newtype with a hand-written `Display`, formatted into an error message at its single call site.
  `Result<ImageFacts, String>` says the same; failure stays distinct from any answer.
- `definition::script` replaces `@DATA_MOUNT@`, `@SOCKET_MOUNT@` and `@PORT@` twice, once in the entry and once in the template.
  Substitute `@ENTRY@` (quoted) into the template first, then the constants once, then the record's values.
  Doing the record's values last also stops a placeholder-shaped base image being rewritten, which is the only observable difference and applies to no image that can be pulled.
- `clusters.rs` and `definition.rs` tests each carry the same 11-line `record()` fixture; one `#[cfg(test)] ClusterRecord::for_tests(name)`.
- `image::major_of` and `definition::SOCKET_MOUNT` are `pub` with no outside user; make them private (no line change).

`clusters.rs`, `definition.rs` and `image.rs` are otherwise at their natural size and are right as separate files: a store, a template and a parser.

Net saving: about 30 lines (paths fold 6, probe/state merge 6, `Undetermined` 9, template 3, fixture 9), and two fewer files.
Risk: low.
Pinned by: `definition.rs` tests (evaluation, quoting), `image.rs` tests, `probe.rs` `no_socket_is_not_accepting`, `identity.rs` `a_cluster_instance_names_hold_no_slash`, handler tests that create a cluster.

### A4. Handler helpers that restate existing ones

File: `oi/handler/postgres.rs`.

- `block` (48-50) is `super::definition::block_on`, already `pub(crate)`. Saves 4.
- The duplicate-name check in create (282-287) is `existing` without the `not_found`.
  Split `existing` into `find(state, &name) -> Result<Option<ClusterRecord>, OiError>` and use it in both. Saves 4.
  The two internal-error texts differ by one word ("the cluster's record" / "the clusters' records"); keep create's by passing the text, or accept one wording.
- `started_at` (522-529) and `observe` both spell out `block(probe::reach(&state.driver.volume_store.postgres_socket_dir(&record.name)))`.
  One `fn reach(state, name) -> Reach` serves both. Saves 3.
- Restart binds its block to `record`, then destructures `let (record, before) = record;` (539-567). Bind the tuple directly. Saves 1.
- `MIN_MAJOR` refusals appear at 255-261 and 306-311 with different texts; both are needed (one before the pull, one after). Natural.

Net saving: about 12 lines.
Risk: very low.
Pinned by: `no_two_clusters_share_a_name`, `deleting_or_restarting_an_unknown_cluster_is_not_found`, `an_update_refuses_…an_unknown_cluster`.
Restart's success path and its timeout have no test (the stub has no server to answer), so the `started_at` change is checked by reading only.

### A5. Dead code added by the branch

Files: `runtime/apps.rs`, `system/stub.rs`.

- `AppRegistry::iter_all` (569-573) has no caller; the runtime callers all use `all_names()`.
- `AppRegistry::is_operator_app` (595-598) has no caller.
- `StubContainerRuntime::one_shot_runs` (field, initialiser, accessor and the push in `run_to_completion`) is never read.

Net saving: about 18 lines.
Risk: none.
If the next cards are known to need them they can come back with their first caller.

### A6. CLI: one request shape for optional members, one confirmed-send

File: `crates/ctl/src/postgres.rs`.

- Create builds its optional members with a loop over an array of `Option<Value>` (101-111) and update with two `if let`s (119-125): two idioms for one job, 21 lines.
  The handler's members are `Option<T>` with `#[serde(default)]`, which read `null` as absent, so both can be a single `json!({ "name": name, "base_image": base_image, … })`.
  This changes the request the CLI sends (explicit nulls), not any response; check first that nothing records request bodies verbatim (audit) where the difference would show.
  If it does, keep absent members and share one `fn set(params: &mut Value, key, Option<impl Serialize>)` instead (saves about 6 rather than 15).
- Restart and delete are the same nine lines twice (128-137, 152-161).
  `async fn confirmed(client, yes, notice, doing, method, name)` saves about 6.

The clap enum, the notices and the logs arm are at their natural size.

Net saving: 12 to 21 lines depending on the first point.
Risk: low; no CLI tests cover this module, so the check is by hand against the stub host.

### A7. One parse for "app name or cluster key"

Files: `oi/handler/faults.rs` (`requested_app`), `system/journal.rs` (`app_or_cluster_key`), `protocol/src/names.rs`.

Both strip `POSTGRES_CLUSTER_KEY_PREFIX`, validate the rest as a `PostgresClusterName` and return its key, else validate as an `AppName`.
Put it beside the prefix: `AppName::parse_key(raw) -> Result<AppName, InvalidName>`, with the prefix constant made private to `names.rs`.
`faults.rs` words its error by which form `raw` took ("invalid cluster key" / "invalid app name"); to keep both texts the caller still tests `raw.starts_with('_')`-style, which gives back most of the saving, so either accept one wording or leave `faults.rs` choosing the text from an enum error.

Net saving: about 6 lines, and the prefix stops being matched outside the names module.
Risk: low; the only behaviour at stake is the error text above.
Pinned by: `journal.rs` `values_naming_no_app_or_component_own_nothing`, `postgres/tests.rs` `faults_and_restarts_take_a_clusters_key`, `names.rs` key tests.

### A8. Handler tests: one event finder

File: `oi/handler/postgres/tests.rs`.

The five-line "drain the receiver, find the variant, serialise" block appears three times (83-86, 238-241, 301-304), and `oi.call(method, …).unwrap_err()` with a code assertion appears nine times.
`fn announced(events: &mut Receiver, pick: fn(&OiEvent) -> bool) -> Value` and `fn refused(oi, method, params) -> String` (returning the code).

Net saving: about 14 test lines.
Risk: none.

## Areas at their natural size

- **Events** (145 lines): four variants, each with an `EventSender` method and an `EventSenderWithActor` forwarder, exactly as every other event in the file.
  A macro would save lines here only by changing the file's convention for all events.
  Folding the four into one variant would change the wire format.
- **List**: about 50 of its lines are the response object, including the placeholder members the plan assigns to later cards.
- **Update**: the validated options, the `changes` map for the event and the two writes are each needed once.
- **Delete**: the stop, wait, hold, discard and deregister steps each have a distinct failure answer, and `reinstall` is already shared by the two that undo.
  It cannot share `uninstall_app`, which takes the scheduler lock and clears gate runs.
- **Restart**: cannot share `restart_deployment`, which answers `not_installed` and a `restart_id` where PGM answers `requirements_invalid` and waits.
- **Storage** (`prepare_storage`, `discard_storage`, `remove_socket_dir`, `VolumeStore::{give_to, hold_as, postgres_socket_dir, with_postgres_sockets}`): moving these between the handler and the store relocates lines without removing any.
- **`AppKind`, `names`/`all_names`, `name_component`, `PostgresClusterName::key`, the actuator binding, `run_to_completion` and `give_to` across four backends**: each is the minimum the trait or the registry needs.
- **`clusters::by_key`** lists every cluster to find one; that is the rule against matching by a key's shape, not waste.

## Total

Eight candidates, about 160-170 lines net (roughly 150 product, 14 test), of about 2,700.
A1 is a third of it and carries the only real risk; A2 to A8 are independent of it and of each other, except that A3's `observe.rs` should follow A2.
