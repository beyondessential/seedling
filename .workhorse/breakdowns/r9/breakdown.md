# Seedling-managed Postgres

R9's specs (PGDB, PGCL, PGDA, PGM and the edits around them) describe the whole feature. Each card below builds its part of them, with its operator methods and CLI commands, and updates `docs/` for what it adds. The console view comes last, once the methods it drives exist.

## Run Postgres clusters

The cluster foundation: operator-made clusters as built-in apps under their `_postgres/<name>` key, kept apart from apps. Covers creating, listing, restarting and deleting clusters, their states, their data volume and its hold on deletion, the cluster's service and superuser, and the hardening, logs, container metrics and priority they share with apps. The faults, restarts and logs methods learn to take a cluster key. Cluster creation takes an explicit base image here; the catalog card adds the defaults.

## Pull the Postgres image catalog

Fetches CloudNativePG's image catalog daily with back-off and the fetch fault, keeps the last good copy, and overlays operator entries, with the catalog methods. New clusters default to the latest major and its catalog image. Clusters report when they fall behind the catalog, base images can be changed, and cluster and extension images are held to the registry allowlist. Follows the cluster card.

## Tune Postgres clusters

Computes each cluster's settings with bestool's tuning, split by budget weight, applies operator overrides with the refused list and the check against the running cluster, and reports when a cluster awaits a restart. Follows the cluster card.

## Declare Postgres databases in BSL

`app.postgres` with its builder methods, roles and connection details, and `pod.mount(db)`. Names and passwords are proposed at evaluation, then recorded and made unique when the generation commits. Passwords are stored and redacted like secrets, and offline checks get placeholder values. App descriptions show databases and their mounts. Nothing reaches a cluster yet: that is the mapping card's.

## Map Postgres databases to clusters

Declarations taken from the last successful evaluation, then map, unmap, remap and adoption, with their indivisible checks. Creates live databases, roles and extensions under the role rules, and keeps them ready, with the not-ready and unavailable faults. Includes the mount translation that lets a pod reach its database's cluster, the minimum-major rule, and extension images being mounted when a cluster restarts. Follows the BSL, cluster and catalog cards.

## Hold Postgres databases

Holds a database on uninstall, unmap, remap and deregistration, recording before renaming, recovering on restart, and retrying an uninstall's hold under its fault. Covers restoring a held database through a mapping, dropping one, the held listing, and the teardown and deregistration changes. Follows the mapping card.

## Upgrade Postgres clusters

The operator-run major upgrade, with an optional base image. The runtime pulls the images first, records each step, stops and restarts the mounting pods, snapshots and rolls back, recovers after a restart, and holds the rollback fault. The pre-upgrade snapshot is held. Follows the mapping card.

## Back up Postgres clusters through Canopy

Moves BKP's state from per-type to per-source. Reports each cluster to Canopy as a `postgres` application, and backs it up as a `postgres` source using bestool's `postgresql` method: a volume snapshot where the storage allows, a streamed base backup otherwise. The configuration backup gains clusters, catalog entries, recorded names, passwords, mappings and held databases. Follows the cluster card and E5's state backups.

## Open database shells

`/postgres/shell` with native `psql` and an embedded `bestool-psql`, choosing the superuser or a database's owner role. Records the database shell audit in bestool's format, attributed to the actor, and backs it up as `bestool-sql-audit-logs`. A superuser `psql` session needs `--yes`. bestool-psql may need a small API to take an attribution in place of the OS user; that is a bestool change. Follows the mapping card.

## Show Postgres clusters in the console
<!-- mockups: postgres-view -->

The Postgres view at `/postgres`: clusters with their databases and held databases, unmapped databases and the catalog, with every control the methods offer, the dangerous-mode guards and the confirmations. Follows the cards whose methods it drives.

## Archive Postgres WAL through Canopy

Archives each cluster's WAL continuously into the WAL archive Canopy names, with Seedling setting the cluster's archive and restore commands, in the layout and under the credentials Canopy's device backups define. Specifies its own behaviour first. Builds on E5's WAL design, redesigned for managed clusters. Follows the backups card.

## Restore Postgres clusters

Brings a cluster back from a base backup, optionally to a point in time through its WAL archive, or from held data such as a pre-upgrade snapshot, as a new cluster. That gives single-database recovery through remapping by adoption. Specifies its own behaviour first. Follows the WAL archiving card.

## Graph Postgres clusters

Samples Postgres-level figures for each cluster (connections, database sizes, transactions, cache hit ratio, locks, WAL written, archiving lag) and graphs them in the console. Specifies its own metrics first. Follows the cluster card and the WAL archiving card for archiving lag.
