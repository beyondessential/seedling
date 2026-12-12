# Refactor round 2: altitude

Scope: `git diff origin/workhorse/r9...HEAD -- . ':!.workhorse' ':!Cargo.lock'`, judged as the code stands after round 1.
Savings are net lines after counting new code.
Where a figure says "measured", the edit was made on a scratch copy outside the worktree and run through `rustfmt --edition 2024`; nothing in the worktree was changed.

## Verdict

The branch is close to its natural size.
A from-scratch implementation of the same behaviour, by someone who knew all of it and the surrounding helpers, comes out about 35 lines smaller in about 2,150 product lines.
No area has a gap that a different design would close: the one large shared shape (registration) was costed in round 1 and again here, and does not pay.
What is left is five small local tidy-ups.

## Size by area, as written against a from-scratch estimate

| Area | Now | From scratch | Gap |
| --- | --- | --- | --- |
| OI handler `oi/handler/postgres.rs` | 662 | ~648 | ~14 |
| - preamble and helpers (1-80) | 80 | 83 | +3 (imports) |
| - list (82-169) | 88 | 88 | 0 |
| - create (171-416) | 246 | ~237 | ~9 |
| - update (418-478) | 61 | 59 | 2 |
| - restart (480-549) | 70 | 70 | 0 |
| - delete (551-659) | 109 | ~103 | ~6 |
| `runtime/postgres/*` (product, without inline tests) | ~517 | ~509 | 8 |
| Events (`protocol/events.rs`) | 143 | 143 | 0 |
| CLI (`ctl/postgres.rs`) | 161 | 161 | 0 |
| Registry and naming (`runtime/apps.rs`, `names.rs`, `identity.rs`, `faults.rs`, `journal.rs`) | ~190 | ~184 | 6 |
| Storage, actuator, stub, podman (`system/*`, `crates/linux`) | ~200 | ~194 | 6 |
| Handler tests | 374 | 374 | 0 |

## Candidates

### B1. One tuple-valued match in `state::observe`

File: `crates/core/src/runtime/postgres/state.rs` (46-64).

The match yields a `ClusterState`, except the `Accepting` arm, which returns an `Observed` from the middle of the match so that it can carry the version; the tail then builds a second `Observed` with `version: None`.
That shape is left from when the version was read by a second match in the handler.
Let every arm yield `(state, version)`:

```rust
let (state, version) = match (phase, crash_looping) {
    (None, _) | (Some(AppPhase::Installed), Err(_)) => (ClusterState::Unknown, None),
    (Some(AppPhase::Uninstalling | AppPhase::NotInstalled), _) => (ClusterState::Stopped, None),
    (Some(AppPhase::Installed), Ok(true)) => (ClusterState::Failed, None),
    (Some(AppPhase::Installed), Ok(false)) => match reach() {
        Reach::Accepting { version, .. } => (ClusterState::Running, Some(version)),
        Reach::NotAccepting => (ClusterState::Starting, None),
        Reach::Failed(_) => (ClusterState::Unknown, None),
    },
};
Observed { state, version }
```

Arm order, the arms' patterns and the single call to `reach` are unchanged.

Net saving: 8 lines (measured: 133 to 125).
Risk: none.
Pinned by: the five `state.rs` tests, which cover every arm and assert `reach` is not called on the first three; the handler tests' `state == "starting"` and `version == null`.

### B2. Import the runtime items the handler spells by full path

File: `crates/core/src/oi/handler/postgres.rs` (91, 325-334, 363-369, 374, 559, 592-597).

Nine uses of `crate::runtime::…` paths sit inside expressions, and four of them push a call over the line width so that rustfmt breaks it across several lines: `transition_phase` in delete (six lines for one call), `bump_register` (six), `Seed::draw`, and `reinstall`'s call.
Add to the existing `crate::runtime` import group: `apps::{self, …, seeds::store_app_seed, transition_phase}`, `faults`, `gates`, `generations`, `seeds::{AppSeed, Seed}`.
The file already imports its other runtime items this way, so this makes it uniform; it follows the rule on merged, grouped imports.

Net saving: 8 lines (measured: three import lines added, eleven lines of call formatting removed).
Risk: none; no expression changes.
Pinned by: compilation.

### B3. `AppName::name_component` returns `String`

Files: `crates/protocol/src/names.rs` (the method and one test), no caller changes.

The method returns `Cow<'_, str>` and spends six lines of body choosing between borrowed and owned.
All eight callers pass the result straight to `format!` or `.replace(..)`, so none keeps the borrow.
`pub fn name_component(&self) -> String { self.as_str().replace('/', ".") }` gives every caller the same text.
The cost is one short allocation per call for an operator app's name, at sites that allocate the formatted name anyway.

Net saving: 6 lines (five in the method, one `.into_owned()` in a test).
Risk: none to behaviour.
Pinned by: `names.rs` `an_app_name_component_is_the_name` and `a_cluster_component_holds_no_slash_and_matches_no_app`, `identity.rs` `a_cluster_instance_names_hold_no_slash`, `systemd/priority.rs` `a_cluster_slice_is_a_valid_root_child_distinct_from_every_app`.

### B4. Name the two bound paths before the loop in the actuator

File: `crates/core/src/system/actuator.rs` (980-1001).

The loop's array literal holds two tuples whose second members are long calls, so the `for` header runs ten lines.

```rust
let data = vol_store.path(&paths::data_volume(&cluster.name));
let socket = vol_store.postgres_socket_dir(&cluster.name);
for (volume, path) in [(paths::DATA_VOLUME, data), (paths::SOCKET_VOLUME, socket)] {
```

The loop body and insertion order are unchanged.

Net saving: 6 lines (measured: 21 to 15).
Risk: none.
Pinned by: `a_cluster_runs_its_workloads_under_its_key_with_its_data_and_socket_bound`, which asserts two mounts are resolved but not their paths; check the paths by reading.

### B5. Drop `#[serde(default)]` from the `Option` members of `CreateParams` and `UpdateParams`

File: `crates/core/src/oi/handler/postgres.rs` (179-186, 426-429).

serde's derive already reads an absent `Option<T>` member as `None`, with or without `deny_unknown_fields`, so the six attributes change nothing.
The house convention is mixed: most handler params write the attribute on `Option` members, and some (`restarts.rs`, parts of `volumes.rs`) do not.
Take this only if the mixed convention is not something to hold to; it is the weakest entry here.

Net saving: 6 lines.
Risk: none; an absent member and an explicit `null` both stay `None`.
Pinned by: `a_cluster_needs_a_base_image_while_the_catalog_lists_none` (absent `base_image`), `a_created_cluster_is_listed_with_its_image_major_and_defaults` (absent `major`, `budget_weight`, `priority`), `an_update_refuses_a_weight_of_zero_and_an_unknown_cluster` (one member of two).

## Costed and not proposed

Each was counted with its signature and call sites, as the round 1 result asks.

- **Shared registration between `register_resolved` and `create_cluster`.**
  The statements the two share inside the transaction are four (`persist_app_fields`, `store_app_seed`, `bump_register`, `persist_app_fields`), nine lines in the cluster.
  A shared function takes seven parameters (db, cipher, key, bundle, source, seed, installed): about ten lines of signature and body frame plus two calls of about five lines each, against eighteen removed.
  It does not pay, which is what U3 found.
- **`insert_registered` returning the entry**, so create need not `get_mut` what it has just inserted.
  The registry's map is a `HashMap`, so returning `&mut AppEntry` needs the entry API in place of `insert`: about five lines added in `runtime/apps.rs` for two removed in the handler.
- **A shared wait loop for restart and delete.**
  The two loops are fourteen and nine lines and differ in what they test, what they do at the deadline and whether they return from inside.
  A `wait_until(timeout, cond) -> bool` is about ten lines and leaves both deadline branches at the call sites: net about zero.
- **A `set_phase(state, key, phase, to)` wrapper for delete and `reinstall`.**
  After B2 each call is one line inside its `db.call`; a wrapper of about eight lines would remove about six.
- **List's priority match through `priority::effective_app_priority`.**
  One read for all clusters, and the per-cluster message `reading cluster {name}'s priority: …` would change.
- **`hold` written as `hold_as(name, name.as_str(), …)`.** One line.
- **`clusters::insert` as a plain insert**, since the cluster lock already makes the name check and the insert one step, dropping the `bool` and the `StatementChangedRows` mapping.
  It changes the SQL text.
- **`AppKind::PostgresCluster` without its name**, read today only by a test.
  The plan settles the payload, and it saves about three lines.
- **Splitting `create_cluster`** (175 lines) into validate, probe the image, commit, register.
  It is one function doing several jobs in sequence, but each split adds a signature and a call and removes nothing; that is a question for the structure lens, with a saving of zero or less.

## Areas at their natural size

- **List.**
  Twenty-five of its lines are the response object, including the members later cards fill.
  `observe`, `phase_of` and `crash_looping` are each used and each a single read.
- **Update.**
  Validate, look up under the lock, build the event's change set, write, announce: each once.
- **Restart.**
  The lock scope, the bump, the event and the wait are the whole of it.
  It cannot share `restart_deployment` (different answer codes, and it waits).
- **Delete.**
  Stop, wait, hold, discard, deregister, each with its own failure answer and two of them sharing `reinstall`.
  It cannot share `uninstall_app`, which takes the scheduler lock, clears gate runs and ends sessions.
- **Create**, apart from B2 and B5.
  Its length is its content: five refusals before the lock, the image probe with three more, the evaluation, the storage with its undo, one transaction of eight writes, the registry entry and the announcements.
  `sync_fault_state` stays: it is what files a disallowed-registry fault for the base image.
- **`runtime/postgres` tree**, apart from B1.
  `clusters.rs` is a store, `definition.rs` a template with its text pinned, `image.rs` a parser, `probe.rs` a connection, `state.rs` a decision.
  `paths.rs` is small at 27 lines, but its five items have users in four modules across `runtime` and `system`, and folding it moves lines without removing any, as round 1 found.
  `probe_spec` writes all twenty `ContainerSpec` fields because the type has no `Default`, on purpose.
- **Events.**
  Four variants, each with a sender method and an actor forwarder, as every other event in the file.
- **CLI.**
  The clap enum is 65 lines, the notices and `refuse` 11, the dispatch 66 with one arm per command.
  The restart and delete arms are nine lines each and differ in three arguments; a helper with those parameters saves nothing.
- **Registry.**
  `AppKind`, the filter in `iter`, `names` beside `all_names`, and nine lines in `load_from_db`.
  A shared sort helper for the two name lists costs what it saves.
- **Cluster key parsing** (`from_app_or_cluster_key`, `requested_app`, the journal's owner): one parse, two callers, and the fault handler's noun.
- **Storage and stub.**
  `give_to` on the trait and its three implementations, `hold_as`, `postgres_socket_dir`, `with_postgres_sockets`, `run_to_completion` on the trait and its four implementations, the stub's probe output: each is the minimum the trait needs.
- **Handler tests.**
  The helpers (`create`, `created`, `listed`, `probing`, `tear_down_when_asked`) already absorb what repeats; the three event lookups were tried as a helper in round 1 and came out larger.

## Total

Five candidates, 34 lines net: B1 8, B2 8, B3 6, B4 6, B5 6.
All are independent, none changes a message, a request, SQL or the order of side effects, and none touches a file outside the card's diff.
B1 to B4 are worth doing; B5 depends on the convention.
