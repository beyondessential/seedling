# Structure and dead weight, second round

The branch is close to as small as it should be. I found eight changes worth making, about 80 net lines, and five misleading comments or names. No layer, mode or parameter turned out to be there for nothing. Line numbers are at the branch's current HEAD. Nothing was compiled, so each net figure is a count of lines on paper and could be out by two or three.

Paths are under `crates/`.

## Candidates, best saving for the risk first

### 1. The two device passes of `Statements::view` are one pass, run twice. Net 15

`grove/src/trust/list.rs:156-192`. The device signer loop and the device member loop differ in three ways, and each follows from the step.

- The type being looked for. That is the step itself.
- What is skipped as known already. One says "known to be a host", the other "known to be anything but a member". In the first pass `types` holds only host types and `DEVICE_SIGNER`, so "known to be a host" is the same as "known and not this step".
- Whether the node joins `signers`. That is `step.signer`.

Replacement:

```rust
let mut signers = hosts.clone();
for step in [NodeType::DEVICE_SIGNER, NodeType::DEVICE_MEMBER] {
    let refused = removed_by(&signers);
    for signer in signers.clone() {
        for (_, said) in self.admissions_by(signer) {
            let known = view.types.get(&said.node);
            if said.node_type != step || known.is_some_and(|known| *known != step) {
                continue;
            }
            view.note_type(said);
            if refused.contains(&said.node) || view.departed.contains(&said.node) {
                continue;
            }
            view.trust(said, signer);
            if step.signer && !signers.contains(&said.node) {
                signers.push(said.node);
            }
        }
    }
}
```

In the first pass `signers` equals `hosts`, so `refused` is the same set as now. The host loop above it is a walk that feeds itself, and stays apart.

Risk is low for the size of the thing. This decides trust, but `the_same_nodes_are_trusted_as_in_the_model_in_whatever_order_statements_come` checks it against a separate model on 20,000 random cases, and `a_node_given_two_types_is_a_signer_and_a_host_before_a_device` covers the skip. Cost is one more clone of a short list.

### 2. `decode_passed` writes by hand what `encode_passed` writes, and so do two tests. Net 15

`grove/src/statement.rs:374-413`, `grove/src/node/tests.rs:1003-1020`.

Give `encode_passed` the two byte strings that `decode_passed` returns, `(key: Option<&[u8]>, statement: &[u8])`. The check that the head is in deterministic encoding then becomes

```rust
let statement = &encoded[decoder.position()..];
(encoded == encode_passed(key, statement)).then_some((key, statement))
```

The tail is compared with itself, so the answer is the same as now. The function saves 8 lines. The two hand-written heads in `one_bad_statement_does_not_stop_the_rest` become `encode_passed(None, &altered)` and `encode_passed(Some(key.encoded()), &unknown)`, which saves about 9. The callers at `statement.rs:358`, `node/streams.rs:252-253`, `node/tests.rs:1030,1075` and `node/tests/lists.rs:88-91` would pass `.encoded()`, which costs about 2.

Risk is low. It copies each received statement once more, which is small beside checking its signature. `a_stream_that_cannot_be_read_is_refused_and_the_connection_goes_on` covers bad heads. I found no test of a key length written longer than it needs to be, so one more row in that test's table (`[0x82, 0x58, 0x01, 0xff, 0xa0]` has a needlessly long length of one) would be worth its line.

### 3. The store reads rows four ways. Net 15

`mesh/src/store.rs:150-155`, `171-200`, `241-252`, `279-290`, `549-697`.

`reports`, `departing` and `shared` map each row to a tuple and then map the tuple. `read` has a closure whose readers return `Vec<Change>`. Nine of them return exactly one change, and the other three push to a variable outside and return `Ok(vec![])`. One helper covers all of it, since `StoreError` is made from `rusqlite::Error` already:

```rust
/// What `read` makes of each row that a query finds.
fn rows<T, C: FromIterator<T>>(
    connection: &Connection,
    query: &str,
    params: impl Params,
    read: impl FnMut(&Row) -> Result<T>,
) -> Result<C> {
    connection.prepare(query)?.query_and_then(params, read)?.collect()
}
```

`identities`, `limited` and `learned` would come straight from `rows`. `each` would stay as three lines over it for the nine that make one change, with readers that return `Result<Change>`. (Calling `rows` directly at those nine would add two lines at each and lose the saving.) Counts are helper +11, `reports` -6, `departing` -5, `shared` -5, `each` -4, the three lists -6.

Keep the order of what `read` returns. `Identities` has to come before `Counter`, and `Secret` before `Retired`.

Risk is low. `all_that_is_saved_is_there_again_after_a_restart` covers every kind of change, `a_report_is_kept_with_its_change_until_it_is_taken` the reports, and `a_departure_cut_off_is_seen_through` the departing rows. The one difference is in a row with two faults, where a later column of the wrong SQL type could now be met after a fault in an earlier column. Only Seedling writes these tables.

### 4. The defaults of an invite are given twice. Net 10

`protocol/src/mesh.rs:37-39` and `184-207`. `NodeType::host_signer`, `one_day` and three `#[serde(default...)]` attributes repeat the `Default` impl. A single `#[serde(default)]` on the struct takes them from it, with `days: 1` written there.

Risk is very low. `what_is_left_out_of_a_request_has_its_default` compares an empty request with `Default` and with the literal values. `a_request_without_the_params_its_method_takes_is_refused` covers `null`, which is still refused.

### 5. A free function with one caller and an argument that is always `None`. Net 8

`core/src/runtime/mesh.rs:587-597`, called only at `:273`. Build the `Request` in `ask_for` with `actor: None` and `serde_json::to_value(params)`, and give that and the `from_value` below it one `unreadable` closure. The message is the same, since `to_answer` only wraps the same error and `ask_for` takes its text out again.

Risk is very low. Everything in `core/src/runtime/mesh/tests.rs` goes through it.

### 6. `Statement::sign` repeats `sign_body`. Net 7

`grove/src/statement.rs:277-292` and `691-699`. `sign_body` is built only for tests and fuzzing, and does what the middle of `sign` does. Drop its `#[cfg]`, move the `MWIR#signed-statements` citation onto it, and have `sign` use `encoded: sign_body(identity, &body).into()`. The tests would then sign their odd bodies with the product's own code.

Risk is very low. `what_is_said_is_written_in_the_same_bytes_as_ever` and `a_statement_reads_back_as_it_was_signed` cover it.

### 7. `index` spells out the order of an enum. Net 6

`grove/src/node/held.rs:49-54`, used at `:64` and `:132`. Give `Set` in `book.rs:78` explicit values (`Main = 0`, `Member = 1`), as `Asks` in `held.rs` has, and write `set as usize`.

Risk is very low. The tests at the foot of `held.rs` cover both sets.

### 8. The mesh port check is a comparison of ports. Net 4

`core/src/system/reconcile/site_proxy.rs:569-575`. It builds a whole-port claim for each of the two transports there are and asks whether the claim conflicts with either. A whole-port claim conflicts with any claim on its port and transport, so this is `claims.into_iter().find(|claim| claim.port == MESH_PORT)`. It is under five lines, and I include it because the present form suggests a subtlety that is not there. The doc comment should say "on either transport".

Risk is very low. `no_app_ingress_is_served_on_the_port_kept_for_the_mesh` and `no_site_attachment_is_served_on_the_port_kept_for_the_mesh` cover both transports.

## Misleading, with no lines to save

- `grove/src/book.rs:711`. The doc of `known_hosts` speaks of "every address or name". It gives node IDs. "Every other node known to be a host, whether it is still trusted or not."
- `grove/src/node/admission.rs:324`. The doc of `admit` ends "Says which hosts that has this node remove". It returns nothing but success or an error. Delete the sentence.
- `mesh/src/store.rs:68`. The doc of `reported` says "Goes up with each report". It holds `()`. "Goes off when there is another report to take", as its reader's doc says.
- `core/src/runtime/mesh.rs:337`. `read` is also how `note_begun` and the faults are written (`:307`, `:311`). Name it for what it is, such as `records`.
- `grove/src/node/view.rs:127`. `removals.into_iter()` is called on an iterator. Drop the call.

## Total

I would do all eight, for about 80 lines, and the five corrections with them. Items 1 to 3 are over half of it.

## Bugs

None found.

## Looked at and left alone

Nothing uses these outside tests, and they should stay.

- `Connection::opened_under` (`grove/src/node/connection.rs:132`) and the field behind it. Six assertions check which secret a connection was opened under, and the tests have no other way to see it.
- `Node::start_on` (`grove/src/node.rs:225`). Only the example and one test use it, but it is the plain way into the library, and without it the example would have to wrap the socket itself.
- `Port::is_open` (`mesh/src/port.rs:94`). It is one line, in seven assertions.
- `Report::at` (`core/src/runtime/mesh/control.rs`). The runtime never reads it, so an event has the time it was recorded and not the time it happened. Dropping it would change what is on the wire, so it is outside this round. It is worth asking whether an event recorded late should carry it.

State that looks to be held twice, and is not.

- `Saved` beside `Statements`, `View` and `passing` in `Book`. The latter three are indexes derived from the first, and `Book::commit` is the one place that moves them.
- `Changing.identities` beside `Book::identities`. The first holds keys, which saved state must not.
- `told` in the daemon's `Mesh`, in `Process` and in the store. One says what this process has been told, one is what the node goes by, and one outlives a restart.
- The three locks of `Process`. Each is held across different waits.
- `departed` and `useJoin` in `Mesh.tsx`. Both outlive the page changing under them, which `Mesh.test.tsx` covers.

Things that look alike and change for different reasons.

- `mesh/src/forms.rs`, the two address types and the two `MESH_PORT`s. The mesh library is not to know the daemon's protocol. An assertion holds the ports together.
- `AppOnMeshPort` and `SiteOnMeshPort`, and the loops that file their faults. They follow the pattern of the lost claims beside them, and their texts differ.
- The blocks of `faults::settle`. Each has its own wording.
- `mesh` and `mesh_recorded` in `protocol/src/events.rs`. Sharing the seven lines that make the event would need a function returning a closure, and would save about two.
- The wording in `ctl/src/mesh/show.rs` and in the console. One is for a terminal and names commands.
- The test hosts of `mesh/src/process/tests.rs` and `mesh/tests/two_processes.rs`. About 40 lines match, but one is inside the crate and the other drives real processes, so sharing them would mean test code in the library.
- The `node` helper in the mesh tests of both `ctl` and `core`. Nine lines, in two crates.
- The two "show and then Close" dialogs in `JoinDialog.tsx` and `InviteDialog.tsx`. A shared component costs what it saves.

Layers and variants that earn their place.

- `ConnectError` and its conversion from `Failure`. It decides what the debug log says.
- `Event::Connected`. The process only logs it, but the example and most of the node tests wait on it.
- `Mesh::installed` and `Mesh::runs`. They pass through, and keep `MeshProcess` private to the module.
- `Lost::reached` and the `&mut bool` that sets it. `converse` ends only by failing, so its result has no room for it.
- The list of methods in `core/src/oi/handler/mesh.rs`. An unknown method is to be told so by the daemon, whether or not the mesh process is there.
- `StatusResult::without_a_node`, `Meeting`, `Redeeming` and `Judging`. Each replaces a long run of arguments or of `None`s.
- The `Option` that `Book::passing_between` takes. An admission grant has no connection to leave out.

Smaller than the threshold.

- `trust/review.rs:228` could return its map in place of a list, which saves about two lines.
- Eight tests in `grove/src/node/tests*` change a `Setup` after making it, where `finding.rs` uses `Setup { .., ..mesh.setup(1) }`. Using that form throughout would save about seven lines of test. Do it when one of them is next touched.
- `lists.rs:156` and `:180` add up the bytes sent in the same way, twice.

Areas read in full with nothing to propose are `grove`'s `transport`, `address`, `beacon`, `ticket`, `fields`, `certificate`, `handshake`, `node/dial`, `node/finding` and `node/beacons`; `mesh`'s `port`, `files`, `probe`, `libraries` and `networks`; the `linux` files; `ctl/src/mesh.rs`; and the whole of the console's Mesh page.
