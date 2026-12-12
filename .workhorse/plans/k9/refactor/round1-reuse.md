# Refactor round 1: reuse

Scope: `git diff e9ecbc0a...HEAD -- crates`.
Lens: code the branch wrote that the codebase or a dependency already has.
Line numbers are as of HEAD.

## Candidates

### R1. Per-instance withholding faults rebuild `file_instance_faults` and `clear_instance_faults`

- Branch: `crates/core/src/system/reconcile/faults.rs:314-371` (`file_withholding_instance_faults`).
- Existing: the same file's `Reconciler::file_instance_faults` (1179-1206) and `Reconciler::clear_instance_faults` (1141-1155), already used by `file_pod_actuation_faults`.
- Change: the filing loop matches `file_instance_faults` line for line: the same `list_active_faults` scan, then `file_fault` with the instance hex. Replace the body with
  `self.db.call(move |db| { Self::file_instance_faults(db, &app, &failures, kind); Self::clear_instance_faults(db, &app, kind, &healthy); })`.
  The clearing loop lists and filters by `instance_id`; `clear_instance_faults` clears by the key `(app, kind, instance hex)`.
  These clear the same rows, because `file_fault` derives the subject from `instance_id` when it is given, and migration v53 backfilled older rows the same way.
  The new form also follows the AGENTS.md rule to key on the subject, not on a scan.
- Saving: about 40 lines.
- Risk: the fault rows and descriptions stay the same.
  Only the wording of the `tracing::warn!` lines on a failed DB write changes: "failed to file {kind}: …" becomes "failed to file {kind} fault: …", and "failed to clear {kind}: …" (field `fault_id`) becomes "failed to clear {kind} fault: …" (field `instance`).
  If those log lines have to stay word for word, keep the shared helper's wording or add a parameter. The branch already changed these lines from their pre-branch text, so they are new either way.
- Tests: `a_pod_mounting_a_volume_that_cannot_be_id_mapped_is_held_with_a_fault` covers filing `volume_not_mappable`. No test covers the clearing of either kind, or `external_volume_not_mapped` at all.

### R2. Four copies of "clone `users`, `db.call` an `id_ranges` function"

- Branch: `crates/core/src/system/actuator.rs:870-892` (`ensure_id_range`, `release_id_range`); `crates/core/src/oi/shells.rs:35-46` (`ensure_session_range`) and `:63-71` (the release half of `release_session_range`); `crates/core/src/system/reconcile.rs:2589-2597` (the release in `release_ended_session_ranges`); tests at reconcile.rs 4851-4859 and others.
- Existing: the branch's own `Actuator::ensure_id_range` and `release_id_range`.
  The reconciler already holds `self.actuator` and calls `ensure_id_range` from it.
- Change:
  - `release_ended_session_ranges` calls `self.actuator.release_id_range(holder)`. `ActuateError::IdRange` displays as `{source}`, so the warn text does not change.
  - Move the shared body to one place that both `Actuator` and `OiState` reach. Either `System::ensure_id_range(&self, db: &DbHandle, Holder) -> Result<u32, RangeError>` with `release_id_range` beside it, or `id_ranges::ensure_on(db: &DbHandle, users: Arc<dyn UserDatabase>, holder)`.
  - The actuator then wraps the error with `.context(IdRangeSnafu)`. The shells map it with their existing `format!`.
  - The reconcile test can call `reconciler.actuator.ensure_id_range(Holder::shell(..))`.
- Saving: about 15 lines.
- Risk: none to messages, provided each caller keeps its own error wrapping.
- Tests: `an_ended_sessions_range_is_released_once_its_container_is_gone`, `a_pod_holds_a_published_id_range_from_its_start_until_its_stop`, and the shell session tests.

### R3. `with_stub_users` copies `with_stub_containers`

- Branch: `crates/core/src/system/reconcile.rs:4770-4793` (tests).
- Existing: `with_stub_containers` in the same module (5817-5842).
- Change: factor out the shared part, `fn stub_system(dir) -> (System, Arc<StubContainerRuntime>)`.
  `with_stub_containers` wraps the result in an `Arc`. `with_stub_users` first sets `system.users`, then wraps.
- Saving: about 12 lines.
- Risk: test-only.
- Tests: the tests themselves.

### R4. The `Checking` test double re-implements `FakeUsers` to note the lock

- Branch: `crates/core/src/runtime/id_ranges/tests.rs:209-239`, plus `FakeUsers::note_lock_state` (82-88).
- Existing: `FakeUsers` itself (14-80).
- Change: have `FakeUsers::publish` call `note_lock_state()` every time; it only records. Then delete `Checking` and its seven forwarding methods, and the test uses `FakeUsers` directly.
- Saving: about 22 lines.
- Risk: test-only. No other test reads `published_unlocked`.
- Tests: `ensure_publishes_under_the_lock`.

### R5. `MountAttr` and `MOUNT_ATTR_IDMAP` are hand-declared, but `libc` has both

- Branch: `crates/linux/src/idmap_probe.rs:18-28`, used at 96-101 and 111.
- Existing: `libc::mount_attr` and `libc::MOUNT_ATTR_IDMAP` in libc 0.2.191, the version pinned in `crates/linux/Cargo.toml`. A scratch crate builds against them.
  rustix 1.1.6 has no `mount_setattr` (its `not_implemented!` lists it), so the raw `libc::syscall` stays.
- Change: delete the local const and struct. Build `libc::mount_attr { attr_set: libc::MOUNT_ATTR_IDMAP, attr_clr: 0, propagation: 0, userns_fd: … }` and pass `size_of::<libc::mount_attr>()`. Update the SAFETY comment to name the libc type.
- Saving: about 11 lines.
- Risk: none. The layout is the same (four `__u64`, 32 bytes).
- Tests: `a_tmpfs_directory_is_mappable` (ignored, needs root). Nothing runs it in CI.

### R6. A second copy of the `system_info_libpod` fetch in podman.rs

- Branch: `crates/linux/src/podman.rs:1091-1102` (`maps_images_without_copying`).
- Existing: `PodmanRuntime::storage_roots` (119-128) makes the same call and the same `map_api_err` mapping.
- Change: a private `async fn store_info(&self) -> Result<Option<StoreInfo>, PodmanError>` used by both. Each caller then parses the result with its own pure function, as now.
- Saving: about 5 lines.
- Risk: none.
- Tests: the pure parsers are unit-tested (`shifting_support_is_read_from_the_stores_graph_status`, the storage-root tests). The fetch is untested, as before.

### R7. The `IdRange { source: Undetermined }` test is written twice

- Branch: `crates/core/src/system/reconcile.rs:1318-1326` (`is_facility_failure`); `crates/core/src/system/reconcile/pods.rs` actuate match arm (`Err(ref e @ ActuateError::IdRange { source: RangeError::Undetermined(_), .. })`).
- Existing: the branch's own `is_facility_failure`.
- Change: make it a method, `ActuateError::is_facility_failure(&self)` (or `RangeError::is_undetermined`). Use it in both places, in pods.rs as a match guard (`Err(ref e) if e.is_facility_failure()`), placed where the arm is now.
- Saving: about 4 lines.
- Risk: the guard has to stay in the same arm order, ahead of the catch-all arm.
- Tests: `a_container_runtime_gone_mid_run_holds_starts_as_facilities_undetermined` and the reconcile facility tests.

### R8. `MAX_CONTAINER_ID` restates the range size

- Branch: `crates/core/src/defs/container.rs:233`.
- Existing: `crate::runtime::id_ranges::RANGE_SIZE`.
- Change: `const MAX_CONTAINER_ID: u64 = (crate::runtime::id_ranges::RANGE_SIZE - 1) as u64;`, so the BSL check and the mapping cannot drift apart.
- Saving: no lines; one fact stated once.
- Risk: none. The value and the message are unchanged.
- Tests: `container_user_rejects_ids_above_the_mapped_range` and `container_user_accepts_ids_in_range_and_names`.

### R9. `userdb.rs` handles "remove, ignoring NotFound" by hand three times

- Branch: `crates/linux/src/userdb.rs:102-107`, `284-289`; also the read-side variant at 162.
- Existing: `crates/core/src/runtime/private_files.rs::remove_if_present`, which is private to core and so not reachable.
  Nothing equivalent exists in the linux crate. `systemd.rs:688`, `systemd/slice_files.rs:112` and `tpm.rs:75` each write the match inline too.
- Change: a local `fn remove_if_present(path) -> io::Result<()>` in userdb.rs, used by `link_replacing` and `unpublish`.
  A crate-wide helper would also fit the three other linux sites, but those are outside this branch.
- Saving: about 6 lines.
- Risk: none.
- Tests: `unpublish_removes_every_file_and_tolerates_absence` and `publishes_records_as_nss_systemd_reads_them` (which publishes twice).

### R10. `throwaway_user_namespace` calls raw `libc::unshare`

- Branch: `crates/linux/src/idmap_probe.rs:52-58`.
- Existing: `nix::sched::unshare(CloneFlags::CLONE_NEWUSER)`. nix 0.32.0 is already a dependency, but the `sched` feature (which pulls in `process`) is not enabled.
  rustix's `unshare_unsafe` would need the `thread` feature.
- Change: `command.pre_exec(|| nix::sched::unshare(CloneFlags::CLONE_NEWUSER).map_err(io::Error::from))`. `pre_exec` stays `unsafe`.
- Saving: about 3 lines, at the cost of one more nix feature.
- Risk: none in behaviour.
  This one is optional: the AGENTS.md preference for small dependencies leans towards it, while adding a feature for a single call leans against.
- Tests: none run (root only).

### R11. `fstype_name` literals, and the BTRFS magic written twice

- Branch: `crates/linux/src/idmap_probe.rs:68-84`.
- Existing: libc has `NFS_SUPER_MAGIC`, `FUSE_SUPER_MAGIC`, `BTRFS_SUPER_MAGIC`, `TMPFS_MAGIC`, `EXT4_SUPER_MAGIC`, `XFS_SUPER_MAGIC` and `OVERLAYFS_SUPER_MAGIC`. It does not have CIFS, SMB2, Ceph or 9p.
  `crates/linux/src/volume_storage.rs:137` declares its own `BTRFS_SUPER_MAGIC`.
- Change: match on the libc constants where they exist and keep literals for the other four. Have `volume_storage.rs` use `libc::BTRFS_SUPER_MAGIC` too.
- Saving: about 1 line. Mostly the magic numbers get names, and the BTRFS one is stated once.
- Risk: types. The libc constants are `c_long`, and `f_type` is cast to `i64` now; on 64-bit Linux `c_long` is `i64`, but on a 32-bit target it would need a cast. The names returned do not change.
- Tests: `names_the_network_filesystems`.
- Low priority.

### R12. `FakeUsers` and `StubUserDatabase` are two in-memory user databases

- Branch: `crates/core/src/runtime/id_ranges/tests.rs:14-80` and `crates/core/src/system/stub.rs:1268-1340`.
- Existing: each is the other.
- Change: give `StubUserDatabase` the knobs `FakeUsers` has (failing publish and unpublish, an injectable `taken`, lock tracking), then delete `FakeUsers`.
- Saving: about 20 lines net, since the stub grows by about 25.
- Risk: medium for test intent. The two differ on purpose in places: the stub's `taken` holds 0-65535, and `FakeUsers::name_resolves` reads a separate `names` list rather than the publications. Several id_ranges tests rely on these differences. It also puts test-only knobs on a stub that non-test builds use.
- Recommendation: optional. Do R4 first; this one is worth it only if a third user database double appears.

## Checked and found justified

- **`id_ranges` allocation and records against `pod_networks.rs`.** The pod-network allocator takes the first free index of a fixed 256-slot array, keyed by kind. The ID range allocator scans 64 Ki blocks across a pool that overlaps external holders (`TakenIds`), keeps a publish/release state machine, and must run under the password file lock. The only shared shape is "recorded / insert / delete by key", which is one SQL statement each. A generic would cost more than it saves.
- **Back-off in `settle_id_ranges` (reconcile.rs 2441-2493).** It uses `retry::Backoff` with a due `Instant`, the pattern `isolation.rs`, `metadata_endpoint.rs` and `backends.rs` already use. `RetryGate` is not a drop-in replacement. Its staleness reset (a failure at least `cap` after the last one restarts the streak) would make a range that keeps failing drop back from the 300 s cap to 5 s each time it reaches the cap. That is a behaviour change.
  The `get_or_insert` followed by reassigning `self.range_settling` is clumsy, but that is a simplification matter, not reuse.
- **Fault helpers in the reconciler.** `user_namespace_facilities_present`, `settle_id_ranges` and the resolver and proxy range failures all use the existing `file_system_fault` and `clear_system_fault`, with no copies.
- **`write_replacing` in userdb.rs against `private_files::write_private_file_durably`, `confined::write` and `protocol::keys::write_new_private_file`.** None of these fits:
  - The private-file helpers write 0600, but nss-systemd reads `/run/userdb` records in every process, so they must be 0644. They are also `pub(crate)` in core.
  - `confined::write` writes 0640, does not rename atomically, and confines beneath a root, which this path does not need.
  - `tempfile` is only a dev-dependency of the linux crate.

  `link_replacing` (an atomic symlink swap) has no counterpart anywhere.
- **`lckpwdf` and `ulckpwdf` as `unsafe extern`.** Neither libc 0.2.191, nix 0.32 nor rustix 1.1.6 binds them.
- **`getpwent`/`getgrent` enumeration.** nix has no enumerator, and rustix marks `getpwent` not implemented. `sysinfo` (in Cargo.lock) lists users by reading `/etc/passwd`, not through NSS, so it would miss systemd, LDAP and other NSS sources. Lookups by name and by uid already use `nix::unistd::{User, Group}`.
- **`fstype_name` against host reporting.** Host facts name filesystems through bestool-alertd's `MachineInfo`, whose mountinfo parser is `pub(crate)` and takes no path. Nothing reachable maps a path to a filesystem name.
- **`sanitise` in id_ranges.rs.** The only other sanitiser, `volume_session::sanitise_name`, has different rules (it keeps upper case, `.`, and `_` replacement). Record names must be lower-case and hyphen-only.
- **`HolderKind::as_str`/`parse`.** `strum` is a core dependency, but it is only used for `VariantArray`. The house pattern is 33 hand-written `as_str` and 10 hand-written `parse` functions, so `EnumString`/`IntoStaticStr` would be the odd one out.
- **`create_owner_only_dir` (daemon main.rs 186-199).** `private_files::create_private_dir_all` and `exposed_mode` are `pub(crate)` in core. The former also does not narrow a directory that already exists, which is the point of the daemon helper.
- **The mappability check written three times** (`actuator/pod.rs::check_mounts_mappable`, `oi/shells/volume_session.rs:213-239`, `oi/handler/volumes.rs:314-339`). Each maps the three outcomes to its own error type, code and message, so a shared helper would still need all three arms at every site.
- **`HostVolumeStorage` caching with `std::sync::Mutex`.** The linux crate has no `parking_lot`. Adding it for one map is not worth it.
- **Caddy and resolver argv.** These already reuse the new `id_map_args` and `volume_arg` from `translate/container.rs`, and `SPEC_HASH_LABEL`.
- **New translate tests.** They use the existing `base_spec()`.
- **`StubContainerRuntime::refuse_network_creation`.** It follows the existing `refuse_*` pattern.
- **The repeated unit and container check in `stop_pod_instance`.** This is deliberate. It re-reads after the removals rather than reusing the unit state read at the top.

## Incidental (outside the lens, spec-citation hygiene)

Both of these break the rule that a `// spec:` citation stays attached to the code that implements it:

- `crates/core/src/system/volume_store.rs:30-36`: `Mappability` was inserted between `VolumeStorage`'s doc comment plus `// spec: ACTU#volume-storage` and the trait. The trait's doc and citation now attach to `Mappability`, and the trait has neither.
- `crates/core/src/system/reconcile/pods.rs:1073-1081`: `unfit_only_for_its_user_namespace` was inserted between `starts_held_by_stale_instances`'s doc comment plus `// spec: UPD#replace-updates` and that function. The same detachment results.

## Totals

12 candidates, about 140 lines saved in all. R1, R4, R2, R3 and R5 account for about 100 of them.
