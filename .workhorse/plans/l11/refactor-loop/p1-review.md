# Package 1 review: `fef5ecd23..0ed10762c`

No behaviour change was found that a mesh process and daemon of this build can meet.
Counts: critical 0, suggestion 0, nit 4.
This was read through git only, and nothing was run.

## Nits

### 1. Nothing holds the event tags and `VARIANTS` together

`crates/protocol/src/events/mesh.rs`, `crates/core/src/runtime/mesh/control.rs` (`read_change`).

The tag of each kind is a hand-written `#[serde(rename = "Mesh...")]`, and the list of known kinds is `Mesh` plus the Rust name of the variant.
All 17 agree today.
If a later variant were `#[serde(rename = "MeshKeySealed")] Sealed { node_id }`, a report `{"type": "MeshKeySealed"}` without its `node_id` would fail to parse, would not be in `VARIANTS`, and would read as `Ok(None)`.
The daemon would then record its number as taken and the mesh process would delete it, where the old `Happened` gave an error and kept the report.
The report says there is "no list to keep in step", which holds for good reports only.
One test could close this: for each of `MeshChange::VARIANTS`, `serde_json::from_value::<MeshChange>(json!({"type": kind}))` either parses or fails with something other than an unknown variant.

### 2. `running()` now hands out a list that goes stale

`crates/core/src/runtime/mesh.rs`, `Mesh::running`.

It returned the version and start time only, and now returns the whole `Hello`, whose `replaced_libraries` is from when the process was reached.
On a host where a library is replaced afterwards, `running().replaced_libraries` stays an empty list while `replaced_libraries()` names the library.
No caller reads the stale one (`oi/handler/infra.rs` overrides it, and the rest read `version` and `started_at`).
The private field's comment says "as it was when reached", but the public method's does not, so a sentence there would be enough.

### 3. `strum` is pinned in two manifests that have to agree

`crates/protocol/Cargo.toml`, `crates/core/Cargo.toml`.

`seedling-core` imports `strum::VariantNames` to read a constant that `seedling-protocol` derives, so both have to resolve to the same `strum`.
Raising one of them to a new incompatible version would stop `read_change` compiling.
A workspace dependency would keep them as one.
Alternatively `seedling-protocol` could offer a small `MeshChange::is_kind(&str)`, which would also keep `strum`'s trait out of what `seedling-core` relies on.

### 4. `so.report(None, None::<MeshChange>)`

`crates/core/src/runtime/mesh/stub.rs` (`Pretence::report`), `crates/core/src/runtime/mesh/tests.rs`.

`impl Into<Option<MeshChange>>` spares the stub's callers a `Some`, and makes the one test that reports an unknown kind harder to read than `Happened::Unknown` was.
A short comment on that line would do.

## The differences the author lists

All are acceptable.

- **`null` is an unknown kind, where it was an error.** The daemon's reading matches what the mesh process now sends. The mesh process only ever writes a `MeshChange` to its own table, so a stored `null` (once `Garbled`, now passed on) cannot arise from it.
- **The daemon's own four kinds are accepted from the mesh process.** `forms::happened` cannot make any of them.
- **A number in place of a tag.** Nothing writes one. In range it picks a variant, as it did before by the old order; out of range it is an error.
- **Rows and processes with the old tags lose their events while `REVISION` stays 1.** This would matter had revision 1 shipped, since the reports are acknowledged and deleted. `crates/mesh` is not in the merge base with `origin/main`, so only development hosts could have such rows. If any of them matters, its mesh process should be replaced before its daemon is upgraded.

Two more of the same sort were found, equally out of reach.
A `what` written as an array with an unknown kind first (`["grew_wings", 3]`) read as unknown and is now an error.
A stored row with the same member twice was `Garbled` and now takes the last one, since it goes through a `Value`.

## What was tried and held

- **`read_change`.** A known kind with a missing member, a wrong node type, an unknown `reason`, no `type`, a `type` that is no string, and a `what` that is a string each still give an error. A report with no `what` at all is still an error, because serde's `deserialize_with` with no `default` does not take a missing `Option` as `None`. A null or absent `reason`, `invite_id` or `previous_node_id` reads as `None`, as before. An extra member is still ignored, on `MeshSecretRotated` too. The fields of the 13 shared kinds match one for one, and `PrimaryChanged` goes to `PrimaryIdentityChanged` as the old `change` had it.
- **`Mesh::record`.** The event is still published by `mesh_recorded` only after `store::record` has committed the number, an unknown kind still records the number with the same warning, and `watching.taken` moves only after both. A failure is logged and returned with the same text.
- **`watch` to `RwLock`.** Nothing subscribed to the channel, so there was no wake to lose. Its two writers and three readers are all accounted for. `is_out_of_reach` still files the fault before it writes, and `converse` still settles the faults, then sets `*reached`, then writes. Each reader takes an owned clone from `running()`, so no guard is alive at an `await`, including in the `Err` arm of `replace()` that asks for a `Hello`. The write guards end with their statements. `parking_lot` does not poison, and no code that can panic runs under the lock.
- **`replace()`.** The former process is read when the future is first polled, which is before `process.replace()` and with no `await` between it and where it was read before. The loop still notifies, checks and sleeps in that order, with the same comparison and the same 30 second limit. What a timeout says is unchanged.
- **The re-describe loop.** `sync_faults` calls `file_once` for every current fault, and `file_keyed` updates the text of one that is held. The removed update therefore always wrote what was already there. The events and the log lines come from `file_keyed` and are the same. The new test does fail if a held fault keeps its old text.
- **The JSON helpers.** The columns named in errors are the same in all three users (1 in the mesh store, 4 and 5 in the catalogue, 0 for both in the declarations). The error type and source are the same. The text of the `expect` differs in two users, and cannot be reached for strings.
- **`Infallible` and `Instance::default()`.** The first is matched the same way. Every member the second replaces was `None`.
- **The four rows cut from the handler's refusal table.** `what_makes_no_sense_is_refused` asks a real node for each: cancelling an unknown invite, dismissing the removal of an unknown node, leaving while alone, and ending former secrets when there are none, with the same codes. That the handler hands each method on is held by `THROUGH_IT` in `without_a_mesh_process_only_the_status_is_answered`, since a method missing from the match would give `not_found`. All of them share one arm, so one row for each code is enough. The author says "all six requests", which is right of the method and code, though the invite ID there is `nonsense` rather than `0`; neither names an invite.
- **The changed tests.** `happened()` now unwraps, so a report that its own process cannot name fails the test, which is stricter than before. The SQL in `two_processes.rs` looks for `MeshLeft`, which is what is stored. No other use of an old tag is left in the crates, docs, specs or CI scripts.
