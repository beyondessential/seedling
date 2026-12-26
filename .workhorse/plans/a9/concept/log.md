# Concept loop: A9, migration approach

Rigour: Strong (rounds until one comes back clean, no critical and at most three suggestions; cap 5).

## Where it stands

- Step 0: the card needs concept work (reason below).
- Step 1: working doc at `.workhorse/working-docs/a9/working-doc.md`, `status: draft`, holding the concept model.
- Step 2: research done (`research/`), three directions drafted (`directions/`), convergence critique done (`critique/convergence.md`). Direction B's frame with five changes from A, confirmed by the person (q3), with the baseline folded in at the switchover (q4) and refusal keyed on migrations (q5).
- Step 3: rounds. Round 1 critics were stopped mid-run before the person's answers arrived; the doc is being revised for the baseline answer and the terminology correction before round 1 runs.

## Step 0: does the card need concept work

Yes. The card replaces an ordinal `version` as a migration's identity, which is the thing that collides on merge, and drops the tamper hash, which is state the database holds today. Both are met by a contributor in the repository and by an operator at upgrade. Not a fix or a tweak within the concepts already there.

## Ledger

| call | made by | weighed against |
| --- | --- | --- |
| Keep Seedling's own runner, adopt no crate | the person (q1) | refinery (no live connection for a backfill), rusqlite_migration (identity is a Vec position), sqlx (no Rust step) |
| Refuse to start on a database a newer Seedling wrote | the person (q2) | filing a fault and carrying on; carrying on silently as today |
| Direction B's frame (named migrations, one order file) | the person (q3), on the convergence critic's recommendation | A (dated identity + release fence): the fence assumes rare releases, and the repository tagged 21 releases in December 2026. C (reconciled schema): 1,500 to 2,000 owned lines on every host's start-up path, 42 of 100 shipped changes still hand-written |
| A late migration is applied and recorded, not refused | me | B as drafted refused and offered `seedling schema allow`; that fires at every rebase, costs a database reset, and the affected databases are branch builds only |
| No command, flag or debug exception past a foreign migration | taken from A | B's allowance, which would be used on production the first time a rollback was refused |
| The refusal keys on migrations, not on a version number | the person (q5) | a version high-water mark would block nearly every rollback, since most releases carry no migration |
| The term is "schema migration", plain "migration" in code, logs and commands | me, from the person's correction | the loop had coined "schema step" and "schema ledger" to stay clear of the specs' app-migration sense; the person called the coinage obscure, and one adjective separates the two senses without a new noun |
| The table is `migrations` | the person | the loop's `schema_ledger`, which is not what such a table is called anywhere |
| The 100 shipped migrations fold into one schema baseline at the switchover | the person (q4) | deferring it, which keeps legacy conversion, the frozen hash table, the pre-A9 binary question and v58's and v67's calls into current crate code |
| The order lives in a separate file, not the `MIGRATIONS` array | B | the array is five lines of near-identical Rust per entry in a 1,000-line file, and a prefix check would have to parse Rust |
| No check that a migration's text is unchanged | the card | A's edit check, which brings enforcement back in a softer form and cannot see data |

## Rounds

| round | lenses | critical | suggestion | nit | outcome |
| --- | --- | --- | --- | --- | --- |
| 1 | stories/concepts/vocabulary (opus); states/edges/broader picture (opus) | 7 | 13 | 12 | revised; see triage below |

## Round 1 triage

Reports: `critique/round1-stories.md`, `critique/round1-edges.md`. Duplicates merged; both critics found the switchover hole independently, and both confirmed it against the live branches.

### Critical, all fixed in round 1

| # | finding | the call made to fix it |
| --- | --- | --- |
| K1 | The switchover rule adopts a branch-built `v101` as the baseline. `origin/main`'s `v101` creates `event_history`; `workhorse/m10`'s creates the held-Postgres tables. Both report `MAX(version) = 101`, so the rule records the baseline and drops the only contradicting evidence | Positive evidence: verify every `schema_version` row's recorded hash against a frozen list of the released hashes of the migrations the baseline supersedes. Refuse on a mismatch, a NULL, a `(pre-hash-tracking)` row, a duplicate version row, or a version above the last superseded one. The list ships for the switchover release and goes with the arrival rule |
| K2 | The baseline is pinned to `v101`, and main will have left it before A9 lands: `r9` and `l11` both carry a `v102` today | State the rule relative to the last migration on main at the switchover, and add a stage step that regenerates the baseline and re-derives the threshold immediately before merge and after every rebase, with an owner |
| K3 | Nothing distinguishes the run from the check. `Db::open` calls `migrate()` unconditionally and there are 485 `open_in_memory()` call sites outside `db.rs`, so "the first open" cannot be the discriminator | Three named entry points: one that may apply (the daemon's startup open and the test constructors), one that only checks (every other daemon open), one that does neither (the status command, the raw caddy and resolver opens). Map every known open onto one, and put the work into the stages |
| K4 | The later-baseline path contradicts the foreign rule: folding migrations away makes every existing database's rows foreign, with no override | A baseline declares the migrations it supersedes. A row for a superseded name is neither expected nor foreign, and a baseline whose superseded set is wholly applied is recorded without running. The switchover becomes the first use of a general rule |
| K5 | "No `migrations` table" is read as "fresh database" with no evidence, so a database that lost its record but kept its schema takes the fresh path | Make the decision exhaustive over the four combinations of the two tables' presence, each naming its outcome, with unreadable distinct from absent for both |
| K6 | The baseline's bar is stated as structure, and structure is not the bar: seven of the 100 migrations carry `INSERT INTO`, and v89's singleton row is what its 87 change-tracking triggers increment | State the method (build by migrating an empty database through the 100 and dumping it, never by hand) and the one-time gate before the files are deleted: compare normalised `sqlite_master` as a set and the contents of every table holding rows after a fresh build. Classify each of the seven inserts as seed data or one-time backfill |
| K7 | No rule and no story for reverting a merged pull request that carried a migration. The prefix check blocks the plain revert, and removing the line would make every developer's database foreign | Revert the code, keep the migration and its line, and land a new migration to undo the schema change where one is needed. The prefix check's failure message carries the remedy |

### Suggestions fixed in round 1

Operator-facing naming ("schema migration run" and "schema migration check" in full, `seedling schema status`); "backfill" freed for what the daemon does after a run, the Rust half renamed; the conflict rule phrased by content rather than merge side, jujutsu-aware, with the duplicate-name case and local verification; the empty migration named as a compatibility fence with a review obligation and its guarantee stated as advisory; a story for editing one's own unmerged migration, with a warning when an applied migration's digest differs; the reset recovery named with what else it costs; the main-to-stale-branch refusal, which is the commonest one, told with a remedy-bearing message; CI reporting added against modified migrations for reviewers; the digest's expected persistence after a fix release; the back-off and the status command moved into stage 1 so the recovery ships with the risk; a reporting path this repository owns rather than Canopy silence; "schema migration" into the root spec's Terminology beside the app sense; the order-extension property recast as a requirement on a build rather than a repository property in spec text; late stated as untested divergence with its remedy; and the check's two mismatch meanings split, foreign stopping the daemon and pending being a bug, which closes one open question.

### Not reopened

The person's calls (q1 to q5), the terminology correction, and the late-rather-than-refuse call. Round 1 brought no evidence any of them lacked.
| 2 | adversarial re-check of the round 1 fixes (opus); fresh eyes, no earlier findings (fable) | 8 | 21 | 10 | run paused: a critical returned |

## Round 2: why the run paused

Reports: `critique/round2-fixes.md`, `critique/round2-fresh.md`.

Round 1's K1 came back. The hash-verified arrival rule tests only rows that are present, so a database part way up the hundred passes all five refusal grounds and is recorded as holding the whole baseline. Both critics found it independently, and the fresh one reached it with no sight of round 1.

The patch does not stand alone. Requiring the row set to be complete collapses the accepted set to databases at main's tip at the switchover commit, and no host on the supported upgrade path is ever there, because a release is cut from a main commit and main gains migrations afterwards. The fold point has to be the last release before the switchover, which I am taking as my call, together with the sixth ground.

The second area is the general baseline rule added in round 1. It fails at its second use three ways: supersede is not transitive, so a second baseline makes every long-lived database's rows foreign with no override; the append-only prefix check forbids a baseline removing the names it folds; and a host two releases behind when a baseline ships is refused after dpkg has already replaced its binary, which is a flag day the card's "no manual step at upgrade" rules out. The switchover itself exercises none of the mechanism, since no database holds a named row for any of the hundred.

Two rounds of criticals in one area is the signal to review the area's design rather than patch it again, so both calls go to the person.

Still to fix once the calls land, from both reports: the check's exhaustiveness and whether it can share the run's decision function (F4); a fourth entry point that exists in the code today (F5); nothing protecting the baseline after the one-time gate is deleted (F6); the frozen list having no check of its own (F7); the gate's row comparison missing v89's singleton row, the case it exists for (F8); the compatibility fence's procedural home, which is a bot-written auto-merged pull request with no human reader; "schema" already meaning an app's parameter schema in the specs; one transaction with foreign keys on making a table rebuild destructive; and the rest of the suggestions and nits in both reports.
| 3 | adversarial on the two-release switchover (opus); fresh eyes, no earlier findings (fable) | 2 | 22 | 11 | fixed in round |

## Round 3

Reports: `critique/round3-transition.md`, `critique/round3-fresh.md`.

Both critics found the same critical independently, by reading `db.rs` rather than the doc: `verify_migrations` never reads a row for a version the binary lacks, and `apply_migrations` compares against `MAX(version)`, so a database holding a version above the legacy set applies nothing and verifies clean. The transition then records the baseline and drops the only evidence. Two of the four colliding branch databases pass, not none; the doc claimed all four panic.

Not paused, though the class has now appeared in all three rounds. The design was already reworked once, by the person, and what is left has one correct answer both critics reached independently with no trade-off to weigh. The reason the class kept returning is that the rule was written as a list of refusal grounds, and such a list is never complete. It is now stated positively: the version set must equal the legacy set exactly before the transition records anything, which is provable because the legacy runner has just applied everything missing, so the only possible discrepancy is an extra row.

The second critical: the removal release's flag day does not expire, because the data directory survives reinstall and `seedling.db` is neither backed up nor restorable by tool, so a pre-transition database can arrive years later with a remedy that needs an old package nothing promises to keep. The bar is measurable after all: Canopy status reports already carry `seedlingVersion` for every enrolled host.

## Direction reversed after round 3

The person pointed out that the order file fails the card twice: every pair of migration branches conflicts by design, and the filenames stop showing the order. Both critics and the convergence critique had treated the conflict as acceptable because the array conflicts today, without weighing that this is the complaint.

The person agreed to timestamped filenames with no order file (2026-12-27). It is direction A without its release fence, which was that draft's own addition. In its place, a CI test builds both orders and fails only when the schemas differ, as reylo does without its lockfile.

This replaces the ledger's calls on the frame (q3), the separate order file, and the terms built on them. The person's other calls stand: own runner, refusal keyed on unknown migrations, the one-off baseline, the two-release switchover, the `migrations` table.

Dropped with the old model: the prefix check, the stored hash and its warning, separate applying and checking opens, the compatibility fence, the status command, the restart delay. The working doc is rewritten short.

Checked while rewriting, against in-memory databases built from the numbered files' SQL: a new database holds rows in five tables besides SQLite's own; an older release replaying onto a converted database fails at `v07` and rolls back; adding two columns in either order gives different stored SQL, so the comparison has to ignore column order.

The remaining critique rounds are dropped, as the person agreed.

Decided by the person (q6): development builds warn and start on an unknown migration; release builds refuse.
