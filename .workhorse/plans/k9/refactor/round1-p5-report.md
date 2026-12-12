# Round 1, P5: ID-range lifecycle

- Guard (0a74c9ef): `every_holder_is_recorded_under_its_stored_kind_and_id` reads `holder_kind, holder_id` with raw SQL for the four holders and checks each `Display`.
- L14 done (77a26c1d, swept by the auto-committer under a generic subject): `Holder` is `enum { Pod(String), Shell(String), Proxy, Resolver }`, with `columns()` and `from_columns()` at the SQL boundary; the four constructors stay, so callers outside the module are unchanged. The sweep in `reconcile.rs` matches on the enum. Product -21 (id_ranges.rs 49+/70-, reconcile.rs 9+/9-).
- L2 done (0471060c): the `Checking` forwarding double is gone; `FakeUsers::publish` notes publishing outside the lock itself. Tests -25 (net of the guard's +18 in the same file: +44/-35).

Net for P5 (`0a74c9ef^..HEAD -- crates`): +102 / -114, net -12; product -21, tests +9.
