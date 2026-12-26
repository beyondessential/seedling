# Named migrations for the mesh database

The behaviour is in Mesh process control (MPRC), under Mesh state migrations. It takes the rules in Host infrastructure (INFRA) as they are, so the two databases cannot come to differ by accident.

## Decisions

- **Discard is refused while `mesh.db` is intact.** That is when it holds a migration this version lacks, or a migration failed. A record of migrations that cannot be read is damage, and can be discarded. Félix chose this over allowing discard with the fix named. R10 agreed to the state `unusable` in `/mesh/status`, and asked for a fault of its own, `mesh_state_unusable`, since `mesh_identity_unreadable` says that something is damaged. This card makes those spec changes on its own branch.
- **Going back to an earlier version is explained in `docs/deploying.md` only.** The later mesh process goes on running until it is replaced or the host restarts, and the earlier one may then refuse the database. Neither the Replace confirmation nor a check before replacing changes.
- **`just mesh-migration <name>`** creates one for the mesh, and `just migration <name>` stays the runtime's.
- **The order check covers both databases.** A base branch with no mesh migrations yet has to pass, as this card's own does.
- **The test pinning hashes of the mesh migrations goes.** The runtime keeps none.

## Notes for the build

- The numbered transition and the baseline are the runtime's alone. What is shared is reading what was received, the unknown-migration rule, applying in one transaction, collecting the files at build, and the order check.
- The mesh process looks again at a database it could not open, with increasing delays, so one that failed for want of disk space is tried again without anyone asking.
- Migrations run before the state key is loaded, so one can change tables but cannot read or encrypt again what is sealed.
- A development `mesh.db` from before this card fails on the first migration, since its tables are there already. That counts as a failed migration, so discard is refused: move `mesh.db` aside first, and then `seedling-ctl mesh discard --yes`. `docs/dev-vm.md` should say so for resetting a mesh database in general.
- `StoreError::TooNew` goes, since a database from a later version is now one holding a migration this version lacks.
- The runtime holds at most one of the two faults for `mesh.db`: whichever state the mesh process tells it of, the other's fault clears.
- `/mesh/discard` answers `requirements_invalid` while the state is unusable, as it does in every state but `unreadable`.
- `docs/skill/debugging-runtime.md` lists the mesh faults, and gains the new one.
- **Moving `mesh.db` aside is documented for operators as a last resort,** by a Steer from R10. Discarding also deletes the identity keys and the state key, so the whole `mesh/` directory has to be copied first, or the database can't be used again.
- `AGENTS.md` describes how to add a migration, and has to name both databases.

## Design

**Shared runner.** `crates/core/src/runtime/db/migrate.rs` becomes public, with `Migration`, `MigrateError`, `OnUnknown` and `apply`. The one thing that differs is what to do with a database that has no record of migrations: the runtime converts its numbered ones, and the mesh creates an empty record. `apply` takes that as an argument, and once P11 drops the conversion both do the same.

**Shared source for the build script and the order check.** Each crate has its own list, so each needs its own build script and its own order test. Both come from core's files by `#[path]`, as core's build script already takes `files.rs`. A crate of its own for the runner was the alternative, but as a build dependency it could compile SQLite a second time, for little.

**Telling unusable from unreadable.** The mesh process decides from the error:

| what went wrong | state |
|---|---|
| the record of migrations cannot be read, or the file cannot be opened | unreadable |
| a migration the build does not carry | unusable |
| a migration failed with SQLite's "corrupt" or "not a database" | unreadable |
| a migration failed otherwise, or the transaction could not begin or commit, as with a full disk | unusable |

**Who words the way out.** The mesh process puts the migration, the versions and what to install in `problem`, so the console and CLI show it as well as the fault. The daemon's fault adds only that the server is out of its mesh meanwhile.

**Testing a refusal.** Tests are development builds, which only warn of a migration they lack. So `OnUnknown` is passed in, and a refusal is tested on `apply` and on the sorting of errors. A failed migration can be tested end to end, by giving `mesh.db` a table that the first migration creates.

## Steps

Each section leaves the workspace building and its tests passing.

### 1. Share the runner

- [x] `db/migrate.rs`: make the module and the types above public, and have `apply` take what to do where nothing is recorded. Split creating the empty `migrations` table out of `convert_numbered` for both to use
- [x] `db/migrate/files.rs`: move the writing of `migrations.rs` here from `crates/core/build.rs`, and have the misnamed-file message name both `just` commands
- [x] `db/migrate/order.rs`: keep the comparison and the ignored CI test, and move its unit tests to a file that only core includes
- [x] The runtime's migration tests pass with no change to what they check

### 2. Named migrations for `mesh.db`

- [x] `git mv` `store/v1.sql` to `store/migrations/<timestamp>-mesh-state.sql`, unchanged
- [x] `crates/mesh/build.rs`, collecting that directory through core's `files.rs`
- [x] `store.rs`: replace `MIGRATIONS`, `migrate`, `TooNew` and `user_version` with the shared `apply`
- [x] Store tests: drop the hash and `user_version` tests. Add that a new database records its migrations with time and version, that a second open applies nothing, and that a failed migration leaves the file as it was

### 3. The unusable state in the mesh process

- [x] `runtime/mesh/control.rs`: `Standing::Unusable { problem }`
- [x] `protocol/src/mesh.rs`: `MeshState::Unusable`
- [x] `files.rs`: have `Fault` say which of the two it is, sorted as in the table, and word the way out. `open` and `begin` both have to keep the distinction, since `begin` goes through `FilesError`
- [x] `process.rs`: `State::Unusable`, which `tell` and `look_again` treat as they do `Unreadable`, so it is retried
- [x] `process/watching.rs`, `blocked.rs` and `answers.rs`: report it, refuse requests with a message that does not say "cannot read", and refuse discard with one that does not say the state can be read
- [x] Tests on a database with a clashing table: the process answers, `/mesh/status` says `unusable`, the port stays closed, discard is refused with `requirements_invalid` and the files are untouched. Once the table is gone, the next look brings the node up. With `mesh.db` moved aside, discard works
- [x] Unit test of the sorting of errors, with one refused migration and one corrupt database

### 4. The daemon, CLI and console

- [x] `runtime/mesh/faults.rs`: file `mesh_state_unusable`, with an empty subject. Each of the two faults clears when the other is filed, and both clear on `Running`
- [x] `runtime/mesh/stub.rs`: answer status and discard for it
- [x] Tests in `runtime/mesh/tests.rs` for filing, moving from one fault to the other, and clearing. In `oi/handler/mesh/tests.rs`, for the refusal of every method but status and replace
- [x] `ctl/src/mesh/show.rs`: show the state
- [x] `types.ts` and `Mesh.tsx`: the state, with its own title and no Discard, and a case in `Mesh.test.tsx`

### 5. Tooling

- [x] `justfile`: `mesh-migration <name>`, sharing one private recipe with `migration`
- [x] `check-migration-order.sh`: run the check for each directory with its own test. A base with no mesh migrations passes, and a base that cannot be read still fails. The CI step stays as it is
- [x] Try the order check by hand: against this branch's base, and with a throwaway pair of clashing mesh migrations, which has to fail and name the one to rename
- [x] Leave `check-insert-or-replace.sh` as it is, so that mesh migrations are not exempt until one has a reason to be

### 6. Documents

- [x] `AGENTS.md`: both commands and both directories, and that a mesh migration cannot read or encrypt what is sealed
- [x] `docs/deploying.md`: the mesh process under Going back to an earlier version, as decided above
- [x] Run the last resort in the VM rig before writing it down: stop `seedling-mesh.service`, copy the whole `mesh/` directory, move `mesh.db` and any `-wal` and `-shm` out of it, start the unit, discard, and join with a new ticket. Find out whether the daemon starts the unit again while it is stopped
- [x] `docs/deploying.md`, under The mesh: what to do about `mesh_state_unusable`. First install the version it names or a later one, or after a failed migration clear up the cause or go back, neither of which loses anything. Then the last resort as it ran in the rig, with what it costs: a new node that needs a new ticket, and an old one for an operator elsewhere to remove. The copy holds the node's keys, so it is kept secret and never started on another machine or beside the new node
- [x] `docs/dev-vm.md`: resetting a mesh database, in two steps
- [x] `docs/skill/debugging-runtime.md`: the new fault, giving the right version as the fix first and then leading to that procedure

### 7. Finish

- [x] `cargo fmt`, `cargo clippy --workspace --all-targets`, the spec checks, and the tests of what changed in core, mesh, protocol, ctl and the console

## Found while building

- **The daemon starts the mesh process again within seconds of its being stopped,** so the last resort stops both units. Apps keep running meanwhile. In the VM rig it ran through to a new node, and putting the copied directory back brought the first node back. Joining with a new ticket was not part of that run.
- **SQLite's error for a bad statement carries the whole of the SQL,** which filled the fault and the console with the first migration. The shared runner now gives only what went wrong, for the runtime's database too.
- **A fault for an unreadable key file is left held when the state becomes unusable,** since the key files are not looked at then. Only one for `mesh.db` itself clears.
- A failure to begin or commit the transaction now names the outstanding migrations too, where it named none.
