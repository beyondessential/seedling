# Direction B: named schema steps, ordered by one file

One of three concept directions for A9. It takes the frame given to it (a change to the daemon's database is identified by a name that needs no coordination, and its order lives in one small file every such branch rewrites) and works it through as far as it goes.

## The model in brief

A **schema step** is one change to the daemon's own database, identified by a **step name** a contributor chooses alone, such as `mesh-settings`.
The **schema order** is a plain text file listing every step name, one per line, in the order every database applies them; the Rust table of steps is generated from it at build time, so nothing else holds an order.
Two branches that each add a step both append to the end of that file, so git refuses to merge the second until its author puts the target branch's lines first and their own after, which the build and one CI check verify.
Each database keeps a **step record**, one row per step it has applied, and the daemon applies what is missing in one all-or-nothing run at start.
The daemon refuses to start, naming steps and Seedling versions, when the database holds a step its build does not know (a **foreign step**) or when a missing step belongs before one already applied (a **late step**), and `seedling schema allow` is the deliberate way past either.
Nothing checks that a step's text is unchanged; a step merged to main keeps its name and its place for good.

## Concepts

```
            repository (one per build)                     database (one per host)
  +---------------------------------------------+     +-------------------------------+
  |  schema order (ORDER)                       |     |  step record                  |
  |    v02                                      |     |    name, position, applied_at,|
  |    ...                                      |     |    applied_by, digest,        |
  |    v101                                     |     |    allowed_foreign_at         |
  |    held-postgres-databases  ----names---+   |     |                               |
  |    mesh-settings                        |   |     +---------------^---------------+
  +-----------------------------------------|---+                     |
  |  schema steps                           v   |    schema run       |
  |    <name>.sql  [+ <name>.rs backfill]       | ---(daemon start)---+
  +---------------------------------------------+    compares order with record:
                                                     applied / pending / late / foreign
```

### Schema step

- **Purpose.** One change to the daemon's database, to its schema, its data or both, that every database receives exactly once.
- **State.** Its step name, its SQL text, and optionally a Rust **backfill** that runs inside the same transaction with a connection, for data the SQL alone cannot transform (as v14, v20, v58 and v67 do today).
- **Actions.**
  A contributor writes one (a `<name>.sql` file, and a `<name>.rs` beside it when it needs a backfill) and appends its name to the schema order.
  Before it merges, the contributor may edit or rename it freely.
  After it merges, its name and place are fixed; its text may still be edited, and the house rule (in AGENTS.md, not enforced by any check) is to edit a merged step only to make it succeed where it fails on real data or to keep it compiling, and to add a new step for anything else.
- **Over time.**
  Draft (on a branch, mutable in every respect), then merged (name and place fixed), then released (on hosts), then, much later, retired into a baseline (stage 4).
  A step can be empty, which is how a change that writes data an older Seedling cannot read marks every database it touched (see "Database from a newer Seedling").

### Step name

- **Purpose.** The identity of a schema step, in the repository and in every database. It carries no order.
- **State.** A string of lowercase ASCII letters, digits and hyphens, beginning with a letter, at most 64 characters. A name beginning with `v` followed by a digit is reserved for the legacy steps and for what legacy conversion produces.
- **Actions.** Chosen once by the contributor; never reused, never changed after merge.
- **Over time.** Permanent. A name stays in the schema order for as long as Seedling can meet a database that might hold it, and a baseline (stage 4) keeps the names it retires on a retired list so they cannot be chosen again.
- Names carry no date or number on purpose. A date prefix would suggest that file order is run order, and here it is not, since a step dated the 20th can run after one dated the 21st. The rule in AGENTS.md against matching identity by the shape of a name applies; the only shape the model reads is the reserved legacy prefix, and only to reject it in new names.

### Schema order

- **Purpose.** The single place the order of steps lives, and the single place two branches adding steps must meet.
- **State.** A file, `ORDER`, beside the steps, holding a short header of `#` comment lines that says how to resolve a conflict in it, then one step name per line, first to last. It holds order alone, with no hash.
- **Actions.**
  A contributor appends a line.
  A contributor whose branch conflicts in it resolves the conflict by hand, by a fixed rule printed in the file's header, which is to keep every line of the branch you are merging into, in its order, and put your own lines after them.
  The build reads it and generates the table of steps from it; CI checks it against the branch it merges into.
- **Over time.** Append-only on main. Because releases are cut only from main (release-pr.yml), every release's order begins with the whole of the previous release's order, and that is the property hosts depend on.

### Step record

- **Purpose.** What a database knows about its own history, enough to decide what to apply and to refuse what it cannot judge.
- **State.** One row per applied step:

  | field | holds |
  | --- | --- |
  | `name` | the step name; unique |
  | `position` | this database's own sequence number for the step, in the order it applied them; unique; the legacy steps keep their old version numbers as positions |
  | `applied_at` | when it was applied; empty for a legacy step whose old row had no time |
  | `applied_by` | the Seedling version of the build that applied it; empty for legacy steps, which never recorded one |
  | `digest` | a digest of the step's text (SQL and backfill source) as applied; informational only |
  | `allowed_foreign_at` | when an operator allowed this step to stay although the running build does not know it; empty otherwise |

- **Actions.** Written by the schema run in the same transaction as the step it describes; read at every start; changed by `seedling schema allow` and `seedling schema rename`.
- **Over time.** Grows by one row per applied step. Rows are never deleted. The `position` column is history; the schema order, not the record, says what order a fresh database would use.
- The `digest` gates nothing. It exists so that `seedling schema status` can say "this database applied an earlier text of `mesh-settings` than this build carries", a question that would otherwise be unanswerable. The card drops enforcement; the model keeps the evidence.

### Step states (derived, never stored)

Comparing a build's schema order with a database's step record puts each name in one state:

| state | meaning | at start |
| --- | --- | --- |
| applied | in the order and in the record | nothing |
| pending | in the order, not in the record, and after every applied step in the order | applied in this run |
| late | in the order, not in the record, and before some applied step in the order | refused unless allowed |
| foreign | in the record, not in the order, not allowed | refused unless allowed |
| carried | in the record, not in the order, allowed | nothing; reported by `status` |

`seedling schema status` also marks an applied step as **applied out of order** where its position disagrees with the order, which is the trace a late step leaves once allowed.

### Schema run and schema check

- **Schema run.** What the daemon does once at start, before anything else uses the database. It is one `IMMEDIATE` transaction that reads the step record, performs legacy conversion if the database still has the old table, decides, applies every pending step in order with its record row, and commits. It is all or nothing, so any failure rolls back every step of the run and the conversion with them.
- **Schema check.** What every later open of the database by the same daemon does (the instance registry, observations, every operation and gate run). It reads the record and compares it with the build's order, without writing. A mismatch there means another Seedling changed the database under a running daemon, and the open fails.

The decision, in the order it is taken (the one function every caller goes through):

1. The record cannot be read: error. Never "nothing applied" (failure-modes §1; today's `.unwrap_or(0)` goes).
2. Legacy table present: convert, inside the run.
3. Any foreign step that is not carried: refuse, naming each, its `applied_by`, and the running version.
4. Any late step not allowed for this run: refuse, naming it and the applied step it would have to precede.
5. Apply every pending step in order, then commit.

### Allowance

- **Purpose.** The deliberate, recorded way past a refusal, for a database the operator or developer knows more about than the daemon can.
- **Actions.** `seedling schema allow <name>...` with the daemon stopped. For a late step, it runs a schema run that applies the named steps out of order (and everything pending after them). For a foreign step, it sets `allowed_foreign_at`, after which it is carried.
- **Over time.** A late step allowed once is simply applied; nothing persists beyond its position. A carried step stays carried until a build that knows it starts, which treats it as applied.

### Legacy step and legacy conversion

- **Legacy steps** are the 100 migrations shipped today, renamed nowhere: `v02.sql` to `v101.sql` become steps named `v02` to `v101`, listed first in the schema order in their current order, with v14, v20, v58 and v67 keeping their backfills.
- **Legacy conversion** is the one-time translation of a database's `schema_version` table into a step record, inside the first schema run of a build with this model:
  - Every legacy step numbered at or below the old table's highest version is recorded as applied, with its version as its position, because that is what the old runner believed and what the schema reflects. A legacy step with no old row gets an empty `applied_at`.
  - Each old row's hash is compared with a frozen table of the 100 released hashes, fixed in the code at the switchover and never recomputed from the current files (whose text may now change). An empty hash counts as matching. A row whose hash differs is recorded as the foreign step `v<n>-unreleased` instead of as `v<n>`, and the released `v<n>` is then pending or late.
  - A row numbered above 101 is recorded as the foreign step `v<n>`.
  - `schema_version` is dropped.
  - This is the last use of the old hash, for identity and not for tamper detection.

### Baseline (stage 4)

A step that stands for a run of retired steps. Its SQL creates the schema as it stands after them, and it names the steps it replaces. A database holding every replaced step counts the baseline as applied; one holding some but not all is refused with the release to upgrade through first. Fresh databases run the baseline and never run the retired steps.

## Stories

### S1. A contributor adds a schema change

Ana needs a `mesh_settings` table on her branch.

```
Ana                                     repository                         her dev VM
 |-- picks a name: mesh-settings          |                                   |
 |-- writes db/schema/mesh-settings.sql ->|                                   |
 |   (leading comment on why, -- spec:)   |                                   |
 |-- appends "mesh-settings" to ORDER --->|                                   |
 |-- cargo build ------------------------>| build reads ORDER, finds the file,|
 |                                        | generates the step table          |
 |-- cargo test ------------------------->| fresh in-memory db runs every     |
 |                                        | step in order; her data test uses |
 |                                        | open_through("v101")              |
 |-- just watch-run ---------------------------------------------------------->| schema run: mesh-settings
 |                                        |                                   | pending -> applied, position 102
```

Done means one new SQL file, one new line in ORDER, no edit to `db.rs`, and her dev database recording `mesh-settings` at position 102, applied by her build's version.
A name already taken fails the build with "step name mesh-settings is listed twice" or, if another branch chose it with different text, appears as a git add/add conflict on the file itself.
A `just schema-step <name>` recipe could create the file with its header comment and append the line; it is a convenience, not part of the model.

### S2. Two contributors' branches meet in the schema order (worked end to end)

This is the live collision on the remote today, replayed under the model after stage 1. Ana's branch `l11` adds `mesh-settings`; Ben's branch `r9` adds `held-postgres-databases`. Both started from main with `v101` as the last line of ORDER.

```mermaid
sequenceDiagram
    participant Ben as Ben (r9)
    participant Main as main
    participant Ana as Ana (l11)
    participant AnaDB as Ana's dev db
    Ben->>Main: merge: ORDER gains held-postgres-databases
    Ana->>Main: PR shows "conflicts in ORDER"
    Ana->>Ana: jj rebase -d main@origin, conflict in ORDER
    Ana->>Ana: keep main's line, then hers
    Ana->>Ana: cargo build and test (fresh db runs both, in merged order)
    Ana->>AnaDB: start daemon
    AnaDB-->>Ana: refused: held-postgres-databases is late
    Ana->>AnaDB: seedling schema allow held-postgres-databases
    AnaDB-->>Ana: applied at position 103, starts
    Ana->>Main: push; CI prefix check passes; merge
```

Step by step:

1. Monday. Each writes their step as in S1. Ben's dev database records `held-postgres-databases` at 102; Ana's records `mesh-settings` at 102. Neither position will ever be compared with the other's.
2. Tuesday. Ben's PR merges. Main's ORDER ends `v101`, `held-postgres-databases`.
3. GitHub marks Ana's PR as conflicting. Only ORDER conflicts; the two `.sql` files have different paths and merge cleanly.
4. Ana rebases. jj records the conflict and writes markers into ORDER:

   ```
   v101
   <<<<<<< Conflict 1 of 1
   %%%%%%% Changes from base to side #1
   +held-postgres-databases
   +++++++ Contents of side #2
   mesh-settings
   >>>>>>> Conflict 1 of 1 ends
   ```

   If she builds before resolving, the build fails with "ORDER holds conflict markers; keep the lines of the branch you are merging into, then yours", because a marker line is not a valid step name.
5. She resolves by the header's rule:

   ```
   v101
   held-postgres-databases
   mesh-settings
   ```

6. `cargo test` runs every step on a fresh database in the merged order. If her step had depended on something Ben's step changed (a rebuilt table, a renamed column, a configuration table that needs its change-tracking triggers per BKP), it fails here, on her branch, before any host sees the pair. This, not the edit, is what the conflict buys.
7. She restarts her daemon. Her database has applied `mesh-settings`; the build's order puts `held-postgres-databases` before it, and it is not applied, so it is late. The daemon refuses:

   ```
   fatal: cannot open database: schema step held-postgres-databases is not applied,
   but this database already applied mesh-settings, which comes after it.
   A database that ran these steps in the released order would differ from this one
   if the two steps touch the same tables.
   To apply it out of order on this database: seedling schema allow held-postgres-databases
   ```

8. The two steps touch unrelated tables, so she runs the command. Her record now holds `held-postgres-databases` at 103; `seedling schema status` marks it "applied out of order".
9. She pushes. `etc/ci/check-schema-order.sh` confirms main's ORDER is a prefix of hers. The PR merges.
10. The next release carries both. A host on the previous release has applied through `v101`; both new steps are pending and run in order, in one transaction. A fresh host runs everything in the same order. Every host built from a release has the same history.
11. Ben pulls main later. `mesh-settings` comes after everything his database has applied, so it is pending and runs with no prompt.

Done means one merged ORDER whose old lines are untouched, a passing prefix check, and no database anywhere that silently skipped a step or ran a different one under the same name.

### S3. An operator upgrades the package

```
apt upgrade
  -> dpkg unpacks new /usr/bin/seedling
  -> postinst: systemctl try-restart seedling.service
       -> old daemon stops (workloads keep running)
       -> new daemon: schema run
            record read; legacy conversion if needed; no foreign, no late
            pending steps applied in order, one transaction, commit
       -> rest of start-up (secret key, registry, reconciler, OI)
```

Done means the operator sees nothing beyond the usual restart, and types no command. The journal holds one line per applied step naming it, and a line for the run's total. A host several releases behind applies every intervening step in the same run.

### S4. A contributor whose dev database ran a branch's step switches to main

Ana has `mesh-settings` applied (S1) and checks out main to look at an unrelated bug before her branch merges.

```
Ana: jj new main; just watch-run
daemon: schema run
  record holds mesh-settings; main's ORDER does not -> foreign
  fatal: this database holds schema step mesh-settings, applied by Seedling 0.41.0,
         which this build (also 0.41.0, so another branch's build) does not have.
         To run this build on it anyway: seedling schema allow mesh-settings
Ana: sudo seedling schema allow mesh-settings --data-dir /opt/seedling
     -> mesh-settings carried
Ana: daemon restarts (watchexec), starts on main with an extra table it ignores
...
Ana: back to l11, rebased on main
daemon: mesh-settings is in the order and in the record -> applied; nothing to do
```

If main gained a step while she was away, step 7 of S2 follows.
If she would rather not carry the step, she starts from a fresh database; the model offers no undo because steps have no reverse.
If she had renamed her step on the branch after running it (say to `mesh-config`), `seedling schema rename mesh-settings mesh-config` relabels the record. `rename` refuses unless the old name is foreign to the running build and the new name is in its order and not yet applied, so it can only relabel a draft, never disguise a released step.

### S5. An operator whose daemon will not start because a step failed

0.42.0 brings `mesh-settings`, whose backfill trips a uniqueness constraint on data a few hosts hold.

```
postinst restarts seedling.service
daemon: schema run
  v101 applied; held-postgres-databases ok; mesh-settings fails
  transaction rolls back: database exactly as 0.41.0 left it
  fatal: schema step mesh-settings failed: UNIQUE constraint failed: mesh_settings.site
         No step of this run was kept; the database is as Seedling 0.41.0 left it.
         Seedling 0.42.0 retries on its next start.
systemd: restart after a growing delay (stage 3), same failure each time
workloads: keep running; the OI and web interface do not answer

operator: seedling-ctl status -> cannot connect
operator: journalctl -u seedling, or sudo seedling schema status
          -> 2 pending: held-postgres-databases, mesh-settings
             last applied v101 by (unrecorded)
operator, either:
  (a) apt install seedling=0.41.0  -> no foreign steps, starts as before
  (b) wait for 0.42.1, in which mesh-settings is edited to handle the data
      -> restart applies both, starts
```

Done means the operator never edits the database. Either option restores service without SQL, because the run was all or nothing and the fix is an edit to the failing step itself, which the old tamper check forbade.

### S6. An in-flight branch at the switchover

At stage 1, `l11` still has `db/migrations/v102.sql`, and Ana's dev database has an old `schema_version` row 102.

1. She rebases onto the stage 1 commit, moves her file to `db/schema/mesh-settings.sql`, deletes her `Migration` entry, and appends `mesh-settings` to ORDER.
2. Her first start converts the legacy table. Row 102 is above 101, so it becomes foreign step `v102`. `mesh-settings` is pending. The daemon refuses on the foreign step.
3. `seedling schema rename v102 mesh-settings` relabels it; the next start finds nothing to do.

`n11` and `m10`, which each hold a `v101.sql` with different text from main's, convert to foreign `v101-unreleased` plus a late `v101`; a rename and an allow clear them. Without stage 2's commands, each developer starts from a fresh database or runs the single `UPDATE` that DEVELOP.md would give.

## Hard cases

**Fresh database.** No record table, no legacy table. The run creates the record, applies every step in the schema order from `v02`, and commits. `v02.sql` today runs `DELETE FROM schema_version`, a table that no longer exists; that line is deleted, the first use of the freedom to edit a merged step.

**A database part way through.** A legacy database at v57 converts to `v02` to `v57` applied, then applies `v58` onwards in order in the same run. A database at some prefix of the named order applies the rest. Either way it ends identical to a fresh database's history, because releases only ever extend the order.

**Failure part way through a run.** One transaction for the whole run, as today, including legacy conversion. A failure leaves no step, no record row and no conversion behind, so the database is exactly as the previous Seedling left it and installing that version restores service. Per-step commits were weighed and declined, because they would make the error no more precise (the run already names the failing step) and would make a partly upgraded database that neither version can run. A deterministic failure repeats on every restart; the back-off is systemd's restart delay, which stage 3 makes grow to a cap (failure-modes §5), and the exit path is the journal line. No fault is filed, because the fault store is in the database that did not come up; Canopy sees the host fall silent. A long backfill rerun on every attempt is the cost of all-or-nothing, and is accepted.

**Two daemons, or many `DbHandle::open`s.** Only the daemon's first open runs the schema run; the instance registry, observations, operations and gate runs perform the schema check only, which writes nothing. The run takes the write lock before reading the record, so two daemons started together on one data directory serialise: the second either waits and finds nothing pending, or its 5-second busy timeout expires during a long run and it exits for systemd to retry. Two daemons sharing a data directory is still unguarded in general, and that is outside this card. The caddy and resolver raw opens neither run nor check; they come later in start-up, after the run.

**A database copied in from another host.** Treated by its record alone; the model has no notion of which host a database belongs to. From an older release, it upgrades as in S3. From a newer release, it has foreign steps and is refused, naming the versions. From a host that ran a branch build, it has foreign or late steps and is refused, naming them; `allow` and `rename` are the exits. A copy holding the legacy table converts like any other.

**A database from a newer Seedling.** Refused when it holds a step this build does not know, naming the step, the version that applied it, and the running version, as in "this database was written by Seedling 0.45.0, which applied schema step x that Seedling 0.44.0 does not have; install 0.45.0 or later, or allow x to run 0.44.0 on it at your own risk". Where the `applied_by` equals the running version the message says "another build of the same version". This departs from the assumption in one respect. A downgrade across releases that added no step is allowed, because the refusal is keyed on steps, not on a version high-water mark. The reasons are in "Declined and cut". The residue is a release that changes the shape of data in existing columns without a step; the convention that closes it is to ship an empty step with such a change, so older builds see a foreign step and refuse.

A pre-A9 Seedling opened on a converted database finds no `schema_version`, creates one, and tries to replay from v02 inside its single transaction. It fails on the first step that meets an existing object, rolls back, and exits. Nothing is damaged, but its message is misleading. Seedling is not yet in production, so this is documented in deploying.md rather than designed around.

**The four Rust-backed steps.** v14 and v20 use only uuid, jiff and sha2 and are stable. v58 and v67 call current crate code (`Bundle` and `leaf_facts`), so their result on an old database depends on the build running them. The model accepts that, because a step's text and code are no longer frozen, and pins it instead. A step whose backfill calls live crate code must have a test that builds a database through the step before it, seeds rows in the old shape, runs the rest, and asserts the result. v58 and v67 have such tests already (through v57, v58 and v66). A change to `Bundle` or `leaf_facts` that alters what those steps produce fails the test. From stage 1 the record's `applied_by` says which build ran each backfill, which legacy rows cannot. Stage 4's baseline removes both from every current build.

**A contributor resolves the schema order wrongly.**

| wrong resolution | caught by | when |
| --- | --- | --- |
| leaves conflict markers | the build: a marker is not a valid name, with a message naming the rule | first build |
| keeps only one side's line | the build: a step file with no line | first build |
| keeps a line twice | the build: duplicate name | first build |
| puts own line before main's | CI prefix check; if it reaches main anyway, every database that ran main's step refuses on a late step | PR CI |
| sorts or reorders older lines | CI prefix check | PR CI |
| renames a merged step | CI prefix check | PR CI |
| order right, but the two steps interact | fresh-database tests catch a step that fails; existing structural tests catch some obligations (the configuration-table trigger list); a data interaction neither shape tests is not caught | PR CI, partly |

The prefix check runs in three places, comparing a PR's ORDER against its base, each push to main against the previous main commit, and each release against the previous release tag. It is a CI script because a Rust test cannot see git history.

**A step edited after a database ran it.** The database keeps what it applied and never reruns it. For a merged step this is the intended effect of an edit that makes a failing step succeed, since hosts where it succeeded keep their result and hosts where it failed get the fix. For a draft step run on a dev or test database, the database holds the earlier draft for good. The `digest` lets `seedling schema status` report it, and nothing more.

## Where it lives in the product

### Repository

```
crates/core/src/runtime/db/schema/
  ORDER                      the schema order: header comment, then one name per line
  v02.sql ... v101.sql       legacy steps, file names unchanged, moved from db/migrations/
  v14.rs v20.rs v58.rs v67.rs
  mesh-settings.sql          a new step
crates/core/build.rs         reads ORDER and the directory, checks them, generates the step table
crates/core/src/runtime/db.rs   runner, decision, legacy conversion and its frozen hash table
etc/ci/check-schema-order.sh    the prefix check
```

The `SQL_V*` constants and the hand-written `MIGRATIONS` array go. Their `// spec:` citations move into the step files as `-- spec: ID#slug` comments, and `check-spec-citations.sh` learns `*.sql`. The directory is renamed from `migrations/` to `schema/` so the code's vocabulary matches the model's; `check-insert-or-replace.sh`'s exemption follows the path. Tests name steps (`open_through("v57")`) and stop asserting a literal count.

The build checks that ORDER parses, that every name is valid and unique, that no new name uses the reserved legacy prefix, that every listed name has exactly one `.sql` file, that every `.sql` and `.rs` file in the directory is listed, and that each `.rs` file has a `.sql` partner.

### Why a separate file and not the `MIGRATIONS` array

The array is the obvious candidate and is declined as the manifest. Each entry is five lines of near-identical Rust that git aligns poorly, so a conflict there is harder to read than two names. It sits in `db.rs`, a file of over a thousand lines that other work edits. A CI prefix check would have to parse Rust. Keeping it hand-written beside a separate ORDER file would create two lists that can disagree. A plain file read by a build script holds the order once, conflicts in two adjacent lines, is checked by a few lines of shell, and leaves `db.rs` untouched by anyone adding a step.

### Why order alone, with no chained hash

Atlas and reylo chain a hash through their manifest because their tool is the only writer and the hash detects hand edits. Here the contributor is the writer, and every fault a hash would detect is caught more directly, a missing or extra line by the build and a reordered or renamed line by the prefix check. A hash over step text would rebuild, in the repository, the immutability rule the card drops. A hash over names duplicates the names. And a hash line makes the conflict unreadable and unresolvable by hand, which would force a resolve command that Seedling does not otherwise need.

### Conflict resolution needs no command

The resolution is always the same mechanical edit, printed in the file's header and enforced by the build and CI, so no developer-side command is proposed. A git merge driver could do the edit, but GitHub's server-side merge does not run custom drivers and the edit is not where the value lies (see the weakest points).

### Commands

Subcommands of the daemon binary, `seedling schema ...`, run as root on the host with `--data-dir`. They belong on the daemon binary, not `seedling-ctl`, because they are needed exactly when the daemon is not running and the OI cannot answer.

| command | does |
| --- | --- |
| `seedling schema status` | Read-only, safe beside a running daemon. Running version; applied count and last applied step with its version; pending, late, foreign and carried steps; steps applied out of order; steps applied with a text different from this build's. |
| `seedling schema allow <name>...` | Daemon stopped. Applies the named late steps (and everything pending) in one run; marks the named foreign steps carried. Prints what it did. |
| `seedling schema rename <recorded> <new>` | Daemon stopped. Relabels a foreign record to a name in this build's order that is not yet applied. For drafts and the switchover. |

### Operator Interface and web interface

Nothing new. A running daemon has, by construction, applied its build's whole order, so `/server/status`'s `version` already identifies its schema. The states worth seeing (pending, late, foreign, a failed step) exist only while the daemon is not running, when neither the OI nor the web interface can answer. Since nothing is added to the OI or web interface, AGENTS.md's CLI rule asks for nothing beyond the host commands above. Carried steps on a running daemon are left to `schema status`.

### Specs and docs it would touch

- A new spec, `runtime/schema.md` (id `SCHM`), for the daemon's own database schema, covering the terms schema step and schema order; that each release's order begins with the previous release's whole order; that the runtime applies a build's missing steps at start, in order, before serving, all or nothing; the refusals for foreign and late steps and what their messages name; that an unreadable record is an error; the allowance; the `seedling schema` commands and their output. INFRA#database links to it. The file name `ORDER`, the build script, the record's column names and the transaction mode stay out of spec text.
- DEB#upgrade gains a note that an upgrade needs no operator action for the database, and a failed schema run leaves the database as the earlier version left it, so installing that version restores service. DEB also gets the unit's growing restart delay at stage 3.
- AGENTS.md: the "NEVER edit or delete an existing migration block" rule is replaced by "append a new step to ORDER; never remove, reorder or rename a line that has reached main; edit a merged step only to make it succeed or to keep it compiling", and `check-schema-order.sh` joins the list of checks to run.
- DEVELOP.md: adding a step, resolving ORDER, the refusals a dev database can meet.
- docs/deploying.md: a daemon that will not start after an upgrade, and downgrade.

## Vocabulary

| term | means | avoids |
| --- | --- | --- |
| schema step | one change to the daemon's own database | "migration", which in the specs means an app's database migration run by a gate (GATE, GRUN, CTL, RT, RCN, PGDB) or the secret-storage move (SEC#migration) |
| step name | a step's identity | "version", already the Seedling version and definition versions |
| schema order | the order of all steps, held in ORDER | "sequence", already `change_seq` (BKP) and SQLite's own sequence table; "lock", which suggests a lock |
| step record | what a database holds about the steps it applied | "history", already HIST's histories |
| schema run, schema check | the applying open at start, and every other open | "upgrade", already DEB's package upgrade and app upgrades |
| pending, late, foreign, carried | a step's state for this build and this database | "missing" and "unknown", which read like "could not determine" |
| backfill | the Rust part of a step | already the code's word; kept |
| baseline | a step standing for retired steps | |

Operator-visible text (the journal, `seedling schema` output, deploying.md) says "schema step" every time. An operator who runs an app with gate migrations would otherwise read "migration failed" as their app's failure. The word "migration" survives only in historical commit messages.

## Declined and cut

- **The `MIGRATIONS` array as the manifest**, and a hand-written array beside a manifest. Reasons above.
- **A chained hash in the schema order.** Reasons above.
- **Any check that a step's text is unchanged.** The card drops it. The `digest` is recorded and reported, never enforced.
- **Dates or numbers in step names.** They suggest an order that is not the order.
- **A refusal keyed on a version high-water mark.** Seedling bumps its version on every release PR merge, so a developer switching to a branch cut before the bump would be refused on a database whose schema is identical. It would also block the cheapest operator rollback, from a broken release that changed no schema. Keying on steps refuses exactly when the schema differs and still names both versions. The empty-step convention covers data-shape changes.
- **Debug builds applying late steps and carrying foreign ones automatically.** Tempting for the dev loop, but it makes dev databases and released ones obey different rules, and branch builds on test hosts are not always debug builds. The refusal prints the one command that clears it.
- **Judging a late step safe automatically** by replaying both orders on in-memory databases and comparing catalogues. It needs a catalogue diff the daemon does not have, compares empty databases only, and is the job the merge conflict and fresh-database tests already do before merge.
- **Reverse steps** and any undo.
- **Per-step transactions.** Reasons under "Failure part way through a run".
- **A persisted log of failed attempts and a fault for a failed run.** The database that would hold them is the one that did not come up; the journal holds the error and `status` names the next step.
- **A degraded daemon** serving the OI while its schema run fails. Useful, but a mode of its own for INFRA#unavailable-backends, not part of how steps are ordered.
- **Anything in the OI, web interface or `seedling-ctl`.**
- **A developer command or merge driver for resolving ORDER.**
- **Adopting a crate.** None surveyed combines named identity, a manifest order and a backfill with a live connection; rusqlite_migration, the only rusqlite one, is ordinal by position.
- **Bringing the resolver's own `CREATE TABLE IF NOT EXISTS resolver_state` into the order.** Worth a card; not this one.
- **A lock against two daemons on one data directory.** Outside this card.

## Stages

1. **Named steps and the schema order.** Rename the directory; write ORDER with `v02` to `v101`; generate the step table at build time with its checks; replace `schema_version` with the step record and legacy conversion (with the frozen hash table); the decision function with both refusals; one `IMMEDIATE` run at start and checks on every other open; drop `verify_migrations` and its panic; delete `DELETE FROM schema_version` from `v02.sql`; tests by name; `check-schema-order.sh` in CI; the SCHM spec; AGENTS.md and DEVELOP.md. The four in-flight branches move to names (S6). Useful alone, because collisions end and every database either matches the released history or is refused by name. The exits from a refusal are a fresh dev database or one documented `UPDATE`.
2. **`seedling schema status`, `allow` and `rename`.** Turns each refusal into one command and gives operators a way to see the state with the daemon down; deploying.md. Useful alone, and small.
3. **A growing restart delay for `seedling.service`**, capped at about a minute, so a failing run backs off rather than retrying every 5 seconds. Packaging only; DEB.
4. **Baseline**, once every database Seedling may meet is past `v101`. One `baseline` step creates the schema as of `v101` and names `v02` to `v101` as replaced; their files go and their names move to a retired list. Fresh databases stop running a hundred steps, and v58 and v67's dependence on live crate code leaves every current build. Like Django's `replaces`, it needs a release that carries both before the old files can go.

The 100 shipped migrations stay exactly as they are through stages 1 to 3, as steps `v02` to `v101` with their file names, their order and their backfills. Live databases holding `schema_version` rows convert on their first start of a stage 1 build, inside that start's all-or-nothing run.

## Where this direction is weakest

**Every pair of branches that both add a step conflicts, even across unrelated tables.** Conceded in full, and the full cost is worse than "it takes seconds". The edit takes seconds. The resolution is always mechanical, so the human adds no information by making it. What the conflict buys is the forced rebase: the late branch is rebuilt and retested with the other step in front of it before it can merge. Every other branch carrying a step pays that rebase and a full CI run each time one of them merges. With several agent-driven cards in flight (four branches carry a migration on the remote today), merges of step-carrying branches serialise into a queue, and the last one in may rebase three times. GitHub's "require branches to be up to date" would force the same retest for every branch, which is the fair comparison. The model's answer is that it confines the cost to branches that change the schema, which are the branches where an untested interaction can break a host. Today's scheme already conflicts in the same cases, and its resolution (renumbering) breaks every database that ran the branch.

**Dev databases meet refusals routinely.** Whenever main gains a step while a branch with its own step is running on a dev database, the next start refuses on a late step, and the developer must decide alone, with no tool, whether the two steps are independent. The model chooses an explicit command over silent divergence, and the friction is the price.

**A name says nothing about the text.** A dev or test database that ran an early draft of a step keeps that draft, and nothing stops it. The `digest` reports it on request; it does not prevent it.

**Downgrade without a step passes.** Keying refusals on steps leaves a release that changes data shapes without a step free to be rolled back onto data it cannot read. The empty-step convention depends on contributors remembering it.

**The append-only property rests on CI.** A push to main that bypasses CI could reorder or rename lines. Hosts that already ran the affected steps would then refuse loudly rather than diverge, so the failure is visible, but it would be visible on hosts rather than in review.
