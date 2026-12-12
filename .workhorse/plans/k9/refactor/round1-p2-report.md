# Round 1, P2: Linux adapters

## L7. Drop `HostUserDatabase::at`

- `crates/linux/src/userdb.rs`: 295 -> 284 (product).
- `crates/linux/src/userdb/tests.rs`: 114 -> 114 (tests); `db()` builds the struct literal from the private fields.
- Commit `9b31ca9c`.
  An automatic commit took the change before the planned one ran, so it carries the subject `K9: update userdb.rs, tests.rs` and no `Lines:` body.
  It was already pushed, so it was left as it is rather than amended.

## L8. `libc::mount_attr` and `libc::MOUNT_ATTR_IDMAP`

- `crates/linux/src/idmap_probe.rs`: 148 -> 136 (product), tests unchanged.
- The SAFETY comment names `libc::mount_attr` as the kernel's `struct mount_attr`.
- Commit `5ff81dad`.
- The ignored `a_tmpfs_directory_is_mappable` was run once as root and passed.

## Totals

- Product: -23 (ledger estimate -22).
- Tests: 0.
- `cargo clippy -q -p seedling-linux --all-targets` clean and `cargo test -q -p seedling-linux --lib -- userdb idmap_probe` passing before and after.

Nothing in the package was skipped.
