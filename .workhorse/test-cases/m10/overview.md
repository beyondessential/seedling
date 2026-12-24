# Hold Postgres databases: test cases

Most of these need a real PostgreSQL server, which `runtime/postgres/testing.rs` starts and `serve` in the mapping tests puts in a cluster's place.
CI's runner image has PostgreSQL 18, so they run there.

Four mapping tests asserted that holding was unavailable, and gave way to the cases here: `adopting_and_restoring_together_is_refused_and_restoring_names_holding`, `a_database_the_cluster_holds_cannot_be_unmapped_or_remapped_until_holding_exists`, `a_role_the_cluster_holds_without_the_database_is_not_unmapped_from_under_it` and the deregistration half of `a_cluster_and_an_app_with_a_mapping_cannot_be_removed`.

## Holding

- [x] Unmap a database with a table and an additional role: the database and both roles are renamed to the held names, neither role can log in, and the table's rows are still there (verifies spec: PGDA)
- [x] Unmap a database while a superuser session is connected to it: the session ends and the unmapping succeeds (verifies spec: PGDA)
- [x] The unmapping answers with the held database's id, and `PostgresDatabaseHeld` and `PostgresDatabaseUnmapped` are emitted and audited with the request's actor (verifies spec: PGM, EVT, PGDA)
- [x] Hold the same app's database twice: the two held databases have different names, and both are listed (verifies spec: PGDA)
- [x] Hold a database whose recorded name is at PostgreSQL's length limit: the held name fits the limit and is unique (verifies spec: PGDA)
- [x] Register an app whose names would match a held database's database or role name: it gets others (verifies spec: PGDA)
- [x] Unmap where the cluster already has an object under the held name first tried: another held name is used (verifies spec: PGDA)
- [x] After an unmapping, map the database to the same cluster again: a new empty database is created under the unchanged recorded names, beside the held one (verifies spec: PGDA)
- [x] Unmap a database that was mapped but never created: the mapping goes, `held_database_id` is null and nothing is held (verifies spec: PGM)
- [x] Unmap where the cluster has an operator's database under the recorded name, never adopted: the mapping goes, that database is untouched and `held_database_id` is null (verifies spec: PGDA)
- [x] Unmap where only the roles had been created: the roles are dropped and `held_database_id` is null (verifies spec: PGDA)

## Holds that fail

- [x] Unmap while the cluster is not running: refused, the mapping stands and no held database is listed (verifies spec: PGDA)
- [x] Make one role's rename fail: every name is as it was, the roles can log in, no held database is recorded and the mapping stands (verifies spec: PGDA)
- [x] Stop the runtime after the record is committed and before the renaming, then start it: the renaming is finished and the database is held and unmapped (verifies spec: PGDA)
- [x] Stop the runtime after the renaming and before it is recorded as finished, then start it: the hold is recorded as finished without renaming anything again (verifies spec: PGDA)
- [x] Start the runtime with a hold unfinished while the cluster is down: it is finished once the cluster runs, and nothing is created under the recorded names before then (verifies spec: PGDA)
- [x] Lose the connection while the renaming commits, with the cluster then unreachable: the request answers `internal`, the hold stays unfinished, and it is settled once the cluster is reachable (verifies spec: PGDA)
- [x] Map with `adopt` to a cluster with an unfinished hold of that database: refused, and the database being held is not adopted

## Uninstall

- [x] Uninstall an app with a mapped database: the database is held only after every instance is `Unscheduled`, and the app then becomes `NotInstalled` with its mapping kept (verifies spec: TRD, PGDA)
- [x] Reinstall that app: it gets a new empty database under the unchanged recorded names (verifies spec: PGDA)
- [x] Uninstall an app with a recorded database its definition no longer declares: that database is held too, and a reinstall that declares it again gets a new empty database (verifies spec: TRD, PGDA)
- [x] Uninstall while the cluster is down: the app stays `uninstalling` and `postgres_hold_failed` is held with the database as its subject (verifies spec: TRD, FLT)
- [x] Keep the hold failing: retries come after one minute, then two, doubling to at most an hour (verifies spec: PGDA)
- [x] Bring the cluster back: the hold is retried without waiting for the back-off, the uninstall completes and the fault clears (verifies spec: FLT, TRD, PGDA)
- [x] Uninstall an app with two databases on two clusters, one of them down: the first is held once, the app waits on the second alone, and the first is not held again on each retry (verifies spec: PGDA)
- [x] Make the clearing of the app's faults fail once its database is held: the app stays `uninstalling`, and the next attempt completes without holding anything again (verifies spec: TRD, PGDA)
- [x] Restart the runtime while an uninstall waits on a hold: the uninstall goes on, and completes once the hold succeeds (verifies spec: TRD)
- [x] Delete a cluster while an uninstall waits on a hold there: the reconciler goes on, and the deletion does not run into its five-minute limit

- [x] Keep a held database's drop failing: after five attempts `postgres_held_database_stalled` is held against the cluster's key, naming the held database, its app and the last failure, and it clears once the drop finishes (verifies spec: PGDA, FLT)
- [x] Discard that held database's record instead, as a cluster's deletion does: the fault clears (verifies spec: FLT)
- [x] Keep an uninstall's hold failing: `postgres_hold_failed` is held and `postgres_held_database_stalled` is not (verifies spec: PGDA, FLT)

## Remap

- [x] Remap to a cluster with a placed database under the recorded name: the target's is adopted, the previous one is held, and the answer and event carry the held database's id (verifies spec: PGDA, PGM, EVT)
- [x] Remap where the hold on the previous cluster fails: refused, the mapping stands and the target's database is untouched (verifies spec: PGDA)
- [x] Remap where the adoption is refused before anything is taken over: the previous database is back under its recorded names and its roles can log in (verifies spec: PGM)

## Deregistration

- [x] Deregister an uninstalled app whose database was adopted since: the database is held, then the app's mappings, names and passwords are discarded (verifies spec: TRD)
- [x] Deregister where a hold fails: the app stays registered with its state as it was (verifies spec: TRD)
- [x] Deregister an app with databases on two clusters where the second hold fails: the first database is back under its recorded names with its mapping, and the app stays registered (verifies spec: TRD, PGDA)
- [x] Deregister an app that has held databases: they stay listed with its name (verifies spec: PGDA)
- [x] Register an app of the same name again and restore one: it comes back under the new recorded names, and its roles log in with the new passwords (verifies spec: PGDA)

## Restoring

- [x] Restore a held database: its rows are there under the recorded names, its roles log in with their recorded passwords, its record is gone and `PostgresDatabaseMapped` carries its id as `restored` (verifies spec: PGDA, EVT)
- [x] Restore one that has a role the definition no longer declares: the role is kept under a recorded name and cannot log in (verifies spec: PGDA)
- [x] Restore one where the definition has since gained a role: the role is created (verifies spec: PGDA)
- [x] Restore into a database that is already mapped: refused (verifies spec: PGM)
- [x] Restore naming a held database of another app, of another database name, or on another cluster: each refused with `requirements_invalid` (verifies spec: PGM, PGDA)
- [x] Restore naming an id that does not exist: `not_found`; one that is not a UUID: `requirements_invalid` (verifies spec: PGM)
- [x] Restore with `adopt` set: refused (verifies spec: PGM)
- [x] Restore where the cluster cannot sustain the connection minimum, or runs a major older than the database needs: refused, and it stays held (verifies spec: PGDA)
- [x] Restore where the cluster has another object under a recorded name: refused naming it, and it stays held (verifies spec: PGDA)
- [x] Restore where the definition declares an extension the cluster does not run: it is mapped and not ready, naming the extension (verifies spec: PGDA)
- [x] Adopt a placed database, by mapping or by remapping, where the definition declares an extension the cluster does not run: the adoption goes ahead and the database is not ready, naming the extension, where `an_adoption_the_cluster_cannot_hold_leaves_the_placed_database_alone` still refuses an older major (verifies spec: PGDA)
- [x] Make the restore fail part way: the held database is as it was, listed and with its roles unable to log in (verifies spec: PGM)
- [x] Stop the runtime part way through a restore, then start it: the database is either held or mapped, never both or neither (verifies spec: PGDA)

## Listing and dropping

- [x] The listing gives each held database's id, cluster, app, database, name on the cluster, reason and time, ordered by cluster, app, database and id (verifies spec: PGM)
- [x] The reason tells an uninstall, an unmapping, a remapping and a deregistration apart (verifies spec: PGDA)
- [x] A held database whose record cannot be read makes the listing answer `internal` rather than leave it out (verifies spec: PGM)
- [x] `/postgres/clusters/list` counts each cluster's held databases (verifies spec: PGM)
- [x] Drop a held database: it and its roles are gone from the cluster and the listing, and `PostgresHeldDatabaseDropped` is emitted (verifies spec: PGDA, PGM, EVT)
- [x] Drop one a session is connected to: the drop succeeds
- [x] Drop one while its cluster is down: `internal`, and it stays listed (verifies spec: PGM)
- [x] Drop one whose role owns an object in another database: `internal` naming the role, with the data still there (verifies spec: PGM)
- [x] Stop the runtime between dropping the database and its roles, then start it: the roles are dropped and the record is gone (verifies spec: PGDA)
- [x] Restore a held database whose drop has begun: refused (verifies spec: PGDA)

## Deleting a cluster

- [x] Delete a cluster with held databases and no mappings: the held volume's reason names each with its app, and their records are gone (verifies spec: PGCL)
- [x] Delete a mapped cluster without `unmap`: refused, naming each database (verifies spec: PGM)
- [x] Delete a running cluster with `unmap`, and one whose state cannot be determined: both refused, with nothing changed (verifies spec: PGCL, PGM)
- [x] Delete a cluster that is not running with `unmap`: its mappings go, the answer lists them, each has a `PostgresDatabaseUnmapped` event with no held database, and the held volume's reason names them (verifies spec: PGCL, PGM, EVT)
- [x] Map another database to the cluster while that deletion is under way: the mapping is refused once the cluster is gone, and no mapping is left naming it (verifies spec: PGCL)
- [x] Do that where the data cannot be held: `internal`, and the cluster and its mappings are as they were (verifies spec: PGM)
- [x] Do that while an uninstall waits on a hold there: the uninstall completes and `postgres_hold_failed` clears (verifies spec: PGDA, FLT)

## CLI

- [x] `postgres held list` prints the held databases (verifies spec: CLI)
- [x] `postgres held drop` without `--yes` sends nothing that changes anything and states that the data is removed permanently; with it, the database is dropped (verifies spec: CLI)
- [x] `postgres databases map` restores the held database it is given (verifies spec: CLI)
- [x] `postgres clusters delete` without `--yes` on a cluster with held databases states how many there are and that they can no longer be restored one by one, and says nothing of them on a cluster with none (verifies spec: CLI)
- [x] `postgres clusters delete --unmap` without `--yes` states that the databases are unmapped without being held; with it, the request carries `unmap` (verifies spec: CLI)

## Console

- [x] Each cluster lists its own held databases with app, database, name on the cluster, time held and reason (verifies spec: UI)
- [x] A held listing that fails to load shows its error, and does not read as nothing held (verifies spec: UI)
- [x] Drop is enabled only in the `dangerous` mode, and asks for confirmation saying the data is removed permanently before it sends anything (verifies spec: UI)
- [x] Open the map dialog where the cluster has matching held databases: they are offered newest first with nothing selected, and Map is disabled until one option is chosen
- [x] Open it where the cluster has none: creating an empty database is selected and Map is enabled
- [x] Change the cluster after choosing a held database: the choice is dropped, and the options are those of the new cluster
- [x] Open it where only the second cluster has a matching held database: it opens on that cluster
- [x] Open it where the held listing could not be read: it says so, and nothing is selected
- [x] Held databases of another app or another database name are not offered (verifies spec: PGDA)
- [x] Each choice sends its own request: `held_database_id` alone, `adopt` alone, or neither (verifies spec: PGM)
- [x] A restore the server refuses shows the reason in the dialog and keeps it open
- [x] The held list refreshes after an uninstall, an unmapping, a remapping, a restore and a drop, without a reload
- [x] The confirmation of a cluster's deletion, with or without its mappings, states how many held databases it has and that they can no longer be restored one by one, and says nothing of them where it has none (verifies spec: UI)
- [x] Deleting a cluster with its mappings is offered only while it is not running and has databases mapped, in the `dangerous` mode, with its own confirmation (verifies spec: UI)
