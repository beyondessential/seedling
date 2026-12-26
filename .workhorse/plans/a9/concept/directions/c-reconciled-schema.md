# Direction C: the schema as declared state, conformed at open

The binary carries the schema as it should be, one SQL file per table.
When the daemon starts, it reads the live database's catalogue, works out the difference from the declared schema, and makes the changes that can be derived safely.
What cannot be derived (renames, removals, data carried from one shape to another) is written down beside the declared schema as named notices and one-shots, none of which take a number.
Two branches that add different tables, columns or one-shots touch different files and merge with no collision, because nothing is a sequence.

This is the product's own idea, convergence on declared state, turned on the one piece of state the product does not converge today.
The model below takes it seriously and then costs it, and the cost is large.

## Concepts

### Declared schema

**Purpose.** The single statement of what the database should hold: every table, column, constraint, index and trigger the running binary expects.

**State.** A directory of SQL files embedded in the binary, one per table, each holding that table's `CREATE TABLE`, its indexes, its triggers, and any rows the table must be created with (the singleton row of `backup_config_state`, for instance).
Each file is plain SQL that `sqlite3` would accept, so a contributor can read it and run it.
The directory is embedded wholesale (a build script or a small embedding crate), so adding a file touches no shared list.
The declared schema also has a **fingerprint**, a hash of its normalised content together with the notices and one-shot names; it is used only to skip work, never to refuse.

**Actions.** A contributor edits it like any source file. The conformer reads it. Tests check it parses and that a fresh database built from it compares equal to itself.

**Over time.** It changes with every structural change and is never versioned or numbered. Old content is simply gone from the file; what an old database may still hold is the business of notices.

### Live schema

**Purpose.** What the database file holds right now, read from SQLite's own catalogue.

**State.** None of its own; it is read at the start of every conforming run, inside the write lock.

**How it is read.** Columns, defaults, primary keys, foreign keys and index columns come from SQLite's pragmas, which are already structured. Check constraints, partial index conditions and trigger bodies exist only as the stored `CREATE` text, so they are compared as a normalised token stream (comments and whitespace removed, keywords and unquoted identifiers case-folded). Any object the reader cannot parse is *unreadable*, a state of its own, and never taken as equal or absent (failure-modes §1).

### Schema delta

**Purpose.** The difference between live and declared, classified so the conformer knows what it may do on its own.

**State.** A pure value computed from the live schema, the declared schema, the notices and the one-shot ledger. Nothing is stored.

**Classes.**

| class | what it is | what the conformer does |
| --- | --- | --- |
| additive | a declared table, index or trigger the database lacks; a declared column `ALTER TABLE ADD COLUMN` can add (nullable, or with a constant default) | creates it, running the table file's seed rows when it creates a table |
| reshaping | a declared table whose definition differs in a way only a rebuild can bring about (a column's type or constraint, a check, a key) and whose rebuild keeps every live column | rebuilds the table, carrying rows, the autoincrement high-water mark, indexes and triggers |
| renaming | a live table or column a *formerly* notice links to a declared name | renames it |
| removing | a live table or column a *removal* notice names | drops it, last |
| stray | a live object neither declared nor named by a notice, which does not stand in the way of anything above | leaves it alone and files a fault |
| blocking | anything else: a stray that a rebuild would lose, a stray `NOT NULL` column with no default (it would break every insert), a declared `NOT NULL` column with no default on a table with rows, an unreadable object, an object type the conformer does not model (views, virtual tables) | refuses, naming the object and why |

Column order is not part of equality. `ADD COLUMN` appends, so a column declared in the middle of a table sits at its end in a database that gained it later. The price is a code rule: no statement may depend on column position (no `INSERT` without a column list, no `SELECT *` read by index). A CI grep can hold most of it.

### Notices

**Purpose.** The facts a catalogue cannot show: that a name changed, or that something is meant to be gone.

**State.** Directives in comment form inside the table's file, so they travel with the table and merge with it.

- **Formerly**, `-- formerly: bundle_hash was script_hash`. A column or table renamed. Chained renames list each earlier name.
- **Removal**, `-- removed column: since`, and for a whole table a file holding only `-- removed table`. The conformer drops what a removal names, and nothing else, ever.

**Rules.** A name under a removal or a formerly notice is never declared again while the notice stands (a test checks the sets do not meet). Notices live until the horizon passes them (below).

### One-shot

**Purpose.** Work that must happen once per database and cannot be derived: a backfill, a reformat of stored values, a cleanup of rows a new rule no longer allows, or, as the escape hatch, any structural change the conformer will not make on its own.

**State.** A file under `one_shots/`, named `YYYY-MM-DD-slug`, either `.sql` or `.rs` with a function given the connection. Optional attributes: `needs: secret key` (runs later in startup, once the key is loaded, generalising today's `app_seed_backfill` marker table).

**Actions.** Runs once in a conforming run, in name order, between widening and narrowing (below). Recorded in the one-shot ledger by name. On a fresh database every one-shot is recorded as done without running, because there is nothing to carry.

**Over time.** A one-shot runs against the *current* declared schema with any not-yet-removed old columns still present, not against the schema of the day it was written. That is the central difference from a migration, and both a strength and the main cost (see "Where this direction is weakest"). One-shots are maintained code: when a later change makes one stop working against the declared schema, it is edited or deleted in that change, and tests say so. They are pruned at the horizon.

### One-shot ledger

A table the conformer owns (outside the declared schema, as the metrics store owns `store_version`): name, when it ran, which Seedling version ran it, and whether it ran or was recorded on a fresh database. Rows for names the binary no longer has are ignored.

### Schema stamp

**Purpose.** The answer to "which Seedling last brought this database into shape", for the settled refusal of a database from a newer Seedling.

**State.** One row, owned by the conformer: the Seedling version that last conformed the database, when, and the declared fingerprint it conformed to.

**Rules.** A stamp newer than the running version refuses the start, naming both versions. A stamp equal to the running version with the same fingerprint lets every later open skip the catalogue read. A stamp that cannot be read refuses; it is never taken as absent (only an empty catalogue is a fresh database).

### Conforming run

**Purpose.** The one act that changes the schema.

**Shape.** Three phases inside one `IMMEDIATE` transaction, with foreign-key enforcement switched off for the connection before the transaction begins (SQLite ignores the pragma inside one) and checked in full before commit:

1. **Widen.** Additive and renaming deltas. Nothing is lost.
2. **One-shots.** Each pending one-shot in name order, each free to read old columns (still present) and write new ones (now present). The catalogue is read again afterwards, since a one-shot may have changed it.
3. **Narrow.** Reshaping rebuilds, then removals. Then a full foreign-key check.

Then a final comparison: the run commits only if the delta is now empty apart from tolerated strays. A non-empty delta after applying is a conformer bug, and the run rolls back rather than commit a database that matches neither schema.

The three phases are the expand and contract pattern, made fixed: add first, move data, take away last. A change written as "add the new column, copy into it, remove the old one" needs one file edit and one one-shot, in one release.

### Horizon

**Purpose.** The oldest database a binary will bring forward, so that notices, one-shots and the legacy ladder do not accumulate forever.

**State.** A Seedling version embedded in the binary. A database stamped older, or still on the legacy ladder below its last rung once the ladder is gone, is refused with a message naming the release that bridges it.

**Over time.** Raised deliberately, by deleting one-shots and notices older than the new horizon in the same change.

### Legacy ladder

The 100 shipped migrations, frozen as they are (with the hash check gone) and run only to bring a database below v101 up to v101, after which the conformer takes over. It exists only until the horizon passes it.

### How they relate

```
                    binary                               seedling.db
   +-----------------------------------+        +--------------------------+
   | declared schema (file per table)  |        | live schema (catalogue)  |
   |   + notices (formerly, removal)   |        | one-shot ledger          |
   | one-shots (dated, named)          |        | schema stamp             |
   | horizon        legacy ladder      |        | schema_version (legacy)  |
   +-----------------+-----------------+        +------------+-------------+
                     |                                       |
                     +----------> schema delta <-------------+
                                     |
                         conforming run: widen, one-shots, narrow
                                     |
                         final comparison -> commit, stamp
```

## Stories

### 1. A contributor adds a column (worked end to end)

Mia needs `mesh_settings.mtu`. Today she would write `v102.sql` and add a `Migration` entry.

```
edit db/schema/mesh_settings.sql
   add:  mtu INTEGER          (nullable, or DEFAULT 1420)
        |
cargo test
   - declared schema parses                         ok
   - fresh database from declared == declared       ok
   - each fixture database conforms, then plans
     nothing on a second run                        ok
   - plan report for the baseline fixture:
       mesh_settings: add column mtu (additive)
        |
write code that reads and writes mtu
        |
merge; no number taken, no list touched
        |
host upgrades: conforming run widens with one ALTER, stamps, starts
```

Done looks like one edited table file and the code using it. If Mia had written `mtu INTEGER NOT NULL` with no default, the plan report on the fixture with rows would say "blocking: NOT NULL column without default on a table with rows", and she would choose a default, or make it nullable, or add a one-shot that adds and fills it.

If she had placed the column above an existing check constraint in the file, nothing changes: order is not part of equality.

### 2. A contributor makes a change that cannot be derived

**A rename.** `generations.script_hash` becomes `bundle_hash`.

```
db/schema/generations.sql
    bundle_hash TEXT NOT NULL,   -- formerly: bundle_hash was script_hash
```

Conforming run: widen sees live `script_hash`, declared `bundle_hash`, and the notice, so it renames. Without the notice the delta would be "declared column missing" plus "stray column", and since the declared column is `NOT NULL` with no default on a table with rows, it would be blocking. A rename forgotten is a refusal, not a silent drop and re-add.

**A backfill with a removal.** Like v82: parameter changes move from columns of `generations` into a new `generation_params` table.

```
db/schema/generation_params.sql       new file, CREATE TABLE ...
db/schema/generations.sql             columns deleted from the CREATE,
                                       -- removed column: param_name  (etc.)
one_shots/2027-01-14-generation-params.sql
    INSERT INTO generation_params (...) SELECT ... FROM generations
    WHERE param_name IS NOT NULL;
```

```
widen:     create generation_params
one-shots: copy rows out of generations.param_name ... (still present)
narrow:    drop generations.param_name, previous_value, ... (removal notices)
check:     delta empty -> commit
```

**A destructive drop of a table.** `canopy_settings` goes. The contributor deletes the table's `CREATE` and leaves `db/schema/canopy_settings.sql` holding only `-- removed table`. Without that file the table would become a stray on every host, filed as a fault and left alone.

**A data-only change.** Like v94 (`DELETE FROM params WHERE value = ''`): a one-shot and nothing else.

### 3. Two contributors whose branches merge

The live case on the remote: one branch adds held Postgres databases, another adds `mesh_settings`.

```mermaid
flowchart LR
  main --> A["branch held-pg: db/schema/held_pg_databases.sql (new)"]
  main --> B["branch mesh: db/schema/mesh_settings.sql (new)"]
  A --> M[main]
  B --> M
  M --> T["tests: declared parses, fixtures conform"]
```

No shared file, so git merges cleanly and nothing collides at runtime either. A developer database that ran the held-Postgres branch and then main-with-both conforms by widening `mesh_settings`; one that ran only the mesh branch widens the held-Postgres tables. Neither cares what order the branches landed in.

Where the two branches do touch the same table (both add a column to `generations`), they edit the same `CREATE TABLE` and may conflict in git, on lines that describe the same object. That is a real overlap and takes seconds to resolve. Two one-shots from two branches have different names and run in name order; if one depends on the other, that dependency is visible only to a reviewer (see weaknesses).

### 4. An operator upgrades the package

```
apt-get upgrade
  -> dpkg unpacks, postinst try-restarts seedling.service
  -> new daemon opens seedling.db
       read stamp        (older or equal: go on; newer: refuse)
       on the ladder?    (schema_version below v101: run the ladder first)
       lock, read catalogue, plan
       widen, one-shots, narrow, final comparison
       commit, stamp with the new version
  -> secret key loaded; key-needing one-shots run
  -> registry, reconciler, OI start
  -> strays, if any, appear as faults in the fault list
```

The operator does nothing. The only new thing they might see is a `database_schema_stray` fault naming an object, which says the database holds something this Seedling did not put there and has left in place.

### 5. An operator whose daemon will not start

```
systemctl status seedling      -> restarting
journalctl -u seedling         -> one of:
   "seedling.db was last written by Seedling 0.16.0; this is 0.15.2.
    Install 0.16.0 or later."
   "seedling.db cannot be brought to this Seedling's schema:
    table tls_certificates has column legacy_note, which this Seedling
    does not declare and a rebuild would lose."
   "one-shot 2027-01-14-generation-params failed: <sqlite error>.
    The database is unchanged."
        |
seedling schema plan --data-dir /var/lib/seedling     (read-only, offline)
   stamp:       written by 0.15.0 at 2027-01-10T...
   running:     0.15.2
   ladder:      complete (v101)
   delta:       widen   3 items ...
                narrow  rebuild tls_certificates (1,204 rows)
                blocking: stray column tls_certificates.legacy_note
   one-shots:   1 pending
        |
operator acts:
   newer stamp        -> install the newer package
   blocking stray     -> remove it by hand, or install the build that made it
   one-shot failure   -> a bug; report it with the plan output
```

The database is unchanged after every failed start, because the whole run is one transaction, so retrying is harmless. The restart loop itself is today's behaviour; the model adds a back-off to it (systemd's restart steps up to a cap) rather than a give-up state.

## Hard cases

**A fresh database.** An empty catalogue, read successfully, is fresh. Widen creates every declared table with its seed rows, indexes and triggers. Every one-shot is recorded as done without running. The ladder does not run; the conformer writes the legacy guard rows (below). The stamp is written. A catalogue that cannot be read is an error, never fresh.

**A database part way through.** Two meanings. On the ladder (a database below v101): the ladder runs in its own transaction to v101 and commits, then the conforming run starts; a failure in the conforming run leaves a valid v101 database for the next start. Part way through a conforming run cannot happen, because the run is one transaction. Part way through key-needing one-shots can: the ledger records each as it completes, and the rest run on the next start once the key is present.

**Failure part way through.** The whole conforming run rolls back, schema and ledger and stamp together (SQLite's DDL is transactional). The daemon logs the failure, exits, and systemd restarts it, now with a back-off. The fault store lives in the database being conformed, so no fault can be filed while it fails; the log line and `seedling schema plan` are the reporting path. Since the plan is a pure function of the database and the binary, every retry fails the same way until something changes; the retries cost nothing and change nothing.

**Two daemons, or several `DbHandle::open`s.** The model separates conforming from opening. Only the daemon's startup open conforms. Every other open (the second and third in `main.rs`, each operation, each gate run) reads the stamp only: newer than the running version refuses, equal stamp and fingerprint proceeds, anything else is an error ("database not conformed to this Seedling"), not a trigger to conform. Two daemons started by hand against one data directory serialise on the `IMMEDIATE` lock; the second re-reads the catalogue inside the lock, finds no delta, and writes nothing. The raw caddy and resolver opens stay as they are, and the resolver's own `CREATE TABLE IF NOT EXISTS resolver_state` moves into the declared schema, so no table is created outside it.

**A database copied in from another host.** Treated like any other: stamp checked, delta planned. If the other host ran a newer Seedling it is refused, naming both. If it ran a branch build at the same version, its extra objects are strays (left alone, faulted) or blocking (refused); nothing is dropped on inference.

**A database from a newer Seedling.** Refused on the stamp, naming both versions, before anything is read or written. Pre-A9 binaries cannot be taught this, so the conformer writes a **legacy guard**: it keeps `schema_version` and fills rows 2 to 101 with a hash no shipped migration has. Every pre-A9 binary then runs nothing (its `MAX(version)` is reached) and panics in `verify_migrations` on version 2. That is a refusal, but its message ("Migration 2 has been tampered with") names neither version; `docs/deploying.md` says what it means. A v100-era binary meeting only a row 101 would run on, which is why every row is written.

**A database a human edited.** An added index or table: stray, faulted, left. A dropped index or trigger: additive, recreated. A changed default or check: reshaping, rebuilt back to the declared definition, silently undoing the edit (the plan output and the log say so). An added `NOT NULL` column without default: blocking. A dropped table: recreated empty; the data was already gone. Edited rows are not the schema's business. Of the three directions this is the only one that notices hand edits at all, and it repairs most of them.

**The four Rust-backed migrations.** v14 and v20 stay in the frozen ladder and run only for databases below them. v58 and v67 call current crate code (`Bundle::from_stored_script`, `leaf_facts`); while the ladder lives those functions must keep behaving as the ladder needs, and a test running the ladder over a v57 and a v66 fixture holds them to it. When the horizon passes v101 the ladder is deleted and those dependencies go with it. Future Rust work is a one-shot, and here the model differs in a useful way: a one-shot always runs against the current declared schema, so current crate code is the right code to call, which v67's comment could not say of itself.

**The 81 triggers from v89.** Triggers are declared objects in their table's file, so each configuration table's file carries its own three triggers. Adding a configuration table means copying a neighbour's file, triggers included, and the existing test that lists configuration tables now also checks every such file declares all three. A rebuild drops a table's triggers with it, and the narrow phase recreates them from the declared schema, so the obligation in v67's comment ("a migration that rebuilds `tls_certificates` must recreate the trigger") disappears: the conformer cannot forget. This is the clearest case where the model is better than a sequence.

**Rebuilds in particular.** The rebuild follows SQLite's documented general procedure for table changes: foreign keys off for the connection, create the new table under a temporary name, copy the columns both definitions share, drop the old, rename, recreate indexes and triggers, check foreign keys. With enforcement off, dropping the old table no longer performs the implicit delete that forced v61 to save and restore `tls_cert_attempts.cert_id`. Two things the generic procedure does not carry and the conformer must: the autoincrement high-water mark (ten migrations create `AUTOINCREMENT` tables, whose guarantee is that ids are never reused; a naive copy resets it to the largest surviving id), and any declared column absent from the old table, which takes its default or blocks.

**Determinism and testing.** The plan is a pure function of the live catalogue, the ledger, the stamp and the declared schema, ordered by table name, then declared column order. It is tested on its own without touching SQLite's behaviour, then end to end against a **fixture set**: a database at v101 (the baseline), one per release since, and hand-built ones for each blocking class. The invariants are that every fixture conforms and then plans nothing, and that the conformed catalogue of each fixture equals the catalogue of a fresh database. The fixture set replaces today's `open_in_memory_through(n)` tests once the ladder goes.

## Where it lives in the product

### Repository layout

```
crates/core/src/runtime/db/
  schema/                     declared schema, one file per table
    generations.sql           CREATE TABLE, indexes, triggers, notices
    canopy_settings.sql       "-- removed table" only
    ...
  one_shots/
    2027-01-14-generation-params.sql
    2027-02-02-seed-backfill.rs
  legacy/                     the ladder: v02.sql .. v101.sql, v14.rs .. v67.rs
  conform.rs                  the run: lock, phases, final comparison, stamp
  conform/
    catalogue.rs              reading the live schema
    statement.rs              the normaliser for CREATE text (winnow)
    plan.rs                   the delta and its classes, pure
    rebuild.rs                the table rebuild
  fixtures/                   databases for the fixture set
```

A contributor adding a change edits a table file, adds a table file, or adds a one-shot. Nothing else.

### Is the schema diff a dependency or owned code

Owned. There is no Rust crate the author knows of that diffs two SQLite catalogues and applies the result (not verified exhaustively in this pass). sqldef and Atlas do this in Go and cannot be embedded; sqlite-utils' `transform` is the clearest reference implementation of the rebuild, in Python. `sqlparser` could stand in for the statement normaliser, but its fidelity for SQLite's `CREATE TABLE` (check expressions, `STRICT`, generated columns) would need checking, and only a small part of the work is parsing.

The trick that keeps it smaller than it sounds: the declared schema is executed into an in-memory SQLite database, and both sides are then read through the same pragmas, so SQLite itself interprets types, defaults and keys. Parsing is needed only for what pragmas do not expose.

Rough size, as an estimate: catalogue reader 150 to 250 lines, normaliser 300 to 500, plan and classes 400 to 600, rebuild and executor 300 to 400, stamp, ledger, ladder hand-off and refusal 200 to 300. Roughly 1,500 to 2,000 lines of production code on the start-up path of every host, with at least as much test code and a set of fixture databases kept in the repository. That is the largest piece of new code of any plausible answer to this card.

### CLI, Operator Interface, web interface

- `seedling schema plan --data-dir <dir>`, a subcommand of the daemon binary (the CLI and web interface never open the database). Read-only, works while the daemon is down or looping, prints the stamp, the running version, ladder state, the delta by class with row counts for rebuilds, and pending one-shots, and exits non-zero where a start would refuse. This is the operator's tool for story 5 and the contributor's tool for checking a change against a copy of a real database.
- No new `seedling-ctl` command and no new web view. The only standing condition this model creates is a stray, and that is a fault (`database_schema_stray`, a condition, keyed by the stray object's name, filed when a conforming run finds it and cleared when a later run does not), so it appears through the fault list the CLI and web interface already show. The stamp's version is the running version on a started daemon, which the OI already reports in other forms.

### Specs a change would touch

- `.workhorse/specs/runtime/infrastructure.md` INFRA#database, or a new section beside it on the database's schema across versions: the runtime brings the database to its own schema at start without operator action; leaves the database unchanged when that fails; refuses a database last written by a newer runtime, naming both; never removes a table or column it has not declared removed; reports what it does not recognise; brings forward any database from its horizon onwards and refuses older ones naming the bridging release. Phrased as requirements, with no tool or table names.
- The faults spec, for the stray fault kind (when filed, when cleared, its shape).
- DEB#upgrade, a note that upgrading needs no step and that an older package refuses a newer database.
- `docs/deploying.md` (refusals, the plan command, the legacy guard message), `docs/failure-modes.md`, and AGENTS.md's rule against editing migration blocks, which is replaced by rules on notices, one-shot names and column position.
- Nothing in `.workhorse/specs/runtime/reconciliation.md`. The conformer is not the reconciler and the spec should not borrow its words (below).

## Vocabulary

| term | meaning | kept apart from |
| --- | --- | --- |
| declared schema | the schema the binary carries | "desired state", which is an app's derived resource graph (RCN#desired-state) |
| live schema | the database's catalogue | observations and world state |
| conform, conforming run | bringing the live schema to the declared one at start | "reconciliation", "convergence", "reconciliation loop", which are the app reconciler's; conforming happens once per start, is not a loop, and never acts on a host resource |
| schema delta, and its classes additive, reshaping, renaming, removing, stray, blocking | the difference and how it is treated | none in use |
| widen, narrow | the phases before and after one-shots | "expand" is used in regex and quoting specs; "contract" means interface contract; both avoided |
| notice: formerly, removal | the facts a catalogue cannot show | "retire" is used for TLS certificates; "withdraw" for contributions; both avoided |
| one-shot, one-shot ledger | named once-per-database work | "migration" in the gate sense (GATE, GRUN, RT, RCN) and SEC#migration; "backfill" stays a plain word for what many one-shots do |
| schema stamp | which Seedling last conformed the database | "generation" (SEED, GEN) and definition "version" |
| horizon | oldest database a binary brings forward | "floor" is a Deployment bound in RCN/autonomous; avoided |
| legacy ladder, legacy guard | the frozen 100 migrations and the rows that stop pre-A9 binaries | the word "migration" survives only inside these two names and in code history |

"Migration" is not used for any concept in this model. That is deliberate: the specs already use it twice for other things, and the point of the model is that the daemon's schema no longer moves by migrations.

## Declined and cut

- **Automatic rename detection** (one column gone, one of the same type added). A catalogue cannot tell a rename from a drop and an add, and guessing loses data when wrong. Renames come only from a formerly notice; a forgotten one blocks.
- **Dropping anything undeclared.** Never. A removal notice is the only way a table or column leaves. Strays are faulted and kept.
- **Generating the declared schema from Rust types**, ORM style. It would make the schema harder to read and run by hand, and the triggers' column lists would need their own vocabulary.
- **Generating the 81 triggers from a "configuration table" mark.** Tempting, since it makes the obligation a single word. Declined so the declared schema stays plain SQL; the test that lists configuration tables covers it instead. Worth revisiting.
- **A tamper hash in any form.** Dropped per the card. The fingerprint exists only to skip a catalogue read on later opens.
- **Down steps or rollback.** A database from a newer Seedling is refused, so nothing needs to go backwards.
- **Keeping the daemon up in a degraded mode when conforming fails**, serving the OI with the failure and nothing else. That would let a fault be seen remotely, but it is a change to start-up the card does not need. Cut, as a later card.
- **Views, virtual tables, full-text indexes, generated columns.** None exist today. The conformer refuses an object of a type it does not model rather than ignoring it, and supporting one is a change to the conformer.
- **Conforming on every open.** Cut in favour of conforming once at start and checking the stamp elsewhere.

## Stages

Each stage ships alone and leaves the product better.

1. **Stamp and refusal, on today's runner.** Add the schema stamp; refuse a database stamped by a newer Seedling, naming both; remove the hash panic; stop `DbHandle::open` from running migrations (it checks the stamp). Fixes downgrade today and does not yet fix collisions.
2. **Declared schema as a check, not yet acting.** Capture the declared schema from a database at v101, one file per table, with v89's triggers in their tables' files and `resolver_state` brought in. Build the catalogue reader, normaliser and plan. Tests assert that the ladder's result equals the declared schema, and `seedling schema plan` ships for diagnosis. The conformer exists and acts on nothing. This stage alone proves the comparison against 100 real migrations before it is trusted with a database.
3. **The conformer acts, without rebuilds.** Widen, notices, one-shots, narrow by removal, final comparison, legacy guard rows. The ladder freezes at v101 and runs only below it. A reshaping delta is refused by the tests at build time, so a contributor who needs one writes a one-shot that does the rebuild by hand, as today. Collisions end here. The four open branches (two `v101.sql`, two `v102.sql`) convert their migrations into table-file edits and one-shots when they rebase, and developer databases that ran them conform with strays faulted.
4. **Automatic rebuilds.** The reshaping class, with the autoincrement and trigger handling. Comes after the conformer has run on real hosts for a while, because it is the part that moves every row of a table.
5. **The horizon passes the ladder.** Delete the 100 migrations, v58's and v67's dependencies on crate code, and the ladder tests; set the horizon to the release that shipped stage 3. A database still below v101 is refused, naming that release. `schema_version` stays only as the legacy guard. Seedling is not yet shipped widely, so this can follow soon after stage 3.

## Where this direction is weakest

**One-shots do not compose across skipped releases.** A migration runs against exactly the schema before it. A one-shot runs against the current declared schema, so one written for release R and run by a database jumping from R minus 1 to R plus 5 meets a schema R's author never saw. If release R plus 3 removed a column the one-shot writes to, it fails. The model answers with maintained one-shots (edited or deleted in the change that breaks them, caught by the fixture set) and a horizon that prunes them, which works only if the fixture set holds a database from every release in the horizon and someone keeps it. The order between one-shots from two branches is by name only, and a dependency between them is invisible to everything but review.

**It does not remove most of the authoring.** By a rough grep, 58 of the 100 shipped migrations are purely additive and would have needed no step. The other 42 drop, rename, rebuild or move data, and each would still need a notice, a one-shot, or both. The collision problem would be gone, but much of what contributors write would look like migrations again, named instead of numbered, and with the extra rule that it must keep working against later schemas.

**The risk concentrates in new code that runs on every host at start.** A normaliser that reads one check constraint differently on one host from how it reads it in CI, or a rebuild that mishandles one table, hits every host at the same upgrade, and the reshaping class makes a cosmetic edit to a constraint into a full rewrite of a table that may hold the whole event history. On large history tables a rebuild could take minutes and double the database on disk through the write-ahead log while the daemon is not serving. Equality is a definition the team now owns: column order, type spelling, check text, all of it a decision with consequences on real databases. Today's model has none of these failure modes, because it does only what the contributor wrote.

**It solves a merge problem with a convergence engine.** The collision is an identity problem, and an identity change fixes it at a fraction of the cost. This direction is worth its price only if the team also values what comes with it: no forgotten triggers, hand edits noticed and mostly repaired, branch databases that recover on their own, and a schema a person can read in one place. If those are not wanted, the 1,500 to 2,000 lines and the fixture set are not justified by collisions alone.
