# S9 refactor round 1 — reuse

Scope: `git diff origin/workhorse/r9...HEAD -- . ':!.workhorse'`. Lens: code the branch wrote that something already in the tree does, and logic copied out of an existing function rather than called.

Twelve candidates, about 102 net lines (~84 product, ~10 CLI, ~8 test). Behaviour is unchanged by all of them except R4, which changes one refusal's message text (not its code).

## R1 — `block` duplicates `definition::block_on`

- New: `crates/core/src/oi/handler/postgres.rs:48-50`.
- Existing: `crates/core/src/oi/handler/definition.rs:51-53`, already `pub(crate)` and already imported this way by `crates/core/src/oi/handler/canopy.rs:21`.
- Saving: 4 lines (3 plus the blank), swap `block(` for `block_on(`.
- Risk: none; the bodies are character-identical.
- Pinned by: every test in `oi/handler/postgres/tests.rs` (all five methods go through it).

`crates/core/src/oi/handler/volumes.rs:19` holds a third copy. Out of scope here, but if the loop touches it, fold all three onto the `definition.rs` one.

## R2 — the first-run breaker record is copied from `register_resolved`

- New: `crates/core/src/oi/handler/postgres.rs:394-417`.
- Existing: `crates/core/src/oi/handler/apps.rs:1574-1603`. The two blocks differ only in the `error` argument (`register_resolved` passes `script_error.as_ref()`; `create_cluster` passes `None`, correctly, since a script error returned earlier at `postgres.rs:343-347`) and in the `BTreeMap` import path.
- Fix: extract `pub(crate) fn record_initial_run(state, app: &AppName, bundle: &Arc<Bundle>, app_seed: &AppSeed, generation, declared, error: Option<&(ScriptError, Timestamp)>)` into `apps.rs`, beside `persist_app_fields`; both call sites become one call.
- Saving: ~20 net (24 + 30 out, ~34 helper in).
- Risk: low. `DefinitionRun::new` and `tracked.record` take the same arguments in both; nothing is reordered.
- Pinned by: breaker tests in `crates/core/src/runtime/breakers*`, registration tests in `oi/handler/apps/tests.rs`, and `a_created_cluster_is_listed_with_its_image_major_and_defaults`.

## R3 — the registration persist is copied from `register_resolved`

- New: `crates/core/src/oi/handler/postgres.rs:370-378` (`persist_app_fields` 0 → `store_app_seed` → `bump_register` → `persist_app_fields` generation).
- Existing: `crates/core/src/oi/handler/apps.rs:1558-1568`, same four statements in the same order, with the same "app row first, so the generation rows can FK against it" reason.
- Fix: `pub(crate) fn persist_registration(db, cipher, app, bundle, source, seed, installed: bool) -> rusqlite::Result<Generation>` in `apps.rs`, taking no transaction of its own so each caller keeps the one it has (`unchecked_transaction` in `register_resolved`, `db.atomically` in `create_cluster`).
- Saving: ~10 net.
- Risk: low. The only difference today is the `installed` flag on the second `persist_app_fields` (false for an app, true for a cluster), which becomes the parameter.
- Pinned by: `oi/handler/apps/tests.rs` registration and reload tests, `a_cluster_is_reloaded_as_a_cluster`, and the config export test.

Not worth attempting: having `create_cluster` call `register_resolved` and `install_app` outright. It would emit `AppRegistered` and `AppPhaseChanged` for the cluster key — events PGCL keeps clusters out of — and would split one commit into three, losing the "record, registration and install commit together" property the handler rests on. R2 and R3 take the duplication out without that.

## R4 — `cluster_name()` re-does what `PostgresClusterName`'s `Deserialize` does

- New: `crates/core/src/oi/handler/postgres.rs:57-59`, with `name: String` at `:186`, `:456`, `:518` and four call sites (`:255`, `:470`, `:538`, `:608`).
- Existing: `bsl_name_newtype!` gives `PostgresClusterName` a validating `Deserialize` (`crates/protocol/src/names.rs:163-172`), and `parse_params` already maps a serde failure to `requirements_invalid` (`crates/core/src/oi/handler.rs:103-110`). `crates/ctl/src/postgres.rs:56` already takes the type directly as a clap arg.
- Fix: `name: PostgresClusterName` in `CreateParams`, `UpdateParams` and `NameParams`; drop `cluster_name` and the four calls. Move the `// spec: PGM#requests` citation onto the field.
- Saving: ~10 net.
- Risk: medium-low, and the only behaviour note in this report. The refusal message for a malformed name changes from `invalid cluster name: …` to `invalid params: …`; the error code stays `requirements_invalid`. If the message is considered part of the response, skip this one.
- Pinned by: `a_malformed_cluster_name_is_refused` (asserts the code only, so it stays green), `deleting_or_restarting_an_unknown_cluster_is_not_found`.

## R5 — `crash_looping` filters faults in memory

- New: `crates/core/src/oi/handler/postgres.rs:90-97` — `list_active_faults(db, Some(&key))` then `.any(|f| f.kind == "crash_loop")`.
- Existing: `crates/core/src/runtime/faults.rs:738-763` `list_active_faults_in_scope(db, &FaultScope::AppKind(app, kind))`, written for exactly this and documented as the way not to read every fault and discard all but one kind.
- Fix: swap the call, then `.map(|f| !f.is_empty())`.
- Saving: ~1 line; the value is reuse and one indexed query instead of a whole-key read on every `/postgres/clusters/list` row.
- Risk: none; the same rows, filtered in SQL rather than after.
- Pinned by: `a_crash_looping_cluster_is_failed_even_while_it_answers` (`runtime/postgres/state.rs`) exercises the decision, `a_created_cluster_is_listed_…` exercises the read.

## R6 — podman's `run_to_completion` copies `exec_command`'s body

- New: `crates/linux/src/podman.rs:1203-1230`.
- Existing: `crates/linux/src/podman.rs:1167-1201`. Everything after argv construction is identical: `Command::output()`, the `ProtocolSnafu` wrap, the `128 + signal` fallback with its comment, the `ExecOutput` build.
- Fix: `async fn podman_output(argv: Vec<String>, what: &str) -> Result<ExecOutput, BoxError>`; `exec_command` passes `exec_argv(...)` and `"exec"`, `run_to_completion` passes `podman_args(&spec)` and `"run"`.
- Saving: ~16 net.
- Risk: none in substance, but neither path has a unit test in the linux crate — keep the extraction mechanical and preserve both spawn-failure message prefixes (`podman exec spawn failed` / `podman run spawn failed`), which callers' logs carry.
- Pinned by: nothing directly; the stub (`system/stub.rs:630-638`) is what the core tests exercise.

## R7 — three additions with no caller

- `AppRegistry::iter_all` (`crates/core/src/runtime/apps.rs:565-571`): no call site anywhere. The reconciler, reconcile state and app metrics all took `all_names()` instead.
- `AppRegistry::is_operator_app` (`crates/core/src/runtime/apps.rs:594-598`): no call site.
- `StubContainerRuntime::one_shot_runs()` and the `one_shot_runs` field it reads (`crates/core/src/system/stub.rs:92-93`, `:149`, `:160-163`, `:636`): the field is pushed to and never read. `set_one_shot_output` is used, by `probing()` in the handler tests; keep that.
- Saving: ~20 net, and one less public surface for a later card to have to honour.
- Risk: none. AGENTS says to delete rather than keep committed code around; a card that needs `iter_all` can add it with its caller.

## R8 — `invalid()` is the third copy of a requirements-invalid constructor

- New: `crates/core/src/oi/handler/postgres.rs:52-54`.
- Existing: `crates/core/src/oi/handler/definition.rs:46-48` (`requirements`) and `crates/core/src/oi/handler/metrics.rs:13-15` (`refuse`), both the same two lines. `OiError` itself has only `new`, `not_found` and `internal` (`crates/protocol/src/error.rs:77-98`), which is why each module grew its own.
- Fix: one `pub(crate) fn requirements_invalid(message: impl Into<String>) -> OiError` in `crates/core/src/oi/handler.rs`; the three modules import it.
- Saving: 3 in scope, ~6 across the tree.
- Risk: none; same code and message.
- Pinned by: every `requirements_invalid` assertion in the handler tests.

## R9 — the CLI's `refuse`

- New: `crates/ctl/src/postgres.rs:80-83`.
- Existing: `crates/ctl/src/canopy.rs:165-168`, the same `eprintln!` + `exit(1)`.
- Fix: hoist `pub(crate) fn refuse(notice: &str) -> !` to `crates/ctl/src/main.rs` beside `print_result`; `postgres.rs` formats the "Run again with --yes to …" tail at the call.
- Saving: ~4 net.
- Risk: none; the printed text is built by the caller and stays byte-identical.
- Pinned by: nothing automated (no test covers either refusal); `canopy.rs`'s own tests only assert notice strings.

## R10 — the two optional-param builders in the CLI module

- New: `crates/ctl/src/postgres.rs:103-113` (a `for` over four `Option`s) and `:118-125` (two `if let`s) do the same job two ways.
- Existing: no shared helper. The loops at `crates/ctl/src/apps.rs:734-736` and `crates/ctl/src/op.rs:261-263` iterate `DefinitionArgs::fields`, which is a different thing; the house idiom elsewhere (`tls.rs:241-268`, `volumes.rs:257`) is the `if let` form.
- Fix: one local helper in `ctl/src/postgres.rs` that both arms call with their `(key, Option<Value>)` pairs.
- Saving: ~6 net, and one shape instead of two in a 163-line file.
- Risk: none; the request JSON is the same.
- Pinned by: nothing automated; the CLI module has no tests.

## R11 — the event-finding idiom repeats three times in the new tests

- New: `crates/core/src/oi/handler/postgres/tests.rs:83-86`, `:238-241`, `:301-304`.
- Existing: the same `std::iter::from_fn(|| events.try_recv().ok()).find(…)` appears in `oi/handler/apps/tests.rs`, `oi/handler/backups/tests.rs` and `runtime/backups/tests.rs`, with no shared helper anywhere — so this is in-file DRY, not reuse of something that exists.
- Fix: one local `fn announced(events, matcher) -> Value` in the file.
- Saving: ~8 net test lines.
- Risk: none.

## R12 — the cluster-key prefix is spelled out in SQL

- New: `crates/core/src/runtime/backups/config.rs:236-240` writes `'_postgres/' || name`.
- Existing: `POSTGRES_CLUSTER_KEY_PREFIX` (`crates/protocol/src/names.rs:212`), which the branch introduced and uses everywhere else (`oi/handler/faults.rs:29`, `system/journal.rs:151`).
- Fix: build the statement with the const interpolated.
- Saving: 0 lines; it closes a drift path for free.
- Risk: none.
- Pinned by: the config export test (`runtime/backups/config/tests.rs`).

## Checked and not worth changing

- `runtime/postgres/clusters.rs` row handling (`COLUMNS` + `from_row` + per-statement functions) matches the house store pattern in `runtime/site_volumes.rs:73-…`; there is no generic row helper in `runtime/db` to use instead.
- The four new events and their `EventSender`/`EventSenderWithActor` pairs in `crates/protocol/src/events.rs` follow the file's existing shape exactly; the repetition is the file's design.
- `image::probe_spec` (`runtime/postgres/image.rs:30-53`) spells out all 22 `ContainerSpec` fields, but no `Default` exists for the type and the only comparable one-off, `oi/shells/volume_session.rs:363`, sets most fields differently. Adding a `Default` to `system/types.rs` only pays off if `volume_session.rs` and `system/translate/container/tests.rs` adopt it too, which is outside this card.
- The two wait loops (`postgres.rs:568-584`, `:641-651`) have no equivalent in the tree — there is no `wait_until` helper — and they differ in what they watch and how each reports its timeout. A shared helper saves about four lines and hides the two different timeout branches.
- `restart_cluster`'s `bump_restart_gen` + `tick_notify` already reuses what `apps::restart_deployment` (`apps.rs:2400-2408`) uses; nothing further to share, since the app path's gate and deployment checks do not apply to a cluster.
- `prepare_storage` (`postgres.rs:200-227`) looks like `actuator::ensure_named_volume` (`system/actuator.rs:211-247`) but is not the same contract: it refuses storage that already stands rather than adopting it, and hands ownership over instead of seeding declared writes.

## Noticed while reading, not reuse

- `clusters::by_key` (`runtime/postgres/clusters.rs:83-86`) loads the whole table and scans it linearly, and `try_resolve_external_volumes` calls it for every app on every reconcile tick. A single-row query that compares the stored name against the key, rather than parsing the key, keeps the stated property and costs one statement.
- `restart_cluster` binds `let record = { … (record, before) };` then immediately destructures it at `postgres.rs:587` — the block's value wants naming once, not twice.
