# Refactor round 1: structure

Scope: `git diff e9ecbc0a...HEAD -- crates`.
Lens: structure (pass-through layers, duplicated state, threaded parameters, misplaced types, error classification).
Line numbers are as of HEAD at survey time.
Ranked by saving against risk; the first three are zero-risk fixes to how the change was inserted rather than size wins.

## Candidates

### S1. Doc comments and spec citations detached by insertions (fix, not saving)

- `crates/core/src/system/volume_store.rs:30-45`: `Mappability` was inserted between the `VolumeStorage` trait's doc comment ("How the host stores volumes...") with its `// spec: ACTU#volume-storage`, and the trait itself.
  Rustdoc now joins both paragraphs onto `Mappability`, the trait has no doc, and the `ACTU#volume-storage` citation is on the wrong item.
- `crates/core/src/system/reconcile/pods.rs:1073-1085`: `unfit_only_for_its_user_namespace` was inserted between `starts_held_by_stale_instances`'s doc comment and `// spec: UPD#replace-updates` and the function.
  The helper now has both docs and both citations; `starts_held_by_stale_instances` has neither.
- `crates/core/src/system/caddy/startup.rs:23-31`: `id_range_marker` sits between `CADDY_BLUE` and `CADDY_GREEN`.

Becomes: move `Mappability` above the trait's doc comment; move the helper below `starts_held_by_stale_instances` (or above its doc block); move `id_range_marker` below the constants.
Saving: 0 lines. Risk: none (no code moves across items). `etc/ci/check-spec-citations.sh` should still pass. Tests: n/a.

### S2. One classification for "user database could not be read"

- `crates/core/src/system/reconcile.rs:1314-1323` (`is_facility_failure`) and `crates/core/src/system/reconcile/pods.rs:~955-970` (the `ActuateError::IdRange { source: RangeError::Undetermined(_), .. }` arm) express the same rule with two nested patterns.

Becomes: `impl ActuateError { pub(crate) fn is_facility_failure(&self) -> bool }` in `actuator.rs` beside the variant (citation `ACTU#failures-to-start` moves with it); pods.rs uses `Err(ref e) if e.is_facility_failure() =>`, kept in the same arm position.
Saving: about 8 lines. Risk: low; arm order must stay ahead of the catch-all. Tests: the resolver/proxy fault tests in reconcile.rs exercise the reconcile.rs callers; no test reaches the pods.rs arm with an unreadable user database.

### S3. Proxy range allocation: drop the `Option`-in-`join!` and the `unreachable!`

- `crates/core/src/system/reconcile.rs:1758-1777` (resolver) and `1810-1890` (proxy).
  The proxy path keeps `proxy_range: Result`, derives `proxy_base: Option`, wraps the caddy ensure in an `async { match proxy_base { Some => Some(..), None => None } }`, then re-joins both in `match (caddy_result, proxy_range)` with an `(None, Ok(_)) => unreachable!` arm.
  The resolver path repeats the same "log, file unless facility failure, bail" block with another fault kind.

Becomes: a helper `fn infra_id_range(&self, holder, fault_kind: &str, what: &str) -> Option<u32>` that allocates, logs, and files the fault unless `is_facility_failure` (S2); resolver uses it with `return true` on `None`; the proxy calls it before the `join!` and the caddy future becomes `async { match proxy_base { Some(base) => Some(timeout(..).await), None => None } }` feeding the existing `match caddy_result` directly (the `None => None` arm already exists).
Saving: about 20 lines, and the impossible state disappears.
Risk: low. The proxy's allocation-failure log and `caddy_failed` filing move from after the pods/volumes phase to before it in the same tick; fault text and kind are unchanged. Log messages are kept verbatim by passing them in.
Tests: `no_workload_is_started_while_the_resolver_is_not_up` and the facility tests cover the resolver path; no test makes the proxy's allocation fail.

### S4. `Holder` as an enum; drop `HolderKind` and its string round-trip

- `crates/core/src/runtime/id_ranges.rs:36-129`: `HolderKind` (enum + `as_str` + `parse`), `Holder { kind, id: String }` with four constructor functions, `id: String::new()` for proxy and resolver, `Display` testing `id.is_empty()`.
- Callers: `reconcile.rs:2568-2571` (`range.holder.kind != HolderKind::Shell` then `range.holder.id.parse()`), `row_to_range`, `insert`, `recorded`.

Becomes: `enum Holder { Pod(String), Shell(String), Proxy, Resolver }` with `fn columns(&self) -> (&'static str, &str)` and `fn from_columns(kind: &str, id: String) -> Option<Self>` used only at the SQL boundary; `short` and `Display` become plain matches; the sweep becomes `let Holder::Shell(id) = &range.holder else { continue };`.
Constructors `Holder::pod(..)` etc. can stay as one-liners to avoid touching call sites, or call sites switch to the variants.
Saving: about 35 lines.
Risk: low-medium; the stored strings (`pod`, `shell`, `proxy`, `resolver`, empty id) and `Display` output must match exactly. Unknown-kind rows must still yield `None` from `row_to_range` and still count in `held`.
Tests: `id_ranges/tests.rs` round-trips every kind through `recorded`/`all`; `record_names_are_prefixed_short_and_valid` covers `short`.

### S5. Merge the two withholding-failure channels in the pod update

- `crates/core/src/system/reconcile/pods.rs:60-64, 137-138, 288-289, 938, 991, 1363-1364, 1414-1419` and `crates/core/src/system/reconcile/faults.rs:273-310`: `external_volume_failure(s)` and `volume_not_mappable_failure(s)` are parallel `(ResourceInstance, String)` fields with parallel init, push and filing wrappers that differ only in the fault kind and description formatting.

Becomes: `withholding_failure: Option<(&'static str, ResourceInstance, String)>` on `PodInstanceResult` (an instance fails one way per pass) and `withholding_failures: Vec<..>` on `PodActuationUpdate`, with the external-volume description formatted at capture (the app is on `ResourceInstance`); `file_withholding_instance_faults` is called once per kind from one `file_withholding_faults` in a fixed order, replacing `file_external_volume_faults` and `file_volume_mappability_faults`.
Saving: about 20 lines.
Risk: medium-low; descriptions must be byte-identical, and each kind must still be cleared for `unit_healthy` instances even when no failure of that kind occurred this pass (iterate a fixed kind list, not the kinds present).
Tests: external-volume fault tests in reconcile.rs and `a_pod_mounting_a_volume_that_cannot_be_id_mapped_is_held_with_a_fault`.

### S6. One spec-hash pass yielding both hashes

- `crates/core/src/system/actuator.rs:915-1041`: `desired_spec_hash` and `spec_hash_without_id_range` both delegate to `spec_hash_on(.., with_id_range: bool)`.
- `crates/core/src/system/reconcile/pods.rs:386-397` calls the second for a stale running Job, which repeats the pod-network, external-volume, registry and restart-generation lookups; `unfit_only_for_its_user_namespace` (pods.rs:1081, test at 1643-1650) is an `Option` equality.

Becomes: `desired_spec_hash` returns `Option<DesiredSpecHash { hash: String, without_id_range: String }>`, built from the one `ContainerSpec` by hashing it with `id_range` set and cleared (sentinel `UNALLOCATED_ID_RANGE_HASH` stays as `hash` when no range is recorded); pods.rs compares `observed == Some(without_id_range)` inline; the bool parameter, the second public method, the helper and its unit test go.
Saving: about 25 lines (the three test call sites in reconcile.rs add `.map(|h| h.hash)`).
Risk: medium-low. Today a transient error in the second lookup is swallowed and the Job is restarted; afterwards both come from one lookup, so that race goes away. Every running instance hashes twice (cheap, no I/O).
Tests: thin. No integration test covers a pre-user-namespace Job being left to finish; worth adding one before this change.

### S7. Route the database-thread calls into `id_ranges` through one pair of helpers

- `crates/core/src/system/actuator.rs:867-892` (`ensure_id_range`, `release_id_range`), `crates/core/src/oi/shells.rs:32-75` (`ensure_session_range`, `release_session_range`), `crates/core/src/system/reconcile.rs:2449-2455, 2510-2513, 2590-2597`, plus tests at reconcile.rs:4851-4857, 8360-8366: each repeats `let users = Arc::clone(&driver.users); db.call(move |db| id_ranges::X(db, &*users, &holder))`.

Becomes: `id_ranges::ensure_on(db: &DbHandle, users: &Arc<dyn UserDatabase>, holder) -> Result<u32, RangeError>` and `release_on(..)`; the Actuator wrappers shrink to one line each (or go, with callers adding `.context(IdRangeSnafu)`), `ensure_session_range` becomes a `map_err` on it.
Saving: about 10 lines. Risk: low; messages are formed by the callers and stay. Tests: covered by the pod, session and sweep tests.

### S8. `ensure_publishes_under_the_lock`: drop the 26-line delegating wrapper

- `crates/core/src/runtime/id_ranges/tests.rs:208-240`: `Checking` re-implements every `UserDatabase` method to call `note_lock_state` before `publish`.

Becomes: `FakeUsers::publish` calls `note_lock_state` itself; the test asserts `published_unlocked` directly. Other tests publish outside the lock (republish paths) and set the flag, but none reads it.
Saving: about 25 lines. Risk: none to product code. Tests: the test itself.

### S9. Reconcile test helper duplication

- `crates/core/src/system/reconcile.rs:4771-4793` (`with_stub_users`) repeats `with_stub_containers` (5817-5843) with one field swapped, and its only caller ignores the container handle.

Becomes: `with_stub_containers` built on a private `stub_daemon(users: Arc<StubUserDatabase>)`, or `with_stub_users` returning `(TestOi, Arc<StubUserDatabase>, TempDir)` from that builder.
Saving: about 12 lines. Risk: none to product code.

### S10. `settle_id_ranges` pacer bookkeeping

- `crates/core/src/system/reconcile.rs:2441-2491`: `range_settling: Option<(Backoff, Instant)>` is `get_or_insert`ed, then each arm copies the `Backoff` out (`*backoff`) and reassigns the whole tuple.

Becomes: compute `let failed = !matches!(settled, Ok(ref f) if f.is_empty());`, update `backoff`/`due` in place once (`reset` and `due = now`, or `due = now + backoff.failed()`), then a match that only logs and files.
`RetryGate` in `runtime/retry.rs` looks like the natural fit but is not equivalent: its staleness reset drops the streak to the base delay once the gap reaches the cap, so the pacing would cycle instead of holding at 300 s. Not proposed.
Saving: about 5 lines. Risk: low. Tests: none on the pacing.

### S11. `VolumeStore::id_mappable` instead of exposing `storage()`, and a two-arm result

- `crates/core/src/system/volume_store.rs:180-183` adds `storage()` only so three callers can reach `id_mappable`: `actuator/pod.rs:489-525`, `oi/shells/volume_session.rs:213-239`, `oi/handler/volumes.rs:314-339`.
  Each matches `Ok(Mappable) => {}`, `Ok(NotMappable { fstype })`, `Err(e)`.

Becomes: `VolumeStore::id_mappable(&self, path)` delegating to the trait; optionally `Mappability` becomes the error side (`Result<(), NotMappable>` inside the `io::Result`) so each caller has two arms. `check_mounts_mappable` can also drop to private (only pod.rs calls it).
Saving: about 6 lines. Risk: low; messages stay at the callers. Tests: the three refusal tests (site volume, volume shell, pod) cover all three sites.

### S12. Dead write and pass-through constant in the allocator

- `crates/core/src/runtime/id_ranges.rs:493`: `finish_release` sets `published = 0` immediately before deleting the row. No reader looks at `published` on a released row (`mark_all_unpublished` filters `released = 0`, `settle` and `ensure` branch on `released` first, `user_database_resolves` filters `!released`).
- `id_ranges.rs:28-30`: `RECORD_PREFIX` only re-exports `reserved::ID_RANGE_RECORD_PREFIX`, with the same citation on both.

Becomes: drop the `set_published(.., false)` call; use the `reserved` constant directly in `record_name` and the tests.
Saving: about 5 lines. Risk: none for the first (same DB transaction outcome; a failed delete leaves a released row either way); none for the second. Tests: `release_removes_the_publication_then_the_record`, `a_release_whose_unpublish_fails_is_finished_by_settle`.

### S13. Linux userdb adapter small duplication

- `crates/linux/src/userdb.rs:65-74`: `HostUserDatabase::at` exists only for the child `tests` module, which can build the struct literal (private fields are visible to it). `parse_subordinate_ids` and `nsswitch_consults_systemd` are `pub` but used only in-crate.
- `userdb.rs:101-110, 281-291`: the remove-ignoring-`NotFound` match appears twice.
- `userdb.rs:173-210`: the user and group enumeration loops are the same shape.

Becomes: drop `at` (tests use a literal); a `remove_if_present(path)` helper; optionally a shared enumeration loop over `(setXent, getXent, endXent, id-of)`.
Saving: about 10 lines without the enumeration merge, about 18 with it.
Risk: none for the first two; medium for the enumeration merge (unsafe FFI, no test reaches real NSS). Recommend skipping the merge.

### S14. One constant for "a container's IDs 0 to 65535"

- `crates/core/src/defs/container.rs` `MAX_CONTAINER_ID: u64 = 65535`, `id_ranges::RANGE_SIZE = 65536`, and the stub's `taken.add(0, 65536)` (`system/stub.rs:~1305`) state the same fact three ways.

Becomes: `MAX_CONTAINER_ID` derived from `RANGE_SIZE`, stub uses `RANGE_SIZE`.
Saving: 0 lines. Risk: none. Nit.

## Checked and left as they are

- `published` and `released` columns versus the in-memory pacer.
  `released` is needed: a release interrupted after it is set is finished by `settle`, and nothing else would re-drive it for a stopped pod.
  `published` is reset by `mark_all_unpublished` on each run's first settle, so it is effectively per-run state; moving it into memory would need a set shared between the OI and the reconciler, which is more structure, not less. Doing `mark_all_unpublished` at daemon start instead of lazily in the reconciler would remove the `Option` first-run sentinel in `range_settling`, but it changes when ranges are republished (an OI `ensure` before the first tick would republish), so it is a behaviour change.
- Three ways of spotting a container on the wrong range (pod spec hash including `id_range`, resolver `config_hash` including it, proxy `id-range:{base}` label).
  Each follows how that container already recorded its configuration (full argv hash, existing config hash, none). A shared marker would not shorten any of them; folding caddy and the resolver onto `podman_args(ContainerSpec)` would, but that is a refactor of pre-existing hand-built argv, beyond this branch.
- `id_range` threaded through `ensure_caddy_running`/`ensure_resolver_running` → `start_slot`: one argument, two levels, and the alternative (allocating inside the startup modules) would couple them to the database. Kept.
  The resolver's `start_slot` takes both `config_hash` (which encodes the range) and `id_range` (needed raw for the argv); not redundant.
- `volume_arg(.., mapped)`: `mapped` is always `true` in caddy and the resolver, but `podman_args` passes `spec.id_range.is_some()`, and `spec_hash` relies on the unmapped form to reproduce pre-user-namespace hashes. Needed.
- `ContainerSpec.id_range: Option<u32>`: `None` is used for hashing (S6) and in tests; production starts always set it. Needed.
- `record_name`/`sanitise` in the allocator: the name is recorded before publication and checked with `name_resolves` during allocation, so it is part of allocation, not of the Linux adapter.
- `Mappability` in `volume_store.rs`: it is the `VolumeStorage` trait's return type, so the module is right (only its placement relative to the trait's doc is wrong, S1).
- `UserDatabase` surface: `uid_name` and `consults_published_records` serve only `user_database_resolves` (and tests). Folding them into one adapter method would move the "sample a published range" rule into each adapter; kept in core.
- Three "release once established gone" checks (pod stop: unit and container by name; shell end: container by name; reconciler sweep: container by `SESSION_ID_LABEL`). The OI path could use the label lookup and share the sweep's function, but the OI's log lines differ and dropping the OI path in favour of the sweep would delay releases; small gain, left.
- `ShellRegistry::contains`, `SESSION_ID_LABEL`, `maps_images_without_copying` plumbing through `Switchable`/`Unavailable`/stub: each is the minimum the trait pattern requires.
- `daemon/src/main.rs` `create_owner_only_dir`, `defs/container.rs` capability split, `idmap_probe.rs`, `podman.rs::supports_shifting`, `volume_storage.rs` probe cache, migration v94: no structural issue found.

## Outside this lens (noted, not ranked)

- `actuator/pod.rs:~620-628`: `release_id_range(..)?` in the stop path turns a failed unpublish into a failed stop, although the range is already marked released and `settle` will finish it. Worth a look from the correctness lens.
  The same block skips the release when the unit or container is not yet established gone (or the query fails), and no sweep re-drives pod releases the way `release_ended_session_ranges` does for shells, so such a range stays held until the holder starts again.
- App shell sessions (`oi/shells/session.rs`) do not run the mount mappability check that volume shells and pods run.
- Early returns in `volume_session.rs` between `ensure_session_range` and the exec (stream-open failures) leave the range for the reconciler sweep to release rather than releasing it in place.

## Totals

14 candidates, about 180 lines estimated net saving (about 165 without the risky enumeration merge in S13).
