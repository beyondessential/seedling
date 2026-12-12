# V9: volume ownership

`volume.owner(uid[, gid])` names the user and group that own a volume's root, the files its declared writes and `rt.write` create, and the directories created on the way to them.
The IDs are stored as given: K9 mounts volumes through an identity ID mapping, and rootful podman mounts them unmapped, so stored IDs are what the container sees either way.

Specs: [Volumes](../../specs/language/volume.md#ownership) (VOL), [Actuation](../../specs/runtime/actuation.md#volume-ownership) (ACTU), [Runtime handle](../../specs/language/rt.md#volume-writes) (RT), [Apps](../../specs/interface/apps.md) (APPS, the volume summary).

## Tech notes

- **One type carries owner and writes.** Declared writes travel as a bare `&[(String, Bytes)]` through the actuator, the tmpfs pass, the reconciler and the `rt.write` adapter. Rather than adding a second parameter alongside it everywhere, add a `VolumeOwner { uid: u32, gid: u32 }` (default 0:0) in `system::volume_store`, and a `DeclaredWrites { owner, files }` that replaces the slice at those boundaries. An owner that travels with the writes can't be left behind at one call site.
- **Ownership is applied through the descriptor that writes the file.** The confined writer `fchown`s the file descriptor before writing the contents (`write`), or the staging file before the rename (`replace`), so a reader never sees the new contents under the old owner. A directory is `fchown`ed on a descriptor opened beneath the root after `mkdirat`. Nothing is chowned by path, so a symlink swapped in can't redirect it.
- **Only directories the call created are re-owned** (`mkdirat` returned success, not `EEXIST`). A directory the app made is the app's.
- **`rt.write` over an existing file** re-owns that file, because the runtime is the one writing it. RT reads "the file … MUST have a Volume's owner".
- **Tmpfs passes.** The owner is folded into the set digest in `Writes::new`, so a change of owner alone makes the directory not in line and starts a pass. Every pass re-owns the root and each directory in `record.dirs`. `Decision::Holding` re-owns the file it records, because with an unchanged digest an owner change lands there rather than in `Replace`. The record doesn't store the owner: the set digest covers it.
- **Anonymous non-tmpfs volumes are podman's.** After `create_volume`, the root at `volume_mountpoint` is owned like any other. Podman chowns a fresh volume to the first container's user unless the volume was created with an explicit uid/gid. Check this against the vendored podman API, and if so, pass the owner in the create options so podman leaves it alone.
- **Changing ownership needs `CAP_CHOWN`**, which the daemon has as root. A failed `fchown` is a failed write: seeding removes the storage it created, and a tmpfs pass fails into `volume_update_failed`, as today.

## Checklist

### Definition

- [x] `crates/core/src/defs/volume.rs`: add `owner: VolumeOwner` to `VolumeDef`. Register `owner(uid: int)` and `owner(uid: int, gid: int)` on `Volume` through `defs::take`, throwing outside 0 to 65535 and on a frozen volume. Cite `VOL#ownership`
- [x] `crates/core/src/defs/summary.rs`: add `owner { uid, gid }` to `VolumeSummary`. Cite `APPS`
- [x] `crates/core/src/tests/volume.rs`: `owner(10001)` gives 10001:10001, `owner(10001, 20)`, the default 0:0, out-of-range and negative IDs throw, last call wins, frozen static volume refused in the action context

### Storage layer

- [x] `crates/core/src/system/volume_store.rs`: add `VolumeOwner` and `DeclaredWrites`. Give `write_confined`, `replace_confined` and `mkdir_confined` an owner parameter. Add `own_root(path, owner)` to `VolumeStorage` and `VolumeStore`, which opens the root `O_PATH | O_DIRECTORY | O_NOFOLLOW` and re-owns it through that descriptor. Add `own_confined` for an existing regular file or directory beneath the root
- [x] `crates/linux/src/confined.rs`: `write` `fchown`s the opened file before writing and each directory it created, `replace` `fchown`s the staging fd before the rename, and `mkdir` `fchown`s the new directory. Add `chown` for an existing regular file beneath the root (no symlink at any name, re-checked as a regular file on the opened fd) for the tmpfs `Holding` case. Cite `ACTU#storage-confinement` and `VOL#ownership`
- [x] `crates/linux/src/volume_storage.rs`: wire the new parameters through, and implement `own_root`
- [x] `crates/core/src/system/stub.rs`: record the owner of each confined write, directory and root, so core tests can assert on ownership without root
- [x] `crates/linux/src/confined.rs` tests: ownership on written, replaced and created paths, run where the test can chown (skipped otherwise, as other privileged tests are). An existing directory along the path keeps its owner

### Creation and seeding

- [x] `crates/core/src/system/actuator.rs`: `ensure_named_volume`, `ensure_named_volume_storage`, `ensure_tmpfs_volume_dir` and `safe_volume_write` take `&DeclaredWrites` or an owner. Own the root right after creation and before the first write, inside the creation hold. Cite `ACTU#volume-ownership`
- [x] `crates/core/src/system/actuator/pod.rs`: pass the owner through for named volumes, and in `ensure_anonymous_volume`. Podman re-owns an empty fresh volume to the first container's user (then to the owner of the mount target in the image) unless it was created with `o=uid=N,gid=M`, so `create_volume` takes the owner and passes it as that option (`crates/linux/src/podman.rs`, `system/backends.rs`); checked against podman 6.2
- [x] Tests in `crates/core/src/system/actuator` / `tests/volume.rs`: named, tmpfs and anonymous volumes come up with the root, the files and the created directories owned as declared. A non-tmpfs volume whose owner changes later keeps the original owner

### Tmpfs passes

- [x] `crates/core/src/system/tmpfs_writes.rs`: `Writes::new` takes the owner and folds it into the set digest. `create_held` owns the root. `Pass` re-owns the root and `record.dirs`, passes the owner to `replace_confined` and `mkdir_confined`, and re-owns the file in `Decision::Holding`. `named_tmpfs_volumes` and `TmpfsVolumes::writes` (and `same_declared`) carry the owner. Cite `ACTU#volume-ownership`
- [x] `crates/core/src/system/reconcile/volumes.rs`: carry the owner from the definition into the pass
- [x] `crates/core/src/system/tmpfs_writes/tests.rs`: an owner change alone makes the directory not in line, and the next pass re-owns the root, the recorded directories and the runtime's files. A file left as the app's keeps its owner. Adopting a directory with no record re-owns the declared files it records

### `rt.write`

- [x] `crates/core/src/runtime/barrier/runtime.rs`: `VolumeWriteTarget::NamedVolume` and the anonymous variant carry the volume's owner, and an `ExternalVolume` target uses 0:0. Cite `RT#volume-writes`
- [x] `crates/core/src/runtime/operations/adapters.rs`: pass the owner to `ensure_named_volume_storage`, `ensure_named_tmpfs_volume_dir` and `safe_volume_write`
- [x] Test: `rt.write` into an owned volume creates the file and its parents with the owner, and re-owns a file it overwrites. Into an external volume it writes 0:0

### Surfaces and docs

- [ ] `crates/web/frontend/src/routes/AppDetail.tsx`: show a non-default owner as a `uid:gid` chip beside readonly/tmpfs, and update the frontend's def type
- [ ] `docs/bsl-scripting.md`: document `.owner(uid[, gid])` in the volume section, with the non-root reader example
- [ ] `demos/`: add `.owner(...)` on a read-only tmpfs volume read by a non-root container in the tour that already shows volumes, so `check-definitions.sh` covers it

### Finish

- [ ] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`, `etc/ci/check-defs-coercion.sh`
- [ ] Dev VM (`docs/dev-vm.md`): a container running as 10001 reads a 0640 declared file from a read-only tmpfs volume owned by 10001, and a pass after an owner change re-owns it. Repeat on K9's branch once it lands, to confirm identity-mapped mounts show the same IDs
