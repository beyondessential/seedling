# Package 3 report: the mesh process, its files, and the protocol forms

Lines are those a commit removed and those it added, so net is what the tree lost.
They are of product code unless they say tests.

| entry | commit | before | after | net |
| --- | --- | --- | --- | --- |
| Fix: the stub takes a request with no params | a782b19ab | 0 | 4 product, 6 tests | +4 product, +6 tests |
| Shared `OiError` constructors, `read_params` and `to_answer` | be4619957 | 185 product, 3 tests | 170 product, 2 tests | -15 product, -1 test |
| `TicketText` | 84eed003c | 46 product, 7 tests | 30 product, 7 tests | -16 |
| Unused methods of `NodeType` and `RemovalState` | 6a22786e4 | 19 | 0 | -19 |
| `NodeSummary::called()` | 1869b8a60 | 30 | 20 | -10 |
| The response envelope | 9aa9ea3cb | 71 | 44 product, 15 tests | -27 product, +15 tests |
| Names of the mesh directory and socket | 39682873d | 5 | 12 | +7 |
| Private files and directories | b1597fc4e | 49 | 31 product, 5 tests | -18 product, +5 tests |
| `files::Found` | 3c2f9b302 | 27 product, 14 tests | 12 product, 6 tests | -15 product, -8 tests |
| `Display` for `Fault` | 460a49751 | 46 product, 2 tests | 37 product, 6 tests | -9 product, +4 tests |
| `Store::execute` and `garbled` | df3d4d466 | 70 | 53 | -17 |
| Tidy-ups | f347361b3 | 66 | 45 | -21 |
| Split of `answers.rs` | b0d0d4328 | 215 | 232 | +17 |
| Narrower `pub mod` | 5905958dd | 7 | 7 | 0 |

Product code is down 139 lines and tests are up 21.
No entry was committed and then reverted. One was left undone: `told` as one channel.

## To decide: the fix goes against a spec

The fix was made as the filed issue asks, so that the stub now takes absent params as an empty object, as the real mesh process does.
`WIRE#control-requests` says the opposite: "For a method that defines parameters, the server MUST refuse a request whose `params` is absent or does not match the method's parameter shape, with `requirements_invalid`."
That sentence was there before this branch, and `parse_params` in the daemon follows it.
So the stub may have been the one that was right, and the real mesh process wrong, for `/mesh/invites/issue` and `/mesh/identities/add`, whose params are all optional.
For every other method that takes params the code is the same either way, since something in them is required; only the message differs.
Both now go through `read_params` in `protocol::error`, so following the spec would mean dropping its `Null` arm. The new test, `a_request_without_params_takes_every_default`, and any test of the mesh process that gives `null` for these two would change with it. The control socket's own `/process/watch` relies on the arm as well, in `two_processes.rs`.
The test cites no spec for this reason.

## Notes on the entries

### Shared constructors and helpers

- `OiError::invalid` is new, and `OiError::internal` takes anything that can be displayed, which takes in every caller it had.
- `read_params` and `to_answer` are in `protocol::error`, as the issue says. The error texts are as they were.
- The daemon's own `parse_params` and `result` in `oi/handler.rs` are apart, since their texts begin with "invalid params" and "cannot encode the result".

### Tickets

`TicketText` writes `"<redacted>"` with its quotes, so the debug output of the three is the same to the letter. The JSON is a plain string, as before.

### The envelope

`Response` in `protocol::error` is written by both servers. A test pins its bytes, and the members are in the order they had.
Six more places in `oi/server.rs` wrote the same envelope by hand (`server_busy`, `/infra/status`, and the answers of the two subscriptions) and now use it too.
The forwards and shells sessions keep theirs, since they take a code as text and add to the line.

### Files and directories

- `mesh_unit.rs` had `create_private_dir_all` written out, with the same mode and the same treatment of parents.
- `private_files::exists` is `key_file`'s, moved. It looks at a link and not through it, as the mesh crate's did.
- `remove_if_present` was the same in both, with no sync to disk in either.
- The daemon's `create_owner_only_dir` is left apart: it makes missing parents with the usual mode and narrows only the last, where the mesh directory's parents are made owner-only.
- `begin_again` still deletes the database with no sync of the directory, where key files are synced. That is as it was.
- A test now covers the narrowing of a mesh directory that others can read, which nothing did.

### `Fault`

`Display` gives `{file}: {problem}`, which three callers use. "cannot go on" in the log and "could not change how ... is kept" go on naming the file in their own ways.
There is no `State::problem()`: the status and a refusal say different things of an unreadable state, so it would have needed to tell them apart again.
The texts of both are now pinned, by a test that passed before the change.

### The store

One helper, `garbled(what)`, covers what `to_json` and `from_json` would have, and also the reads that are not of JSON.

### Tidy-ups

- Nothing subscribed to `Process.blocked`. The process is stirred each time round whether or not it changed, as before.
- The timeout around closing a node, and the making of a new identity key, were each written twice.

### Splitting `answers.rs`

It is 726 lines, from 930. `refusals.rs` is 175. The words that differ in the moved code are visibility and paths, and one closure's argument that would have hidden the function it calls.
The mapping of `Route` is inline in `nodes()`, so moving it would not have been a pure move, and it stays.

### Visibility

With the four modules private, and with every `pub` in the crate narrowed for a trial, rustc called one thing dead: `Port::is_open`, which the tests use. It stays.

## Left, and why

`told` as one `watch::Sender`: the network watcher would hear of the networks earlier, and at times when it hears nothing now.
While there is no node, or an unreadable one, `tell` keeps what it was told without passing the networks on; `hold` does so only once there is a node to start.
With one channel the watcher would read the host's addresses again as soon as such a process is told, and would do so for a process whose state never becomes readable.
Nothing outside would show it, but the order in crash recovery would be another, for about eight lines.

## Bugs

None found beyond the conflict above.

## Checks

- `cargo fmt --check`, and clippy over the whole workspace with all targets, are clean.
- Both spec checks pass.
- `seedling-mesh` passes whole, the three tests of `two_processes.rs` among them, and so does `seedling-protocol`.
- `runtime::mesh`, `runtime::secrets`, `oi::handler::mesh`, `oi::handler::infra` and `oi::server` pass in `seedling-core`, as do `mesh` in `seedling-linux` and in `seedling-ctl`.
