# A9 concept model, round 2, fresh-eyes critique

Read: the working doc in full, `research/product.md`, `docs/failure-modes.md`, `.workhorse/rules.md`, and the code, workflows and specs each claim below names.
No earlier critique was read.
Findings are ranked within each severity.
"Confirmed" means checked against the repository or derived from the model's own rules; "hypothesis" means reasoned and not run.

Counts: 2 critical, 15 suggestions, 6 nits.

## Critical

### C1. The general baseline rule does not work past its first use, and the switchover is not a use of it

Lands on: "The schema baseline" (Action, and "This is a general rule"), "Migration states" (superseded), "Migration order" (append-only), the Specs list, and the Trade-off "A baseline declares what it supersedes".

The model claims a later baseline "works the same way and does not need a flag day". Five things contradict that, all confirmed from the model's own text.

1. **It breaks append-only.** A later baseline removes the lines it supersedes (the build requires "every name a baseline supersedes is absent from the order") and puts a new first line in. The prefix check fails that by definition, and the spec sentence "a build's order extends the order of every build a database may have run" becomes false. Nothing says how the prefix check admits a baseline.
2. **It makes a stepping-stone release.** "One whose set is partly applied refuses the start, naming the release to upgrade through first." A host two releases behind when the baseline ships has part of the set. It would be refused after dpkg has already replaced the binary, so the daemon is down until someone installs an intermediate version by hand. That contradicts the card's "no manual step at upgrade" and the upgrade story's "a host several releases behind applies every intervening migration in the same run". It is a flag day for every host that is behind.
3. **It does not compose across generations.** Rows are never deleted. A database holds `baseline, m1..mk`; baseline 2 supersedes those. When baseline 3 supersedes `baseline-2, n1..`, the old rows `baseline, m1..mk` are named by no baseline in the order, so they are foreign and every long-lived database is refused. Making the declaration cumulative does not rescue it, because a database born at baseline 2 would then hold part of baseline 3's set and be refused as "partly applied". Neither reading works.
4. **The states table mislabels it.** A baseline recorded without running is "in the order, not in the table, before one already applied", which the table defines as late ("applied by the run and logged, applied out of order"). The baseline's three outcomes and the partly-applied refusal sit outside the five states.
5. **The switchover does not exercise it.** At the switchover no database holds a named row for any of the hundred, so placement is done wholly by the arrival rule over `schema_version`. The supersede-by-name rule, the superseded state, the declaration "in something the build reads" and its build check would ship with no instance in any database and no test that is not synthetic. It is also unclear what names the first baseline would declare, since the hundred have none and the reserved `v` prefix was cut.

What it would take: either cut the general rule, the superseded state and the declaration until a second baseline is wanted (the first baseline needs only the arrival rule), or settle all five and write the story of the person who authors the next baseline and of the host that is behind when it ships. As written it would go into spec text as a requirement.

### C2. The arrival rule's refusal list accepts an empty or part-way `schema_version`

Lands on: "The arrival rule" and the decision table row `absent | present`.

The list refuses on a wrong hash, a NULL hash, a pre-hash-tracking row, a duplicate, or a version above the threshold, and then records the baseline "only when every row matches". No item requires the rows to be complete. A table holding rows 2 to 57 with correct hashes passes every listed test, and an empty table passes vacuously. The prose two paragraphs later says a part-way database is refused, so the list and the prose disagree, and the list is what gets implemented.

The empty case is reachable (confirmed from `research/product.md` section 1): a pre-A9 binary creates `schema_version` outside its transaction, so any pre-A9 start whose migration failed, on a fresh data directory, leaves an empty table and no user tables. The switchover build would then record the baseline as applied over a database with no schema. This is the failure-modes §1 shape exactly ("a failed database read produced an empty expected-unit set ... and read as teardown finished"), at the one moment the model calls "the one failure this card exists to end".

What it would take: state the acceptance positively (the set of versions equals the released set exactly, one row each, every hash matching), and give `schema_version` present with zero rows its own row in the decision table (fresh when there are no user tables, refused when there are).

## Suggestions

### S1. The compatibility fence's procedural home does not exist

Lands on: "The compatibility fence" (Action), "Specs" ("the release pull request template gains the fence item").

Confirmed in `.github/workflows/release-pr.yml`: the release pull request is opened by a bot, its body is `git-cliff` output passed with `--body`, and it is set to auto-merge unless someone adds `release-hold`. There is no release template and no human reader. The one template, `.github/pull_request_template.md`, is the general one. A fence also has to be in the pull request that changes the data shape, because that pull request is on a host within a release or so; by the release pull request it is too late. The only real homes are the general template and AGENTS.md, which is where agents, the main contributors, would meet it.

Related: the fence is counted as one of eight concepts but has no state or action in the runtime that a migration lacks. It is a convention for using a migration. Naming it as a concept overstates what the product knows about it.

### S2. "Schema" is already taken in the specs, and the model did not check it

Lands on: "What it is called", `seedling schema status`, the Glossary.

The model tested "migration", "run", "check", "backfill", "pending", "manifest" and "lock" against the specs, and chose "schema" as the adjective that disambiguates. Confirmed by grep: "schema" appears 29 times in `.workhorse/specs/`, and nearly all are an app's parameter schema ("the app's schema" in PARAM, "param schema" in ACT, "the schema the current definition declares" in OPS#182). On a host full of apps, "schema migration" can be read as migrating an app's parameter schema, and `seedling schema status` as the status of one. The Terminology entry planned for the root spec would have to carve the word out of its existing sense as well as "migration" out of its.

Smaller, same lens: the specs say "hash" for content identity (66 uses, bundle hash among them) and keep "digest" for OCI image digests (53 uses); the model's "digest" of a migration's text goes against both. "Superseded" matches the TLS certificate state and is fine.

### S3. The comparison gate cannot run on the tree that merges, and stage 2 could be a check

Lands on: "How it is checked", Stages 1 and 2.

The gate builds one database "through the hundred migrations", which needs the old runner, the `MIGRATIONS` array and the four Rust parts (two of which call current crate code). Stage 1 deletes all of those in the same change, and the gate is "deleted with them". So the merge queue tests a tree in which the gate no longer exists, and the evidence that the baseline is right is a local run on an intermediate commit. Stage 2 then asks the owner to rebuild "from main's migrations" after every rebase, which needs main's runner, which the branch has deleted.

Main tagged 21 releases this month and four branches carry migrations, so the window in which main gains a migration under this card is not small, and no freeze is stated.

What it would take: land in two changes. The first adds the baseline, the frozen list and the gate beside the old runner, so CI on main fails loudly the moment a legacy migration merges without regeneration. The second deletes. That turns "a step with an owner" into the check the model says it cannot have.

### S4. The rollback story ends where the operator's problem starts

Lands on: "An operator rolls back to an older Seedling".

The story has the operator install 0.41.0, be refused, and install 0.42.0 again, "starts". Nobody rolls back for no reason. If 0.42.0 is broken in some way unrelated to its migrations, the model's answer is that there is no way back, and the story does not say so. The refusal itself is settled; what is missing is the consequence. Every release carrying a migration is one-way, releases are cut automatically on merge, and nothing tells an operator before `apt upgrade` that this one cannot be undone. The moment the person wants something that is not there is before the upgrade (a marker in the release notes, which git-cliff could derive from a change to the order file) and after the refusal (what to do while waiting for a fix release).

Route (a) of the failure story has a smaller form of the same gap: "install the previous version" is only right when the host came from the previous release. A host that skipped releases needs the version it was on, and `applied_by` on the last row is the last version that applied a migration, which is not the last version that ran.

### S5. `seedling schema status` is underspecified for exactly the databases it exists for

Lands on: "Commands", the failure story.

- The story writes `sudo seedling schema status` with no `--data-dir`. Confirmed in `crates/daemon/src/main.rs`: the default is `.`. Run from the wrong directory, an unchecked open would create an empty `seedling.db` and report a fresh database, at the worst moment. Status has to fail on a missing database and never create one, and the daemon's fatal line would do well to print the exact command with the data directory.
- It prints pending, late, superseded and foreign. It has no stated rendering for the other refusals: a `schema_version` database the arrival rule refuses, a database with tables and no record, a partly superseded set. Those are three of the reasons a daemon would not start.
- It "opens unchecked", which reads as a second implementation of the comparison. It should render the one decision function's verdict without applying it, or the two would drift (failure-modes §8's shape).
- The daemon binary has no subcommands today (confirmed), so this is its first, and every operator document teaches `seedling-ctl`. Worth a sentence on why the operator would think to look there.

### S6. The digest does two jobs with one message, and its warning never ends

Lands on: "The migrations table" (digest), the unmerged-edit story, the failure story's route (b).

One warning serves a developer whose database is stale ("reset this database") and a production operator after a fix release ("this is expected"), in the same sentence. A production operator reads "reset this database" in the journal. After a fix release the warning fires on every host where the original succeeded, at every daemon start, for the life of the database, and the set only grows. Because the digest covers Rust part source, an edit "to keep it compiling" (allowed by the house rule) or a reformat adds every host to it. A warning that is always there teaches people to ignore the journal line that the developer case depends on. The wording also assumes direction: a host that applied the fixed text and then runs a build with the original is told it "applied an earlier text".

What it would take: separate the two audiences (for instance, warn only where the applying version equals the running one, which is the developer case, and leave the rest to the status command), or say why the permanent warning is acceptable.

### S7. `applied_at` is a wall clock, and it is the only ordering

Lands on: "The migrations table" ("applied_at already orders the rows").

Every migration of one run commits in one transaction, so their times tie or differ by microseconds, and a host clock can go backwards. EVT (`interface/events.md:226`) already carries a note that "a host's clock can be put back, by its operator or by time synchronisation", and the prototype hardware has no battery clock, so a daemon can start before time sync (hypothesis for this deployment, confirmed as a class the specs already design around). The status command's out-of-order line would then report false disorder or miss real disorder. Insertion order is available for nothing from the row's own rowid, without the "second ordering that can disagree" the model was avoiding.

### S8. The resolution rule fails in the direction it says it covers

Lands on: "Migration order" (the header rule), the two-branches story.

"The names already on the branch you are landing on keep their order and come first." In a `chore: merge main into workhorse/x10` commit, which the model cites as the reason for phrasing by content, the branch being landed on is x10. Read literally, x10's names come first and main's follow, which is the wrong order. The prefix check catches it at the pull request, so it is loud, but the header is the thing an agent resolving a conflict reads. "Main's names first, then the tracker's, then yours" has no direction in it.

Tracking cards make this the normal case here: children are cut from a tracker branch and merge back into it, and the tracker merges main in. No story walks a child, its tracker and main through one cycle, and the local run of `check-schema-order.sh` has no stated way to know its base.

### S9. The two faults filed at a check have no clearing half

Lands on: "Schema migration check".

Foreign at a check files a fault and stops the daemon; pending at a check files a fault and fails the operation. Failure-modes §4 says a fault kind that does not say when it clears is not finished, and asks which shape it is. The foreign fault is filed a moment before exit and would greet the newer daemon that later starts on a database it finds healthy. Neither fault has a key, a shape or a clear path in the model.

### S10. One transaction with foreign keys on makes a table rebuild destructive, and the hard cases do not say so

Lands on: "Hard cases" (the rebuild case), the Rust-part rule.

Confirmed in `db.rs`: `PRAGMA foreign_keys=ON` is set before the run, and it cannot change inside a transaction. With the whole run in one transaction, a `DROP TABLE` on a referenced table performs an implicit delete that fires `ON DELETE CASCADE` and `SET NULL` on its children. The codebase has nine cascading references and has already been bitten: `v61.sql` carries a comment on saving and restoring ids around exactly this. The model lists triggers as "the commonest way two migrations interact" and leaves this out. The rules for the next migration author need it, and the decision "per-migration transactions are declined" should say that it also rules out the standard foreign-keys-off rebuild.

### S11. Stories that are missing or thin

- **The four in-flight branches at the switchover.** They are the collisions the card exists for and get one sentence in Stages. What each owner sees on rebase (a conflict in a deleted array, a `vNN.sql` file the build rejects as unlisted, a development database refused on "version above the threshold") is the first week of this model's life.
- **The reviewer.** The story has no flow and no "done". The added/modified report is printed by a CI script, so it sits in a job log. The reviewers here are a person skimming a diff and Review Hero; neither opens job logs. It needs to be a comment or an annotation, or a line in the review configuration.
- **The developer who wants their database back.** Both disagreement cases end in "reset", which the model itself says orphans running workloads. Within the no-override decision, a recipe that sets a database aside before a branch switch and puts it back after would remove most of the cost. The model offers only discard.
- **The test author.** The Rust-part rule obliges "a test that builds a database through the previous migration". That is a fourth way to open (today's `open_in_memory_through`), absent from the table of three.
- **Standalone-tarball operators.** They run their own unit (`docs/deploying.md`), so the growing restart delay in stage 1 does not reach them.

### S12. The stated remedy does not cure a pre-hash-tracking database

Lands on: "The arrival rule", last paragraph.

Refused databases are "reset or taken to the last superseded migration on a pre-A9 build first". Taking a database forward on a pre-A9 build leaves its `(pre-hash-tracking)` rows as they are, so that class is refused again. For it the only remedy is a reset, and the refusal message should say which of the two applies.

### S13. The foreign message's choice of remedy has a third case, and the version does not identify a build

Lands on: "Migration states" (foreign), the disagreement story.

The message picks "rebase" when the recorded version equals the running one and "install the newer version" when a newer one is named. Case (b) with a version bump between gives a recorded version older than the running one, which neither covers. Confirmed: `version::running()` is `CARGO_PKG_VERSION` alone, and main between a merge and its release pull request carries the previous release's version, so "applied by Seedling 0.41.0" can name a main build, a release or any branch. If the message is to choose a remedy, `applied_by` needs something that identifies the build.

### S14. A reused name with different text is skipped with only the digest warning

Lands on: the "done" of the two-branches story ("no database anywhere that silently skipped a migration or ran a different one under the same name").

Names are chosen by the author alone and are descriptive, and three branches today carry a migration for the same feature. If two branches pick one name with different text, the second author gets an add/add conflict and renames theirs, but their development database already holds a row under the old name, which is now main's migration. It is "applied", main's text never runs there, and the only signal is the non-gating digest warning. Either soften the claim or say that this warning in particular means reset.

### S15. The growing restart delay is unit-wide

Lands on: Stage 1.

It is added for one deterministic failure and would apply to every cause of a daemon exit, lengthening recovery from a transient crash while the reconciler is absent. After a fix release is installed on a host deep in the delay, the story's "restart applies both, starts" may also need a manual restart; whether `try-restart` acts on a unit waiting to auto-restart is a hypothesis I did not test. The cap is not stated.

## Nits

- **N1.** "v89 ... creates 87 change-tracking triggers" is wrong. Confirmed by grep: v89 creates 81; the 87 is the total across v39 (3), v67 (1), v89 (81) and v96 (2), and not all are change-tracking.
- **N2.** The rider asks for "a second migration to bring the two populations level", but that migration cannot tell which population it is on except by inspecting the schema. Say so, or the first person to need it will reach for the digest.
- **N3.** A second baseline needs a name other than `baseline`; the first one's name assumes there is only ever one.
- **N4.** "Stages" holds one stage and a pre-merge step. The single stage covers the baseline, the runner, every open and its 485 call sites, a new command, a unit change, a CI script, a spec and four docs.
- **N5.** "Open to serve" uses "serve", which in the specs is what the proxy does (44 uses). These are code-facing names, so it matters little.
- **N6.** The table of three opens puts "the test constructors" under open to migrate, but tests of the check and of refusal need the other two, and the decision table needs constructors for each of its six rows.

## What I tried that held

- The decision table's six rows against failure-modes §1: unreadable is kept apart from absent in both tables, and "absent with user tables" is refused. Only the empty `schema_version` case (C2) gets through.
- Run and check against §2 and §7: the row is written in the migration's transaction, one writer, nothing updates it.
- §3: names are matched exactly; nothing matches by prefix now the `v` prefix is gone.
- §5 for the failed run: back-off, classification and exit path are all named, and no terminal state is added.
- The opens: `main.rs:329`, `:651`, `:656`, `operations.rs:68`, `gates/run.rs:574`, `caddy/startup.rs:115` and `resolver/startup.rs:85` are as the model says, and `postinst` opens no database (its `bootstrap_identity` goes through `seedling-ctl`).
- The merge queue claim: `merge_group` is on the Rust, specs, coverage and frontend workflows, and the release workflow says main uses a queue.
- The baseline's v89 singleton-row risk and the gate's table-content comparison: the gate as specified would catch it, including a `change_seq` moved by seed inserts.
- A pre-A9 binary on a converted database, two daemons racing on the run, a copied-in database, a hand-edited table: each answer survived as stated.
- "Late", "foreign", "fence" and "baseline" against the specs: no existing use of any.
