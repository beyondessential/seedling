# Round 2 refactor review — adversarial read of `acc73049..HEAD`

Nine commits (one of them docs-only: `38235648`). Each claims behaviour unchanged except `e09f4cf0`, which adds a debug log.

Verification run: `cargo check --workspace --all-targets` clean, `cargo clippy --workspace --all-targets` clean, `cargo test -p seedling-core` 3546 passed / 0 failed / 1 ignored, `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh` silent.

**Counts: 0 critical, 4 suggestions, 5 nits.**

No commit in the range changes observable behaviour. Every candidate I chased is listed below, either as a finding or in "Checked and ruled out", with what made it equivalent.

---

## Suggestions

### S1 — `delete` and `set_budget_weight` can no longer tell a caller the row was not there
`a72f4a51` — `crates/core/src/runtime/postgres/clusters.rs:108`, `:116`

Both dropped `rusqlite::Result<bool>` (`Ok(n == 1)`) for `rusqlite::Result<()>`.

No call site read the bool at `acc73049` (`crates/core/src/oi/handler/postgres.rs:489` and `:678` both discard with `?`), so nothing changed today. What changed is the type: with a row count of 0 — a cluster whose record vanished between `existing()` and the transaction — `delete_cluster` now has no way to notice, and answers `{"deleted": true, "held_id": …}`. Same for `update_cluster` answering `{"updated": true}`, after it has already emitted `postgres_cluster_updated` and bumped `tick_notify`.

Two things make this worth reverting rather than filing:
- `clusters::insert` (`clusters.rs:56`) still returns `bool`, and its one caller *does* check it, turning `false` into `rusqlite::Error::StatementChangedRows(0)`. The module is now split: one row-affecting function reports whether it hit anything, two do not.
- AGENTS.md: "an action you deliberately skipped must not be reported as … success". A `DELETE` that matched nothing is exactly that shape.

The commit saves five lines. Keeping `Result<bool>` and having the two call sites do what `insert`'s does costs about the same and keeps the signal available.

### S2 — the new debug log cannot be attributed to a cluster, and repeats per request
`e09f4cf0` — `crates/core/src/runtime/postgres/state.rs:54`

`tracing::debug!(%reason, "could not tell whether a cluster accepts connections")` carries no cluster name, because `cluster_state::observe` is a pure mapping over `(phase, crash_looping, reach)` and never learns one. The only caller that reaches this arm is `oi/handler/postgres.rs:137`, which *does* have `record.name` in hand.

It is not a tight loop — `restart_cluster`'s poll loop calls `started_at` (`probe::reach` directly), not `observe`, so it does not log per poll — but `list_clusters` calls `observe` once per record per request, so a UI polling the list produces one unattributed line per unreachable cluster per poll, forever. `Reach::Failed` is the genuinely-anomalous bucket (`probe::classify` sends `NotFound`/`ConnectionRefused`/`CANNOT_CONNECT_NOW`/`ADMIN_SHUTDOWN` to `NotAccepting`), so the condition is persistent when it happens: a cluster with an unreadable socket directory logs on every list.

Log it in the handler's `observe` wrapper with `cluster = %record.name`, and keep `cluster_state::observe` free of side effects — its unit tests now emit this line too.

### S3 — `apps` is now ambiguous inside `oi/handler/postgres.rs`
`7a8d067d` — `crates/core/src/oi/handler/postgres.rs:21`

The import list gained `apps::{self, …}` for `crate::runtime::apps`. The same file already refers to `crate::oi::handler::apps` as `super::apps` five times. `create_cluster` now reads:

- `:351` `apps::evaluate(…)` — runtime
- `:394` `super::apps::persist_app_fields(…)` — handler

43 lines apart, in the same function, with nothing but a `super::` to tell them apart. `handler.rs:72` and `:77` show both `apps` and `gates` exist as handler modules, and `gates` was imported the same way (`:21`), so the same trap is now set twice. Either alias the runtime one (`use crate::runtime::apps as runtime_apps`) or import the items and not the module.

### S4 — two different `seeds` modules flattened into look-alike unqualified names
`7a8d067d` — `crates/core/src/oi/handler/postgres.rs:21`, `:30`

`store_app_seed` comes from `crate::runtime::apps::seeds` (`apps.rs:34`); `AppSeed` and `Seed` come from `crate::runtime::seeds` (`runtime.rs:52`). Those are distinct modules. The old full paths said so at each use site; the new import block puts `seeds::store_app_seed` nested under `apps` and `seeds::{AppSeed, Seed}` at the top level of the same `use crate::runtime::{…}` tree, three lines apart, and at the use site all three names look like they came from one place. This is the clearest case in the round of a line saving paid for in clarity — the call sites that got shorter are `:395` and `:347`, two lines.

---

## Nits

### N1 — `Debug` dropped from two record types that are the ones you would want to log
`99b5929c` — `crates/core/src/runtime/apps.rs:283` (`AppKind`), `crates/core/src/runtime/postgres/clusters.rs:7` (`ClusterRecord`)

Nothing uses them today (checked: `--all-targets` compiles, and no `{:?}`/`?field` site exists for either). Two consequences worth knowing:
- `crates/core/src/oi/handler/postgres/tests.rs:438` asserts the reloaded kind with `assert!(matches!(&entry.kind, AppKind::PostgresCluster(name) if name == "main"))`. On failure it can now only print the macro source; before, a `assert_eq!`-style message on the actual kind was at least available to whoever next touches that test.
- `ClusterRecord` is what `clusters::get`/`list`/`by_key` hand back and what travels through `db.call`; the next person who wants `tracing::warn!(?record, …)` on a failure path has to put the derive back.

`AppKind` keeping `PartialEq, Eq` (needed by `AppRegistry::iter`, `apps.rs:565`) and losing `Clone` is fine.

### N2 — `ExecOutput::ok` reads awkwardly next to `Ok`
`2fc12f2e` — `crates/core/src/system/types.rs:242`

`Ok(ExecOutput::ok(""))` (`system/stub.rs:609`) puts two different `ok`s in one expression. `ExecOutput::succeeded(…)` or `from_stdout` would read better. Also `ok("")` is a less direct way of saying "no output" than `stdout: Vec::new()`.

### N3 — the production type gained a constructor only stubs and tests use
`2fc12f2e` — `crates/core/src/system/types.rs:240-247`

Three of the four converted sites are `#[cfg(test)]`; the fourth is `StubContainerRuntime`. The one real producer, `crates/linux/src/podman.rs:953`, cannot use it (non-zero exits and real stderr). Fine as is, but it is a test helper living on a production type, not a reuse win.

### N4 — `insert_registered`'s new return value is undocumented, and the entry is now half-built by its caller
`905a48e3` — `crates/core/src/runtime/apps.rs:413-423`, `crates/core/src/oi/handler/postgres.rs:418-430`

The doc comment above `insert_registered` explains why it is separate from `register` but says nothing about the `&mut AppEntry`, and the `#[expect(clippy::too_many_arguments, reason = "an entry is exactly these parts…")]` justification now sits on a function whose caller patches three further fields (`kind`, `phase`, `install_seq`) immediately after. The honest shape is either those three as parameters or a `register_cluster` wrapper that owns the sequence.

The `cfg(test)` `register` (`apps.rs:389`) now discards a returned `&mut`; harmless, but worth a `let _ =` or nothing at all.

### N5 — `data` is a vague name for a `PathBuf`
`d72e90f4` — `crates/core/src/system/actuator.rs:984`

`data` and `socket` are both paths; `data_path`/`socket_path` would carry their weight. The commit is otherwise a clear improvement.

---

## Checked and ruled out

- **`observe`, arm by arm** (`63924239`, `state.rs:46-56`). `(None, _)` and `(Installed, Err)` → `Unknown`/`None`; `(Uninstalling|NotInstalled, _)` → `Stopped`/`None`; `(Installed, Ok(true))` → `Failed`/`None`; `(Installed, Ok(false))` → `reach()`, then `Accepting → Running/Some(version)`, `NotAccepting → Starting/None`, `Failed → Unknown/None`. Identical pattern set, identical mapping, identical `version`. The early `return` in the old `Accepting` arm produced exactly `Observed { Running, Some(version) }`, which the tuple now carries. `reach()` is still called in, and only in, the `(Installed, Ok(false))` arm — `AppPhase` has exactly three variants (`apps.rs:177-181`), so no case moved into or out of the probe. The `unreachable` test closure (`state.rs:72`) still panics if any other arm probes, and passes.
- **`insert_registered` map semantics** (`905a48e3`). `entries` is a `HashMap<String, AppEntry>` (`apps.rs:356`). `HashMap::insert` and `Entry::insert_entry` agree on everything that could matter here: an occupied slot keeps the original key and replaces the value, the displaced `AppEntry` is dropped at the same point, and the newly-allocated key `String` is dropped in both. Not an `IndexMap`, so no ordering question.
- **Lock lifetimes around that borrow.** `create_cluster`'s block (`oi/handler/postgres.rs:416-431`) opens and closes at the same braces as before, so the write guard is released at the same statement; `state.registry.read()` at `:432` is unaffected. The inner `entry.phase.lock()` under the registry write guard is pre-existing, not introduced. The other call site, `oi/handler/apps.rs:1624`, calls through a temporary guard in an expression statement: the returned `&mut` is discarded and the temporary still drops at the semicolon. No entry becomes visible to a reader any earlier — the whole patch happens under the write lock, as before.
- **Impossible branch removed.** The old `reg.get_mut(key.as_str())` could not fail: the key inserted is `name.as_str().to_owned()` for the same `AppKey` the lookup uses. `get_mut` (`apps.rs:569`) is a bare `self.entries.get_mut` with no side effect, so dropping the lookup drops nothing else.
- **Side-effect order in `create_cluster`.** DB transaction → `record_initial_run` → registry insert+patch → `sync_fault_state` → `tracing::info!` → `postgres_cluster_created` → `tick_notify.notify_one()`: unchanged across `905a48e3` and `7a8d067d`. Same for `delete_cluster` (transaction → `deregister` → `remove_socket_dir` → event) and `update_cluster` (transaction → event → notify).
- **Every `ExecOutput` field, site by site** (`2fc12f2e`). All four converted sites were `exit_code: 0`, `stderr: Vec::new()`, with stdout `s.as_bytes().to_vec()` or `Vec::new()`; `impl Into<Vec<u8>>` for `&str` is byte-identical, and `ok("")` is an empty `Vec`. The stub's probe default string is unchanged character for character. The two surviving literal constructions are the deliberately-failing fixture (`image.rs:133`) and the real podman path (`podman.rs:953`), neither of which qualifies.
- **Evaluation order in the actuator** (`d72e90f4`). An array literal evaluates its elements eagerly and left to right, so `vol_store.path(…)` before `postgres_socket_dir(…)` holds in both versions; the `resolved.insert` order (`DATA_VOLUME` then `SOCKET_VOLUME`) is unchanged, and `data`/`socket` are scoped to the `if let` block, shadowing nothing used later.
- **Import rewrites** (`7a8d067d`). Each of the eight shortened paths resolves to the same item: `Seed`/`AppSeed` from `runtime::seeds`, `store_app_seed` from `runtime::apps::seeds`, `transition_phase` and `evaluate` from `runtime::apps`, `generations::bump_register`, `gates::store::mark_set_up`. No `super::apps::*` call was switched to the runtime module. No error message, error code or `OiError` construction changed anywhere in the range — the only format strings touched were re-wrapped, not re-worded.
- **Spec citations.** No `// spec:` comment was removed, moved off its requirement, or orphaned; both CI spec scripts pass.
