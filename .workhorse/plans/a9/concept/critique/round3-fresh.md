# Round 3: fresh-eyes critique of the A9 concept model

Read in full: the working doc, `research/product.md`, `docs/failure-modes.md`, `.workhorse/rules.md`.
No earlier critique was read.
Checked against the tree: `db.rs` call sites, `services/seedling.service`, `.github/workflows/`, `justfile`, `docs/deploying.md`, `docs/dev-vm.md`, `etc/ci/`, and a vocabulary sweep of `.workhorse/specs/`.

One experiment was run, outside the repository. The hundred SQL files were applied in order to an empty SQLite file, the result was dumped with the `sqlite3` shell, and the hundred were then replayed over the populated schema. Findings marked "measured" come from it.

Counts: 1 critical, 14 suggestions, 7 nits.

## Critical

### 1. The transition records the baseline on a database the legacy runner never placed

Where: "The switchover: two releases", the third row of the run's decision table, and the Trade-offs entry that deletes the completeness check.

The model says "nothing has to place the database, because the legacy runner has just placed it" and "the database is then at exactly the legacy set". Neither holds. The legacy runner applies everything above `MAX(version)` and `verify_migrations` reads only the versions the binary knows (`product.md` §1, "Rows for versions the binary does not know are never looked at"). So a database holding rows above the legacy set's last version passes the legacy runner untouched and unrefused, which is the very "database newer than the binary" hole the card exists to close.

Two of the four colliding branches are this case today. `workhorse/r9` and `workhorse/l11` carry main's v101 unchanged and add their own `v102.sql`. The doc claims the legacy runner "panics on ... the four colliding branch databases". It panics on two (n11 and m10, whose v101 text differs from main's). On an r9 or l11 database every known hash matches, nothing runs, the transition records the baseline and drops `schema_version`, and the only evidence that the database carries an extra migration is destroyed in the same transaction. What follows depends on the extra migration. A table it created makes the later named migration fail on every start with "table already exists", against a database the status command reports as clean. A column it added, or data it rewrote, is never seen again. The high-water mark's silent skip (a row for N hides a missing N-1) also passes straight through, and the doc itself names that defect under "The migrations table".

This is failure mode §1 in its plain form: "could not determine" (rows the build cannot judge) becomes a definite answer (baseline applied). The Stages line "in-flight branches ... reset their databases" is a request to people, not a property of the transition.

What it would take: before recording the baseline, compare the set of versions in `schema_version` with the legacy set and refuse on any difference, naming the versions. That is one query, needs no frozen hash list and no fold point, and it is the foreign refusal applied to the last legacy open. The cut "completeness check" was tied to the frozen list; this one is not.

Confirmed by reading `product.md` against the branch table in its §6. Not executed against a branch database.

## Suggestions, ranked

### 2. The flag day refuses after dpkg has replaced the binary, and "the transition release" is a window of releases

Where: "The removal release", DEB#upgrade note, the Stages.

The two-release switchover is settled. Its mechanics are not sound as written. The repository tagged 21 releases in December 2026 (confirmed from the tags), and `apt upgrade` moves a host to the newest one. A host that does not upgrade inside the window between the transition and the removal skips the whole window, however many releases it holds. The refusal then arrives from the new daemon, after unpack, which is the objection the doc raises against the general fold ("after dpkg had already replaced the binary") and then accepts here without comment. The remedy is "install a particular older version", for which `docs/deploying.md` has no recipe and the APT repository no stated retention, as the doc admits elsewhere.

Nobody is in a position to exercise the stated judgement either. "Whoever cuts the removal" does not exist, because `release-pr.yml` releases on every push to main, so the removal ships when its pull request merges. Nothing in the model tells that person which hosts have started on a transition build.

What it would take: name the window (first and last version carrying both systems) and have the refusal name it; decide whether the package refuses the upgrade before unpack (the package has no `preinst` today, and a `preinst` is handed the old version); state how long the APT repository keeps the window's versions; and say what evidence the person merging the removal looks at.

### 3. The stale-text warning goes quiet for the developer it was scoped to

Where: "The migrations table", the story "A contributor edits her own unmerged migration", step 8's "one silent skip" paragraph.

The warning fires only where `applied_by` equals the running version. `version::running()` is `CARGO_PKG_VERSION` (confirmed), and the version moves with every release, about 21 times a month. Ana applies `mesh-settings` on Monday, rebases across a release on Tuesday, edits the file on Wednesday, and gets no warning, because her row says the old version. The same-name collision case, where the doc says "the hash warning is the only signal", fails the same way: the second contributor has by definition just rebased. The discriminator separates "this build" from "an older release" and the developer is on both sides of it within a day.

What it would take: a discriminator that survives a version bump. Candidates the model already has evidence for are whether the build is a release build, and whether the migration is in the base order. Either is a decision for the author; the present one does not deliver the story.

### 4. "Moved untouched" and "one transaction" cannot both be true of the legacy runner

Where: "The switchover", Stages item 1, "Schema migration run".

The legacy runner creates `schema_version` and runs two `ALTER`s outside any transaction, opens its own deferred transaction, commits, and then verifies and seals hashes in autocommit (`product.md` §1). The model needs it to run inside the run's `IMMEDIATE` transaction, after the run's decision, without creating `schema_version` (which would turn a fresh database into a legacy one before the decision reads it), and with its panic left as a panic inside an open transaction. Those are four changes to code the Stages describe as untouched, in the release where its behaviour is what "establishes the database's identity". The third decision-table row also sends an unreadable `schema_version` to this runner, whose `.unwrap_or(0)` reads it as version 0, so the §1 defect the new table is praised for removing is kept on the one path that still reads the old table.

What it would take: list the changes to the legacy runner as changes, and send "`schema_version` unreadable" to an error rather than to the transition.

### 5. The baseline is a processed dump, and the "plain CREATE" property is not what a dump gives

Where: "How it is built", "How it is checked", and the paragraph calling the plain-`CREATE` property "load-bearing in three places".

Measured: the `sqlite3` shell's dump of the ladder-built database emits `CREATE TABLE IF NOT EXISTS` for six tables, every one that a migration rebuilt by rename (`resource_instances`, `site_service_endpoints`, `tls_policies`, `tls_certificates`, `queued_operations`, `current_operation`), plus one for `sqlite_sequence`. It also emits `PRAGMA foreign_keys=OFF`, its own `BEGIN TRANSACTION` and `COMMIT` (which fail inside the run's transaction), `PRAGMA writable_schema=ON`, `DELETE FROM sqlite_sequence` with two inserts, and the `schema_version` table with its hundred rows. So "by dump, never by hand" needs a processing step the model does not name, and the claim that the structural comparison "can only catch hand-edits made to the dump afterwards" understates what that half of the gate guards, since every baseline has such edits.

The three load-bearing uses still work today, because 78 tables are plain and the first of them fails. That is an accident of which tables were rebuilt, in a file nothing protects after the removal release.

What it would take: name the processing (ideally a script that lives for the transition release), and assert in the build or a test that the baseline holds no `IF NOT EXISTS`, rather than deriving the property from how the file was made. Say whether `sqlite_sequence` is inside the row comparison.

### 6. The transition release is one-way, and the story that says so dismisses it

Where: "A pre-A9 binary meeting a converted database", "An operator rolls back to an older Seedling".

The doc calls this case "not worth designing around, because a pre-A9 binary predates the only release that could put a database into this state". That is the description of an ordinary rollback from the transition release, which is the largest and newest run in the model and the release most likely to be rolled back. Measured: the replay fails in `v07.sql` on "duplicate column name: uninstalling" after 13 statements, with `v02`'s drops rolled back, so the safety claim holds. What the operator gets is a five-second restart loop from the old unit, printing a column error with no mention of versions, and no document says the release cannot be left.

What it would take: the rollback story and `docs/deploying.md` say that the transition release cannot be rolled back past, with the remedy, and the release notes for that release carry it. The old binary's message cannot be changed.

### 7. One shared development database across worktrees makes the foreign refusal routine, and the answer is a manual recipe

Where: "A development database and its branch disagree".

`justfile` fixes the data directory at `/opt/seedling` for every checkout (confirmed), and this repository works in one worktree per card. Each switch between two worktrees with different migration sets is a refusal in both directions. The recipe is stop the daemon, move the database aside under a label, switch, move another back. Step count is four or more per switch, with running containers that belong to the other database's view of the world, which the doc notes for reset and not for set-aside. For an unattended agent the fatal line offers three remedies, of which one (reset) destroys state and is the only one that needs no judgement.

The model lacks a concept here. A development database belongs to a branch, and nothing names that or carries it. `data_dir` is already a `just` variable.

A hazard in the recipe as written (hypothesis, depends on whether the daemon's connections closed cleanly): "a file move either way" moves `seedling.db` and leaves `seedling.db-wal` and `seedling.db-shm` behind for the next database to find. The recipe has to move all three with the daemon stopped.

### 8. The prefix check contradicts the three-tier resolution rule for a child ahead of its tracker

Where: "Migration order", the quoted rule and "the resolved order equals the base order followed by the branch's new names".

Hypothesis, not run. A tracker holds `main(old), T1`. Its child holds `main(old), T1, C1` and takes main in directly, gaining `M`. The rule gives `M, T1, C1`. Checked against its base, the tracker, the base order `…, T1` is not a prefix of `…, M, T1, C1`, so a resolution that follows the header is failed by the check written to confirm it. The reverse also bites: once the tracker takes main in, every child's unreleased database holds `T1` before `M` and the tracker's own order is no longer an extension of what its children ran. The story walks only the two-branch case on main.

What it would take: walk a tracker and child flow as a story, and either define the check as "base's names appear in base order, and main's come first" or forbid a child from taking main except through its tracker.

### 9. "Recorded by the transition" has no state to live in

Where: "The migrations table" (four columns), "The switchover", the status command.

The status command is to show the baseline as "recorded rather than applied", and the never-edit rule for the baseline rests on that population being distinct. The row has name, time, version and hash. After the removal release no code knows which version was the transition, so the fact has to be stored, and no column stores it. Inferring it from `applied_by` equalling a hard-coded version fails for a window of releases (finding 2).

### 10. Spec citations inside migration files force edits the editing rule does not allow

Where: "Where it lives" (`-- spec:` comments, `check-spec-citations.sh` learning `.sql`), the editing rule, "a baseline is never edited after it merges".

`check-spec-citations.sh` fails a citation whose anchor no longer exists (confirmed from the script). Once it reads `.sql`, renaming a spec section forces an edit to every migration citing it, the baseline included. The house rule admits two reasons to edit a merged migration and this is neither; the baseline admits none. Each such edit changes the hash, which covers the whole text, so "text differs from this build's" grows on every host with spec housekeeping, and the reviewer's "modifies: baseline (already on main)" comment fires for a comment change. Over five years that buries the one signal the hash exists to give.

What it would take: either keep citations out of the hashed text, or hash something that ignores comments, or leave migration files outside the citation check.

### 11. The run and the check are one decision written twice, and the status command needs it a third time

Where: "Schema migration check", Trade-offs ("the run and the check decide separately").

The argument for two tables is that a serving open must not reach an "apply" outcome. That confuses deciding with acting. The status command must already print "what each refusal in the two decision tables would say" while applying nothing, so a pure verdict over the evidence has to exist. With it, the check maps "fresh" and "legacy" to refusal in one line. As written there are two tables that must agree on "unreadable" and "present" by convention, and a third reader reproducing both, which is the shape failure mode §8 describes. "The comparison" is named in bold as what all three share and appears in neither the seven concepts nor the glossary, while "migration states", which is only its output, is counted as a concept.

### 12. The safe default name fails on a fresh path, and the entry-point table says otherwise

Where: "How a database is opened", first row.

The row lists "every test that wants a working database without caring how it got there" under open to serve. Fifteen test call sites open a fresh temporary path with `Db::open` or `DbHandle::open` (confirmed: `gates/tests.rs`, `breakers/tests.rs`, `db/tests.rs`, `postgres/readiness/tests.rs`, `translator/tests.rs`), and under the check each gets a refusal. They move to the migrate constructor, so in tests the habitual name becomes the run, which is the rote reach the default was meant to prevent. Small in size; the table should be right, because it is what the call-site sweep will be done from.

### 13. Stopping the daemon from inside an open is underdescribed

Where: "Foreign at a check ... stops the daemon".

The check lives in `Db::open`, a library constructor called per operation and per gate run from task code. The model does not say how a constructor stops the process, what the in-flight operation's record looks like afterwards, or how the path is tested. The condition is also noticed only at the next per-operation open, so an idle daemon runs on a changed schema through its long-lived connections for as long as nothing is queued. Both are tolerable; neither is said.

### 14. Nothing tells an operator before an upgrade whether it is one-way

Where: "An operator rolls back", last paragraph.

A release-notes marker per release does not answer the operator's question at this cadence, which is about a jump across many releases. The status command answers it only after the new binary is installed. Whether git-cliff can derive a marker from a changed path, as the doc assumes, is unverified (hypothesis: its parsers read commit messages, not file lists).

### 15. Missing stories

- The person merging the removal, covered in finding 2.
- A child card on a tracker branch, covered in finding 8.
- A standalone-tarball operator, who has their own unit, no `postinst`, no back-off, and for whom "install the version this host was on" means a tarball they may not have kept. Mentioned in a Stages aside, never walked.
- An agent meeting a refusal unattended, which is how most work in this repository is done. The check's failure message was written for it; the daemon's fatal lines were not.
- Whoever is not on the host when it stops starting. The doc lists this as open; it is the same gap in the upgrade, failed-run and rollback stories, so three of the operator stories do not finish.

## Nits

16. `seedling schema status` uses bare "schema" one paragraph after the doc rules that "schema" unqualified keeps its parameter-schema sense. The command is the string operators will type most.
17. "Applied" is left unqualified while "pending" is qualified for clashing with spec vocabulary. The specs use "applied" 43 times, including "applied evaluation" in SEC#migration, the one spec section already called Migration. "The transition" likewise meets seven uses of state transition.
18. Counts in "How it is built" do not match the tree. Measured: 84 tables, 87 triggers of which 83 touch `change_seq`, and 28 explicit indexes (96 index entries with automatic ones). The doc says 96 tables, 81 triggers, 30 indexes.
19. Migration names allow hyphens and a Rust part is `<name>.rs`. A hyphenated file is not a module name, so every Rust part needs a generated path attribute, and `cargo fmt` may not reach files declared only from generated code (hypothesis).
20. `crates/core/src/build.rs` is not where a build script lives; `crates/core` has no build script today.
21. `check-insert-or-replace.sh` exempts paths containing `/migrations/`, which `legacy-migrations/` does not match. Harmless now, since no legacy file uses `INSERT OR REPLACE` (confirmed), but "keeps its existing path exemption unchanged" is not accurate for the moved files.
22. "Legacy set", "legacy runner", "user tables" and "the comparison" carry weight throughout and are absent from the glossary. `check-schema-order.sh` defaults its base to `main` in a jujutsu repository where the local bookmark may lag `main@origin`.

## Tried and found sound

- Replaying the ladder over a converted database does fail inside the transaction (v07), as claimed.
- No legacy table is named `migrations`, so the new table's presence is unambiguous.
- `resolver_state`, created by a raw open outside any migration, cannot make a fresh database look populated, because the only raw opens come after `main.rs:329` in the same process.
- `try-restart` on a unit waiting in its restart delay: by systemd's job rules it should restart, since the unit is activating rather than inactive. Not run; the doc already asks for the check.
- "Foreign", "late", "baseline" and "fence" are free in the specs (zero uses of the first three in this sense).
- A merge queue exists (`merge_group` in `rust.yml`), so story step 7 is real. `release.yml` does trigger on any `v*` tag, as the doc says.
- Conflict markers from jujutsu are not valid names either, so the build's refusal holds under `jj`.
- Empty `migrations` table, deleted row, added row, copied-in database, two daemons at start: each answer in "Hard cases" survives, given finding 5's assertion.
- No fault filed: the reasoning holds for a failed run and a foreign check.
