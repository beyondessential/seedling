# Round 2 survey: duplication and reuse

Read: every file in the diff, product code and tests, in `crates/grove`, `crates/mesh`, `crates/core`, `crates/linux`, `crates/protocol`, `crates/ctl` and the console, at `d4cf272b1`.
Nothing was built or run, so the line counts are estimates of what `cargo fmt` would leave.
Paths are under `crates/`.

There is little left.
About 110 lines of product code and 55 of tests would go, out of some 26,000 added, and half of the product lines are in files older than the branch.
The console has nothing worth taking.
There is one bug, in the section after the candidates.

## Candidates, by saving against risk

### 1. One way to read rows in the mesh store (net -25)

`mesh/src/store.rs` 151-154, 172-199, 242-251, 280-289, and `read` at 556-690.

The same steps are written four times over: `prepare`, `query_map` into a tuple, then `rows.map(|row| { let (..) = row?; .. }).collect()`.
`read` has a fifth form, the `each` closure (556-565), which takes `&mut dyn FnMut` returning `Vec<Change>`, so every caller wraps its one change in `vec![..]`, and three callers return an empty `vec![]` and push to a list outside.

Replace all five with one function over rusqlite's `query_and_then`, whose closure may return `StoreError`, since that has `From<rusqlite::Error>` by `context(false)`.

```rust
/// Everything a query finds, as `read` makes it of each row.
fn all<T>(
    connection: &Connection,
    query: &str,
    params: impl Params,
    read: impl FnMut(&Row<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    connection.prepare(query)?.query_and_then(params, read)?.collect()
}
```

`shared` would collect its pairs into the map itself.
In `read`, a table of changes would be `found.extend(all(..)?)`, and `limited` and `learned` would be the function's result.

- Keep the one lock held across `read`, and the order in which `read` pushes at its end (`Identities`, counters, `LimitedSecrets`, `Learned`).
- Risk is low. For a row with two bad columns, a different one of the two could be named in the error.
- Covered by `store/tests.rs`, where `all_that_is_saved_is_there_again_after_a_restart` goes through every table that `read` does, and `a_report_is_kept_with_its_change_until_it_is_taken` through `reports`. `files/tests.rs` covers `keys_to_discard`, and `an_identity_seen_elsewhere_is_told_of_for_a_day` covers `shared`. `departing` is read with a row in it by `tests/two_processes.rs` alone, which is skipped where namespaces are not allowed.
- Leave the helpers `node_id` and `bytes` as they are. rusqlite can read `[u8; N]` itself, but its errors say something else.

### 2. Certificates read and written with the statement stream's own pair (net -13, and -12 in tests and fuzzing)

`grove/src/certificate.rs` 49-56 and 110-119, against `encode_passed` and `decode_passed` in `grove/src/statement.rs` 374-413.

The certificate's extension is the same array of an identity key and a statement, and `certificate.rs` writes and takes it apart by hand.

- `make` becomes `holding(key, encode_passed(Some(identity), statement))`.
- `read` keeps its `cbor::is_deterministic` check, then has `decode_passed(extension.value).context(ContentsSnafu)?` and decodes the key. `None` for the key, which is a null, is `Contents` as it is today.
- The import of `minicbor::Decoder` goes.

If `encode_passed` took the statement as `&[u8]`, it would also replace three more copies made for bytes that are no valid `Statement`: `grove/src/fuzzing.rs` 100-104, `grove/src/node/tests.rs` 1003-1007 and 1016-1020.
Seven call sites would then say `.encoded()`.

- Risk is low, and the error kinds stay the same. It does tie two formats together that the specification describes separately (MWIR#node-certificates and MWIR#statement-streams), so the function's doc should name both.
- Covered by the tests in `certificate.rs`, by every connection the node tests make, and by the `certificate_extension` fuzz target. `fuzzing.rs` compiles only for the fuzz target or under `cfg(fuzzing)`, so an ordinary check does not see it.

### 3. `SecretId` made by the `id!` macro (net -16)

`grove/src/secret.rs` 99-121 writes out by hand what `id!` in `grove/src/id.rs` 14-52 makes: the derives, `LEN`, `from_bytes`, `as_bytes`, and a `Debug` that shows `SecretId(` with lowercase hex.

Make it `id!(.., SecretId, 16)` in `id.rs`, with `pub use crate::id::SecretId;` in `secret.rs` so that no import changes.
Line 39 would use `from_bytes`.

- Risk is very low. It gains `Display` and `FromStr`, which nothing would use. `Debug` shows the same text.
- Covered by the tests in `secret.rs` and by the compiler.

### 4. One `refuse` for a request that goes no further (net -15)

`core/src/oi/server.rs` 407-409, 464-469, 474-479, 485-494 (the last lines of it), 582-584 and 593-597.

Six places write an error envelope, finish the stream and return, ignoring both results.
The branch already gave them one `envelope`. The rest would be:

```rust
/// Answer a request that goes no further with why, and end its stream.
async fn refuse(mut send: noq::SendStream, refusal: OiError) {
    let _ = send.write_all(&envelope(Err(refusal))).await;
    let _ = send.finish();
}
```

Each place would then be `return refuse(send, refusal).await`.

- Leave 529-533 apart, since it adds a line feed, and 428, 497 and 556, since those log a failed write.
- Risk is low. `server.rs` is older than the branch, though it changed all six places. Three are covered over real streams by `a_malformed_actor_or_an_oversized_request_is_requirements_invalid` and `at_the_stream_limit_a_forward_stream_is_reset_and_a_request_is_busy`. I found no test of the log stream's three.

### 5. One way to the systemd manager proxy (net -14)

`linux/src/systemd.rs` 291, 527, 575, 593, 611, 684, 736, 757, 766 and 775 each have the same three lines, `Systemd1ManagerProxy::new(&self.conn).await.context(DBusSnafu)?`.

A private `async fn manager(&self) -> Result<Systemd1ManagerProxy<'_>, SystemdError>` takes their place.

- No risk to behaviour, and the compiler covers it. Two of the ten are the branch's own (`enable_unit_impl` and `restart_unit_impl`), so this is mostly tidying of older code.

### 6. The key and place of an ingress conflict said once (net -8)

`core/src/system/reconcile/faults.rs` 672-679, 687-695, 714-715, 732-733, 754-755 and 768-769.

Six calls to `add` each pair `FaultKey::new(app, "ingress_conflict", name)` with `FaultMeta::resource(kind, name)`, giving the name twice.
The branch added two of them.

A closure `fault(app, kind, name)` that returns the pair, with `add` taking the pair, leaves one line at each site and has `"ingress_conflict"` in one place beside the scope at 792.

- Risk is low. Covered by `an_app_held_back_from_a_tick_keeps_the_ingress_conflicts_as_they_were` and its neighbours in `reconcile.rs`.

### 7. `request` in the daemon's mesh runtime folded into its one caller (net -8)

`core/src/runtime/mesh.rs` 587-597 is called only at 273, always with no actor. It turns a serialisation error into an `OiError`, from which the caller takes the message back out.

`ask_for` would make the `Request` itself, with one closure for `AskError::Unreadable` used for both the request and the answer.

- No risk. `OiError::internal(e)` holds `e.to_string()`, so the text is the same. Covered by every test of the runtime against the stub.

### 8. `Statement::sign` through `sign_body` (net -6)

`grove/src/statement.rs` 279-284 and 691-699 sign and write a body in the same way, the second only for tests and fuzzing.

`sign` would call `sign_body(identity, &body)`, which loses its `cfg`.
The tests would then make their odd statements by the code that signs the real ones.

- Low risk. Covered by `what_is_said_is_written_in_the_same_bytes_as_ever`.

### 9. One read of the kernel's addresses (net -6)

`linux/src/mesh_networks.rs` 96-106 and `linux/src/host_report/addresses.rs` 190-201 open rtnetlink, list addresses and word both errors in the same way.

In `addresses.rs`, `pub(crate) async fn addresses<T>(read: fn(&AddressMessage) -> Option<T>) -> Result<Vec<T>, String>` beside `links()` serves both, given `address_of` and `Listed::from_message`.

- Very low risk. Covered for the mesh by `the_kernel_can_be_asked_and_followed`. `local_addresses` has no test that asks the kernel.

### 10. Tests

| Where | What | Net |
| --- | --- | --- |
| `grove/src/book/tests.rs` 182-185, 216-219, 243-250, 345-348, 472-475, 496-499 | Six ways of making a `LatestSecret` from a number and a byte, become one `fn latest(number, byte)` at the top | -20 |
| `grove/src/node/tests.rs` 654-666 and 874-877, `grove/src/statement.rs` 1095-1102 | A `Signed` put together by hand, becomes `Signed::by`, which does exactly that | -12 |
| `grove/src/key.rs` 311-313 | A local `identity(byte)`, becomes `testing::identity` | -3 |
| `mesh/src/process/tests.rs` 25-35 | `NoKeyStore`, becomes `Fake(None)` of `mesh/src/files/tests.rs`, made `pub(crate)` along with its module | -8 |

No assertion changes in any of these.

## Total

I would do all ten: about 111 lines from product code (25, 13, 16, 15, 14, 8, 8, 6 and 6) and 55 from tests and fuzzing (12, 20, 12, 3 and 8), so about 166 in all.
4 and 5 are mostly about code older than the branch. Without them it is about 137.

## Bug

### A retry in the mesh process drops back to its first delay each time it reaches the cap

`mesh/src/process.rs` 512-524 (`look_again`) and 557-571 (`keep_port`), and `mesh/src/networks.rs` 34-43 (`follow`).

Each has `gate.record_failure(Instant::now())` and then sleeps for `gate.delay()`.
`RetryGate::record_failure` (`core/src/runtime/retry.rs` 81-97) starts its count again at 1 when the last failure was at least the cap ago.
Once the delay is the cap, the sleep alone makes that so.

The input that shows it is any failure that lasts, such as another program holding UDP port 6374, or a key store that stays out of reach.
In `process.rs`, where `AGAIN` is 5 seconds and 5 minutes, the delays run 5, 10, 20, 40, 80, 160 and 300 seconds, and then 5 again, for as long as the failure lasts.
In `networks.rs`, they run 1 to 60 seconds and then 1 again.
That is about seven tries and seven error lines every ten minutes where the house rule, to keep retrying at the cap, would give two.

It is also a missed reuse. `Backoff`, in the same file, is for "a retry that has one thing to retry and no reason to forget a streak but success", and the daemon's side of the mesh uses it (`core/src/runtime/mesh.rs` 141).
`tokio::time::sleep(backoff.failed())` and `backoff.reset()` would fix all three and save about five lines.
Existing tests do not reach the cap.

`core/src/runtime/dynamic_teardown.rs` 328-329 has the same two lines, and `core/src/runtime/backups/journal.rs` 193-203 the same loop in another order. Both are older than the branch.

### A doc comment that says something else

`grove/src/book.rs` 711-712 says of `known_hosts` that it gives "Every address or name held for a node known to be a host". It gives node IDs, of other nodes only.

## Looked at and left alone

**grove**

- `transport/tests.rs` 15-129 has TLS configurations of its own that take any certificate. `Handshake::new(..).server()` and `.client()` could take their place for about 85 lines less. The file is older than the branch and says that its tests are about what is outside TLS, and this would have them fail with the handshake. Worth it only if that separation is not wanted.
- `Token` in `ticket.rs` and `StealthSecret` have the same shape, but are documented and used for different things. A macro for the two would save about eight lines.
- `View` building in `trust/list.rs` 140-191 walks the statements three times with the same guard. A shared guard saves four lines, and the walks differ in order and purpose.
- `Signers::next` and `read_statements` in `node/streams.rs`: what they log differs.
- The `match` on what a book took in, in each `hear_*` of `node.rs`: each has its own message and follow-up.
- `From<Failure>` for both `JoinError` and `ConnectError`: different outcomes.
- The rustls verifier pairs and the QUIC `Session` delegation: what the traits demand.
- `renew_from_time_to_time` doubles its own delay in two lines, since grove cannot depend on core.
- Node test setups that change a `Setup` in place: `Setup { x, ..mesh.setup(n) }` is one line shorter at best. The two counts of bytes sent in `node/tests/lists.rs` 156-161 and 180-185 save three with a helper, as does a `position()` in `trust/list/tests.rs` 123-127, 579-583 and 605-609.
- The list of cut-off points in `node/tests/joining.rs` and the model in `trust/list/tests.rs` are already tables.

**mesh**

- `process/tests.rs` and `tests/two_processes.rs` each have a `Host` with `ask`, `status`, `id`, `nodes`, `happened` and `until`. One drives the library and the other a process on a socket, with other errors, other waits, and a restart to wait for. A trait to share them, included by path, would cost about what it saves.
- `store/tests.rs` has `identity`, `id` and `admission` as grove's `testing.rs` does, which is private to grove's own tests.
- `forms.rs` maps `Happening` to `MeshChange` arm by arm. That is the edge between the library and the operator interface.
- `HeldAddress` in `linux` and `LocalAddress` in grove: sharing one would add a dependency between crates that have none.

**core, protocol and ctl**

- `mesh/faults.rs`: `sync` taking any iterator rather than a map saves four lines, and no more once its signature wraps.
- `protocol/src/mesh.rs` writes `as_str` by hand, as the protocol's other enums do.
- `mesh` and `mesh_recorded` in `protocol/src/events.rs` build the same event. Sharing that saves about four.
- `runtime/mesh/stub.rs` answers from one table of methods already.
- The method list in `oi/handler/mesh.rs` and the one in its tests: the second is there to check the first.
- `ctl/src/mesh*`: two short loops over hosts, under different headings.

**Console**

- `CopyField` and `useDialogAction` have already been taken out for sharing, and the mesh page uses `ActionDialog`, `ConfirmDialog`, `OiErrorAlert`, `useEventRefresh`, `EVENT_KINDS` and `formatRelative`.
- The dialogs with only a Close button, in `InviteDialog.tsx` 174-187 and `JoinDialog.tsx` 129-158: a shared one costs what it saves, with different spacing to keep.
- The small grey line under a value appears in five files, in two element types. A component saves nothing.
- The two `Results` in `RemoveDialog.tsx` 233-298 share their table and buttons already. What differs is the wording.
- `text.split(/[\s,]+/).filter(Boolean)` is one expression, used twice in the mesh pages.
- `formatUntil` and `formatRelative` switch from hours to days at different points.
- `Mesh.test.tsx` has one `show`, with `sent` and `confirms`, and repeats no setup. `button`, `dialog` and `rowOf` differ from the helpers of the same names in other tests.
