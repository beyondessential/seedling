# Hold Postgres databases

Builds PGDA's held databases, with the parts of TRD, PGM, FLT, EVT, CLI and UI that serve them.
R9 owns those specs. The criteria they left open were put to R9, and its answers are below.

## Answered by R9

- A cluster that is not running can be deleted together with the mappings that name it (`unmap` on `/postgres/clusters/delete`). This card builds it, in the method, the CLI and the console. From `fd98cfd1`.
- An uninstall holds every database of the app that the runtime has recorded on a cluster, whether or not the definition still declares it. From `37aa859b`, in TRD's teardown section.
- Interrupted holds, restores and drops, from `37aa859b`:
  - The held database's record and the mapping change commit together, and are undone together.
  - Nothing is created under the recorded names on a cluster while a hold there is unfinished.
  - Only a database the runtime recorded counts as existing. Roles left without a database are dropped by the hold.
  - Held role names count as taken, and a held name is also free on its cluster.
  - An uninstall's hold is retried when the cluster accepts connections, as well as on its back-off.
  - A restore is rejected where the cluster has an object under a recorded name.
  - A drop is recorded before it starts, rejects a restore from then on, and is finished after a restart.
  - Dropping a held database during an upgrade is the upgrade card's to refuse, not this card's.
- A declared extension the cluster cannot yet supply rejects neither a restore nor an adoption: the database stays not ready until the cluster can supply it. This changes adoption as D10 built it (`cannot_hold` in `readiness.rs` refuses a missing extension). The check splits, so an older major is still refused before anything is taken over, and a missing extension only leaves the database not ready.
- Work on a held database that was not recorded as finished, and that keeps failing, holds `postgres_held_database_stalled` against the cluster's key after five failures in a row, naming the held database and carrying the last failure, until the work finishes or the record is discarded. A hold an uninstall waits on is left to `postgres_hold_failed`. From `f1b8d8c7`.
- Where a cluster has held databases, the confirmation of its deletion states how many and that they can no longer be restored one by one, from the listing's `held_databases`. The CLI's `postgres clusters delete` reports the same without `--yes`. From `2521fb50`.

## Design notes

### Renaming

Checked against PostgreSQL 18.7:

- `ALTER DATABASE ... RENAME` and `ALTER ROLE ... RENAME` run in one transaction, and a failure part way leaves every name as it was. After a crash the names are therefore all old or all new, and looking for the database under either name says which.
- Renaming a database fails while a session is connected to it, after a wait of up to five seconds. A hold first commits `NOLOGIN` on the roles, then ends the sessions, then renames.
- A role's SCRAM verifier survives a rename.
- `DROP DATABASE` cannot run in a transaction, so a drop has intermediate states that a rename does not.
- A connection lost while a rename commits can leave the server still working on it, so its session is ended before the names are looked at.
- `DROP ROLE` fails while the role owns an object in another database. A drop checks for that before it drops the database, so that it fails with the data still there.

### Who owns the objects on a cluster

- `postgres_database_objects` says which database and roles on a cluster are a Postgres database's. Recording a hold moves them to the held database's record in the same commit, and undoing it moves them back, so exactly one record owns them at any moment. A retried uninstall, a reinstall and a second unmapping then each find nothing left to hold without a check of their own.
- A held database's record has a state: `holding`, `held`, `restoring` or `dropping`. Every state but `held` is unfinished work that only goes forward after a restart. Undoing is for the request or the uninstall attempt still running, which has in memory what it needs to undo.
- An unfinished record keeps the names it renames from, so it can be finished after the app is gone from the registry.
- A record stays `holding` until the whole operation is done: past the adoption for a remapping, and past the last of the holds for a deregistration. A crash part way through undoing then ends as a finished hold, which loses nothing.
- Where the connection drops while the renaming commits, the runtime looks on the cluster for either name. Where it cannot tell, it neither undoes nor finishes: the record stays `holding`, the request answers `internal` saying so, and the reconciler settles it.

### Locks

- The reconciler has to hold a cluster against the operator methods, so the per-cluster locks move from `OiState` to `running::Databases` on the driver, as `tokio` mutexes like the per-database guards already there.
- The order is always the cluster, or clusters by name, then the database, then the tuning hold.
- The reconciler only tries a cluster's lock and comes back next tick. `delete_cluster` holds it for up to five minutes while it waits for the reconciler to tear the cluster down, so waiting on it would stop both.

### Uninstall

- `holding::on_uninstall` is called inside a database closure and cannot reach a cluster. The holds move out of it, to run after every instance is `Unscheduled` and before that closure.
- Completion can still fail after the holds: H10 made it clear the app's faults before the transition, and try again next tick where it cannot. That retry finds nothing left to hold.
- That clearing covers `postgres_hold_failed` as the uninstall completes. A hold that succeeds while the uninstall waits on another still clears its own fault.
- The stalled fault is filed from the streak, which is in memory, and cleared from the records, which are not: a fault filed before a restart clears once its work finishes or its record goes, and the streak starting again only delays the next filing.
- An uninstalling app's unfinished work is left to the uninstall's own pass, which retries it and files `postgres_hold_failed`, so neither path counts the other's failures.
- The back-off is per database and in memory, on `retry::Backoff`. `RetryGate` does not fit: it forgets a streak after a gap as long as its cap, so at an hour's delay it would start again at a minute. A restart starts it again at one minute.
- Each step of a hold is bounded in time, as the readiness pass is, since it runs in the reconcile loop.

### Remap

- The previous cluster's database is held before the target's is adopted. A hold can be renamed back, while an adoption that has begun cannot be undone.

- A mapping records that its adoption has yet to finish (`adopting`), and the readiness pass goes on with one that was interrupted. Without it, a remapping stopped after its hold was recorded would leave the target's objects owned by whoever placed them, and so would an interrupted adoption by `map`.

### Existence

- Where nothing is recorded on a cluster, there is nothing to hold, and neither an unmapping nor an uninstall needs the cluster to be running.

### Console

- The mockup "Held databases: list, restore and drop" covers the held list, the map dialog and the drop confirmation.
- The held list shows the reason, which R9's mockup leaves out, because it tells apart several holds of one database.
- The map dialog replaces the adopt checkbox with one choice between restoring, creating and adopting, since a request takes only one of them.
- The dialog opens on the cluster that holds the most recent matching held database, where there is one.
- Where the chosen cluster holds a match, nothing is selected and Map stays disabled until the operator chooses, so that neither old nor empty data is used by accident. Where it holds none, creating an empty database is selected.
- Where the held listing cannot be read, the map dialog says so and selects nothing, rather than reading as none held.
- The cluster row keeps one Delete control. While the cluster is starting, stopped or failed and has databases mapped, it opens the confirmation for deleting it with its mappings and sends `unmap`. In any other state it is as it is now.

### Left to other cards

- The configuration backup gains held databases with "Back up Postgres clusters through Canopy". It holds nothing of Postgres yet.
- Refusing a drop during an upgrade is the upgrade card's.

## Checklist

Each section leaves the branch building, with its own tests from the [test cases](../../test-cases/m10/overview.md).

### Records and names

- [x] Add a migration, at the next free number after the latest on the branch, with `postgres_held_databases` (id, app, database, cluster, held name, name renamed from, cause, state, time held) and `postgres_held_database_roles` (declared name, held name, name renamed from), the held names unique
- [x] Add `HeldDatabaseId` beside `HeldVolumeId` in `crates/protocol/src/names.rs`, and use it for the optional held ids the mapping events already carry
- [x] Add `runtime/postgres/held.rs`: read, list, count per cluster, record a hold, undo one, change state, discard. Recording and undoing move the objects and the mapping in one commit
- [x] Count held names in `databases::taken_databases` and `taken_roles`, and check them in `databases::record` in the same transaction, so that a proposal and a hold cannot take one name
- [x] Allocate held names as `<app>_<database>_held_<n>`, and the same with the role's name for a role, free among recorded names and those the caller read from the cluster, within PostgreSQL's length limit
- [x] Make `discard_app_state` delete the app's mappings and recorded objects. Nothing deletes them today, since deregistration refuses while any exist

### Statements on a cluster

- [x] Add to `admin::Session`: end a database's sessions, list role names, rename a database with its roles in one transaction, drop a database, drop roles in one transaction, and list what a role owns or is granted outside one database
- [x] Test each against `testing::Server`, with a rename that fails part way, by giving it a held role name that already exists

### Holding

- [x] Replace the stub in `holding.rs` with the hold as separate steps, so that a test can stop between any two: look at what the cluster holds, record, stop logins, end sessions, rename, finish
- [x] Undo a hold whose renaming failed: roles log in again unless retired, then the record is undone. Leave one whose outcome is unknown as `holding`
- [x] Drop roles left without a database, after checking that they own nothing elsewhere
- [x] Move the cluster locks to `running::Databases`, and change their callers in `postgres.rs`, `databases.rs` and `tuning.rs` and their test
- [x] Have `readiness::pass` leave a database not ready, naming why, while its cluster has an unfinished record of it

### In the reconciler

- [x] Add `reconcile/held.rs`: before the readiness pass, settle each unfinished record whose cluster's lock is free and which accepts connections, with a back-off, logging what fails
- [x] Hold each database an uninstalling app has recorded on a cluster, before the teardown closure, and remove `on_uninstall` from it
- [x] Retry on the back-off, and at once when a cluster that was not accepting connections comes to
- [x] File `postgres_hold_failed` per database through `file_once`, and clear it when that database's hold succeeds or is no longer needed
- [x] File `postgres_held_database_stalled` against the cluster's key after five consecutive failures of a held database's unfinished work, and clear it from the records once the work finishes or the record is gone
- [x] Add the `PostgresDatabaseHeld` and `PostgresHeldDatabaseDropped` events to `crates/protocol/src/events.rs`, the first emitted without an actor from here

### Unmapping, remapping and deregistration

- [x] Unmap through the hold in place of `refuse_while_held`, answering with the held id, or null where no recorded database is there
- [x] Remap by holding on the previous cluster, then adopting on the target. Rename back and undo where the adoption took nothing over
- [x] Deregister by finishing the app's unfinished records and holding what it still has, under each cluster's lock in name order, then discarding. Where a hold fails, undo the earlier ones and leave the app registered
- [x] Remove `HOLDING_UNAVAILABLE`, and replace the four tests the test cases name

### Restoring

- [x] Split `readiness::cannot_hold`, so that `adopt` refuses only an older major before it takes anything over, and a missing extension leaves the database not ready
- [x] Take `held_database_id` in `map_database`: a UUID of a `held` record of this app, database and cluster, with nothing on the cluster under a recorded name
- [x] Allocate recorded names for held roles that have none, in the commit that records the mapping and marks the record `restoring`
- [x] Rename to the recorded names, adopt, then discard the record. Undo to `held` and unmapped where the renaming fails. Settling a `restoring` record after a restart runs the same steps
- [x] Refuse `adopt` while the cluster has an unfinished record of the database, which could otherwise adopt the one being held

### Listing, dropping and deleting

- [x] Add `handler/postgres/held.rs` with `/postgres/held/list` and `/postgres/held/drop`, registered in `handler.rs`
- [x] Drop by checking the roles own nothing elsewhere, marking the record `dropping`, dropping the database with its sessions, then its roles, then the record. Settling one after a restart goes on from whatever is left
- [x] Fill `held_databases` in `list_clusters`
- [x] Take `unmap` in `delete_cluster`: refuse unless `observe` finds the cluster starting, stopped or failed. Remove the mappings, objects and held records in the commit that deletes the cluster, and answer with and emit what it removed
- [x] Name each held and each unmapped database, with its app, in the held volume's reason

### CLI and docs

- [x] Add `postgres held list` and `postgres held drop <id> --yes`, and `--unmap` on `clusters delete`
- [x] Have `clusters delete` without `--yes` read the listing and add how many held databases go with it, or say that it could not tell
- [x] Update "Postgres databases" and "Postgres clusters" in `docs/deploying.md`, which say that holding is not available, and the uninstall part of `docs/skill/debugging-runtime.md`

### Console

- [x] Add the held type to `types.ts`, a fixture, and the `/postgres/held/list` query to `Postgres.tsx`, passing null on where it could not be read
- [x] Fill `ClusterHeldDatabases` in `ClusterSection.tsx` with the table and the drop confirmation from the mockup
- [x] Replace the adopt checkbox in `MapDatabaseDialog` with the one choice from the mockup, opening on the cluster with the latest matching held database, and dropping the choice when the cluster changes
- [x] Add the held databases sentence and the delete-with-mappings confirmation to `ClusterActions` in `ClusterTable.tsx`
- [x] Extend `Postgres.test.tsx`, its event list and the number of reads it expects included
- [x] Compare the built view with the mockup in a browser

### Before review

- [x] Go through `docs/failure-modes.md` against the change, section 7's four questions for each state of a held record above all
- [x] Run `cargo clippy`, `cargo fmt`, the `etc/ci/` checks, and the frontend's lint, type check and tests
- [x] Tick each test case an automated test covers
