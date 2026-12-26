# Round 2 survey: altitude

The question was how many lines a from-scratch implementation of the same behaviour would take. The answer is that most of this code is within about 5 per cent of that. Two places are not. The grove node goes on from a change to its book in too many ways (about 45 lines), and the mesh store describes each saved thing four times (about 200 lines of Rust, but only with a new on-disk form).

Nothing was built or run. Line numbers are for the working tree at the time of reading. Savings are estimates from reading, after the cost of what replaces the code.

There is one bug, at the end. It touches item 1.

## Sizes

Non-test lines today, rounded, and what a rewrite by someone who knew it all would come to.

| subsystem | today | from scratch |
| --- | --- | --- |
| grove: node, admission, connection, streams, trusting, finding, dial, beacons, invites, view, held | 5,100 | 5,050 |
| grove: book, state, trust, statement, wire, the rest | 5,900 | about the same |
| mesh: store and its SQL | 775 and 100 | 575 and 40 |
| mesh: process, answers, port, files, forms, the rest | 2,830 | 2,800 |
| core: mesh, control, store, faults, handler, stub | 1,780 | 1,770 |
| linux, protocol, ctl | 1,870 | about the same |
| console Mesh page and components | 1,780 | about the same |

## Candidates

### 1. One settle step in grove's `Inner` (do)

Net about 45 lines (40 to 50). Low to medium risk. Decide the bug below first, since this would fix it.

**Today.** Whoever changes the book drops the lock, then picks some of `changed`, `secrets_changed`, `retire_outdated`, `retire_ended`, `retire` and `judged`, and each takes the lock again. That is `crates/grove/src/node.rs` 471-537 and `node/trusting.rs` 209-220, about 79 lines, with 31 calls from outside those methods:

- `node.rs` 276, 332, 355-356, 395, 602, 625, 657, 672, 794, 815-816, 830-831, 850, 867
- `node/trusting.rs` 78, 94, 166, 203, 276
- `node/invites.rs` 108, 128, 170
- `node/admission.rs` 273, 582-583, 681-682
- `node/finding.rs` 411, `node/connection.rs` 621

A caller has to know which of these its change needs. The bug below comes from that.

**Instead.** Two methods that take the `&mut Changing` the caller already holds:

- `publish(&Changing)` is the body of `changed` without its lock. It gives the transport its secrets, sends the revision and stirs.
- `settle(&mut Changing)` follows every connection, retires what is ended, retires what is outdated where this node is a signer, and then publishes once.

`retire` stays, taking `&mut Changing`, for `hear_retired`. `secrets_changed` stays as "announce, log a failure, settle".

The methods would come to about 59 lines, saving about 20. The callers would save about 25, mostly the inner block and second lock in `end_former_secrets`, `hear_ending`, `announce_if_old`, `see`, `hear_of_membership`, `remove`, `dismiss`, `give_up`, `make_primary` and `cancel_invite`.

**What must not change.**

- `depart` (`trusting.rs` 276) has to call `publish` and not `settle`. Once a further identity departs, whatever only that identity admitted is no longer trusted, and `said_by_another` copies hosts and not devices. Following there could close a device's connection before it has been handed the departure.
- `secrets_changed` signs a new announcement, so it has to stay at the sites it is at and go nowhere else.
- Ended secrets go before outdated ones, in two calls. `Book::is_later` looks at the secrets still held to settle a tie.
- The mutex is not reentrant. `drop_expired`, `use_up` and `see` lock for themselves, and `overtaken` and both admissions go on to an `await`, so the guard has to be dropped before each.

**Why the rest is safe.** `follow` and `accept_secrets` already run under this lock, so the lock order stays. `Connection::trust` tells nobody where nothing changed, closing twice keeps the first code, and `retire` saves nothing for an empty list. `outdated` reads the cached `dormant` set and not the clock, so asking more often gives the same answer. The revision would move once where it now can move twice, and the streams already coalesce that. While saves are failing, the error for a kept secret could be logged more often.

**Covered by** grove `node/tests.rs` (rotation, partition), `node/tests/lists.rs` (ended secrets 398-400, removal, identities 310-348) and `node/tests/joining.rs`. I found no test in which a device admitted only by a departing identity is told of the departure. Add one first.

### 2. Mesh state as keyed records (the owner's decision)

Net about 200 lines of Rust and 60 of SQL. Medium risk. It changes the form of `mesh.db`, so it is outside "behaviour exactly as it is" unless the owner says that an unshipped file may change.

**Today.** Each saved thing is described in `Change`, in `Saved::apply` (`crates/grove/src/state.rs` 356-423), in `Unlocked::make` (`crates/mesh/src/store.rs` 336-546), in `Unlocked::read` (549-697) and in a table of `store/v1.sql`. The tables are only ever loaded whole into `Saved`, so their columns are never queried.

**Instead.** One table for what grove alone reads:

```sql
CREATE TABLE held (
    number   INTEGER PRIMARY KEY AUTOINCREMENT,
    kind     TEXT NOT NULL,
    key      BLOB NOT NULL,
    since_ms INTEGER NOT NULL,
    sealed   BLOB NOT NULL,
    UNIQUE (kind, key)
);
```

A `put` would upsert and name only `sealed`, so that `number` keeps the order of statements and `since_ms` keeps when a secret was first held. `make` would become a match from `Change` to `put` or `delete`, and `read` a match from `kind` to `Change`.

`identity`, `key_to_discard`, `departing`, `shared_identity`, `report`, `report_series`, `told` and `node` would stay as they are. They are read by SQL or have side effects of their own, and `tests/two_processes.rs` queries two of them.

**Cost, already counted.** About 45 lines of encoding for `HeldSecret`, `HeldAnnouncement`, `Heard`, `Contact`, `Invite` and `LearnedAddress`, about 70 for `make`, about 45 for `read`, and the migration hash test. minicbor 2.3.1 already encodes `SocketAddr` and `SystemTime`; its `derive` feature would have to be turned on.

**Against it.** Everything in `held` would be sealed, which is more than MPRC asks for, and nobody could read a node's contacts or addresses with `sqlite3` while debugging.

**Covered by** `crates/mesh/src/store/tests.rs` (each kind of change round trips, a failed save changes nothing, no secret in plain, a wrong key) and the restarts in `two_processes.rs`.

### 3. A handler test that tests only the stub (do)

Net 28 lines. No risk to the product.

`a_node_is_removed_as_it_was_reviewed` (`crates/core/src/oi/handler/mesh/tests.rs` 165-192) checks that a stale review is refused and that the node goes. The daemon only forwards both requests, so what passes or fails is `StubMesh`'s own copy of the rule.

The rule itself is tested in the process by `a_removal_is_reviewed_and_then_made` (`crates/mesh/src/process/tests.rs` 494), which skips itself on a machine with no network. That the daemon forwards these methods is tested by `THROUGH_IT` in the same handler file.

### 4. `request` in core's mesh (do)

Net about 8 lines. No risk.

`request` (`crates/core/src/runtime/mesh.rs` 587-597) has one caller, at 273, which passes no actor. Building the `Request` there would drop a parameter that suggests these requests can carry an operator.

### 5. The review token (optional)

Net about 28 lines. The token's value would change, so it is outside the brief as written.

`stands_for` (`crates/mesh/src/forms.rs` 91-126) builds JSON by hand to hash what an operator was shown. `Choices` and `Review` derive `Debug`, and `NodeId` prints whole, so hashing `format!("{:?}", (choices, review))` would tell the same contents apart. It would also take in a new field of `Review` with no edit. The token is opaque and nothing keeps it. The one effect is that a review taken before an upgrade of the mesh process would have to be taken again.

## Total

| | lines | |
| --- | --- | --- |
| 1, 3 and 4 | about 80 | I would do these |
| 5 | about 28 | if a new token value is acceptable |
| 2 | about 200, and 60 of SQL | if the owner accepts a new form of `mesh.db` |

## Looked at and left alone

**Designs that would be smaller but cannot be had**

- `Port` (`crates/mesh/src/port.rs`). A mesh of one must not listen, so the socket has to open and close under a running node. `Endpoint::rebind` does not fit `HiddenSocket`, and the reader number stops an old node taking the next one's datagrams.
- No node at all while alone. Status, invites and joining all need one.
- `Told` kept by both the daemon and the process, the long poll, and checking a description, names or addresses in the process first. MPRC and MSHM ask for each.
- One forward for all of `/mesh/*` in the handler, in place of the list of methods. It would change the answer to a method that does not exist.

**Designs that would be smaller and worse**

- Clearing the node in place when it leaves, and not starting another. It would drop about 50 lines (`Book::left`, `Process::restart`, `is_current`), but every admission and dial under way would need a guard against the mesh having changed under it.
- One numbering of statements for `Saved` and `Book::passing`. It would save about 40 lines, change the order statements go out in, and make each commit cost as much as the whole list.
- One dialler for the four places that dial. They differ in timing, and in what they do for a node that does not find hosts.
- Serde on grove's types, to drop the mirroring in `forms.rs`. It would tie grove to Seedling's form of them, and the compiler already checks the match.

**`StubMesh` (656 lines)**

It backs `--stub-backends`, the OI tests and the core mesh tests. About 200 lines (cancelling, the list of removals and dismissing, leaving, rotation, further identities) serve only trying the console by hand, which its header gives as its purpose. They could go if nobody does that. Not counted.

**Things that look alike and should stay apart**

- `HeldAddress` in linux and `LocalAddress` in grove have the same fields, but the crates must not depend on each other.
- `Event::Connected` is used, by grove's tests, the example and a log line in the process.
- `Statements::view` has two loops that are nearly the same (`trust/list.rs` 156-192). That is a local merge, so I leave it to that survey.
- The tests in grove, in the mesh process and in `two_processes.rs` go over the same stories at different levels, and each can fail alone.

**Already as small as they should be**

grove `held`, `beacon`, `ticket`, `fields`, `statement`, `trust`, `node/view`, `node/beacons`, `node/admission/wire`; mesh `files`, `networks`, `libraries`, `probe`, `refusals`, `blocked`, `watching`; core `store`, `faults`, `control`; the protocol types; linux `mesh_unit`, `mesh_control`; the `mesh` commands of the CLI; the console page and its dialogs.

**Not read closely**

grove `key`, `cbor`, `certificate`, `handshake`, `secret` and `transport/{session,initial,connection_id}`, most bodies of the grove node tests, `ctl/src/mesh/tests.rs` and `ctl/src/input.rs`. I make no claim about these beyond their size.

## Bug: an ended secret can stay accepted after a restart or a failed save

Found by reading, not reproduced.

A host keeps a secret ending in one save (`hold_ending`, called from `node.rs` 822 on and 339 on) and retires the secrets it names in a second (`retire_ended`, `node.rs` 516-521). Only `end_former_secrets`, `hear_ending` and `secrets_changed` call `retire_ended`.

**Input.** A host holds a current and a former secret, and one trusted node that is not dormant has yet to take up the current one. A host signer ends the former secret. This host saves the ending, and then either stops before the second save or has that save fail.

**What happens.** The former secret is still accepted, where MCON#rotation has a node stop accepting each secret named as soon as it holds a later one.

- Starting calls `judged`, which looks at outdated secrets and not ended ones. The former secret is not outdated, because of the node that is behind.
- `tick` calls `judged` too, although its comment says that whatever could not be saved is tried again there.
- A peer sending the ending again changes nothing, as `hold_ending` answers that it is held already.

It lasts until the next rotation, a new ending, or the last node catching up. An operator ends former secrets in order to shut out whoever still has one, so this matters more than its odds suggest.

**Fix.** Have `judged` call `retire_ended` before `retire_outdated`. That is one line, and item 1 would do the same. A test would open a node on a state holding both secrets and the ending, and expect one accepted secret.
