# Round 1 critique: states and edges

Lenses: hard cases and the ones not listed; the model's place in the product beyond this card.
Judged against `docs/failure-modes.md`, DEB#upgrade, `.github/workflows/`, and the code as it stands.

Counts: 5 critical, 10 suggestions, 6 nits.

Everything marked **confirmed** was checked against the repository or the live branches.
Everything marked **hypothesis** is reasoning I did not run to ground.

---

## Critical

### C1. The switchover rule accepts a branch-built `v101` as the baseline, silently

**Where.** "The schema baseline" → "Databases arriving with the old table"; the trade-off
"The baseline is taken at the switchover".

**What is wrong.** The rule reads one number, `MAX(version)`, and concludes a schema.
`v101` is not a schema, it is a count. Two different `v101` migrations exist on the remote
right now (**confirmed**): `origin/main`'s `v101.sql` creates `event_history`, and
`origin/workhorse/m10`'s `v101.sql` creates the held-Postgres-databases tables. A development
database that ran m10's `v101` reports exactly 101. Under the rule it is recorded as holding
the baseline, `schema_version` is dropped with the only evidence that would have contradicted
that, and the daemon starts against a schema with no `event_history` at all. The failure then
appears at the first read of a table that was never created, with nothing left pointing at the
cause.

This is failure-modes §1 in its exact shape. `MAX(version) = 101` means "I could not tell which
101 this is"; the rule turns it into "this is the baseline". The doc states elsewhere that the
`MAX(version)` high-water mark is the defect being retired, then rests the one legacy rule on it.

The doc covers itself by saying the colliding branch databases "are reset". Nothing resets them.
A rule that only works if every affected person remembers to do something first is not a rule.

**What it would take.** The old table already has the evidence: a `hash` column holding the
SHA-256 of each applied migration's SQL (**confirmed**, `db.rs:877`). Require the rule to check
the recorded hash of the final migration (better, of every row) against the released hashes of
the migrations the baseline replaces, and to refuse on a mismatch, on a NULL hash, on a
`'(pre-hash-tracking)'` row, or on duplicate rows for one version. That is the frozen hash table
the doc declined for general legacy conversion, in the one-row form the baseline still needs.
If that is judged too much, the honest alternative is to refuse every database with a
`schema_version` table and reset all of them, which costs the same in practice and promises
nothing it cannot keep.

### C2. The baseline is pinned to `v101`, which main will have left before this card merges

**Where.** "The schema baseline" throughout, the hard cases, and the stages.

**What is wrong.** `v101` is written into the model as a constant: the baseline's content, the
arrival rule's threshold, the refusal message, and the story about the four branches. Main is at
`v101` today, and both `origin/workhorse/r9` and `origin/workhorse/l11` carry a `v102`
(**confirmed**). Whichever merges first moves main to `v102`; the other renumbers to `v103`.
A9 is not the next thing to land, so by the time it does, the baseline's "schema as of `v101`"
and the "at exactly `v101`" rule will both be describing a schema that no longer exists, and the
mismatch is silent in exactly the way C1 describes.

The refusal message carries a second instance of the same pin: "the release to upgrade through
first" names a release that only exists once the last pre-A9 release is cut, and that release
moves every time main does.

**What it would take.** State the rule in terms of "the last migration on main at the switchover"
rather than a literal, and add to the stages an explicit final step: regenerate the baseline and
re-derive the arrival threshold from main immediately before merge, and re-run that step after
every rebase. Say who owns it and what happens if it is skipped. The failure mode of a stale
baseline should also be named, because it is C1 again.

### C3. Nothing distinguishes the run from the check

**Where.** "Migration run" and "Migration check"; "Several opens at once"; "Where it lives".

**What is wrong.** The model says the daemon's first open runs and every other open checks, and
never says what makes an open one or the other. There is one entry point today: `Db::open` calls
`migrate()` unconditionally (**confirmed**, `db.rs:755-771`), `DbHandle::open` goes through it,
and `Db::open_in_memory` does the same. There are 485 call sites of `open_in_memory()` outside
`db.rs` (**confirmed**), nearly all of them tests that need migrations to run, so "the first open
in the process" cannot be the discriminator; a test binary opens hundreds of databases and every
one of them must apply the whole order.

The same gap sits under the `seedling migrations status` command, which must open a database with
pending migrations and report them. A check that "fails the open on a mismatch" would refuse the
one open the command exists for.

The doc's framing that a contributor touches "no edit to `db.rs`" hides that this card has to
change the shape of every database open in the codebase, which is the largest single piece of the
work and is absent from the stages.

**What it would take.** Name two entry points in the model: one that may apply and is called from
exactly one place in the daemon plus the test constructors, and one that only checks. Say which
of the existing opens (`main.rs:329`, the two registry opens, per-operation, per-gate-run, the
status command, the raw caddy and resolver opens) takes which, and say what the test constructors
do. This belongs in the concept model because it is the difference between "applies at most once"
being a property of the system and being a property of a comment.

### C4. "No `migrations` table" is read as "fresh database" with no evidence

**Where.** "Migration run", step 2 and the fall-through; the "Fresh database" hard case.

**What is wrong.** The decision function distinguishes "cannot read the table" from "the table is
absent", and then treats absent as empty. A database that lost the record but kept the schema (the
table dropped by hand, a file assembled from a partial dump, a restore by an operator who has no
restore tool and is doing it by hand, which `docs/deploying.md` says is the only option) takes the
fresh path, and the run applies the baseline over a populated schema.

Whether that is caught depends entirely on how the baseline's SQL is written, and the natural way
to write it makes it silent. The 100 migrations overwhelmingly use `CREATE TABLE IF NOT EXISTS`
(**confirmed**: `v02.sql`, `v03.sql` and most early files), so a baseline folded from them inherits
`IF NOT EXISTS`, runs clean as a no-op against the existing schema, records itself as applied, and
the database is then believed to hold the baseline when nobody knows what it holds.

The doc notices this shape twice, for the pre-A9 binary and for the human-edited database, and both
times concludes "safe but accidental" without turning the accident into a rule.

**What it would take.** Two sentences in the model. First, the fresh path is taken only when the
database has no user tables at all, and a database with tables but no record of migrations is
refused by name. Second, migration SQL, and the baseline above all, uses plain `CREATE TABLE`, so
that re-running against a populated database fails loudly. The second is cheap, mechanical and
protects the deleted-row case in the "human-edited database" hard case as well.

### C5. The baseline's bar is stated as structure, and structure is not the bar

**Where.** "The schema baseline"; "What it removes"; the hard case on the four Rust-backed
migrations ("the structural tests stay").

**What is wrong.** The doc names no method for producing the baseline and no method for checking
it, beyond the observation that no test can compare it against the 100 once they are deleted.
It then sets the bar at structure. Structure is not enough: seven of the 100 migrations contain
`INSERT INTO` (**confirmed**), and at least one of those is seed data a fresh database must carry.
`v89.sql` creates `backup_config_state` and immediately inserts its singleton row, and the 87
change-tracking triggers it then creates all read `UPDATE backup_config_state SET change_seq =
change_seq + 1`. A baseline that reproduces every table, index and trigger but omits that one row
leaves every trigger updating zero rows, and BKP's configuration-change detection never fires
again on any fresh install, silently.

That particular row happens to be caught by `a_write_to_each_table_that_holds_configuration_marks_it_changed`
(**confirmed**, `db/tests.rs:1029`), which reads `change_seq` and would fail. That is luck, not
method. The class is uncovered: any seeded row no existing test reads goes missing without a sound.

Separately, the doc gives no way to produce the baseline at all. Hand-writing 96 tables, 87
triggers and 30 indexes from 100 files is the single highest-risk act in the card and it is one
clause in stage 1.

**What it would take.** State the method: build the baseline by migrating an empty database
through the 100 and dumping it, not by hand. State the one-time gate: in the switchover change
itself, before the 100 files are deleted, a test that compares a baseline-built database with a
100-migration-built one on both normalised `sqlite_master` (type, name, normalised SQL, as a set)
and the contents of every table that holds a row after a fresh build. State explicitly, per
`INSERT`, which of the seven are seed data the baseline carries and which were one-time backfills
it drops.

---

## Suggestions

### S1. The model has no answer for reverting a migration

**Where.** "CI", and the operator failure story's route (b).

A revert is the ordinary response to a bad merge, and this model forbids it twice over without
saying so. The prefix check fails a revert PR, because reverting removes a line. If the migration
has already shipped, reverting the release is worse than useless: every host that upgraded holds a
migration the reverted build does not have, so the whole upgraded fleet refuses to start, which is
the rollback rule working exactly as settled. The doc's only forward path is route (b), "wait for
the fix release, where the migration itself is edited to cope".

That is a defensible position and it needs to be written down: a change carrying a migration cannot
be reverted, it is fixed forward, and CI will stop anyone who tries. The house rule on editing
merged migrations also needs the rider route (b) implies, that an edit must leave databases which
already applied the original in the same state as those which apply the edited text, or ship a
second migration to bring them level. Without that rider, "edit it to cope" quietly creates two
populations with different data and nothing but a digest to tell them apart.

### S2. The conflict-resolution rule is worded for the wrong merge direction

**Where.** "Migration order" → Actions; story 2, step 5.

"Keep every line of the branch you are merging into, in its order, then your own after them."
This repo merges both ways: `origin/main` carries `chore: merge main into workhorse/x10` commits
(**confirmed**). When Ana runs `git merge main` on her branch, the branch she is merging into is
*hers*, so the rule as written tells her to put her line first, which breaks the prefix property
the whole model rests on, and the prefix check then fails her PR for following the instructions
in the file header.

Word it by name rather than by direction: the lines already on main, in their order, then yours.

### S3. "Late" is presented as bookkeeping; it is untested schema divergence

**Where.** "Foreign and late"; story 2 steps 6 and 7; the trade-off "A late migration is applied,
not refused".

The doc treats late as a note in a log and a marker in the status command. What actually happens
is that Ana's database applies Ben's migration *after* hers, and every other database in the world
applies it *before*. Where the two touch the same table (the doc's own commonest interaction, a
rebuild that must recreate triggers) the resulting schema is not the same. Story step 6 says
`cargo test` catches interaction, and it does, for the ordered run on a fresh database; it says
nothing about the order Ana's own database actually used. So the one database the developer tests
against by hand is the one the model guarantees nothing about, and the status command's
"applied out of order" names the condition without naming a remedy.

The call itself (apply rather than refuse) seems right. What is missing is honesty about what it
leaves behind, and a stated remedy: a database holding an out-of-order migration is a development
database to be reset when its branch lands, not a state to live in.

### S4. The check's "mismatch" fuses two opposite meanings

**Where.** "Migration check" → Action; open question 1.

Pending at a check and foreign at a check mean different things and want different answers.
Foreign means another Seedling wrote this database under a running daemon, which is a
process-wide condition: the running daemon's other connections and its in-memory state are already
operating against a schema that changed. Failing the one operation that happened to notice is too
narrow; by failure-modes §5's rule that a subsystem with a central decision function admits no
dispatch before the decision, noticing it at all should stop the daemon. Pending at a check, by
contrast, is impossible in a healthy daemon and means the run did not happen, which is a different
bug.

Say which states the check refuses on, say what a refusal does to the process rather than only to
the open, and say which opens perform neither (the status command, the raw caddy and resolver
opens). Open question 1 can then be answered rather than left open, because it is not really
"what does the gate run do" but "is this daemon still allowed to run".

### S5. The merge queue is not in the model, and it changes the conflict story

**Where.** "CI"; the trade-off "Order held in a file, not derived".

This repository runs a merge queue (**confirmed**: `merge_group` triggers in `rust.yml`,
`specs.yml`, `coverage.yml`, `frontend.yml`). Two migration-carrying PRs entering the queue
together both append to the end of the same file, git cannot merge that, and the queue rejects the
group. The outcome is correct, and it is not what the doc describes: the cost is not "the last of
several branches may rebase more than once" but "a migration-carrying PR must be alone at the head
of the queue", with four workhorse branches live at a time. Say so, and say what a contributor does
when ejected.

While there: the obvious escape hatch is a `.gitattributes` union merge driver on the order file,
which removes the conflict entirely. It should be declined explicitly, because it also removes the
forced rebase that story 2 step 6 identifies as the thing the conflict buys.

### S6. The empty-migration convention carries the rollback guarantee and has no support at all

**Where.** "Schema migration" → Over time; the trade-off "Refusal keys on the schema".

The guarantee is "an older build never runs on data it misreads". The mechanism is "a release that
changes the shape of data in existing columns ships an empty migration". There is no check, no
reminder, no release-checklist entry, no fault and no way to notice afterwards; the doc says it
"depends on contributors remembering it" and leaves it there. When it is forgotten the failure is
silent and fleet-wide, which is a worse shape than anything else in the model.

It cannot be checked mechanically, which is why it needs a procedural home rather than a sentence.
At minimum: an item in the release PR body or template, a line in the AGENTS.md rules alongside the
migration-editing rule, and a sentence in the model naming what goes wrong when it is missed, so
the reader can weigh it.

### S7. The digest's only consumer produces permanent noise, and over-promises what it covers

**Where.** "The migrations table"; the status command's output.

Two problems. First, the house rule explicitly permits editing a merged migration to make it
succeed where it failed on real data, and the operator story's route (b) relies on that. Every host
that applied the earlier text then reports "text differs from this build's" for the rest of the
database's life, with no acknowledgement, no remedy and no way to tell that line apart from the one
case it exists for. An information-only signal that is permanently wrong for a known reason stops
being read.

Second, "a digest of the migration's text as applied, covering the backfill source as well as the
SQL" promises more than a digest can hold. The backfill's source is not what ran; the migration
rule allows a backfill to call crate code for derivations, and that code is not in the digest.
Say the digest covers the text the build carried, and say what an operator should conclude when it
differs, or drop it.

### S8. No reporting path on a failed run that this repository owns

**Where.** The operator failure story ("No fault is filed ... Canopy sees the host fall silent").

Failure-modes §5 asks every retry loop to name its exit-reporting path. The model names the
journal, the offline status command, and Canopy noticing silence. The first two need someone
already looking at the host. The third is a behaviour of a system outside this repository; the only
spec text near it runs the other way (`canopy.md:196` is the *host* filing a fault for being
offline from Canopy), and that path is in the database that did not come up. **Hypothesis**: the
grounded option is the alerting daemon these hosts already run, `bestool-alertd.service`, which
`postinst` knows about (**confirmed**, `etc/ci/build-deb.sh:200`). Either establish that Canopy
detects silence and say how long it takes, or name a path this repository controls.

Related, and **confirmed**: the story's diagram attributes recovery to `postinst`'s
`systemctl try-restart`, which does nothing for a unit that is not active. Recovery actually comes
from `Restart=always` re-execing the replaced binary on the next cycle. The outcome is right, the
mechanism named is not.

### S9. A long run is weighed only against itself

**Where.** "Failure part way through a run"; "An operator upgrades the package".

The doc weighs a long backfill against "the cost of all-or-nothing" and accepts it. The cost that
is not weighed is everything the daemon owns being absent for the length of the run, repeated in
full on every restart attempt: the reconciler, scheduled actions and whatever catch-up guarantee
they carry, gate runs, metrics collection, Canopy reporting, and the metadata endpoint's queued
connections. DEB#upgrade's promise is that an upgrade does not interrupt the host's *apps*, and
that promise holds; the model should say plainly that it is the only one that holds, rather than
leaving the reader with "an operator who sees nothing beyond the usual restart".

**Hypothesis**, worth one check: which of those stall harmlessly and which lose work over a
multi-minute absence. There is also no stated bound on how long a migration may take and no way to
see progress, since the status command cannot see inside the open transaction. A sentence setting
an expectation ("a migration is expected to complete in seconds; one that cannot belongs in a
post-migration backfill, as `v83` and `backfill_app_seeds` already do") would close it.

### S10. "Each release's order begins with the previous release's whole order" is a repository
property being written into a spec

**Where.** "Specs".

The listed spec contents include this sentence. It is a property of how this repository merges and
tags, not of the system, nothing in the product can check it, and AGENTS.md says specs describe
what the system requires. It is also the premise the rest of the spec text depends on, so it cannot
simply be dropped. Recast it as what the runtime requires of a build (a build's order extends the
order of every build a database may have run) and leave the repository property in AGENTS.md and
the CI script, where it can be enforced.

---

## Nits

**N1. "Eight statements' worth of schema" is wrong by two orders of magnitude.** The 100 migrations
carry 96 `CREATE TABLE`, 87 `CREATE TRIGGER` and 30 index statements (**confirmed**). The folded
baseline is on the order of 200 statements and well over a thousand lines. It matters because
Direction C was declined partly on a 1,500 to 2,000 line count, and because reviewing one
thousand-line SQL file is the switchover's main review risk. ("Fresh database" hard case.)

**N2. The systemd start timeout does not bite, and the doc should say so.** `seedling.service` is
`Type=simple` with no `TimeoutStartSec` (**confirmed**), so a long run cannot be killed mid-flight
by a start timeout; only an operator-written unit for the standalone tarball path could introduce
one. Stage 3 should add that the growing delay must not bring a start limit with it, since a unit
that reaches `failed` stops retrying and would be a terminal give-up state of exactly the kind
failure-modes §5 forbids. (Stages, item 3.)

**N3. "Releases are cut only from main" is true of the automation, not enforced.** `release-pr.yml`
cuts tags only on pushes to main, but `release.yml` triggers on any `v*` tag from any ref
(**confirmed**). One clause acknowledging that the property rests on nobody tagging by hand.
("Migration order" → Over time.)

**N4. The CLI-rule reasoning is inverted.** AGENTS.md's rule runs one way, from the OI and web
interface to the CLI; "nothing in the OI, and so, by the CLI rule, nothing in `seedling-ctl`" does
not follow from it. The conclusion stands on its own reason, which the doc already gives: `ctl`
needs a running daemon, and a running daemon has nothing to report. Drop the appeal to the rule.
("Commands".)

**N5. `check-spec-citations.sh` needs two changes, not one.** It greps `*.rs`, `*.ts`, `*.tsx` and
`*.sh` for `spec: ID`, and its second pass, which catches a citation missing its `spec:` prefix,
anchors on `^\s*//` (**confirmed**). Teaching it `-- spec:` in `.sql` means extending the file list
*and* the comment-marker pattern. ("Where it lives".)

**N6. The row-added case is unlisted.** Inserting a row naming a migration that is in the order
skips that migration forever. It is the same silent skip the high-water mark is being retired for,
surviving in per-name form. One clause in the "human-edited database" hard case, beside the
deleted-row case already there.

**N7. The pre-A9-binary analysis is right in outcome and wrong in detail.** `v02.sql` opens with
`DROP TABLE IF EXISTS world_observations; DROP TABLE IF EXISTS autonomous_operations;` and almost
everything until `v07`'s `ALTER TABLE ... ADD COLUMN` is `IF NOT EXISTS` (**confirmed**), so the
replay drops two history tables and runs several migrations' worth of DML before anything fails.
What saves the database is the enclosing transaction, not the position of the first failure. Say it
that way, because the same chain protects the deleted-row case and C4, and readers will reuse the
reasoning. ("A pre-A9 binary meeting a converted database".)

---

## What I tried that found nothing

- **The `IMMEDIATE` transaction against the five-second busy timeout and the daemon's other opens.**
  Sound as described. The daemon's later opens happen after the run returns, WAL readers are not
  blocked by a writer, and the package path stops the old daemon before starting the new one. The
  second-daemon case the doc describes behaves as written. One **hypothesis** not chased: a
  multi-minute write transaction in WAL mode defers checkpointing, so the `-wal` file grows for the
  length of the run; on a host tight on disk that is a new failure surface, and it is small.
- **A database above `v101`, and one that skips the switchover release.** Both refused by the rule
  as written, and the refusals are the right ones. The only problem is C2's pin.
- **The wrinkle that the rule reads the old table only when there is no `migrations` table.**
  Correct as stated, and it does dispose of the empty `schema_version` a pre-A9 binary leaves.
- **Backup and restore.** `seedling-config` does not export `schema_version` (**confirmed** by
  grep), so replacing it changes no backup format and needs no `FORMAT` bump.
- **The table name `migrations` colliding with something existing.** No table of that name exists
  (**confirmed**).
- **Force-push and squash merge against the prefix check.** Force-push to main is admitted in the
  doc and its consequence stated correctly. Squash merge does not change the order file's content,
  and this repository merges rather than squashes anyway (**confirmed** from `origin/main`'s merge
  commits). Neither is a finding; the merge queue (S5) and the revert (S1) are.
- **Five-year ownership of the order file.** One line per migration, read once at build time, so the
  file itself costs nothing to own. The growth that matters is the rebase churn, which scales with
  concurrent branches rather than with time, and S5 covers it.
