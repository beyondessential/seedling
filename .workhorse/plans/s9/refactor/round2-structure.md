# Round 2 — structure and dead weight

Survey of everything S9 changed against `origin/workhorse/r9`, excluding `.workhorse/` and
`Cargo.lock`, read as the branch stands now (round 1's fixes included, plus the uncommitted
working-tree change to `oi/handler/postgres.rs` — see the note at the end).

Lenses: structure (pass-through layers, state in two places, unread fields, parameters and
branches, defensive handling of impossible states, one function doing several jobs, over-fine
module splits) and dead weight (uncalled `pub` items, earlier-design leftovers, narrating
comments, restated inference, doc duplicated between trait and impl).

Round 1 took out the uncalled `pub` items, the duplicated parse, the duplicated subprocess
runner and the duplicated registration run. I re-checked every `pub` item added on the branch
and every field of every new struct: nothing is uncalled or unread any more except what is
listed below. What is left is small. Eight candidates, about **10 net lines**, and three of
those are worth doing for the contract rather than the lines.

Line numbers are as the files stand now. Estimates count both sides of every extraction.

---

## R2-1 — `Reach::Failed` carries a message nothing reads

**Files** `crates/core/src/runtime/postgres/probe.rs:22` (the variant), `:65-67` and `:90`
(the two places it is built), `crates/core/src/runtime/postgres/state.rs:58` and `:125-127`
(the two places it is matched).

Both matches discard the payload — `Reach::Failed(_) => ClusterState::Unknown` in `observe`,
and `_ => None` in the handler's `started_at`. Nothing logs it, nothing puts it in a response,
nothing puts it in a fault. It is written twice (one of them a `format!`) and read nowhere.

**What to do** Make `Failed` a unit variant. `classify`'s last line becomes `Reach::Failed`,
the version-read arm collapses from three lines to one, and the test's closure from three to
one.

The `Failed` / `NotAccepting` split stays exactly as it is: that is the "could not determine"
distinction, and it is the variant, not the string, that carries it.

**Net** about 5 lines.

**Risk** Low, with one judgement call: dropping the message forecloses surfacing *why* a probe
failed without restoring the payload (four lines). The other way out is to give it a reader —
a `tracing::debug!` where `observe` calls `reach` — which costs lines rather than saving them
and is a behaviour change, not a refactor. If the mapping or catalog cards are expected to
report the reason, keep the payload and add the log instead; otherwise drop it.

**Pinned by** `runtime/postgres/probe.rs::no_socket_is_not_accepting`,
`runtime/postgres/state.rs::a_failed_observation_is_unknown` (which constructs
`Reach::Failed("timed out")`).

---

## R2-2 — the cluster's registry entry is inserted wrong, then patched through an impossible branch

**Files** `crates/core/src/oi/handler/postgres.rs:388-405`,
`crates/core/src/runtime/apps.rs:413-447` (`insert_registered`, which always writes
`kind: AppKind::Operator` at `:432`).

```rust
reg.insert_registered(key.clone(), bundle, source, app, None, …, generation, app_seed);
if let Some(entry) = reg.get_mut(key.as_str()) {
    entry.kind = AppKind::PostgresCluster(name.clone());
    *entry.phase.lock() = AppPhase::Installed;
    entry.install_seq = Some(install_seq);
}
```

`get_mut` is called with the same key the line above inserted under, on the same write guard,
so `None` cannot occur. It is not harmless defence either: were it ever taken, the cluster
would stay registered as an operator app, at phase `NotInstalled`, with no install record, and
nothing would say so.

**What to do** Have `insert_registered` return `&mut AppEntry` (insert through
`self.entries.entry(key).insert_entry(…).into_mut()`), and have `create_cluster` bind it and
assign the three fields unconditionally. The other two call sites
(`oi/handler/apps.rs:1624`, `runtime/definition/recheck/tests.rs:57`) ignore the return and
need no change.

Passing `kind` in as a ninth argument is the other option; the function already carries an
`#[expect(clippy::too_many_arguments)]` whose reason says a builder would only rename the
parts, and a ninth argument every caller but one passes as `Operator` is worse than a
borrow.

**Net** about 1 line, plus one branch that cannot be taken and would fail silently if it were.

**Risk** Low. The `if let Some(entry) = state.registry.read().get(key.as_str())` immediately
below (for `sync_fault_state`) is the same shape, but leave it: `register_resolved` does the
same, and merging it into the block above would move a `db.call` under the registry *write*
lock.

**Pinned by** `oi/handler/postgres/tests.rs::a_cluster_runs_its_workloads_under_its_key_with_its_data_and_socket_bound`
(phase `Installed`), `::a_cluster_named_like_an_app_is_kept_apart_from_it` (the kind, via
`names()` filtering on it), `::a_created_cluster_is_listed_with_its_image_major_and_defaults`.

---

## R2-3 — two cluster-store functions return a `bool` no caller reads

**Files** `crates/core/src/runtime/postgres/clusters.rs:100-110` (`set_budget_weight`) and
`:112-117` (`delete`); the callers are `oi/handler/postgres.rs:463` and `:642`, both of which
write `…?;`.

Each ends `let n = db.conn.execute(…)?; Ok(n == 1)`. `insert`'s `bool` is genuinely read (it
is how a duplicate name is refused); these two are not.

**What to do** Return `rusqlite::Result<()>`.

**Net** about 3 lines.

**Risk** Low, with the same kind of judgement call as R2-1: the alternative reading is that the
callers should *check* the row count rather than that the count should go. Both callers hold
`state.postgres_clusters` and have already read the record under it, so "no row" cannot occur;
and checking would mean inventing error text, which this round is not to do.

**Pinned by** `oi/handler/postgres/tests.rs::an_update_changes_priority_and_weight_and_announces_them`,
`::a_deleted_cluster_is_gone_and_its_data_held_under_its_key`,
`runtime/postgres/clusters.rs::a_second_cluster_of_one_name_is_not_recorded`.

---

## R2-4 — `requested_app` decides cluster-or-app twice, the second time by name shape

**Files** `crates/core/src/oi/handler/faults.rs:24-40`.

`AppName::from_app_or_cluster_key(raw)` makes the decision by `strip_prefix`; the error closure
then makes it again with `raw.starts_with(POSTGRES_CLUSTER_KEY_PREFIX)` to pick the noun. The
two must agree for the message to be right, and a `starts_with` on a name is the shape
AGENTS.md calls a red flag — harmless here (it only picks a noun), but it is what a future grep
in `etc/ci/` would catch.

**What to do** Decide once in `requested_app`:

```rust
let (noun, parsed) = match raw.strip_prefix(POSTGRES_CLUSTER_KEY_PREFIX) {
    Some(cluster) => ("cluster key", PostgresClusterName::new(cluster).map(|c| c.key())),
    None => ("app name", AppName::new(raw)),
};
parsed.map_err(|e| OiError::new(ErrorCode::RequirementsInvalid, format!("invalid {noun} {raw:?}: {e}")))
```

**Net** about 1 line. The cost is that `AppName::from_app_or_cluster_key` is then left with one
caller (`system/journal.rs:137`); it should stay where it is, as the one place that says what a
key is, with `requested_app` the only caller that also needs to know which branch it took.

**Risk** Low. Both message texts must come out byte-identical — the test asserts them in full.

**Pinned by** `oi/handler/postgres/tests.rs::a_malformed_key_or_app_name_is_refused_by_its_noun`
(full text, both nouns), `::faults_and_restarts_take_a_clusters_key`,
`system/journal.rs::owner_tests::values_naming_no_app_or_component_own_nothing`.

---

## R2-5 — the cluster's deployment name is spelled in two places

**Files** `crates/core/src/oi/handler/postgres.rs:46-47` (`const DEPLOYMENT: &str = "postgres"`,
used once, at `:525`) and `crates/core/src/runtime/postgres/definition.rs:31`
(`app.deployment("postgres")` inside `TEMPLATE`).

The restart bumps the restart generation for the deployment named by the handler's constant; the
deployment that exists is named by the template. If the template's name ever changed, the
restart would bump a generation for a deployment that does not exist and quietly do nothing —
the request would then wait out `RESTART_WAIT` and report `internal`.

**What to do** Move the constant to `definition.rs`, give the template a `@DEPLOYMENT@`
placeholder filled from it, and have the handler use `definition::DEPLOYMENT`. Substituting the
placeholder leaves the script text byte-identical, so the pinned text does not move. Keep the
record's values filled last, as `script`'s doc says.

**Net** 0 lines (one moved, one added, one removed).

**Risk** Low. Worth it for the single source, not for the size.

**Pinned by** `runtime/postgres/definition.rs::the_script_text_is_unchanged` (the bundle hash
rests on this text), `oi/handler/postgres/tests.rs::deleting_or_restarting_an_unknown_cluster_is_not_found`.

---

## R2-6 — derives nothing uses

**Files** `crates/core/src/runtime/apps.rs:283` (`AppKind`: `Debug` and `Clone` have no user —
`PartialEq`/`Eq` are used at `:566`, and the `cluster.clone()` at `:689` clones the name, not
the kind), `crates/core/src/runtime/postgres/clusters.rs:7` (`ClusterRecord`: `Debug` and
`PartialEq` have no user; `Clone` is used at `oi/handler/postgres.rs:348`).

**What to do** Trim to what is used. If a derive is kept deliberately for the cards that follow,
that is fine — but then it is kept deliberately.

**Net** 0 lines.

**Risk** None. The compiler says at once if either is wrong.

**Pinned by** Compilation.

---

## R2-7 — `podman_output` hard-codes the program and its caller slices it off

**Files** `crates/linux/src/podman.rs:933-957` (`podman_output`), `:1212-1217`
(`run_to_completion`, which passes `&podman_args(&spec)[1..]`), against `:747` (the PTY path,
which takes the program from `argv.remove(0)`).

`exec_argv` returns arguments without the program; `podman_args` returns them with it. The
shared runner takes the first shape, so the `run` caller slices. The slice has nothing on it
saying why, and the two `podman run` sites now disagree on where the program comes from.

**What to do** Say it: one line above the slice noting that `podman_args` includes `argv[0]`
and `podman_output` supplies the program itself. Having `podman_output` split the program off
the front is the other way, but then the `exec` caller has to prepend it, which is worse.

**Net** +1 line.

**Risk** None. Raised as S2 in round 1's review and left; recorded here so it is a decision
rather than an oversight.

**Pinned by** Nothing automated; argv, stdin, env and the `128 + signal` mapping were checked by
hand in round 1.

---

## R2-8 — `create_cluster` does its image work inline (costs lines; listed for the shape)

**Files** `crates/core/src/oi/handler/postgres.rs:241-416`, the image block at `:284-311`.

The function is 175 lines over eight stages: validate the request, take the clusters lock and
check the name is free, pull and probe the image, build the record, evaluate the definition,
prepare storage, commit, insert in the registry and announce. Each stage is short and they run
in order, so it reads straight through. The one stage with its own vocabulary is the image
block — pull, run the probe, parse, two version checks, two distinct refusals.

**What to do, if anything** Lift `:284-311` into
`fn base_image_facts(state: &OiState, image: &str, asked: Option<u32>) -> Result<ImageFacts, OiError>`.

**Net** about **+6 lines** (28 lines move, a 5-line signature and a 1-line call site appear).
It shortens `create_cluster` by 27 lines and lengthens the file. Take it only if the shape is
worth six lines; by the lines alone it is not.

**Risk** Low. The two refusal messages and the order (pull before probe, floor before
`major` mismatch) must stay exactly as they are.

**Pinned by** `::an_image_of_another_major_than_asked_is_refused`,
`::an_image_of_postgres_17_is_refused`,
`::an_image_whose_major_cannot_be_determined_is_refused_and_leaves_nothing`,
`::a_major_before_18_is_refused`.

---

# Already at its natural size

Each of these looks like a candidate under one of the lenses and is not one. Counted, not
asserted.

- **`persist_registration`** (round 1's R1, the half not done). The shared body is four
  statements; the signature needs seven parameters, and rustfmt gives each its own line at both
  call sites. Extracting it costs about **15 net lines**. It is still the right thing for the
  FK ordering invariant, but it is not a saving and should not be sold as one.

- **The socket-directory expression** (`oi/handler/postgres.rs:111`, `:204`, `:231`, `:493`;
  round 1's R10, not applied). A `fn socket_dir(state, name) -> PathBuf` is three lines and
  saves two three-line expressions and shortens two one-liners by nothing. **Net about 1 line.**
  Below the threshold.

- **The two wait loops** (`restart_cluster` and `delete_cluster`). A
  `wait_for(limit, impl FnMut() -> bool)` helper is 7-9 lines with its doc and saves about 8
  across the two call sites. **Net about 0**, and the two loops differ in what they do at the
  deadline (one reinstalls, one re-observes).

- **The event finder in the handler tests** (`oi/handler/postgres/tests.rs:83-86`, `:263-266`,
  `:326-329`; listed as A8a in round 1's ledger). Four lines each; a helper taking a matcher
  closure is seven lines and leaves one- or two-line call sites. **Net about 1 line.**

- **`EventSender` / `EventSenderWithActor` pairs** (`crates/protocol/src/events.rs:1199-1259`,
  `:1980-2017`). A pass-through layer by the letter of the lens, and the file's pattern for
  every event in it. Unchanged from round 1's reading.

- **`ctl`'s cluster `Logs` arm** (`crates/ctl/src/postgres.rs:93-104`, `:140-149`). The
  `follow` / `tail` / `json` argument trio is written out as five other `ctl` commands write
  it. Sharing it means a `#[command(flatten)]` struct across `apps.rs`, `op.rs` and
  `postgres.rs` — a repo-wide change, not this card's.

- **`clusters::by_key`** (`runtime/postgres/clusters.rs:96-98`) loads every cluster to find one.
  That is the point: it matches recorded names rather than parsing a key for its shape, which
  is what AGENTS.md requires, and the list is operator-sized.

- **`VolumeName::for_app`** (`runtime/identity.rs:179-186`) wraps its `&str` in
  `AppName::new_unchecked` to reach `name_component`. Taking `&AppName` instead would touch five
  call sites, two of which pass literals, and would **add** lines.

- **The actuator's cluster branch** (`system/actuator.rs:977-1000`). The two-element array and
  loop are shorter than two spelled-out inserts, because the `ResolvedExternalMount` literal is
  the bulk.

- **`AppKind` as a second copy of what `postgres_clusters` records.** State in two places by the
  letter of the lens; deriving it per call means a query per registry read. Settled in round 1.

- **`PostgresClusterRestarted::cause`** (`crates/protocol/src/events.rs:1232`), always
  `"operator"` at its one call site, with a doc naming a `base_image` cause that does not exist
  yet. Not proposed: it is an event body, and this round changes no wire shape.

- **`runtime/postgres/`'s file split**, **`paths.rs`**, **`state.rs` beside `probe.rs`**,
  **`ContainerSpec`'s 20-field literal in `probe_spec`**, **`with_postgres_sockets`'s
  argument**, **`ClusterRecord::created_at`** — all settled earlier; not reopened.

---

# Note on in-flight work

At the time of writing, `crates/core/src/oi/handler/postgres.rs` and its `tests.rs` carry an
uncommitted change adding `fn restarted(baseline: &mut Option<String>, now: Option<String>)`
(`postgres.rs:500-503`) and `::a_restart_not_seen_starting_from_a_known_server_waits_for_a_second_one`.

The helper takes `baseline` by `&mut` and never writes through it, so under the lens it is a
parameter nothing uses — but the new test cannot pass as the body stands: with `baseline = None`
and `now = Some("10:00")`, `now.is_some() && *baseline != now` is `true`, and the test asserts
`false`. The intent the test describes is that an unknown baseline adopts the first server to
answer and keeps waiting. That is live work, not a refactor finding; it is recorded here only so
a later reader does not take the unused `&mut` for dead weight and remove it.
