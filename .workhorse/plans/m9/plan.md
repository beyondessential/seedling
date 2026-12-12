# Changed declared writes reach an existing tmpfs volume

Keep each named tmpfs volume's directory in line with the app's current declared writes, through an applied write record and a pass in the reconciler's volumes phase, and hold back the volume's mounters and the app's gate runs until it is.

## Tech design notes

- The runtime keeps declared paths current and never restarts or signals anything. An app that must react declares a gate keyed on the same values (its exclusive selection restarts the workload, or its body signals it). The gate only reacts; the declared write is still what reseeds the volume after a host restart, so a gate-written file is never the only copy.
- In-place, per-path replacement rather than an overlay. Tried overlayfs on tmpfs in an unprivileged user and mount namespace (kernel 7.3):
  - Two overlays sharing one upper directory: `EBUSY` with `index=on` (this kernel's default), mounts with `index=off` but the kernel documents access through both as undefined. Several containers mounting one volume at once (two Deployments, or a rolling update) would need exactly that.
  - Changing the lower layer under a live mount: an in-place write and a new file show through, but an atomic rename does not (the cached dentry keeps the old file). Remounting instead brings back the shared upper directory.
  - Copy-up shadowing (an app edit hides later lower changes) is wanted, and the applied write record gives the same precedence without the overlay.
- The applied write record belongs with the directory: keep it in the tmpfs location beside the volume's directory, outside the volume root, so it survives a runtime restart and goes with the directory at a host restart. Digests are keyed under the host secret key, as gate keys are.
- Recording a path that already holds its declared contents as the runtime's covers a crash between writing a file and updating its record.
- Spec hashes are unchanged: declared write contents stay out of the container spec hash, since nothing restarts for them.
- Records go in a sibling root, `/run/seedling/tmpfs-records/{volume name}`, not inside `TMPFS_VOLUMES_DIR`, so nothing that walks the volumes root mistakes one for a volume. Each record is replaced atomically (temp file and rename).
- Digests use a new subkey of the `Cipher`, derived beside `digest_key` and `breaker_digest_key`, so a volume write digest can never be compared with a gate key digest. The set digest is over a canonical encoding of the effective writes (path and contents digest per path, last write wins, in declaration order).
- Creation buffers its record in memory and commits it once, after seeding: a crash before the commit leaves a directory with no record, which the next pass adopts as it stands (declared paths holding their declared contents recorded as the runtime's, absent ones written, everything else the app's). An update pass commits the record a few times instead, since the directory it works on already counts as seeded: once its set is cleared, after the deletions, after the directory removals, and once the paths it is about to write (with the directories they need) are noted as pending. It records each written file at the end, and the next pass takes a path holding its pending contents as the runtime's, so a crash mid-pass is recovered from however the writes change in between.
- "No record" is a `NotFound` on the record file and nothing else. Any other read or parse failure is an unreadable record, a separate variant, so it can never be adopted over a record that exists but cannot be read.
- The pass reads the volume's writes from the app's own definition (`AppSnapshot::app_def`), not the operation's declarations, while iterating the volumes the desired state holds. That gives the deferral the spec asks for during a lifecycle operation without a separate check.
- A pass takes the store's creation hold for the directory, so a pod start or `rt.write` that reaches the volume mid-pass waits for it, as they already wait for creation.
- A temp file left in the volume by a crash between creating and renaming it is debris the runtime does not remove; name it so it is recognisable (a dot-prefixed `.seedling-` name) and accept the leak.

## Drift from the plan

- `System::tmpfs` (`TmpfsVolumes`) holds the cipher, the published current writes with the app's sensitive values (for masking a withheld path in its breadcrumb), and the back-off. `Platform`, `setup_stubbed` and `setup_unavailable` take the cipher; `Cipher::ephemeral` serves tests outside the core crate.
- Records live under `records_root(TMPFS_VOLUMES_DIR)`, `/run/seedling/tmpfs-records`.
- Creation runs the same pass over the empty directory with the record buffered. A declared path the pass would leave out of an empty directory can only sit beneath another declared file, so creation fails on it as a conflict, as a seed write failing did before.
- Gate runs compute the writes from the gate driver's own copy of the definition rather than the published ones, so a run never sees a target older than the definition that moved its key.
- The tmpfs volumes root is a field of `System::tmpfs` rather than a constant joined at each call site: the platform `System` keeps it at `/run/seedling/tmpfs-volumes`, and a stubbed one in its data directory, so reconciler tests run the pass against a temporary root. The translator takes it through `VolumeRoots` beside the named volumes directory.
- The reconciler-level tests drive the volumes and pods phases directly: the stub resolver never answers its health check, so a whole tick stops before them.

## Confined file primitives

- [x] `crates/linux/src/confined.rs`: add `replace`, which writes to a temp file in the target's parent directory (opened beneath the root) and renames it over the target, with no implicit parent creation
- [x] `confined.rs`: add `inspect`, which reports a path as absent, a regular file (with its contents, opened `O_NOFOLLOW` beneath the root), a directory, something else, or beneath a non-directory (`ENOTDIR`), without following a symlink at the last component
- [x] `confined.rs`: add `mkdir` (one level, beneath the root), `unlink` (regular file only) and `rmdir` (empty directory only)
- [x] `crates/core/src/system/volume_store.rs`: add the new primitives to the `VolumeStorage` trait and `VolumeStore`, and implement them in `crates/core/src/system/stub.rs`
- [x] Unit tests in `confined.rs` for each primitive refusing an escape and a symlink, and for `replace` leaving either the old or the new contents

## Applied write record

- [x] `crates/core/src/runtime/secrets.rs`: derive a volume write digest subkey and add `Cipher::volume_write_digest`
- [x] New `crates/core/src/system/tmpfs_writes.rs` module: the record type (set digest, per-path digests, created directories), its path under `/run/seedling/tmpfs-records`, atomic load and commit, and a load result that keeps `Missing` apart from `Unreadable`
- [x] `tmpfs_writes.rs`: effective writes (last write per path, in declaration order) and their set digest
- [x] `tmpfs_writes.rs`: `in_line(record, writes)`, returning a three-way answer (in line, not in line, could not tell)
- [x] Give `System` access to the digest key (an `Arc<Cipher>` or a narrow digester), as the actuator and the `rt.write` adapter need it at creation
- [x] `crates/daemon/src/main.rs`: create the records root beside the tmpfs volumes root at startup

## Creation and removal

- [x] `crates/core/src/system/actuator.rs`: split `ensure_tmpfs_volume_dir` into an anonymous variant (unchanged) and a named variant that removes any stale record, creates and seeds the directory through the pass's write logic with a buffered record, then commits the record, removing the directory if the commit fails
- [x] Named variant: a directory present with a `Missing` record is removed and created again; with an `Unreadable` record it is left as it is and reported so the caller files `volume_update_failed`
- [x] Switch the named callers to the named variant: `Actuator::start_volume`, `ensure_volumes` in `crates/core/src/system/actuator/pod.rs`, and the `rt.write` adapter in `crates/core/src/runtime/operations/adapters.rs`
- [x] `remove_tmpfs_volume`: remove the record after the directory (anonymous tmpfs volumes, which the pod teardown removes, have no record)

## Update pass

- [x] `tmpfs_writes.rs`: the pass. It deletes dropped paths (a regular file matching its digest), forgets their entries, and removes empty recorded directories with no declared path beneath them. It then writes each declared path that matches its digest, or has none and holds nothing, recording each directory before creating it and each file after writing it. It records a path already holding its declared contents as the runtime's, leaves everything else, and commits the set digest last
- [x] Return the paths the pass left holding other contents, for the breadcrumb
- [x] `crates/core/src/system/breadcrumb.rs`: add a `VolumeWriteWithheld { volume, path }` kind with `SEEDLING_RT_CALL=volume_write_withheld`, masking sensitive values in the path as other breadcrumbs do
- [x] Unit tests for the pass in `tmpfs_writes.rs`: an untouched file follows a change; an app-edited file is kept and breadcrumbed; a dropped untouched file is deleted and an edited one kept; a recorded directory left empty is removed; a symlink or non-regular file at a declared path is left; a crash simulated after a write and before its record entry recovers on the next pass

## Reconciler

- [x] `crates/core/src/system/reconcile/volumes.rs`: for a declared named tmpfs volume observed present and desired Ready, compare its record with the writes from `app_def` and run a pass when they differ and a pass is due; report completions, failures and unreadable records in `VolumeActuationUpdate`
- [x] Take the writes from `app_def`: each iteration publishes every named tmpfs volume's current writes to `System::tmpfs` from the app snapshots, and the volumes phase, pod starts and back-off read them there
- [x] Back-off state per volume instance in the `Reconciler`: failure count, next due time, and the set digest it failed on. It starts at 30 seconds, doubles and caps at ten minutes, resets on completion, and is due at once when the set digest changes
- [x] `crates/core/src/system/reconcile/faults.rs`: file `volume_update_failed` (event, keyed by the volume instance) on a failed pass or unreadable record, and clear it on a completed pass or the volume's removal, logging an error alongside each filing
- [x] `crates/core/src/runtime/faults.rs`: add `volume_update_failed` to `WITHHOLDING_KINDS`

## Holding back mounters and gate runs

- [x] `pod.rs` `ensure_volumes`: under the creation hold, refuse to start when a named tmpfs volume's directory exists and is not in line (or that cannot be told), with a new `ActuateError::TmpfsVolumeNotInLine` variant
- [x] `crates/core/src/system/reconcile/pods.rs`: treat that variant as "not started this tick", with no start failure or crash fault, alongside the `ExternalVolumeNotMapped` arm
- [x] `crates/core/src/runtime/gates/drive.rs` `initiate_runs`: skip initiating while any named tmpfs volume of the app whose directory exists is not in line with `app.def`'s writes, so a waiting gate never takes the operation slot

## Integration tests and docs

- [x] A param change reaches a running app's tmpfs volume with nothing calling for its container to restart, and a file the app wrote in the volume is kept (reconciler tests; the `rt.write` case is the app-edit case in the `tmpfs_writes` tests)
- [x] A seed rotation that changes a seed-derived write reaches the volume (reconciler tests)
- [x] A gate keyed on the same param runs only after the volume is in line, and finds the new file (`tmpfs_writes` tests, at the `all_in_line` check the gate driver makes)
- [x] A non-tmpfs volume's declared write change leaves its storage untouched (reconciler tests)
- [x] `docs/failure-modes.md`: checked the record against the four questions; no new failure shape, so no entry. `docs/skill/debugging-runtime.md` notes the record and the waiting starts instead
- [x] Run `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh`
