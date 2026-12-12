# Seedling-managed Postgres: test cases

## Clusters

- [ ] Create a cluster `main` with no major or image; it takes the catalog's latest major and its image, and holds no databases (verifies spec: PGCL)
- [ ] Before any catalog fetch has succeeded, creating a cluster without a base image is refused (verifies spec: PGCL)
- [ ] Five failed catalog fetches file `postgres_catalog_fetch_failed`; the last good catalog stays in use (verifies spec: PGCL, FLT)
- [ ] Create a cluster at major 17; the request is refused with `requirements_invalid` (verifies spec: PGCL)
- [ ] Create a cluster named like an existing app; both coexist, the cluster appears only in the Postgres listing, and its faults carry `_postgres/<name>` (verifies spec: PGCL)
- [ ] Delete a cluster with a mapped database; refused, naming the app and database (verifies spec: PGCL, PGM)
- [ ] Delete an empty cluster; it stops and its data becomes a held volume under its cluster key (verifies spec: PGCL)
- [ ] Set a base image from another major; refused (verifies spec: PGCL)
- [ ] After the catalog moves to a later minor, the cluster stays on its image and is listed as behind, naming the catalog's version (verifies spec: PGCL)
- [ ] Remove the cluster image's registry from the allowlist; the cluster holds `disallowed_registry` under its key (verifies spec: PGCL)

## Settings

- [ ] Two clusters with default weights get equal parts; setting one to 0.5 gives it a third (verifies spec: PGCL)
- [ ] Computed settings match bestool's tuning for the same resources, and bestool's tuning check passes against the cluster (verifies spec: PGCL)
- [ ] Override `work_mem`; the cluster runs with it; remove it and the computed value returns (verifies spec: PGCL)
- [ ] Override `listen_addresses`; refused, naming the setting (verifies spec: PGCL, PGM)
- [ ] Override a restart-only setting; the cluster reports awaiting restart until restarted (verifies spec: PGCL)

## Declaring and connecting

- [ ] A definition with `app.postgres("main")` evaluates before any mapping, and `db.url()` names `localmount:5432` and the recorded names (verifies spec: PGDB)
- [ ] `db.url()`, `db.dbname()` and role names are the same across re-evaluations, parameter changes and a remap (verifies spec: PGDB, PGDA)
- [ ] `min_major(17)` throws; `extension("Bad Name")` throws (verifies spec: PGDB)
- [ ] Two databases mounted in one pod on the same port throws; with `.port(5433)` on one, both mount (verifies spec: PGDB, POD)
- [ ] A pod that does not mount the database cannot connect to the cluster even with the URL (verifies spec: PGDB)
- [ ] The owner role cannot connect to another app's database on the same cluster, nor create roles (verifies spec: PGDA)
- [ ] A role's password never appears in OI responses, events, logs or the definition summary (verifies spec: PGDB, SEC)
- [ ] Two apps whose names would build the same database name on a cluster each get distinct recorded names (verifies spec: PGDA)
- [ ] Two concurrent registrations that would allocate the same name: exactly one succeeds (verifies spec: PGDA)

## Mapping

- [ ] An unmapped database leaves pods that mount it unstarted with `postgres_database_unavailable` (verifies spec: PGDB, FLT)
- [ ] Map it to `main`; the database, owner and additional roles and extensions are created, and the pods start (verifies spec: PGDA)
- [ ] Map a database with `min_major(19)` to a major-18 cluster; refused (verifies spec: PGDA)
- [ ] Declare an extension neither the base image nor the catalog supplies; the database is not ready with `postgres_database_not_ready` naming the extension (verifies spec: PGCL, PGDA)
- [ ] Declare `vector` on a database mapped to a running cluster; the cluster does not restart, the database is not ready naming the extension, and the cluster awaits a restart; after an operator restart the extension is created (verifies spec: PGCL)
- [ ] Stop declaring an extension that is still in use and restart the cluster; the extension image stays mounted and the extension still works (verifies spec: PGCL)
- [ ] Raise `min_major` above the mapped cluster's major; the database becomes not ready naming the major (verifies spec: PGDA)
- [ ] Break the definition (script error); no role is disabled and no database is held (verifies spec: PGDA)
- [ ] A database exists on the cluster under the recorded name, not recorded by Seedling; mapping without `adopt` leaves it not ready; with `adopt` it is taken over and role passwords reset (verifies spec: PGDA)
- [ ] Stop declaring an additional role; it can no longer log in, and declaring it again restores login (verifies spec: PGDA)
- [ ] Stop declaring an extension; it stays in the database (verifies spec: PGDA)

## Holding and remapping

- [ ] Uninstall an app; its database is held under held names with logins disabled; reinstall gives a fresh empty database under the unchanged recorded names (verifies spec: PGDA)
- [ ] Restore that held database by mapping with `held_id` after unmapping the fresh one; the data is back under the recorded names (verifies spec: PGDA, PGM)
- [ ] Unmap a database while a pod mounting it runs; refused (verifies spec: PGDA)
- [ ] Remap to a cluster without a matching placed database; refused (verifies spec: PGDA)
- [ ] Place the database and roles on `analytics` by hand, remap; Seedling adopts them, resets passwords, and holds the database on `main` (verifies spec: PGDA)
- [ ] Drop a held database; it is gone from the cluster and the listing (verifies spec: PGM)

## Major upgrades

- [ ] Upgrade a cluster from 18 to 19 with data; mounting pods stop, the cluster comes back on 19 with the data, pods restart, the pre-upgrade snapshot is a held volume (verifies spec: PGCL)
- [ ] Force the upgrade to fail; the data is restored, the cluster runs on 18, pods restart, `postgres_upgrade_failed` is filed (verifies spec: PGCL)
- [ ] Kill the daemon mid-upgrade; on start it rolls back, or finishes step 6 if the cluster had started on the new major (verifies spec: PGCL)
- [ ] Upgrade naming a custom base image; the cluster comes up on it (verifies spec: PGCL)
- [ ] Upgrade with an unpullable target image; refused before any instance stops (verifies spec: PGCL)
- [ ] Upgrade on a host without snapshottable storage; refused (verifies spec: PGCL)
- [ ] Map a database to a cluster mid-upgrade; refused with `operation_in_progress` (verifies spec: PGCL, PGM)

## Backups and Canopy

- [ ] On an enrolled host, each cluster is reported as a `postgres` application keyed `_postgres/<name>` (verifies spec: PGCL, CNR)
- [ ] Each cluster registers a `postgres` backup source with its key as instance; a run snapshots its data volume, carries the `pg-*` and `canopy-instance` tags, and reports its outcome (verifies spec: PGCL, BKP)
- [ ] On a host without snapshottable storage, a cluster run streams a base backup instead (verifies spec: PGCL)
- [ ] Creating or deleting a cluster re-registers backup sources with Canopy (verifies spec: BKP)
- [ ] A failed cluster backup files `backup_failed` with the cluster key as subject; a later success clears it (verifies spec: FLT)
- [ ] A `seedling-config` snapshot holds clusters, operator catalog entries, recorded names, passwords and mappings (verifies spec: BKP)

## Database shells

- [ ] Open a `bestool-psql` superuser shell; it starts read-only, and write mode asks for an over-the-shoulder supervisor (verifies spec: SHL)
- [ ] A superuser `psql` shell needs dangerous mode in the console and `--yes` in the CLI (verifies spec: UI, CLI)
- [ ] Deleting or restarting a cluster ends its database shells (verifies spec: SHL)
- [ ] Each statement from a `bestool-psql` shell lands in the database shell audit, attributed to the actor (verifies spec: SHL)
- [ ] A `bestool-sql-audit-logs` run captures the audit directory whole (verifies spec: BKP)
- [ ] Open a `psql` owner shell on an app's database; it connects as the owner role to that database (verifies spec: SHL)
- [ ] `role: owner` without `app` and `database` is refused (verifies spec: SHL)

## Console

- [ ] The Postgres view lists clusters with version, state, weight, last backup, behind and awaiting-restart markers, their databases with readiness, held databases, unmapped databases and the extension catalog (verifies spec: UI)
- [ ] Restarting, deleting, upgrading, unmapping, remapping and dropping each need dangerous mode and ask for confirmation stating the consequence (verifies spec: UI)
- [ ] Cluster faults can be listed and cleared under the cluster key, and deleting the cluster clears them (verifies spec: FLTS, PGCL)
