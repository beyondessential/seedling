# Package 2 report: grove

Lines are those a commit removed and those it added, so net is what the tree lost.
They are of product code unless they say tests.

| entry | commit | before | after | net |
| --- | --- | --- | --- | --- |
| Golden vectors, ahead of the rest | bfd45f9f7 | 7 tests | 55 tests | +48 tests |
| Derive `Debug` for what is saved | cbd7b4ec5 | 76 | 3 | -73 |
| `Change::happened` | e25724aff | 79 | 54 | -25 |
| Small merge: the mesh a node begins again with | 8c7cd470c | 24 | 18 | -6 |
| End invites one way | c879234a0 | 43 | 29 | -14 |
| Dead weight in the book and the review | c980487d8 | 73 product, 6 tests | 35 product, 14 tests | -38 product, +8 tests |
| Dead weight: `Node::connect`, `local_addr`, `Events` | b8f82e9e2 | 33 product, 4 tests | 9 product, 15 tests | -24 product, +11 tests |
| One handshake helper for each end | 8fa48210f | 62 product, 14 tests | 41 product, 6 tests | -21 product, -8 tests |
| `Book::other_hosts()` | 21dd1a5e9 | 35 | 23 | -12 |
| Small merge: wire numbers on the enums | 3506f9237 | 34 | 15 | -19 |
| Small merge: the CBOR array prologue | 5915a72b2 | 23 | 15 | -8 |
| Small merge: opening a stream with its kind, and the two "approvals" comments | b8ab71259 | 19 | 15 | -4 |
| Small merge: the two `select!` in `call_out` | eb2be82a6 | 11 | 5 | -6 |
| Small merge: the refusal in `establish` | d2c38ab9e | 12 | 8 | -4 |
| Small merge: `Admission::new` | 468593d90 | 20 | 15 | -5 |
| Tidy-up: `judge_request` returns the type | b84572d62 | 21 | 10 | -11 |
| Small merge: former secrets | 5dfe32610 | 19 | 12 | -7 |
| Tidy-ups, and `identities_change` | 8b460eac1 | 37 | 24 | -13 |
| Test fixtures in `testing.rs` | ee718ad92 | 130 tests | 86 tests | -44 tests |
| `fields.rs` | 9e9e3da53 | 195 product, 2 tests | 203 product | +8 product, -2 tests |
| Small merge: live connections | 9f6af5b5c | 13 | 10 | -3 |
| A citation put back | b3a7d4f84 | 0 | 1 | +1 |

Product code is down 284 lines and tests are up 13, 48 of them the golden vectors.
No entry was committed and then reverted.

## Notes on the entries

### `fields.rs`

This one is not down.
It buys a `statement.rs` that is about statements alone, some 170 lines shorter, where the reading of maps that tickets and admissions also use had been in the middle of it.
What only a statement's body holds stays there.

### Wire bytes

These were pinned before anything that writes them was touched:

- the IDs of statements of each kind but the mesh key's, which are the hashes of their bodies
- an accepted answer to an admission request
- the number of each thing a summary asks for
- the closing codes

A mesh key statement's bytes are not pinned, since the test's key is generated, and the code that writes them was not touched.
The writer of the list of retired secrets has no vector, and was not touched either.

### The handshake

`Inner::call` and `Inner::accept` go from an address, or an arrival, to a connection that has shaken hands.
Trust, the counter and the invite are still looked at by the callers, after that and in the same order.
The errors, the close codes and the debug lines are as they were.

### Ending invites

`tick()` ends by calling `judged()`, which wakes everyone whatever has happened, in the same stretch of code with nothing awaited between.
So the hourly wake that `drop_expired` gave when nothing had expired was always followed by another, and nothing can have relied on it.
The only other caller is `answer_ticket`, for an invite that has expired. There, one matches, or whoever removed it has woken everyone already.
The shared helper therefore wakes only when something was forgotten.
The error for an invite that could not be used up has the same text, and now comes under the target `grove::node::invites` in place of `grove::node::admission`.

### `Events`

It is now a name for the channel's receiver, so its users call `recv()`, which `seedling-mesh` and the example now do.
Nothing public returned `ConnectError` once `Node::connect` had gone, so that is private too.

## Left, and why

- `Node`'s second `inner`: some 60 uses would change for about four lines, and would read worse.
- `Inner.revision`: using `stirred` for it would wake the statement loops at other moments than now.
- The doubled `changed()` after `judged()` then `secrets_changed()`: the two wakes are on either side of an announcement and of retiring secrets, so removing one changes the order of commits and wakes.
- The number tables of `NodeType` and `Refusal`: one has two flags and no discriminant, and the other an unknown case, and neither gets shorter.
- `took_in`: no net gain, and it would blur a failure with "nothing changed", or move a log's target.
- `encode_byte_list`: the helper is as long as what it replaces.
- The counter-recovery loops: they share two lines, and their bodies differ.
- One check for "has somewhere to go" on a ticket: two sites of one line each.
- `known_fields` and the ticket's own check for limits: the errors are of two types.
- `peer_type()`'s fallback, as asked.
- `crates/mesh`'s tests still write out two admissions that `Admission::new` would make.

## Surprises

The `Debug` written by hand for what is saved hid nothing that its parts do not hide already. `saved_state_shows_no_secret` passes on the derived one.

## Bugs

None found beyond the `peer_type()` fallback, which is filed.

## Checks

- `cargo fmt --check`, and clippy for `grove` and `seedling-mesh` with all targets, are clean.
- All 175 tests of `grove` pass, and its example compiles.
- `grove` compiles with `--cfg fuzzing`. The fuzz target itself was checked by reading, and uses only `grove::fuzzing`, which was not changed.
- The 13 tests of `seedling-mesh` with "process" in their names pass, one of the three in `two_processes.rs` among them. The one line changed in that crate is in `process.rs`.
- Both spec checks pass.
