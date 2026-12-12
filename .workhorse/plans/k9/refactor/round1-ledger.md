# Refactor round 1: ledger

Scope: `git diff e9ecbc0a...HEAD -- crates`, read at HEAD `773952b7`.
Sources: `round1-duplication.md` (D), `round1-reuse.md` (R), `round1-structure.md` (S), `round1-altitude.md` (A).
Every candidate was checked against the code; line numbers are at HEAD.
Savings are net: a new helper or a guard test counts against what it removes.
Nothing was run; the decisions rest on reading the code and the tests.

Tally: 11 Do, 3 Do with tests first, 15 Leave (overlapping candidates merged into one entry).
Estimated net: about -113 product lines and about -163 test lines (-237 removed, +74 of guard tests).

## Decisions

### Do

**L1. Translation tests: struct-update syntax over `base_spec()`** (D1)
`crates/core/src/system/translate/container/tests.rs`: ten full 22-field `ContainerSpec` literals, and `bare_spec()` (341-363) which is `base_spec()` with another network.
Write each as `ContainerSpec { <fields that differ>, ..base_spec() }`, keeping every differing value whether or not the test asserts it.
The duplication predates the branch; the branch added `id_range: None` to each.
Tests: -170. Risk: none to product; the tests are their own cover.

**L2. Delete the `Checking` wrapper** (D2a, R4, S8)
`crates/core/src/runtime/id_ranges/tests.rs` 210-239: a seven-method forwarding double whose one difference is calling `note_lock_state` before `publish`.
`FakeUsers::publish` calls `note_lock_state()` itself; `ensure_publishes_under_the_lock` uses `FakeUsers` directly.
Checked: no other test reads `published_unlocked`.
Tests: -25.

**L3. `with_stub_containers` built on `with_stub_users`** (D3, R3, S9, the harness half of A2)
`crates/core/src/system/reconcile.rs` 4770-4793 and 5817-5843 are the same body with one field swapped.
D3's form is the smallest: `with_stub_containers` calls `with_stub_users` and drops the user database handle.
Checked: `System::for_tests` already installs a default `StubUserDatabase` (`system.rs` 735-803), so the 12 existing callers get the same daemon.
Tests: -19.

**L4. The session sweep releases through `Actuator::release_id_range`** (D8, the one usable part of R2)
`reconcile.rs` 2591-2598 rebuilds the closure the reconciler already holds as `self.actuator.release_id_range`.
Checked: `ActuateError::IdRange` displays as `{source}` (`actuator.rs` 108), so the warning text is unchanged.
The test `an_ended_sessions_range_is_released_once_its_container_is_gone` (4850-4858) allocates through `reconciler.actuator.ensure_id_range`, as the test at 8361 does.
Product: -6. Tests: -4. Covered by that test.

**L5. One definition of "the user database could not be read"** (D5, R7, S2, part of A4)
`reconcile.rs` 1314-1326 (`is_facility_failure`) and the arm at `reconcile/pods.rs` 957-970 spell the same nested pattern, both citing `ACTU#failures-to-start`.
Move it to `ActuateError::is_facility_failure(&self)` in `actuator.rs`, with the doc and citation; the pods arm becomes `Err(ref e) if e.is_facility_failure() =>` in the same position.
The true branch is reached by no test at either site, and cannot be through the stub: an unreadable user database trips the facility gate first.
The pattern moves verbatim and is type-checked; add a unit test of the method (undetermined is true, exhausted and publish are false).
Product: -6. Tests: +6.

**L6. One helper seeding an unmappable bind site volume** (D7)
`crates/core/src/oi/server.rs` 1063-1082 and `reconcile.rs` 7114-7130 hand-seed the same record.
`oi::test_support::seed_unmappable_site_volume(&oi, dir, "share")`, carrying the note that creation itself refuses such a path.
Tests: -14.

**L7. Drop `HostUserDatabase::at`** (D9, part of S13)
`crates/linux/src/userdb.rs` 61-72; its only caller is `userdb/tests.rs` 3-10, a child module that can write the struct literal.
Product: -11. Tests: 0.

**L8. `libc::mount_attr` and `libc::MOUNT_ATTR_IDMAP` in place of the local copies** (R5)
`crates/linux/src/idmap_probe.rs` 18-28, used at 96-111.
Checked: libc 0.2.191 (the pinned version) defines both in `linux_uapi/linux/mount.rs`, with the same four `u64` fields.
The SAFETY comment names the libc type.
Product: -11. The only test of `probe`, `a_tmpfs_directory_is_mappable`, is ignored (root only), so run it by hand once where root is available.

**L9. Reattach doc comments and citations the branch detached** (D11, S1, R incidental)
Confirmed at all three sites:
- `crates/core/src/system/volume_store.rs` 30-45: `Mappability` sits between `VolumeStorage`'s doc with `// spec: ACTU#volume-storage` and the trait, so the trait has neither.
- `crates/core/src/system/reconcile/pods.rs` 1073-1084: `unfit_only_for_its_user_namespace` sits between `starts_held_by_stale_instances`'s doc with `// spec: UPD#replace-updates` and the function.
- `crates/core/src/system/caddy/startup.rs` 23-31: `id_range_marker` splits `CADDY_BLUE` from `CADDY_GREEN`.
Move each new item clear of the old doc block. Lines: 0. Run `etc/ci/check-spec-citations.sh` after.

**L10. `MAX_CONTAINER_ID` derived from `RANGE_SIZE`** (D12, R8, S14)
`crates/core/src/defs/container.rs` 233 restates `id_ranges::RANGE_SIZE - 1`; both are the spec's "IDs 0 to 65535" and change together.
`defs` already imports from `crate::runtime`, so no new layering.
The stub's `taken.add(0, 65536)` stays: it is the host's IDs, a different fact.
Lines: 0. Covered by `container_user_rejects_ids_above_the_mapped_range`.

**L11. Small tidies** (parts of D13, S11)
- `reconcile.rs` 7182-7216: a local `held()` closure for the two `recorded` lookups. Tests: -5.
- `actuator::UNALLOCATED_ID_RANGE_HASH` from `pub` to private, and `check_mounts_mappable` from `pub(crate)` to private; each is used only in its own file. Lines: 0.

### Do with tests first

**L12. Withholding faults through `file_instance_faults` and `clear_instance_faults`** (R1)
`crates/core/src/system/reconcile/faults.rs` 314-371 repeats both helpers at 1141-1206 of the same file.
Checked: `file_fault` derives the subject from `instance_id` (`runtime/faults.rs` 137), so clearing by key `(app, kind, instance hex)` clears the row the scan finds; fault rows and descriptions are unchanged.
Log wording changes on a failed database write only: "failed to file {kind}: ..." becomes "failed to file {kind} fault: ...", and the clear warning's field changes from `fault_id` to `instance`.
No test and no file under `docs/` depends on those lines, and the branch already changed them from their pre-branch text.
Guard first: no test covers the clearing of either kind, and none covers `external_volume_not_mapped` at all.
Extend `a_pod_mounting_a_volume_that_cannot_be_id_mapped_is_held_with_a_fault`, or add a sibling: after the fault is filed, re-record the site volume at a mappable path, tick, and assert the instance starts and `volume_not_mappable` is cleared.
Product: -40. Tests: +20.

**L13. The proxy's range: the `Result` goes into the caddy future** (D4; S3 and A4's `infra_range` rejected)
`reconcile.rs` 1812-1850 and 1876-1890: `proxy_range` is split into `proxy_base: Option`, threaded through `join!`, and matched back with an `unreachable!` arm.
Take D4's form: `async { let base = proxy_range?; Ok(timeout(.., ensure_caddy_running(.., base)).await) }`, then one match whose `Err(e)` arm logs and files as `(None, Err(e))` does today.
S3 and A4 propose a shared `infra_range` helper for the resolver and the proxy instead.
That moves the proxy's log and `caddy_failed` filing ahead of the pod and volume phase, and the two blocks differ in message and fault kind, so after L5 it saves nothing more; not taken.
Guard first: nothing makes the proxy's allocation fail.
Add a `#[cfg(test)] refuse_publish` knob to `StubUserDatabase` in the stub's existing `refuse_*` style, then a reconciler test: tick once so both infrastructure ranges exist, release the proxy's through the actuator, refuse publishing, tick, and assert `caddy_failed` names "cannot allocate the proxy's ID range" while `resolver_failed` is absent.
Product: -9. Tests: +30 (knob 8, test 22).
The knob is the same one the failing tests for bugs B1 and B2 need; whichever lands first adds it.

**L14. `Holder` as an enum** (S4; supersedes D10 and A6's strum derive)
`crates/core/src/runtime/id_ranges.rs` 36-129: `HolderKind` with hand-written `as_str`/`parse`, and `Holder { kind, id }` with an empty `id` standing for "the proxy" and "the resolver".
`enum Holder { Pod(String), Shell(String), Proxy, Resolver }` with `columns()` and `from_columns()` at the SQL boundary; keep the four constructor functions so the 11 call sites outside the module stay as they are.
The sweep at `reconcile.rs` 2568-2579 becomes `let Holder::Shell(id) = &range.holder else { continue };`.
D10's strum derive would shorten a type this entry removes, and `EnumString` would be the first use in a crate with 33 hand-written `as_str`.
Guard first: the tests round-trip holders through the same code in both directions, so nothing pins the stored strings.
Add `every_holder_is_recorded_under_its_stored_kind_and_id` in `id_ranges/tests.rs`: for the four holders, read `holder_kind, holder_id` with raw SQL (`pod`, `shell`, `proxy`, `resolver`; empty id for the last two) and assert each `Display`.
Product: -30. Tests: +18.

### Leave

**L15. One release sweep for every holder kind** (A1's sweep half)
It changes when a range is released, removes the eager releases, and changes bugs B1 and B2. It is a design for those fixes, not a refactor.

**L16. An `IdRanges` handle, or `ensure_on`/`release_on` helpers** (A1's handle half, R2, S7)
After L4, four sites remain (`actuator.rs` 870-892, `oi/shells.rs` 35-46 and 67-74), each with its own error mapping.
Two helpers cost about what they remove, and a handle adds construction in three places.
Revisit after B4's fix, which needs somewhere the OI can read the facility determination.

**L17. Merge `FakeUsers` into `StubUserDatabase`** (D2b, R12, A2's fake half)
The two differ on purpose: `FakeUsers::name_resolves` reads a separate `names` list and its `taken` is injectable, while the stub holds 0-65535 and resolves its publications.
The merge puts allocator-test knobs on a stub that non-test builds compile.
Revisit once L13's knob and the bug tests have shown which knobs the stub needs anyway.

**L18. `settle_id_ranges` pacing** (D6, S10, A4's `RetryGate`)
`RetryGate` is not equivalent: its staleness reset drops a range that keeps failing from the 300 s cap back to 5 s (R and S both confirm).
D6's single assignment saves about 5 lines; nothing covers `id_ranges_unpublished` or the pacing, and the guard costs about 25.
Revisit if B1's fix brings that test.

**L19. The range as its own label, out of the spec hash** (A3)
It changes container argv and labels, every spec-hash value, and how staleness is judged. Not a refactor.

**L20. One spec-hash pass yielding both hashes** (S6)
Blocked on B5: it would remove the swallowed second lookup, which is that bug's behaviour.
It also needs a reconciler test of a pre-user-namespace Job left to finish, which does not exist.

**L21. Merge the two withholding-failure channels** (S5)
`external_volume_failure(s)` and `volume_not_mappable_failure(s)` are parallel but plain; after L12 the wrappers are a few lines each.
`external_volume_not_mapped` has no test. Re-survey after L12.

**L22. Shared mappability refusal** (A5, S11)
Three sites (`actuator/pod.rs` 492-526, `oi/handler/volumes.rs` 314-339, `oi/shells/volume_session.rs` 215-239) map the outcomes to their own error type, code and wording; A5 changes the wording.
`VolumeStore::id_mappable` in place of `storage()` nets about 3 lines.
`UNPROBEABLE_COMPONENT` has no caller, so the undetermined arm is untested at all three.
B3's fix adds a fourth site; re-survey then.

**L23. `set_published(false)` before `delete`, and the `RECORD_PREFIX` alias** (S12)
The write changes stored data when the delete fails. The alias carries the LINUX citation where the allocator uses it.

**L24. `RangeError` as a snafu enum** (A6)
snafu needs struct variants, which rewrites every `RangeError::Undetermined(_)` pattern, and it gives the error a `source()` chain it does not have today.

**L25. `store_info` helper in `podman.rs`** (R6). About 3 lines, and it has to name a generated type.

**L26. `remove_if_present` in `userdb.rs`** (R9, part of S13). Two uses; nets a line or two.

**L27. `nix::sched::unshare`** (R10). A new crate feature for one call.

**L28. libc filesystem magic constants** (R11). About one line, with `c_long` casts.

**L29. Shared user/group enumeration loop, and a `publish_error` closure** (D13, S13, A6). The first adds a second safety argument to unsafe FFI no test reaches; the second saves two lines.

## Bugs (not refactors)

None of these is fixed by a package below.

**B1. A pod stop fails as a whole when unpublishing its range fails** (reported a; confirmed)
- Code: `actuator/pod.rs` 623-627, `self.release_id_range(..)?` as the last step of `stop_pod_instance`.
- Spec: ACTU#user-namespaces, "If publishing a range, or removing the publication of a released one, fails, the runtime MUST file `id_ranges_unpublished`, and MUST try again with ... an increasing delay"; FLT `stop_failed` is "stopping the instance fails".
- Scenario: `/run/userdb` cannot be written when a pod is scaled down. The unit, container, volumes and network are all removed, and the range is marked released, so `settle` will finish it. The stop still returns an error and `stop_failed` is filed. `stop_failed` clears on a later successful stop, and no later stop comes, because nothing of the instance is left to trigger one.
- Severity: suggestion.
- Smallest failing test: a reconciler test on `with_stub_users` with a `refuse_unpublish` knob: start a pod, refuse unpublishing, stop it; assert no `stop_failed` for the instance and that `id_ranges_unpublished` is filed by the next settle.

**B2. A pod range not released at stop is never released** (reported b; confirmed)
- Code: `actuator/pod.rs` 609-628 releases only when the stop-time re-read finds the unit and the container gone; `release_ended_session_ranges` (`reconcile.rs` 2568) skips every kind but `Shell`. No other call releases a pod's range.
- Spec: ACTU#user-namespaces lets a range be released "only once it has established that no supervised unit and no container of its holder exists", and assumes it then is. No sentence says the runtime MUST release it, so the fix should start with one.
- Scenario: the container inspect errors once during the stop of an anonymous Job. The network is removed, so the instance is never stopped again; its block stays recorded and its record stays published until a holder of the same display name starts.
- Severity: suggestion.
- Smallest failing test: stop a pod with the stub's inspect refusing once; tick again; assert `recorded(Holder::pod(..))` is `None`.

**B3. App shells skip the mount mappability check** (reported c; confirmed)
- Code: `oi/shells/session.rs` 1156-1213 builds the container with `job_spec`, bind mounts included, and goes from `ensure_session_range` to `exec` with no `id_mappable` call. Pods check at `actuator/pod.rs` 433 and volume shells at `volume_session.rs` 215.
- Spec: ACTU#volume-mounts, "The runtime MUST NOT mount a volume whose storage is on a filesystem that cannot be mounted through an ID mapping", and for an undetermined filesystem it must not start what mounts it.
- Scenario: a shell on a Job that mounts a bind site volume on NFS. The session allocates a network and a range and asks the container runtime to start the container; it fails, if at all, with the runtime's own error instead of naming the volume and filesystem.
- Severity: suggestion.
- Smallest failing test: beside `a_volume_shell_refuses_a_volume_on_an_unmappable_filesystem` in `oi/server.rs`, open an app shell on a job mounting the seeded unmappable volume; assert the session fails naming the filesystem and the stub runtime saw no exec.

**B4. Shell sessions start without consulting the facility determination** (reported d; confirmed)
- Code: `oi/shells.rs` 35-46 allocates straight from the OI; only `Reconciler::user_namespace_facilities_present` (`reconcile.rs` 2498) reads the facilities, and it shares nothing with the OI.
- Spec: ACTU#user-namespace-facilities, "The runtime MUST NOT start a range holder's container while either facility is missing or cannot be established"; the fault text itself says "no workloads, shell sessions, proxy or resolver will start".
- Scenario: the container runtime cannot map images without copying. `user_namespaces_unavailable` is filed and workloads are held, yet a volume shell or app shell opens and its image is copied for its range. An unreadable user database does stop a new session, through `RangeError::Undetermined`; a missing image facility or an unconsulted `/run/userdb` does not.
- Severity: critical.
- Smallest failing test: an OI test with the stub user database set unconsulted, one reconciler tick to make the determination, then open a volume shell; assert `internal` and no container.

**B5. A failed second hash lookup restarts a running Job** (from S6; confirmed)
- Code: `reconcile/pods.rs` 390-396: `spec_hash_without_id_range(..).ok().flatten()` turns an error into `None`, which `unfit_only_for_its_user_namespace` reads as "not exempt".
- Spec: ACTU#failures-to-start, "it MUST leave a running Job instance's to finish"; AGENTS.md, "could not determine" must not become a definite answer.
- Scenario: a Job started before user namespaces is running; the second pass's database read fails once; the Job is restarted as stale.
- Severity: suggestion.
- Smallest failing test: needs a fault-injection point on that read; failing that, a unit test once the decision takes a `Result` and treats `Err` as "leave it this pass".

**B6. A volume shell's range can be released before its container starts** (found while checking S's note on early returns; confirmed by reading, not reported by a survey)
- Code: `oi/shells/volume_session.rs` 312 allocates the range; the session is registered only in `begin_session` at 360, after two `conn.open_uni().await`. `release_ended_session_ranges` releases any shell range whose session is not registered and has no container.
- Spec: ACTU#user-namespaces, "The runtime MUST NOT start a container whose range it has not published" and a holder keeps its range while its container exists.
- Scenario: a reconciler iteration runs its sweep between the allocation and the registration. The range is released, the container then starts mapped onto a block that is unrecorded and unpublished, and the next holder can be given the same block.
- Severity: suggestion (a narrow window, but two holders on one range is what the feature exists to prevent).
- Smallest failing test: a `StubUserDatabase` publish hook that records whether the session is registered at publish time; open a volume shell and assert it was. App shells register first and are not affected.

Reported and not a bug: the early returns in `volume_session.rs` between allocation and exec leave the range to the sweep, which releases it on the next iteration.

Dependencies on fixes:
- L20 waits for B5.
- L15 is the candidate design for B1 and B2 and must not land as a refactor.
- L22 is re-surveyed after B3; L16 after B4; L18 after B1.
- L4 and L14 edit the sweep that B2's and B6's fixes will also edit. They change no behaviour there, so they do not wait, but land them before or after the fix, not alongside.
- L13's `refuse_publish` knob and B1's `refuse_unpublish` knob belong in the same place in `stub.rs`.

## Packages

In run order, by saving against risk.
P1, P2, P3 and P4 share no file and can run in parallel.
P5 shares `reconcile.rs` with P4 and must run after it.

### P1. Translate container tests
- Entries: L1.
- Files: `crates/core/src/system/translate/container/tests.rs`.
- Net: product 0, tests -170.
- Guard tests first: none.

### P2. Linux adapters
- Entries: L7, L8.
- Files: `crates/linux/src/userdb.rs`, `crates/linux/src/userdb/tests.rs`, `crates/linux/src/idmap_probe.rs`.
- Net: product -22, tests 0.
- Guard tests first: none; run the ignored `a_tmpfs_directory_is_mappable` as root once.

### P3. Docs, citations and constants
- Entries: L9 (the `volume_store.rs` and `caddy/startup.rs` sites), L10.
- Files: `crates/core/src/system/volume_store.rs`, `crates/core/src/system/caddy/startup.rs`, `crates/core/src/defs/container.rs`.
- Net: 0.
- Guard tests first: none.

### P4. Reconciler faults, infra startup and test builders
- Entries: L12, L13, L5, L4, L3, L6, L11, and L9's `pods.rs` site.
- Files: `crates/core/src/system/reconcile.rs`, `crates/core/src/system/reconcile/faults.rs`, `crates/core/src/system/reconcile/pods.rs`, `crates/core/src/system/actuator.rs`, `crates/core/src/system/actuator/pod.rs`, `crates/core/src/system/stub.rs`, `crates/core/src/oi/server.rs`, `crates/core/src/oi/test_support.rs`.
- Net: product -61, tests +14 (-42 removed, +56 of guards).
- Guard tests first: the `volume_not_mappable` clearing test (L12); the `refuse_publish` knob and the proxy allocation-failure test (L13). L5's unit test goes in with the method.
- Order inside: guards, then L12, L13, L5, L4, then the test-only entries.

### P5. ID-range lifecycle
- Entries: L2, L14.
- Files: `crates/core/src/runtime/id_ranges.rs`, `crates/core/src/runtime/id_ranges/tests.rs`, and the sweep in `crates/core/src/system/reconcile.rs` (after P4).
- Net: product -30, tests -7 (-25 removed, +18 of guard).
- Guard tests first: `every_holder_is_recorded_under_its_stored_kind_and_id` (L14).
