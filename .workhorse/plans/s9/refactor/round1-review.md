# Refactor round 1: adversarial review

Range: `617a65d0..HEAD` (18 commits).
Counts: 0 critical, 3 suggestion, 4 nit.

## Findings

### S1 (suggestion): placeholder order in the cluster definition now decides what a base image may contain

Commit `fbc7af8a`, `crates/core/src/runtime/postgres/definition.rs:76-87`.

Before, the record's values (`@BASE_IMAGE@`, `@USER@`) were substituted before `@ENTRY@`, `@DATA_MOUNT@`, `@SOCKET_MOUNT@` and `@PORT@`, so a base image holding one of those placeholders had it filled.
After, the record's values go in last and stay literal.

- Input: create with `base_image = "pg@PORT@"`.
  Old script: `.image("pg5432")`. New script: `.image("pg@PORT@")`. The bundle hash differs.
- Input: `base_image = "@ENTRY@"`.
  Old: the quoted entry script was spliced inside the image's string literal, breaking the script (latent injection). New: `.image("@ENTRY@")`.

Not reachable in production, because `create_cluster` pulls the image first and an image reference cannot hold two `@`.
It is reachable on a stub host: `StubContainerRuntime::pull_image` (`system/stub.rs:396`) accepts any reference.
The new behaviour is the right one, but nothing records that the order is load-bearing: a later reorder that puts `@BASE_IMAGE@` before `@PORT@` again would pass `the_script_text_is_unchanged` (its fixture image holds no placeholder).
Suggest a one-line comment that the record's values are filled last so they cannot carry placeholders, and a test with a placeholder in `base_image`, beside `a_quote_in_the_image_stays_inside_its_string`.

### S2 (suggestion): `run_to_completion` drops `podman_args`' program and hard-codes `podman`

Commit `88e954ac`, `crates/linux/src/podman.rs:933-934`, `:1216`.

Before, `run_to_completion` ran `argv[0]` with `argv[1..]`.
After, `podman_output` runs the literal `"podman"` and the caller slices `podman_args(&spec)[1..]`.
Argv, stdin (null via `output()`), env and the `128 + signal` mapping are unchanged today, since `podman_args` always starts with `"podman"` (`system/translate/container.rs:144`).
The coupling is now implicit: the PTY path at `podman.rs:747` still takes the program from `argv.remove(0)`, so the two `podman run` sites disagree on where the program comes from, and the `[1..]` reads as an unexplained slice.
A short comment at the slice, or `podman_output` taking the full argv and splitting it, would keep the old contract visible.

### S3 (suggestion): `requested_app` decides the branch twice

Commit `3aad5c12`, `crates/core/src/oi/handler/faults.rs:29-37`.

Behaviour is unchanged (pinned by `a_malformed_key_or_app_name_is_refused_by_its_noun`, which passes before and after).
But the cluster-or-app decision now lives in `AppName::from_app_or_cluster_key` and again in the error closure's `raw.starts_with(POSTGRES_CLUSTER_KEY_PREFIX)`.
The two must agree for the message noun to be right, and `starts_with` on a name is the shape AGENTS.md calls a red flag (harmless here, as it only picks message text, but a future grep in `etc/ci/` would catch it).
Before, `strip_prefix` made the decision once and each branch owned its message.

### N1 (nit): a test name no longer describes what it tests

Commit `5c65068b`, `crates/core/src/runtime/postgres/state.rs` test `a_crash_looping_cluster_is_failed_even_while_it_answers`.

The cluster no longer "answers" in the test: the probe closure is `unreachable`, which panics if called.
The assertion is stronger (no probe when crash-looping), but the name now says something else.
Something like `a_crash_looping_cluster_is_failed_without_a_connection`.

### N2 (nit): two functions named `observe`, and an alias to dodge a parameter name

Commit `5c65068b`, `crates/core/src/oi/handler/postgres.rs:26`, `:105-114`.

The handler's `observe(state, record)` wraps `cluster_state::observe(phase, crash_looping, reach)`, with `state` aliased to `cluster_state` because `state` is the `OiState` parameter.
In `restart_cluster`, `let observed = observe(state, &record).state;` names a `ClusterState` "observed".
Readable enough, but the reader has to work out which `observe` and which `state` each line means.

### N3 (nit): the delete path lost the line saying why the phase change stops the cluster

Commit `69abcf5c`, `crates/core/src/oi/handler/postgres.rs` in `delete_cluster`, before `if *phase.lock() == AppPhase::Installed`.

`// Stop the cluster: its app's teardown stops its instances.` was listed as a restatement, but the code only shows a phase transition to `Uninstalling`; the comment was the one place that said that is how the containers stop.

### N4 (nit): `record_initial_run` spells its types by full path

Commit `657cb266`, `crates/core/src/oi/handler/apps.rs:1516-1554`.

Seven parameters with `crate::runtime::seeds::AppSeed`, `crate::defs::app::App`, `crate::runtime::apps::ScriptError` and `crate::runtime::breakers::*` written out inline; imports would make the signature readable.
Its `app` parameter is used only for `app.def.load_full()`.
Behaviour checked: same `DefinitionRun`, same `Standing::Clear`, same error (`script_error` for apps, `None` for clusters), same position relative to the persist and the registry insert in both callers.
The moved comment ("deregistering under its name discarded any") now also covers clusters; that holds, since `delete_cluster` calls `discard_app_state` before `deregister`.

## Checked, no change found

- `285de26f` `block` to `definition::block_on`: identical body (`block_in_place` + `Handle::current().block_on`); all seven call sites converted, no `Future` import left.
- `69abcf5c` restart tuple: same bindings; `RESTART_WAIT`'s new doc matches the deadline branch (`OiError::internal`).
- `5c65068b` state decision: every `(phase, crash_looping)` pair maps to the same state as before, including `Uninstalling`/`NotInstalled` with `Err` (still `stopped`) and `None` with anything (still `unknown`). The probe is attempted exactly where the old guard allowed (`Installed` and `Ok(false)`). `crash_looping` is still read whatever the phase, after the phase. `version` is `Some` only when the probe answered, as before. Restart's timeout message is unchanged. Lost test case `installed(Ok(false), None)` is unrepresentable now; the other cases are kept and now also assert no probe.
- `f65bd57a` `phase_of`: the phase mutex is now locked after the registry read lock is released, in `observe` and in restart's installed check. The window between reading the phase and acting on it existed before; no new outcome. Delete's `ok_or_else` text unchanged.
- `21f08eb4` `Undetermined` to `String`: every message text unchanged; no remaining reference to the type.
- `bf7f7c4a` `ClusterRecord::for_tests`: field values identical to both removed fixtures; `#[cfg(test)]`.
- `eaca86b9` visibility: no outside user of `major_of`, `SOCKET_MOUNT` or `probe::connect`.
- `56817900` script pin: committed before `fbc7af8a`, so it pins the old text; passes after.
- `b676d6d7`, `c0fb40fa` deletions: no reader of `iter_all`, `is_operator_app` or `one_shot_runs` at the base or now. The stub's `run_to_completion` still returns the configured output. (The ledger's coverage gap stands: nothing asserts the probe container's isolation, and the recorder that could have was removed.)
- `f7d43284` faults pin: committed before `3aad5c12`; asserts code and full text for both nouns.
- `3aad5c12` journal: `owner` maps every input as before (cluster branch via `PostgresClusterName::new`, else `AppName::new`, failure to `None`); the journal's tests for `_postgres/main` pass. `requested_app` keeps its registry-first lookup.
- `d455c6a8` export SQL: the formatted statement is byte-identical (`'_postgres/' || name`); the prefix holds no quote.
- `88e954ac` podman: argv, stdin, env, spawn-error prefixes (`podman exec spawn failed`, `podman run spawn failed`) and exit-status mapping unchanged; `Command` is `tokio::process::Command`.
- `14edec0b` CLI: `set` writes nothing for `None`, so absent options stay absent (not `null`) in both create and update; values go through `json!` as before, so key set and values match.
- `547c904e` doc text only.
- `etc/ci/check-spec-citations.sh` and `check-insert-or-replace.sh` clean; `cargo test -p seedling-core --lib -- postgres faults journal`: 150 passed.

Not in this range though the ledger lists them as Do: U3 (`persist_registration`), D-10 (insert reusing `COLUMNS`), A8a (event finder in the handler tests).
