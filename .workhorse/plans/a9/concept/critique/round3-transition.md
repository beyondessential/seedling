# Round 3 critique: the two-release switchover, the removal flag day, and the round 2 fixes

Critic: round 3, against `.workhorse/working-docs/a9/working-doc.md` as revised after round 2.

Read: the whole working doc, `concept/log.md`, `critique/round2-fixes.md`, `critique/round2-fresh.md`, `research/product.md`, then `crates/core/src/runtime/db.rs` (`migrate`, `apply_migrations`, `record_migration`, `verify_migrations`, `open_in_memory_through`), the migration files, `etc/ci/check-spec-citations.sh`, `crates/core/Cargo.toml`, `.workhorse/specs/runtime/canopy-reporting.md`, `.workhorse/specs/platform/debian.md`, `docs/deploying.md`, `etc/deb/seedling.service`, and the remote branches' migration files.

Counts: 2 critical, 12 suggestions, 6 nits.

"Confirmed" means checked against the repository. "Hypothesis" means reasoned from the model's own text and not run.

Nothing here re-reports a round 2 finding that the revision answers. The round 2 fixes I checked and found landed are listed at the end.

---

## Critical

### C1. The legacy runner does not place a database; it reads a high-water mark and hashes whatever rows happen to be there

**Where.** "The switchover: two releases", the whole first paragraph, especially "that check ... is what establishes the database's identity" and "nothing has to place the database, because the legacy runner has just placed it"; the trade-off "The switchover is two releases"; "Hard cases" > "A database part way through" ("the transition only ever sees a database at the end of the set").

**What is wrong.** Round 2 found that the frozen-hash arrival rule tested only the rows that were present and never asked whether they were all there. The revision deletes that rule and hands placement to the legacy runner instead. The legacy runner has the same two holes, verbatim.

Confirmed in `crates/core/src/runtime/db.rs`:

- `apply_migrations` decides what to run from `SELECT COALESCE(MAX(version), 0)`, a high-water mark, so a database holding a row for N applies nothing at or below N whether or not it ran.
- `verify_migrations` iterates the binary's own `MIGRATIONS` array and looks up each by version. A row for a version the binary does not carry is never read; a version the binary carries with no row hits `QueryReturnedNoRows` and is treated as "not yet applied, nothing to verify".

So a database whose `schema_version` holds a version **above** the transition release's legacy set applies nothing, verifies clean, and is handed to the transition, which records the baseline's row, drops `schema_version`, and leaves a database claiming to be exactly the baseline while holding schema the baseline does not describe. That is the normal state of any branch database between the moment its author adds a migration and the moment main takes that number. It is not an exotic case; it is what every developer's database looks like while their migration is open, and the doc says prototype hosts run branch builds too.

The doc's compensating claim is "A database it panics on, which is what the four colliding branch databases would do, is reset". That is true only of a database whose row collides with a number the binary also carries with different text. Confirmed against the remote today: `origin/main` has moved to `v102` (r9's held-Postgres migration landed), `origin/workhorse/l11` carries a different `v102`, so l11's database would indeed panic, while `origin/workhorse/d9` also sits at `v102`. The moment main takes `v103` and a branch adds `v104`, that branch's database is above the set and is adopted in silence. The claim holds for the particular four branches on a particular day, not for the mechanism.

The missing-row half survives too. A database with gaps below its high-water mark (a row copied in, a renumbered branch migration, any of the ways the `MAX(version)` skip the card exists to kill produces one) passes verification, because an absent row is "not yet applied" and nothing asks whether the set is complete.

The consequence is not always loud. If main later ships the branch's change as a new-style migration, a `CREATE TABLE` fails and the run refuses, which is recoverable. A data-only migration (the repository has five) would apply a second time and succeed.

**What it would take.** Say plainly what the legacy runner establishes and what it does not, then add the one ground it cannot reach today: refuse the transition when `schema_version` holds any version the build's legacy set does not carry. That is a single query against a set the transition release still has in full, it is the evidence the frozen list was invented to supply without the artefact, and it names exactly the population the doc wants reset. Decide separately whether an incomplete set below the high-water mark is worth refusing as well, or whether it is accepted with the reason written down. Either way, "the legacy runner has just placed it" has to stop being the whole answer.

(**Confirmed** for the code behaviour and the branch state; **hypothesis** only for how often a branch sits above main, which is a matter of habit rather than of record.)

### C2. The flag day does not expire, and the one remedy depends on a package nobody has undertaken to keep

**Where.** "The switchover: two releases", the removal paragraph ("It is bounded in a way nothing else in the model is, because it expires. Once every host has started once on the transition release the refusal is unreachable"); "Stages" step 2; the trade-off "The switchover is two releases ... The price is one flag day at the removal release, bounded and stated".

**What is wrong.** Three separate things, and the settled two-release call is not what I am attacking; the stated bound on it is.

1. **It does not expire.** A pre-transition `seedling.db` can arrive after the removal release by several routes the repository already documents. DEB#removal (confirmed, `platform/debian.md:132`): "Removal without purge keeps the data directory, so reinstalling the package brings the host back with its apps, keys and secrets", and `research/product.md` records that the reinstall may be any version. `docs/deploying.md` (confirmed) says the runtime's state is not backed up and "Restoring is by hand until Seedling does it", so a hand-restored or imaged `seedling.db` is the supported recovery and carries whatever it was last written by. The model's own hard case "A database copied in from another host" accepts a database on its own evidence. A host rebuilt from a machine image taken before the transition, or one that was powered down through the whole window, meets the refusal years later. The refusal never becomes unreachable; it becomes rare.

2. **The remedy rests on retention nobody has stated.** "Install it, start once, and then upgrade" requires the transition release to be installable from the APT repository for as long as any pre-transition database can exist, which by (1) is indefinitely. `docs/deploying.md` documents `sudo apt-get install seedling` and nothing else (confirmed): no pinning recipe, no retention statement. Round 2's S3 fix adds an install-an-older-version recipe for the rollback cases, which is weaker than what this needs, because a rollback wants a version from last week and this wants one from any time in the product's past. If that package is pruned, the host is unrecoverable by any route the product offers.

3. **The bar is measurable and the doc says it is not.** The doc rests the timing on "a judgement for whoever cuts the removal, with that as the bar" and names no evidence. Confirmed in `.workhorse/specs/runtime/canopy-reporting.md:105`: every status report carries `seedlingVersion`, the running Seedling version. A host that has reported a version at or above the transition release has started on it, which means its run committed and its database holds `migrations` and no `schema_version`. That is exactly the bar, per host, for every enrolled host, from a system that already exists. It does not cover unenrolled hosts or hosts silent through the window, and it says nothing about images and backups, which is (1) again.

The symmetry with the cut general baseline mechanism is worth stating out loud, because the doc uses the argument in one place and not in the other: the general fold was declined partly because "it would refuse a host two releases behind, whose superseded set is only partly applied, after dpkg had already replaced the binary". The removal release refuses a host that skipped one release after dpkg has already replaced the binary. The difference is that this one happens once, which is the defensible part; "it expires" is not.

**What it would take.** Replace "it expires" with what is true: the refusal becomes rare rather than unreachable, and the classes that keep it reachable are images, hand restores, and reinstalls over a kept data directory. Name Canopy's reported `seedlingVersion` as the evidence for cutting the removal release, and name what it misses. State the retention requirement as a requirement, with an owner, since the refusal's only remedy depends on it. Worth adding the second remedy the product already half-has: a host with a `seedling-config` backup can be rebuilt fresh on the current release and have its configuration restored, which does not need the old package at all.

---

## Suggestions

### S1. Nothing says where the `migrations` table is created, and the answer decides whether a failed transition is recoverable

**Where.** "Schema migration run" > Action ("One `IMMEDIATE` transaction, taken before anything is read"); the decision table's second row; "Hard cases" > "Failure part way through a run".

The model never says who creates `migrations`, or when. The only precedent in this codebase does it the dangerous way: `apply_migrations` runs `CREATE TABLE IF NOT EXISTS schema_version` and its two `ALTER`s outside any transaction (confirmed, `db.rs:830-847`), which is the reason an empty `schema_version` can exist at all and is the thing round 2's C2 turned on.

If an implementer carries that habit over, a transition that fails in any half leaves an empty `migrations` table beside an intact legacy database. The next start reads the decision table's second row, "present, any, the normal comparison; a surviving `schema_version` is ignored", finds every migration pending, and tries to apply the baseline over a live schema. Plain `CREATE TABLE` fails, the run rolls back, and the daemon refuses with a confusing error about a table that already exists. That database can never take the transition again, because the decision keys on the table's presence and the empty table is now permanent. The only way out is `DROP TABLE migrations` by hand, and the model deliberately offers no command that touches a row ("No command applies, skips, forgets, relabels or edits a row").

The text implies the right thing (the transaction is taken "before anything is read"). It is worth one sentence of saying it, because the failure behind getting it wrong is unrecoverable without hand SQL, and the second row's "a surviving `schema_version` is ignored" is written against the pre-A9 binary and reads as safe.

**What it would take.** State that the `migrations` table is created inside the run's transaction, after the decision has been made, and that nothing else in the codebase creates it. The metrics store already does this (its `IMMEDIATE` transaction includes creating its version table, per `research/product.md`), so the pattern is in the house.

### S2. The legacy runner cannot move "untouched" and also be inside the one transaction

**Where.** "The switchover: two releases" ("exactly as it works today", "All of it, legacy runner included, is one transaction"); "Stages" step 1 ("move the hundred and their runner into `legacy-migrations/` untouched, hash check included").

Confirmed in `db.rs`: `apply_migrations` opens its own transaction with `self.conn.unchecked_transaction()`, a deferred `BEGIN`, and ends with `tx.commit()`. Nested inside the run's `IMMEDIATE` transaction, the `BEGIN` is an error ("cannot start a transaction within a transaction"), and if it were not, the inner `commit` would commit the outer one. Its `CREATE TABLE`, its two `ALTER`s and its `MAX(version)` read all sit outside that transaction and would have to move inside. `verify_migrations` runs after the commit today and performs an `UPDATE` sealing NULL hashes, which also changes meaning once it is inside.

So the runner cannot be both untouched and inside one transaction. The repository already has the tool for the nesting (`Db::atomically`, a `SAVEPOINT`, with a doc comment saying it exists because savepoints nest and transactions do not), so this is small work, but the doc states the untouched property twice and uses it to argue the transition release is low risk.

The alternative reading, where the legacy half commits on its own and the transition follows in a second transaction, is safe but is not what the doc promises: a failure after the legacy commit leaves a valid legacy database at the end of the set, which the next start would transition and which the previous version would still run. Say which of the two is wanted.

### S3. An empty `schema_version` routes a populated database past the refusal written for it

**Where.** The run's decision table, rows 3 and 5; "Schema migration run" > Action, the paragraph on why row 5 matters.

Row 5 ("absent, no `schema_version`, user tables present, refuse, naming the tables found") is the doc's answer to "a database that lost its record but kept its schema (a table dropped by hand, a file assembled from a partial dump, the hand restore `docs/deploying.md` leaves as the only option)". Row 3 fires first on the presence of `schema_version` alone, with no regard to whether it holds any rows.

A hand-assembled or partially restored database that carries `schema_version` as an empty table takes row 3. The legacy runner reads `MAX(version)` as 0 and replays the hundred from `v02` over a live schema. It fails somewhere in the middle with a raw SQLite error, which is safe (one transaction) but is not the designed refusal and names nothing useful. The careful distinction the model draws between absence and emptiness for `migrations` is not drawn for `schema_version`, and an empty `schema_version` is evidence of nothing, exactly as round 2's C2 argued.

(The benign case is handled correctly and is worth keeping: an empty `schema_version` with no user tables, which a pre-A9 binary leaves after a failed first run on a fresh data directory, replays the hundred cleanly and transitions. The fix must not break that.)

**What it would take.** Give row 3 the same two-way split the rest of the table has: `schema_version` present with rows takes the transition; `schema_version` present and empty behaves as absent, so it reaches rows 4 and 5 and a populated database gets the refusal that names its tables.

### S4. The entry-point table sends a known set of tests to an entry point that cannot serve them

**Where.** "How a database is opened", the first row's "every test that wants a working database without caring how it got there".

`Db::open` and `DbHandle::open` keep their names and become check-only. Confirmed call sites that open a **fresh file** through them and expect a migrated database: `runtime/breakers/tests.rs:91,95`, `runtime/gates/tests.rs:408,414,431,442,775,785,1076,1080`, `runtime/postgres/readiness/tests.rs:75`, `system/translator/tests.rs:183`, `runtime/db/tests.rs:102,126,144`. Under the model, the first open of each gets the check's decision, "absent, refusal", and the test fails.

A test that wants a working database without caring how it got there is exactly a test that needs the run. The row's description is the wrong way round for every file-path test in the repository, and the count matters for the work estimate, since these are the sites that have to change name rather than stay put.

**What it would take.** Say that a test opening a fresh file takes the migrating constructor, and that only a test opening a database something else has already migrated takes the serving one. Worth naming `Db::open_in_memory` explicitly in the table too; it carries 490 call sites (confirmed today, the doc says 485) and the table never says which row it is in, though the surrounding prose depends on the answer.

### S5. The transition release needs two open-through forms, and the 16 tests are retired a release early

**Where.** "How a database is opened", the third row ("Today's `Db::open_in_memory_through` (`db.rs:817`), 16 call sites in `db/tests.rs`"); "Stages" step 1.

The new entry point opens through a **named** migration. Today's takes an integer version and calls `apply_migrations(Some(last))` (confirmed, `db.rs:817`). In the transition release both systems ship, so both forms are needed: the 16 tests run through legacy versions 57 to 86, for which no name exists and never will, since the only name below the new migrations is the baseline.

The row folds them into one entry point, and the prose says the 16 tests "sit below the fold and go with the migrations they test". The migrations they test do not go until the removal release. Taking the tests in stage 1 strips the data-transformation coverage of the legacy ladder in the one release where that ladder still runs on every upgrading host in the fleet.

**What it would take.** Say that the legacy numeric open-through survives in `legacy-migrations/` for the transition release with its 16 tests, and that the new name-based one is a separate entry point from the start. Both die together in stage 2.

### S6. "Recorded by the transition" is not recorded anywhere

**Where.** "The switchover: two releases" ("the status command marks it as recorded by the transition rather than applied, because that is what happened"); "Commands" ("a baseline recorded by the transition, shown as recorded rather than applied with no claim about when its schema was built"); "The schema baseline" > What protects it afterwards (which rests on the recorded/applied distinction for the never-edit rule).

The baseline's row carries the transition's own time and version and the hash of the baseline text, which is exactly what an ordinary application writes. The `migrations` table has four columns and no flag. So a transitioned host's baseline row and a fresh install's baseline row are indistinguishable, and the status command cannot say which it is looking at. It would have to infer, and there is nothing to infer from.

This is the model's own rule against letting "could not determine" become a definite answer, applied to a line of output the doc asks for twice.

**What it would take.** Either drop the claim and have status say that the baseline's row does not record whether the schema was built by it, or record it. A column is cheap and this is the one migration whose provenance the model cares about, though a column exists forever for a distinction that matters for one release. Worth saying which trade is taken, since the never-edit rule's justification is written in terms of the two populations.

### S7. Folding 100 files into one generated dump requires hand-editing it, and some citations have nowhere to go

**Where.** "Where it lives" ("The `// spec:` citations on them move into the baseline and the migration files as `-- spec:` comments"); "The schema baseline" > How it is built ("never by hand") and How it is checked ("the structural comparison can only catch hand-edits made to the dump afterwards").

Confirmed: 66 of the 100 `SQL_V*` constants carry a `spec:` citation, and `etc/ci/check-spec-citations.sh` checks only that a citation resolves to a spec and a heading. It has no coverage pass, so a citation that is dropped rather than moved is dropped in silence.

Two problems. The move is a hand edit to a machine-generated file, performed by a person placing 66 comments against statements in a thousand-line dump, and the gate's structural half exists precisely to catch hand edits to that file. Comments between statements are not in `sqlite_master`, so the gate cannot see these ones either way, which means the two rules point in opposite directions and neither is checked.

And some citations have no home in the end state. A citation on a migration that created a table a later migration dropped (v20 drops `app_versions`, v58 drops `script_bodies` and `templates.body`) cites a requirement whose schema is not in the dump. Those citations cannot move into the baseline and cannot stay in a deleted file.

**What it would take.** Say how many citations there are and that placing them is part of the baseline's production, not a mechanical rename. Decide what happens to a citation whose subject no longer exists in the schema (most likely it moves to the code that serves the requirement now, which is where it should have been). And say that comments in the baseline are the one hand edit the method permits, so the "never by hand" rule and the gate's purpose do not contradict each other.

### S8. The removal release's tree is the first one with nothing checking the baseline, and the never-edit rule could be checked for a tenth of the effort of the gate

**Where.** "The schema baseline" > What protects it afterwards; "Stages" step 2 ("Delete `legacy-migrations/`, the legacy runner, `verify_migrations` and its panic, the transition and the comparison gate").

Round 2's S3 found that the gate could not run on the tree that merges, and the two-release switchover fixes that for stage 1. Stage 2 reproduces the shape exactly one level along: the removal change deletes the hundred and the gate together, so CI on the merging tree has no gate, and that change is a large deletion in which a bad merge resolution or a stray rebase could touch `baseline.sql` with nothing to notice.

The doc's answer is "a baseline is never edited after it merges", which it protects with ordinary review. That rule, unlike the general migration-editing rule, is absolute with no rider, which makes it the one rule in the model that a check can state without judgement: the file's bytes never change after the commit that added it. The repository already has the right kind of check, since `check-schema-order.sh` reads git history for the same sort of property, and the doc declined "any check that a migration's text is unchanged" for migrations whose text is allowed to change under a rider. The baseline is not one of those.

**What it would take.** Extend the order check, or add a second one, asserting that `baseline.sql` is unchanged since the commit that introduced it. Then stage 2's deletion is safe by a check rather than by attention, and the never-edit rule has an enforcement rather than a hope.

### S9. The gate does not say how the baseline side is built, which is where the two named hazards would be caught

**Where.** "The schema baseline" > How it is built (the two mechanical hazards) and How it is checked ("a test building one database from the baseline").

The doc names the foreign-keys hazard and the embedded-row hazard and then leaves both to the author, while describing a gate that could catch the first for free. If the baseline side is applied through the run's own mechanics (one transaction, `foreign_keys=ON`, as `Db::open` sets it), an ordering that only loads with foreign keys off fails the gate. If it is applied with a bare `execute_batch` on a fresh connection, it passes the gate and fails on the first fresh install.

Two more mechanical points in the same family, neither named:

- A dump's envelope is `PRAGMA foreign_keys=OFF; BEGIN TRANSACTION; ...; COMMIT;`. The `COMMIT` inside the run's transaction would commit it early and succeed, and the run's own `commit` would then fail with no active transaction, after the baseline is already durable. The envelope has to be stripped, and the reason is that the run owns the transaction.
- `AUTOINCREMENT` is used in the schema (confirmed, 12 occurrences across v02, v42, v43, v45, v50, v54, v61, v70, v82, v89), so `sqlite_sequence` exists and the dump carries `DELETE FROM sqlite_sequence` and its rows. That is a second counter table in the dump's row set alongside `backup_config_state.change_seq`, and it belongs in the classification the doc scopes to "the dump's row set" rather than being discovered.

The gate's row comparison would catch a wrong `sqlite_sequence` because it is a table holding rows, which is a point in the revised gate's favour and worth saying.

**What it would take.** State that the gate applies the baseline through the same mechanics the run uses, so the pragma hazard is a check rather than a rule. Name the envelope. Add `sqlite_sequence` beside `change_seq` as a worked case of a machine-written row in the dump.

### S10. The model's safety rests on about a dozen unchecked human rules, and the section that gives rules a home promises four of them

**Where.** "Where it lives" > Specs, the paragraph beginning "Outside the specs, AGENTS.md's ... rule is replaced by"; set against "Hard cases" and "The schema baseline".

The doc argues, correctly and at length, that the compatibility fence needed "a home that exists" and that the release pull request was not one. By that standard the obligation list is short by two thirds. AGENTS.md is promised the editing rule with its rider, the never-remove rule, the irreversible class and the fence. The doc also demands, each stated once and in a different section:

- the baseline is never edited, and the rider does not apply to it
- a migration must not `DROP TABLE` on a referenced table, because the run holds foreign keys on and a rebuild would cascade
- a migration that adds or rebuilds a configuration table must add or recreate its change-tracking triggers
- a Rust part writes rows with the migration's own SQL against the schema as of its place, and calls crate code only for derivations the running binary must agree with
- every Rust part owes a test that builds a database through the previous migration, seeds the old shape and runs forward
- work needing the key, a network or a long scan is a deferred backfill and not a Rust part
- a schema migration completes in seconds
- a development database holding a late migration is reset when its branch lands
- a development database whose migration name collided is reset
- the four in-flight branches move to names and reset their databases at the switchover

Most of these land on the same person at the same moment (writing a migration), and the model's main contributors are agents, which makes AGENTS.md the place they are met or not met at all. The doc's own test, whether the rule reaches the person who can act on it when they can act on it, is not applied to its own list.

**What it would take.** Collect them. One section in AGENTS.md written for the migration author, one item in the pull request template for the fence (already decided), and a line in the doc saying that this many unchecked rules is the shape of the trade and which of them a check could carry later. Even a sentence naming the count would be an improvement, because the reader currently has to assemble it from five sections.

### S11. The transition run is the one run in the model whose length is unbounded, and the seconds rule cannot reach it

**Where.** "Hard cases" > "A long run" ("The transition release's run is the longest in the model, since it is the whole hundred plus the baseline's row"); the expectation that "a schema migration completes in seconds, and work that cannot belongs in a deferred backfill".

The hundred are frozen, so the remedy the rule offers cannot be applied to them. Two of the four Rust parts scale with the host's data rather than being fixed work (confirmed): v58 reads every row of `script_bodies` and every row of `templates` and converts each into a bundle through `seedling_bundle::Bundle`, and v67 reads every row of `tls_certificates` with a PEM and parses each. On a host with many apps and many certificates, the transition release's run is the slowest start the product has ever had, and it happens exactly once on every host in the fleet, during an `apt upgrade`, with the reconciler, the gates, the metrics and the OI all absent and the status command unable to see inside the transaction.

The unit is `Type=simple` with no `TimeoutStartSec` (confirmed), so nothing kills it, which is the right answer. What is missing is the number. Nobody has said what the hundred cost on a loaded host, and the model's one quantitative promise is contradicted by its own biggest event.

**What it would take.** One measurement on a realistic database, written into the hard case, and a line in `docs/deploying.md` telling the operator that this one upgrade takes longer than usual and that the apps keep running. If the number turns out to be minutes, the "seconds" expectation needs to be stated as applying to new migrations only, which is what it means anyway.

### S12. The one legacy mechanism the transition release keeps reports as a panic with advice the model has replaced

**Where.** "The switchover: two releases" ("its hash check included. That check is not new enforcement; it is the existing enforcement living out its last release").

Confirmed, `db.rs:886-905`: a hash mismatch is `panic!("Migration {n} has been tampered with! ... Never edit existing migration files — add a new version block instead.")`. In the transition release that message is wrong twice over. Editing migration files is now permitted under the rider, and there are no version blocks to add. The person meeting it is a developer or a prototype operator whose database the model wants reset, and the message does not say to reset anything.

It is also the one refusal in the model that is a panic rather than the stated `fatal:` line with a remedy, and under the single transaction it now rolls back a run that would previously have committed before panicking, which is a behaviour change inside "exactly as today".

**What it would take.** Either reword the panic for its last release and say so, or state deliberately that the stale message is accepted for one release because the population meeting it is small and the remedy is in the docs. Both are fine; silence is not, since the doc elsewhere insists that a refusal's message is where the rule is met.

---

## Nits

**N1.** "Where it lives" puts the build script at `crates/core/src/build.rs`. Confirmed: `crates/core/Cargo.toml` has no `build` key and there is no `crates/core/build.rs`. The three build scripts in the repository are all at `crates/<name>/build.rs`. Either the path moves or Cargo.toml needs `build = "src/build.rs"`, which would be the only one of its kind here.

**N2.** The build check "every file in the new directory other than `order.txt` is listed" would reject a Rust part, since `mesh-settings.rs` is a file in the directory and only `mesh-settings` is listed. The `.rs` carve-out is implied by the separate check that each Rust part has its SQL partner, but the first check is stated absolutely.

**N3.** "Nothing else changes" in stage 2 is not quite true. The removal release also loses the legacy numeric open-through and its 16 tests, the status command's legacy-database rendering, and `verify_migrations` as a caller of `schema_version`, and it gains the refusal's hard-coded release name. Small, but the sentence invites a reader to skip the stage.

**N4.** The removal release's refusal names the transition release, so a version string is hard-coded into every release from then on, forever. Nothing says where it lives or that it must never be reworded. One line in "Where it lives" would do.

**N5.** The prefix check runs "on pull requests, in the merge queue and on pushes to main". On a push to main the base is main, so the check compares the order with itself. Harmless, but it means the stated protection against a bypassing push ("a push to main that bypasses CI could reorder or rename lines") is not provided by running it there either.

**N6.** `open_in_memory()` is at 490 call sites today, not 485 (confirmed by grep across `crates/`). The number is used as a scale claim in two places, so it is worth either updating or writing as "about 490".

---

## What I tried that found nothing

- **A database already at the end of the legacy set.** The legacy runner applies nothing, `verify_migrations` seals any NULL hashes and passes, the transition records the baseline and drops the table. Correct as described.
- **`schema_version` present but empty with no user tables**, the state a pre-A9 binary leaves after a failed first run on a fresh data directory. `MAX(version)` reads 0, the hundred apply cleanly over an empty database, the transition records the baseline. This is round 2's C2 case and the revision answers it properly. Only the populated variant gets through (S3).
- **A database that reaches the transition release and fails in the new half.** One transaction, so the rollback leaves `schema_version` intact at the end of the legacy set with no `migrations` table. The next start retries the whole thing; installing the previous version also works, because that version's legacy set is a prefix of this one's. Both routes in the operator story hold.
- **A new-style migration merging during the transition release's life.** The gate compares the baseline alone against the hundred, so appended migrations do not disturb it, and an upgrading host runs the legacy set, the transition and the new migrations in order. No hole, provided the gate applies the baseline alone rather than through the full run (S9).
- **A pre-A9 binary meeting a converted database**, then the removal release meeting the result. The empty `schema_version` the pre-A9 binary leaves is ignored by the second decision row, which is right here because `migrations` is present and complete. The doc's account of why the replay fails holds: v02 drops two tables, the following migrations are mostly `IF NOT EXISTS`, and v07's `ALTER TABLE ... ADD COLUMN` fails on an existing column, all inside one transaction.
- **The foreign rule against a transitioned database.** A host that transitions and is then rolled back below the transition release is covered by the case above; a host rolled back to another post-transition release is the ordinary foreign refusal. No new shape.
- **`v02.sql`'s `DELETE FROM schema_version` under the transition.** It runs only when v02 itself runs, which on any database reaching the transition is either never or at the start of a full replay. No interaction with the transition's drop.
- **The gate against file-level properties the dump does not carry** (`user_version`, `application_id`, page size, encoding). Confirmed no migration file contains a `PRAGMA` of any kind, so nothing in the schema depends on one and the dump carries everything that matters.
- **Whether `check-spec-citations.sh` would notice the hundred's citations disappearing.** It would not; it checks that a citation resolves, never that a requirement is cited. That is why S7 is about silence rather than a failing build.
- **The merge queue claim and the order file's conflict.** Two branches appending to the end of `order.txt` always conflict in a three-way merge, including the cherry-picked and stacked cases the header rule covers, so the forced rebase the model wants is real. The header rule's wording survives the jujutsu merge directions it was rewritten for; the only case it does not name is a child card stacked on a sibling rather than on its tracker, where "main's, then the tracker's, then yours" has a fourth layer. The check takes its base as an argument, so it still works; the header sentence is one layer short.
- **Round 2 fixes checked and found landed**: the check's own decision table and the comparison-not-decision split (F4, N5); the fourth entry point and the stated default (F5, partly, see S4 and S5); the baseline never edited (F6); the gate's "either database" row rule with the v89 worked case and the honest note about the structural half (F8); the fence moved to `.github/pull_request_template.md` (S1); digest renamed to hash throughout (S2); the `applied_at` wall clock replaced by rowid with the EVT and battery-clock reasons (S7); the resolution rule rephrased without direction (S8); faults declined everywhere with the reason stated (S6, S9); foreign keys on during a rebuild as a hard case and as a second cost of one transaction (S10); the rollback story's consequence, the release-note marker and the install-an-older-version recipe (S3, S4); the status command's `--data-dir` default, its never-create rule, its legacy rendering and its use of the one comparison (S5, S7); the hash warning scoped to `applied_by` equal to the running version (S6); the reviewer's report as a pull request comment and the set-aside recipe (S11); the foreign message's third case and why it names both remedies (S13); the reused-name claim softened (S14); the restart delay with its cap, the tarball operators and the `try-restart` check (S15); v89's 81 triggers (N1); the rider's second migration written as an inspection (N2); the plain-`CREATE` property named as load-bearing in three places (N3); the order file named `order.txt` (N1 of the other report).
