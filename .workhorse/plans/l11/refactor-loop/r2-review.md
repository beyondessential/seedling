# Round 2 review: `c75d5ab09..7b96a0d05`, and five fixes

Read through git only; nothing was built or run.
The five fixes are 740cdaacf, f06c27100, c95c3fdbe, aa5271027 and c92fd9953.
`b31ad898d`, which takes the text form of `SecretId` away again, landed after the end commit and was not reviewed.

No refactor was found to change behaviour, and no fix was found to be wrong or to break anything.
Critical 0, suggestion 1, nit 2.

## Suggestion

### 1. Two loops outside the mesh have the bug that c92fd9953 fixes

The three loops of `crates/mesh` are right now. The same use of `RetryGate` is in two others, which this card did not write:

- `crates/core/src/runtime/dynamic_teardown.rs`, `keep_tearing_down`: `gate.record_failure(now)` and then `sleep(gate.delay())`, with a cap of 300 seconds.
- `crates/core/src/runtime/backups/journal.rs`, `follow`: `sleep(gate.delay())` once `should_attempt` says no, with a cap of 60 seconds.

In the first, a resource that can never be torn down is tried after 2, 4, 8 seconds and so on to 256 and then 300.
The next `record_failure` comes at least 300 seconds after the last, so `now - last >= cap`, the count goes back to 1, and the next wait is 2 seconds.
The second does the same once it has waited 60 seconds.
Both would take `Backoff` as the mesh loops did. That belongs in an issue or a card of its own.

## Nits

### 1. A ticket typed in the join panel is still kept, where one typed in the dialog is not

c95c3fdbe clears the ticket when the dialog is cancelled. The panel of a host in a mesh of one shares the same `useJoin`, and has no cancel.

1. On a host that is alone, type a ticket in the panel and do not press Join, or press it and be refused.
2. Have another host redeem an invite of this one. `status.alone` becomes false and the panel goes, but `Running` stays mounted and so does `useJoin`.
3. Leave the mesh, with the status staying `running` throughout, as in the test that came with the fix.

The panel comes back with the old ticket in it, and with the old refusal under it if there was one.
This is the harm the commit describes, by a rarer way in. It was so before the fix.

### 2. What `/mesh/identities/add` says when it is given no params contradicts itself

Since 740cdaacf, `{"method": "/mesh/identities/add"}` is refused, as WIRE#control-requests has it.
The message is that of `read_with_ticket`: "this takes ticket, a string or nothing". The caller gave nothing.
Saying that it takes an object, with `ticket` in it or not, would tell them what to change.
The CLI and the console both send `{}`, so only somebody writing requests by hand would see it.

## What was tried and held

### `Statements::view`

- Type tables: after the pass over hosts, `types` has only entries with `host` set, since only admissions of hosts are noted there and `and` never clears it. So in the pass for device signers, "known is a host" and "known is not a device signer" are the same test. The condition for members is as it was.
- A node admitted as a host member by A and a device signer by B: skipped by both versions in the device pass, with its type and `admitted_by` from the host pass alone.
- A node admitted as a device signer by one host and a device member by another, in either order: a device signer in both versions, and the admission as a member is never noted or trusted.
- A device signer that is removed or has departed: its type is noted, it is not trusted, and it does not become a signer, so its admissions of members are not read. The same admission as a member is then skipped, because its type is known.
- Device signer S removed by host H, where H is itself removed by `me`: H never enters `hosts`, so its removals are in neither `refused` set. Where H is removed by another host than `me`, H stays in `hosts` in both.
- Device signers that remove each other: `refused` for signers is worked out from hosts alone in both versions, and for members from hosts and the signers found.
- Signers found during the first pass are not iterated in it: the old loop was over `hosts`, and the new one is over a clone taken before the pass.
- The order of signers, on which `admitted_by` and `sort_removals` depend, is unchanged, as is what `me` of a device type sees.
- `vouched_for`: `refused` and `departed` are both empty, as before.

### `encode_passed`, `decode_passed` and certificates

- Whole input against `encode_passed(key, rest)` is equal exactly where the old comparison of the head was, since `rest` is a suffix of the input in both.
- Empty input, an array of 1 or 3, an indefinite array, an array length in a longer form, `undefined` in place of null, an indefinite byte string, a key of 0, 23, 24, 255, 256 and 65,535 bytes in the shortest and in longer forms, a key cut short, no statement, and trailing bytes: the same answer from both.
- On a stream, trailing bytes and an empty statement still get past `decode_passed` and are left for `Unverified`, so the statement is disregarded and the stream goes on.
- In a certificate, an absent key fails as `Contents`, as `bytes()` on null did. Trailing bytes are refused by `is_deterministic` before `decode_passed`. As the extension is one whole item, what is left after the key is the one item that `cbor::raw` used to take.
- `minicbor`'s `skip`, which `raw` used, was read for an item that is deterministic and that it would refuse, which would have changed the error. There was none.

### Other refactors

- `Statement::sign`: the same body, context, order of fields and ID. `sign_body` has no `cfg` left, and does nothing else.
- `Set`: 0 and 1 are the numbers `index` gave, and they index the same arrays. Neither is written to the wire.
- The mesh port: `Claim` has one port and no range, `ClaimTransport` has only TCP and UDP, and a whole-port claim conflicts with every scope. So a claim conflicts with one of the two kept claims exactly where its port is 6374. `find` still gives the first one.
- Defaults of an invite: each of the three left out, all left out, and `[]` give what they did. A null member is refused for each of the three in both versions, as the default of a container is only for members that are absent.
- `ask_for`: `OiError::internal(e).message` was `e.to_string()`, so the reason is the same.
- The store: each method takes the lock once and holds it until the rows are read, and `read` holds one lock throughout. Columns are read in the same order within a row, the first error ends the read, and no row is skipped. The changes come in the same order, with identities, counters, limited secrets and learned addresses last. A null counter gives no change, as before. The actor of a report that cannot be read is still logged and left out.
- `SecretId`: the same debug text, order, hash and length.

### Tests

- `Fake(None)` answers `probe` as `NoKeyStore` did, and nothing asserts the text of its opt-out.
- `latest`, `identity` and `Signed::by` make the values that were written out before, including the two announcements whose secret number differs from their sequence.
- Tests that now build their input with `encode_passed` no longer write its form out by hand, but the null, the array head and the key length are still held by literal bytes in `a_stream_that_cannot_be_read_is_refused_and_the_connection_goes_on` and in the new certificate test.

### `retire_ended` in `judged` (aa5271027)

- `Book::retire` takes from former secrets only, so a current secret named in an ending is kept. It goes once a later one is held, which is what MCON#rotation asks for.
- After leaving: `retire` returns where `has_left`, and `commit` refuses besides. While departures are being told, the node is still in the mesh, and `Change::Cleared` then takes all of it.
- Joining from a mesh of one: `admit` retires the old secrets and holds the new one in one commit, before `judged`. The new one is current.
- Two meshes merging: a secret that was current here and named in an ending becomes former as the other's is taken, and is retired in `judged` where it was retired a moment later in `secrets_changed`. Between `Grant::to` and `join` nothing more can be retired than `hear_ending` and `secrets_changed` already did.
- An invite's secret is not in `secrets()`, so no ending reaches it.
- `retire` calls `changed` and not `judged`, so there is no recursion, and no lock is held across the calls.
- It is complete: `start` calls `judged` after loading, and the hourly tick does, so both a stop and a failed save are made good.

### `peer_type()` (f06c27100)

- It has two callers outside tests, `learn_from` and `try_send_statements`, and both have waited on `trusted()` first. Nothing outside `grove` calls it.
- The type never goes back to `None`, so a peer that is later removed does not bring the panic about.
- `connections()`, `connect` and `Event::Connected` give out only connections that are trusted.

### The other fixes

- 740cdaacf: `read_params` is used only for methods that define parameters. `/mesh/status` is sent null by the daemon and `HELLO` is sent `()`, and neither reads them. `TELL` and `WATCH` are sent objects. Every CLI command and console request sends an object.
- c95c3fdbe: Cancel, Escape and the backdrop do nothing while a request is in flight, so the ticket cannot be cleared before an answer that needs it to confirm the hosts.
- c92fd9953: the waits before the cap are as they were, and each loop resets only where it recorded a success before.
