---
status: draft
---

# A9: a new approach to the daemon's own database schema

Replace the numbered migration list with named schema steps whose order lives in one small append-only file, and a per-database ledger of what it has applied.

## Concept model

Six concepts carry the whole model: a **schema step**, the **schema order** that says what runs before what, the **schema ledger** each database keeps, the **schema run** at daemon start, the **schema check** every other open performs, and the two states a comparison can produce that stop or mark a start, **foreign** and **late**.

The word "migration" is not used for any of this, in specs, code, logs or commands. In the specs it already means an app's own database migration run through a gate (GATE, GRUN, CTL, RT, RCN, PGDB) or the secret-storage move in SEC#migration, and an operator reading "migration failed" in the journal would reasonably go looking at their app. "Schema" is always written with "step", because GATE defines a gate as "a named step an app declares". The schema has no version.

```
          repository (one per build)                  database (one per host)
 +-------------------------------------+       +-----------------------------+
 |  schema order (one file)            |       |  schema ledger              |
 |    v02                              |       |    one row per applied step |
 |    ...                              |       |    name, position,          |
 |    v101                             |       |    applied_at, applied_by,  |
 |    held-postgres-databases          |       |    digest                   |
 |    mesh-settings  ------names---+   |       +--------------^--------------+
 +---------------------------------|---+                      |
 |  schema steps                   v   |   schema run         |
 |    <name>.sql [+ <name>.rs]         |---(daemon start)-----+
 +-------------------------------------+   schema check (every other open, reads only)
                                           applied / pending / late / foreign
```

### Schema step

**Purpose.** One change to the daemon's own database, to its schema, its data or both, that every database receives exactly once.

**State.** A **step name** chosen by its author alone, one SQL file, and a Rust **backfill** beside it where SQL alone cannot do the work (as v14, v20, v58 and v67 do today). The name is lowercase ASCII letters, digits and hyphens, starting with a letter; a name starting with `v` and a digit is reserved for the legacy steps. The name carries no order and no date. A date would suggest file order is run order, and here the order file decides.

**Actions.** A contributor writes the file and appends the name to the schema order. Before merge the step is mutable in every respect. After merge its name and its place are fixed, and its text may still be edited, under a house rule in AGENTS.md rather than a check: edit a merged step only to make it succeed where it failed on real data, or to keep it compiling, and write a new step for anything else.

**Over time.** Draft, then merged, then released, then much later retired into a schema baseline. A step may be empty, which is how a release that changes the shape of data without changing the schema marks every database it touched, so that an older build refuses it.

**Relations.** Every step appears exactly once in the schema order, and at most once in any ledger.

### Schema order

**Purpose.** The one place the order lives, and the one place two branches adding steps have to meet. Not a "manifest", which is taken by image and definition manifests, and not a "lock", which would suggest a lock.

**State.** A plain file beside the steps, a short comment header giving the resolution rule, then one step name per line, first to last. Order alone, no hashes. The build generates the Rust table of steps from it, so nothing else holds an order.

**Actions.** A contributor appends a line. A contributor whose branch conflicts resolves it by the header's rule, which is always the same mechanical edit: keep every line of the branch you are merging into, in its order, then your own after them. The build reads it, and CI checks it against the branch being merged into.

**Over time.** Append-only on main. Releases are cut only from main, so every release's order begins with the whole of the previous release's order, and that is the property hosts depend on. No chained hash: every fault a hash would catch is caught more directly by the build (a missing line, an extra file, a duplicate) or by the prefix check (a reordered or renamed line), and a hash line would make the conflict unresolvable by hand.

### Schema ledger

**Purpose.** What one database knows about its own history: enough to decide what to apply, and enough to refuse what it cannot judge. It replaces the `MAX(version)` high-water mark, under which a database holding a row for N skips every step numbered N or below whether or not it ran.

**State.** One row per applied step: the step name (unique), this database's own position for it, when it was applied, the Seedling version that applied it, and a digest of the step's text as applied, covering the backfill source as well as the SQL. Legacy rows keep their old version numbers as positions and have no time and no version, shown as unknown and never as a date or a version.

**Actions.** Written by the schema run, in the same transaction as the step it describes. Read at every open. Nothing updates or deletes a row, and no command edits one.

**Over time.** Grows by one row per step and travels with the database file. An unreadable ledger is an error, never "nothing applied"; today's `.unwrap_or(0)` goes with it.

The digest gates nothing. It exists so the status command can say "this database applied an earlier text of `mesh-settings` than this build carries", which would otherwise be unanswerable. The card drops enforcement of unchanged text, and the model keeps the evidence.

"Ledger" is free in the specs, where "record" appears over 300 times as a plain word and would not read as a term.

### Schema run

**Purpose.** Bring the database up to date at daemon start, with no operator step.

**Action.** One `IMMEDIATE` transaction, taken before the ledger is read, that decides and applies. The decision is one function every caller goes through, in this order:

1. The ledger cannot be read: error.
2. The legacy table is present: convert it, inside this transaction.
3. Any foreign step: refuse, naming each one, the version that applied it, and the running version.
4. Apply every pending step in the order's order, late ones included, each with its ledger row.
5. Commit.

**Over time.** Runs at every daemon start, and on almost all of them reads two small sets and writes nothing. It is all or nothing, so a failure rolls back every step of the run and the legacy conversion with it, and the database is left exactly as the previous version left it.

### Schema check

**Purpose.** Every other open of the database by the same daemon (the instance registry, observations, every operation, every gate run) must apply nothing and must not run on a schema it does not understand.

**Action.** Reads the ledger, compares it with the build's order, writes nothing, and fails the open on a mismatch. In a healthy daemon it always passes, because the start-up run has already brought the database up to date. A failure means another Seedling changed the database under a running daemon.

The caddy and resolver raw opens neither run nor check; they come later in start-up, after the run.

### Foreign and late

These are states a comparison produces, never stored.

| state | meaning | what happens |
| --- | --- | --- |
| applied | in the order and in the ledger | nothing |
| pending | in the order, not in the ledger, after every applied step | applied by the run |
| late | in the order, not in the ledger, before some applied step | applied by the run, recorded at its position, logged at info |
| foreign | in the ledger, not in the order | the start is refused |

**Foreign** is the sharper form of the settled rollback answer. The daemon refuses to start, naming the step, the version that applied it and the running version, and there is no command, flag or debug-build exception that gets past it. A flag shipped in every release binary would be used on production the first time a rollback was refused, which restores today's behaviour of running on an unknown schema.

**Late** can only arise on a database that ran a build off main's line, because the order is append-only on main. That means a branch build, and those databases are development and prototype databases. The run applies the step, records that its position disagrees with the order, and logs it once; the status command marks it applied out of order. Refusing instead would fire at every rebase and ask the developer to judge step independence alone with no tool, which turns into a command run by rote.

"Pending" is only ever written qualified, as "pending schema step", because `Pending` is already an instance lifecycle state and a cancellation state in the specs.

### Legacy steps and legacy conversion

Transitional, and gone when the schema baseline lands.

The 100 shipped migrations become steps `v02` to `v101`, same files, same order, listed first in the schema order, with v14, v20, v58 and v67 keeping their backfills. Legacy conversion turns a database's old `schema_version` table into a ledger inside the first schema run of a build with this model: every legacy step at or below the old table's highest version is recorded as applied with its version as its position, each old row's hash is compared with a frozen table of the 100 released hashes fixed at the switchover (an empty hash counts as matching), and the old table is dropped. This is the last use of the old hash, for identity and not for tamper detection.

A row the conversion cannot place, either a hash that differs from the released one or a version above 101, stops the conversion and the start, naming the version. No name is invented for it, and no command relabels it. The only databases this can happen to are the four open branches' development databases, which are reset.

## Stories

### A contributor adds a schema change

Ana needs a `mesh_settings` table on her branch.

```
Ana                                    repository                     her dev VM
 |- picks a name: mesh-settings          |                               |
 |- writes schema/mesh-settings.sql ---->|                               |
 |  (leading comment on why, -- spec:)   |                               |
 |- appends the name to the order ------>|                               |
 |- cargo build ------------------------>| reads the order, finds the    |
 |                                       | file, generates the table     |
 |- cargo test ------------------------->| fresh database runs every     |
 |                                       | step in order                 |
 |- just watch-run --------------------------------------------------->  |
 |                                       |      schema run: mesh-settings pending
 |                                       |      -> applied, position 102
```

Done is one new SQL file, one new line in the order, no edit to `db.rs`, and her development database holding `mesh-settings` at position 102 with her build's version against it. A name already taken fails the build with "step name mesh-settings is listed twice", or, if another branch chose the same name with different text, appears as a git add/add conflict on the file itself.

### Two contributors' branches meet, end to end

The live collision on the remote today, replayed under the model. Ana's branch `l11` adds `mesh-settings`; Ben's branch `r9` adds `held-postgres-databases`. Both started from main with `v101` as the last line.

```mermaid
sequenceDiagram
    participant Ben as Ben (r9)
    participant Main as main
    participant Ana as Ana (l11)
    participant AnaDB as Ana's dev database
    Ben->>Main: merge: the order gains held-postgres-databases
    Main-->>Ana: PR shows a conflict in the order file
    Ana->>Ana: rebase onto main, conflict in the order file
    Ana->>Ana: keep main's line, then hers
    Ana->>Ana: cargo build and test (fresh database runs both, merged order)
    Ana->>AnaDB: restart daemon
    AnaDB-->>Ana: held-postgres-databases applied late, position 103, logged
    Ana->>Main: push; CI prefix check passes; merge
```

1. Monday. Each writes their step. Ben's database records `held-postgres-databases` at 102, Ana's records `mesh-settings` at 102. Neither position is ever compared with the other's.
2. Tuesday. Ben's PR merges. Main's order ends `v101`, `held-postgres-databases`.
3. GitHub marks Ana's PR as conflicting. Only the order file conflicts; the two SQL files have different paths and merge cleanly.
4. Ana rebases, and the conflict markers land in the order file. If she builds before resolving, the build fails with "the schema order holds conflict markers; keep the lines of the branch you are merging into, then yours", because a marker line is not a valid step name.
5. She resolves by the header's rule, leaving `v101`, `held-postgres-databases`, `mesh-settings`.
6. `cargo test` runs every step on a fresh database in the merged order. If her step had depended on something Ben's changed, a rebuilt table, a renamed column, a configuration table needing its change-tracking triggers, it fails here, on her branch, before any host sees the pair. This, not the edit, is what the conflict buys.
7. She restarts her daemon. `held-postgres-databases` is missing but sits before an applied step, so it is late. It is applied, recorded at position 103 and logged at info. No command, no reset.
8. She pushes. The prefix check confirms main's order is a prefix of hers, and the PR merges.
9. The next release carries both. A host on the previous release applies both pending steps in order, in one transaction. A fresh host runs everything in the same order. Every host built from a release has the same history.
10. Ben pulls main later. `mesh-settings` comes after everything his database has applied, so it is pending and runs with no prompt.

Done is one merged order whose old lines are untouched, a passing prefix check, and no database anywhere that silently skipped a step or ran a different one under the same name.

### An operator upgrades the package

```
apt upgrade
  -> dpkg unpacks the new binary
  -> postinst: systemctl try-restart seedling.service
       -> old daemon stops (workloads keep running)
       -> new daemon: schema run
            ledger read; legacy conversion if needed; no foreign step
            pending steps applied in order, one transaction, commit
       -> rest of start-up (secret key, registry, reconciler, OI)
```

Done is an operator who sees nothing beyond the usual restart and types no command. The journal holds one line per applied step and a line for the run. A host several releases behind applies every intervening step in the same run.

### A contributor's development database ran a branch's step, then switches to main

Ana has `mesh-settings` applied and checks out main to look at an unrelated bug before her branch merges.

```
Ana: jj new main; just watch-run
daemon: schema run
  ledger holds mesh-settings; main's order does not -> foreign
  fatal: this database holds schema step mesh-settings, applied by Seedling
         0.41.0 (another build of the same version), which this build does
         not have. There is no way to run this build on this database.
Ana, either:
  (a) go back to l11, or a branch holding the step          -> starts
  (b) wait for l11 to merge; main then carries the step     -> starts
  (c) start from a fresh development database               -> starts
```

Done is a contributor told exactly which step and why, with no database running on a schema its build does not know. This story is one reset dearer than it would be with an override command, and that is the price of having no way past a foreign step.

### An operator whose daemon will not start because a step failed

A release brings `mesh-settings`, whose backfill trips a uniqueness constraint on data a few hosts hold.

```
postinst restarts seedling.service
daemon: schema run
  held-postgres-databases ok; mesh-settings fails
  transaction rolls back: the database is exactly as 0.41.0 left it
  fatal: schema step mesh-settings failed: UNIQUE constraint failed ...
         No step of this run was kept.
systemd: restarts after a growing delay, same failure each time
workloads: keep running; the OI and web interface do not answer

operator: seedling-ctl status             -> cannot connect
operator: journalctl -u seedling, or
          sudo seedling schema status     -> 2 pending steps, last applied v101
operator, either:
  (a) install the previous version  -> no foreign step, starts as before
  (b) wait for the fix release, where the step itself is edited to cope
                                    -> restart applies both, starts
```

Done is an operator who never edits the database. Either route restores service without SQL, because the run was all or nothing and the fix is an edit to the failing step, which today's tamper check forbids. No fault is filed, because the fault store is in the database that did not come up; the journal and the offline command are the reporting path, and Canopy sees the host fall silent.

### An operator rolls back to an older Seedling

```
host ran 0.42.0, which applied two steps; operator installs 0.41.0
 0.41.0 schema run: both steps are foreign
   fatal: this database was written by Seedling 0.42.0, which applied schema
          steps mesh-settings and held-postgres-databases that this build
          (0.41.0) does not have. Install 0.42.0 or later.
 operator: install 0.42.0 -> starts
```

A rollback across a release that added no step starts, because the refusal is keyed on steps and not on a version high-water mark. With several releases a day, most of them carrying no step, a version-keyed refusal would block nearly every rollback and would refuse a developer switching to a branch cut before a version bump. A release that changes the shape of data in existing columns without a schema change ships an empty step, so an older build sees a foreign step and refuses.

## Hard cases

- **Fresh database.** No ledger, no legacy table. The run creates the ledger, applies every step in order from `v02`, and commits. `v02.sql` today runs `DELETE FROM schema_version`, a table that no longer exists, so that line is deleted: the first use of the freedom to edit a merged step.
- **A database part way through.** A legacy database at v57 converts to `v02` to `v57` applied, then applies `v58` onwards in the same run. A database at some prefix of the named order applies the rest. Either way it ends with the same history as a fresh database, because releases only ever extend the order.
- **Failure part way through a run.** One transaction for the whole run, legacy conversion included, so nothing survives a failure and installing the previous version restores service. Per-step commits are declined: they make the error no more precise (the run already names the failing step) and leave a part-upgraded database neither version can run. A deterministic failure repeats on every restart; the back-off is systemd's restart delay, growing to a cap, and the exit path is the journal line. A long backfill rerun on every attempt is the cost of all-or-nothing, and is accepted.
- **Several opens at once.** Only the daemon's first open runs; every other open checks and writes nothing. The run takes the write lock before reading the ledger, so two daemons started together serialise: the second either waits and finds nothing pending, or its five-second busy timeout expires during a long run and it exits for systemd to retry. Two daemons sharing a data directory is still unguarded in general, which is outside this card.
- **A database copied in from another host.** Treated by its ledger alone; the model has no notion of which host a database belongs to. From an older release it upgrades as on its home host. From a newer release, or from a host that ran a branch build, it holds foreign steps and is refused by name, and there is no way past that. One holding the legacy table converts like any other.
- **A database from a newer build.** Refused on its foreign steps, naming the step, the version that applied it and the running version. Where the recorded version equals the running one the message says "another build of the same version".
- **A pre-A9 binary meeting a converted database.** It finds no `schema_version`, creates one, and tries to replay from `v02` inside its single transaction. It fails on the first step that meets an existing object, rolls back and exits, so nothing is damaged, but its message is misleading. If the schema baseline is taken at the switchover this case disappears, because every database the model meets is already at `v101`. If the baseline is deferred, a deliberate marker that makes pre-A9 binaries refuse comes into stage 1 rather than relying on the old runner failing part way.
- **A human-edited database.** Not detected. The ledger is believed, so a hand-added table is invisible, and a deleted ledger row shows up as a step failing on an object that already exists. This is stated plainly rather than left implied; detecting hand edits is a different piece of work with its own cost.
- **The four Rust-backed steps.** v14 and v20 use only uuid, jiff and sha2 and are stable. v58 and v67 call current crate code (`Bundle` and `leaf_facts`), so their result on an old database depends on the build running them. The model pins that rather than forbidding it. The written rule for a new Rust-backed step is: write rows with the step's own SQL, against the schema as of its place, and call crate code only for derivations the running binary must agree with. The matching obligation is a test that builds a database through the step before, seeds rows in the old shape, runs forward and asserts the result. v58 and v67 have such tests already, and a change to `Bundle` or `leaf_facts` that alters what they produce fails them. The ledger's recorded version says which build ran each backfill, which legacy rows cannot. The schema baseline removes both from every current build.
- **A step that rebuilds a table carrying triggers.** The commonest way two steps interact. v67 says a step rebuilding `tls_certificates` must recreate its trigger, and v89 put 81 change-tracking triggers on every configuration table for BKP. A step that adds or rebuilds a configuration table has to add or recreate them, and the existing test listing every such table is what catches it after a merge, on the branch that rebased last.
- **A failed schema check on a later open.** Open. What it does to the operation or gate run that made it is not settled by any direction. By the house rule it is an error log and a fault, but that needs deciding rather than assuming.
- **A step backported to a release line.** Open. It would arrive late on a release host, which under the late policy here means applied and recorded out of order on a production database. Today Seedling ships from main only, so the case does not arise; if release lines start, the model needs a stated answer.

## Where it lives

### Repository

```
crates/core/src/runtime/db/schema/
  (the order file)           header comment, then one name per line
  v02.sql ... v101.sql       legacy steps, file names unchanged
  v14.rs v20.rs v58.rs v67.rs
  mesh-settings.sql          a new step
crates/core/build.rs         reads the order and the directory, checks both,
                             generates the step table
crates/core/src/runtime/db.rs  the run, the decision, legacy conversion
etc/ci/check-schema-order.sh   the prefix check
```

The `SQL_V*` constants and the hand-written `MIGRATIONS` array go, and their `// spec:` citations move into the step files as `-- spec:` comments, which `check-spec-citations.sh` learns to read. The directory is renamed from `migrations/` to `schema/`, and `check-insert-or-replace.sh`'s existing exemption follows the path. Tests name steps and stop asserting a literal count.

The build checks that the order parses, that every name is valid and unique, that no new name uses the reserved legacy prefix, that every listed name has exactly one SQL file, that every file in the directory is listed, and that each backfill has its SQL partner.

The order is a separate file rather than the `MIGRATIONS` array because each array entry is five lines of near-identical Rust that git aligns poorly, it sits in a file of over a thousand lines that other work edits, and a prefix check would have to parse Rust. Keeping the array beside a separate order file would create two lists that can disagree.

### What a contributor adds

One SQL file, one line in the order file, and a test where the step has a backfill or transforms data. Nothing else, and no helper is part of the model, though a `just` recipe that creates the file and appends the line would be a reasonable convenience.

### Commands

`seedling schema status`, a subcommand of the daemon binary run as root with `--data-dir`. It is read-only, safe beside a running daemon, and usable with the daemon down, which is exactly when it is needed. It prints the running version, the applied count and the last applied step with its version, the pending, late and foreign steps, the steps applied out of order, and the steps whose text differs from this build's.

Nothing goes in the Operator Interface or the web interface, and so, by the CLI rule, nothing in `seedling-ctl` either. A running daemon has applied its build's whole order by construction, so `/server/status`'s version already identifies its schema, and the states worth seeing exist only while the daemon is not running, when neither the OI nor the web interface can answer.

No command applies, skips, forgets, relabels or edits a ledger row. Each would be a way to declare a database to be in a state it is not in.

### CI

One shell script comparing the order file against its base: a prefix check, run on pull requests, in the merge queue and on pushes to main. It is a shell script rather than a Rust test because it needs git history. The append-only property rests on it, so a push to main that bypasses CI could reorder or rename lines; hosts that already ran the affected steps would then refuse loudly rather than diverge, which makes the failure visible on hosts rather than in review.

### Specs

A spec of its own for the daemon's schema, linked from INFRA#database in `.workhorse/specs/runtime/infrastructure.md`, so the terms have a home: schema step and schema order; that each release's order begins with the previous release's whole order; that the runtime applies a build's missing steps at start, in order, before serving, all or nothing; the refusal on a foreign step and what it names; that a late step is applied and recorded; that an unreadable ledger is an error; the status command. The file name, the build script, the column names and the transaction mode stay out of spec text.

DEB#upgrade gains a note that an upgrade needs no operator action for the database and that a failed run leaves it usable by the earlier version, plus the unit's growing restart delay. Outside the specs, AGENTS.md's "NEVER edit or delete an existing migration block" rule is replaced, `check-schema-order.sh` joins the list of checks to run, `docs/failure-modes.md` stops saying "migration" for the daemon's own schema, and `docs/deploying.md` and `docs/dev-vm.md` gain the refusal and failure stories.

## Declined and cut

- **Direction A, dated identity with a release fence.** Its stamp fuses identity with order and then needs the fence to make the fusion safe, and the fence assumes rare releases.
- **Direction C, reconciled schema.** It would put 1,500 to 2,000 lines of owned schema-diff and table-rebuild code on every host's start-up path, with a fixture database per release, to fix a problem that is about identity; and it asks an operator to clear a blocking stray from a production database by hand.
- **The allowance, the carried state and a rename command.** Cut on the way. The allowance was one concept doing two jobs, applying a late step and tolerating an unknown one, and each job has a better answer: apply late steps, and never tolerate a foreign one. With both, carried has nothing to name and rename has nothing to relabel.
- **Any check that a step's text is unchanged.** The card drops it. An edit check that compares the schemas old and new text produce brings enforcement back in a softer form, needs a schema comparison in CI, and by its own account does not see data. The house rule is the proportionate answer, and the digest stays as information.
- **A chained hash in the order file.** It would duplicate what the build and the prefix check already catch, and make the conflict unresolvable by hand.
- **Dates or numbers in step names.**
- **A flag, command or debug-build exception past a foreign step.**
- **Reverse steps, per-step transactions, and a persisted log of failed attempts.**
- **Anything in the OI, the web interface or `seedling-ctl`.**
- **Adopting a crate.** None surveyed combines named identity, a file-held order and a backfill with a live connection.
- **The resolver's self-created `resolver_state` table.** Worth a card, not this one.
- **A lock against two daemons on one data directory.** Outside this card.

## Stages

1. **Named steps, the order and the ledger.** Rename the directory, write the order with `v02` to `v101`, generate the step table at build time with its checks, replace `schema_version` with the ledger and its conversion, the decision function with the foreign refusal and the late policy, one run at start and checks on every other open, drop `verify_migrations` and its panic, delete `DELETE FROM schema_version` from `v02.sql`, tests by name, the prefix check in CI, the spec, AGENTS.md and DEVELOP.md. The four in-flight branches move to names. Useful alone: collisions end, and every database either matches the released history or is refused by name.
2. **`seedling schema status`.** Gives operators and contributors a way to see the state with the daemon down, and the docs that point at it. Small and useful alone.
3. **A growing restart delay for the unit**, capped at about a minute, so a failing run backs off rather than retrying every five seconds. Packaging only.
4. **The schema baseline**, folding `v02` to `v101` into one step that creates the schema as of `v101` and names the steps it replaces. A database holding every replaced step counts the baseline as applied; one holding some but not all is refused with the release to upgrade through first. Fresh databases stop running a hundred steps, and v58's and v67's dependence on live crate code leaves every current build. The open question below asks whether this is stage 4 or part of stage 1.

## Glossary

| term | means |
| --- | --- |
| schema step | one change to the daemon's own database |
| step name | a step's identity, chosen by its author, carrying no order |
| schema order | the file holding every step name in the order every database applies them |
| schema ledger | one database's record of the steps it has applied |
| schema run | what the daemon's first open does: applies what is missing, in one transaction |
| schema check | what every other open does: compares and writes nothing |
| pending schema step | in the order, not yet applied here |
| late | a pending step that belongs before one already applied |
| foreign | in the ledger, not in this build's order; the start is refused |
| backfill | the Rust part of a step |
| legacy step | one of the 100 migrations shipped before this model |
| schema baseline | one step standing for a run of retired steps |

## Open questions

- [ ] **Which direction.** Assumed: the recommended one, direction B's frame with five changes taken from A, as rendered above.
- [ ] **Whether the 100 existing migrations fold into one schema baseline at the switchover.** Assumed: yes. It removes legacy conversion, the frozen hash table, the pre-A9 binary question and v58's and v67's dependence on current code in one move, at the price of refusing any database not already at `v101`. If the answer is to defer it, direction A's deliberate marker for pre-A9 binaries comes into stage 1, rather than relying on the old runner failing part way through a replay.
- [ ] **Whether refusal keys on the schema or on the version number.** Assumed: on the schema, so a rollback across a release that added no step starts, with the empty-step convention covering a release that changes data shapes without a schema change. If the literal reading of the settled rollback answer is wanted instead, add one row recording which Seedling last wrote the database, and nothing else.
- [ ] **What a failed schema check on a later open does to the operation or gate run that made it.** Left open by every direction. By the house rule it is an error log and a fault, which needs confirming and specifying.
- [ ] **A step backported to a release line.** Left open by every direction, and not a live case while Seedling ships from main only. Under the late policy it would be applied and recorded out of order on a production host, which is a weaker promise than the model makes elsewhere.

## Trade-offs

- **Seedling keeps its own runner.** Settled by the person. No surveyed crate fits: sqlx cannot run a Rust step, refinery keys on integers and refuses out-of-order steps by default, and rusqlite_migration's identity is a position, which is worse than today. The four Rust-backed steps need a backfill holding the live connection inside the run's transaction, which is the thing none of them offer. What is left to own is a decision function, one transaction and a build script.
- **The daemon refuses to start on a newer database.** Settled by the person. The model sharpens it to refusing on a step the build does not have, which refuses exactly when the schema differs, and names both versions either way.
- **A late step is applied, not refused.** My call, and the one place the model departs from direction B as drafted. A refusal would fire at every rebase and cost a database reset each time, and the affected databases are only branch builds, since a database following main never meets a late step under an append-only order. If branch builds start running on test hosts holding data someone wants, this is the call to revisit.
- **Direction B's frame over direction A's.** The trade is B's git conflict on every concurrent pair against A's release fence. A's case rests on the fence being rare, and the repository tagged 21 releases in December 2026, five of them on 25 December, because the release PR follows pushes to main. At that cadence a release ships shortly after almost every step merges, so the fence fires on an open branch roughly every second time, which is about half as often as B's conflict but costs more per event: it is found by a check rather than by the PR, and the fix changes the step's identity, so every database that ran it holds a foreign step. B's conflict is also not a new cost, since the `MIGRATIONS` array and the literal `MAX(version)` assertions conflict today; what B removes is the damage the resolution does.
- **Direction C declined.** Its cost is an engine the team maintains and must trust with every row, plus a fixture database per release, for a problem about identity. Its own count says 42 of the 100 shipped migrations would still have needed hand-written notices or one-shots, and those one-shots run against whatever the schema has become, so a host skipping releases meets combinations no author saw.
- **No override past a foreign step.** The cost is one reset in the story where a contributor switches to main with a branch step applied. The alternative is a flag in every release binary, which would be used on production the first time a rollback is refused.
- **Order held in a file, not derived.** The cost is that two branches adding steps always conflict, even across unrelated tables, and the last of several step-carrying branches may rebase more than once. What it buys is a single agreed order with stable identities and no coupling to releases, and the forced rebase that tests the combined order before merge.
