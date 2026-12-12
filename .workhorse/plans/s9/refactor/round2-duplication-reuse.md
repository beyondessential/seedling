# S9 refactor round 2 — duplication and reuse

Scope: `git diff origin/workhorse/r9...HEAD -- . ':!.workhorse' ':!Cargo.lock'`, read as the
branch stands now (round 1's 18 commits applied, plus the uncommitted `restarted` helper in
`oi/handler/postgres.rs`).

Method, after round 1's lesson: every candidate below was costed by writing out the
replacement, letting rustfmt's line breaks fall where they will, and counting the new
signature and every call site against what comes out. Entries that came to zero or worse are
kept, with their counts, so round 3 does not re-derive them.

Round 1 picked this branch over thoroughly. Two candidates remain that pay, for about 6 lines
(10 if the optional site is taken). Everything else I found either counts to zero, is blocked
by the "no change to error text, request bodies, SQL text or the order of side effects" rule,
or was already ruled on in the round 1 ledger.

---

## Recommended

### C1 — `ExecOutput` built field by field at three new sites

**Files**

- `crates/core/src/oi/handler/postgres/tests.rs:35-39` (`probing`)
- `crates/core/src/system/stub.rs:149-153` (the stub's default one-shot output)
- `crates/core/src/runtime/postgres/image.rs:106-112` (the `output` test helper), with call
  sites at `:117`, `:147`, `:148`
- The type: `crates/core/src/system/types.rs:232-238`

All three spell out the same three fields for a run that succeeded and wrote nothing to
stderr. The branch introduced all three; `image.rs` went as far as writing a local helper for
it, which is the tell that the constructor belongs on the type.

**Replacement** — one constructor in `system/types.rs`, beside the struct:

```rust
impl ExecOutput {
    /// A run that succeeded, writing `stdout` and nothing to stderr.
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            exit_code: 0,
            stdout: stdout.into(),
            stderr: Vec::new(),
        }
    }
}
```

`&str` and `&[u8; N]` both satisfy `Into<Vec<u8>>`, so every site passes its literal
unchanged. `probing` becomes `containers.set_one_shot_output(ExecOutput::ok(probe));`; the
stub's initialiser becomes one line; `image.rs`'s `output` helper goes and its three call
sites read `ExecOutput::ok("…")` at the same length.

**Net lines** −5. Removed 16: 4 at `probing`, 4 at the stub, 8 for the helper and its blank.
Added 11 for the `impl` block. The `failed` literal at `image.rs:141` (exit 127) stays as it
is, as do podman's and the stub's `exec_command` general forms.

**Optional, a further −4**: `stub.rs:614-618` (`exec_command`'s empty success) is the same
three fields again, five lines, and becomes `Ok(ExecOutput::ok(""))`. It is pre-existing code
in a file the branch already edits; take it or leave it on how much diff widening is wanted.

**Risk** none. No behaviour, no message, no ordering; the struct keeps all its fields public
so nothing is forced through the constructor.

**Pinned by** `runtime/postgres/image.rs::a_debian_build_is_read`,
`::an_image_without_postgres_is_undetermined`,
`oi/handler/postgres/tests.rs::an_image_of_postgres_17_is_refused`,
`::an_image_whose_major_cannot_be_determined_is_refused_and_leaves_nothing`, and every handler
test that creates a cluster (they all run on the stub's default output).

### C2 — `VolumeStore::hold` and `hold_as` repeat the "display name is the volume name" rule

**File** `crates/core/src/system/volume_store.rs:366-389`.

The branch added `hold_as`, which is `hold_inner` with the volume name given separately. The
two now differ only in that argument, and each states independently that a plain hold's
display name is the volume's name.

**Replacement** — `hold`'s body becomes one line:

```rust
self.hold_as(name, name.as_str(), app, reason).await
```

**Net lines** −1. This is a tie, not a saving: it puts the "display name defaults to the
volume name" rule in one place, so a later change to `hold_inner`'s display argument cannot
move one and miss the other.

**Risk** none; the arguments reaching `hold_inner` are identical.

**Pinned by** `system/volume_store.rs` tests around `:806`,
`runtime/host/tests.rs:313`, and the app-volume hold path at `oi/handler/apps.rs:2308`.

---

## Counted and declined

These look like duplication or reuse and are not worth taking. The counts are the point: each
was written out before being costed.

### N1 — `set_phase` for the two phase transitions in the handler

`oi/handler/postgres.rs` `reinstall` and the `Uninstalling` transition in `delete_cluster` are
the same clone-two-handles-then-`db.call(transition_phase)` shape, 10 and 15 lines. A shared
`fn set_phase(state, key, phase, to) -> rusqlite::Result<()>` costs 13 lines (four parameters,
one of them an `Arc<Mutex<AppPhase>>`), leaves `reinstall` at 7 and the delete block at 5.
Removed 13, added 13: **net 0**. The signature is as long as the body it shares.

### N2 — one `app_priority` for the handler tree

`oi/handler/postgres.rs:78-80` and `oi/handler/apps.rs:2499-2503` both parse an `AppPriority`
and map the failure to `RequirementsInvalid` with `format!("{e}")` — identical text, so this
is legal under the message rule. A `pub(crate) fn app_priority` in `oi/handler.rs` costs 6
lines plus two imports; it removes 4 in `postgres.rs` and 3 in `apps.rs`. Removed 7, added 8:
**net +1**. A `From<InvalidAppPriority> for OiError` impl instead gets to about −2, at the
price of making the refusal implicit at both sites. Not worth either way.

### N3 — `ResolvedExternalMount::bind`

`system/actuator.rs` now builds `ResolvedExternalMount { source: MountSource::Bind(path),
read_only }` at three places (one new, in the cluster branch). A `bind(path, read_only)`
constructor is 10 lines once rustfmt splits the `Self` literal, and saves 3 at each site.
Removed 9, added 10: **net +1**.

### N4 — a `reach` or `socket_dir` helper in the handler

`observe` and `started_at` both read
`block_on(probe::reach(&state.driver.volume_store.postgres_socket_dir(&record.name)))`. A
`fn reach(state, record) -> Reach` is 6 lines and saves 2 at each site: **net +2**. Round 1
costed this the same way (D-6, Leave); recounted against the current code, unchanged.

### N5 — one test harness for the clusters that start created

`oi/handler/postgres/tests.rs` opens with `let oi = TestOi::new(); created(&oi);` seven times.
A `fn with_cluster() -> TestOi` is 7 lines with its doc and saves exactly 7, and `created`
still has to stay for the three tests that build on `TestOi::with_app`. **Net 0.**

### N6 — merging the two probe-refusal tests into a table

Round 1 ruled D-11 Leave; recounted here because the round 1 duplication report had estimated
−8. The two tests are 16 lines including the blank between them; the merged loop, with a case
label threaded through three assertions, is 15. **Net −1**, for two test names traded for one.
The earlier −8 was wrong.

### N7 — folding `oi/handler/volumes.rs`'s `run` onto `definition::block_on`

Still the fourth copy of `block_in_place(|| Handle::current().block_on(…))` in the handler
tree (`volumes.rs:18-20`, eight call sites). Deleting it is about −4 and carries no risk, but
`volumes.rs` is outside the card's diff and round 1 ruled it Leave (D-2) for that reason.
Noted for whoever next edits that file, not for this card.

---

## Blocked by the out-of-bounds rules

- **`create_cluster`'s "is the name taken" read and `existing`.** Both are
  `db.call(clusters::get)` with a different refusal. Sharing a lookup means one of "reading
  the cluster's record" and "reading the clusters' records" has to go. Round 1 reached the
  same place from the other direction (A4b).
- **The unreadable-priority refusal in `list_clusters` and `apps::list_apps`.** Same policy —
  refuse the whole request rather than default the level — reached in two shapes: the apps
  list checks every entry up front, the cluster list checks per record inside the loop. Either
  unification changes which app a failure names, and the message text with it.
- **`clusters::insert` spelling its column list out.** Round 1 took this (D-10) and reverted
  it. Recounted: `format!` with `{COLUMNS}` needs its own wrapping, so four lines of literal
  become four or five. **Net 0 to +1**, with the statement text identical either way. The
  revert was right.

## Looks alike, changes for different reasons

- **`delete_cluster` and `apps::uninstall_app`.** Both move an app to `Uninstalling` and wait,
  but `uninstall_app` holds the scheduler lock across the transition, refuses on an
  uninstall blocker, withdraws queued gate runs and ends shell sessions. A cluster has none of
  those. Sharing the transition would drag the admission decision along with it.
- **`stub.rs`'s and `volume_storage.rs`'s `give_to`.** One signature, deliberately different
  bodies (the host chowns; the stub only sets the mode). Round 1 said the same.
- **The four Postgres event variants and their two sender layers.** The file's house pattern,
  59 times over before this branch. Ruled out in round 1 and still right.
- **`run_to_completion` added to four `ContainerRuntime` impls.** Pre-existing trait fan-out,
  about ten methods wide already.
- **v94's two `backup_config_state` triggers.** 83 of these across the migrations; the house
  pattern, and migrations are immutable in any case.
- **`VolumeName::for_app` wrapping its `&str` in `AppName::new_unchecked` to reach
  `name_component`** (`runtime/identity.rs:182`). A free `name_component(&str)` in `names.rs`
  with the method delegating to it is +3 lines. The `new_unchecked` is doing real work there —
  a cluster key is not a valid `AppName` — so the wrap is not an accident.

## Re-affirmed from the round 1 ledger

Rechecked against the current code and still Leave, for the reasons recorded there: the event
macro, `Default for ContainerSpec`, a shared registration core, a typed cluster name in the
params structs, explicit nulls from the CLI, a shared `requirements_invalid`, folding
`paths.rs` away, merging `state.rs` into `probe.rs`, the local event finder in the handler
tests, the shared `confirmed` helper in the CLI, `TEST_BASE_IMAGE` across four test files, and
`with_postgres_sockets` taking the data directory.

One deserves restating because it reads as an obvious reuse and is not: **`crash_looping`
(`oi/handler/postgres.rs:87-94`) must keep reading every active fault of the key and filtering
in memory.** `faults::list_active_faults_in_scope` with `FaultScope::AppKind` would be the
narrower query, but an unreadable fault row of some other kind would then no longer fail the
read, and the cluster would be reported `running` instead of `unknown` — the exact shape
`docs/failure-modes.md` forbids. Leave it as written.
