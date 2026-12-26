# Package 1 report: the events seam and the daemon's view of the process

Lines are those a commit removed and those it added, so net is what the tree lost.
Generated `Cargo.lock` lines (one added) are left out.

| entry | commit | before | after | net |
| --- | --- | --- | --- | --- |
| Fold `Happened` into `MeshChange` | 42fe532c3 | 163 product, 35 tests | 69 product, 52 tests | -94 product, +17 tests |
| Collapse `Reached` and `Running` | a2d8cf4be | 47 product | 19 product, 1 test | -28 product, +1 test |
| Dead re-describe loop | 1a3c936a2 | 3 product | 8 tests | -3 product, +8 tests |
| `Never` becomes `Infallible` | 8a8930e11 | 3 | 2 | -1 |
| JSON column helpers in `runtime::db` | 94c8a8af5 | 41 | 33 | -8 |
| `Default` for `infra::Instance` | a8e5cf923 | 12 product, 3 tests | 3 product, 1 test | -9 product, -2 tests |
| Handler refusal table | 7876f7a1f | 23 tests | 2 tests | -21 tests |

Product code is down 143 lines and tests are up 3.
No entry was reverted.

## Notes on the entries

### `MeshChange`

`Report.what` is an `Option<MeshChange>`, read by `control::read_change`, which the mesh process's store uses as well.

- A kind that is not among `MeshChange`'s own reads as nothing. `Mesh::record` then warns, and records the report's number without an event, as before.
- A known kind with a missing or bad member is still an error, as is a report with no `type`, or whose `what` is not an object. The unit test in `control.rs` now covers these; it had only the unknown kind.
- The public form of the events is unchanged, with no variant for the unknown.
- The kinds come from `strum::VariantNames` with the prefix `Mesh`, so there is no list to keep in step. `read_change` tries to parse first, so if a tag ever stopped being `Mesh` and the variant's name, good reports of that kind would still be read.
- This adds `strum` as a dependency of `seedling-protocol`, which is a published crate. `seedling-core` already had it at the same version. The alternative with no dependency was to look for "unknown variant" in serde's error text.

Three things differ on the control interface, none of which a mesh process of this version can meet:

- The mesh process passes on a report it cannot itself name as `"what": null`, where it used to write `{"type": "unknown"}`. So the daemon takes `null` as an unknown kind, where it was an error.
- The four kinds only the daemon emits (such as `MeshDescriptionChanged`) would be recorded as events if a mesh process reported them, where they had no form there before. None does.
- serde accepts a variant's number in place of its tag. A number out of range used to read as unknown and is now an error.

### Reports already in a mesh process's store

A row written under the old tags, such as `{"type": "secret_rotated"}`, reads as an unknown kind.
The mesh process hands it over with `what` as `null`; the daemon logs "the mesh process reports something this version does not know", records the number as taken, and publishes no event.
The mesh process then deletes the row.
Nothing fails and nothing is retried, and only the event of that row is lost.
The same goes for a mesh process of the old build that is left running beneath a new daemon, for every report it makes until it is replaced, since both are of revision 1.

### `Reached` and `Running`

Nothing subscribed to the watch channel that held it, so it is now an `RwLock<Result<Hello, String>>`.
`running()` returns the whole `Hello`, whose `replaced_libraries` is as it was when the process was reached. `/infra/status` goes on asking for that afresh through `Mesh::replaced_libraries`, where "cannot tell" is `None` and "none" is an empty list.

### The fault sync

Confirmed: `sync_faults` calls `file_once` for each current fault, and `file_keyed` re-describes one that is held. No test covered a mesh fault that changes while it holds, so one was added. The logging loop is as it was.

### `Instance`

`Found::find` still names every member, since `serving: None` has a comment that explains it and using the default there would save nothing.

### The refusal table

All six requests are made of a real node in `what_makes_no_sense_is_refused`. The two kept are one for each code the stub gives, `requirements_invalid` and `not_found`.

## Surprises

`a_departure_cut_off_is_seen_through` in `crates/mesh/tests/two_processes.rs` looks for the tag `left` in the store with SQL, so it failed until it looked for `MeshLeft`. No other use of an old tag was found in the tracked files.

## Bugs, left alone

`postgres/declarations.rs` gives column 0 for any column whose JSON cannot be read, so the error names the wrong column. It did so before, and still does.

## Checks

- `cargo fmt --check`, and clippy over the whole workspace with all targets, are clean.
- Both spec checks pass.
- `seedling-protocol` passes whole, as do `runtime::mesh`, `oi::handler::mesh`, `oi::handler::infra`, `runtime::postgres::catalog` and `runtime::postgres::declarations` in `seedling-core`, and `infra` in `seedling-ctl`.
- In `seedling-mesh`, the 30 unit tests and all three of `two_processes` pass. They ran after the first commit; the later ones change nothing that crate uses.
