# Postgres view in the console

Builds the console's `/postgres` view ([UI](../../specs/web/console.md#postgres)) over the Operator Interface methods that have landed ([PGM](../../specs/interface/postgres.md)): clusters, the budget, setting overrides, the host catalog and mappings. The mockup is R9's Postgres view, read with `git show origin/workhorse/r9:.workhorse/design/mockups/r9/postgres-view.html`.

This card builds the view's shell and the components later cards add to, so each of those parts has a named place and a prop or slot to fill:

- the cluster row and its detail (where overrides, extensions and the later upgrade and backup controls sit),
- a held-databases section on each cluster, empty until the held-databases card,
- the last-backup figure in the cluster row, filled from the listing's `backup` member,
- action slots on the cluster row for upgrade, back up and the database shell.

Held databases, upgrade, backup, shells and graphs are left to their own cards. `/postgres/held/*`, `/postgres/clusters/upgrade`, `/postgres/clusters/backup` and `/postgres/shell` are not in the daemon yet, so the view calls none of them.

## Design notes

- The frontend is `crates/web/frontend` (React, MUI, react-router). Routes live in `src/routes`, one file per view, wired in `src/App.tsx` and `src/components/Navbar.tsx`. `Backups.tsx` is the closest model: `useOiQuery` for reads, `useOiAction` for writes, `useEventRefresh` for the event feed, `SolidActionButton` / `IconActionButton` for safety-gated controls.
- The web interface relays any OI method, so no Rust change is needed for the view.
- Reads: `/postgres/clusters/list`, `/postgres/budget/get`, `/postgres/databases/list`, `/postgres/catalog/list`. Refresh each from the matching events: `PostgresClusterCreated`, `Updated`, `Restarted`, `Deleted` and `PostgresBudgetUpdated` for clusters and the budget (restart, update and delete change the listing; the budget changes every weight's share); `PostgresDatabaseMapped`, `Remapped`, `Unmapped` for databases, and also the cluster listing, whose `databases` count and connection minimum move with them; `PostgresCatalogChanged` for the catalog, and the cluster listing, whose `behind` depends on it. A database's readiness and a cluster's state change without an event of their own, so the view polls while any cluster is not `running` or any database is not ready, as Backups polls a run in flight. Re-read everything on `EventsDropped`, which `useEventRefresh` already does for each hook.
- A failed read must not read as an empty list: show the error and keep what was last read, as Navbar does for counts. The listing's `behind_known: false` and `awaiting_restart_known: false` show as "unknown", never as absent.
- Safety tiers and confirmations follow the console spec's Postgres section: `write` for create, update, setting or clearing the budget, override set, catalog add and map; `dangerous` for restart, delete, override remove, catalog remove, remap and unmap. Restart, delete, unmap and remap ask for confirmation stating the spec's consequence. Upgrade and drop-held confirmations arrive with their cards.
- A shared `ConfirmDialog` (title, consequence text, confirm label, tier) goes in `components/`, because each route currently carries a private copy. Do not migrate the existing copies in this card.
- Parameter handling: sizes in the budget and capacities are bytes and counts as the listing gives them; format memory with the existing `lib/quantity.ts`. Weights and processors are numbers; send them as numbers, never strings.
- Unmapped databases are the records from `/postgres/databases/list` whose `cluster` is `null`. A record the app's definition no longer declares (`declared: false`) is still listed, marked as such.
- Remap and map target clusters come from the cluster listing. Map offers `adopt`; `held_database_id` is left to the held-databases card.

## Types and data

- [x] Add `PostgresCluster`, `PostgresAwaitingRestart`, `PostgresBudget`, `PostgresDatabase`, `PostgresDatabaseRole`, `PostgresCatalog` and `PostgresCatalogEntry` to `src/lib/types.ts`, matching the PGM tables member for member (`behind`, `behind_known`, `connections` with `capacity`/`count`/`minimum`, `awaiting_restart` with `settings`/`extensions`, `backup` with `running`/`last_run`/`last_success`/`retry_after`, `overrides`, `held_databases`)
- [x] Add the Postgres event types to `SeedlingEvent` fields that the view reads (`cluster` where the events carry one), checking names against `crates/protocol/src/events.rs`
- [x] Add `src/lib/postgres.ts` with pure helpers: the event sets for each read, `isSettled` (every cluster running, every database ready) for the poll, `unmappedDatabases`, `databasesOf(cluster)`, a state-to-chip mapping, and a "behind" / "awaiting restart" summary that keeps the unknown cases distinct; unit-test them in `postgres.test.ts`

## Shell and navigation

- [x] Add `src/routes/Postgres.tsx` as the view's shell: heading, refresh button, error alerts per read, loading state, and the sections in the mockup's order (budget, clusters, unmapped databases, catalog), each its own component
- [x] Route `postgres` in `src/App.tsx` inside `ProtectedRoute`
- [x] Add a Postgres icon button to `Navbar.tsx` linking to `/postgres` with the tooltip "Postgres clusters", placed beside Backups; extend the link list in `Navbar.test.tsx`
- [x] Add the Postgres entry to `e2e/tests/navigation.spec.ts`

## Components (`src/components/postgres/`)

- [x] `PostgresBudget`: shows memory and processors with the defaults beside them and a "set by operator" marker when `set` is true; a dialog sets either value (blank means default) and a "Reset to default" control clears both; setting and clearing both need `write`, as the console spec's Postgres section says, and clearing asks for no confirmation; show the server's refusal (over host limits, clusters short of connections) in the dialog
- [x] `ClusterRow`: name, major and running version (`—` while `version` is null), state chip, budget weight, connections as "count of capacity" with the minimum, last backup (from `backup.last_success`, `—` for none, with a marker when `backup.running`), a "behind <version>" chip, and an "awaiting restart" chip whose tooltip lists the settings and extensions; expands to `ClusterDetail`
- [x] `ClusterRow` action area as a list of slot components so later cards append Upgrade, Back up and Shell without editing the row; this card fills Restart, Edit and Delete
- [x] `ClusterDetail`: base image, priority, extension images, and the setting overrides with add and remove controls; leave a `ClusterHeldDatabases` slot and a `ClusterBackup` slot as empty sections that render nothing yet
- [x] `ClusterDatabases`: the databases mapped to the cluster, with app, database name in the definition, recorded name on the cluster (`dbname`), a Ready chip or the `not_ready` reason, and Remap and Unmap controls
- [x] `CreateClusterDialog` and `EditClusterDialog`: name (create only), major, base image, weight, priority; edit sends only the members that changed, and an edit's base image offers "catalog's current image" as `null`; surface server refusals (clusters left short, no catalog image) in the dialog
- [x] `OverridesEditor`: set one or more overrides as name and string value pairs, remove one; `set` is `write` and refused by the server while the cluster is not running, so disable it with a reason then
- [x] `UnmappedDatabases`: app, database, minimum major, extensions, `declared` marker, and a Map control opening `MapDatabaseDialog` (target cluster, adopt toggle)
- [x] `RemapDatabaseDialog`: target cluster from the other clusters, stating the spec's remap consequence
- [x] `CatalogSection`: entries by major, kind, name, image and source (`fetched` or `operator`, `replaces` for an operator's), the last fetch time, an Add control (`write`) opening `AddCatalogEntryDialog` (kind, major, extension name, image, library directories, environment) and a Remove control (`dangerous`) on operator entries only
- [x] `ConfirmDialog` in `components/`, then confirmations for restart ("every app with a database on the cluster loses its connections while it restarts"), delete ("the cluster stops, and its data is held, awaiting the operator's confirmation"), unmap ("its database is held on the cluster, and its app's workloads using it cannot start") and remap ("its database on the previous cluster is held, and its app uses the one placed on the target")
- [x] Deletion's refusal while databases are mapped names each app and database in the server's message; show it verbatim; the Delete control stays enabled whatever the listing's `databases` count says, so the server's answer is always what the operator sees
- [x] Every action goes through `useOiAction`, shows its error with `OiErrorAlert`, and refetches on success; each button carries its `safety` tier so the stripe styling and disabling come from `ActionButton`

## Tests

- [x] `Postgres.test.tsx` with the shared harness (`src/test/harness.tsx`): lists clusters with version, state, weight, connections, last backup, behind and awaiting-restart markers (verifies spec: UI)
- [x] Unknown `behind_known` and `awaiting_restart_known` read as unknown, not absent (verifies spec: UI)
- [x] Mapped databases appear under their cluster with readiness and the reason when not ready; unmapped databases are listed apart (verifies spec: UI)
- [x] Budget shows memory and processors and whether an operator set it; set sends the numbers, clear sends `null`s (verifies spec: UI, PGM)
- [x] Create, update, override set and remove, catalog add and remove, and map send the right method and parameters (verifies spec: UI, PGM)
- [x] Each `write` control is disabled in `read` mode and each `dangerous` control in `read` and `write` modes, naming the mode it needs (verifies spec: UI)
- [x] Restart, delete, unmap and remap ask for confirmation with the spec's consequence, and send nothing on cancel (verifies spec: UI)
- [x] A refusal from the server is shown and leaves the lists as they were
- [x] A failed read shows its error and keeps the last data; an event for each Postgres event type triggers the matching refetch; polling runs only while something is not settled
- [x] `lib/postgres.test.ts` covers the helpers, and the e2e navigation test reaches `/postgres`

## Spec citations and housekeeping

- [x] Cite `// spec: UI#postgres` on the route and on each component that carries a requirement, and `// spec: UI#guarded-controls` where tiers are applied, per the repository's citation rules
- [x] Add the view to the operator docs where the console's views are described, if a page lists them (no docs page lists the console's views, so nothing to add)
- [x] Run `npm test` and `npx tsc -b` in `crates/web/frontend`, plus `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh`, before finishing; cargo is untouched by this card
- [x] Set the PR title in the repository's convention, with the card's reference

## As built

- `ClusterRow` and `ClusterDetail` became `ClusterTable` (one row per cluster, with `ClusterActions` holding Edit, Restart and Delete) and `ClusterSection` (one block per cluster below the table, as the mockup lays it out), which holds the cluster's databases, its overrides and the `ClusterHeldDatabases` slot. The upgrade, back-up and shell controls go into `ClusterActions`, and the backup detail into `ClusterSection`.
- Every pure helper of the view lives in `src/lib/postgres.ts` and is unit-tested there: the event matcher, the grouping, the unsettled signature, the behind and awaiting-restart readings, `connectionsText`, `parseEnv`, `textLines`, `parseWeight` and `budgetForm`. Components hold only their own rendering.
- The freshness wait doubles from 5 seconds to a minute while what it waits on stands unchanged, starting again as soon as any of it moves, and reads nothing while the tab is hidden: a reason a database is not ready can stand for as long as the view is open.
- `ActionDialog` (a form dialog with the server's refusal and a tier-gated submit) is shared by every dialog, and `ConfirmDialog` is a thin wrapper over it.
- Setting and clearing the budget both take `write` and clearing asks for no confirmation, as the console spec's Postgres section says; the plan's first draft had clearing as `dangerous`.
- Every listing reads again on any `Postgres*` event, one matcher for all four, since each event moves at least one figure in each listing.

## Left to later cards

- Held databases list, restore on map and drop (`/postgres/held/*`), into `ClusterHeldDatabases`
- Upgrade (`/postgres/clusters/upgrade`) and its confirmation
- Back up now and the backup detail (`/postgres/clusters/backup`), into `ClusterBackup`
- Database shells (`/postgres/shell`)
- Cluster graphs
