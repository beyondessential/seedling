# Refactor loop, round 1: altitude

Scope is everything L11 changed against `8281754b`, from `scope.txt`.
Counts below are product lines added by the branch (tests apart), as `scope.txt` gives them.
Grove was sampled at module level and read closely only in `statement.rs`, `state.rs`, `book.rs` (open, commit, take-up), `node/view.rs`, `node/admission/wire.rs`, `beacon.rs`, `ticket.rs` and `address.rs`; the other node modules were judged from their outlines.

## Verdict by area

| Area | Now | From scratch | Where the gap is |
| --- | --- | --- | --- |
| `crates/grove` | 8,870 added, 1,524 removed (about 7,350 net) | about 7,250 | Hand-written `Debug` impls that the redacting leaf types already make unnecessary (4), hand-counted CBOR map lengths (6). The rest is protocol logic that the 2,100 lines of mesh specs drive; no layering excess found. |
| `crates/mesh` | 3,837 | about 3,600 | The store maps every `Change` variant to its own table both ways (2). `answers.rs` is mostly real content: dispatch, conversions and about 200 lines of operator-facing refusal prose. |
| `crates/core/src/runtime/mesh*` | 1,953 | about 1,700 | A second copy of the event enum and its converter (1); a stub that re-implements process semantics the daemon only forwards (3). |
| `crates/core/src/oi/handler/mesh.rs` | 50 | about 35 | An explicit forward list that duplicates the process's own method set (5). |
| `crates/ctl/src/mesh*` | 875 | about 850 | Near minimal. The prose in `show.rs` is the content. Small gains from (5) and (8). |
| `crates/protocol/src/mesh.rs`, `events/mesh.rs` | 777 | about 750 | Three hand `Debug` impls for tickets (7). Otherwise near minimal. |
| Frontend (`Mesh.tsx`, `components/mesh/`, types, infra) | 2,180 | about 2,100 | Near minimal. Hand-written TS types follow the repo's convention (no codegen anywhere), so they are not counted as excess. |
| `crates/linux/src/mesh_*` | 725 | about 715 | Near minimal. `HeldAddress` and grove's `LocalAddress` are the same three fields (see "Judged irreducible"). |

The feature is close to its from-scratch size.
The excess is not spread through the code but sits at a few seams where two sides were built separately; the candidates below come to about 580 product lines and 80 test lines, roughly 3% of the product code.

### The shapes of a node, and of an event

Node: grove (`NodeId`, `About`, `Peer`, `HeldRemoval`, `Host`, `trust::Review`) becomes protocol (`NodeSummary`, `Node`, `Removal`, `Review`, `Admitted`, `Removed`) in `crates/mesh/src/forms.rs` and `process/answers.rs`, which the CLI and console then display.
That one conversion is unavoidable, since `seedling-protocol` cannot depend on grove (grove pulls in QUIC and aws-lc) and grove should not know the operator interface.
It costs about 150 lines and is about as small as it can be.
Display is duplicated in small ways only (candidate 8).

Event: grove `state::Happening` (typed IDs) becomes `control::Happened` (strings, snake_case tags) in `forms::happened`, then `events::mesh::MeshChange` (strings, `Mesh*` tags) in `runtime/mesh.rs::change`.
`Happened` and `MeshChange` carry identical fields, so the middle shape exists only because the process side and the event side were built apart (candidate 1).

### Ownership between daemon, process and grove

No overlapping ownership worth removing was found.
The daemon owns lifecycle, operator settings, reports-to-events and faults; the process owns the node, its store and the answers; grove owns the protocol.
The settings round trip (daemon asks the process to check a description, keeps it, then tells the process) looks like duplication but is deliberate, since the settings must outlive a discarded or unreadable node and `/mesh/status` shows the description while the process is down (MPRC#direction, MSHM#status).
The daemon's `told` cache in `Mesh::tell` repeats the process's own "same as before" check, but the mutex around it also orders tells, so it stays.

## Candidates, ranked by lines saved against risk

### 1. Fold `control::Happened` into `MeshChange`

- Files: `crates/core/src/runtime/mesh/control.rs:189-246` (the enum), `crates/core/src/runtime/mesh.rs:628-688` (`change`), `crates/mesh/src/forms.rs:138-207` (`happened`), `crates/mesh/src/store.rs:551-563`, every `Happened::` in `stub.rs` and the tests.
- Replacement: derive `Deserialize` on `seedling_protocol::events::mesh::MeshChange` and have `forms::happened` return `MeshChange` directly. `Report.what` becomes `Reported`, an untagged enum of `Known(MeshChange)` and `Unknown(serde_json::Value)`, which keeps MPRC#versions ("what a later version adds is passed over"). `Mesh::record` matches `Known` to publish and `Unknown` to warn and record without an event, exactly as `change` returning `None` does now. `PrimaryChanged` takes `MeshChange`'s name, `PrimaryIdentityChanged`. The control wire changes tag spelling only, which is free while `REVISION` is 1 and nothing has shipped.
- Net saving: about 115 lines (the 58-line enum, the 60-line converter, less a few for `Reported`).
- Risk: low.
- Pinned: yes. `control.rs` tests the unknown case, `runtime/mesh/tests.rs` records reports as events, `crates/mesh/src/process/tests.rs` and `tests/two_processes.rs` match on the reported variants (they switch to `MeshChange::*`).

### 2. One keyed table for everything grove saves, in place of a table per `Change` variant

- Files: `crates/mesh/src/store.rs:353-722` (`make` and `read`, about 370 lines), `crates/mesh/src/store/v1.sql` (11 of its 17 tables).
- Replacement: grove gains a codec for its state payloads (`HeldSecret`, `HeldAnnouncement`, `Heard`, `Contact`, `LearnedAddress`, `Invite`) by turning on minicbor's `derive` feature, with `#[n(..)]` on fields and small `with` helpers for `SystemTime`, `Duration`, `SocketAddr`, `NodeId` and `Signed` (which already has `encode`/`decode`). In `v1.sql` (unreleased, so it can still change) the tables `seen`, `stealth_secret`, `retired_secret`, `limited_secret`, `announcement`, `statement`, `dismissed`, `heard`, `contact`, `learned_address` and `invite` become one table `held (number INTEGER PRIMARY KEY AUTOINCREMENT, kind INTEGER NOT NULL, key BLOB NOT NULL, value_ciphertext BLOB NOT NULL, UNIQUE (kind, key))`, plus `held_ms` where `secret_held_since` needs it. `make` becomes a short match from each `Change` to put, delete or replace-all-of-kind on `(kind, key)`, written with `ON CONFLICT ... DO UPDATE`. `read` becomes one ordered scan that decodes each row back into its `Change` by kind. Tables the runtime or the process read without the state key (`identity`, `key_to_discard`, `report*`, `shared_identity`, `departing`, `told`, `node`) stay as they are. Every value is then sealed, which is stricter than the module's rule that "whatever could let someone into the mesh is encrypted".
- Net saving: about 180 lines (370 down to about 120 in the store, plus about 70 lines of derive attributes and helpers in grove).
- Risk: medium. Ordering of statements and limited secrets has to come from `number`, and `Cleared` has to clear exactly the kinds it clears now.
- Pinned: yes, well. `store/tests.rs::all_that_is_saved_is_there_again_after_a_restart` compares a store round trip of every kind of change against `MemoryState`, including `Cleared`; `a_change_that_cannot_be_saved_leaves_everything_as_it_was` pins atomicity.

### 3. Trim the stub mesh process to forwarding, lifecycle and a demo mesh

- Files: `crates/core/src/runtime/mesh/stub.rs:186-226` (`review`), `317-603` (`answer`), and the tests that pin its semantics in `crates/core/src/oi/handler/mesh/tests.rs`.
- Problem: the daemon forwards every operator method as it is (MSHM#refusals), so the only daemon behaviour that needs a double is lifecycle (hello, tell, watch, start, replace), refusal pass-through, report-to-event recording and the five methods the daemon answers itself. The stub instead re-implements about 40% of the process's semantics: review hashing and keep/undo checks, removal bookkeeping, leave versus discard rules, identity rotation and give-up checks. Several handler tests then assert those semantics, which tests the double rather than the daemon; the real semantics are tested in `crates/mesh/src/process/tests.rs` against a real node.
- Replacement: split `stub.rs` into `stub.rs` (the `MeshProcess` impl, `Pretence` lifecycle fields, `change`, `report`, `watch`; about 250 lines) and `stub/demo.rs` (the canned mesh for `--stub-backends`). In `demo.rs` keep the demo data and one refusal of each error code for pass-through tests, and drop the validation that only re-states the process (`review` becomes a fixed token over the choices with admitted and removed filtered by `keep`/`undo`, without the reason checks; leave/discard/identity checks reduced to the one each test uses).
- Net saving: about 120 product lines and about 80 test lines.
- Risk: medium. The dev and e2e stack uses the stub, so the console's remove dialog has to stay explorable against it; check `e2e/tests/mesh.spec.ts` and a manual pass through the remove dialog.
- Pinned: partly. Lifecycle is pinned by `runtime/mesh/tests.rs`; what the demo shows is pinned only by the e2e test.

### 4. Derive `Debug` for `Change`, `Invite` and `Saved`

- Files: `crates/grove/src/state.rs:321-391`.
- Replacement: `#[derive(Debug)]` on all three. Redaction already happens at the leaves: `Statement`'s manual `Debug` leaves out the encoded bytes, and `StealthSecret`, `Token` and `PublicKey` print no key material. The comment on the manual impl ("the signed statements these hold are left out") is satisfied by `Statement` itself.
- Net saving: about 65 lines.
- Risk: low. Derived output for `Saved` is longer; if it is logged anywhere outside tests, keep only that impl.
- Pinned: yes, `state.rs::saved_state_shows_no_secret` checks both `Change` and `Saved` output for the secret and token bytes.

### 5. Forward `/mesh/*` by exclusion, and name the methods once

- Files: `crates/core/src/oi/handler/mesh.rs:22-46`, `crates/core/src/oi/handler/mesh/tests.rs:19-39` (`THROUGH_IT`), `crates/ctl/src/mesh.rs:212-412`.
- Replacement: the handler matches the five methods the daemon answers (`status`, `describe`, `names`, `nodes/addresses`, `process/replace`) and forwards every other `/mesh/` method, leaving the process to answer "no such method". In `seedling_protocol::mesh`, a `Method` trait (`NAME`, `Params`, `Result`) with one impl per method, made by a short `macro_rules!` table, gives the CLI a `call::<Join>(client, params)` in place of each `request::<T>(client, "/mesh/..", params(P)?)` pair, and gives the handler test its list.
- Net saving: about 35 lines.
- Risk: low. One behaviour changes: an unknown `/mesh/` method while the process is down answers `mesh_unavailable` in place of `not_found`. `without_a_mesh_process_only_the_status_is_answered` asserts the current answer for `/mesh/nothing`, so either keep a not-found guard in the handler or change that assertion; check MSHM#refusals first.
- Pinned: yes, by the handler tests and `crates/ctl/src/mesh/tests.rs`.

### 6. A CBOR map writer that counts its own fields

- Files: `crates/grove/src/statement.rs:768-861` (`encode_admission`, `encode_removal`, `encode_body` with its hand-kept `own_fields` table), `crates/grove/src/node/admission/wire.rs:104-120, 151-157, 233-252, 286-298`, `crates/grove/src/ticket.rs:104-113`.
- Problem: every encoder writes `out.map(N)` with `N` worked out by hand, and in places the count spans functions (`Answer::Accepted` writes `map(5)` because `Side::encode` writes three fields elsewhere). A wrong count produces a map that fails the deterministic check on the other side.
- Replacement: `cbor::map(|m| { m.field(KEY, |out| ..)?; m.optional(KEY, value, |out, v| ..)?; .. })`, which buffers each entry, checks that keys rise, and writes the count. `Side::encode` takes the writer instead of the raw encoder.
- Net saving: about 10 lines; the value is removing the cross-function counts.
- Risk: low for `wire.rs` and `ticket.rs`, which have hex vectors. `statement.rs` has round-trip tests only, which would pass even if the encoding changed; add one golden vector per statement kind before touching it.
- Pinned: partly (see risk).

### 7. A redacting ticket type in place of three manual `Debug` impls

- Files: `crates/protocol/src/mesh.rs:224-232, 249-257, 416-423`.
- Replacement: `pub struct TicketText(pub String)` with `#[serde(transparent)]` and a `Debug` that prints `<redacted>`, used for `IssuedInvite::ticket`, `JoinParams::ticket` and `AddIdentityParams::ticket`, which then derive `Debug`.
- Net saving: about 15 lines.
- Risk: low; the wire form is unchanged.
- Pinned: yes, `no_ticket_shows_in_debug_output`.

### 8. Small seams

- `NodeSummary::called()` in protocol for "description (mesh name)", replacing `faults.rs:25-37` and `ctl/src/mesh/show.rs:15-28` (the CLI applies `one_line` to the result). About 10 lines, low risk, pinned by the fault and CLI output tests.
- `control::Told` embeds `store::Settings` with `#[serde(flatten)]` (move `Settings` into `control.rs`), so `Mesh::tell` (`runtime/mesh.rs:380-404`) stops copying field by field. About 8 lines, low risk; the wire form is unchanged.
- Inline `runtime/mesh.rs::request` (`:616-626`), whose `actor` argument is always `None`. About 8 lines, low risk.
- Total about 25 lines.

## Considered and judged irreducible

- Deriving the statement codec in `statement.rs`. The format (MWIR#signed-statements, #unknown-fields) needs things a derive does not give: deterministic-encoding checks on raw bytes, negative keys that limit a statement while positive unknown keys are ignored, admissions of unknown types that set a flag while the rest still reads, descriptions that count as absent when malformed, lists truncated at a limit. `Fields` is already a table-driven reader. A derive would save perhaps 100 lines at high risk to the wire format, with no golden vectors to catch a change.
- `beacon.rs`: fixed binary layout checked against an outside implementation's bytes. Minimal.
- grove's `Route`, `RemovalState`, `Outcome`, `Reason`, `NodeType` beside their protocol twins, and the matches between them in `forms.rs` and `answers.rs` (about 45 lines). The crate boundary makes these necessary; `From` impls would move the lines without removing them.
- `answers.rs` refusal mapping (`of_review`, `of_change`, `of_join`, `why`, about 200 lines). This is operator-facing prose, one message per grove error, and is the content.
- `crates/ctl/src/mesh/show.rs` and the frontend components: each line is display or wording the specs ask for.
- `seedling_linux::mesh_networks::HeldAddress` versus `grove::address::LocalAddress` (identical fields, converted in `process.rs:492-502`). Removing it means `seedling-linux` depending on grove for one struct, which costs more than the 10 lines it saves.
- `StatusResult` with its twelve optional members. A flattened `Option<Running>` would drop the members instead of sending `null`, which changes the wire form the console and CLI read.

## Summary

| # | Candidate | Lines saved | Risk | Pinned |
| --- | --- | --- | --- | --- |
| 1 | Fold `Happened` into `MeshChange` | 115 | low | yes |
| 4 | Derive `Debug` in grove state | 65 | low | yes |
| 2 | One keyed table for saved state | 180 | medium | yes |
| 3 | Trim the stub | 120 (+80 tests) | medium | partly |
| 5 | Forward `/mesh/*` by exclusion, typed methods | 35 | low | yes |
| 7 | Redacting ticket type | 15 | low | yes |
| 8 | Small seams | 25 | low | yes |
| 6 | Self-counting CBOR map writer | 10 | low | partly |

Total: about 565 product lines and 80 test lines.
