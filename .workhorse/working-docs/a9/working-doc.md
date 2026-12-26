---
status: draft
---

# A9: a new approach to the daemon's own database schema

Replace the numbered migration list with named migrations whose order lives in one small append-only file, a per-database table of what has been applied, and a schema baseline that folds the hundred shipped migrations into one.

## Concept model

Seven concepts carry the model: a **schema migration**, the **migration order** that says what runs before what, the **migrations** table each database keeps, the **schema migration run**, the **schema migration check**, the four **states** a comparison produces, and the **schema baseline** the order begins with. The **compatibility fence** is a name the model needs but not an eighth concept: it is a convention for using a migration, and the runtime knows nothing about it that it does not know about any migration.

### What it is called

"Migration" is already the repository's own word for this: `db/migrations/`, `migrate()`, a hundred files. The specs use it too, but always for something else, an app's own database migration run through a gate (GATE, GRUN, CTL, RT, RCN, PGDB) or the secret-storage move in SEC#migration. One adjective separates them, so a **schema migration** is a change to the runtime's own database.

The compounds need the adjective more than the noun does. In the specs, "run" is already a gate run (GRUN, RCN) and a backup run, and "check" is a gate's check (GATE#check); RCN#desired-state puts a gate run and an app's migration in one sentence. An operator on a host full of apps who reads "migration run failed" would reach for the commoner event. So the rule has two halves. In `db.rs`, in the directory name and in file names, the bare word stays, because the context is the runtime's own database. In spec text, log lines, journal messages, fault descriptions, CLI output and anything else an operator reads, write "schema migration", "schema migration run" and "schema migration check" in full, and the command is `seedling schema status`.

The adjective itself is borrowed. "Schema" appears 29 times in the specs and nearly every use is an app's parameter schema: "the app's schema" in PARAM, "param schema" in ACT, "the schema the current definition declares" in OPS#182. It still works as the disambiguator, for two reasons worth writing down rather than assuming. A parameter schema is never migrated anywhere in the product: a definition declares a new one and the app is reconciled to it, so "schema migration" names nothing that already exists. And the specs' sense is always possessive, an app's schema, while this one is the host's own. The Terminology entry in the root spec therefore has to carve out both words: it defines "schema migration" as a unit, and says that "schema" unqualified keeps its existing sense. `seedling schema status` is a subcommand of the daemon binary run as root on the host, where nothing about apps lives; app-facing commands are `seedling-ctl`'s.

"Backfill" is taken too, by fill-ins the running daemon performs outside any migration (`backfill_vhost_ports`, `backfill_redirect_targets`, `backfill_app_seeds`, which v83 sets a marker table for and which runs once the secret key is loaded). Those are deferred backfills, and they are deliberately not part of a migration, because they need things a migration does not have. The Rust half of a migration is its **Rust part**. "Pending" is only ever written qualified, as "pending schema migration", because `Pending` is already an instance lifecycle state and a cancellation state in the specs. The stored fingerprint of a migration's text is its **hash**, which is the specs' word for content identity (a bundle hash among 66 uses) where "digest" is reserved for OCI image digests; that the old `schema_version` table also had a `hash` column is not a reason to avoid the word, since the column goes with the table.

```
          repository (one per build)                  database (one per host)
 +-------------------------------------+       +-----------------------------+
 |  order.txt                          |       |  migrations                 |
 |    baseline                         |       |    one row per applied      |
 |    held-postgres-databases          |       |    migration: name,         |
 |    mesh-settings  ------names---+   |       |    applied_at, applied_by,  |
 +---------------------------------|---+       |    hash                     |
 |  migrations/                    v   |       +--------------^--------------+
 |    <name>.sql [+ <name>.rs]         |  open to migrate     |
 +-------------------------------------+---(daemon start)-----+
                                          open to serve     (checks, writes nothing)
                                          open through N    (test-only, a prefix)
                        states: applied / pending / late / foreign
```

### Schema migration

**Purpose and state.** One change to the daemon's own database, to its schema, its data or both, that every database receives exactly once. It is a **migration name** chosen by its author alone, one SQL file, and a **Rust part** beside it where SQL alone cannot do the work. The name is lowercase ASCII letters, digits and hyphens, starting with a letter. It carries no order and no date; a date would suggest file order is run order, and here the order file decides.

**Actions.** A contributor writes the file and appends the name to the migration order. Before merge it is mutable in every respect. After merge its name and its place are fixed, and its text may still be edited, under a house rule in AGENTS.md rather than a check: edit a merged migration only to make it succeed where it failed on real data, or to keep it compiling, and write a new migration for anything else. An edit carries a rider, because the operator failure story leans on it. The edited text must leave a database that applies it in the same state as one that applied the original, or a second migration must ship to bring the two populations level. That second migration cannot be told which population it is on except by inspecting the schema, so it is written as an inspection; the hash is not available to it and would not answer the question anyway.

The baseline is the exception to the editing rule, for the reason under "The schema baseline".

**Over time.** Draft, then merged, then released, and never removed, not even by a revert.

**Relations.** Every migration appears exactly once in the migration order, and at most once in any database's `migrations` table.

### The compatibility fence

A fence is an empty migration, added to mark every database that a release touched so that an older build refuses it, when the release changed how persisted data is read or written without changing the schema. Refusal keys on migrations rather than on a version number, so a release that changes what a column means and ships no migration is one an older build would happily run against reinterpreted data. The fence has no SQL to speak of; its whole content is its row.

The one action falls on a reviewer, and it needs a home that exists. The release pull request is not it: `release-pr.yml` opens and updates it by bot on every push to main, its body is git-cliff output and it auto-merges unless someone adds `release-hold`, so it has no human reader and no template of its own. By then it is also too late, because the change is already on main. The obligation goes in `.github/pull_request_template.md`, which is the repository's one template and reaches the author of the feature pull request, and in AGENTS.md beside the migration-editing rule, where agents meet it. Nothing in the repository can detect a change to how data is read, so there is no check to add later: the backward-compatibility guarantee is advisory and unenforced, and is written down as such.

### Migration order

**Purpose.** The one place the order lives, and the one place two branches adding a migration have to meet. Not a "manifest", which is taken by image and definition manifests, and not a "lock", which would suggest a lock.

**State.** `order.txt`, beside the migrations: a short comment header giving the resolution rule, then one migration name per line, first to last, beginning with the baseline. Order alone, no hashes. The build generates the Rust table from it, so nothing else holds an order.

**Actions.** A contributor appends a line. A contributor whose branch conflicts resolves it by the header's rule, which is phrased by content and without direction, because this repository merges in both directions (`origin/main` carries `chore: merge main into workhorse/x10` commits), rebases constantly, and cuts child cards from tracker branches that merge back into them and take main in. "The branch you are landing on" is ambiguous in exactly those cases, so the rule names the branches:

> Main's names keep their order and come first. Then any the tracker branch adds, in its order. Then your own. A name already present is not added again.

The last clause covers the stacked case, where a branch already carries a migration the base has since gained (a cherry-pick, or one branch rebased under another); a literal "mine after theirs" rule would produce a duplicate there, which the build rejects with "listed twice". The rule is mechanical, so a resolution is checkable: the resolved order equals the base order followed by the branch's new names in the branch's order, and `check-schema-order.sh` says so before the push. Run locally it takes the base to check against as an argument, defaulting to `main`, because a child card's base is its tracker and nothing in the checkout says which.

**Over time.** Append-only on main, which is what every database depends on. Releases only ever extend the order, with no exception: the fold is a one-off that happens before the file has a history (see "The schema baseline"). Releases are cut only from main, though that rests on the automation rather than on a rule: `release-pr.yml` tags on pushes to main, while `release.yml` triggers on any `v*` tag from any ref, so a hand-made tag could break it. No chained hash: every fault a hash would catch is caught more directly by the build (a missing line, an extra file, a duplicate) or by the prefix check (a reordered or renamed line), and a hash line would make the conflict unresolvable by hand.

**Reverting.** A merged migration is not removed, so a plain revert of a migration-carrying pull request is wrong twice over: the prefix check fails it, and every database that already applied the migration would hold a foreign one with no way past. The rule is to revert the code, keep the migration file and its line, and land a new migration undoing the schema change where one is needed. A migration merged but not yet released is the same case, because development databases are already past it. The prefix check's failure message carries this remedy, since that message is where a person or an unattended agent first meets the rule.

Two things the rule has to say rather than imply. Where the reverted change carried a Rust part, the revert keeps the crate code that part calls; a Rust part is never edited to keep compiling against reverted code, because that changes what it does on every database that has not yet applied it while leaving the rest on the old behaviour, which is the two-population problem the rider exists to prevent. Where it is needed, a new migration empties the Rust part instead. And a migration that destroys or lossily transforms data cannot be undone by any later migration: the repository's own history has several (v52 deletes cached proxy config, v64 deletes mappings, v75 and v84 rename stored values in place, v94 deletes rows from `params`). For that class there is no recovery at all, because the older binary is refused on a foreign migration and `seedling.db` is not backed up. The irreversible class is named for the reviewer beside the rider and the fence; A9 does not make the loss worse, but it does close the last door and should say so.

### The migrations table

**Purpose.** What one database knows about its own history: enough to decide what to apply, and enough to refuse what it cannot judge. It replaces `schema_version` and its `MAX(version)` high-water mark, under which a database holding a row for N skips every migration numbered N or below whether or not it ran.

**State.** One row per applied migration: the name (unique), when it was applied, the Seedling version that applied it, and a hash of the migration's text as the applying build carried it, SQL and Rust part source together. The hash covers the text, not the behaviour: a Rust part may call crate code for a derivation, and that code is not in the hash. There is no stored position. `applied_at` is a wall clock, and a wall clock does not order these rows: every migration of one run commits in one transaction, so their times tie, and EVT already carries a note that a host's clock can be put back, while the prototype hardware has no battery clock and can start before time sync. Insertion order comes from the row's own rowid, which is free and cannot disagree with itself; `applied_at` is for display.

**Actions and over time.** Written by the run, in the same transaction as the migration it describes, and read at every open that checks. Nothing updates or deletes a row, and no command edits one. The table grows by one row per migration and travels with the database file. An unreadable table is an error, never "nothing applied"; today's `.unwrap_or(0)` goes with it.

The hash gates nothing. It exists so the status command and the run can say "this database applied an earlier text of `mesh-settings` than this build carries", which would otherwise be unanswerable, and so a contributor who edits their own unmerged migration is told their database is stale. That is one message serving two audiences, so it is split by the one piece of evidence that separates them: the run warns only where the recorded `applied_by` equals the running version, which is the developer against their own build, and leaves everything else to the status command. Without the split the warning would fire after every fix release, on every host where the original succeeded, at every start, for the life of the database, and a warning that is always there teaches people to ignore the line the developer case depends on.

### Schema migration run

**Purpose.** Bring the database up to date at daemon start, with no operator action.

**Action.** One `IMMEDIATE` transaction, taken before anything is read, that decides and applies. The decision is exhaustive over what the database can present:

| `migrations` | other evidence | outcome |
| --- | --- | --- |
| unreadable | any | error, naming the SQLite error. Never "nothing applied" |
| present | any | the normal comparison below. A surviving `schema_version` is ignored, because a pre-A9 binary may have left an empty one |
| absent | `schema_version` present or unreadable | the transition, in the release that carries it; after it, a refusal naming the transition release to upgrade through |
| absent | no `schema_version`, no user tables | fresh: apply the baseline and then the rest of the order |
| absent | no `schema_version`, user tables present | refuse, naming the tables found. Absent is not evidence of fresh |

The last row matters because a database that lost its record but kept its schema (a table dropped by hand, a file assembled from a partial dump, the hand restore `docs/deploying.md` leaves as the only option) would otherwise take the fresh path. The baseline is produced by dump, so its statements are plain `CREATE TABLE` rather than `IF NOT EXISTS`, and re-running it over a populated schema would fail rather than record itself as applied; the refusal makes that a decision instead of an accident. That plain-`CREATE` property is load-bearing in three places, not one: here, for a pre-A9 binary meeting a converted database, and for a `migrations` table emptied by hand, which the second row sends to the normal comparison with every migration pending.

The normal comparison then runs in this order: refuse on any foreign migration, naming each one, the version that applied it and the running version; warn for each applied migration whose hash differs from this build's text and whose `applied_by` is the running version; apply every pending migration in the order's order, late ones included, each with its row; commit. The run happens at every daemon start, and on almost all of them it reads one small set and writes nothing. It is all or nothing, so a failure rolls back every migration of the run and the database is left exactly as the previous version left it.

### Schema migration check

**Purpose.** An open that serves traffic must apply nothing and must not run on a schema it does not understand.

**Action.** It has its own decision, over the same evidence, and every outcome is one a writer-free open can produce:

| `migrations` | outcome |
| --- | --- |
| unreadable | error, naming the SQLite error. Never "nothing applied" |
| absent | refusal. Never "nothing applied", and never the fresh path |
| present | the comparison, with the two outcomes below |

It ignores `schema_version` and ignores user tables, because placing a legacy database is the run's work and a check has nothing it may do about one. Writing its own table separately from the run's is deliberate: fed an absent `migrations` table and no user tables, the run's decision answers "apply the baseline", and a serving open must not be able to reach a branch whose outcome is "apply". What the run, the check and the status command share is the **comparison**, not the decision: they reach a verdict the same way and differ in what they do with it.

In a healthy daemon the check always passes, because the run has already brought the database up to date, and the two ways it can fail mean opposite things:

- **Foreign at a check** means another Seedling wrote this database under a running daemon. That is a process-wide condition, not a property of the open that happened to notice: this daemon's other connections and its in-memory state are already working against a schema that changed. It stops the daemon, with an error logged.
- **Pending or late at a check** is impossible in a healthy daemon and means the run did not happen. It is a bug in this codebase, reported as one, and the operation or gate run that noticed fails.

Neither files a fault, and nor does a failed run. AGENTS.md's rule points the other way, so the exception is deliberate and stated: the fault store is a table in the database under suspicion, migrations change it (v84 renamed a fault kind), and in all three cases the process is either exiting or failing to its own caller, so the row would be written by a build that has just said it does not understand the table and read by nobody on this host. The journal and the status command are the reporting path, and who sees it on a host nobody is looking at is an open question below.

### How a database is opened

Nothing in the model distinguishes a run from a check unless the opens do, and today they do not: `Db::open` calls `migrate()` unconditionally, `DbHandle::open` goes through it, and so does `Db::open_in_memory`, which has 485 call sites outside `db.rs`. "The first open in the process" cannot be the discriminator, because a test binary opens hundreds of databases and every one of them must apply the whole order. So the model names four entry points, and every open through `Db` takes one:

| entry point | what it does | who takes it |
| --- | --- | --- |
| open to serve | check, apply nothing | `Db::open` and `DbHandle::open` keep their names: the instance registry and observations opens (`main.rs:651`, `:656`), every per-operation open, every per-gate-run open, and every test that wants a working database without caring how it got there |
| open to migrate | run, then serve | a distinctly named constructor, reached from one place in the daemon (`main.rs:329`) and from the test constructor |
| open through a named migration | applies the order up to and including that name and nothing after | test-only. Today's `Db::open_in_memory_through` (`db.rs:817`), 16 call sites in `db/tests.rs` |
| open unchecked | neither | `seedling schema status`, which must be able to report a database the daemon refuses |

The default matters as much as the list. A contributor adding an open reaches for whichever name still looks like "open the database", so that name is the safe one: a caller that has read none of this gets a check, and the run is reached only by asking for it.

The third row is not tidiness. The rule for any new Rust part obliges a test that builds a database through the previous migration, seeds rows in the old shape, runs forward and asserts the result, and that test shape is only possible through a named open-through entry point. The 16 tests that use today's version sit below the fold and go with the migrations they test; the capability does not.

The raw `rusqlite::Connection::open` calls in `caddy/startup.rs:115`, `resolver/startup.rs:85` and `backups/config/tests.rs:566` never go near `Db`. They are unchecked in the plain sense rather than by taking an entry point, and nothing makes a new raw open take one; they are safe because they come after the run, and that is all. The metrics store is a different database with its own schema and is untouched by this card. Changing the shape of every open is the second largest piece of the work after the baseline itself, and it is work in `db.rs` and at the call sites, not in the migration files. What stays true is the narrower claim: a contributor *adding a migration* writes one SQL file and one line.

### Migration states

Four states a comparison produces, never stored.

| state | meaning | what happens |
| --- | --- | --- |
| applied | in the order and in the table | nothing |
| pending | in the order, not in the table, after every applied one | applied by the run |
| late | in the order, not in the table, before one already applied | applied by the run and logged; operator-facing text says "applied out of order" |
| foreign | in the table, not in the order | the start is refused |

**Foreign** is the sharper form of the settled rollback answer. The daemon refuses to start, naming the migration, the version that applied it and the running version, and there is no command, flag or debug-build exception that gets past it. A flag shipped in every release binary would be used on production the first time a rollback was refused, which restores today's behaviour of running on an unknown schema. The message names both remedies, a rebase and installing the newer version, without choosing between them: `version::running()` is `CARGO_PKG_VERSION` alone, and main between a merge and its release pull request carries the previous release's version, so a recorded version can be older, newer or equal and still name a branch build either way. Choosing a remedy would need something in `applied_by` that identifies a build, which is a separate piece of work.

**Late** can only arise on a database that ran a build off main's line, so it means a branch build, and those are development and prototype databases. It is not bookkeeping. Ana's database applies Ben's migration *after* hers while every other database in the world applies it before, and where the two touch the same table (a rebuild that must recreate triggers, the commonest interaction there is) the resulting schema is not the same. `cargo test` covers the ordered run on a fresh database and says nothing about the order Ana's own database used, so the one database a developer tests by hand is the one the model guarantees nothing about. The remedy is stated rather than implied: a database holding an out-of-order migration is a development database to reset when its branch lands. Refusing instead would fire at every rebase and ask the developer to judge independence with no tool, which turns into a command run by rote.

### The schema baseline

**Purpose and state.** One migration standing for the hundred shipped ones, so a fresh database does not replay history nobody runs any more. It is the first name in the order and otherwise a migration like any other, and it declares nothing and supersedes nothing that the build or the runtime reads: the hundred have no names, the databases that ran them hold no rows naming them, and after the removal release nothing in the repository refers to them at all.

**The fold is a one-off, not a mechanism.** An earlier draft had a baseline declare the migrations it supersedes, a `superseded` state, and a build check keeping superseded names out of the order, on the claim that a later fold would work the same way with no flag day. That is cut. The general rule broke append-only, because a baseline must remove the lines it folds and the prefix check cannot tell a fold from a removal. It was not transitive across generations: a second baseline leaves the first generation's rows named by nothing in the order, so every long-lived database holds fifty foreign migrations and is refused. And it would refuse a host two releases behind, whose superseded set is only partly applied, after dpkg had already replaced the binary. A second fold, when the order is long enough to want one, is a card of its own, designed against the real databases that will exist by then rather than against imagined ones.

**How it is built.** By migrating an empty database through the hundred and dumping it, never by hand. Hand-writing 96 tables, 81 change-tracking triggers and 30 indexes from a hundred files would be the highest-risk act in the card. The result is on the order of 200 statements and well over a thousand lines, which is the switchover's main review risk, and the dump method plus the gate below are the answer to it rather than review attention.

Two mechanical hazards in the production method. The run sets `PRAGMA foreign_keys=ON` and SQLite ignores that pragma inside a transaction, so the baseline executes with foreign keys enforced, while a dump's standard preamble turns them off precisely because its statement order need not satisfy constraints; the baseline has to be ordered so it loads with them on. And the dump carries every row present after the hundred, however it got there, not only the rows the seven `INSERT INTO` migrations wrote: `backup_config_state.change_seq` is incremented by every configuration write the later migrations perform, so the dump embeds whatever counter the dumping run reached. Classification is over the dump's row set, each row kept as seed data or removed as one-time backfill, not over seven statements.

**How it is checked.** Structure is not the bar. v89 is the case that proves it: it creates `backup_config_state`, inserts its singleton row, and then creates 81 change-tracking triggers that all run `UPDATE backup_config_state SET change_seq = change_seq + 1`. A baseline reproducing every table, index and trigger but omitting that row would leave every trigger updating nothing, and BKP's configuration-change detection would never fire again on a fresh install, silently.

So the transition release carries a gate: a test building one database from the baseline and another through the hundred migrations, comparing normalised `sqlite_master` as a set (type, name, normalised SQL) and the contents of every table holding at least one row in **either** database, with singleton rows and seed rows named explicitly as included and v89's `backup_config_state` row as the worked case. A table empty on one side and not the other is a failure, not a skip. Enumerating from one side only, which is the natural reading and the natural implementation when the baseline is the thing under test, is exactly how the v89 row escapes the gate written for it. The weight is all on this half: SQLite stores each object's original text in `sqlite_master` and a dump reproduces it verbatim, so replaying a dump reproduces `sqlite_master` by construction and the structural comparison can only catch hand-edits made to the dump afterwards. The row comparison is the only thing guarding the seeded-data class.

**What protects it afterwards.** The gate is real for one release rather than synthetic, because both systems ship in the transition release and CI runs it on the tree that merges. It is also what keeps the baseline in step while the card is in flight: if a legacy migration merges to main during it, the rebase brings the file in, the ladder-built database gains a change the baseline does not have, and the gate fails in CI. That is a check, not a step with an owner. Once the removal release deletes the hundred, the gate goes with them and nothing special protects the baseline: it is covered by the ordinary tests and the ordinary review that any migration gets, plus every test that builds a fresh database, which is most of them. That is the honest answer and it is written down as the answer. One rule compensates for it: a baseline is never edited after it merges, and the editing rider does not apply to it, in the direction that matters: every database that came through the transition had the baseline **recorded** rather than applied, so an edit would reach fresh installs only and the two populations could never be brought level. A defect found in the baseline is fixed by a new migration that applies everywhere.

### The switchover: two releases

**The transition release carries both systems.** A database holding `schema_version` is brought to the end of the legacy set by the legacy runner, exactly as it works today, its hash check included. That check is not new enforcement; it is the existing enforcement living out its last release, and it is what establishes the database's identity. A database it panics on, which is what the four colliding branch databases would do, is reset, and that is the honest answer the model previously tried to reproduce with a frozen list of released hashes.

The database is then at exactly the legacy set, because the legacy runner has just taken it there. The transition records the baseline's row in the `migrations` table and drops `schema_version`. There is no frozen hash list, no completeness check and no fold point derived from main or from a release tag: nothing has to place the database, because the legacy runner has just placed it. The baseline's row carries the transition's own time and version and the hash of the baseline text this build carries, and the status command marks it as recorded by the transition rather than applied, because that is what happened.

The new runner then applies any new-style migrations in the order. All of it, legacy runner included, is one transaction, so a failure leaves the database exactly as the previous version left it.

A fresh database in this release takes the new path: the baseline, then the new-style migrations. Both paths exist in this one release, which is what makes the comparison gate real rather than synthetic, and the gate is the shape of that claim in CI.

**The removal release deletes the legacy runner, the hundred files, their hash check and the transition.** From then on a database that never passed through the transition release has a `schema_version` table and no `migrations` table, and is refused, naming the transition release to upgrade through.

That is a one-hop flag day, and it is the one place the card's "no manual step at upgrade" has a stated exception: a host that skips the transition release has to install it, start once, and then upgrade. It is bounded in a way nothing else in the model is, because it expires. Once every host has started once on the transition release the refusal is unreachable, and how long to leave between the two releases is a judgement for whoever cuts the removal, with that as the bar.

## Stories

### A contributor adds a schema change

Ana needs a `mesh_settings` table on her branch.

```
Ana                                    repository                     her dev VM
 |- writes migrations/mesh-settings.sql >|                               |
 |  (leading comment on why, -- spec:)   |                               |
 |- appends the name to order.txt ------>|                               |
 |- cargo build ------------------------>| reads the order, finds the    |
 |                                       | file, generates the table     |
 |- cargo test ------------------------->| fresh database: baseline,     |
 |                                       | then every migration          |
 |- just watch-run --------------------------------------------------->  |
 |                                       |   run: mesh-settings applied
```

Done is one new SQL file, one new line in the order, and her development database holding `mesh-settings` after the baseline with her build's version against it. A name already taken fails the build with "migration mesh-settings is listed twice", or, if another branch chose the same name with different text, appears as a git add/add conflict on the file itself.

### A contributor edits her own unmerged migration

The commonest edit to a migration is to one that has not merged, by its author, against a development database that already ran the earlier text. Today the hash panic is what tells her the database is stale, and that panic goes with this card.

```
Ana: edits mesh-settings.sql, adds a column; just watch-run
daemon: run
  warn: schema migration mesh-settings was applied from an earlier text
        than this build carries, by this version. Reset this database.
  (nothing is re-applied, nothing is gated)
```

Done is an author who knows within one restart why her new column is missing, rather than debugging a phantom. The warning gates nothing, so it is not the text check the card dropped, and it does not fire on production hosts after a fix release, because their `applied_by` is an older version. `docs/dev-vm.md` carries the same sentence.

### Two contributors' branches meet, end to end

Ana's branch `l11` adds `mesh-settings`; Ben's branch `r9` adds `held-postgres-databases`. Both started from main with `baseline` as the only line.

1. Each writes their migration. Ben's merges first, and main's order ends `baseline`, `held-postgres-databases`.
2. GitHub marks Ana's PR as conflicting. Only the order file conflicts; the two SQL files have different paths and merge cleanly.
3. Ana rebases. If she builds before resolving, the build fails with "order.txt holds conflict markers; main's names first, then the tracker's, then yours", because a marker line is not a valid name.
4. She resolves by content, leaving `baseline`, `held-postgres-databases`, `mesh-settings`, and confirms it by running the prefix check locally against her base.
5. `cargo test` runs the baseline and both migrations on a fresh database in the merged order. If her migration had depended on something Ben's changed, a rebuilt table, a renamed column, a configuration table needing its change-tracking triggers, it fails here, before any host sees the pair. This, not the edit, is what the conflict buys.
6. She restarts her daemon. `held-postgres-databases` sits before an applied migration, so it is late: applied, logged, and her database now holds an order no other database has. She resets it when her branch lands.
7. The merge queue takes one migration-carrying pull request at a time. Two entering together both append to the end of the same file, git cannot merge that, and the group is rejected; whoever is ejected rebases and re-queues.
8. The next release carries both, and a host on the previous release applies both pending migrations in one transaction.

Done is one merged order whose old lines are untouched and a passing prefix check. One silent skip survives and the claim is softened to say so: if Ana and Ben had picked the same name for different changes, the second to rebase renames their file, but their development database still holds a row under the name that is now main's migration, which will never run there. The hash warning is the only signal, and in that case it means reset.

### A reviewer reads a migration-carrying pull request

In a diff an added `.sql` file and an edited one look alike, and the order file diff does not tell them apart. The prefix check already reads the base order, so it also reports, without gating, which migrations the branch adds and which already-listed ones it modifies. The report has to reach a reader: the reviewers here are a person skimming a diff and Review Hero, and neither opens a CI job log, so it is posted as a pull request comment. A reviewer who sees "modifies: mesh-settings (already on main)" knows to ask for the rider: the same end state for both populations, or a second migration.

### A development database and its branch disagree

Both directions end in a refusal.

```
(a) main's migrations, then a branch cut a fortnight ago   <- the common one
    daemon: fatal: this database holds schema migrations mesh-settings and
            held-postgres-databases, applied by Seedling 0.41.0, which this
            build (also 0.41.0) does not have. Rebase this branch onto main,
            or install the build that applied them, or reset this database.
(b) a branch's migration, then main: the same refusal and remedies, plus the
    option of waiting for l11 to merge.
```

Resetting means discarding the database, and that is dearer than it sounds: `/opt/seedling` holds the registered apps and the reconciler's whole view of workloads whose containers keep running, so a reset leaves them orphaned. The secret key files sit beside the database in the same directory, so the recipe discards the database and leaves the key rather than clearing the directory. Because this is the commonest refusal and the no-override call makes it unavoidable, the recipe has a second half that removes most of its cost: set the database aside under a label before switching branches and put it back after, which is a file move either way. Neither half is a forbidden command, because nothing declares a database to be in a state it is not in. Done is a contributor told exactly which migrations and what to do, with no database running on a schema its build does not know.

### An operator upgrades the package

```
apt upgrade -> dpkg unpacks the new binary
  -> postinst: systemctl try-restart seedling.service
       (nothing for an inactive unit; recovery on a failed host comes from
        Restart=always re-execing the replaced binary on the next cycle)
       -> old daemon stops (workloads keep running)
       -> new daemon: schema migration run; no foreign migration, pending
          applied in order, one transaction
       -> rest of start-up (secret key, registry, reconciler, OI)
```

Done is an operator who sees nothing beyond the usual restart and types no command, with one journal line per applied migration and one for the run. A host several releases behind applies every intervening migration in the same run, and on the transition release it runs the legacy set, the transition and the new-style migrations in that one transaction.

### An operator whose daemon will not start because a migration failed

A release brings `mesh-settings`, whose Rust part trips a uniqueness constraint on data a few hosts hold.

```
daemon: schema migration run
  held-postgres-databases ok; mesh-settings fails
  transaction rolls back: the database is exactly as 0.41.0 left it
  fatal: schema migration mesh-settings failed: UNIQUE constraint failed ...
         No migration of this run was kept.
         Run: sudo seedling schema status --data-dir /opt/seedling
systemd: Restart=always, with a growing delay to a cap; same failure each time
workloads: keep running; the OI and web interface do not answer

operator, either:
  (a) install the version this host was on  -> no foreign migration, starts
  (b) wait for the fix release, where the migration is edited to cope
                                             -> restart applies both, starts
```

Done is an operator who never edits the database. Either route restores service without SQL, because the run was all or nothing and the fix is an edit to the failing migration, which today's tamper check forbids. Route (b) leaves the hosts where the original succeeded holding the original's hash for the life of the database, which nothing warns about because `applied_by` is not the running version.

Two things the story needs that the repository does not have yet, both for `docs/deploying.md`. Route (a) says "the version this host was on", which is not necessarily the previous release and is not recoverable from the database either, since `applied_by` on the last row is the last version that applied a migration rather than the last that ran. And `docs/deploying.md` documents `sudo apt-get install seedling` and nothing else: no pinning recipe, no statement of how long the APT repository keeps old versions, no mention of downgrade. Four separate remedies in this model are "install a particular older version", so the operation is named once, with a recipe, and with what it depends on.

### An operator rolls back to an older Seedling

```
host ran 0.42.0, which applied two migrations; operator installs 0.41.0
 0.41.0 run: both are foreign. fatal: this database was written by Seedling
   0.42.0, which applied schema migrations mesh-settings and
   held-postgres-databases that this build (0.41.0) does not have.
 operator: install 0.42.0 -> starts
```

A rollback across a release that added no migration starts, because the refusal is keyed on migrations and not on a version high-water mark. With several releases a day, most carrying none, a version-keyed refusal would block nearly every rollback and would refuse a developer switching to a branch cut before a version bump. A release that changes the shape of data in existing columns without a schema change ships a compatibility fence, so an older build sees a foreign migration and refuses.

What the story has to say rather than stop at the happy ending: nobody rolls back for no reason, and if 0.42.0 is broken for a reason unrelated to its migrations, there is no way back at all. Every release carrying a migration is one-way, releases are cut automatically on merge, and nothing tells an operator before `apt upgrade` which ones those are. The cheap answer is a marker in the release notes, which git-cliff can derive from a change to the order file, and a line in `docs/deploying.md` saying what the operator's options are while waiting for a fix.

### A migration has to be taken back

Ben's `held-postgres-databases` turns out to be wrong a day after it merges.

```
Ben: jj revert of the whole change
CI: check-schema-order.sh fails: main's order is not a prefix of this
    branch's, held-postgres-databases was removed. A merged schema migration
    is never removed. Revert the code, keep the migration and its line, and
    add a new migration undoing the schema change if one is needed.
Ben: restores the file and the line, adds drop-held-postgres-databases
```

Done is a revert that lands without breaking any database that already applied the original, including every development database pulled that day. The same holds for a migration merged but not yet released, because development databases are already past it.

## Hard cases

- **Fresh database.** No `migrations` table, no `schema_version`, no user tables. The run applies the baseline and then every migration after it, and commits. The baseline is a thousand lines of dumped schema rather than a hundred files replayed.
- **A database part way through.** On the transition release there is no such legacy database: the legacy runner finishes the hundred first, so the transition only ever sees a database at the end of the set. After the removal release, a database that never came through the transition is refused by name. A database holding some prefix of the *named* order applies the rest and ends with the same history as a fresh one, because releases only ever extend the order.
- **Failure part way through a run.** One transaction for the whole run, so nothing survives a failure and installing the version the host was on restores service. Per-migration commits are declined: they make the error no more precise (the run already names the failing migration) and leave a part-upgraded database neither version can run. A deterministic failure repeats on every restart; the back-off is systemd's restart delay, growing to a cap, and the exit path is the journal line.
- **A table rebuild inside one transaction.** `PRAGMA foreign_keys=ON` is set before the run and SQLite ignores the pragma inside a transaction, so a migration cannot turn foreign keys off for the standard rebuild recipe. A `DROP TABLE` on a referenced table therefore performs an implicit delete that fires `ON DELETE CASCADE` and `SET NULL` on its children; the repository has nine cascading references and `v61.sql` already carries a comment on saving and restoring ids around exactly this. It is a rule for the next migration author, and it is a second cost of declining per-migration transactions, which is where the foreign-keys-off recipe would otherwise have fitted.
- **A long run.** The apps keep running, and that is the only promise that holds. For the length of the run the reconciler, scheduled actions, gate runs, metrics collection, Canopy reporting and the metadata endpoint are all absent, the whole run repeats on every restart attempt, and the status command cannot see inside the open transaction, so there is no progress to show. The expectation is therefore stated: a schema migration completes in seconds, and work that cannot belongs in a deferred backfill after start-up, as v83 and `backfill_app_seeds` already do. Which of the daemon's own duties lose work rather than stall over a multi-minute absence is worth one check. The transition release's run is the longest in the model, since it is the whole hundred plus the baseline's row.
- **Several opens at once.** Only the open to migrate runs; the rest check or do neither. The run takes the write lock before reading, so two daemons started together serialise: the second either waits and finds nothing pending, or its five-second busy timeout expires during a long run and it exits for systemd to retry. Two daemons sharing a data directory is still unguarded in general, which is outside this card.
- **A database copied in from another host.** Treated by its own `migrations` table alone; the model has no notion of which host a database belongs to. From an older release it upgrades as on its home host. From a newer release, or from a host that ran a branch build, it holds foreign migrations and is refused by name.
- **A pre-A9 binary meeting a converted database.** It looks for `schema_version`, finds nothing, creates it empty outside any transaction, reads `MAX(version)` as 0 and replays from `v02` inside its single transaction. `v02` opens by dropping `world_observations` and `autonomous_operations`, and most of what follows until `v07`'s `ALTER TABLE ... ADD COLUMN` is `IF NOT EXISTS`, so several migrations' worth of DML runs before anything fails. What saves the database is the enclosing transaction, not the position of the first failure. That is safe but accidental, and not worth designing around, because a pre-A9 binary predates the only release that could put a database into this state. The empty `schema_version` it leaves behind is ignored, because the run only looks at the old table when there is no `migrations` table.
- **A human-edited database.** Not detected. The `migrations` table is believed, so a hand-added table is invisible, a deleted row shows up as a migration failing on an object that already exists (saved by the same enclosing transaction), and an added row naming a migration that is in the order skips that migration forever, which is the high-water mark's silent skip surviving in per-name form. Stated plainly rather than left implied; detecting hand edits is a different piece of work with its own cost.
- **Rust-backed migrations.** v14 and v20 used only uuid, jiff and sha2. v58 and v67 called current crate code (`Bundle` and `leaf_facts`), so their result on an old database depends on the build running them; the transition release still carries all four and that hazard is unchanged for one more release, and the removal release ends it. All four leave the build with the hundred SQL files, and no shipping build calls into crate code from a migration again. Their files are deleted rather than kept beside the baseline, since a file nothing runs is a file nothing tests; git history holds them. For any new Rust part the rule is written down: write rows with the migration's own SQL, against the schema as of its place, and call crate code only for derivations the running binary must agree with. The obligation that goes with it is a test that builds a database through the previous migration, seeds rows in the old shape, runs forward and asserts the result, which is what the open-through entry point exists for. Work that needs the secret key, a network or a long scan is not a Rust part at all; it is a deferred backfill, which is why that word is kept free.
- **A migration that rebuilds a table carrying triggers.** The commonest way two migrations interact. v67 said a migration rebuilding `tls_certificates` must recreate its trigger, and v89 put 81 change-tracking triggers on the configuration tables for BKP. The baseline carries all of them, and a later migration that adds or rebuilds a configuration table has to add or recreate them. The existing test listing every such table is what catches it after a merge, on the branch that rebased last.
- **A migration backported to a release line.** Open; see the open questions.

## Where it lives

### Repository

```
crates/core/src/runtime/db/migrations/
  order.txt                  header comment, then one name per line
  baseline.sql               the dumped schema
  mesh-settings.sql          a new migration
crates/core/src/runtime/db/legacy-migrations/
  v02.sql .. v101.sql        the hundred, transition release only
crates/core/src/build.rs       reads the order and the directory, checks both,
                               generates the migration table
crates/core/src/runtime/db.rs  the run, the check, the comparison, the opens
etc/ci/check-schema-order.sh   the prefix check and the added/modified report
```

The hundred move to their own directory for the transition release so the new directory's "every file is listed" check means what it says, and that directory is deleted whole in the removal release. The `SQL_V*` constants, the hand-written `MIGRATIONS` array and the `mod migrations { pub mod v14; ... }` declarations go with it, along with the `verify_migrations` hash check and the discarded `ALTER TABLE schema_version ADD COLUMN hash` that supports it. The `// spec:` citations on them move into the baseline and the migration files as `-- spec:` comments. `check-spec-citations.sh` learns to read those, which takes two changes rather than one: `.sql` joins its file list, and its second pass anchors on `^\s*//`, so the comment-marker pattern has to learn `--` too. `check-insert-or-replace.sh` keeps its existing path exemption unchanged. Tests name migrations and stop asserting a literal count. The build checks that the order parses, that every name is valid and unique, that every listed name has exactly one SQL file, that every file in the new directory other than `order.txt` is listed, and that each Rust part has its SQL partner.

The order is a separate file rather than the `MIGRATIONS` array because each array entry is five lines of near-identical Rust that git aligns poorly, it sits in a file of over a thousand lines that other work edits, and a prefix check would have to parse Rust. Keeping the array beside a separate order file would create two lists that can disagree.

### Commands

`seedling schema status`, a subcommand of the daemon binary run as root with `--data-dir`. This is the daemon binary's first subcommand, and every operator document teaches `seedling-ctl`, so the documents say why this one is different: it is for the times the daemon is not running, which is when `ctl` has nothing to talk to. The fatal line prints the whole command, data directory included, for the same reason. The data directory default is `.`, which would have an unchecked open create an empty `seedling.db` and report a fresh database at the worst possible moment, so status fails on a missing database and never creates one. It opens unchecked and renders the one comparison's verdict without applying it, rather than reimplementing the comparison. It writes nothing to the schema or to the `migrations` table, which is the promise that makes it safe beside a running daemon; it is not opened read-only in SQLite's sense, because a WAL database with no live connection needs its shared-memory file created, which as root it can do.

It prints the running version, the applied count, the last applied migration with its version, the pending, late and foreign migrations, and those whose text differs from this build's. It also prints what each refusal in the two decision tables would say, because those are the states it exists for: a database with user tables and no record, naming the tables; a baseline recorded by the transition, shown as recorded rather than applied with no claim about when its schema was built; and, in the transition release, a legacy database, with the versions found in `schema_version` and the last of them, which is the single most likely refusal of the release that introduces the command.

Nothing goes in the Operator Interface or the web interface, and nothing in `seedling-ctl` either, for its own reason rather than by appeal to the CLI rule: `ctl` needs a running daemon, a running daemon has applied its build's whole order by construction, and `/server/status`'s version already identifies its schema. The states worth seeing exist only while the daemon is not running. No command applies, skips, forgets, relabels or edits a row. Each would be a way to declare a database to be in a state it is not in.

### CI

One shell script comparing the order file against its base: a prefix check, run on pull requests, in the merge queue and on pushes to main, plus the added/modified report posted as a pull request comment. It is a shell script rather than a Rust test because it needs git history, and it takes its base as an argument so a child card can check against its tracker. Its failure message names the revert remedy and the conflict-resolution rule, because that message is where the rule is met. The append-only property rests on it, so a push to main that bypasses CI could reorder or rename lines; hosts that already ran the affected migrations would then refuse loudly rather than diverge.

### Specs

A spec of its own for the daemon's database schema, linked from INFRA#database, so the terms have a home: the migration order; that the runtime applies a build's missing migrations at start, in order, before serving, all or nothing; the refusal on a foreign migration and what it names; that a late migration is applied and recorded; that an unreadable record of applied migrations is an error; that an open that serves applies nothing and refuses what it cannot place; the compatibility fence, as a migration carrying no schema change whose purpose is that an older build refuses the database; the status command. The file names, the build script, the column names and the transaction mode stay out of spec text.

Two recastings go with it. "Each release's order begins with the previous release's whole order" is a property of how this repository merges and tags, which nothing in the product can check, so the spec states what the runtime requires of a build instead: a build's order extends the order of every build a database may have run. And the transition and the removal release are two releases' narration, so they go in `docs/` as a note with an expiry rather than into spec text. "Schema migration" appears in the new spec, INFRA and DEB, so by the house rule it is a cross-spec term and belongs in the root spec's Terminology, with the commoner sense, an app's own migration run through a gate, defined beside it, and with "schema" alone left to its existing parameter-schema meaning.

DEB#upgrade gains a note that an upgrade needs no operator action for the database, that a failed run leaves it usable by the earlier version, that the apps keep running throughout, and that the removal release requires a host to have passed through the transition release. Outside the specs, AGENTS.md's "NEVER edit or delete an existing migration block" rule is replaced by the editing rule with its rider, the never-remove rule, the irreversible class and the compatibility fence; `check-schema-order.sh` joins the list of checks to run; `.github/pull_request_template.md` gains the fence item; and `docs/deploying.md` and `docs/dev-vm.md` gain the refusals, the stale-text warning, the set-aside and reset recipes, the install-an-older-version recipe and the failure stories.

## Declined and cut

- **Direction A, dated identity with a release fence**, whose stamp fuses identity with order and then needs the fence to make the fusion safe, and whose fence assumes rare releases. And **direction C, reconciled schema**, which would put 1,500 to 2,000 lines of owned schema-diff and table-rebuild code on every host's start-up path, with a fixture database per release, to fix a problem that is about identity, and which asks an operator to clear a blocking stray from a production database by hand.
- **An allowance, a carried state and a rename command.** The allowance was one concept doing two jobs, applying a late migration and tolerating an unknown one, and each job has a better answer: apply late ones, and never tolerate a foreign one. With both, carried has nothing to name and rename has nothing to relabel.
- **General legacy conversion**, with its permanent frozen table of released hashes, and with it the one-release frozen list, the completeness check over it and the fold point derived from main or from a release tag. The transition leaves one release's worth of code and no artefact; see the trade-off.
- **A general baseline mechanism**: the supersede declaration, the `superseded` state, the build check that superseded names are absent from the order, and the claim that a later fold needs no flag day.
- **Keeping the hundred files beside the baseline indefinitely** so an old database could still walk forward. They live for one release and then go; the refusal is cheaper and more honest than keeping untested code alive.
- **Any check that a migration's text is unchanged.** The house rule plus its rider is the proportionate answer, and the hash stays as information.
- **A `.gitattributes` union merge driver on the order file.** It would remove the conflict entirely, and with it the forced rebase that is the only thing testing the combined order before merge.
- **A chained hash in the order file**, dates or numbers in names, and a stored position column: the rowid already orders insertions.
- **A flag, command or debug-build exception past a foreign migration**, reverse migrations, per-migration transactions, a persisted log of failed attempts, and anything in the OI, the web interface or `seedling-ctl`.
- **A fault filed at a failed run or a failed check.** The fault store is in the database under suspicion.
- **Adopting a crate.** None surveyed combines named identity, a file-held order and a Rust part with a live connection.
- **The resolver's self-created `resolver_state` table**, and a lock against two daemons on one data directory. Both worth cards, neither this one.

## Stages

1. **The transition release.** Write the baseline by dump with the comparison gate beside it; move the hundred and their runner into `legacy-migrations/` untouched, hash check included; add `order.txt` with the baseline as its first line, the `migrations` table, the generated migration table and its build checks, the comparison with the foreign refusal and the late policy, the run's and the check's decisions, the transition itself, and the four entry points across every database open; `seedling schema status`; the unit's growing restart delay; tests by name; the prefix check and its pull request comment; the spec, AGENTS.md, the pull request template and the docs. The in-flight branches move to names and reset their databases.

   The status command and the back-off are in this stage rather than after it, because this is the stage that brings the refusals and the all-or-nothing run, and a host meeting a failing run with neither has a journal line and a five-second retry loop, which is the shape `docs/failure-modes.md` §5 warns about. The delay must not bring a start limit with it: a unit that reaches `failed` stops retrying, which is the terminal give-up state the same rule forbids. The cap is stated in the unit. Two things it does not reach: standalone-tarball operators run their own unit (`docs/deploying.md`) and keep whatever restart policy they wrote, and a unit already sitting in its restart delay may not act on `try-restart`, which is untested and worth one check before the docs promise that a fix release restores service by itself. The delay also applies to every cause of a daemon exit, so it lengthens recovery from a transient crash while the reconciler is absent, which is the price of it. `seedling.service` is `Type=simple` with no `TimeoutStartSec`, so a long run cannot be killed mid-flight today, and nothing here adds one.

2. **The removal release.** Delete `legacy-migrations/`, the legacy runner, `verify_migrations` and its panic, the transition and the comparison gate. Add the refusal that names the transition release. Nothing else changes, and no database that started once on the transition release notices.

Between the two, the fold is kept honest by the gate rather than by a person: a legacy migration merging to main during the card makes the ladder-built database diverge from the baseline-built one and CI fails. Once the transition release is cut, `legacy-migrations/` is frozen and every schema change is a new-style migration.

## Glossary

| term | means |
| --- | --- |
| schema migration | one change to the daemon's own database; "migration" alone only in `db.rs` and file names |
| migration name | its identity, chosen by its author, carrying no order |
| migration order | `order.txt`, holding every name in the order every database applies them |
| migrations | the table in which a database records what it has applied |
| schema migration run | what an open to migrate does: applies what is missing, in one transaction |
| schema migration check | what an open to serve does: compares and writes nothing |
| pending schema migration | in the order, not yet applied here |
| late | applied out of order: a pending migration that belongs before one already applied |
| foreign | in the table and not in this build's order; the start is refused |
| Rust part | the Rust half of a migration, run inside the migration's transaction |
| deferred backfill | a fill-in the running daemon performs after start-up, outside any migration |
| schema baseline | the first migration in the order, holding the dumped end state of the hundred |
| the transition | what the transition release does once, to a database the legacy runner has finished with: record the baseline's row, drop `schema_version` |
| compatibility fence | an empty migration marking a release that changed how data is read or written |

## Open questions

- [ ] **A migration backported to a release line.** Left open by every direction, and not a live case while Seedling ships from main only. Under the late policy it would be applied and recorded out of order on a production host, which is a weaker promise than the model makes elsewhere.
- [ ] **How a host that will not start is noticed by anyone not already looking at it.** The journal and the offline status command need someone on the host, and no fault is filed by design. Canopy noticing silence is a behaviour of another system and the only spec text near it runs the other way; the alerting daemon these hosts already run is the likelier answer. One of the two has to be established before the failure story is complete.

Closed in round 1: what a failed check does to the operation or gate run. Foreign at a check stops the daemon, because the condition is process-wide; pending at a check is a bug in this codebase, reported as one, and fails the operation that noticed.

## Trade-offs

- **The switchover is two releases, with both systems shipping together.** Settled by the person: ship both the old and the new systems for a release, everything updates, which runs all the old-style migrations and then transitions and runs the new ones, then remove the old system. The legacy runner, hash check included, establishes each database's identity one last time, which is what it has always done, and a database it panics on is reset. That deletes the frozen hash list, the completeness check, the fold point derived from main or a release tag, the pre-hash-tracking refusal and the stage step that regenerated two artefacts in step. It also makes the comparison gate real, because both paths exist in one release and CI builds a database each way. The price is one flag day at the removal release, bounded and stated.
- **The fold is a one-off, not a mechanism.** Settled by the person. The general rule was drafted and it broke append-only, was not transitive across generations, and would have refused a host two releases behind after dpkg had already replaced its binary. A second fold is a card of its own, designed against real databases.
- **The baseline is taken at the switchover, not deferred.** Settled by the person. It removes general legacy conversion, the permanent hash table, the invented-name question, the reserved `v`-prefix rule and v58's and v67's dependence on current crate code, one release later.
- **The baseline is dumped and gated, not written and reviewed.** v89's singleton row backs 81 triggers, so structural equality is not the bar; a thousand-line hand-written file reviewed by eye is the highest-risk act available. The gate compares rows in both directions, and after the removal release the baseline has no protection beyond the ordinary tests and review, which is said rather than dressed up.
- **Absent is not evidence of fresh**, so a database with tables but no record is refused rather than baselined, because `IF NOT EXISTS` would otherwise make the mistake silent. And **the run and the check decide separately, sharing only the comparison**, because a single decision function with "apply the baseline" among its outcomes would be reachable from a serving open.
- **Direction B's frame, with changes from direction A.** Settled by the person. The trade was B's git conflict on every concurrent pair against A's release fence. A's case rests on the fence being rare, and the repository tagged 21 releases in December 2026. At that cadence a release ships shortly after almost every migration merges, so the fence fires on an open branch roughly every second time, and it costs more per event: it is found by a check rather than by the pull request, and the fix changes the migration's identity, so every database that ran it holds a foreign one. B's conflict is not a new cost either, since the `MIGRATIONS` array and the literal `MAX(version)` assertions conflict today; what B removes is the damage the resolution does.
- **Refusal keys on the schema, not on a version number.** Settled by the person. It refuses exactly when the schema differs, and still names both versions. The compatibility fence covers a release that changes data shapes without a schema change, and nothing can check that a fence was added, so that guarantee is advisory and is written down as such.
- **The vocabulary is "schema migration", not a coined noun, and the compounds are always written in full.** My call. The bare word is the repository's own and the specs' uses are all about apps, but "migration run" and "migration check" are the specs' gate vocabulary, and those are the strings an operator meets. "Schema" is borrowed from the specs' parameter schema, which survives the borrowing because a parameter schema is never migrated and is always an app's.
- **The Rust half is a "Rust part", not a "backfill"**, because the repository already uses "backfill" for what the daemon does after start-up, which is precisely not part of a migration.
- **Seedling keeps its own runner.** Settled by the person. sqlx cannot run a Rust part, refinery keys on integers and refuses out-of-order migrations by default, and rusqlite_migration's identity is a position. What is left to own is a comparison, one transaction and a build script.
- **The daemon refuses to start on a newer database**, and there is no override. Settled by the person. The cost is one reset where a contributor carries a branch migration onto main; a flag in every release binary would be used on production the first time a rollback was refused.
- **A late migration is applied, not refused.** My call. A refusal would fire at every rebase, and the affected databases are only branch builds. What it leaves behind is untested divergence on the one database a developer tests by hand, so the remedy is stated: reset it when the branch lands. If branch builds start running on test hosts holding data someone wants, this is the call to revisit.
- **A merged migration is never removed, and a bad one is fixed forward.** The revert is the ordinary response to a bad merge and this model forbids it, so the rule, the story and the check's failure message all say what to do instead. Fix-forward has no answer for a migration that destroys data, and that is named rather than left to be discovered.
- **The hash informs and never gates, and its warning is scoped to one audience.** It fires only where the recorded version is the running one, which is the developer editing their own unmerged migration. The alternative, warning everywhere, means a permanent line on every host after every fix release, which trains people to ignore it.
- **No fault is filed anywhere in this model.** The fault store lives in the database that is refused, failed or rewritten, and in all three cases the process is exiting or failing to its caller. The AGENTS.md rule points the other way, so the exception is deliberate and the reporting gap goes to the open questions instead of being papered over with a row nobody reads.
- **Order held in a file, not derived.** Two branches adding a migration always conflict, even across unrelated tables, and a migration-carrying pull request is effectively alone at the head of the merge queue. What it buys is a single agreed order with stable identities, no coupling to releases, and the forced rebase that tests the combined order before merge.
