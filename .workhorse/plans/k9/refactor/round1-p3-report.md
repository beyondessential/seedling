# Round 1, P3 report

Entries: L9 (the `volume_store.rs` and `caddy/startup.rs` sites), L10.

- L9, commit 3c98c99b: `Mappability` moved above `VolumeStorage`'s doc block, so the trait has its own doc and `// spec: ACTU#volume-storage` again.
  `id_range_marker` moved below `CADDY_ADMIN_JSON`, so `CADDY_BLUE` and `CADDY_GREEN` sit together; its doc now says it returns the label's value, not the label.
  Lines: +1 (doc rewrap).
- L10: `MAX_CONTAINER_ID` is now `RANGE_SIZE as u64 - 1`, with `RANGE_SIZE` imported from `crate::runtime::id_ranges`.
  The change landed in d84d6eaa ("K9: update container.rs, server.rs"), an automatic commit that also took another package's `oi/server.rs` edits, before it could be committed on its own.
  Lines: +2 (the import).
- Checks: spec citations and spec style pass before and after; `cargo clippy -p seedling-core --all-targets` is clean; the filtered tests pass (212 passed, 1 ignored).
