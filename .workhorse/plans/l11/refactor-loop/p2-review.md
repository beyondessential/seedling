# Package 2 review: `0ed10762c..5fc6b49bc`

No change was found to what a node sends, whom it trusts, what it saves, or the errors and close codes it gives.
One change to what is logged was found, which the report names (nit 1).
Counts: critical 0, suggestion 0, nit 6.
This was read through git only, and nothing was run, so the golden hashes themselves were not recomputed.

## Nits

### 1. An error is logged under another target, and its text can no longer be searched for

`crates/grove/src/node/invites.rs`, `Inner::forget_invites`.

When an invite that has been used cannot be forgotten, the error now comes from `grove::node::invites` and not `grove::node::admission`.
The brief says that what is logged does not change, so this is a departure, though nothing in the repository filters on either target.
It is acceptable.
The message is also put together from `"could not forget an invite that {what}"` and `"has been used"`, so searching the code for the line in a log finds nothing.

### 2. Two of the five stream kinds are not pinned, though their writer was rewritten

`crates/grove/src/node/streams.rs`, `open` (commit `b8ab71259`).

The report says that the wire bytes were pinned before anything that writes them was touched.
The five sites that write a stream's kind went through the new `open`, and no vector was added for that.
Kinds 2, 3 and 5 are written as raw bytes by older tests (`send_stream` and `say`).
Kinds 1 (counter refusal) and 4 (held statements) are only ever written and read through the same constants, so swapping those two numbers would pass every test and would break a mesh of mixed versions.
All five sites were checked by eye against the old code, and each passes the kind it wrote before.

### 3. A test helper in the book does what production does not

`crates/grove/src/book/tests.rs`, `Book::hear_of` (commit `c980487d8`).

`Book::hear` returned `Ok(false)` without judging when it was given nothing new, and the tests called it.
Its production half is now in `Inner::hear_of_membership`, and the helper is a second copy that calls `judge` even with no changes.
For a statement that is already held, the helper could save what follows from judging again, where production returns at once.
No test passes only statements that are held, so nothing is lost today.
An early return in the helper would make the two agree.

### 4. `Events` now lets its holder close it

`crates/grove/src/node.rs`, `pub type Events = mpsc::Receiver<Event>`.

A program could stop the events only by dropping `Events`.
It can now call `events.close()` and go on holding it, after which `recv()` gives `None` once what is queued has been taken, and `tell` drops every later event with a debug line.
The new comment says there are no more events once the node is closed, which a reader would then take `None` to mean.
Neither caller does this.

### 5. New fields of `Invite`, `Change` and `Saved` are printed by default

`crates/grove/src/state.rs` (commit `cbd7b4ec5`).

No secret is printed now (see the walk below).
The old `Debug` for `Invite` and `Saved` listed what to show, so a field added later stayed hidden, and the derived one shows it.
A secret added as plain bytes would be printed, and `saved_state_shows_no_secret` would not see it unless its fixture was given the same `0xab` bytes.
The comment that explained this went with the code, so one line on `Invite` saying that its secrets hide themselves by type would keep the reason.

### 6. Two places read worse than before

- `misses_a_neighbour` in `node/beacons.rs` lost the names `reaches_none` and `misses_one`, and ends in `reached.is_empty() && !missed.is_empty() || missed.iter().any(is_neighbour)`. Naming the first half would bring back what it means.
- `call_out` in the same file had one `select!` for each state. The merged one needs the reader to know that a disabled branch still builds its future, and that `if !missing` and `if missing` between them always leave a timer or a wake. It is correct, and saves six lines.

## The differences that the report names

- **`drop_expired` no longer wakes when nothing matched.** The claim holds. `tick` calls `drop_expired`, `see`, `announce_if_old` and `judged` with no await between them. `judged` has no early return and always calls `changed`, which hands over the accepted secrets, sends the revision and stirs, so it does all that the lost wake did. A failure to save the running time does not skip it. In `answer_ticket` the invite was read from the book just before. Whoever removed it in between, by using it up or by dropping it as expired, calls `changed` too. If the clock goes back between the two looks, nothing matches and the secrets need no change.
- **`Node::connect`, `local_addr`, `ConnectError` and `Events::next` are gone.** No crate of the workspace used the first three outside tests, and both callers of the last were changed.
- **A mesh key statement and the list of retired secrets have no vector.** Their writers are the same text as before. The list's reader changed, and a test gives it raw bytes.

## What was tried and held

### Wire bytes

- Every branch of `encode_body`, `encode_admission` and `encode_removal`: the same map lengths, key order and numbers. The inlined announcement number is the same array of two.
- `Asks` 0, 1 and 2, `Reason` 1 and 2, and `Closing` 1, 2 and 3 match the old tables, both ways. An unknown reason still reads as revoked. The derived order of `Reason` is the same, and no other crate casts it to a number.
- `fields.rs` against what left `statement.rs`: identical but for visibility and the alias for the encoder.
- `cbor::array` reads the head before it checks the whole. An array of indefinite length, trailing bytes, a wrong length and another type give the same `None` or `Invalid::Encoding` as before.
- The golden vectors are in the first commit, ahead of all product code, and no later commit alters them. They cover both reasons and none, an admission with and without `invited_by`, and a set environment.

### Handshake, trust and counters

- `call` and `accept` make the handshake with the same identity and expected node. A failure to begin is still `NoAnswer` with the same debug line for an opener, and `Lost` for an acceptor.
- `answer_ticket` now takes the secret's ID from the arrival and not from the invite. The invite was found by those secrets being equal.
- `establish` reads the standing after the handshake, and then checks the counter of a trusted peer before it makes the connection, as before. Strangers still have theirs checked by `follow`. `redeem` and `answer_ticket` check the counter after the handshake and before a word of admission.
- The recovery loops still go on for `CounterBehind` alone, and `?` on `race` uses the same conversion to `JoinError`.
- All four refusals in `establish` close with 1 and give `NotTrusted`. The later drop of `Opened` closes after that and changes nothing, as before.
- `let_in` saves the invite with its own type and admits by the judged one. It is judged again under the same lock, so the old second look at the book could only find the same invite. A trusted host that redeems again is still saved, reported and admitted with the same types.
- `Position::me()` is `own[0]`, and `primary()` is `identities()[0]` of the same list.

### Commits, wakes, locks and cancellation

- `hear_of_membership` commits before `judged`, by the same `judge`, with the same primary identity and connection. Nothing new still means no wake.
- `leave` saves the same changes in the same order, and still refuses a second time before it saves.
- `use_up` still returns without a wake when it finds nothing, and still wakes after a failure to save.
- `note_apart(_, _, true)`, `hold_invite(_, Some(_))` and `Book::plan` were the only production uses of what was removed.
- No guard is held across an await in `handshake`, `call`, `accept`, `forget_invites` or `call_out`.
- `stirred.changed()` in the merged `select!` is not polled while a host is missing, so it marks nothing as seen. The unpolled timer does nothing. A closed channel and a change of network act as before in both states.
- Dropping `call` or `establish` part way leaves the same things to drop at each await as before, since nothing is awaited between them.

### Debug output

Walked from `Change`, `Invite` and `Saved` down to `Signed`, `Statement`, every `Content`, `HeldSecret`, `HeldAnnouncement`, `Contact`, `Happening` and `Asker`.
`StealthSecret` and `Token` print `(..)`, `Statement` leaves out its encoded bytes, which hold the secret of a secret statement, and `PublicKey` prints its node.
What is newly shown is addresses, times, retired secret IDs, statements and who asked, none of which is a secret. Nothing in `grove` or `mesh` prints these types outside tests.

### Tests

The names and the number of assertions were compared across the range.
One test was renamed and now checks more, one was added, and none was lost.
The shared `identity`, `id`, `admits`, `admission` and `knowing` build what the copies built.
The expired ticket test now records an invite as issued by the operator, which nothing in it looks at.
