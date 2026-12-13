# S9 refactor round 1 — duplication

Scope: `git diff origin/workhorse/r9...HEAD -- . ':!.workhorse'`, plus the immediate
neighbours a candidate reaches into (`oi/handler/apps.rs`, `oi/handler/volumes.rs`,
`oi/handler/definition.rs`, `system/journal.rs`, `ctl/src/tls.rs`).

Twelve candidates below. Ten are recommended, one (D-11) is recommended narrowly,
one (D-12) is recommended against. Recommended net saving: about 80 lines, or about
90 with D-11's narrow form. A further section records what looks duplicated but is
not, and should stay apart.

---

## D-1 — "app name or cluster key" is parsed in two places

**Files**
- `crates/core/src/oi/handler/faults.rs:20-45` (`requested_app`)
- `crates/core/src/system/journal.rs:146-156` (`app_or_cluster_key`)

Both strip `POSTGRES_CLUSTER_KEY_PREFIX`, validate the remainder as a
`PostgresClusterName`, and fall back to `AppName::new`. They differ only in the
error channel: the handler wants an `OiError` with a message, the journal wants
`Option`. Two copies of the key's shape sit outside the protocol crate that owns it,
and the mapping card will want a third caller.

**Replace with** one constructor in `crates/protocol/src/names.rs`, beside
`POSTGRES_CLUSTER_KEY_PREFIX` and `PostgresClusterName::key()`:

```rust
impl AppName {
    /// `raw` as an app's name, or as the key of a validly named cluster.
    pub fn from_app_or_cluster_key(raw: &str) -> Result<Self, InvalidName>
}
```

`faults.rs` becomes a registry lookup, one call and one `map_err`; it keeps the two
distinct messages by testing `raw.starts_with(POSTGRES_CLUSTER_KEY_PREFIX)` in the
`map_err` arm, so the wording does not change. `journal.rs` drops its function and
uses `.ok()` inline in `owner`.

**Net lines** about −8 (29 removed, ~11 of helper and ~10 of call sites added), and
the `/` and `_` knowledge drops from two crates to one.

**Risk to behaviour** low. The one thing to hold: the error *messages* in
`faults.rs` must stay as they are, and `journal.rs` must keep rejecting
`_postgres/../etc` — both are asserted.

**Pinned by** `names.rs::a_cluster_key_is_not_an_app_name`,
`names.rs::a_cluster_component_holds_no_slash_and_matches_no_app`,
`system/journal.rs::values_naming_no_app_or_component_own_nothing`,
`oi/handler/postgres/tests.rs::faults_and_restarts_take_a_clusters_key`.

---

## D-2 — three identical block-on helpers in `oi/handler`

**Files**
- `crates/core/src/oi/handler/postgres.rs:48-50` (`block`)
- `crates/core/src/oi/handler/volumes.rs:17-20` (`run`)
- `crates/core/src/oi/handler/definition.rs:50-53` (`block_on`, already `pub(crate)`)

Three names, one body: `tokio::task::block_in_place(|| Handle::current().block_on(f))`.
S9 added the third.

**Replace with** a single `pub(crate) fn block_on<F: Future>(f: F) -> F::Output` in
`crates/core/src/oi/handler.rs`, and `use super::block_on;` in the three modules.
Call sites: 8 in `postgres.rs`, 8 in `volumes.rs`, 2 in `definition.rs` — a rename
only.

**Net lines** about −8.

**Risk to behaviour** none; it is textually the same expression. The rename touches
`volumes.rs`, which S9 did not otherwise change, so it widens the diff; a narrower
form (`postgres.rs` using `definition::block_on` and leaving `volumes.rs` alone)
saves ~4 and leaves two idioms, which is worse. Take the full form.

**Pinned by** everything that exercises those handlers;
`oi/handler/volumes/tests.rs` and `oi/handler/postgres/tests.rs` both go through it.

---

## D-3 — the initial breaker run is recorded twice

**Files**
- `crates/core/src/oi/handler/postgres.rs:394-417`
- `crates/core/src/oi/handler/apps.rs:1574-1601`

Both build a `DefinitionRun::new(key, Run::new(bundle.hash(), &BTreeMap::new(),
Some(&app_seed), limits), generation, limits)`, clone the cipher and
`app.def.load_full()`, and `state.db.call(|db| tracked.record(db, &cipher,
Standing::Clear, error, &declared))`. The only difference is the error argument:
registration passes `script_error.as_ref()`, cluster creation passes `None` because
a built-in definition that fails to evaluate is an internal error raised earlier.

(The other two `DefinitionRun::new` sites, `runtime/apps.rs:670` and `:940`, compute
a standing from the breaker's state and are a different job — see "stays apart".)

**Replace with** one `pub(crate) fn record_initial_definition_run(state: &OiState,
key: &AppName, bundle: &Bundle, app_seed: &AppSeed, generation: u64, app: &App,
error: Option<&ScriptError>)` in `oi/handler/apps.rs`, called from both.

**Net lines** about −22 (52 removed, ~27 of helper plus two 3-line calls).

**Risk to behaviour** low–medium. `Standing::Clear` and the `None` error on the
cluster path must survive the move; passing the error through as a parameter rather
than hardcoding it keeps both call sites honest.

**Pinned by** `oi/handler/apps/tests.rs::removing_an_app_discards_its_breakers` and
the registration tests, plus
`oi/handler/postgres/tests.rs::a_created_cluster_is_listed_with_its_image_major_and_defaults`
(a cluster whose breaker row is wrong still lists, so this one is weak cover — worth
checking the breakers table directly in the apps tests if the extraction is taken).

---

## D-4 — the registry-entry phase is reached three ways

**Files** `crates/core/src/oi/handler/postgres.rs:101-107` (`observe`),
`:542-547` (`restart_cluster`), `:616-625` (`delete_cluster`).

Three spellings of `state.registry.read().get(key.as_str())` followed by something
about `entry.phase`: `.map(|e| e.phase.lock().clone())`,
`.is_some_and(|e| *e.phase.lock() == Installed)`, `.map(|e| Arc::clone(&e.phase))`.

**Replace with** one `fn phase_of(state: &OiState, key: &AppName) ->
Option<Arc<Mutex<AppPhase>>>`. `observe` reads `.map(|p| p.lock().clone())`,
`restart` reads `== Some(Installed)` after a lock, `delete` keeps the handle with
its existing `ok_or_else`.

**Net lines** about −6. Worth it less for the lines than because the three sites
then hold the lock for the same shape of moment.

**Risk to behaviour** none, provided the returned `Arc` is not held across the
`delete` wait any differently than today (it already is held).

**Pinned by** `oi/handler/postgres/tests.rs::a_cluster_runs_its_workloads_under_its_key_with_its_data_and_socket_bound`,
`::a_deleted_cluster_is_gone_and_its_data_held_under_its_key`,
`::deleting_or_restarting_an_unknown_cluster_is_not_found`.

---

## D-5 — `Reach::Accepting` is destructured in two places

**Files** `crates/core/src/oi/handler/postgres.rs:146-149` (the `version` for the
list) and `:521-529` (`started_at`).

Both match one field out of `Reach::Accepting { version, started_at }` and discard
the rest.

**Replace with** two accessors on `Reach` in
`crates/core/src/runtime/postgres/probe.rs`:
`pub fn version(&self) -> Option<&str>` and `pub fn started_at(&self) -> Option<&str>`.
`list_clusters` becomes `observation.reach.as_ref().and_then(Reach::version).map(str::to_owned)`;
`started_at` becomes one expression.

**Net lines** about −5.

**Risk to behaviour** none. Keep `started_at` a separate function from `observe`:
the restart loop polls it every 500 ms and must not take the registry lock and a
fault query on each pass (see "stays apart").

**Pinned by** `runtime/postgres/state.rs` tests (all five) and
`oi/handler/postgres/tests.rs::a_created_cluster_is_listed_with_its_image_major_and_defaults`
(asserts `version` is null when nothing answers).

---

## D-6 — the socket directory expression, four times

**Files** `crates/core/src/oi/handler/postgres.rs:110, 212, 239, 524` — all
`state.driver.volume_store.postgres_socket_dir(&record.name)` or the `&name` form.

**Replace with** `fn socket_dir(state: &OiState, name: &PostgresClusterName) ->
PathBuf`, taken alongside D-4 as part of one small "handles on a cluster" block at
the top of the module.

**Net lines** about −2. Small, but it removes the `state.driver.volume_store` reach
from four bodies and leaves one place to change when the shell card adds a second
consumer.

**Risk to behaviour** none.

**Pinned by** `oi/handler/postgres/tests.rs::a_cluster_runs_its_workloads_under_its_key_with_its_data_and_socket_bound`.

---

## D-7 — the `ClusterRecord` test fixture, twice, and the image string, five times

**Files**
- `crates/core/src/runtime/postgres/clusters.rs:110-120`
- `crates/core/src/runtime/postgres/definition.rs:110-120`
- plus the literal `ghcr.io/cloudnative-pg/postgresql:18.1-minimal-trixie` in those
  two, `oi/handler/postgres/tests.rs:12`, `runtime/backups/config/tests.rs` (the new
  test), and in prose in `system/stub.rs:150`.

The two fixtures are the same eleven lines modulo the name argument.

**Replace with**, in `crates/core/src/runtime/postgres.rs`:
`pub const TEST_BASE_IMAGE: &str` (or `#[cfg(test)] pub(crate)`) and
`#[cfg(test)] pub(crate) fn test_record(name: &str) -> ClusterRecord`. The two inline
test modules call it; the handler tests and the config-export test use the const.

**Net lines** about −12.

**Risk to behaviour** none (test-only).

**Pinned by** itself — the tests in `clusters.rs`, `definition.rs`,
`oi/handler/postgres/tests.rs` and
`runtime/backups/config/tests.rs::a_postgres_cluster_is_not_exported_as_an_app`.

---

## D-8 — "find the event of this variant" three times in the handler tests

**Files** `crates/core/src/oi/handler/postgres/tests.rs:83-87, 238-242, 301-305`.

Each is the same five lines: `std::iter::from_fn(|| events.try_recv().ok())`,
`.find(|e| matches!(e, OiEvent::X { .. }))`, `.map(to_value)`, `.expect(...)`.

**Replace with** a helper in `crates/core/src/oi/test_support.rs`. `OiEvent` is
`#[serde(tag = "type")]` with no rename, so the variant name is the tag and no macro
is needed:

```rust
pub fn next_event_of(rx: &mut Receiver<OiEvent>, kind: &str) -> Value
```

Each site becomes one line.

**Net lines** about −12 in scope. The same idiom appears nine more times in
`oi/handler/apps/tests.rs`, `oi/handler/backups/tests.rs` and
`runtime/backups/tests.rs`; converting those is out of scope but the helper should
be written so they can.

**Risk to behaviour** none (test-only). Keep the `expect` message distinct per call
so a failure still says which event was missing.

**Pinned by** the three tests themselves.

---

## D-9 — two idioms for building optional CLI params in one file

**Files** `crates/ctl/src/postgres.rs:101-111` (an array-of-pairs loop) and
`:119-125` (if-let per field). The if-let form appears five more times in
`crates/ctl/src/tls.rs` (239, 246, 266, 361, 512).

Same job, two shapes, three lines apart.

**Replace with** one helper beside `print_result` in `crates/ctl/src/main.rs`:

```rust
pub(crate) fn set_opt(params: &mut Value, key: &str, value: Option<impl Serialize>)
```

Both `Create` and `Update` then read as a run of `set_opt` calls.

**Net lines** about −6 in scope. `tls.rs` adopting it would save ~10 more; that is
outside S9 and should be left for whoever next edits that file.

**Risk to behaviour** none, as long as the helper still omits the key entirely for
`None` rather than writing `null` — the create handler uses `deny_unknown_fields`
with `Option` defaults, so a `null` would still deserialise, but `major: null`
vs absent should not start differing by accident.

**Pinned by** nothing automated — the CLI has no tests over these paths. This is the
one candidate whose correctness rests on reading it, so keep the change mechanical.

---

## D-10 — the insert's column list repeats `COLUMNS`

**File** `crates/core/src/runtime/postgres/clusters.rs:26` and `:45-47`.

`COLUMNS` already serves `get` and `list`; the `INSERT` spells the same seven names
again, in the same order, and `from_row` reads them positionally. Nothing is wrong
today, but the three lists must agree and only two are tied together.

**Replace with**
`&format!("INSERT INTO postgres_clusters ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(name) DO NOTHING")`.

**Net lines** about −1. Taken for the tie, not the lines.

**Risk to behaviour** none; the order is already identical. (The statement stays an
`ON CONFLICT ... DO NOTHING`, not an `INSERT OR REPLACE` — `etc/ci/check-insert-or-replace.sh`
and the house rule both bear on this, so do not "simplify" it further.)

**Pinned by** `clusters.rs::a_second_cluster_of_one_name_is_not_recorded`,
`::clusters_list_by_name`,
`runtime/backups/config/tests.rs::a_snapshot_reads_every_column_of_the_tables_it_reads`.

---

## D-11 — two probe-refusal tests share a harness (narrow merge only)

**File** `crates/core/src/oi/handler/postgres/tests.rs:149-165`
(`an_image_of_postgres_17_is_refused`, `an_image_whose_major_cannot_be_determined_is_refused_and_leaves_nothing`).

Both stand up `probing(...)`, call `create` with the same params, and assert
`requirements_invalid`.

**Replace with** one test over a table of `(probe output, spec citation)` rows,
keeping both `// spec:` lines above the table and the stronger "leaves nothing"
assertions (empty list, no registry entry) applied to every row — they hold for
both cases and currently only one checks them.

**Net lines** about −8.

**Risk to behaviour** none (test-only), but the readable failure is worth guarding:
give each row a label and pass it to every `assert_eq!` so a failure still names the
case.

**I recommend this merge and no more.** The other five refusal tests
(`a_cluster_needs_a_base_image_while_the_catalog_lists_none`,
`a_major_before_18_is_refused`, `an_image_of_another_major_than_asked_is_refused`,
`no_two_clusters_share_a_name`, `a_malformed_cluster_name_is_refused`) each name a
different rule, cite a different spec section, and three of them assert something
extra. Folding them into one table would trade five sentences that say which rule
broke for one that says "a refusal case failed", and would blur which spec section
each row serves. They stay apart.

---

## D-12 — `ContainerSpec` written out field by field (recommended against)

**Files** `crates/core/src/runtime/postgres/image.rs:30-53` (21 fields, 14 of them
empty or `None`) and `crates/core/src/oi/shells/volume_session.rs:363-395`.

A `#[derive(Default)]` on `ContainerSpec` plus `..Default::default()` would cut
`probe_spec` to about ten lines and trim the shell session's tail, saving ~12 in
scope.

**Recommended against.** `ContainerSpec` carries `extra_caps`, `writable_rootfs` and
`pids_limit`; a `Default` means the next field added to the struct takes a silent
default at every construction site rather than making each site decide. That is the
failure shape `docs/failure-modes.md` warns about, and with only two non-test
construction sites the lines are not worth it.

If the team does want it later, the form to take is an explicit
`ContainerSpec::hardened(name, image) -> Self` constructor that names the
security-relevant fields, with `..` struct update from it — not a derived `Default`.

**Pinned by** `runtime/postgres/image.rs` tests and
`system/translate/container/tests.rs` (which constructs specs field by field in
about fifteen places and would be the real beneficiary).

---

## Looks duplicated, stays apart

- **The four event variants and their sender methods** (`crates/protocol/src/events.rs:435-470`,
  `:1199-1260`, `:1980-2020`). The variant / `EventSender` method / `EventSenderWithActor`
  forwarder triple is the file's house pattern, repeated 59 and 54 times before S9.
  A macro covering only the four Postgres events would save perhaps 30 lines and
  leave the file with two idioms, so a reader of event number five must learn both.
  A macro covering all of them is a protocol-wide change S9 has no business making.
  Leave as written.

- **The lock-then-look-up preamble** in `create`, `update`, `restart` and `delete`
  (`postgres.rs:281-290, 473-474, 539-541, 613-614`). It looks like one helper
  returning `(guard, record)`, but the four differ in a way that matters:
  `create` looks up to prove *absence*, `restart` deliberately drops the guard
  before its 5-minute poll loop, and `delete` holds it to the end. A helper returning
  a guard makes the scope of each lock a thing you work out from the call site
  rather than read; the current four lines each are clearer. Two-ish lines saved
  against a worse read of the exact thing — the lock's extent — that the mapping
  card will have to reason about.

- **`observe` vs `started_at`** (`postgres.rs:100-118` and `:521-529`). Both probe
  the socket, but `observe` also reads the registry and runs a fault query, and
  `started_at` is called every 500 ms inside the restart loop. Merging them would put
  a database round-trip in a poll loop. Separate on purpose; D-5 shares only the
  destructuring.

- **`clusters::by_key` scanning the whole list** (`clusters.rs:83-85`). It looks like
  it should be a `WHERE` on a derived name, but the key is matched against recorded
  names rather than parsed for its shape, which is the house rule against
  `LIKE 'x%'` on runtime identities. Leave it; if the scan ever matters, the fix is
  a stored key column, not a prefix query.

- **`OiError::internal(format!("...: {e}"))`, nineteen times in `postgres.rs`.**
  `volumes.rs:22-24` has a `fn internal(what, e)` that would make them consistent,
  but almost every site already fits on one line either way, so the change is a
  wash in lines and a churn in the diff. Worth doing only if someone is editing
  those lines anyway.

- **`run_to_completion` added to four impls** (`linux/src/podman.rs`,
  `system/stub.rs`, `system/unavailable.rs`, `system/backends.rs`). The `Switchable`
  and `Unavailable` forwarders repeat a per-method shape about ten times each
  already. That is a pre-existing trait-fan-out cost, not something S9 introduced,
  and a macro over it is a separate change.

- **`give_to` in `linux/src/volume_storage.rs` and `system/stub.rs`.** Same
  signature, deliberately different bodies: the host chowns, the stub only sets the
  mode because a test runs as a user who cannot give files away. Not duplication.

- **`refuse` in `ctl/src/postgres.rs:82-85` and `ctl/src/canopy.rs:165-168`.**
  Canopy's takes a finished notice; Postgres's composes "Run again with --yes to
  {doing}". Merging them means one more parameter at five existing call sites in
  `canopy.rs` for two lines. Not worth it now; if a third module grows one, promote
  the Postgres form to `main.rs`.

---

## Noted in passing (not duplication)

`restart_cluster` (`postgres.rs:539-567`) binds a block's `(record, before)` tuple
to `record` and then immediately re-destructures it on the next line. Whoever takes
D-4 should fix the binding name while they are in there; it costs one line and reads
as a mistake today.
