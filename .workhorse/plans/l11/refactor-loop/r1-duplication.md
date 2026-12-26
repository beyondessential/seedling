# Refactor loop, round 1: duplication

Scope is the branch against base 8281754b (see `scope.txt`).
Line numbers are on the branch as it stands.
Estimates are net lines saved.
Risk is risk to behaviour; for test candidates it is the chance of losing coverage.
"Pinned" names the tests that would catch a behaviour change.

Ranking weighs saving against risk: low-risk candidates in descending saving, with medium-risk ones counted at about half their saving and high-risk ones last.

Totals: 44 candidates, about 745 lines (grove product about 190, mesh process and daemon about 200, CLI and console about 175, tests about 185).

## Ranked candidates

### 1. `Change::Happened` literal built by hand at 14 sites (grove)
- `crates/grove/src/node.rs:123`; `crates/grove/src/book.rs:253, 464, 548, 792, 813, 1060, 1070`; `crates/grove/src/node/admission.rs:295, 824, 943`; `crates/grove/src/node/trusting.rs:119, 164, 207`.
- Same job: every site records a `Happening` beside the change it explains, cloning the asker. Four sites (book.rs 464, 548, 792, 813) use `changes.extend(asker.map(|a| Change::Happened { .. }))`.
- Shape: `Change::happened(what, &Asker) -> Change`, used inside the `Option::map` form too.
- Saves about 35. Risk low. Pinned by `crates/grove/src/book/tests.rs` and the node tests (event assertions).

### 2. Grove test fixture builders written in several test files
- `identity`, `id`, `admission(by, of, type) -> Signed`: `crates/grove/src/node/tests.rs:27-55` and `crates/grove/src/book/tests.rs:11-21, 76-88` (the `admission` bodies are identical; `book/tests.rs:19-21 signed()` is only an alias of `Signed::by`).
- Membership-level `admission`/`admits`/`removes`: `crates/grove/src/trust/list/tests.rs:23-46`.
- The same one-admission `Membership` inline: `crates/grove/src/node/tests/joining.rs:266-270, 757-763`, `node/tests/lists.rs:147-153`, `book/tests.rs:433-439`.
- Same job: fixed-seed keys and one-admission statements; they change together whenever `Membership` or `Admission` changes.
- Shape: move them into the existing `cfg(test)` module `crates/grove/src/testing.rs`. The mesh crate has its own copies (`crates/mesh/src/store/tests.rs:15-31`, `crates/mesh/src/process/tests.rs:632-651`); sharing those would need a grove `testing` feature, so leave them.
- Saves about 35. Risk low.

### 3. OiError constructors and params/answer helpers copied in four crates
- `crates/mesh/src/process/answers.rs:44-70` (refused, not_found, internal, answer, read); `crates/core/src/runtime/mesh/stub.rs:118-128` (invalid, read, answer); `crates/core/src/runtime/mesh.rs:604-614` (unavailable, internal, result); `crates/mesh/src/lib.rs:17-19` (invalid); inline `RequirementsInvalid` at `crates/linux/src/mesh_control.rs:151-154`.
- Same job: identical bodies, with one exception that is a latent bug. The stub's `read` (stub.rs:122-124) lacks the real process's `Null` to `{}` coercion (answers.rs:64-69). The daemon forwards absent params as `Null` (`crates/core/src/oi/server.rs:631`), so the stub refuses requests the real process accepts.
- Shape: `OiError::{invalid, refused, unavailable}` and an `internal(impl Display)` in `crates/protocol/src/error.rs`, plus one `read_params`/`to_answer` pair beside `control::Request`, used by the process and the stub alike.
- Saves about 30. Risk low (changes the stub to match the process, which is the intent). Pinned by `crates/core/src/oi/handler/mesh/tests.rs` (codes) and the `mesh_control` tests.

### 4. Two parallel mesh event enums with a field-for-field copy between them
- `crates/core/src/runtime/mesh/control.rs:189-246` (`Happened`), `crates/protocol/src/events/mesh.rs:27-92` (`MeshChange`), and `crates/core/src/runtime/mesh.rs:628-688` (`change()`, which rewraps 13 variants).
- Same job: the payloads are identical. Differences are only the serde tag names (`invite_issued` against `MeshInviteIssued`), one variant name (`PrimaryChanged` against `PrimaryIdentityChanged`), `Happened::Unknown`, and four `MeshChange` variants only the daemon emits.
- Shape: one payload struct per variant in `protocol`, carried as a newtype by both enums, so `change()` is one short arm per variant (about 50). Fuller option: one enum with `alias` for the control-wire names (about 90), which couples the control wire to the public event form.
- Saves about 50 (90 fully merged). Risk medium: both are wire formats. Pinned only in part: `crates/core/src/runtime/mesh/tests.rs` covers SecretRotated, PrimaryChanged and ProcessReplaced, `events/mesh.rs` tests the event form, the control.rs test covers Unknown; the per-variant field mapping is unpinned.
- The grove `Happening` to `Happened` step in `crates/mesh/src/forms.rs:138-207` is a real type conversion and stays.

### 5. Console test boilerplate in `Mesh.test.tsx`
- Confirm-then-send flow: `crates/web/frontend/src/routes/Mesh.test.tsx:166-170, 239-244, 415-420, 433-435, 469-474, 485-489`.
- Multi-line `waitFor(...toHaveBeenCalledWith...)`: `242-244, 357-362, 407-414, 418-420, 449-451, 458-460, 487-489`.
- Dialog-closed wait: `300, 363, 416, 452`.
- Nested `show({}, { fixtures: {...} })`: `183-197, 221-237, 252-263, 281-293, 333-336, 444, 464-467`; invite objects written out at `187-194, 226-232`.
- Same job throughout: one interaction idiom and one fixture shape.
- Shape: `confirms(opener, confirm, method, params)`, `sent(method, params)`, `closed()`, an `invite()` builder and `show(of, fixtures, options)`.
- Saves about 30. Risk low.

### 6. Mesh store single-statement writes and JSON garbling
- `self.write(|t| { t.execute(sql, p)?; Ok(()) })`: `crates/mesh/src/store.rs:125-137, 152-161, 209-221, 226-235, 237-245, 276-286`.
- `map_err(|_| Garbled { what })` around serde_json: `store.rs:120, 127, 186-187, 498-499, 552-553`.
- Same job: yes.
- Shape: `Store::execute(sql, params)` and `to_json`/`from_json(what)`.
- Saves about 25. Risk low. Pinned by `crates/mesh/src/store/tests.rs`.

### 7. Node test "same setup with different state"
- `crates/grove/src/node/tests/finding.rs:37-44 knows` and `node/tests/lists.rs:32-43 Running::knowing` are identical.
- Snapshot-apply-swap: `crates/grove/src/node/tests.rs:246-251 restored, 359-362, 690-693`; `node/tests/joining.rs:25-31 alone, 75-84 again`.
- `Saved::default()` then apply each change: `node/tests.rs:58-87 admitted`, `joining.rs:35-51 elsewhere`, `crates/grove/src/book/tests.rs:90-108 saved`.
- Shape: `fn saved(changes) -> Saved`, `Setup::with_saved(saved)` and `Setup::knowing(changes)` in `node/tests.rs`.
- Saves about 25. Risk low.

### 8. RemoveDialog toggle buttons written four times
- `crates/web/frontend/src/components/mesh/RemoveDialog.tsx:277-295` (Keep/Remove) and `321-339` (Undo/Leave removed).
- Same job: a pair of `ChoiceButton`s flipping one node id in or out of `choices.keep` or `choices.undo`.
- Shape: one `Toggle({ on, onLabel, offLabel, nodeName, list, id, set })` that picks the label and `safe` flag from `on`.
- Saves about 22. Risk low. Pinned by the "Removing" tests in `Mesh.test.tsx` (by aria-label).

### 9. Titled table shell written twice
- `crates/web/frontend/src/components/mesh/NodeTables.tsx:31-60` (`TableSection`) and `RemoveDialog.tsx:79-119` (`Results`).
- Same job: heading, outlined `TableContainer`, small labelled table, header row ending in an empty cell. `Results` only adds an "all" action beside the heading.
- Shape: `TableSection` with an optional `action`; `Results` passes its rows as children.
- Saves about 20. Risk low. Pinned by aria-label queries in `Mesh.test.tsx`.

### 10. Hand-written `as_str` ladders repeating serde's `rename_all`
- `crates/protocol/src/mesh.rs:27-36` (NodeType), `287-295` (Reason), `367-375` (RemovalState).
- Same job: each restates the snake_case serde names.
- Shape: strum `IntoStaticStr` with `serialize_all = "snake_case"` (strum is in core already; adds it to protocol).
- Saves about 20. Risk low. Pinned by `crates/ctl/src/mesh/tests.rs`.

### 11. Handler refusal tests repeat the process's refusal tests
- `crates/core/src/oi/handler/mesh/tests.rs:107-148` covers six cases (days 31, unknown node for review and dismiss, leave, end-former) already checked against the real process at `crates/mesh/src/process/tests.rs:235-318`.
- Overlapping coverage at two layers: the handler runs on `StubMesh`, so all it can show is that codes pass through. One `RequirementsInvalid` and one `NotFound` case carry that.
- Shape: shrink the handler table to two cases.
- Saves about 22. Risk low to medium (drops checks of the stub's own refusals, which only matter as a test double).

### 12. CLI request plumbing repeated nine times
- `params` then `request::<Value>` then `Ok(())`: `crates/ctl/src/mesh.rs:226-228, 231-233, 236-238, 283-285, 297-298, 319-320, 344-346, 360-362, 426-427`; `/mesh/status` fetched the same way at `218, 301, 417`.
- Same job: yes.
- Shape: `send(client, method, impl Serialize) -> Result<(), String>` (absorbs `params`, `:205-207`) and `status(client)`.
- Saves about 18. Risk low. `crates/ctl/src/mesh/tests.rs` pins parsing only; the request plumbing is untested.

### 13. Small mesh-crate test helpers
- Network skip guard: `crates/mesh/src/process/tests.rs:344-347, 487-490, 587-590` (move the message into `own_address` and use `else { return }`, as `Link::new` does).
- `"sealed": false, "begun": ...` tell: `process/tests.rs:174, 380, 470, 595, 656`; `crates/mesh/tests/two_processes.rs:116, 310`.
- Issue-then-join: `two_processes.rs:234-237, 327-330`.
- Tempdir plus directory pair: six times in `crates/mesh/src/files/tests.rs` (`69-71` through `181-182`).
- Saves about 18. Risk low.

### 14. Forgetting invites that match a test (grove)
- `crates/grove/src/node/invites.rs:149-165` (`drop_expired`) and `crates/grove/src/node/admission.rs:715-737` (`use_up`): collect ids, `end_invite(id, None)` each, log failures, then `changed()`. `use_up` skips `changed()` when nothing matched; keep that.
- Related: `crates/grove/src/book.rs:240-251` (`cancelling`) builds the same two changes as `end_invite` (`book.rs:806-816`).
- Shape: `Inner::forget_invites(pred, what)` and `ending_changes(id, asker)`.
- Saves about 16. Risk low. Pinned by `node/tests/joining.rs` and `node/tests/lists.rs`.

### 15. Wire-number tables written three ways (grove)
- `crates/grove/src/trust.rs:66-90` (`NodeType` has a `NUMBERED` array and a separate `number()` match); `crates/grove/src/node/admission/wire.rs:198-218` (`Refusal`, by position in a table); `crates/grove/src/node/held.rs:26-36, 176` (`Asks`, `ALL` plus a match); `crates/grove/src/statement.rs:576-579, 785-788` (`Reason` via `REASON_*` consts); `crates/grove/src/transport.rs:227` with `crates/grove/src/node/connection.rs:286-296` (`Closing::ALL` and `End::of`).
- Same job: map a closed set to wire numbers and back.
- Shape: one `const TABLE: [(Self, u64)]` per type with a shared `number`/`of` pair, or a small `Numbered` trait.
- Saves about 15. Risk low. Pinned by the `wire.rs` hex fixtures, `held.rs` and `statement.rs` tests.

### 16. Mesh method names as string literals in five places
- `crates/core/src/oi/handler/mesh.rs:22-46`, `crates/mesh/src/process/answers.rs:94-183`, `crates/core/src/runtime/mesh/stub.rs:327-601`, `crates/core/src/runtime/mesh.rs:460, 474, 483, 494`, `crates/ctl/src/mesh.rs:218-427`.
- Same contract, different bodies (the stub is a deliberate fake). The handler test's `THROUGH_IT` (`oi/handler/mesh/tests.rs:19-39`) is a different list (it adds describe, names and addresses, which wait on the process but are answered by the runtime) and should stay independent.
- Shape: method constants and `PASSED_THROUGH: &[&str]` in `protocol::mesh`; the handler matches `m if PASSED_THROUGH.contains(&m)`.
- Saves about 15; the main gain is that the lists cannot drift. Risk low. Pinned by `oi/handler/mesh/tests.rs`.

### 17. Small grove pairs
- Merge a type into a map (`entry(n).and_modify(..).or_insert(t)`): `crates/grove/src/trust/list.rs:293-296, 432-436, 440-444`.
- Refusing in `establish` (`close_as(Refused); return Err(NotTrusted)`) four times: `crates/grove/src/node/connection.rs:464-498` (a local closure, as `shake_hands` does at 402).
- Counter from a mesh key statement: `node/connection.rs:235-238`, `book.rs:422-426`.
- Accepting an arrival under terms: `node/connection.rs:684-688`, `node/admission.rs:622-625`.
- Rejecting top-level limit fields: `node/admission/wire.rs:270-277`, `crates/grove/src/ticket.rs:141-142` (same rule, two error types).
- Ticket "nowhere to go": `ticket.rs:157-160`, `node/invites.rs:89-92`.
- Former secret ids (`secrets().iter().skip(1).map(id)`): `book.rs:491-497, 573-576`, `node.rs:369-375`.
- Live connections: `crates/grove/src/node/finding.rs:160-166`, `node.rs:497-504`.
- Each the same job. Saves about 25 together. Risk low. Pinned by the node tests and `trust/list/tests.rs`.

### 18. Inline monospace spans
- `<Box component="span" sx={mono}>`: `crates/web/frontend/src/routes/Mesh.tsx:145, 356`, `components/mesh/HostPanel.tsx:185, 196, 259, 388`, `components/mesh/InviteDialog.tsx:131`, `components/mesh/nodes.tsx:39, 59`.
- Shape: `<Mono>` in `nodes.tsx`.
- Saves about 14. Risk low.

### 19. Deterministic CBOR array prologue (grove)
- `crates/grove/src/node/held.rs:167-174, 195-202`, `crates/grove/src/node/streams.rs:157-162`, `crates/grove/src/statement.rs:418-425`.
- Same job: check determinism, open a decoder, check `array() == Some(n)`. `decode_passed` (`statement.rs:383`) checks determinism by re-encoding on purpose and stays.
- Shape: `cbor::array(encoded, len) -> Option<Decoder>`.
- Saves about 12. Risk low. Pinned by the `held.rs` and `statement.rs` tests and the fuzz target.

### 20. Reacting to a book insert (grove)
- `match held { Ok(true) => .., Ok(false) => {}, Err(e) => error!(..) }`: `crates/grove/src/node.rs:557-561, 693-696, 817-822, 840-845, 855-861, 875-879`; `crates/grove/src/node/finding.rs:416-420`. `hear_secret` has a third arm and keeps it.
- Shape: `took_in(result, what, on_change)`.
- Saves about 12. Risk low. Pinned by the node tests.

### 21. NodeTables active and dormant rows
- `crates/web/frontend/src/components/mesh/NodeTables.tsx:130-150, 158-172`.
- Same row; the type cell differs on purpose (signer/member in the split tables, full type in the mixed dormant table).
- Shape: `NodeRow({ node, typeCell, thirdCell })`.
- Saves about 12. Risk low. Pinned by "puts nodes not heard from apart" in `Mesh.test.tsx`.

### 22. CLI review rows and host lines
- `crates/ctl/src/mesh/show.rs:281-297` (admitted) and `304-321` (removed); host loops at `212-214, 222-224`.
- Same shape: result, "by X" unless X is the node itself, then the line.
- Shape: `row(out, result, &node, by)` and `host_line`.
- Saves about 12. Risk low. Pinned by `crates/ctl/src/mesh/tests.rs` (`a_review_shows_what_becomes_of_everything_in_it`, `hosts_to_agree_to_are_listed_with_how_to_agree`).

### 23. Node test accessors stranded in one file
- `Running::standing` and `Running::happened` live in `crates/grove/src/node/tests/lists.rs:7-9, 27-30`, while `node/tests/joining.rs` writes `.node.standing(id(..))` 15 times, `state.snapshot().happened` 4 times and a closure at 177.
- `mesh.start(mesh.setup(n))` at `node/tests/finding.rs:98, 129, 188, 401, 454` where `mesh.node(n)` exists.
- Setup then set `accepted`: `crates/grove/src/node/tests.rs:417-426, 444-448`.
- Shape: move the accessors to `node/tests.rs`, add `Mesh::accepting(seed, accepted)`.
- Saves about 12. Risk low.

### 24. `NodeSummary` builder in two test crates
- `node(id, description)`: `crates/core/src/runtime/mesh/tests.rs:66-75` and `crates/ctl/src/mesh/tests.rs:16-24`; JSON base-plus-overrides merge written twice at `ctl/src/mesh/tests.rs:82-84, 143-147`.
- Shape: a local `with(base, more)` (about 4); sharing the builder across crates needs a protocol test feature (about 8 more).
- Saves about 12. Risk low.

### 25. `Admission { node, node_type, invited_by: None }` literal
- `crates/grove/src/trust/review.rs:182-186`, `crates/grove/src/node/trusting.rs:334-338`, `crates/grove/src/node/admission.rs:264-268, 352-356`, plus five test sites.
- Shape: `Admission::new(node, node_type)`.
- Saves about 11. Risk low.

### 26. Redacted `Debug` written three times
- `crates/protocol/src/mesh.rs:225-234, 250-259, 417-425`.
- Same job: each redacts a ticket.
- Shape: a `#[serde(transparent)]` ticket-text newtype with a redacted `Debug`.
- Saves about 12. Risk low to medium (the field type changes at answers.rs, stub.rs and ctl). Pinned by `no_ticket_shows_in_debug_output`.

### 27. Opening a stream and writing its kind (grove)
- `crates/grove/src/node/streams.rs:99-101, 129-130, 229-231, 355-358, 374-375, 424-427`.
- Same job: every stream begins with its kind number (MWIR#streams).
- Shape: `open_uni(quic, kind)` plus a bidirectional variant.
- Saves about 10. Risk low. Pinned by the node tests.

### 28. "Description (mesh name)" written three times
- `crates/mesh/src/forms.rs:74-82` (`called`), `crates/core/src/runtime/mesh/faults.rs:25-37` (`name`/`names`), `crates/ctl/src/mesh/show.rs:15-28`.
- Same rule (MADR#descriptions). The console's `nameOf` differs on purpose (description or mesh name) and stays.
- Shape: `NodeSummary::called()` in protocol; callers keep their own joiner and sanitising.
- Saves about 10. Risk low. Pinned by the fault texts in `runtime/mesh/tests.rs` and `ctl/src/mesh/tests.rs`.

### 29. Fault formatting
- `"{file}: {problem}"`: `crates/mesh/src/process/answers.rs:194-196, 234, 692`, `crates/mesh/src/process.rs:429-432`, `crates/core/src/runtime/mesh/stub.rs:330`.
- `Fault::of_state(e.to_string())`: `crates/mesh/src/files.rs:152-171, 192`, `process.rs:213, 238, 276`.
- Shape: `impl Display for Fault`; `of_state(impl Display)`.
- Saves about 10. Risk low. Pinned by `crates/mesh/src/files/tests.rs` and the unreadable-state process tests.

### 30. Confirm-then-refetch action written by hand three times
- `crates/web/frontend/src/routes/Mesh.tsx:112-119` (discard), `components/mesh/NodeTables.tsx:187-193` (cancel invite), `routes/Infrastructure.tsx:241-245` (`submitReplace`, added on this branch).
- Same job: `useOiAction` plus an open flag; on success, close and refetch.
- Shape: `useConfirmedAction(method, onDone)`.
- Saves about 10. Risk low. Pinned by the discard and cancel-invite tests in `Mesh.test.tsx` and by `Infrastructure.test.tsx`.

### 31. Small console repeats
- `const secondary` in `NodeTables.tsx:25` and `InviteDialog.tsx:30`.
- Address splitter `split(/[\s,]+/).filter(Boolean)` at `HostPanel.tsx:318`, `InviteDialog.tsx:78` (and before this branch at `CanopyDns.tsx:126`, `Certificates.tsx:1024`).
- `<span title=toLocaleString>` at `NodeTables.tsx:202-204` repeats `At` (`:27-29`).
- has/have choice at `Mesh.tsx:352`, `HostPanel.tsx:97`, `Infrastructure.tsx:207`.
- Saves about 10. Risk low.

### 32. Small daemon and process repeats
- State turned into a problem text: `crates/mesh/src/process/answers.rs:189-201` (`live`) and `220-238` (`status`); the Unreadable prefix differs and must be kept (`State::live_or(..)`, about 8).
- `Ok(json!({}))` at seven sites in answers.rs, `nothing()` at six in stub.rs and `crates/core/src/runtime/mesh.rs:529` (methods return `()`, one place maps it, about 5).
- Ordered de-duplication loops: `answers.rs:350-361, 380-386` (about 4).
- Saves about 17. Risk low to medium (the `live` prefix).

### 33. New-identity block and departure flow
- Identical five-line new-identity block: `crates/mesh/src/process/answers.rs:550-555, 647-652` (`Process::new_identity`, low risk).
- Departure flow (note departing, act, `stay_unless_departed` on error): `leave` (`answers.rs:544-566`) and `give_up` (`586-595`) (`depart(node, act)`, medium risk: crash-recovery persistence under docs/failure-modes.md).
- Saves about 10. Pinned by `crates/mesh/src/process/tests.rs` and `crates/mesh/tests/two_processes.rs`.

### 34. Node config built by hand in a test
- `crates/grove/src/node/tests/joining.rs:497-511` rebuilds what `Mesh::start` does at `node/tests.rs:212-239`.
- Shape: `Setup { resolver: Arc::new(names), state, ..network.setup(2) }`. Check first that `Node::start` (not `start_accepting`) and announcing nothing do not matter to what it asserts.
- Saves about 10. Risk low to medium.

### 35. RemoveDialog rebuilds the ActionDialog skeleton
- `crates/web/frontend/src/components/mesh/RemoveDialog.tsx:232-235, 351-366` against `components/ActionDialog.tsx:40-61`.
- Same job: one request, submit disabled while loading or not ready (`!asked` is `canSubmit`). Needs a `maxWidth` prop; `pt: 1` is the only visual difference.
- Saves about 18. Risk low to medium (layout). Pinned by the "Removing" tests.

### 36. HostPanel's three single-field dialogs
- `crates/web/frontend/src/components/mesh/HostPanel.tsx:295-311` (description), `312-334` (names), `335-355` (add identity).
- Same ActionDialog over one TextField, differing in data; the fields differ in autofocus, multiline, helper text and mono style.
- Shape: a table of `{ title, submitLabel, method, params(text), fieldProps, canSubmit }` keyed by `open`, rendered once.
- Saves about 20. Risk medium. Pinned by "sets the description and the DNS names"; the add-identity dialog is untested.

### 37. Trusted other hosts (grove)
- `book.others().filter(host).map(node)`: `crates/grove/src/node/beacons.rs:61-66`, `crates/grove/src/node/finding.rs:140-142, 285-290`, `crates/grove/src/node/admission/wire.rs:78`.
- Shape: `Book::other_hosts()` (low risk). The "reaches no host" test at `beacons.rs:67-73` and `finding.rs:291` is the same rule once finding's `sought.is_empty()` guard is counted (`Changing::reaches_no_host()`, medium risk).
- Saves about 8. Pinned by `node/tests/finding.rs`.

### 38. Encoding a list of byte strings (grove)
- `crates/grove/src/statement.rs:853-857` (ended secrets), `crates/grove/src/node/streams.rs:147-155` (`encode_retired`), `crates/grove/src/node/admission/wire.rs:115-119` (environments).
- Shape: `encode_byte_list(out, iter)`.
- Saves about 8. Risk low. Pinned by the `statement.rs` and `wire.rs` tests.

### 39. Identities change plus event (grove)
- `Change::Identities(..)` plus a Happening: `crates/grove/src/node/admission.rs:289-303`, `crates/grove/src/node/trusting.rs:156-168, 200-211`.
- Shape: `Changing::identities_change(&[Arc<IdentityKey>], Happening, asker)`.
- Saves about 8. Risk low. Pinned by the node tests.

### 40. Ticket field written twice
- `crates/web/frontend/src/components/mesh/HostPanel.tsx:344-353` repeats `TicketField` (`components/mesh/JoinDialog.tsx:26-38`).
- Shape: export `TicketField` with `label` and `helperText`.
- Saves about 8. Risk low. No test covers the add-identity dialog.

### 41. Core daemon test fixture
- `let (db, process) = (db(), Arc::new(StubMesh::default()))` eight times in `crates/core/src/runtime/mesh/tests.rs` (102, 143, 197, 218, 307, 337, 361, 403); `until("it is up", ..)` at 203, 339, 371.
- `nodes(oi)` decoded by hand at `crates/core/src/oi/handler/mesh/tests.rs:168-170, 183`, beside the existing `status(oi)` helper.
- Shape: `fn stub()`, `Daemon::until_up`, `fn nodes(oi)`.
- Saves about 8. Risk low.

### 42. Mesh-process `Host` written twice
- `crates/mesh/src/process/tests.rs:45-149` and `crates/mesh/tests/two_processes.rs:100-211` both define `ask`, `status`, `id`, `nodes`, `happened`, `until`; bodies match apart from timeout and a name prefix. `until_connected` (`two_processes.rs:196-205`) is rewritten as closures at `process/tests.rs:365-372, 473-476`; departure-known waits at `process/tests.rs:442-445` and `two_processes.rs:362-365`.
- Same job over different transports (in-process `answer` against the socket) with different error types.
- Shape: `Host::until_connected` within `process/tests.rs` (about 8, low risk); a shared trait across the unit and integration tests needs a `testing` feature or `#[path]` (about 40, medium risk to build structure).
- Saves about 8 (40 with the shared trait).

### 43. Small leftovers
- New mesh of one after leaving: `crates/grove/src/node.rs:116-129` (`begin_again`) and `crates/grove/src/node/trusting.rs:116-126` (`leave`) (`mesh_of_one_after`, about 7, low). Pinned by `node/tests/joining.rs`.
- Connection retry while counters recover: `crates/grove/src/node/dial.rs:113-132` and `crates/grove/src/node/admission.rs:474-511` (generic `with_recovery`, about 6, medium: the redeem loop also selects on `counter_refused`).
- ctl time format and `UNDETERMINED`: `crates/ctl/src/mesh/show.rs:13, 37-39` repeat `crates/ctl/src/infra.rs:55, 122` (and `metrics.rs:159`); move to `crates/ctl/src/logs.rs` (about 5, low). Pinned by `crates/ctl/src/infra/tests.rs`.
- Panel card: `crates/web/frontend/src/routes/Mesh.tsx:267-274` and `components/mesh/JoinDialog.tsx:171-175` (`Panel({ title })`, about 5, low).
- `book/tests.rs` limited statements: `crates/grove/src/book/tests.rs:55-58, 71-74` (`fn limited`, about 4, low).
- Mesh directory and socket name in two crates: `crates/linux/src/mesh_unit.rs:54, 192` against `crates/mesh/src/files.rs:30` and `crates/mesh/src/main.rs:89`. A wire contract written twice (AGENTS.md calls that the bug); constants beside `control::REVISION`. About 0 lines, low risk, removes drift.
- Saves about 27 together.

### 44. The three passes in `Statements::view` (grove, high risk)
- `crates/grove/src/trust/list.rs:136-192`: hosts, then device signers, then device members, each "skip the wrong kind, note type, skip refused or departed, trust".
- Look alike but differ in whether the signer set grows (a queue, appending, or not at all). This is the core MTRU trust computation.
- Shape: one pass with a predicate and a growth policy.
- Saves about 15. Risk high. Pinned heavily by `crates/grove/src/trust/list/tests.rs`. Leave unless a later round wants it.

## Checked and kept separate

- `StubMesh` against the real process (`crates/core/src/runtime/mesh/stub.rs` against `crates/mesh/src/process/answers.rs`): a deliberate fake whose messages and refusals differ on purpose. Only the helper layer (candidate 3) is shared.
- Grove to protocol conversions in `crates/mesh/src/forms.rs` (node type, reason, read reason, removal state): real cross-type mappings.
- Per-kind blocks in `crates/core/src/runtime/mesh/faults.rs` `settle`: `sync` is already the table; each kind has its own subject and text.
- `site_proxy::keep_mesh_port_from_apps` and `keep_mesh_port_from_sites`: different data shapes, already sharing `on_mesh_port`.
- The `RetryGate` loops in `look_again` and `keep_port`: different triggers.
- CLI against console wording (removal consequence `show.rs:242-256` / `RemoveDialog.tsx:55-69`, told/departed `show.rs:403-418` / `Mesh.tsx:369-390`, reason labels `show.rs:269-276, 339-343` / `RemoveDialog.tsx:33-40`, old-secret wording, node type names `show.rs:30-35` / `nodes.tsx:6-11`): the CLI names flags and commands, the console names buttons, so they change for different reasons. Only the three-way consequence decision could move to the server as a `Review` field (about 6 lines, protocol change); not worth it.
- `From<Failure>` for `JoinError` and `ConnectError` (`admission.rs:982`, `dial.rs:247`): map `Lost` differently for different callers.
- `objection`, `agree`, `judge_request` in `admission.rs`: each end has its own refusal rules.
- `Candidate` (`admission.rs:112-146`) and `Opened` (`connection.rs:335-350`): both close on drop but wrap different stages; `Candidate` must not run the trust checks.
- The three loops in `book.rs` `followed()` (1012-1063): different conditions.
- Hand-written `Debug` for `Change` (`state.rs:333-379`): exists to keep secrets out of logs.
- `DnsName` and `Description` newtype boilerplate (`address.rs`): a macro would save about 8 lines; not worth it.
- `THROUGH_IT` in the handler tests against the handler's dispatch list: different lists (see 16); sharing would stop the test checking dispatch independently.
- "Says who heard" in `ctl/src/mesh/tests.rs:225-234` and `Mesh.test.tsx:426-438`: two renderers.
- `trust/list/tests.rs`'s own `Mesh` model against `node/tests.rs`'s `Mesh`: different layers.
- Test tables: no crate uses rstest, and the Rust tests already loop over arrays inline where inputs vary (`node/tests.rs:412`, `joining.rs:228`, `runtime/mesh/tests.rs:356`), so the test gains are from shared fixtures rather than new table tooling.

## Found along the way

- `StubMesh` `read` (`crates/core/src/runtime/mesh/stub.rs:122-124`) does not treat absent params (`Null`) as `{}`, unlike the real process (`crates/mesh/src/process/answers.rs:64-69`). Candidate 3 fixes it by sharing the helper.
