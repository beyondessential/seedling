# Round 1, altitude lens: user namespaces from scratch

Scope: `git diff e9ecbc0a...HEAD -- crates`. Line counts are approximate, product code unless marked.

Overall: about 2160 product lines; a from-scratch build of the same behaviour lands near 1800 to 1850, plus about 120 fewer test-support lines. Most of the branch is already at its altitude (`id_ranges.rs` core, `userdb.rs`, `idmap_probe.rs`, facility probing). The gap sits in four places where the code shows the order it was written in: three release paths for one rule, the range folded into three different hashes/labels, a hand-rolled retry gate, and two fakes of one trait.

## 1. ID range lifecycle

Branch: ~1100 (`runtime/id_ranges.rs` 550, `linux/userdb.rs` 295, call sites ~250: `actuator.rs` ensure/release 27, `actuator/pod.rs` 30, `oi/shells.rs` 45, session/volume_session ~40, `reconcile.rs` sweep 50 + settle 57).
From scratch: ~920.

What the branch has:
- The same closure `let users = Arc::clone(..); db.call(move |db| id_ranges::X(db, &*users, &holder))` written seven times (actuator x2, shells x2, reconcile x3), each with its own error mapping.
- Three release paths for the one rule "release only once no unit and no container of the holder is established to exist": inline at the end of pod stop (`pod.rs:604`), `release_session_range` called from three session exits, and the reconciler sweep `release_ended_session_ranges`, which exists because the eager shell path misses exits. Each has its own "is it gone?" probe (unit state + inspect by name; inspect by name; list by session label).
- A pod range whose stop-time probe did not say "gone" is, as far as I read, released by nothing later: the sweep skips every kind but `Shell`. Worth confirming; the design below closes it as a side effect.

Sketch:

```rust
// runtime/id_ranges.rs
#[derive(Clone)]
pub struct IdRanges { db: DbHandle, users: Arc<dyn UserDatabase> }
impl IdRanges {
    pub fn ensure(&self, holder: Holder) -> Result<u32, RangeError>;
    pub fn recorded(&self, holder: Holder) -> rusqlite::Result<Option<IdRange>>;
    pub fn release(&self, holder: Holder) -> Result<(), RangeError>;
    pub fn settle(&self, first: bool) -> rusqlite::Result<Vec<(IdRange, RangeError)>>;
    pub fn user_database_resolves(&self) -> Result<bool, String>;
    pub fn held(&self) -> rusqlite::Result<Vec<IdRange>>;
}
```

One handle built where `System` is, held by `Actuator`, `OiState` and `Reconciler`. Replaces `Actuator::ensure_id_range`/`release_id_range`, `shells::ensure_session_range`, and the seven closures.

Release as one sweep, the only release path:

```rust
// reconcile.rs
async fn release_gone_holders(&self, live_pods: &HashSet<String>) {
    for range in held {                    // read failure: warn, release nothing
        let gone = match range.holder.kind {
            Proxy | Resolver => continue,  // held for the runtime's life
            Shell => !self.shells.contains(id) && self.no_container_labelled(SESSION_ID_LABEL, id).await,
            Pod   => !live_pods.contains(id) && self.unit_gone(id).await && self.no_container_named(id).await,
        };
        // each probe is Result<bool, _>; Err keeps the range and warns
        if gone == Ok(true) { ranges.release(range.holder) }
    }
}
```

Replaces: the inline block in `pod.rs` stop, `release_session_range` and its three call sites, `release_ended_session_ranges`.
Smaller trims in `id_ranges.rs`: `RangeError` as a snafu enum (the crate already uses snafu) in place of the hand-written `Display`/`Error`/`From` (~35 to ~18); `HolderKind` with strum's `AsRefStr`/`EnumString` (already a dependency) in place of `as_str`/`parse` (~22 to ~4). The `published`/`released` columns and `finish_release` are the right shape and stay.
`userdb.rs`: the two enumeration loops in `enumerate_ids` are the same loop over `pw`/`gr`; one helper taking the set/get/end functions saves ~12. Otherwise at altitude.

Risk: medium. Release timing moves from "at stop/session end" to "next iteration" (spec-conformant: it says only when release is allowed, never when it must happen; the pool has ~28k blocks). `live_pods` must come from the same instance set the reconciler actuates, and a failed read of it must release nothing (absent is not deleted).
Pinned by: `a_pod_holds_a_published_id_range_from_its_start_until_its_stop` (needs a tick added after the stop), `an_ended_sessions_range_is_released_once_its_container_is_gone` (already sweeps), `id_ranges/tests.rs` for the store. No test pins the eager shell release at session end.
Saving: ~130 to ~160.

## 2. Getting a container onto its range

Branch: ~240 (`translate/container.rs` 59, caddy 43, resolver 48 incl. test, `actuator.rs` spec-hash split ~60, `pods.rs` Job exemption ~30).
From scratch: ~160.

What the branch has: "is this container on its holder's recorded range?" is answered three ways.
- Pods: the range is inside `ContainerSpec`, so inside the spec hash; a holder with no record gets the sentinel `UNALLOCATED_ID_RANGE_HASH`; the "leave a running Job" rule then needs a second full hash computation (`spec_hash_without_id_range` / `spec_hash_on(.., with_id_range)`) and `unfit_only_for_its_user_namespace` to subtract the range back out.
- Proxy: `id_range_marker` stored in `SPEC_HASH_LABEL`, which is not a spec hash there.
- Resolver: the range mixed into `config_hash`.

Sketch: make the range its own observed attribute.

```rust
// types.rs
pub const ID_RANGE_LABEL: &str = "seedling.id-range";
pub struct ContainerState { .., pub id_range: Option<u32> }   // parsed from the label; unparseable = None

// translate/container.rs
pub fn userns_args(base: u32) -> Vec<String>   // --uidmap, --gidmap, --label seedling.id-range=<base>
// podman_args: if let Some(b) = spec.id_range { args.extend(userns_args(b)) }
// spec_hash: hashable.id_range = None, as it already drops SPEC_HASH_LABEL

// one check, used by pods, proxy, resolver
pub fn on_recorded_range(observed: Option<u32>, recorded: Option<u32>) -> bool {
    matches!((observed, recorded), (Some(o), Some(r)) if o == r)
}
```

Pods: `spec_stale` is the hash alone; `userns_unfit = !on_recorded_range(..)`; replace when either holds, except a running Job that is only `userns_unfit`.
Replaces: `UNALLOCATED_ID_RANGE_HASH`, `spec_hash_without_id_range`, `spec_hash_on`'s flag, `SpecHashError::IdRangeRecord` (the read moves beside the observation and keeps its own error: an unreadable record is "cannot judge", not "unfit"), `unfit_only_for_its_user_namespace` and its test, `id_range_marker`, the `id_range` parameter of `config_hash` and its test.
A container from before this feature carries the same hash it always did and no label, so it is judged unfit for its namespace alone, which is the outcome today's subtraction reaches.

Infrastructure containers through `ContainerSpec`: not a candidate. `podman_args` adds `--log-driver=none`, `--ulimit`, a `/tmp` tmpfs and tmpfs in `--mount` form, and has no `--ip6`; routing caddy/resolver through it changes their argv for ~40 lines saved. `userns_args` + `volume_arg` shared is the right amount. (The two `start_slot` unit-unload wait loops are duplicates, but predate this branch.)

Risk: medium. Touches stale detection; the label is a claim like the hash label is, so no weaker than today. Stub runtimes must surface the label.
Pinned by: `translate/container/tests.rs` (argv), `config_hash_follows_the_id_range` (to be replaced by a test of `on_recorded_range` on the resolver path), the `unfit_only_...` unit test (replaced). I found no reconciler-level test of "a running Job in no namespace is left to finish"; add one before moving this.
Saving: ~70 to ~80.

## 3. Facility checks and failure classification

Branch: ~290 (`user_namespace_facilities_present` 55, `settle_id_ranges` 57, `is_facility_failure` 14, resolver/proxy range blocks ~55, `pods.rs` arms 42, `ActuateError` variants 30, `podman.rs` 35).
From scratch: ~225.

- `settle_id_ranges` hand-rolls a gate as `Option<(Backoff, Instant)>`, re-assigning the tuple on all three arms. `runtime::retry::RetryGate` (`should_attempt(now)`, `record_failure(now)`, `record_success()`) is that gate. With `range_settling: RetryGate` plus `ranges_marked: bool`, the function is ~35 lines. The three outcomes (clear / file / neither on unreadable records) stay as they are.
- The resolver and proxy blocks are the same six lines twice, and the proxy one threads `Result` + `Option` through the join to an `unreachable!`. One helper, same order of calls:

```rust
/// The holder's range, or None with the failure logged and, unless it is a
/// facility failure, filed as `kind`.
fn infra_range(&self, holder: Holder, kind: &'static str, what: &str) -> Option<u32>
```

The proxy arm becomes `None => None` with no tuple match. `is_facility_failure` becomes `RangeError::is_undetermined()` on the error itself, also used by the `pods.rs` arm that spells the same pattern out.
- `user_namespace_facilities_present`: at altitude. `Result<bool, String>` keeps undetermined apart from missing and the file/clear pairs are symmetric.
- `pods.rs` arms: three arms of log + `format!("error: <slug> {e}")`. They match the neighbouring arms' style; a `held_slug()` on `ActuateError` would save ~15 but splits the log wording from the arm. Leave.

Risk: low. Pinned by `a_missing_user_namespace_facility_files_its_fault_and_holds_starts`, `a_container_runtime_gone_mid_run_holds_starts_as_facilities_undetermined`, `no_workload_is_started_while_the_resolver_is_not_up`. Nothing pins the settle back-off spacing or `id_ranges_unpublished` at reconciler level; add one test (failing publish files, next tick inside the delay does not retry, success clears) before swapping the gate.
Saving: ~55 to ~65.

## 4. Mappability

Branch: ~340 (`idmap_probe.rs` 148, `volume_store.rs` 22, linux `volume_storage.rs` 30, `check_mounts_mappable` 38, `volumes.rs` 26, `volume_session.rs` 28, fault plumbing ~45).
From scratch: ~295.

The three refusal sites each spell out the same three-way match with their own wording. Put the refusal in one type:

```rust
// volume_store.rs
pub enum Unmappable {                    // Display: "is on a {fstype} filesystem, which cannot be ID-mapped"
    Filesystem { fstype: String },       //          "cannot tell whether its filesystem can be ID-mapped: {e}"
    Undetermined(std::io::Error),
}
impl VolumeStore { pub async fn require_mappable(&self, path: &Path) -> Result<(), Unmappable>; }
impl Unmappable { pub fn oi_code(&self) -> ErrorCode }   // RequirementsInvalid | Internal
```

The trait method keeps returning `io::Result<Mappability>` (the cache stores it). OI sites become `require_mappable(p).await.map_err(|u| OiError::new(u.oi_code(), format!("{subject} {u}")))`; the actuator maps the two variants onto its two `ActuateError` variants. Undetermined stays a separate variant end to end.
`idmap_probe.rs`, the per-device cache and `file_withholding_instance_faults` are at altitude.

Risk: low; error message wording shifts slightly. Pinned by `a_volume_shell_refuses_a_volume_on_an_unmappable_filesystem` (code + "nfs4"), `oi/handler/volumes/tests.rs`, `a_pod_mounting_a_volume_that_cannot_be_id_mapped_is_held_with_a_fault`. The unprobeable path (`UNPROBEABLE_COMPONENT`) should be checked for a test at each site first.
Saving: ~40.

## 5. Tests and doubles

Branch: ~1050 test lines; support code ~215 (`FakeUsers` + `Guard` + `Checking` ~120 in `id_ranges/tests.rs`, `StubUserDatabase` 70 in `stub.rs`, `with_stub_users` 25).
From scratch: ~95.

- `FakeUsers` and `StubUserDatabase` are two in-memory implementations of `UserDatabase`. Keep one, `StubUserDatabase`, with the knobs both need (`taken`, extra resolving names, fail publish / unpublish / reads, unconsulted) and a `published_unlocked` flag set inside `publish` itself. That removes `FakeUsers`, `Guard` and the 28-line `Checking` wrapper, which exists only to call `note_lock_state`.
- `with_stub_users` repeats `with_stub_containers`' body to swap one field. Have `with_stub_containers` build on `StubUserDatabase` and expose it (a fourth tuple element, or a small `StubHarness` struct).
- Path-component markers for stub storage are fine: no extra state, and they work through the OI.

Risk: low. Saving: ~110 to ~120 test-support lines.

## Observation outside the lens

Shell sessions call `ensure` directly from the OI and do not consult the facility determination; only the reconciler gate does. The spec's "MUST NOT start a range holder's container while either facility is missing" reads as covering them. Not a refactor; raise separately. `IdRanges` (A1) would be the place to hold the last determination if it is taken up.

## Ranked candidates

| | Candidate | Net saving | Risk |
| --- | --- | --- | --- |
| A1 | `IdRanges` handle + one release sweep for every holder kind (drops eager pod/shell releases and seven closures) | ~130-160 | medium (release timing; one test edit) |
| A2 | One fake `UserDatabase`; one stub harness builder | ~110-120 (tests) | low |
| A3 | Range as its own label/observed attribute with one `on_recorded_range` check; out of the spec hash, proxy marker and resolver hash | ~70-80 | medium (add a Job test first) |
| A4 | `RetryGate` in `settle_id_ranges`; `infra_range` helper; `RangeError::is_undetermined` | ~55-65 | low |
| A5 | `Unmappable` + `VolumeStore::require_mappable` for the three refusal sites | ~40 | low |
| A6 | snafu `RangeError`, strum `HolderKind`, shared pw/gr enumeration loop | ~40 | low |

Total: ~330-385 product lines (15-18%) and ~115 test-support lines. A1's handle half can land alone (low risk, ~45) if the sweep is not wanted.
