# Round 2 critique: the round 1 fixes, and what round 1 missed

Critic: round 2, against `.workhorse/working-docs/a9/working-doc.md` as revised after round 1.

Read: the whole working doc, `concept/log.md`, `critique/round1-stories.md`, `critique/round1-edges.md`, `research/product.md`, then `crates/core/src/runtime/db.rs` (the migration machinery in full), `crates/core/src/runtime/db/tests.rs` call sites, `crates/daemon/src/main.rs`, `.github/workflows/release-pr.yml`, `.github/pull_request_template.md`, `docs/deploying.md`, and the repository's tag and migration-file history.

Counts: 8 critical, 9 suggestions, 5 nits.

Everything marked **confirmed** was checked against the repository or its history. Everything marked **hypothesis** is reasoning about the model as stated that I could not run to ground, because the thing it describes is not built yet.

Nothing here re-reports a round 1 finding. Every critical below is either a round 1 fix that is wrong or incomplete, or a problem a round 1 fix created.

---

## Critical

### F1. The arrival rule verifies the rows that are there, and never asks whether they are all there

**Where.** "The schema baseline" > "The arrival rule", the five refusal grounds; the paragraph after them claiming what is refused; "Stages" step 2; the trade-off "The arrival rule demands positive evidence".

**What is wrong.** The five grounds are all about rows that exist: a wrong hash, a NULL hash, a `(pre-hash-tracking)` row, a duplicate, a version above the threshold. None of them fires on a row that is **missing**. So a database holding `v02` to `v50`, every hash matching the frozen list, no duplicates, nothing above the threshold, passes all five. The rule records the baseline as applied, drops `schema_version`, and the daemon starts believing it holds a schema that is missing half the hundred. The next migration after the baseline then runs against it.

That is K1's failure, unchanged, reached by a different route. The doc even states the intended accepted set correctly two paragraphs later ("a database that followed main exactly, to the last migration the baseline supersedes") and lists "a database part way up the hundred" among what it refuses. The enumerated grounds do not produce that set. A reader implementing the five bullets implements the wrong rule, and the doc reads as if it had been checked.

The second half is worse, and is why this is not a one-line fix. Add the missing ground (the set of versions present must equal the frozen list's set exactly) and the accepted set collapses to databases sitting at **main's tip at the switchover commit**. The baseline and the threshold are derived from main (stage 2 says so twice), and no released host is ever at main's tip: a release is cut from a main commit and main gains migrations afterwards. With the tag cadence this card cites, the switchover release's own main commit is strictly after the last release tag whenever any migration merged in between. So the corrected rule refuses every host that arrives by the supported upgrade path, while the rule as written adopts them silently and wrongly.

**What it would take.** Two changes, which have to be made together.

1. A sixth ground: refuse unless the versions present are exactly the versions the baseline supersedes. "Every row matches" is not "every migration ran", and the difference is the whole point of retiring `MAX(version)`.
2. Define the fold point as **the last migration carried by the last release before the switchover**, not as the last migration on main. The switchover release then carries the baseline plus, as ordinary named migrations, whatever merged to main between that release and A9. A host at the previous release is then wholly applied and is adopted; a developer's database at main's tip has rows above the threshold and is refused, which is the right way round. Stage 2's "re-derive from the same main" has to say "from the same release tag" instead.

### F2. Supersede is not transitive, so the second baseline refuses the whole fleet

**Where.** "The schema baseline" > State and Action; the `superseded` row of the states table; "Stages", the closing paragraph; the trade-off "A baseline declares what it supersedes".

**What is wrong.** `superseded` is defined as "in the table, not in the order, **named by a baseline that is in the order**". Rows are never deleted ("Nothing updates or deletes a row"). Follow two baselines through.

Baseline B1 lands and supersedes `m1` to `m50`. A database that applied those fifty individually keeps all fifty rows, and gains a B1 row recorded without running. Correct so far.

Baseline B2 then lands, superseding B1 and `m51` to `m80`, and B1's name leaves the order (the build check requires every superseded name to be absent from the order). The fifty `m1`..`m50` rows are now in the table, not in the order, and named only by B1, which is no longer in the order. By the stated definition they are **foreign**, and the foreign rule is absolute with no flag, command or debug exception. Every database that lived through B1 refuses to start, by name, fifty times over.

This is K4 reappearing one level up. The fix round 1 made is correct for one baseline and was never walked through two, which is exactly what the doc claims it has done ("A later baseline ... works the same way and does not need a flag day").

The same non-transitivity makes a superseded name silently reusable. The build check that keeps a superseded name out of the order can only see the superseded lists of baselines still in the order. Once B1's file goes, `m1` is free to be chosen again by a new migration, and any database still holding the `m1` row reads the new one as already applied and never runs it. That is the high-water mark's silent skip, in per-name form, reintroduced by the fold mechanism.

**What it would take.** Make the declaration transitive and say so: a baseline's superseded set is the closure, so B2 declares B1 **and** everything B1 declared. State that the closure is what the build checks against the order and what the states table means by "named by a baseline that is in the order", and state that a name, once superseded, is never reusable. The alternative, collapsing the superseded rows into the baseline's row when it is recorded, contradicts "nothing updates or deletes a row" and should be declined explicitly if that is the choice.

### F3. The prefix check forbids the one thing a later baseline has to do

**Where.** "Migration order" > Over time ("Append-only on main"); "CI" ("a prefix check"); "The schema baseline" ("the superseded files can then go"); "Where it lives" (the build checks every superseded name is absent from the order).

**What is wrong.** The order is append-only and CI enforces it by requiring main's order to be a prefix of the branch's. A later baseline removes names from the order, by construction: its superseded names must be absent from it. So the pull request that lands B2 fails `check-schema-order.sh`, with a message telling its author that a merged schema migration is never removed and to revert the code and keep the line. The one CI gate the whole model rests on blocks the one operation the model calls general and flag-day-free.

The switchover itself escapes, because the order file does not exist on main beforehand and there is no base order to be a prefix of. The second baseline does not, and the doc gives the second baseline as the proof that the mechanism is general.

**What it would take.** Say what the prefix check means in the presence of a baseline: the branch's order, with the landing baseline's superseded names re-expanded in place, must have the base order as a prefix. That makes the check able to tell a fold from a removal, which it must be able to do anyway, since the two look identical in a diff. Note too that this is the moment a wrong fold would pass, so the check has to read the superseded declaration rather than trusting it.

### F4. The check is not exhaustive, and cannot share the run's decision function

**Where.** "Schema migration run" > Action ("The decision is one function every caller goes through, and it is exhaustive over what the two tables can be"); "Schema migration check" > Action; the first three rows of the decision table.

**What is wrong.** The run's decision table was made exhaustive by K5, and the check was not. The check is given one sentence ("Reads the `migrations` table, compares it with the build's order") and two failure modes, foreign and pending. It says nothing about an **absent** `migrations` table and nothing about an **unreadable** one, which are precisely the two cases K5 existed to separate.

Both are reachable. A test that opens a file database through the serving entry point meets an absent table. A database swapped or truncated under a running daemon, which is the scenario the foreign-at-a-check case is written for, can present either. And the doc's claim that there is one decision function every caller goes through makes the gap dangerous rather than merely unstated: fed an absent `migrations` table, an absent `schema_version` and no user tables, that one function answers "fresh: apply the baseline and then the rest of the order". A check must never be able to reach a branch whose outcome is "apply". Either the check does not use that function, in which case "one function every caller goes through" is false and the house rule about a central decision function is not satisfied, or it does, in which case a serving open can migrate.

**(Hypothesis** on which way an implementer would resolve it; **confirmed** that the doc states both halves.)

**What it would take.** Give the check its own exhaustive table over the same inputs, with every row an outcome a writer-free open can produce: unreadable is an error naming the SQLite error, absent is a refusal and never "nothing applied", present goes to the comparison. Then say explicitly that the shared piece is the **comparison**, and that the run, the check and the status command differ in what they do with its result, not in how they reach it.

### F5. There is a fourth entry point in the code today, and the model's own Rust-part obligation needs it

**Where.** "How a database is opened", the three-row table and the claim that "every open takes one"; "Hard cases" > Rust-backed migrations, the obligation on a new Rust part; "Stages" step 1.

**What is wrong.** `Db::open_in_memory_through(last)` applies a **prefix** of the migrations and deliberately skips verification (**confirmed**, `crates/core/src/runtime/db.rs:817`). It has 16 call sites in `db/tests.rs`, at versions 57, 58, 60, 66, 81 (seven of them), 83, 85 and 86 (**confirmed**). It is neither "run then serve", nor "check and apply nothing", nor "neither". The doc folds it into "the test constructors" in the migrate row, which is wrong about what it does.

This matters beyond tidiness, because the model makes partial migration a standing obligation. The rule for any new Rust part is "a test that builds a database through the previous migration, seeds rows in the old shape, runs forward and asserts the result". That test shape is only possible through a named open-through-a-migration entry point, and stage 1 deletes the only implementation of one without naming a successor.

Separately, all 16 of those tests sit below the fold and die with the switchover, not just the four tied to Rust parts. The doc accounts only for "the data-transformation tests that seeded an old shape and ran forward" belonging to the four Rust-backed migrations.

**What it would take.** A fourth row in the table: open through a named migration, applying the order up to and including it and nothing after, test-only, used by the test each Rust part owes. Say that the 16 existing tests go with the migrations they test, and that the capability does not.

### F6. Nothing protects the baseline once the gate is deleted, and the editing rider cannot apply to it

**Where.** "The schema baseline" > How it is checked (the one-time gate "deleted with them"); "Schema migration" > Actions (the editing rule and its rider).

**What is wrong.** The gate is the only thing that ever checks the baseline, and it is written to be deleted in the same change. After that the baseline is a migration like any other, governed by the house editing rule: edit a merged migration only to make it succeed where it failed on real data, and the edited text must leave a database that applies it in the same state as one that applied the original.

That rider is unsatisfiable for a baseline, and in the direction that matters. Every pre-existing host has the baseline **recorded without running**; it never applied any text of it. So an edit, whatever it is, reaches fresh installs only, and the two populations diverge permanently with nothing that can bring them level, since the whole point of the baseline is that it does not run where the schema is already there. A missing trigger or a missing seed row found in the baseline six months later is exactly the kind of defect that invites an edit, and the rule as written permits it.

**What it would take.** One sentence making a baseline an exception: a baseline is never edited after it merges, and a defect found in it is fixed by a new migration that applies everywhere, including on hosts that only ever had it recorded. Say that this is why the gate matters more than an ordinary test, since it is the only check the file ever gets.

### F7. "Skipping both is loud" is false for the half that silently mis-adopts databases

**Where.** "Stages" step 2, the claim that the two artefacts are regenerated together or not at all and that skipping is loud rather than silent.

**What is wrong.** The two artefacts have very different protection. A stale **baseline** is loud: main's new `vNNN.sql` arrives on the rebase, is not listed in the order, and the stated build check ("every file in the directory is listed") fails the build. I confirmed that shape holds for a rebase that brings in a new migration file.

A stale **frozen hash list** is protected by nothing. The comparison gate compares a baseline-built database against a hundred-migration-built one; it does not look at the hash list at all. No build check mentioned in "Where it lives" reads it. So a list regenerated without the baseline, or a baseline regenerated without the list, builds clean, tests clean, and ships a release whose arrival rule either refuses databases that are correct or, combined with F1, adopts databases it cannot place. The doc rests the whole of stage 2 on a loudness it only has for one of the two.

**What it would take.** A check, which is cheap because the hundred files still exist at the moment the switchover change is written: a test asserting that the frozen list's entries are exactly the baseline's superseded set, and that each hash equals the SHA-256 of that migration's SQL file as the change carries it. Put it beside the comparison gate and delete it with the files. Then stage 2's "together or not at all" is enforced rather than owned by a person.

### F8. The gate's row comparison, read the natural way, misses the case the gate exists for

**Where.** "The schema baseline" > How it is checked, "the contents of every table holding rows after a fresh build".

**What is wrong.** There are two databases in the comparison and "a fresh build" names neither. If the implementer enumerates the tables holding rows from the **baseline-built** database, which is the natural way round when the baseline is the thing under test, then a table whose seed row the baseline dropped holds zero rows there, is not enumerated, and is not compared. That is v89's `backup_config_state` singleton exactly, the example K6 is built on, escaping the gate K6 asked for.

The structural half does not catch it either, and is weaker than it reads: SQLite stores each object's original (and post-`ALTER`) text in `sqlite_master`, and a dump reproduces that text verbatim, so replaying a dump of a migrated database reproduces `sqlite_master` by construction. The set comparison can only catch hand-edits made to the dump afterwards. Nearly all of the gate's real content is in the row half, which is the half the wording leaves ambiguous.

**What it would take.** Say "every table holding a row in **either** database", and say that a table empty on one side and not the other is a failure rather than a skip. Worth adding the reason, so the gate is not over-trusted: the structural comparison guards against hand-edits to the dump, and the row comparison is the only thing guarding the seeded-data class.

---

## Suggestions

### S1. The compatibility fence's procedural home is a template that does not exist, on a pull request nobody writes

**Where.** "The compatibility fence" > Action ("an item in the release pull request template"); "Specs", last paragraph.

Round 1 asked the fence for a procedural home and the fix named three: an item in the release pull request template, a line in AGENTS.md, and a glossary entry. The first does not exist and cannot work as described. The repository has one template, `.github/pull_request_template.md` (**confirmed**), used for every pull request, and its whole content is a summary prompt and a Review Hero checkbox. There is no release pull request template. Release pull requests are opened and updated **by automation** on every push to main, carrying a version bump and a generated changelog (**confirmed**, `.github/workflows/release-pr.yml`); nobody authors them, and a checklist item on one would be read by no one. The person who knows whether a change alters how persisted data is read is the author of the feature pull request, days earlier.

Move the item to `.github/pull_request_template.md`, where it reaches the person who can answer it, and drop the release-template reference.

### S2. A later baseline is a flag day for any host behind the fold window

**Where.** "The schema baseline" > Action and the closing paragraph of "Stages"; "Hard cases" > "A database part way through".

A baseline whose superseded set is only partly applied refuses, "naming the release to upgrade through first". A host that has skipped a few releases is in exactly that position the moment a baseline folds migrations it has not reached. So "a later baseline ... does not need a flag day" is true for up-to-date hosts and false for lagging ones, and the model owes the condition: the fold window must be older than the oldest release a host is allowed to arrive from, and somebody has to decide what that is.

The same paragraph claims the opposite elsewhere: "A database holding some prefix of the named order applies the rest and ends with the same history as a fresh one, because releases only ever extend the order." A baseline is the case where releases do not only extend.

### S3. The model leans twice on installing a specific older version, which nothing documents

**Where.** The failed-migration story, route (a); the foreign refusal's message ("Install 0.42.0 or later"); the partly-applied baseline refusal; the arrival rule's remedy ("taken to the last superseded migration on a pre-A9 build first").

Four separate remedies in the model are "install some particular version of the package". `docs/deploying.md` documents `sudo apt-get install seedling` and nothing else (**confirmed**); there is no pinning recipe, no statement of how long the APT repository keeps old versions, and no mention of downgrade anywhere in the docs or specs. Every one of these remedies is an operator instruction the repository has not written, and one of them (the arrival rule's) is the fallback for the only release where the arrival rule exists.

Name the operation once, with a recipe in `docs/deploying.md`, and say what it depends on (the repository still carrying the version).

### S4. Fix-forward has no answer for a migration whose change cannot be undone

**Where.** "Migration order" > Reverting; the story "A migration has to be taken back"; the trade-off "A merged migration is never removed".

The rule is "revert the code, keep the migration and its line, and land a new migration undoing the schema change where one is needed". It only addresses schema. The repository's own history has several migrations that are purely destructive: `v52` deletes all cached proxy config, `v64` deletes mappings, `v75` and `v84` rename stored values in place, `v94` deletes rows from `params` (**confirmed** via `research/product.md` and the files). A new migration cannot undo any of those, and A9 closes the only other door by refusing the older binary on a foreign migration. There is no third door: `seedling.db` is not backed up at all, and restore is by hand (**confirmed**, `docs/deploying.md`).

So under this model a bad destructive migration that reaches a release is unrecoverable, full stop. That may well be acceptable, and A9 does not make the data loss itself worse, but it is a property the model creates the shape of and does not state. Name the irreversible class, put it on the reviewer alongside the rider and the fence, and say plainly that a migration that destroys or lossily transforms data has no recovery.

### S5. Reverting a migration with a Rust part forces an edit to a merged migration

**Where.** "Migration order" > Reverting; "Schema migration" > Actions (edit "to keep it compiling"); "Hard cases" > Rust-backed migrations.

The revert rule keeps the `.sql` file and the order line. If the reverted change also carried a Rust part, the `.rs` file stays too and must keep compiling, while the crate code it calls is being reverted. The house rule permits editing a merged migration "to keep it compiling", so the resolution is to edit the Rust part, which changes what it does on any database that has not yet applied it while leaving every database that has applied it on the old behaviour. That is the two-population problem the rider exists to prevent, arrived at through a clause meant to be innocuous.

Say what the revert does with the Rust part: either the revert must keep the crate code the Rust part depends on, or the Rust part is emptied by a new migration rather than edited.

### S6. Foreign at a check files a fault into a schema the daemon has just said it does not understand

**Where.** "Schema migration check" > Action, the foreign bullet.

The response to foreign at a check is to stop the daemon "with an error logged and a fault filed if the fault store is still writable". The fault store is a table in the database that another Seedling has just rewritten. Writability is not the question; shape is. The repository has already renamed a fault kind in a migration (`v84`), so the fault store is a table migrations change. Writing a row into it is the one thing the refusal exists to prevent, and the daemon is about to exit anyway, so the fault has no reader on this host until something starts and reads it, by which time it was written by a build that did not understand the table.

Either log only in this case and say why, or state the narrower condition under which the write is safe. AGENTS.md's "log an error, consider a fault" rule points the other way, which is worth saying out loud so the exception is deliberate.

### S7. `seedling schema status` has no stated output for the databases it is most needed on

**Where.** "Commands", the status command's printed output.

The command's justification is that it "can report a database the daemon refuses, which is exactly when it is needed". The output described is all in the new vocabulary: applied count, last applied, pending, late, superseded, foreign, differing text. For the switchover release, the database the daemon refuses is one that still holds `schema_version`, has no `migrations` table at all, and was turned away by one of the arrival rule's grounds. The described output has nothing to say about it, and that is the single most likely refusal of the release that introduces the command.

Say what status prints for a pre-switchover database: which ground the arrival rule would refuse on, and which versions were found. It is the one place an operator or contributor can see why.

### S8. The baseline is produced by dump and run by the daemon, and the two have different pragma expectations

**Where.** "The schema baseline" > How it is built; "Schema migration run" > Action (one `IMMEDIATE` transaction).

Two mechanical hazards in the production method that the doc's "never by hand" leaves to the implementer.

First, the run opens with `PRAGMA foreign_keys=ON` and SQLite ignores that pragma inside a transaction (**confirmed**, `research/product.md`), so the baseline's statements execute with foreign keys enforced. A dump's standard preamble is `PRAGMA foreign_keys=OFF`, for the reason that its insert order need not satisfy constraints. The repository has `REFERENCES` clauses today (site-service tables) and intends more. The baseline must be ordered so it loads with foreign keys on, or the hazard must be named.

Second, the "classify each `INSERT`" step is scoped to the seven migrations that carry `INSERT INTO`. The dump carries **every row present after the hundred**, however it got there. `backup_config_state.change_seq`, for instance, is incremented by every configuration write the later migrations perform, so the dumped baseline will embed whatever counter value the dumping run reached. The gate, comparing contents, will require exactly that, which is self-consistent but means a fresh install starts from an arbitrary number. Scope the classification to the dump's row set rather than to seven statements.

### S9. The three entry points have no default, and nothing stops a fourth

**Where.** "How a database is opened", and the question of what happens when someone adds an open without reading this.

Today `Db::open` and `DbHandle::open` migrate unconditionally, and both are called from production code **and** from tests on file paths (**confirmed**: `main.rs:329` and `operations.rs:68` and `gates/run.rs:574` on one side, `gates/tests.rs`, `breakers/tests.rs`, `postgres/readiness/tests.rs`, `system/translator/tests.rs` on the other). After the split, a contributor adding an open reaches for whichever name still looks like "open the database". The model should say which name survives and what it does, and it should be the safe one: a new caller that has read nothing should get a check, never a run. Saying "the run is reached from exactly one place in the daemon and from the test constructor, and the type system makes that the only way to reach it" is a design claim the model can make and the reader can check.

Related and unguarded: the caddy and resolver opens are raw `rusqlite::Connection::open` calls that never go near `Db` (**confirmed**, `caddy/startup.rs:115`, `resolver/startup.rs:85`), and a test opens a copied database file raw as well (`backups/config/tests.rs:566`). Calling these "open unchecked" implies they pass through the new API. They do not, and nothing makes a new raw open take any entry point at all.

---

## Nits

### N1. The order file is never named

Every reference is "the order file" or "(the order file)", including the directory listing under "Where it lives". It is the one file two branches have to meet in, the one file CI reads from git history, and the one file a conflict-resolution rule is written into the header of. Give it a name.

### N2. A baseline recorded without running has three undefined columns in the general case

The arrival rule's baseline is specified as carrying no time, no version and no digest, "because none were observed", and the status command is told to show that. The general supersede rule records a baseline without running it too, and says nothing about the three columns. The same reasoning applies, and the doc should say so once rather than for the switchover only.

### N3. A present but empty `migrations` table on a populated schema is saved only by the accident the doc criticises

The decision table's second row sends "present, any" to the normal comparison, so a table emptied by hand, or created but never filled, makes every migration pending and the run applies the baseline over a live schema. What stops it is that the baseline is plain `CREATE TABLE` and fails. That is the same "safe but accidental" shape the doc calls out for the pre-A9 binary and the human-edited database. Worth one clause saying the plain-`CREATE` property is load-bearing in three places, not one.

### N4. The decision table assumes `schema_version` has a `hash` column

The arrival rule reads `hash` from every row. The column is created in the `CREATE TABLE` and also added by an `ALTER TABLE ... ADD COLUMN` whose error is discarded (**confirmed**, `db.rs:839-847`), and the A9 build will carry neither. A `schema_version` table without the column reads as a query error, which refuses, so the outcome is right. The doc names the discarded `ALTER` nowhere, and "unreadable" in the decision table should be stated to cover a table whose shape is not the one the arrival rule expects.

### N5. "The decision is one function every caller goes through" conflates the decision with the action

Three callers reach the same comparison and do three different things with it, and the status command does not decide anything at all, it reports. The sentence as written is what makes F4 reachable. Say "one comparison" and let the three entry points differ in what follows.

---

## What I tried that found nothing

- **A window where a `schema_version` row carries a time but no hash.** This would defeat the `(pre-hash-tracking)` ground, because `verify_migrations` seals a NULL hash with `migrated_at = COALESCE(migrated_at, '(pre-hash-tracking)')`, so a row that already had a time would be sealed with a hash it never applied and no marker. **Confirmed not reachable**: `migrated_at` and `hash` were added in one commit, `88a96ccda` (2026-04-20), so no build ever wrote one without the other.
- **A released migration file edited after its release, which a single-valued frozen hash list could not represent.** **Confirmed none**: no file under `db/migrations/` differs between any pair of consecutive `v*` tags, across all 45 tags. The files that show several commits (`v82` seven times, `v86` five) were all edited within their own branch before merging. So the list is producible from the files, which is what F7's check should pin.
- **v02's `DELETE FROM schema_version` against the arrival rule.** `v02` is the first migration and its delete runs before any row for `v02` is recorded, so it removes only pre-v2 rows that no baseline supersedes. No hole.
- **Downgrade then re-upgrade leaving stray rows.** An older build writes nothing to `schema_version` on a database above its own range, so a down-and-up cycle adds no row the arrival rule would trip on. The problem in that story is F1's missing rows, not stray ones.
- **The rebase that moves main under a regenerated baseline.** The build check "every file in the directory is listed" catches a leftover `vNNN.sql` arriving on a rebase, and `vNNN` is a valid name under the new rules, so it is a build failure rather than a silent inclusion. Stage 2's loudness claim holds for the baseline; F7 is about the other half.
- **A superseded row plus a foreign row in one database.** The run refuses on foreign first, so the ordering is right and nothing is adopted on the way past.
- **"Wholly applied" when a superseded migration was itself applied late.** Late leaves an ordinary row, so set membership still decides it. No problem.
- **A fence's empty SQL colliding with another fence's digest.** Identical digests, different names, and the digest gates nothing. No problem.
- **The metrics store.** Separate file, separate `store_version`, explicitly out of scope, and nothing in the three entry points touches it.
