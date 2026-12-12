# Refactor round 1: P4 report

Package P4 (reconciler faults, infra startup and test builders), run after the six bug fixes in `round1-fixes.md`.
Checks before and after: `cargo fmt`, `cargo clippy -p seedling-core --all-targets` (no warnings), `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`, all clean.
Tests: `cargo test -p seedling-core --lib` passes in full at the end (3547 passed, 1 ignored).

## Entries

| Entry | Outcome | Commit | Net lines (product / test) |
|---|---|---|---|
| L12 guard | done | 915af94c | 0 / +72 |
| L12 | done | bcc245f1 | -32 / 0 |
| L13 guard | skipped | none | 0 / 0 |
| L13 | skipped | none | 0 / 0 |
| L5 | done, with its unit test | 4f4f4864 | -3 / +17 |
| L4 | test half done; product half already done by B2 | fa9d03cc | 0 / -4 |
| L3 | done | a8464bc0 | 0 / -19 |
| L6 | done, at three sites | c6cc6901 | 0 / -33 |
| L11 | done in part | ce384950 | 0 / -11 |
| L9 (`pods.rs` site) | skipped, already done by B5 | none | 0 / 0 |

**L12 guard.**
The ledger's form (extend the reconciler test, re-record the site volume as mappable, tick, assert the instance starts) cannot pass on the stub, which never shows a pod started through the actuator as running (see Findings).
The guard is a direct test of the two filers instead, as the image-pull fault test does: `a_withholding_fault_is_filed_once_and_cleared_only_for_the_instance_that_started`.
It files `external_volume_not_mapped` and `volume_not_mappable` for two instances twice, checks one fault each with its description, then clears for one instance and checks the other keeps both.
It passed before and after L12.

**L12.**
`file_withholding_instance_faults` now calls `file_instance_faults` and `clear_instance_faults`.
Fault rows and descriptions are unchanged; only the log wording on a failed database write changes, as the ledger says.

**L13 skipped.**
The guard cannot be built: the proxy's range is allocated after the resolver is brought up, and the resolver's startup makes a real HTTP health check that no test harness can answer, so every tick in tests stops at `resolver_failed` (it times out after 10 s) before reaching the proxy.
The `refuse_publish` knob was written and the test tried, then both were dropped, since an unused knob is dead code.
Without a guard the change was not made.
Doing it needs a test seam on the resolver's health check first.

**L5.**
`ActuateError::is_facility_failure` in `actuator.rs`, with the doc and `ACTU#failures-to-start` citation; the free function in `reconcile.rs` is gone and the arm in `pods.rs` is `Err(ref e) if e.is_facility_failure()` in the same position, its citation kept.
Unit test `only_an_unreadable_user_database_is_a_facility_failure` (undetermined is, exhausted and publish are not).

**L4.**
The B2 fix already made the sweep (`release_ended_ranges`) release through `self.actuator.release_id_range`.
The test half was done: `an_ended_sessions_range_is_released_once_its_container_is_gone` allocates through `reconciler.actuator.ensure_id_range`, and so does the pod-range test B2 added, which had the same shape.

**L3.**
`with_stub_containers` calls `with_stub_users` and drops the user database handle; `System::for_tests` already installs a default `StubUserDatabase`.

**L6.**
`TestOi::seed_unmappable_site_volume(dir, name)` in `oi/test_support.rs`, carrying the note that creation itself refuses such a path.
It replaces three hand-seeded records: the two in `oi/server.rs` (B3 added the second) and the one in `reconcile.rs`.

**L11.**
Done: the `held()` closure in `a_pod_holds_a_published_id_range_from_its_start_until_its_stop`, and `UNALLOCATED_ID_RANGE_HASH` made private.
Skipped: making `check_mounts_mappable` private, as the B3 fix shares it with app shells.

**L9 (`pods.rs`) skipped.**
The B5 fix (9a4fd1b7) already moved `starts_held_by_stale_instances`'s doc comment and citation back onto it, clear of `unfit_only_for_its_user_namespace`.

## Measurement

`git diff --numstat 915af94c^..HEAD -- crates` (before this report): 159 added, 172 removed, net -13.

| File | + | - | Product | Test |
|---|---|---|---|---|
| `oi/server.rs` | 6 | 46 | 0 | -40 |
| `oi/test_support.rs` | 25 | 0 | 0 | +25 |
| `system/actuator.rs` | 34 | 1 | +16 | +17 |
| `system/reconcile.rs` | 91 | 85 | -14 | +20 |
| `system/reconcile/faults.rs` | 2 | 34 | -32 | 0 |
| `system/reconcile/pods.rs` | 1 | 6 | -5 | 0 |
| Total | 159 | 172 | -35 | +22 |

The test column counts `test_support.rs` and the `#[cfg(test)] mod tests` bodies inside `actuator.rs`, `reconcile.rs` and `server.rs`, split from each commit's hunks.
Against the ledger's P4 estimate (product -61, tests +14), the shortfall is L13 (-9 product not taken), L4's product half and L11's second visibility change already done by the fixes, and the L12 guard costing more than estimated (+72 against +20).

## Findings (not fixed here)

- **Vacuous assertion in the unmappable-volume test.**
  `crates/core/src/system/reconcile.rs:7228-7241`, `a_pod_mounting_a_volume_that_cannot_be_id_mapped_is_held_with_a_fault`: `record(&oi, "app", Deployment, Some("web"))` creates a singleton displayed as `app-web`, while the reconciler starts the replica `app-web-<hex>`.
  `assert!(!container_exists(&oi, &web.display_name))` therefore always holds: a regression that started the container despite the fault would still pass, as long as the fault was filed.
  Fix: take the deployment's instance from `history::instances_for_app`, or from the fault's `instance_id`.
- **The stub never shows a pod started by the actuator as running.**
  `crates/core/src/system/stub.rs:727-731`, `StubProcessManager::start_transient` names the container after the unit less `.service`, giving `seedling-<display name>`, while the observer inspects `<display name>`.
  The container also carries no spec-hash label.
  In a reconciler test, a pod the actuator starts is next observed as "unit active, container not running": `container_start_failed` is filed and the unit is torn down.
  So no reconciler test can reach `unit_healthy`, nor the fault clearing that hangs off it.
  This is a gap in the test harness, not a product bug.
- **No test reaches the part of a tick after the resolver.**
  `crates/core/src/system/resolver/startup.rs:428` makes a real HTTP health check, so every full `tick()` in tests ends at `resolver_failed` once the 10 s `INFRA_ENSURE_TIMEOUT` (`reconcile.rs:64`) runs out.
  The proxy's range allocation, caddy bring-up and the fault handling for both go untested end to end.
