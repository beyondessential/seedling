# Round 1: duplication and dead weight

Scope: `git diff e9ecbc0a...HEAD -- crates`.
Line numbers are at HEAD.
Savings are net: any new helper or guard test is counted against what it removes.

Ranked by saving against risk.

## D1. Full `ContainerSpec` literals in the translation tests (test only)

- `crates/core/src/system/translate/container/tests.rs`: full 22-field literals at 35-58, 84-106, 121-139, 154-172, 199-217, 243-264, 284-302, 314-332, 576-600, 625-643; `bare_spec()` at 341-363 duplicates `base_spec()` at 7-31 except `network`.
- The branch added `id_range: None` to each of them (12 one-line edits), which is the cost this duplication charges every new `ContainerSpec` field.
- Replace: write each as `ContainerSpec { <fields that differ>, ..base_spec() }`, keeping every value the test differs on (`name: "n"`, `image: "img"`, `network: "net"` and so on), and make `bare_spec()` either `ContainerSpec { network: "seedling-net".into(), ..base_spec() }` or drop it where no assertion reads the network.
- Saving: about 170 lines.
- Risk: none to product behaviour.
  The risk is a test silently changing what it checks: keep every differing value, including ones the test does not assert, and the argv each test builds stays the same.
  The spec-hash tests near 371-436 and 1128-1130 compare hashes with each other, never with literal digests, so they are unaffected.
- This duplication was there before the branch; the branch made it worse.

## D2. `FakeUsers` in the allocator tests duplicates `StubUserDatabase`, and `Checking` duplicates `FakeUsers` (test only)

- `crates/core/src/runtime/id_ranges/tests.rs` 11-88 (`FakeUsers`, `Guard`, its `UserDatabase` impl, `note_lock_state`) and 208-235 (`Checking`, a forwarding wrapper whose one difference is calling `note_lock_state` in `publish`).
- `crates/core/src/system/stub.rs` 1268-1338 (`StubUserDatabase`): the same in-memory publish map, the same `uid_name` search, the same `consults_published_records` toggle.
- D2a (smallest step): call `self.note_lock_state()` at the top of `FakeUsers::publish` and delete `Checking`; `ensure_publishes_under_the_lock` uses `FakeUsers` directly.
  No other test reads `published_unlocked`, so publications made outside the lock by `settle` or by the republish path of `ensure` change nothing.
  Saving: about 28 lines.
- D2b (the full merge): add `#[cfg(test)]` knobs to `StubUserDatabase` in the existing `refuse_*` style (fail publish, fail unpublish, and lock tracking: a guard that clears a flag on drop, plus a "published while unlocked" flag), then delete `FakeUsers`.
  The tests switch from reading `users.published` directly to trait calls: `name_resolves`/`uid_name` to check, `publish` to pre-seed a resolving name (`ensure_skips_a_block_whose_name_already_resolves`), and `unpublish` to drop a publication behind the allocator's back.
  `fail_taken` maps onto the existing `set_unreadable` (`taken` fails first, so `ensure` still returns `Undetermined`).
  The stub's `taken` always holds IDs 0 to 65535, which sit below the pool, so no expected base changes.
  Saving: about 60 lines (including D2a).
- Risk: none to product behaviour (only `#[cfg(test)]` additions to the stub).
  The allocator tests in this file are the coverage, and they keep passing or fail loudly.
- Side benefit: D4 and D6 then have a way to make `ensure` fail with `Publish` inside a reconciler test, for a guard test.

## D3. `with_stub_users` repeats `with_stub_containers` (test only)

- `crates/core/src/system/reconcile.rs` 4770-4793 (`with_stub_users`) and 5817-5843 (`with_stub_containers`): the same stub container runtime, process manager, `System::for_tests` and `TestOi`, except that the first swaps in a held `StubUserDatabase`.
- Replace: `fn with_stub_containers() -> ... { let (oi, containers, _users, dir) = with_stub_users(); (oi, containers, dir) }`.
  Both leave a default `StubUserDatabase` in place, so every existing caller gets the same daemon.
- Saving: about 19 lines.
- Risk: none.

## D4. The proxy's range goes into the caddy future as an `Option`, then is matched back out with an `unreachable!`

- `crates/core/src/system/reconcile.rs` 1812-1850 (`proxy_range`, `proxy_base`, an `async { match proxy_base { Some(..) => Some(..), None => None } }`) and 1876-1890 (`match (caddy_result, proxy_range)` with an `(None, Ok(_)) => unreachable!` arm), plus the extra `Some(..)` layer on every arm after it.
- Replace: move the `Result` into the future, `async { let base = proxy_range?; Ok::<_, ActuateError>(tokio::time::timeout(.., ensure_caddy_running(.., base)).await) }`, then match `caddy_result` once: `Err(e)` logs and files exactly as the `(None, Err(e))` arm does today, and `Ok(Ok(Ok(ensured)))`, `Ok(Ok(Err(e)))` and `Ok(Err(_))` are the three existing arms.
  This removes `proxy_base`, the `Option` layer, the `None => None` arm and the `unreachable!`.
  The log line and fault are still emitted after the join, in the same order as today.
- Saving: about 9 lines.
- Risk: low; the change is mechanical.
  No test covers the path where the proxy's range cannot be allocated.
  A guard test, built on D2b's fail-publish knob and asserting that `caddy_failed` names "cannot allocate the proxy's ID range", would cost about 20 lines.

## D5. The "user database undetermined" classification is written twice

- `crates/core/src/system/reconcile.rs` 1311-1324 (`is_facility_failure`, a `matches!` on `ActuateError::IdRange { source: RangeError::Undetermined(_), .. }`) and `crates/core/src/system/reconcile/pods.rs` about 955-970 (an arm repeating the same pattern).
  Both carry `// spec: ACTU#failures-to-start` and change for the same reason.
- Replace: make it a method, `ActuateError::is_user_database_undetermined(&self) -> bool`, in `actuator.rs` next to the variant, carrying the citation.
  The pods arm becomes `Err(ref e) if e.is_user_database_undetermined() => { .. }` in the same position, so arm order and precedence stay the same.
- Saving: about 6 lines.
- Risk: low.
  No test reaches the pods arm, which formats `user_database_undetermined`, and no test reaches the resolver or proxy paths either.

## D6. `settle_id_ranges` writes `range_settling` in all three arms

- `crates/core/src/system/reconcile.rs` 2441-2490: `get_or_insert`, then `self.range_settling = Some((*backoff, ..))` in each arm.
- Replace: `let (mut backoff, _) = self.range_settling.unwrap_or((Backoff::new(..), now));`, have each arm evaluate to its `due` (`now` after a reset, `now + backoff.failed()` otherwise), and assign once after the match.
  `Backoff` is `Copy`, so nothing borrows `self` across the fault calls.
- Saving: about 5 lines.
- Risk: low.
  No test covers `id_ranges_unpublished` filing or the pacing.
  A guard test via D2b's fail-unpublish knob would cost about 20 lines.

## D7. Two tests hand-seed the same unmappable bind site volume (test only)

- `crates/core/src/oi/server.rs` 1063-1082 and `crates/core/src/system/reconcile.rs` 7114-7130: create `<tmp>/stub-unmappable/share`, build a `SiteVolumeDef::Bind`, then `site_volumes::create` through `oi.state.db`.
- Replace: one `oi::test_support` helper, `seed_unmappable_site_volume(&oi, dir, "share")`, whose doc carries the "recorded as one made before the filesystem changed, as creation refuses such a path" note.
- Saving: about 14 lines.
- Risk: none.

## D8. `release_ended_session_ranges` re-implements `Actuator::release_id_range`

- `crates/core/src/system/reconcile.rs` 2591-2598 (`Arc::clone(&self.driver.users)`, a `db.call` of `id_ranges::release`) against `crates/core/src/system/actuator.rs` 884-894, which the reconciler already holds as `self.actuator`.
- Replace: `if let Err(e) = self.actuator.release_id_range(range.holder.clone()) { warn!(..) }`.
  `ActuateError::IdRange` displays as `{source}`, so the warning text stays the same.
- Same for the test `an_ended_sessions_range_is_released_once_its_container_is_gone` (4850-4858), which builds its two ranges with a hand-rolled `db.call(ensure)` and can use `reconciler.actuator.ensure_id_range(Holder::shell(..))`, as the gate test at about 8361 already does.
- Saving: about 8 lines.
- Risk: none; the `an_ended_sessions_range…` test covers it.

## D9. `HostUserDatabase::at` has only a test caller

- `crates/linux/src/userdb.rs` 61-72; called only by `userdb/tests.rs` 3-10.
- Replace: delete `at`; `tests.rs` is a child module, so its `db()` can build the struct literal from the private fields.
- Saving: about 11 lines.
- Risk: none.

## D10. `HolderKind::as_str`/`parse` by hand while `strum` is already a dependency of core

- `crates/core/src/runtime/id_ranges.rs` 50-68.
- Replace: `#[derive(strum::EnumString, strum::IntoStaticStr)] #[strum(serialize_all = "lowercase")]`, keep `as_str` as `self.into()` so callers stay the same, and have `row_to_range` use `kind.parse().ok()`.
  These strings are the stored `holder_kind` values, so add a round-trip guard test over all four variants (`pod`, `shell`, `proxy`, `resolver`).
- Saving: about 6 lines net of the guard.
- Risk: low with the guard, but a mismatch would orphan recorded ranges, so it is not worth doing without it.
- AGENTS.md prefers small dependencies to hand-rolled code; `EnumString` would be its first use in core.

## D11. Doc comments and citations the branch detached (no line saving)

New items were inserted between an existing item's doc comment and the item itself, so the old doc and its `// spec:` citation now attach to the new item:
- `crates/core/src/system/reconcile/pods.rs` 1073-1084: the doc of `starts_held_by_stale_instances` and `// spec: UPD#replace-updates` now sit above `unfit_only_for_its_user_namespace`.
- `crates/core/src/system/volume_store.rs` 30-44: the doc of `VolumeStorage` and `// spec: ACTU#volume-storage` now sit above `Mappability`, and the trait has no doc.
- `crates/core/src/system/caddy/startup.rs` 22-30: `id_range_marker` splits `CADDY_BLUE` from `CADDY_GREEN`.
- Fix: move each new item above the old doc comment (or below the old item).
- Saving: 0 lines.
- Risk: none; this restores citation placement that AGENTS.md and the citation checker rely on.

## D12. The mapped-ID limit is defined twice (no line saving)

- `crates/core/src/defs/container.rs` 233 `MAX_CONTAINER_ID: u64 = 65535` restates `id_ranges::RANGE_SIZE - 1`.
  Both describe the IDs a container's user namespace maps, and they change together.
- Replace: `const MAX_CONTAINER_ID: u64 = crate::runtime::id_ranges::RANGE_SIZE as u64 - 1;`.
- Risk: none.

## D13. Smaller items

- `crates/core/src/runtime/id_ranges.rs` 462-470 and 486-492: `publish` and `finish_release` build the same `RangeError::Publish { name: range.record_name.clone(), source }`; a `fn publish_error(range) -> impl FnOnce(io::Error) -> RangeError` saves about 2 lines.
- `crates/linux/src/userdb.rs` 173-210: the user and group enumeration loops are the same shape. A generic `unsafe fn enumerate<T>(set, get, end, id, what)` saves about 4 lines, at the price of a second safety argument for function pointers. Not recommended.
- `crates/core/src/system/reconcile.rs` 7182-7216: `a_pod_holds_a_published_id_range…` clones `holder` into `lookup` twice for `db.call(recorded)`; a local `held()` closure, like the one in 4878-4885, saves about 5 lines.
- Visibility left wider than its use: `actuator::UNALLOCATED_ID_RANGE_HASH` is `pub` but used only in `actuator.rs`; `StubUserDatabase::set_unconsulted`/`set_unreadable` are `pub` and not `#[cfg(test)]`, unlike the stub's other test knobs. Saving: 0 lines.

## Considered and rejected

- Three `Mappability` match blocks (`actuator/pod.rs` 492-526, `oi/handler/volumes.rs` 314-339, `oi/shells/volume_session.rs` 215-239).
  Each maps to its own error type, code and audience (a pod fault, an OI request error, a volume-shell error) and would change for different reasons.
  A shared `Result` adapter would still leave two arms at each site and nets about zero.
- Releasing session ranges in three places: `oi/shells.rs` `release_session_range` (inspect by container name), the reconciler sweep (list by session-id label), and the pod stop in `actuator/pod.rs` 607-630 (unit and container both gone).
  Each rests on different evidence that the holder is gone.
  The sweep does not cover the shells' path, because `ShellRegistry::detach` keeps the session registered.
- One `id_ranges` helper on `DbHandle` for the `Arc::clone(users)` + `db.call(ensure|release)` pairs (`Actuator` ×2, `oi/shells.rs` ×2).
  The helper costs about as many lines as it removes; D8 takes the one call site that can use the existing wrapper.
- One "range allocation failed" helper for the resolver (1760-1775) and proxy (1876-1886) arms.
  The log messages differ and the fault kinds differ, so it nets about zero after D5.
- The proxy's ID-range label marker against the resolver's ID range in its config hash.
  The proxy had no spec hash to fold the range into, while the resolver did, so each follows its slot's existing fitness check.
- The `mapped` flag of `volume_arg` and the `id_range: None` path of `podman_args`.
  `spec_hash` hashes `podman_args`, and `spec_hash_without_id_range` needs the unmapped argv to recognise containers from before user namespaces, so this path is live.
- `spec_hash_on(.., with_id_range)` behind two public wrappers: both are used, and the flag is the smallest way to share the body.
- `sanitise` in `id_ranges.rs` against `sanitise_name` in `volume_session.rs`.
  The rules differ (login names against container names), and so do the reasons they would change.
- `set_published(db, base, false)` in `finish_release` before `delete`.
  Nothing reads `published` on a released row, so the line is removable.
  It keeps the crash-recovery record truthful if the delete fails, so keep it.
- The cleanup in `ensure` after a failed publication, against `finish_release`.
  The two handle errors differently: one logs and returns the publish error, the other returns the unpublish error.
- `checked_add` in `choose_block`: it cannot overflow with the current pool bounds, but it is cheap and clear.
- A "remove, ignoring NotFound" helper in `userdb.rs` (two uses): nets about one line.
- Destructuring `id_map_args` in caddy and the resolver: both build a `vec!` literal, and restructuring them to use `extend` would cost more than it saves.
- `TakenIds::new()` beside `Default`: harmless, and it reads better at call sites.
- The `RECORD_PREFIX` alias of `reserved::ID_RANGE_RECORD_PREFIX`: it carries the LINUX citation where the allocator uses it.

## Totals

13 candidates (D1-D13).
Estimated net saving is about 330 lines, of which about 300 are in tests; D1 alone is about 170.
Optional guard tests for D4 and D6 would take back about 40.
