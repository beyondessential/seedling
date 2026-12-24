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
- Where a cluster has held databases, the confirmation of its deletion states how many and that they can no longer be restored one by one, from the listing's `held_databases`. The CLI's `postgres clusters delete` reports the same without `--yes`. From `2521fb50`.

## Design notes

### Renaming

Checked against PostgreSQL 18.7:

- `ALTER DATABASE ... RENAME` and `ALTER ROLE ... RENAME` run in one transaction, and a failure part way leaves every name as it was. After a crash the names are therefore all old or all new, and looking for the database under either name says which.
- Renaming a database fails while a session is connected to it, after a wait of up to five seconds. A hold first commits `NOLOGIN` on the roles, then ends the sessions, then renames.
- A role's SCRAM verifier survives a rename.
- `DROP DATABASE` cannot run in a transaction, so a drop has intermediate states that a rename does not.
- `DROP ROLE` fails while the role owns an object in another database. A drop checks for that before it drops the database, so that it fails with the data still there.

### Uninstall

- `holding::on_uninstall` is called inside a database closure and cannot reach a cluster. The holds move out of it, to run after every instance is `Unscheduled` and before the transition to `NotInstalled`.
- Completion can still fail after the holds: H10 made it clear the app's faults before the transition, and try again next tick where it cannot. The retry must find nothing left to hold, so a finished hold forgets the database's recorded objects in the same commit.
- That clearing covers `postgres_hold_failed` as the uninstall completes. A hold that succeeds while the uninstall waits on another still clears its own fault.
- The back-off is per database and in memory. A restart starts it again at one minute.

### Remap

- The previous cluster's database is held before the target's is adopted. A hold can be renamed back, while an adoption that has begun cannot be undone.

### Console

- The mockup "Held databases: list, restore and drop" covers the held list, the map dialog and the drop confirmation.
- The held list shows the reason, which R9's mockup leaves out, because it tells apart several holds of one database.
- The map dialog replaces the adopt checkbox with one choice between restoring, creating and adopting, since a request takes only one of them.
- The dialog opens on the cluster that holds the most recent matching held database, where there is one.
- Where the chosen cluster holds a match, nothing is selected and Map stays disabled until the operator chooses, so that neither old nor empty data is used by accident. Where it holds none, creating an empty database is selected.
