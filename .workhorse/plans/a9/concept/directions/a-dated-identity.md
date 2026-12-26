# Direction A: dated identity with an applied set

Concept model for A9. One of three independent directions; this one takes a schema step's identity to be a stamp written by its author without asking anyone, and the database's record to be the set of stamps it has applied.

In short: each change to the daemon's database is a **schema step** named by a **stamp**, the UTC second its author created it. Every database keeps a **schema ledger** with one row per step it has applied, in the order it applied them. At startup the **schema run** applies every shipped step missing from the ledger, in stamp order, and refuses to start on a database whose ledger holds a step the build does not ship. Two rules checked in CI and at release, the **release fence** and the **edit check**, keep a host that upgrades from release to release ending with the schema a fresh install gets, which is the guarantee the stamp alone cannot give.

## Concepts

```
                     repository                                       each database
 +--------------------------------------------------+        +-----------------------------+
 |  schema step  = stamp + name + SQL (+ Rust part)  |        |  schema ledger              |
 |        |                                          |        |   one row per applied step  |
 |        | compiled into                            |        |   stamp, seq, name,         |
 |        v                                          |        |   applied_at, applied_by,   |
 |  step catalogue (stamp order, checked at build)   |        |   digest                    |
 |        ^                ^                         |        +--------------^--------------+
 |        | guards         | guards                  |                       |
 |  release fence      edit check   (CI, release)    |                       | reads, appends
 +--------------------------------------------------+                       |
                          |                                                  |
                          +------------>  schema run (daemon start) ---------+
                                          schema check (every other open) -- reads only
```

### Schema step

- **Purpose.** One change to the daemon's own database, applied at most once to each database.
- **State.** A stamp (its identity), a name (a short label such as `mesh_settings`), the SQL text, and optionally a Rust part for a backfill SQL cannot express. It lives in the repository as `<stamp>_<name>.sql`, with `<stamp>_<name>.rs` beside it when it has a Rust part.
- **Actions.**
  - *Write.* A contributor creates the file. Nothing else is registered by hand.
  - *Edit.* Allowed at any time, including after release, provided the edit leaves the schema the step produces unchanged (the [edit check](#edit-check) holds this). An edit reaches only databases that have not yet applied the step. To change a database that already has, the contributor writes a new step.
  - *Rename.* Changing the name part of the file is free; the name is a label and not the identity.
  - *Restamp.* Changing the stamp makes a different step. Allowed only for a step no release has shipped, and in practice only when the release fence asks for it.
  - *Delete.* Not allowed once the step is on main. A step that should no longer do anything is edited to a comment saying why, and stays in the catalogue as a step that does nothing.
- **Over time.** Its identity never changes once it has reached main. Its text can change under the edit rule. A step's Rust part may change too, and is held to the same rule by the tests that seed an old schema and run the step.

Every step that exists today becomes a **legacy step**: same text, same identity (its old version number, 2 to 101, read as a stamp), frozen until a later stage folds them together.

### Stamp

- **Purpose.** A step identity that two contributors cannot both choose, allocated with no list to edit, no counter to bump and nobody to ask.
- **Form.** Fourteen digits, `YYYYMMDDHHMMSS`, the UTC second the author created the step, held as an integer. Legacy stamps are the integers 2 to 101, which sort below every dated stamp, so the 100 shipped steps keep their identities and their existing ledger rows mean the same thing they meant before.
- **Why a timestamp rather than a ULID.** A stamp can be typed with `date -u +%Y%m%d%H%M%S`, read at a glance in a ledger listing or an error message, and fits the integer the database already stores, with the legacy numbers sorting first without any translation. A ULID is unreadable, needs a tool to generate, and would turn the 100 legacy identities into a special case of a different type. The ULID's extra uniqueness buys nothing here, because two stamps in the same second fail the build (below), and that only needs fixing once in a very long while.
- **Actions.** Chosen once, when the file is created. Never reused.
- **Over time.** The stamp says roughly when a step was written, which is also roughly the order steps should run in. It does not say when the step reached main; the release fence closes that gap.

The stamp is read from the file name only by the build, which turns it into an exact integer. The runtime never matches anything by the shape of a name: it compares integers recorded in the ledger against integers in the catalogue.

### Step catalogue

- **Purpose.** The set of steps one build of Seedling ships, in stamp order. It is the binary's whole knowledge of the schema's history.
- **State.** Compiled into the daemon. Dated steps are found by the build in the steps directory, so adding one touches no shared file. Legacy steps stay in a hand-written list, which is frozen, so nobody ever appends to it and it cannot conflict.
- **Checked at build time.** Every file name has the stamp-and-name shape; every dated stamp is a real calendar second; no two steps share a stamp; every Rust part has its SQL file; the legacy list holds exactly 2 to 101. A failure is a compile error naming the file.
- **Over time.** Grows by one file per step. Each step's text is whatever the build was compiled from.

### Schema ledger

- **Purpose.** What this particular database has applied, as a set, together with the order it applied them in, so that "has this database run step X" is a lookup and "did it run them in the order a fresh install would" is answerable.
- **State.** A table `schema_ledger`, one row per applied step.

  | column | holds | why it is kept |
  | --- | --- | --- |
  | `stamp` | the step's identity, primary key | what the schema run compares; uniqueness is now enforced by the table |
  | `seq` | 1, 2, 3, ... in the order this database applied steps | shows a step applied late; the stamp alone cannot |
  | `name` | the step's name when it was applied | lets an older build name a step it does not ship when it refuses |
  | `applied_at` | when the row was written; null where unknown | diagnosis |
  | `applied_by` | the Seedling version that applied it; null for rows imported from before the ledger | lets a refusal name the newer version |
  | `digest` | SHA-256 of the step's SQL as applied | shows a step edited since this database applied it; decides nothing |

  A null in `applied_at` or `applied_by` is shown as unknown, never as a date or a version.
- **Actions.** Rows are appended only by the schema run, in the same transaction as the step they record. The runtime never updates or deletes a ledger row. Created once, by the first schema run of a build that has it, which also imports the old `schema_version` rows (see [stages](#stages)).
- **Over time.** Grows with each step applied. Travels with the database file, so a copied database brings its history.

The digest is the one place the old tamper hash survives, demoted to information. A difference between a row's digest and the shipped text is shown as "edited since applied" by the inspection commands and nowhere else.

### Schema run

- **Purpose.** Bring the database up to date when the daemon starts, with no operator step.
- **Decision.** One function reads the ledger and the catalogue and produces a *plan* before anything is applied:

  | the plan finds | meaning | what the run does |
  | --- | --- | --- |
  | **foreign** steps: in the ledger, not in the catalogue | this database has applied something this build knows nothing about | refuses, applies nothing |
  | **pending** steps: in the catalogue, not in the ledger | not yet applied here | applies them, in stamp order |
  | of those, **late** steps: pending with a stamp below the highest stamp already applied | arrived after a step that sorts above it | applied like any pending step, recorded, logged at info |
  | nothing foreign, nothing pending | up to date | writes nothing |

- **Transaction.** Ledger creation, the one-off import, every pending step and every ledger row go into one transaction, begun with the write lock taken, in which the ledger is read again before deciding. Either the whole run commits, or the database is left as it was.
- **Late application.** Allowed without a warning. Under the release fence a host that installs only releases never meets a late step, so a late step is a property of databases that follow main or a branch, where it is routine. It is recorded (its `seq` is out of stamp order), logged once at info with the stamps, and shown by the inspection commands. Refusing it would break every developer database each time two branches merged out of stamp order, and warning about it would teach people to ignore the warning.
- **Refusal.** A foreign step means the database is ahead of this build or off to the side of it. The run refuses to start and names each foreign step's stamp, name, and the version that applied it, and the running version. Where a foreign step was applied by a later version than the running one, the message says the database was written by that newer Seedling. A database written by a newer Seedling that added no steps is not refused, because nothing in its schema is unknown to this build; refusing it would turn a harmless package rollback into a manual repair.
- **Over time.** Runs at every daemon start. Almost always finds nothing to do, and on those starts it reads two small sets and writes nothing.

### Schema check

- **Purpose.** Every open of the database other than the daemon's first one at startup (the extra `DbHandle::open`s for the registry, observations, operations and gate runs) must not apply steps, and must not run on a schema it does not understand.
- **Action.** Reads the ledger, compares it with the catalogue, and fails the open if anything is pending or foreign. It never writes.
- **Over time.** In a healthy daemon it always passes, since the startup run has already brought the database up to date.

### Release fence

- **Purpose.** Make a host that installs only releases apply steps in stamp order, which is the order a fresh install uses, whatever releases it passes through.
- **Rule.** A step added since the latest release must have a stamp above every stamp that release shipped.
- **Where it is checked.** On every pull request, as early warning, and in the release workflow before it tags a release, which is authoritative. A stamp later than the time of the check also fails, so a mistyped future stamp (`2062...`) cannot fence out every step after it.
- **What a failure asks for.** Restamp the step to now. It has not been released, so no host that follows releases holds it.
- **Why it works.** Every step in release R+1 that R did not have sorts above all of R, so "R's steps, then the new ones in stamp order" is the same sequence as "all of R+1's steps in stamp order". By induction this holds for any path through releases.

### Edit check

- **Purpose.** Replace "a shipped step's text never changes" with "a shipped step's outcome never changes", checked in CI instead of panicking on hosts.
- **Rule.** For each step a pull request edits, apply the steps before it to an empty in-memory database, then apply the old text and the new text separately, and compare the two resulting schemas: tables with their columns (name, type, nullability, default, key, in order), indexes, triggers and views. They must match.
- **What a failure asks for.** Revert the edit and write a new step for the change instead.
- **What it does not see.** Data. An edit to a backfill that changes which rows it writes passes the check, and is left to review.

## Stories

### S1. A contributor adds a schema step

Mere needs a `mesh_settings` table for a feature.

```
 Mere                         repository / build                       CI
  |  touch steps/20270111093012_mesh_settings.sql
  |  writes SQL, a leading comment on why, -- spec: citation
  |----------------------------->  build finds the file, checks name,
  |                                 stamp, uniqueness; catalogue grows
  |  writes tests: open through the step before, seed, finish, assert
  |  runs daemon on dev database
  |       schema run: 1 pending, 0 late -> applied, ledger row seq N+1
  |  opens PR ------------------------------------------------------>  fence: stamp > latest release?  yes
  |                                                                     future: stamp <= now?           yes
  |                                                                     edit check: no edits            pass
  |  merges
```

Done looks like: one new SQL file (and a test) in the change, no shared list touched, CI green. Main now ships the step; any database that runs main applies it.

### S2. Two contributors whose branches merge (worked end to end)

Mere (branch `l11`) writes `20270111093012_mesh_settings.sql` on 11 January. Tavita (branch `r9`) writes `20270112150407_held_postgres_databases.sql` on 12 January. The latest release is v0.26.1, which ships legacy steps only. Each branch also has a developer database, and the prototype host `proto-1` follows main builds.

1. **Tavita merges first, on 14 January.** Her PR's fence check compares `20270112150407` with v0.26.1's highest stamp, 101, and passes. Git sees one new file and no conflict. Main's catalogue is now legacy 2 to 101, then `20270112150407`.
2. **`proto-1` takes the main build on 15 January.** Schema run: pending `20270112150407`, highest applied 101, not late. Applied, ledger row `seq 101`.
3. **Mere merges on 20 January.** Her branch never touched Tavita's file, so the merge has no conflict at all: two different files in one directory, no list, no counter. The fence check compares `20270111093012` with v0.26.1's 101 and passes. Main's catalogue is now `... 101, 20270111093012, 20270112150407`.
4. **`proto-1` takes the main build on 20 January.** Schema run: pending `20270111093012`, highest applied `20270112150407`, so it is late. Applied, ledger row `seq 102`, info log "applied 1 schema step late: 20270111093012 mesh_settings". `proto-1` ran the two steps in the opposite order from a fresh install. They touch different tables, so the schema is the same.
5. **Release v0.27.0 is tagged on 21 January.** The release workflow's fence check finds both new steps above v0.26.1's 101 and tags.
6. **A production host on v0.26.1 upgrades to v0.27.0.** Pending `20270111093012`, `20270112150407`, both above 101, applied in that order. Same order as a fresh v0.27.0 install.
7. **Mere's developer database** had applied `20270111093012` on 11 January. On main after the merge it finds `20270112150407` pending and late, applies it, and carries on. **Tavita's developer database** finds `20270111093012` pending and late, and does the same. Neither needs resetting.

```
 time ->        11 Jan        14 Jan          15 Jan      20 Jan              21 Jan
 l11 (Mere)     +mesh(0111) .................................merge
 r9 (Tavita)                  +held(0112)  merge
 main           ...101 ------ held -------------------------- mesh ---------- tag v0.27.0
 proto-1 ledger               .............. seq101 held ..... seq102 mesh (late)
 prod host (v0.26.1)                                                          seq101 mesh, seq102 held
 fresh v0.27.0                                                                 mesh, held
```

Variant, the case the fence exists for: suppose v0.26.2 had been tagged on 16 January, shipping Tavita's `20270112150407`. Mere's PR on 20 January then fails the fence: "step 20270111093012 mesh_settings sorts below 20270112150407 held_postgres_databases, which v0.26.2 shipped; restamp it". That is S7.

Done looks like: two branches that both added a step merge with no conflict and no renumbering, every release-following host ran them in fresh-install order, and the hosts that ran them in another order say so in their ledger.

### S3. An operator upgrades the package

```
 operator           dpkg / postinst              daemon (new)                         ledger
   | apt upgrade ->  unpack binary
   |                 try-restart seedling ------> start, data dir checks
   |                                              schema run:
   |                                                plan: 0 foreign, 3 pending, 0 late
   |                                                one transaction ------------------> 3 rows appended
   |                                              log "applied 3 schema steps"
   |                                              secret key, registry, OI ...
   | seedling-ctl status   (optional)   <-------- up, new version
```

Done looks like: nothing typed beyond the package upgrade. `seedling-ctl infra schema` would list the three new rows with `applied_by` the new version, if the operator cares to look.

### S4. A contributor's development database ran a branch's step, and they switch to main

Mere's database applied `20270111093012_mesh_settings` from `l11`, which has not merged. She checks out main and starts the daemon.

```
 schema run plan: foreign 20270111093012 mesh_settings (applied by Seedling 0.26.1)
   -> refuse:
      "this database has applied schema steps this build does not ship:
         20270111093012 mesh_settings, applied by Seedling 0.26.1 at 2027-01-11T09:41Z
       The running Seedling is 0.26.1."
   Mere chooses:
     a) switch back to l11 (or a branch containing it)       -> starts
     b) wait for l11 to merge; main then ships the step        -> starts, any main steps it lacks apply late
     c) reset the development database                         -> fresh, starts
     d) undo by hand: drop the table, delete the ledger row    -> starts (her call, her database)
```

The refusal is the point: today the same situation either panics or silently skips main's step of the same number. If the step was edited in review before merging (b), the database keeps the old text's effect. `seedling schema` lists it as "edited since applied"; the edit check guarantees the schema matches, so only a data difference could remain.

Done looks like: the contributor is told exactly which step and why, and no database runs on a schema the build does not know.

### S5. An operator whose daemon will not start because a step failed

v0.27.0's `20270111093012_mesh_settings` fails on one host's data with `UNIQUE constraint failed: mesh_settings.site`.

```
 daemon start
   schema run: plan 0 foreign, 2 pending
     apply 20270111093012 ... error
     whole transaction rolls back: ledger and schema exactly as on v0.26.1
   log error: "schema step 20270111093012 mesh_settings failed: UNIQUE constraint failed: ..."
   exit with the schema-run failure status
 systemd: restart, backing off up to a few minutes between attempts
   each attempt: same plan, same failure, same rollback

 operator
   systemctl status seedling          -> last log line names the step and the error
   seedling schema --data-dir /var/lib/seedling
                                      -> plan: 2 pending, would fail? not known until run;
                                         ledger as last committed (v0.26.1's steps)
   choice 1: apt-get install seedling=0.26.1
             -> database untouched by the failed run, no foreign steps, daemon starts
   choice 2: wait for v0.27.1, where a contributor has edited the step to cope with the data
             -> edit allowed: no host where it failed holds it, and the edit check proves
                fresh installs get the same schema as hosts where the old text succeeded
             -> upgrade, schema run applies it, ledger applied_by 0.27.1
```

Done looks like: the host is either back on the old release with its database intact, or on the fixed release. No hand-edit of the database at any point. Workloads kept running throughout, since the daemon being down does not stop them.

### S6. An operator rolls back after a successful upgrade

The host ran v0.27.0, which applied two steps. The operator installs v0.26.1.

```
 v0.26.1 schema run: foreign 20270111093012, 20270112150407 (applied by Seedling 0.27.0)
   -> refuse: "this database was written by Seedling 0.27.0, which applied schema steps
               this build (0.26.1) does not ship: ... Install Seedling 0.27.0 or later."
 operator: apt-get install seedling=0.27.0 -> starts
```

Done looks like: the older daemon never runs on the newer schema. Rollback is possible only until the upgrade's run commits, which is S5's choice 1.

### S7. A long-lived branch meets the release fence

Mere's step `20270111093012` sorts below `20270112150407`, which v0.26.2 shipped while her branch was open.

```
 PR check: fence fails, naming both steps and v0.26.2
 Mere: jj/git mv steps/20270111093012_mesh_settings.sql steps/20270120104455_mesh_settings.sql
       (and the .rs, if any)
 her development database: holds 20270111093012 (now foreign) -> S4, usually choice c or d
 PR check: passes
```

Done looks like: a file rename, then a reset of one developer database. Today the equivalent is a renumber every time any other branch merges a migration first; under the fence it is needed only when a release has shipped a later-written step in the meantime.

## Hard cases

| case | how this model answers |
| --- | --- |
| **Fresh database** | Ledger empty, everything pending, nothing late. One transaction creates the ledger and applies legacy steps 2 to 101 and every dated step in stamp order. |
| **Database part way through** | Pending is the catalogue minus the ledger, applied in stamp order. A database at legacy 57 applies 58 to 101 and then the dated steps. The comparison is per stamp, so a database that somehow lacks a lower step than its highest applies it late instead of skipping it, which the high-water mark did. |
| **Failure part way through a run** | One transaction for the whole run, as today, so a failure leaves the ledger and schema as they were. The daemon logs the step's stamp, name and the database error at error level, and exits with a status of its own. The back-off source is systemd: the unit gains a restart back-off (`RestartSteps`/`RestartMaxDelaySec`) so the 5-second loop widens to minutes, and keeps retrying at the cap, since the fix arrives as a new package and the next attempt then succeeds. Classification is simple: a failed step is fatal for that start and nothing is retried inside the process. The exit-reporting path is the journal plus `seedling schema`. No fault is filed: the fault store is in the database the run just rolled back, and the OI that would show it is not up. One transaction rather than one per step is deliberate, because it keeps package rollback (S5 choice 1) available with no repair. |
| **Two daemons, or several `DbHandle::open`s** | Only the daemon's startup open runs the schema run. It takes the write lock before reading the ledger, so two daemons starting together serialise: the second re-reads the ledger after the first commits, finds nothing pending, and goes on. Every other open does the schema check, which only reads. A second daemon of a newer version that applies steps under a running older one makes the older one's next opens fail with "foreign step", which is the correct outcome. Nothing here prevents two daemons sharing a data directory; that needs a data-directory lock, which is a separate change. |
| **A database copied in from another host** | The ledger travels in the file, so the copy is treated exactly as it would be on its home host: pending steps applied, foreign steps refused. Its `seq`, `applied_at` and `applied_by` show its history. A copy from a host that ran a branch build is refused naming the branch's step. |
| **A database from a newer Seedling** | Refused when, and only when, the newer Seedling applied a step this build does not ship, naming each such step, the version that applied it, and the running version. Equal schemas are not refused (see [schema run](#schema-run)). Pre-ledger binaries cannot be taught to refuse, so the import makes them fail closed instead (see [stages](#stages), stage 1). |
| **Rust-backed legacy steps v14, v20, v58, v67** | Legacy, frozen, run first in stamp order exactly as today. v58 and v67 call current crate code, so their result on an old database depends on the binary that reaches them; the ledger's `applied_by` records which one did (null if before the ledger). This model treats that as correct for what they call (the bundle hash and certificate parse must agree with the binary that reads the result), and keeps today's tests that seed the schema before 57, 58 and 66 and run forward as the guard against a change in that code. For new Rust-backed steps the rule is written down: write rows with the step's own SQL, against the schema as of its stamp, and call crate code only for derivations the running binary must agree with. The edit check covers the SQL part only. Stage 5 retires all four by folding the legacy steps into a baseline. |
| **The live collisions** (`n11`/`m10` `v101`, `r9`/`l11` `v102`) | Those branches convert their files to dated steps once stage 2 lands. A developer database that ran one of them holds a `schema_version` row for 101 whose hash is not main's v101, or a row for 102. The stage 1 import compares each legacy row's hash with the shipped legacy step's and refuses to import a database where one differs or where a legacy number is unknown, naming the version. That database is reset. |

## Where it lives in the product

### Repository layout

```
crates/core/
  build.rs                                   new: finds dated steps, checks them, writes the catalogue
  src/runtime/db.rs                          Db::open, open_in_memory, the rest unchanged
  src/runtime/db/schema.rs                   new: plan, schema run, schema check, ledger, legacy import
  src/runtime/db/steps/
    20270111093012_mesh_settings.sql         dated steps, one file each
    20270112150407_held_postgres_databases.sql
    legacy.rs                                frozen list of legacy steps 2..101, with their spec citations
    legacy/v02.sql ... legacy/v101.sql       moved from db/migrations/, bytes unchanged
    legacy/v14.rs, v20.rs, v58.rs, v67.rs
```

The directory name drops "migrations" (see [vocabulary](#vocabulary)). `etc/ci/check-insert-or-replace.sh` moves its exemption from `/migrations/` to `/db/steps/`, with the same reason; that is a rename of an existing exemption, not a wider one.

### What a contributor types

```
touch crates/core/src/runtime/db/steps/$(date -u +%Y%m%d%H%M%S)_mesh_settings.sql
```

Then the SQL, a leading `--` comment on why, and a `-- spec: ID#slug` line before the statements serving a requirement. `etc/ci/check-spec-citations.sh` learns to read `*.sql`. A Rust part is a `.rs` file with the same stem exposing one function that receives the connection and the SQL. Tests use the existing pattern, opening a database through the step before (by stamp) and finishing the run. The literal-version assertions in `db/tests.rs` (`MAX(version) == 101`) become "the ledger holds every shipped stamp", which never needs bumping.

No helper script: the one-liner above is the whole allocation, and a script would be one more thing to keep in step with the naming rule the build already enforces.

### When each rule is checked

| check | where | fails with |
| --- | --- | --- |
| file name shape, calendar-valid stamp, unique stamps, Rust part has SQL, legacy list exactly 2..101 | build script, every build | compile error naming the file |
| legacy step texts unchanged (until stage 5) | unit test pinning the 100 legacy digests | test failure; the import depends on them |
| stamp not later than now | PR CI | check failure |
| release fence | PR CI, and the release workflow before tagging | check failure naming the step, the step it sorts below, and the release |
| edit check | PR CI | check failure naming the step and the schema difference |
| foreign steps | startup (schema run) and every other open (schema check) | refusal |
| pending steps | startup applies them; other opens refuse | |
| late steps, edited steps | nowhere; shown by inspection | |

### Command line

The guidance that everything in the OI has a CLI command applies to one new OI method, and the operator in S5 needs something that works with the daemon down, so this model adds two commands.

- **`seedling-ctl infra schema`**, over a new OI method `/infra/schema`. Lists the ledger in `seq` order: stamp, name, applied at, applied by, and two marks, *late* (a step with a higher stamp has a lower `seq`) and *edited since applied* (digest differs from the running build's text). A summary line gives the counts. It sits under `infra` because the daemon is one of the infrastructure components `infra status` already reports.
- **`seedling schema --data-dir <dir>`**, a subcommand of the daemon binary that opens the database read-only, prints the plan a start would make (foreign, pending, late) and the ledger with the same marks, and exits. It never writes, and it creates nothing if the file is missing. This is the command for a host whose daemon will not start, and for a contributor's database in S4.

No command applies, skips, forgets or edits ledger rows. Each of those would be a way to declare a database to be in a state it is not in.

### Operator Interface and web interface

The OI gains `/infra/schema` as above. `/server/status` is unchanged; a count of steps would mean nothing to an operator.

The web interface shows nothing new. On a release-following host the ledger has nothing an operator acts on, and the one situation that does need an operator (a refused or failed start) is precisely when the daemon, and so the web interface's view of it, is down. Showing a startup failure in the web interface is a general need of every fatal start, not of this one, and is cut below.

### Specs a change would touch

- **INFRA#database** (`runtime/infrastructure.md`): the requirements that the runtime brings its database's schema up to date when it starts with no operator step; that a run which fails leaves the database as it was; that the runtime refuses to start on a database that has applied a schema step it does not ship, and what the refusal names; that a database upgraded from any earlier release through releases ends with the same schema as one created by the current release; that opens other than the first apply nothing. Probably a subsection of its own, with *schema step* and *schema ledger* added to INFRA's terminology. The stamp format, the file layout, the release fence and the edit check are how, and stay out of the spec.
- **STS** (`interface/status.md`): `/infra/schema`.
- **CLI** (`interface/client.md`): `infra schema`.
- **ACTU#data-directory** or wherever the daemon's own command line ends up specified: `seedling schema`.
- **DEB** (`platform/debian.md`): the restart back-off, if it is specified rather than left to the unit file; and a note under DEB#upgrade that a failed upgrade leaves the database usable by the previous version.
- **HIST#durability** keeps its citation on the database file; the existing `// spec:` citations on `SQL_V*` constants move with the legacy list.

Outside the specs: AGENTS.md's "NEVER edit or delete an existing migration block" rule is replaced by the edit rule (outcome-preserving edits only; never delete; a change to applied databases is a new step); the two comments in `db.rs` saying the same go; `docs/failure-modes.md`'s reference to "when a migration added `cancel_requested`" becomes "schema step"; `docs/deploying.md` gains a short section on a start refused or failed by the schema run, pointing at `seedling schema`; `docs/dev-vm.md` gains the S4 choices.

## Vocabulary

| term | meaning here |
| --- | --- |
| schema step | one change to the daemon's own database; always written with "schema" in prose |
| legacy step | one of the 100 steps shipped before stamps, identity 2 to 101 |
| stamp | a schema step's identity |
| step catalogue | the schema steps a build ships |
| schema ledger | a database's record of the steps it has applied |
| schema run | what the daemon does at startup to bring the database up to date |
| schema check | what every other open does |
| pending, late, foreign, edited since applied | the four states the plan or the inspection gives a step relative to one database |
| release fence, edit check | the two repository rules that keep upgraded hosts equal to fresh installs |

How this stays clear of the existing words:

- **"Migration" is not used for the daemon's schema at all**, in specs, code, docs or commands. In the specs "migration" already means an app's own database migration run through a gate (GATE, GRUN, CTL, RT, RCN, PGDB) or the secret-storage move (SEC#migration). An operator reading "the migration failed" in a log would reasonably look at an app's gate. "Schema step failed" cannot be read that way. The code follows: `db/migrations/` becomes `db/steps/`, `migrate()` becomes the schema run.
- **"Version" is not used for the schema.** Under this model the database has no schema version, only a set. "Version" stays with the Seedling version (`applied_by`, `/server/status`), definition versions, and BKP's `FORMAT` version, none of which it could be confused with.
- **"Step" alone is avoided in prose.** GATE defines a gate as "a named step an app declares", so a bare "step" in a spec would be ambiguous. Specs always say "schema step". In code, inside `db::schema`, `Step` is unambiguous.
- **"Stamp", "ledger" and "fence"** appear nowhere else in the specs, so they carry no other meaning.
- **"Backfill"** keeps its current informal use for the data part of a step, and for post-run fill-ins such as the app-seed backfill; it is not a concept of this model.

## Declined and cut

- **A lockfile or manifest that conflicts on purpose** (reylo, Atlas, EF Core 11). It would give main one verified total order at the cost of a conflict on every concurrent pair of steps, which is the chore the card wants gone. The release fence gets the same order for every host that matters with a chore only on the much rarer pair that straddles a release.
- **Ordering by merge instead of by stamp** (an append-only hand-written list). The list would conflict textually on every concurrent pair, and the stamp would become decoration.
- **Refusing late steps** (goose and refinery's default). Late steps only reach developer and main-following databases, where they are routine; refusing them would make every merge out of stamp order a reset.
- **Replaying both orders at startup** (reylo without a lock). It needs a schema comparison inside the daemon and a recorded order to replay; the fence makes it unnecessary on release hosts.
- **A CI replay of main-following orders.** It would catch a late step on `proto-1` that interacts badly with another. Cut: those databases can be reset, and the comparison needs judgement calls (column order, data) the fence avoids.
- **Comparing data in the edit check.** It would need fixture data representative of real hosts. Cut; review covers backfill edits.
- **A ULID** for the stamp. See [stamp](#stamp).
- **Stamp plus name as identity.** Renaming a step would then make it a new step.
- **Keeping the tamper panic, or a startup warning on edited steps.** The card drops the panic; a warning would fire on every host after every comment fix. The digest is kept for inspection only.
- **Reverse ("down") steps.** Rollback is by package before the run commits (S5), and refusal after (S6). Down steps would be untested code run on a host at its worst moment.
- **One transaction per step.** Would keep progress across a failed start, but the database would then be ahead of the old release and package rollback would be refused. Whole-run transactions keep rollback free.
- **A flag to start despite foreign steps.** It would be in every release binary and would be used on production the first time a rollback is refused, which restores today's behaviour of running on an unknown schema.
- **Commands that edit the ledger** (forget, mark applied). See [command line](#command-line).
- **Showing startup failures in the web interface.** Every fatal start needs this, not only the schema run's; it belongs to its own card.
- **A data-directory lock against two daemons.** Same reason.
- **Folding the resolver's self-created `resolver_state` table and the cipher-dependent app-seed backfill into steps.** Both sit outside today's mechanism and would sit outside this one; moving them is separate work.
- **Adopting a crate.** sqlx cannot run a Rust step; refinery refuses out-of-order steps unless told not to and keys on `i32`/`i64` the same way this model does, without the fence or the edit check; rusqlite_migration's identity is a position, which is worse than today. The runner this model needs is the plan function, one transaction and the import.

## Stages

1. **The ledger and the plan, with the existing identities.** `schema_ledger` replaces the high-water mark. The first run of this build creates it inside the run's transaction and imports `schema_version`: each row's version becomes a stamp, rows in table order become `seq`, `migrated_at` becomes `applied_at` (`(pre-hash-tracking)` becomes null), `applied_by` is null, `hash` becomes `digest`; duplicate rows for one version keep the first. A legacy row whose hash differs from the shipped step's, or a version the build does not ship, stops the import and the start, naming it, since that is a database that ran a colliding branch. The import then sets every `schema_version` hash to a marker reading `superseded by schema_ledger`, so a pre-ledger binary installed afterwards panics in its own tamper check instead of running on a schema it does not know; that is the only way to make binaries that predate the refusal refuse. `verify_migrations`, the per-open `ALTER`s and the `unwrap_or(0)` go. Only the startup open runs; other opens check. Foreign steps refuse.
   Useful alone: a database from a newer build is refused, the "could not read, so version 0" path is gone, the panic on edited text is gone, and the per-open writes stop. Identities are still 2 to 101, so the collision is not yet fixed.
2. **Dated steps.** The `steps/` directory, the build script, legacy files moved unchanged with their list frozen, the citation script reading SQL, the insert-or-replace exemption moved, AGENTS.md and `db.rs` comments rewritten, the tests' literal version replaced. The four open branches convert their `v101.sql`/`v102.sql` to dated steps; their developer databases are reset.
   Useful alone: branches no longer collide. Stage 3 must reach the same release, since without the fence the first release containing dated steps could already order differently on upgraded hosts.
3. **The release fence, the future-stamp check and the edit check**, in PR CI and the release workflow. Useful alone in the sense that it is what makes stage 2 safe to release.
4. **Visibility and back-off.** `/infra/schema`, `seedling-ctl infra schema`, `seedling schema`, the unit's restart back-off, and the docs for operators and the dev VM. Useful alone for support on any host from stage 1 onwards.
5. **Baseline, later and optional.** Once no database below legacy 101 needs supporting (Seedling is unshipped, so this could be soon), the 100 legacy steps fold into one baseline step that a fresh install runs instead. It is recorded as replacing 2 to 101: a ledger holding all of them counts as having applied it, a ledger holding some but not all is refused naming the release to upgrade through first, and stamps 2 to 101 stay known so they are never foreign. This retires v58 and v67's dependence on current code, the frozen list and the pinned digests. The marked `schema_version` table can be dropped in the same stage. This is the one stage that can need an operator step, and only for a database that stopped part way through the legacy steps.

## Where this direction is weakest

The stamp removes collisions but does not give an order anyone checked, and everything that makes upgraded hosts match fresh installs lives in the repository's process rather than in the database. The release fence holds only for hosts that install tagged releases built by the release workflow. A build made elsewhere (a local build put on a host, a release cut from a side branch, a prototype following main) runs steps in an order no check examined, and the ledger records that the order differed without being able to say whether it mattered.

The fence also brings back a renaming chore. It is rarer than today's renumbering, needed only when a release ships a later-written step while a branch is open, but it is not rare for a long-lived branch across a weekly release cadence, and each restamp turns the step into a foreign one on the contributor's own database, which then has to be reset or repaired by hand. The card asked for branches not to collide; under this direction they do not collide on merge, but they can still collide with a release.

The edit check compares schemas only. Data-only steps (v52, v64, v94 and their successors) and the Rust part of any step can be edited so that fresh installs and upgraded hosts differ in their rows, and nothing but review and the seed-and-run tests would catch it. The `digest` shows that a host ran different text, not whether the difference mattered.

Smaller: `applied_by` is the workspace version, which a branch build shares with the release it came from, so a refusal on a developer database names "Seedling 0.26.1" for a step 0.26.1 never shipped; the stamp and name are what identify it. Legacy and dated steps are declared two different ways until stage 5. And the fail-closed marker for pre-ledger binaries works by triggering their tamper panic, whose message says "tampered with" when nothing was.
