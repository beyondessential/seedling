---
status: complete
---

# Migrations named by timestamp

Two branches that each add a migration to the daemon's own database merge without touching each other, and the directory listing shows what order migrations run in.

## What has to be true

- Migrations are embedded in the binary, and an upgrade needs no manual step.
- Unrelated branches that add migrations merge with no conflict and no renumbering.
- The order is visible from the source, by listing the directory.
- Nothing stops a shipped migration being edited.

## Concept model

### Migration

One change to the daemon's own database, which each database applies once.
It is a file in `crates/core/src/runtime/db/migrations/`:

```
00000000000000-baseline.sql
20261227101500-mesh-settings.sql
20270103160212-cert-owners.sql
20270103160212-cert-owners.rs      Rust to run after the SQL, only where needed
```

The timestamp is when the author created the file, in UTC.
The filename without its extension is the migration's name, and sorting the names gives the order.

The build collects whatever is in the directory.
There is no list to add to: the `SQL_V*` constants, the `MIGRATIONS` array and the tests asserting the latest version number all go, since each of those is a line every migration branch would edit.

`just migration mesh-settings` creates the file with the current time.

### Applied migrations

Each database has a `migrations` table with one row per applied migration: `name`, `applied_at`, and `applied_by` (the Seedling version).

On opening the database, the daemon compares the names in the table with the names in the build:

| in the build | in the table | result |
| --- | --- | --- |
| yes | yes | nothing to do |
| yes | no | applied, in name order, wherever it sorts |
| no | yes | a release build refuses to start; a development build logs a warning and starts |

All missing migrations are applied in one transaction with their rows, so a failure leaves the database as it was.
The table is created in that same transaction.
A table that cannot be read is an error, never an empty set.

The refusal and the warning name the migration, the version that applied it, and the running version.

### The order check

A migration can merge after another with a later timestamp.
Existing databases then run the two in merge order, and new ones in name order.
For unrelated changes the result is the same.

A CI test builds two in-memory databases, one in name order, and one with the base branch's migrations first and the branch's new ones after.
It fails only if the schemas differ, and names the migrations to look at.
The fix is to give the new file a later timestamp.

- When the new migrations already sort last, the two orders are the same and the test passes trivially.
- The merge queue is on for main, so the test also runs against what is ahead in the queue.
- Tables are compared by their columns and constraints, ignoring column order. Two branches adding a column to the same table give a different column order either way round, and failing on that would bring back the manual work. It means queries have to name their columns.
- Two migrations that leave the same schema with different data are not caught. That stays with review.

## Stories

**Adding a migration.** Run `just migration mesh-settings`, write the SQL, build. One new file, nothing else edited.

**Two branches merge.** `l11` adds `20261227101500-mesh-settings.sql` and `r9` adds `20261227093000-held-databases.sql`. Both merge, in either order, with no conflict. A database that already ran one applies the other when it next starts.

**Two branches that do interact.** One adds a column to `tls_certificates`. The other rebuilds that table and has an earlier timestamp, but merges second. In name order the column survives; in merge order the rebuild loses it. The order check fails on the second branch, whose author gives the file a later timestamp and carries the column through the rebuild.

**Upgrading a host.** The new daemon applies what is missing and carries on starting. A host several releases behind applies everything it lacks in one go.

**Rolling back a host.** If the newer release added no migration, the older one starts. If it did, the older one refuses, and the operator installs the newer version again.

**A migration fails on a host.** The transaction rolls back and the journal names the migration and the error. The previous release still starts on that database. The fix can be an edit to the migration itself, since hosts that already ran it will not run it again.

## Switchover

Two releases, as decided.

**The transition release** carries both systems. Opening a database with no `migrations` table:

1. The old runner runs exactly as today, hash check included, on new databases as well as existing ones.
2. The versions in `schema_version` must then be exactly the numbered set in the build, or the daemon refuses to start and names the difference. The old runner ignores versions above the ones it knows, so without this a database carrying an unmerged branch's migration would pass as clean.
3. In one transaction: create `migrations`, record `00000000000000-baseline`, drop `schema_version`, apply the timestamped migrations.

Later opens find `migrations` and skip all of that.

The baseline file ships in this release but no database runs it. A test compares a database built from it with one built by the old runner, on both schema and rows. Rows matter: a new database starts with rows in five tables, and one of them, `backup_config_state`, is what change tracking for backups counts in.

**The removal release** deletes the old runner, the numbered files and their tests, and new databases start from the baseline. A database that still has `schema_version` and no `migrations` is refused, with a message naming the transition release to install first.

- Seedling releases several times a day, so a host can go straight past the transition release. The removal should wait until the versions hosts report to Canopy show they have all passed through it.
- The transition release has to stay installable afterwards, for a host or a copied database that turns up later.

An older release started on a converted database fails while replaying its first few migrations and rolls back, so nothing is damaged, but its error does not say why.

Branches still carrying a numbered migration when this lands rename it to a timestamp. A development database that ran it under its number is reset.

## What changes elsewhere

- **Specs:** a section in Infrastructure (INFRA) beside its database section, covering applying at start, all or nothing, and the refusal. The switchover is not spec material.
- **AGENTS.md:** the rule against editing a migration goes, replaced by how to add one.
- **CI:** the order check.

## Open questions

- [x] **Whether the package repository keeps old releases.** It does: on 2026-12-27 it listed all 45 releases back to 0.1.0, so the transition release stays installable.

## Trade-offs

- **Timestamps in filenames, no order file.** An order file guarantees one order everywhere, but every pair of migration branches conflicts on it and the filenames stop showing the order. Those are the two things this card is about. The order check gives most of the guarantee and only asks for work when two migrations interact.
- **Our own runner.** Decided. No crate surveyed gives a Rust step the live connection and fits this naming.
- **Refusing unknown migrations rather than newer versions.** Decided. Most releases carry no migration, so rolling back across them keeps working.
- **Development builds warn and start.** Decided. A development machine has one database shared by every checkout, so refusing would stop the daemon on any branch behind on migrations. The cost is the odd confusing error when older code meets a changed table.
- **No stored hash.** The card drops the enforcement, and nothing else needs it. The cost is that a contributor who edits a migration their own database already ran gets no reminder to reset it.
- **One baseline, once.** Folding migrations again later is a card of its own.
- **Describing the schema and working out the difference at start.** Declined: a schema diff engine to own, running on every host, to solve a naming problem.
