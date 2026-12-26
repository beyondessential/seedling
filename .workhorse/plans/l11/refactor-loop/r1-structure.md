# Round 1: structure and dead weight

Lens: pass-through layers, state held twice, unused or test-only items, impossible-state handling, file shape, visibility, narrating comments.
Base 8281754b.
Every "unused" or "test-only" claim was checked by grepping all of `crates/` (tests, examples, fuzz, frontend).
Items marked *predates* existed at the base, but sit in files the branch reworked.

Ranked by lines saved against risk.
Estimated total: about 600 net lines, or about 630 with the high-risk #45.

## Old-design remnants

The only remnants found are two comments in `crates/grove/src/node/streams.rs` that still say "approvals" (#38).
Departure, confirmation, dismissal, review and taking over all match the current specs (`mesh/trust.md`, `mesh/joining.md`, `interface/mesh.md`).
There is no code left for distrust entries, mesh IDs or restructuring.
Hits on "MeshIdentity" and "distrust" are unrelated: the first is a type name, the second the host-report firewall wording.

## Candidates

### 1. Derive `Debug` for `Change`, `Invite` and `Saved` in place of hand-written impls
- Where: `crates/grove/src/state.rs:321-391`. The derives would go at `:143`, `:275` and `:297`.
- Replacement: delete the three impls and add `Debug` to the derives. The impls exist to keep secrets out of output. Every secret-bearing type already redacts itself:
  - `StealthSecret` prints `StealthSecret(..)` (`secret.rs:93`);
  - `Token` and `IdentityKey` have their own redacting impls (`ticket.rs:46`, `key.rs:266`);
  - `Statement` leaves out its bytes (`statement.rs:258`).
- Saves about 65 lines.
- Risk: low to medium. The output gets longer, and the change depends on every nested type staying redacted. Nothing in production code formats these types.
- Pinned by `state.rs::saved_state_shows_no_secret`, which goes on guarding against leaks.

### 2. Report `MeshChange` from the mesh process in place of the parallel `Happened` enum
- Where:
  - `crates/core/src/runtime/mesh/control.rs:177-246` (`Happened`, 13 variants plus `Unknown`);
  - `crates/core/src/runtime/mesh.rs:628-688` (`change()`, a one-to-one field copy) and `:360-378`;
  - `crates/mesh/src/forms.rs:138-207` (grove `Happening` to `Happened`);
  - `crates/mesh/src/store.rs:30,551-562`, and the `so.report(...)` sites in `crates/core/src/runtime/mesh/stub.rs`;
  - `crates/protocol/src/events/mesh.rs:25-92` (`MeshChange`).
- Replacement: the same 13 events have three forms (grove `Happening`, control `Happened`, event `MeshChange`), and the middle one only hands values on.
  - `forms::happened` would produce `MeshChange` directly.
  - `Report.what` would become `Option<MeshChange>`, with a `deserialize_with` that turns an unknown tag into `None`. That keeps MPRC#versions and keeps `Unknown` out of the public event enum.
  - `MeshChange` gains `Deserialize`.
  - `change()` and `Happened` are deleted.
  - `Happened::PrimaryChanged` becomes `MeshChange::PrimaryIdentityChanged` in the tests.
- Saves about 100 lines.
- Risk: medium. The tag names on the control socket change from `invite_issued` to `MeshInviteIssued`. That is fine before shipping, but reports already saved in a dev `mesh.db` would read as unknown.
- Pinned by `control.rs::what_a_later_version_adds_is_passed_over`, `runtime/mesh/tests.rs` (reports), `mesh/src/process/tests.rs` and `mesh/tests/two_processes.rs`.

### 3. Delete unused protocol methods
- Where: `crates/protocol/src/mesh.rs:37-43` (`NodeType::is_host`, `NodeType::is_signer`) and `:367-376` (`RemovalState::as_str`).
- Replacement: delete. The only `.is_host()` call in the repo is grove's `Changing::is_host` (`grove/src/node/connection.rs:708`). `is_signer` and `RemovalState::as_str` have no callers.
- Saves 17 lines.
- Risk: none.
- No tests.

### 4. Remove the copy of the node table in `RemoveDialog` and share one table section
- Where: `crates/web/frontend/src/components/mesh/RemoveDialog.tsx:79-119` (`Results`) and `NodeTables.tsx:31-60` (`TableSection`). The title-plus-action header appears again at `HostPanel.tsx:151-160`, and the panel markup at `Mesh.tsx:267-274` and `JoinDialog.tsx:363-367`.
- Replacement: move `TableSection` to `components/mesh/nodes.tsx` with an optional `action` prop, plus a `Panel`/`Heading` pair. `Results` then becomes a `TableSection` with a row map.
- Saves about 35 lines.
- Risk: low.
- Pinned by tests that find tables through their `aria-label`s ("Nodes it let in"), which are kept.

### 5. Remove the `params()` helper in the mesh CLI and its request-then-`Ok(())` arms
- Where: `crates/ctl/src/mesh.rs:205-207`. The same arm (`params(..)?`, then `request::<Value>`, then `Ok(())`) is repeated at `:225-239`, `283-285`, `296-299`, `313-321`, `342-347`, `359-363` and `426-428`. The three `/mesh/status` calls are at `:218`, `301` and `417`.
- Replacement: `async fn send(client, method, impl Serialize) -> Result<(), String>`, plus a `status(client)` helper.
  - Also type `ReplaceProcess` as `ReplaceResult` (`:328-330`). Today it falls back to "running version undetermined" on an unreadable answer, which breaks the AGENTS.md rule against turning "could not determine" into an answer.
- Saves about 18 lines.
- Risk: low.
- `dispatch` has no tests.

### 6. Collapse the four `ChoiceButton` branches in `RemoveDialog` into one toggle
- Where: `RemoveDialog.tsx:277-295` and `321-339`. The `asked ?? {choices: null, review: null}` destructure and the repeated `choices && review &&` checks at `219-228`, `258` and `299` go with them.
- Replacement: a `Toggle({on, onLabel, offLabel, name, onToggle})` component and a `toggled(list, id)` function. One `asked &&` check replaces the pair, since the two are always set together.
- Saves about 18 lines.
- Risk: low.
- Pinned by the `aria-label`s "Undo the removal of …" and "Keep all".

### 7. Replace `files::Found` with a plain `Result<Option<..>>`
- Where: `crates/mesh/src/files.rs:40-46` (`Found`), `:138-146` (`open` only wraps `look`'s `Err` as `Found::Unreadable`), and `process.rs:201-215`, whose first arm turns it straight back into `Err`. Tests: `files/tests.rs:50-72,172`.
- Replacement: rename `look` to `open`, returning `Result<Option<Box<Kept>>, Fault>`, and delete the enum and the wrapper.
- Saves about 15 lines.
- Risk: low.
- Pinned by `files/tests.rs`.

### 8. Write the handshake once instead of at four call sites
- Where: `crates/grove/src/node/dial.rs:136-164`; `admission.rs:486-495` and `627-631`; `connection.rs:332-337`, `369-383`, `432-437` and `695-699`. Tests repeat it at `tests/joining.rs:712-715`, `tests.rs:476` and `tests/lists.rs:215`.
- Replacement: `Inner::open_shaken(..)` and `Inner::accept_shaken(..)`, each returning `Shaken`, with `establish` taking a `Shaken`. This is the AGENTS.md rule: "several call sites implementing one wire contract is the bug".
- Saves about 15 lines.
- Risk: low.
- Pinned by the connect and joining tests.

### 9. Share one text dialog for HostPanel's three text fields
- Where: `HostPanel.tsx:295-355` (description, DNS names, add identity).
- Replacement: a local `TextDialog`. The add-identity field could reuse `TicketField` from `JoinDialog.tsx:218-230` once it is exported.
- Saves about 20 lines.
- Risk: low to medium.
- Tests find the fields by the labels "Description", "DNS names" and "Ticket", which would be kept.

### 10. Merge the active and dormant row bodies in `NodeTables`
- Where: `NodeTables.tsx:130-150` and `158-172`. The invite-expiry `<span title>` at `202-204` repeats `At`.
- Replacement: a `NodeRow({node, middle, onRemove})` component, and `At` taking a formatter.
  - The Type cell is rendered two ways today ("signer"/"member" against `TYPE_NAMES[..].toLowerCase()`). Pick one.
- Saves about 15 lines.
- Risk: low.
- Nothing pins the dormant Type text.

### 11. Share the row formatting in the CLI's `show.rs`
- Where: `crates/ctl/src/mesh/show.rs:281-296` and `304-321` (the same line format in `review`), and `212-214` and `222-224` (in `joined`).
- Replacement: `fn entry(out, result, node, by)` and `fn named_with_id(node)`.
- Saves about 14 lines.
- Risk: low.
- Pinned by `ctl/src/mesh/tests.rs` (`a_review_shows_what_becomes_of_everything_in_it`, `hosts_to_agree_to_are_listed_with_how_to_agree`).

### 12. Stop listing the forwarded methods by name in the daemon's mesh handler
- Where: `crates/core/src/oi/handler/mesh.rs:28-45`, and `THROUGH_IT` at `oi/handler/mesh/tests.rs:18-38`. The method list is written out in five places: `answers.rs`, `stub.rs`, this handler, its test, and the CLI.
- Replacement: `_ => mesh.ask(method, params, Some(actor))`. The server already routes only `/mesh/` here (`oi/server.rs:629`), and the process answers `not_found` for a method it lacks.
- Saves about 15 lines.
- Risk: low to medium. An unknown method gets `mesh_unavailable` in place of `not_found` while the process is down.
- Pinned by the handler tests through `THROUGH_IT`, which could stay as the list to test.

### 13. Work out dormancy when asked instead of caching it in `Book`
- Where: `crates/grove/src/book.rs`:
  - `:111` (field), `:161` and `:194` (initialisation);
  - `:308-310` (the `Heard` arm that clears it);
  - `:563-577` (where `outdated` reads it);
  - `:669-688` (`is_dormant`, `now_dormant`, `look_for_dormant`);
  - and the hourly call at `node.rs:675`.
- Replacement: `is_dormant(node) = heard(node).is_some_and(|h| ran() - h.at >= DORMANT_AFTER)`. The set is state cached in one place and patched up from two others.
- Saves about 15 lines.
- Risk: low to medium. A node would go dormant the moment it crosses 30 days rather than at the next hourly tick, which still meets MTRU#dormant-nodes.
- Pinned by `book/tests.rs:486-521` (the `look_for_dormant` calls would go) and `node/tests/finding.rs:172`.

### 14. End invites one way, not two
- Where: `crates/grove/src/node/admission.rs:712-735` (`use_up`) and `invites.rs:486-505` (`drop_expired`). `book.rs:249-260` (`cancelling`) and `:804-819` (`end_invite`) also each build `InviteEnded` plus `Happened(InviteCancelled)`.
- Replacement: one `Inner::end_invites(which, what)`, which returns early when nothing matches, and one private `Book::ending(id, asker)`. As a side effect, the hourly tick would stop waking every statement loop when no invite expires.
- Saves about 18 lines.
- Risk: low.
- Pinned by `a_ticket_admits_one_node_while_it_lasts` and `an_expired_ticket_gets_no_answer_at_all`.

### 15. Small tidy-ups in the mesh process
- Remove `of_files` and `of_state`, which only call `internal` (`answers.rs:803-809`).
- Drop `async` from `check_names`, `check_addresses`, `issue` and `cancel` (`answers.rs:347,374,394,418`), which await nothing.
- Inline `discard_key` (`store.rs:317-323`); `expect_key` at `:140-142` is its only caller.
- Merge `sweep` with `sweep_with` (`files.rs:276-296`), giving `sweep(&Store)`.
- Remove the closure alias `let of_state = |problem: String| Fault::of_state(problem)` (`files.rs:149`).
- Drop the annotations that restate inference: `let what: Happened` (`store.rs:552`) and `let saved: Saved` (`files.rs:190`).
- Replace `Process.blocked` (`process.rs:83`, `blocked.rs:39-48`), a `watch::Sender` that nothing subscribes to and is only `borrow()`ed in `watching.rs:96-104`, with a `Mutex`.
- Saves about 15 lines.
- Risk: low.
- Covered by `process/tests.rs`, `store/tests.rs` and `files/tests.rs`.

### 16. Simplify what the runtime keeps of the mesh process
- Where: `crates/core/src/runtime/mesh.rs:92-105` (`Reached` is `Result<Hello, String>` under another name, and `Running` is a field-for-field copy of part of `Hello`), `:425-434` (`running()`), and `:448-456` (`installed()` and `runs()`, which only call `self.process`). Also `:534-537` and `:549-557`, plus `oi/handler/infra.rs:257-267`.
- Replacement: `reached: watch::Sender<Result<Hello, String>>`, `running() -> Result<Hello, String>`, and `pub fn process(&self) -> &dyn MeshProcess` for the infra handler.
- Saves about 12 lines.
- Risk: low.
- Pinned by `oi/handler/infra/tests.rs:255` and `oi/test_support.rs:100`.

### 17. Word the "cannot read" problem once
- Where: the text is formatted from a `Fault` in five places: `process.rs:191-194` and `419-433`, and `answers.rs:187-201`, `219-238` and `685-696`. The "the mesh process is starting" text is also duplicated. `watching.rs:49-56` copies `Fault` field by field into `Standing::Unreadable`.
- Replacement: `impl Display for Fault` and a `State::problem() -> Option<(MeshState, String)>` used by `live()` and `status()`. Optionally, define `Fault` once in `control.rs` and have `Standing::Unreadable(Fault)`.
- Saves about 10 lines.
- Risk: low.
- Pinned by the unreadable-state tests in `process/tests.rs`.

### 18. Keep what the runtime told the process in one place
- Where: `crates/mesh/src/process.rs:77-81` (`told: Mutex<Option<Told>>` beside `own_networks: watch::Sender<Vec<IpNet>>`, a copy of `told.own_networks`), `:253-260` (`hold` keeps the two in step), `:111-132`, `main.rs:91-93` and `networks.rs:30-33`.
- Replacement: `told: watch::Sender<Option<Told>>`. `networks::follow` would take a receiver of it and map it to `own_networks`. This deletes the `own_networks` field, the copying in `hold` and one channel in `main.rs`.
- Saves about 10 lines.
- Risk: low to medium. The wait at `process.rs:245` on `held.besides == own` has to keep working.
- Pinned by `process/tests.rs`. The networks path is only exercised in `two_processes.rs`.

### 19. Extract one hook for the open, run, close and refresh pattern in dialogs
- Where: `Mesh.tsx:112-119`, `130-133` and `149-160` (discard); `NodeTables.tsx:187-193` and `210-213` (cancel invite); `Infrastructure.tsx:227-245` and `284-290` (replace); `HostPanel.tsx:118-131`.
- Replacement: `useDialogAction<T>(onDone)`, returning `{target, open, close, run, loading, error}`.
- Saves about 20 lines.
- Risk: medium, because HostPanel also resets its text field when it opens a dialog.
- Pinned by the discard, cancel, replace and leave tests.

### 20. Hold each identity's key once, ordered by the book
- Where: `Changing.identities: Vec<Arc<IdentityKey>>` (`grove/src/node.rs:177`) repeats the order of `book.identities()` and is patched by hand after each judgement:
  - `node.rs:253-261` and `463-471`;
  - `admission.rs:275`, `291-294`, `328-330` and `962`;
  - `trusting.rs:156-175`, `186-219` and `270-274`.
- Replacement: `keys: HashMap<NodeId, Arc<IdentityKey>>`, with order and primary taken from the book.
- Saves about 20 lines.
- Risk: medium. After `leave()` the book's primary is the new identity before its key is inserted, and the key `redeem_for` makes must go in only at `join`.
- Pinned by `tests/joining.rs:624-710` and `tests/lists.rs:352`.

### 21. Let `useJoin` own the join dialog's open state
- Where: `Mesh.tsx:202`, `233-236` and `286-298`; `JoinDialog.tsx:252-271` and `279-281` (a `result === null` guard that `Mesh.tsx` already rules out).
- Replacement: `useJoin` returns `open`, `start()`, and a `reset()` that also closes. `JoinOutcome` takes a non-null result.
- Saves about 10 lines.
- Risk: low to medium.
- Pinned by "goes on showing what was removed once the page has changed".

### 22. Make `Node::connect` and `Node::local_addr` test-only (*predates*)
- Where: `crates/grove/src/node/dial.rs:54-68` and `node.rs:318-320`. Only `node/tests*.rs` call them.
- Replacement: delete. The tests sit inside `node` and can call `inner.connect(Place::Address(..))`.
- Saves about 10 lines.
- Risk: low.
- The tests are the only callers.

### 23. Remove the pass-through `Events` type and `Node`'s second `inner` (*`Events` predates*)
- Where: `crates/grove/src/node.rs:162-171` (`Events` wraps an `mpsc::Receiver` and forwards `next()`) and `:224-229` (`Node` keeps `inner` both directly and inside `_running`).
- Replacement: return the `mpsc::Receiver<Event>`, and make `Node(Arc<Running>)`. This touches `mesh/src/process.rs:16,316` and `grove/examples/two_machines.rs:47`.
- Saves about 9 lines.
- Risk: low (a public API change).

### 24. Use one `select!` in `call_out`
- Where: `crates/grove/src/node/beacons.rs:89-127`. Both `select!` blocks repeat the `networks.changed()` arm.
- Replacement: one `select!` with `if !missing` / `if missing` guards.
- Saves about 9 lines.
- Risk: low.
- Pinned by the beacon tests in `tests/finding.rs`.

### 25. Drop parameters that only ever take one value
- `Book::note_apart`'s `was_open` (`book.rs:712-730`): its one caller, `connection.rs:650`, always passes `true`. The early return and the `if was_open` guard are dead, as is "could not be reached" in its doc comment.
- `Book::hold_invite`'s `issued: Option<&Asker>` (`book.rs:786-801`): only the test at `tests/joining.rs:437` passes `None`, and it could pass `&Asker::NOBODY`.
- Saves about 8 lines.
- Risk: low.
- No test covers the dead branch.

### 26. Remove two `Book` methods that only pass values on
- Where: `Book::plan` (`book.rs:1078-1081`) is `self.position().plan(..)`, called from `trusting.rs:55,70`. `Book::hear` (`book.rs:862-883`) is `new_among` plus building a `Judging`, has one caller (`node.rs:806-822`), and `admission.rs:373` builds the same thing inline.
- Replacement: inline both.
- Saves about 8 lines.
- Risk: low.
- The `hear_of` helper at `book/tests.rs:131` would need rewriting.

### 27. Narrow the mesh-only props on `Infrastructure` rows
- Where: `Infrastructure.tsx:107-121`, `153-162`, `193-222` and `284-290`. Every component row takes `note`, `outdated` and `onReplace`, which only mesh uses.
- Replacement: one `meshNote(status)`, and an optional `onReplace` set only for mesh.
- Saves about 8 lines.
- Risk: low.
- Pinned by `Infrastructure.test.tsx:185-214`.

### 28. Compute "the other hosts this node trusts" once
- Where: `crates/grove/src/node/finding.rs:140-142` and `285-291`, `beacons.rs:60-82` (a peekable/any/flag loop) and `admission/wire.rs:78`.
- Replacement: `Book::other_hosts()`.
- Saves about 8 lines.
- Risk: low.
- Pinned by the finding and beacon tests.

### 29. Stop overwriting `invite.node_type` in `judge_request` and reading it back in `let_in`
- Where: `admission.rs:776-783` and `814-822`. The `map_or(node_type, …)` fallback in `let_in` cannot be reached.
- Replacement: return `(Invite, NodeType)` from `judge_request`.
- Saves about 6 lines.
- Risk: low.
- Partly pinned by `tests/joining.rs:386-488`.

### 30. Write the counter-recovery retry loop once
- Where: `admission.rs:483-519` and `dial.rs:113-132`. `ATTEMPTS` and `RECOVERING` (`dial.rs:28-30`) are `pub(super)` only so that `admission.rs` can copy the loop.
- Replacement: one `Inner::recovering(|attempt| …)` helper.
- Saves about 6 lines.
- Risk: low to medium.
- Pinned by the counter tests in `node/tests.rs`.

### 31. Type `MeshStatus` as a union in TypeScript
- Where: `crates/web/frontend/src/lib/types.ts:602-617`. The null checks on fields the server always sends while running are at `HostPanel.tsx:95,141,144,145,363` and `InviteDialog.tsx:129,141`; `answers.rs:275-303` always fills them.
- Replacement: a `running` variant whose members are not null, which `Mesh.tsx` narrows on.
- Saves about 6 lines, and removes the handling of a state that cannot occur.
- Risk: low. It is a type-only change, so `tsc` finds every gap.

### 32. Move the generic CBOR field reader out of `statement.rs`
- Where: `crates/grove/src/statement.rs:468-649` (`Fields`), `:698-757` (`decode_*`, `encode_addresses`, `encode_names`). These are about 250 lines with a different job from statements, also used by `ticket.rs` and `admission/wire.rs`. The "refuse a limited map" rule is written twice (`wire.rs:271-277`, `ticket.rs:141-142`).
- Replacement: a `fields.rs` module, with one `Fields::known(..)`.
- Saves about 6 lines; this is mostly a structure change.
- Risk: low.
- Covered by the statement, ticket and wire tests.

### 33. Replace `Position.me` with a method
- Where: `crates/grove/src/trust/review.rs:184-191`. Every place that builds a `Position` sets `me` to `own[0]`: `book.rs:1084-1089` and `trust/list/tests.rs:131,585,612`.
- Replacement: `fn me(&self) -> NodeId { self.own[0] }`.
- Saves about 5 lines.
- Risk: low.

### 34. Close a node with a timeout in one place
- Where: `crates/mesh/src/process.rs:145-153` (`stop`) and `:294-299` (`restart`) are the same timeout-and-debug block.
- Replacement: `async fn close(live: &Live)`.
- Saves about 5 lines.
- Risk: low.

### 35. Pass the status query object to `Running`
- Where: `Mesh.tsx:52-59` and `173-187`. `loading`, `error` and `refetchStatus` are passed separately, with `error` typed as `ReturnType<typeof useOiQuery>["error"]`.
- Replacement: one `status` prop.
- Saves about 5 lines.
- Risk: low.

### 36. Small tidy-ups in grove
- `admission.rs:496-499`: the `match … Err(f) => return Err(f.into())` can be `?`, since `From<Failure> for JoinError` exists.
- `finding.rs:425-442`:
  - `learn()` claims to return `NodeError` but only yields `StateError`;
  - the `let changed: Result<bool, StateError> = …; Ok(changed?)` annotation restates what is inferred;
  - the BTreeSet-to-Vec round trip is not needed.
- `finding.rs:354-369`: the `(seek, DORMANT_WAIT)` / `(seek, LAST_WAIT)` match, followed by `most == DORMANT_WAIT`, can collapse to one `dormant` flag.
- `admission.rs:598-599` and `701-702`: `judged()` followed by `secrets_changed()` runs `changed()` and `retire_outdated()` twice.
- `ticket.rs`: inline `encode_number` (`statement.rs:759-762`, one use) and merge the two `impl Ticket` blocks (`ticket.rs:101-118` and `:138-163`).
- Saves about 15 lines.
- Risk: low.

### 37. Remove small pieces of duplicated or unread state in grove
- `Inner.revision` (`node.rs:204-205,269,513`) copies `book.revision`, but its one reader (`streams.rs:312-313,365`) only uses `.changed()`. Make it a `watch::Sender<()>`, or reuse `stirred`.
- "A removal awaits a decision" is defined twice (`trusting.rs:88-90`, `view.rs:507-515`). Replace both with `Book::removal_state(node)`.
- `HeldAnnouncement::number()`, `announcement_number` (`state.rs:408-418`) and `highest_seen`'s `_ => None` (`book.rs:421-427`) return `Option`s that `Book::open` and the dispatch in `node.rs:776-790` make sure are never `None`. As written, `book.rs:637` compares two `Option`s.
- Saves about 12 lines.
- Risk: low.
- Pinned by `book/tests.rs:320` and `process/tests.rs:525-552`.

### 38. Rewrite comments left from the old design, and an impossible fallback
- `crates/grove/src/node/streams.rs:284` ("keeps the approvals of members") and `:444` ("asked for approvals alone") describe approvals. They now mean member statements and admissions.
- `connection.rs:120-123`: `peer_type()`'s `unwrap_or(NodeType::DEVICE_MEMBER)` turns "not trusted yet" into a definite type. Its own comment says that cannot happen. Use `expect`, so that "could not determine" never becomes an answer.
- Saves 0 lines.
- Risk: none.

### 39. Narrow visibility so that rustc can flag dead code
- `crates/mesh/src/lib.rs:8-15`: `forms`, `libraries`, `probe` and `store` are `pub mod`. Only `files`, `networks`, `port` and `process` are used outside the crate, by `main.rs`.
  - `process::Live` (`process.rs:57`) and its fields need not be `pub`.
  - `Port::is_open` (`port.rs:94`) is test-only.
  - While these stay public, the `dead_code` lint cannot see anything in them.
- `Book::first_held` (`book.rs:1005`) is only used inside `book.rs`.
- `ctl/src/input.rs:28`: `nonempty` is used only inside `input.rs` and its test. Its two identical `map_err` messages (`:19-23`) can merge into one.
- Saves about 2 lines.
- Risk: none. It may show more dead items for round 2.

### 40. Keep `Saved.happened` in `MemoryState` only
- Where: `crates/grove/src/state.rs:317-318`, `:428` (kept across `Cleared`), `:485`, and the early return at `book.rs:311`. The mesh store never fills the field (`mesh/src/store.rs:725`).
- Replacement: a list inside `MemoryState`, with `Saved::apply`'s `Happened` arm doing nothing.
- Saves about 4 lines.
- Risk: low to medium. About 12 test sites read `snapshot().happened`.

### 41. Split `answers.rs` by job (move only)
- Where: `crates/mesh/src/process/answers.rs`, 950 lines.
  - `:789-950` maps grove errors and refusals to `OiError` (about 160 lines).
  - `:700-787` holds node lookup and form helpers (`known`, `own_identity`, `chosen`, `stands_for`, `entry_of`).
  - `:308-330` maps grove `Route` to protocol `Route`, inline.
- Replacement:
  - move the error mapping to `process/refusals.rs`;
  - move `entry_of`, `stands_for` and the `Route` mapping into `forms.rs`, which already holds every other grove-to-protocol conversion;
  - what is left is the dispatch, plus one method per request (about 600 lines).
- Saves 0 lines.
- Risk: low.

### 42. Split `admission.rs` by job (move only)
- Where: `crates/grove/src/node/admission.rs`, 997 lines.
- Replacement:
  - `admission.rs` keeps the shared types (`Redeemed`, `Outcome`, `JoinError`, `Joining`, `Holding`, `Candidate`, `Meeting`) and the shared checks (about 400 lines);
  - `admission/redeeming.rs` takes `Node::redeem`, `Inner::redeem`/`ask`, and `Changing::agree`/`taken_from_issuer`/`join` (about 330);
  - `admission/answering.rs` takes `answer_ticket`, `consider`, `judge_request` and `let_in` (about 200);
  - `use_up` moves to `invites.rs` (see #14).
- Saves 0 lines.
- Risk: low.

### 43. Gather identity management into one file (move only)
- Where: `admission.rs:213-304,442-453` (`redeem_for`, `admit_own`, `with_identity`, `introduce`), `trusting.rs:132-223,309-343` (`give_up`, `make_primary`, `said_by_another`), and `node.rs:568-660` (`renew`, `overtaken`).
- Replacement: `node/identities.rs`. It pairs naturally with #20.
- Saves 0 lines.
- Risk: low.

### 44. Split `book.rs` (move only)
- Where: `crates/grove/src/book.rs`, about 1160 lines.
- Replacement:
  - the pass-on index (`Passing`, `passing`/`numbers`/`revision`, `pass_on`, `stop_passing`, `passing_between`, `held`, `holds`, `goes_first`; `:70-75`, `112-115`, `326-381`) becomes `book/passing.rs`;
  - `Set` (`:77-104`) moves to `node/held.rs`, where it is used;
  - the four `impl Book` sections (secrets `:435-599`, announcements `:601-774`, invites `:776-820`, trust `:822-1158`) each become a file.
- Saves 0 lines.
- Risk: low.

### 45. Make `StatusResult` an enum (high risk; only together with #31)
- Where: `crates/protocol/src/mesh.rs:70-111` (eleven `Option`s plus `without_a_node`), and the `.iter().flatten()` and `is_some_and` calls in `ctl/src/mesh/show.rs:59-102`.
- Replacement: `Running { .. }` and `NotRunning { state, problem, description }`, with a custom serialisation that keeps the flat wire form.
- Saves about 30 lines.
- Risk: high. The producers in `answers.rs`, `runtime/mesh.rs` and `stub.rs` all change, and MSHM#status describes the members as nullable.

## Looked at and left alone

- `runtime/mesh/stub.rs` (666 lines) is a second implementation of every method. It serves the dev daemon (`daemon/src/main.rs:936`), the handler tests (`oi/test_support.rs:339`) and the e2e test, as `system::stub` does for the other backends. It is not dead weight.
- `Process`'s four locks (`changing`, `starting`, `telling`, `listening`) each guard a different overlap. Merging `telling` into `starting` would deadlock in `tell()`, which calls `look()`.
- `Mesh.told` in the daemon and `Process.told` in the mesh process are on opposite sides of the socket, which is by design.
- `Store` and `Unlocked` give 25 `store.store` chains. A `Deref` would read better but saves no lines.
- `Book.statements` and `Book.view` are caches derived in one place (`judge`, `open`), so they are not reconciled state.
- All 17 `MeshChange` variants are emitted, and `EVENT_KINDS.Mesh` matches them. Every `Happening`, `Standing`, `Invalid`, `ReviewError` and `Refusal` variant is reached. `Outcome::Unconfirmed` is current.
- The removal-consequence and "told" wording is duplicated between `show.rs` and the console, but one copy is Rust and the other TypeScript, so no helper can be shared.
