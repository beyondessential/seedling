# Refactor loop, round 1: reuse

The lens is code the card wrote that the codebase, or a dependency it already has, did before.
Line numbers are from the current worktree.
Savings are net lines in product and test code, rounded.
"Pinned" names the test that would catch a behaviour change.

Overall the branch reuses the big pieces well.
The daemon side uses `Backoff`, `sync_faults`, `prepare_private_database`, `Cipher::under`, `KeyFiles` and `REQUEST_LIMIT`.
The console uses `ActionDialog`, `ConfirmDialog`, the action buttons, `OiErrorAlert`, `useOiQuery`/`useOiAction`, `useEventRefresh` and the shared test harness.
The CLI moved `refuse` and `input.rs` out of canopy rather than copying them.
Grove's ticket uses the existing `cbor` and `base64`, and ids use the existing `id!` macro.
What is left is mostly duplication of small helpers, plus one large duplicated enum.

## Ranked candidates

Ranked by lines saved against risk.

### 1. The wire report enum duplicates the public event enum, with a field-by-field map between them
- New: `crates/core/src/runtime/mesh/control.rs:190-246` (`Happened`) and `crates/core/src/runtime/mesh.rs:631-688` (`change()`, mapping each variant to `MeshChange`).
- Existing: `crates/protocol/src/events/mesh.rs:26-92` (`MeshChange`), the same variants with two renamed (`PrimaryChanged`/`PrimaryIdentityChanged`) and four daemon-only ones.
- Fit: small change. Have the mesh process report `MeshChange` itself: add `Deserialize` and a `#[serde(other)] Unknown`, and have `crates/mesh/src/forms.rs:140-206` map grove's `Happening` straight to it.
- Trade-off: ties the private wire to the public event names and puts an `Unknown` on a public type. The wire is unshipped, so now is the time to choose.
- Saves about 100. Risk medium. Pinned by the tests in `control.rs` (from 248) and the event tests in `runtime/mesh/tests.rs`.

### 2. The CLI serialises params by hand before every request, and repeats the fire-and-forget call nine times
- New: `crates/ctl/src/mesh.rs:205-207` (`params()`, used 12 times) and the `request::<Value>(..).await?; Ok(())` pairs at 227-228, 232-233, 237-238, 284-285, 297-298, 319-320, 345-346, 361-362, 427-428.
- Existing: `crates/ctl/src/main.rs:516-527` (`request`), which takes a `serde_json::Value`.
- Fit: small change. Make `request` take `impl Serialize` (existing callers pass `Value`, which still works) and add a `send` beside it returning `()`.
- Saves about 30. Risk low. Not pinned (dispatch is untested).
- Related, 1 line: `mesh.rs:328-330` reads `now["version"]` from a `Value`; `seedling_protocol::mesh::ReplaceResult` (`crates/protocol/src/mesh.rs:434-438`) is the typed answer the server already builds.

### 3. RemoveDialog's result table rebuilds NodeTables' table section
- New: `crates/web/frontend/src/components/mesh/RemoveDialog.tsx:79-119` (`Results`) and the heading-with-action row at `RemoveDialog.tsx:82-87`, also in `HostPanel.tsx:151-160`.
- Existing: `TableSection` in `components/mesh/NodeTables.tsx:31-60` (heading, outlined container, small table labelled by its title, header cells). Branch-internal.
- Fit: small change. Export it and give it an optional `action` prop.
- Saves about 30. Risk low (the fixed width of the last column would apply to `Results` too). Pinned by `routes/Mesh.test.tsx` 113, 129, 347, which find tables by name.

### 4. RemoveDialog hand-builds the dialog shell ActionDialog provides
- New: `components/mesh/RemoveDialog.tsx:232-235` and `351-366` (Dialog, title, Cancel, dangerous submit, error alert).
- Existing: `components/ActionDialog.tsx` (`ActionDialog`).
- Fit: small change. Add an optional `maxWidth` prop (it is fixed at `sm`; this dialog needs `md`). The progress bar and the "outdated" warning become children; the error still comes last.
- Behaviour: `ActionDialog` adds `pt: 1` and passes `color="error"` for dangerous tiers, which `SolidActionButton` already defaults to, so the button looks the same.
- Saves about 25. Risk low. Pinned by `Mesh.test.tsx:332-400`.

### 5. OiError helpers are copied into four files, and two copies differ
- New: `crates/core/src/runtime/mesh.rs:608-614` (`internal`, `result`), `runtime/mesh/stub.rs:118-128` (`invalid`, `read`, `answer`), `crates/mesh/src/lib.rs:17-19` (`invalid`), `crates/mesh/src/process/answers.rs:44-70` (`not_found`, `internal`, `answer`, `read`).
- Existing: `OiError::not_found` and `OiError::internal` in `crates/protocol/src/error.rs:93-106`; `result` (`crates/core/src/oi/handler.rs:14-17`) and `parse_params` (`oi/handler.rs:106-113`).
- Fit: small change. `not_found` and `internal` fit as is. Add `OiError::invalid` plus a shared encode/decode pair to `protocol::error`; about 30 older inline `OiError::new(ErrorCode::RequirementsInvalid, ..)` sites could use `invalid` too.
- The copies differ: `answers.rs` `read` treats null params as `{}`, the stub's does not, so the stub and the real process answer a bare request differently. Pick one.
- Saves about 25 in the branch. Risk low. Pinned in part by `oi/handler/mesh/tests.rs` and `crates/mesh/src/process/tests.rs`.

### 6. Grove test fixtures are written again in each new test module
- New: `crates/grove/src/book/tests.rs:11-17` (`identity`, `secret`), 76-86 (`admission`), 90-108 (`saved`); `crates/grove/src/node/tests.rs:27-33` (`identity`, `id`), 43-55 (`admission`), 57-86 (`admitted`).
- Existing: `crates/grove/src/testing.rs` (the crate's `#[cfg(test)]` support module); older copies of `identity` at `key.rs:311` and `statement.rs:883`.
- Fit: as is for `identity`, `id` and `admission`; `saved`/`admitted` need a small change (different seeds and secret).
- `crates/mesh/src/store/tests.rs:15-37` repeats them again, which would need a grove `testing` feature to share.
- Saves about 25. Risk low (test only).

### 7. The control response envelope is built in several places
- New: `crates/linux/src/mesh_control.rs:29-34` (`enum Response { Result, Error }`), used at 56-62 and 141-150.
- Existing: `crates/core/src/oi/handler.rs:161-173` (`envelope`) and `crates/core/src/oi/server.rs:111-114` (`error_response`), which build the same `{"result":..}`/`{"error":{code,message}}` shape with `json!`.
- Fit: small change. The branch made `OiError` (de)serialisable, so `Response` can move to `protocol::error` and serve both server sites.
- Does not fit `crates/protocol/src/client.rs:507-538` (`parse_response`), which keeps `code` as a string to read codes it does not know. The reverse applies here: a newer mesh process sending an unknown `ErrorCode` reaches the daemon as `Unreadable`, not `Refused`.
- Saves about 20. Risk low. Pinned by the `mesh_control.rs` tests (171-212) and the handler tests.

### 8. The mesh process test harnesses are written twice
- New: `crates/mesh/src/process/tests.rs:45-140` and `crates/mesh/tests/two_processes.rs:100-210` (`Host` with `ask`, `try_to`, `status`, `id`, `until`); `two_processes.rs:117` and 311 write `"/process/tell"` instead of `TELL`.
- Existing: nothing shared; the two are branch-internal copies.
- Fit: small change. An integration test cannot see `cfg(test)` items, so this needs a `testing` feature on the mesh crate.
- Saves about 40. Risk low (test only), with some Cargo feature plumbing.
- The free `until` polling helper also appears at `runtime/mesh/tests.rs:89-96` and `oi/test_support.rs:95-108`, as it does in older `runtime/backups/journal/tests.rs:499` and `runtime/backups/tests.rs:201`. No shared one exists; adding one would serve the old sites as well (about 15 more across the crate).

### 9. Confirm, run, refresh is repeated at every action
- New: `routes/Mesh.tsx:112-119`, 130-133; `components/mesh/NodeTables.tsx:187-193`, 210-213; `components/mesh/HostPanel.tsx:118-123`; `routes/Infrastructure.tsx:241-245`, 284-287.
- Existing: `components/postgres/DatabaseDialogs.tsx:121-146` gives each dialog its own `useOiAction`, which drops the clear-error step.
- Fit: small change, either following the postgres shape or adding one confirm-and-run component taking method, params and `onDone`.
- Saves about 20. Risk low. Pinned through button names in `Mesh.test.tsx`.

### 10. The mesh fault sync re-describes faults by hand and logs too much
- New: `crates/core/src/runtime/mesh/faults.rs:41-59` (`sync`).
- Existing: `faults::sync_faults` (`runtime/faults.rs`) already re-describes an active fault whose text changed through `file_keyed`, so the `update_description` loop at 56-58 does nothing.
- The `error!` loop at 51-55 logs every current fault whenever any one is newly filed. `canopy/not_enrolled.rs:42-49` and `canopy/dns.rs:283-297` work out the newly filed keys by hand (and `dns.rs:293-297` has the same redundant re-describe).
- Fit: small change. Have `SyncOutcome` return the filed keys; all three sites then log only those.
- Saves about 15 across the three. Risk low. Pinned by `runtime/mesh/tests.rs` (`held()` at 77).

### 11. The owner-only directory helper exists three times
- New: `crates/mesh/src/files.rs:86-91` (create, then narrow the mode) and `crates/linux/src/mesh_unit.rs:64-69` (`DirBuilder` with 0o700).
- Existing: `crates/daemon/src/main.rs:211-219` (`create_owner_only_dir`, the same code as `files.rs`) and `crates/core/src/runtime/private_files.rs:82` (`create_private_dir_all`).
- Fit: as is. Move `create_owner_only_dir` into `private_files` and call it at all three sites.
- Saves about 12. Risk low. Pinned by the `mesh_unit.rs` test asserting 0o700; tightening an existing loose directory is not pinned (`files/tests.rs:68` only checks a fresh one).

### 12. Small console helpers that already exist or should be shared
- `InviteDialog.tsx:30-31`, 38-44 (`plainFieldset`, `Legend`, used at 98, 126, 156) rebuild what `FormControl component="fieldset"` with `FormLabel` gives, as `MapVolumeDialog.tsx:161-174`, `Volumes.tsx:368-391` and `Services.tsx:463-480` do. Set the caption size on `FormLabel` if it matters. About 10.
- `nodes.tsx:27-32` (`listOf`) is `new Intl.ListFormat("en-GB", { type: "conjunction" })`. Taking plain strings would also serve `Infrastructure.tsx:205-210`. About 3. Pinned by `Mesh.test.tsx` 95, 427, 471.
- `HostPanel.tsx:344-353` repeats `TicketField` from `JoinDialog.tsx:218-230`; export it with optional `helperText`. About 6. Not pinned.
- `secondary` is defined at `InviteDialog.tsx:30` and `NodeTables.tsx:25`; export it beside `mono` in `nodes.tsx`. The label-over-caption layout repeats in `RadioCard.tsx` and `InviteDialog.tsx` (`ColumnHeading` 46-55). About 15.
- `.split(/[\s,]+/).filter(Boolean)` at `HostPanel.tsx:318` and `InviteDialog.tsx:78`, as at older `CanopyDns.tsx:124-128` and `Certificates.tsx:1024`; a `splitList` in `lib/names.ts` would serve all four. About 4. Pinned by `Mesh.test.tsx:209-213`, 454-460.
- Together about 38. Risk low.

### 13. Dialogs that only show something and close
- New: `TicketDialog` (`InviteDialog.tsx:175-192`) and the joined result in `JoinOutcome` (`JoinDialog.tsx:307-338`).
- Existing: none shared; the same shape is at `Canopy.tsx:502-522`, `PlanParamDialog.tsx:41-55` and `Certificates.tsx:1135-1172`.
- Fit: add a small `NoticeDialog` beside `ActionDialog`.
- Saves about 14 in the branch, 30 with the old sites. Risk low. Pinned by `Mesh.test.tsx:182-215`, 271-300.

### 14. `--yes` refusal is a third copy
- New: `crates/ctl/src/mesh.rs:196-203` (`needs_yes`, "Run again with --yes to do it."), seven call sites.
- Existing: `crates/ctl/src/postgres.rs:231-234` (`refuse(notice, doing)`, "Run again with --yes to {doing}."), four call sites; `apps.rs:317-328` writes it inline.
- Fit: small change. Move `needs_yes` beside `main::refuse` with a `doing` argument; postgres's wording is the better one. Canopy's inline copies do not fit, as they build the notice lazily after a network call.
- Saves about 9. Risk low (message text only). Not pinned.

### 15. CLI rendering duplication in `show.rs`
- `crates/ctl/src/mesh/show.rs:278-297` and 298-321 (admitted and removed loops in `review`) write the same entry line; one `entry` helper. About 10. Pinned exactly by `mesh/tests.rs:133`.
- `show.rs:209-214` and 219-224 (`joined`) write the same host list twice. About 4. Pinned only in part by `mesh/tests.rs:201` (the removed branch is not).
- `show.rs:13` defines `UNDETERMINED` again (also `crates/ctl/src/infra.rs:55`), and `mesh.rs:329` writes the literal; `show.rs:37-39` (`time()`) is the same format as inline `infra.rs:122` and `metrics.rs:159`. Share them beside `one_line` (`logs.rs:131-143`), which is now the crate's general escaper and could move to a neutral module. About 6. Pinned by `infra/tests.rs:46`, 70 and `mesh/tests.rs:84`.
- Together about 20. Risk low.

### 16. The CLI test render helper is an exact copy
- New: `crates/ctl/src/mesh/tests.rs:26-30` (`written`).
- Existing: `crates/ctl/src/events/tests.rs:82-86` (`text`), identical; near copies in `host.rs:213-217`, `app_checks.rs:179-183`, `about/tests.rs:24-26`, `metrics.rs:320-322`, 341-343, and three inline in `infra/tests.rs`.
- Fit: small change, one crate-level `#[cfg(test)]` helper. The mesh form (taking a closure) is the best of them.
- Saves about 4 in the branch, 15 to 20 across the crate. Risk low (test only).
- Also `mesh/tests.rs:68-80` and 135-140 both merge JSON overrides into a fixture; one `with` helper, about 5.

### 17. JSON column helpers are copied
- New: `crates/core/src/runtime/mesh/store.rs:22-29` (`list`, `json`).
- Existing: `crates/core/src/runtime/postgres/catalog.rs:200-208` (`to_json`/`from_json`) and the near copy in `postgres/declarations.rs:59-67`.
- Fit: as is, moved to `runtime::db`.
- Saves about 10. Risk low. Pinned by the mesh store round trips in `runtime/mesh/tests.rs`.

### 18. Mesh file helpers repeat private ones in core
- `crates/mesh/src/files.rs:320-325` (`remove`) is `private_files::remove_if_present` (`private_files.rs:169`, private). About 6.
- `files.rs:130-136` (`has_state`) is `exists` in `runtime/secrets/key_file.rs:283-292` (private, `symlink_metadata` so a link counts). About 5. Pinned by `files/tests.rs:112`.
- `files.rs:86-91` checks the mode by hand where `private_files::exposed_mode` (`private_files.rs:17`, `pub(crate)`) exists. About 2.
- `files.rs:118` hard-codes the `.sealed` suffix that `KeyFiles::new` owns (`key_file.rs:126-131`); expose it rather than couple silently. 0 lines.
- `files.rs:236-239` (`begin_again`) deletes the database and its side files without the directory sync that `private_files::remove_durably` gives the key files; worth making consistent.
- Fit: small change (make the core helpers `pub`). Together about 13. Risk low.

### 19. Fake key stores in mesh tests
- New: `crates/mesh/src/files/tests.rs:7-34` (`Fake`) and `crates/mesh/src/process/tests.rs:24-34` (`NoKeyStore`, the same as `Fake(None)`).
- Existing: `runtime/secrets/key_file.rs:351-415` (`FakeStore`/`FakeProvider`), private to its test module.
- Fit: within the mesh crate as is; across crates only with a core test-support feature, which the workspace does not have.
- Saves about 10. Risk low (test only).

### 20. The infrastructure status builds an empty `Instance` field by field
- New: `crates/core/src/oi/handler/infra.rs:274-281`, plus the `replaced_libraries: None` lines at 99 and 232.
- Existing: none; derive `Default` on `protocol::infra::Instance`.
- Saves about 8. Risk low. Pinned by `oi/handler/infra/tests.rs`.

### 21. Relative time with the full date on hover
- New: `components/mesh/NodeTables.tsx:27-29` and 202-204 (`formatRelative`/`formatUntil` in a titled span).
- Existing: the same inline at `Infrastructure.tsx:103` and `ConnectedClients.tsx:92-96`, 141-145; no shared component.
- Fit: add one to `lib/relative.ts` with a "future" flag.
- Saves about 4 in the branch, 8 overall. Risk low. Pinned by `Mesh.test.tsx` 116-118, 238 and `Infrastructure.test.tsx`.

### 22. Grove decode and ticket checks written twice
- `crates/grove/src/node/admission/wire.rs:271-277` (`known_fields`) and `crates/grove/src/ticket.rs:141-142` both decode `Fields` and refuse unknown limiting ones; add `Fields::decode_known` in `statement.rs`. About 6. Pinned by `wire.rs:455` and the ticket tests.
- `crates/grove/src/node/invites.rs:89-92` and `ticket.rs:156-159` both check that a ticket leads somewhere; a `Ticket::leads_somewhere`. About 3. Pinned by `a_ticket_that_leads_nowhere_is_refused`.
- `admission/wire.rs:27` (`MAX_MAP = 1_048_576`) equals `streams.rs:50` (`MAX_PASSED`); share it if the spec means the same limit. 1 line.
- Together about 10. Risk low.

### 23. Polling on a timer
- New: `routes/Mesh.tsx:41`, 88-91, copying `routes/Infrastructure.tsx:30`, 236-239 (same `REFRESH_MS`).
- Existing: the same `setInterval` code in `Backups.tsx:228-231`, `CanopyDns.tsx:107-109`, `TlsHostnamesTable.tsx:192`; only `Postgres.tsx:68-93` skips hidden tabs.
- Fit: a shared polling hook that skips hidden tabs.
- Saves about 3 in the branch, about 10 overall. Risk low to medium (`Infrastructure.test.tsx` and `Backups.test.tsx` use fake timers). Not pinned for Mesh.

### 24. `replace()` polls a watch channel
- New: `crates/core/src/runtime/mesh.rs:547-560`, sleeping `TRY_EVERY` in a loop and checking `self.reached`, a `watch::Sender`.
- Existing: tokio's `subscribe().wait_for(..)`.
- Fit: small change, but the repeated `notify_one` may be load-bearing while the follow loop is mid-attempt; check before changing.
- Saves about 4. Risk medium. Pinned by `oi/handler/mesh/tests.rs:283`.

### 25. The runtime's own networks are listed three times
- New: `crates/daemon/src/main.rs:948-952` (node prefix, proxy subnet, resolver subnet, passed as `own_networks`).
- Existing: `crates/linux/src/host_report/addresses.rs:29-34` (`OwnNetworks::new`, the same three) and `crates/linux/src/data_plane/host_addresses.rs:152-158` (`infrastructure_subnets`, plus the translator's network).
- Fit: small change, one shared list; the selection logic in `linux/src/mesh_networks.rs:63-89` differs and should stay.
- Saves about 5, mainly stopping drift. Risk low. Not pinned.

### 26. `LocalAddress::is_beside` hand-rolls subnet containment
- New: `crates/grove/src/address.rs:68-86`.
- Existing: `ipnet` (workspace dependency; `IpNet::new(ip, prefix)?.contains(..)`), used by mesh and linux.
- Fit: small change, but adds a dependency to grove, and the v4-mapped canonicalisation and scope-id check remain.
- Saves about 6. Risk medium. Covered only indirectly by `node/tests/finding.rs`.

### 27. One-liners
- `crates/core/src/runtime/mesh.rs:602` (`enum Never {}`) is `std::convert::Infallible`. 1 line, no risk.
- `crates/mesh/src/networks.rs:34-43`, `process.rs:521-536`, `566-586` use `RetryGate` where `runtime/retry.rs:150-156` documents `Backoff` for a single retried thing (the daemon side uses it, `runtime/mesh.rs:155`). 0 to 3 lines; consistency. Risk low. Not pinned.
- `crates/core/src/runtime/mesh.rs:158-164` drops a caught panic's message; `panic_message` in `runtime/backups/run.rs:65-71` (private) would put it in the `mesh_unavailable` fault. 0 lines; better diagnosis. Risk low.
- `crates/linux/src/mesh_unit.rs:105` hard-codes `SEEDLING_INFRA=mesh`; `journal::INFRA_FIELD` with `InfraComponent::Mesh.as_str()` exists (as `system/translator.rs:691` uses), though the caddy and resolver units hard-code theirs too. 0 lines. Pinned by the test at `mesh_unit.rs:235`.
- `ticket.rs:26-29`, `invites.rs:93-94`, `beacon.rs:36-37`, `42-44` fill byte arrays by hand where `rand::random::<[u8; N]>()` would do; grove's older `secret.rs`, `key.rs` and `connection_id.rs` use the same fill, so change all or none. About 6. Risk low.

## Checked and does not fit
- The mesh store's SQLite wrapper (`crates/mesh/src/store.rs:44`, 79-104, 302-315) beside core's `Db`/`DbHandle` (`runtime/db.rs:758-1095`): core's is tied to its own migration table and pragmas. A shared migration runner would save about 10 lines at high risk.
- The stub mesh (`runtime/mesh/stub.rs`) cannot reuse the real `Process`: the mesh crate depends on core, and the process needs grove and a network. Its `seen` is a change counter where the real one (`process/watching.rs:63-68`) hashes what was said; worth knowing.
- The `/mesh/*` allow-list in `oi/handler/mesh.rs:30-46` repeats the method set in `answers.rs:108-183` and `stub.rs:129-402`, but passing everything through changes behaviour pinned by `oi/handler/mesh/tests.rs:78`. Method-name constants in `protocol::mesh` are the most to do.
- Grove's capped doubling back-off (`node/finding.rs:96-100`, `node/beacons.rs:124`) cannot use core's `Backoff`: grove must not depend on core.
- Grove's `DnsName` and `Place` parsing (`address.rs:37-55`, 214-245, 297-317) against core's `is_valid_dns_name` and `defs/url.rs` `parse_hostname`: different rules, spec-pinned, and grove cannot depend on core.
- `MeshName` proquint words (`address.rs:117-200`): no proquint crate in the lockfile.
- `ChoiceButton` (`RemoveDialog.tsx:121-147`) as `OutlinedActionButton`: the safety check would wrongly disable a button that only reads.
- The ticket input for `identities add` against `given_or_stdin`, and `tls.rs:530` `read_pem_arg`: different conventions.
- The control framing (request line, FIN, read to EOF under `REQUEST_LIMIT`) matches the OI protocol's and is the right choice over a Unix socket; nothing in `tokio-util` fits better.
- The mesh crate's store time conversions (`store.rs:765-788`) against `jiff`: most are `Duration`s, so only two would collapse.

## Where the branch's version is better
- `CopyField` (moved out of Canopy) could replace the read-only field and copy button in `Certificates.tsx:1113-1167`, after taking Certificates' "Copied" message. About 15 lines.
- `formatUntil` gives the "in 5d" form the design guide asks for; `Certificates.tsx:533` and `AppDetail.tsx:2820` could use it. There is no `relative.test.ts`.
- The CLI's `one_line` escaping of every server string should be adopted by `host.rs:52-150` and `canopy.rs:420-433`, which print server text unescaped.
- `shown()` (`ctl/src/mesh.rs:209-211`) gives write errors context that `infra.rs:35`, `events.rs:63` and `metrics.rs:61` lack.
- The mesh store refuses a database a later version wrote (`TooNew`, pinned by `store/tests.rs:329`) and pins migrations with a test hash; core's `Db` does neither and could adopt the refusal.
- The `.MuiAlert-action` wrapping at `routes/Mesh.tsx:165-171` is the only place that lets an alert's buttons wrap on narrow screens; `AppDetail.tsx` and `Host.tsx` alerts with buttons would benefit if it moved to the theme.
- `HostPanel`'s key/value rows (`HostPanel.tsx:28-79`) are the fifth key/value layout in the console but the only one with an action column that stacks on narrow screens. Record it in the design docs rather than conform it.

## Total
27 candidates, about 520 lines saved within the branch (about 600 with the older sites they would also serve).
The three largest are the duplicated report enum (1, about 100, medium risk), the shared mesh process test harness (8, about 40, low), and the CLI request helpers (2, about 30, low), with RemoveDialog's table and shell (3 and 4, about 55 together) next.
