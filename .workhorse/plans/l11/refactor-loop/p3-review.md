# Package 3 review: `5fc6b49bc..902260301`

Read through git only; nothing was built or run.
How absent params are treated was left out, as asked.

No behaviour that can be observed was found to have changed.
Critical 0, suggestion 0, nit 3. All three nits are about reading the code.

## Nits

### 1. A comment lost the noun it was about (`mesh/src/files.rs`, `Directory::open`)

"There may be some without its being possible to tell what's in it." was the doc of `has_state`, which began "Whether there is any state at all".
It now follows a statement about identity keys, so "some" reads as some identities.
Naming the state would mend it, such as "There may be a database without its being possible to tell what's in it."

### 2. The doc of `open` does not cover every case where it gives nothing

It says "Gives nothing where there is neither an identity key nor any state."
It also gives `Ok(None)` where `mesh.db` is there with no identity in it and the sweep leaves no identity key, which is a first start that was cut short (`a_beginning_cut_short_is_begun_again`).
The words come from `Found::Nothing`, where they were no more right, but they are now the contract of the function.

### 3. `sweep(&live.store.store)`

`sweep` and `sweep_with` became one, so four callers in product code now spell out `store.store` (three in `answers.rs`, one in `process.rs`) where they passed the store they had.
It is a fair trade for the pass-through, and matches how `note_departing` and others are called.

## The differences the report lists

| difference | judgement |
| --- | --- |
| Absent params in the stub | Not looked at, as asked |
| `Response` shared, and its bytes | Holds, see below |
| `create_owner_only_dir`, `forwards` and `shells` left apart | Right: they differ in modes and in framing. `write_err` and `error_frame` do take the code as text |
| `begin_again` deletes the database with no sync | True before and after |
| Nothing subscribed to `Process.blocked` | True: the old tree has one `send_if_modified`, one `borrow` and no `subscribe` |
| `TicketText` in debug output and JSON | Holds, see below |
| One closure argument renamed in the moved code | True, in `stands_for`. `of_files` and `of_state` were also folded into `OiError::internal`, and `forms::called` became `summary(..).called()`; neither changes a message |

## What was tried

### Response bytes

- `serde_json` has `preserve_order` on, so member order was worth checking. The old `json!` wrote `code` then `message`, which is the order of the fields of `OiError`, and it has no others.
- Every site in `oi/server.rs`: busy, `/events/subscribe`, the four answers of `/logs/stream`, the refusal of a session (its newline is still added), `/infra/status`, a request that cannot be read whole, and a refused actor. Same code, same message, no added newline.
- `ErrorCode::ServerBusy` and `RequirementsInvalid` write the strings that were literals.
- An answer of null is `{"result":null}` from both forms, and the control socket's client reads it back as null, since the enum it reads is the same.
- Encoding: both forms encode a `Value` with string keys, which does not fail. The operator interface still panics if it did, and the control socket still gives an I/O error and closes without an answer. Only the text of three `expect`s that cannot fire differs.

### The mesh directory

- An existing directory with loose permissions: `exposed_mode` masks with `0o777` where the old code kept the file type and special bits, but the mode written is masked with `0o700` in both. So 0755 gives 0700, 0050 gives 0000, and 2755 gives 0700 in both; 2700 and 1700 are left alone by both. Both follow a link at the directory itself.
- `mesh_unit.rs`: `create_private_dir_all` is the same builder, recursive and 0700. An existing directory is not narrowed there, before or after.
- `exists` uses `symlink_metadata` as `has_state` did, so a dangling link at `mesh.db` still counts as state. `key_file` still wraps the error with its path.
- `begin_again` deletes in the same order: identity keys, `-journal`, `-wal`, `-shm`, `mesh.db`, then the state key. The syncs are the same.
- File names and the socket's path are the same strings.

### What the directory reads as, since `Found` went

| state | before | after |
| --- | --- | --- |
| empty | `Nothing` | `Ok(None)` |
| keys, no database | unreadable, "it is missing" | the same |
| database with no identity, no keys left after the sweep | `Nothing` | `Ok(None)` |
| database with no identity, a key left | unreadable, "it holds no identity" | the same |
| directory or database that cannot be read | unreadable, same text | the same |
| state key missing, sealed to another machine, or wrong | unreadable, names the key file | the same |
| identity key missing, or of another node | unreadable, names the key file | the same |
| nothing, where the runtime says one was begun | "it is missing" | the same |

`take_up` passes a fault on with `?` before it matches, where the match did that first. The database is still closed before `begin` opens it again under its exclusive lock.

### Texts

- Every string literal in the touched files was compared before and after. Those that differ are tests, the names in the hand-written `Debug`s, the three `expect`s, and formats now made by `Display` for `Fault` or by `called()`.
- `Fault::of_state` and `OiError::internal` now take `Display`. The callers that did not pass a `String` pass a `&str` or an error that was put through `to_string` before.
- `refusals.rs`, `stands_for` and `entry_of` were compared with the old `answers.rs` as text, with visibility and paths evened out. Every arm, code and message is the same, so a review value given out before an upgrade still matches after it.
- `called()` reads `about` once, as `forms::called` did, and `about` locks the node. It is called only after the node has answered, so nothing is locked twice.
- In `ctl`, `one_line` works on one character at a time and trims nothing, so escaping the whole name gives what escaping its parts gave.

### The store

- Each `execute` is one immediate transaction around one statement, as each was. No transaction was split or joined, and `write` is unchanged.
- `number(..)`, `millis(..)` and the encoding of the settings now fail, or already failed, with the same error and nothing written. For the first two this is before the transaction opens and not within it.
- `garbled` gives the same `what` at every site.

### The process

- `watch_for_blocks` still stirs on each round, after the new value is in place. `watch` waits on `stirred` alone.
- The lock on `blocked` is held while `summary` locks the node, as the borrow was. Nothing takes the two in the other order.
- `stop` and `restart` both waited `TO_CLOSE` and logged the same line at debug. `restart` still looks at `is_current` first and holds `starting` throughout.
- `check_names`, `check_addresses`, `issue` and `cancel` awaited nothing, and hold the same guards for as long.
- `new_identity` in `leave` and `add_identity` runs at the same point, with the same error, and the sweep after a failure is still there in both.

### `TicketText`

- It is a newtype, so serde writes a plain string, and reads one with the same errors ("expected a string"), under `flatten` and `Option` as well. A missing or null ticket is treated as it was.
- Debug output is the same for all three types, `{:#?}` included: `Some("<redacted>")` or `None` for `AddIdentityParams`.
- It has no `Display`, and every use of `.0` in product code parses it or is the CLI printing the ticket it was given to print. In none is it logged.
- The new `Debug` on `Response` would print a ticket held in a result, as `HandlerResult` always would. Nothing formats either one.
