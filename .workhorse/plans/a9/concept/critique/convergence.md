# Convergence critique: A9, migration approach

Written by a critic who had not seen the card before, from the two research files and the three directions, plus a look at the release tags and CI workflows to test two assumptions the directions make.

## Recommendation

Take **direction B's frame**: a schema step identified by a name its author chooses alone, with the order held once, in one small append-only file that every step-carrying branch extends.
Change B in four places, each named below, most of them by taking A's answer.
Take nothing structural from C.

The recommended model in one paragraph.
A **schema step** has a **step name** and lives in one SQL file, with a Rust backfill beside it where needed.
The **schema order** is a plain file of names, append-only on main, from which the build generates the list of steps.
Each database holds a **schema ledger** with one row per step it has applied.
The **schema run** at daemon start applies every listed step the ledger lacks, in order, in one all-or-nothing transaction, and every other open performs a read-only **schema check**.
The daemon refuses to start on a ledger holding a step its build does not list (a **foreign** step), naming the step, the version that applied it and the running version, and there is no command to override that.
A step that is missing but belongs before one already applied (a **late** step) is applied, recorded as out of order and logged.
Nothing enforces that a step's text is unchanged.

### Why B's frame and not A's

The choice between A and B comes down to one trade. B makes two step-carrying branches conflict in git every time, and A replaces that with the release fence.
A's case rests on the fence being rare.
A's own text says the restamp is "not rare for a long-lived branch across a weekly release cadence".
The repository does not release weekly.
It tagged 21 releases in December 2026, five of them on 25 December, because the release PR follows pushes to main.
At that cadence a release ships shortly after almost every step merges, so the fence would fire on an open branch whenever the step that just shipped carries a later stamp than the branch's own, which is roughly every second time.
That is about half as many events as B's conflict, and each event costs more than B's.

| | B's conflict | A's fence |
| --- | --- | --- |
| how the author learns | the PR shows a conflict at once | a check fails the next time CI runs; a PR that was green before the release stays green until it reaches the merge queue |
| the fix | rebase, keep main's lines then your own, push | rename the file to a new stamp, push |
| CI | one rerun | one rerun |
| the step's identity | unchanged | changed, so every database that ran the branch's step now holds a foreign step and has to be reset or edited by hand |
| what it guarantees | one order on main, for every database that follows main or releases | fresh-install order for hosts that install tagged releases only |
| what it depends on | the base branch's file, which CI already has | the latest release tag, the release workflow and the CI clock |

So the fence is a real guarantee (the induction in A holds for release-to-release upgrades) bought with a chore of the same kind as B's, somewhat less often, with a worse side effect and a narrower reach.
It also leaves a gap A does not discuss.
A PR whose fence check passed before a release was tagged can merge after it, and the violation is then found on main or at the next release, where the only fix is to restamp a step that main-following hosts have already applied.
B has no equivalent gap, because append-only is checked against the branch being merged into and needs no knowledge of releases.

The second reason is who is protected.
Seedling is unshipped, so today every database is a development database or a host following main.
A's guarantee excludes exactly those; on them a late step is applied in an order no test ran, and A's worked example concedes this for `proto-1`.
Under B a database that follows main never meets a late step at all.

The third reason is that the conflict is not a new cost.
Today the `MIGRATIONS` array and the literal `MAX(version) == 101` assertions already conflict on every concurrent pair.
What hurts today is the resolution, a renumber that breaks every database that ran the branch.
B keeps the conflict and removes the damage, which is also the argument of the reylo post the card itself points at.

One correction to B's own account of what the conflict buys.
B says the conflict forces the combined order to be tested before merge.
The CI workflows already declare `merge_group` triggers, so where the merge queue is on, the combined result is tested before merge under any direction.
What the conflict buys that a merge queue does not is the single agreed order itself, with stable identities and no coupling to releases.
That is enough.

### Why C loses

C's cost is not defensible for this card.
It would put 1,500 to 2,000 lines of owned schema-diff and table-rebuild code on the start-up path of every host, with a fixture database per release to maintain, in order to fix a problem that is about identity.
Its own count says 42 of the 100 shipped migrations would still have needed hand-written notices or one-shots, and those one-shots are worse than steps in the one way that matters for upgrades, because they run against whatever the schema has become, so a host skipping releases meets combinations no author saw.
It introduces new failure classes the current scheme cannot have (a normaliser that disagrees with itself between hosts, a cosmetic edit to a check constraint rewriting the whole event history table at start).
It also asks an operator to remove a blocking stray from a production database by hand, the only dead end in any direction's operator stories.
Its vocabulary avoids "reconciliation" and "desired state" by synonym only; "declared schema", "live schema" and "conform" are the reconciler's concepts renamed, which is the confusion the vocabulary lens warns about.

## What is taken from the other directions, and what is left

### Taken from A

1. **Late steps are applied and recorded, not refused.**
   In B as drafted, a late step refuses the start and `seedling schema allow` applies it.
   With an append-only order, a late step can only arise on a database that ran a build off main's line, which means a branch build.
   Those databases are disposable, the refusal fires at every rebase (B's story S2, step 7), and the developer is asked to judge independence "alone, with no tool", so the command would be run by rote.
   A's answer keeps the evidence (the ledger position, an info log, a mark in the status output) without the ritual.
   It is safer under B's frame than under A's, because main-following hosts are no longer in the affected population.
2. **No way past a foreign step.**
   B's allowance lets an operator run an older build on a newer schema "at your own risk", which undoes the settled refusal with one command.
   A's reasoning is right, since a flag shipped in every release binary would be used on production the first time a rollback is refused.
   With points 1 and 2 taken, B's **allowance** concept, the **carried** state and the `allowed_foreign_at` field all go.
   The allowance was one concept doing two jobs (apply out of order, and tolerate the unknown), which is a concept-definition fault in its own right.
3. **The name "schema ledger".**
   "Record" appears over 300 times across the specs as a plain word (INFRA#database's "stored record", HIST's "every record"), so B's "step record" would not read as a term.
   "Ledger" appears nowhere in the specs.
4. **Legacy conversion refuses what it cannot place, and invents no names.**
   B converts a colliding branch's row into a made-up step, `v<n>-unreleased`, and then offers `seedling schema rename` to relabel it.
   A stops the import and names the version, and the database is reset.
   For an unshipped product whose only such databases are the four branches' development databases, A's is the smaller answer, and it removes the last use of `rename`.
   B's frozen table of the 100 released hashes is still needed to tell the two cases apart.
5. **The written rule for new Rust-backed steps.**
   Write rows with the step's own SQL against the schema as of its place, and call crate code only for derivations the running binary must agree with.
   B supplies the matching test obligation (seed the old shape, run forward, assert), and the two belong together.

### Left out of A

- **Stamps and the directory scan.** A date in the name suggests an order that the order file, not the name, decides.
- **The release fence and the future-stamp check.** Replaced by the append-only check, which is a prefix comparison of one file.
- **The edit check.** The card drops enforcement of unchanged text. A check that old and new text produce the same schema brings enforcement back in a softer form, needs a schema comparison in CI and file history to feed it, and by A's own account does not see data. B's house rule (edit a merged step only so that it succeeds or compiles) is the proportionate answer. The digest stays as information.
- **`/infra/schema` and `seedling-ctl infra schema`.** A running daemon has applied its build's whole order by construction, so the Operator Interface would have nothing an operator acts on. The offline command covers the moments that matter, which are the ones where the daemon is down.
- **The marker that makes pre-A9 binaries panic.** See the third open call; if the baseline is not taken now, A's deliberate marker is better than B's reliance on the old runner failing part way through a replay, and should come back in.

### Kept from B as drafted

- Step-keyed refusal, with the empty step as the way a data-shape change marks a database.
- The order file holding names alone, with no chained hash, and the build failing on conflict markers, duplicates, unlisted files and listed names with no file.
- "An unreadable ledger is an error, never nothing applied."
- The digest covering the backfill source as well as the SQL.
- `seedling schema status` on the daemon binary, read-only and usable with the daemon down.
- A spec of its own for the daemon's schema, linked from INFRA#database, so the terms have a home.
- Deleting `DELETE FROM schema_version` from `v02.sql`. A never notices that this line would fail on a fresh database once the old table is gone, which is a sign B was worked closer to the code.

### C

Nothing structural.
Two observations from it are worth carrying as notes, at no cost.
First, the obligation that a step rebuilding a table must recreate its triggers (v67, and v89's 81 change-tracking triggers) is the commonest way two steps interact, and the existing test listing every configuration table is what catches it after a merge.
Second, C is the only direction that honours the settled refusal literally, with a single row saying which Seedling last wrote the database.
If the person rejects the step-keyed reading in the first open call below, that one row is the part to take, and it is small.

## Where A and B agree

Two drafts written independently reached the same answer on all of the following, and C agrees on the starred ones.
That agreement is evidence, and none of these should be reopened in the build.

- The database's record is a set of applied steps, one row each, replacing the high-water mark.
- The daemon refuses to start on a recorded step the build does not ship, naming the step, the version that applied it and the running version. This is a sharper form of the settled rollback answer than a version comparison, because it refuses exactly when the schema differs.
- A rollback across a release that added no step starts.
- The whole run is one transaction, so a failed start leaves the database as the previous version left it and installing that version restores service.*
- Only the daemon's first open applies anything. Every other open checks and writes nothing.*
- The text digest is kept as information and gates nothing.
- No fault is filed for a failed run, because the fault store is in the database that did not come up. The journal and an offline command are the reporting path, and systemd's restart delay grows to a cap.*
- An offline, read-only subcommand of the daemon binary shows the state with the daemon down.*
- No reverse steps, no per-step transactions, no adopted crate, no data-directory lock in this card, `resolver_state` left alone.
- The 100 shipped migrations stay as they are until a later baseline folds them, which also retires v58's and v67's calls into current crate code.*
- The word is "schema step", never "migration" and never a bare "step", and the schema has no "version".

## Lens by lens

### Stories

Steps a person takes, and dead ends.

| story | A | B as drafted | C | recommended |
| --- | --- | --- | --- | --- |
| add a schema change | one file | one file and one line | one edit when additive; a file edit, a notice and a one-shot for the other 42 in 100 | one file and one line |
| two branches merge | nothing, or rename, push, CI and reset the development database when a release has shipped a later stamp | rebase, one-line resolve, push, CI, then `allow` on the development database | nothing unless they touch one table | rebase, one-line resolve, push, CI |
| operator upgrades | nothing | nothing | nothing | nothing |
| development database ran a branch step, then main | refused; switch back, wait, reset or edit the ledger by hand | refused; one command carries the step | starts, with the stray filed as a fault | refused; switch back or reset |
| daemon will not start after a failed step | journal, status, then roll back or wait for a fixed release | the same | the same for a one-shot; hand SQL on production for a blocking stray | as A and B |
| dead ends | hand-editing the ledger is offered as an exit | none | removing a stray by hand on a production host | none |

The most common story is adding a change, and A makes it cheapest by one line.
The second most common is the merge, where A is cheapest when the fence does not fire and dearest when it does.
The rarest and most serious story is the failed start on a production host, where A and B are identical and C is worst.
The recommended model is one line dearer than A on the first story and predictable on the second.
It is dearer than B as drafted on the fourth, where a reset replaces a command; that is the price of having no override.

### Concept definition

| | A | B as drafted | C | recommended |
| --- | --- | --- | --- | --- |
| concepts a contributor must hold | step, stamp, catalogue, ledger, run, check, fence, edit check | step, name, order, record, run, check, allowance | declared schema, live schema, delta with six classes, notices of two kinds, one-shot, one-shot ledger, stamp, conforming run, horizon, ladder, guard | step, name, order, ledger, run, check |
| one concept doing two jobs | the stamp is identity and order, and needs the fence to make the second job safe | the allowance applies late steps and tolerates foreign ones | the one-shot is both a backfill and the escape hatch for any structural change | none |
| two concepts doing one job | fence and edit check both stand in for an order nobody verified | none | one-shots and the legacy ladder are both ordered once-only work | none |

B separates identity (the name) from order (the file), each with one purpose and the actions that purpose needs.
A fuses them and then adds process to repair the fusion.

### Vocabulary

| term | verdict |
| --- | --- |
| schema step (A, B) | Good. Clear of "migration" in both existing senses, and of GATE's "named step" so long as "schema" is always written. |
| schema order (B) | Good. "Manifest" is taken by image and definition manifests, and "lock" would mislead. |
| schema ledger (A) | Good. Unused in the specs. |
| step record (B) | Weak, for the reason given above. |
| stamp (A, and C with another meaning) | Not needed under the recommended frame. |
| step catalogue (A) | Not needed; the order file is the list. "Catalogue" is also SQLite's word for something else. |
| pending | Usable only qualified. `Pending` is an instance lifecycle state and a cancellation state in the specs, so write "pending schema step". |
| foreign, late | Good. Neither appears in the specs. |
| carried (B) | Goes with the allowance. |
| baseline (A, B) | Free in the specs. The team also uses the word for the CIS baseline hosts run, so "schema baseline" in full. |
| declared schema, conform (C) | Poor. They rename "desired state" and "reconcile" without being different ideas. |
| one-shot, notice, horizon, ladder, guard (C) | Five coined words for what the other directions cover with "schema step" and "baseline". |

### States and edges

What each direction settles, and what it leaves the build to work out.

| edge | A | B | C |
| --- | --- | --- | --- |
| fresh database | settled, except `v02.sql` deleting from a table that no longer exists | settled, including `v02.sql` | settled; one-shots marked done unrun, guard rows written |
| part-way database | settled | settled | settled, in two transactions with a v101 resting point |
| failure mid-run | settled | settled, including the cost of rerunning a long backfill each attempt | settled |
| several opens | settled | settled, including a second daemon timing out on the lock during a long run | settled |
| what a failed check on a later open does to the operation or gate run that made it | open | open | open |
| copied-in database | settled | settled | settled |
| database from a newer build | settled by steps | settled by steps | settled by version |
| pre-A9 binary on a converted database | deliberate marker | left to the old runner failing | deliberate guard rows |
| human-edited database | not addressed | not addressed | addressed, mostly by repair |
| Rust-backed steps | rule for new ones, tests for old | tests required, digest covers the code | ladder until the horizon |
| a step backported to a release line | not addressed | not addressed | not addressed |

B leaves the fewest to the build, and the recommended model closes the pre-A9 row one way or the other through the third open call.
Three gaps remain in every direction and the spec work should state them plainly instead of leaving them implied.
The ledger is believed, so a hand-edited database is not detected and a deleted ledger row shows up as a step failing on an object that already exists.
A schema check that fails on a later open needs a stated outcome (by the house rule, an error log and a fault).
A backported step would arrive late on a release host; under the recommended late policy it would be applied and recorded, and under B as drafted it would need an override on production.

### The broader picture

| | A | B and the recommended model | C |
| --- | --- | --- | --- |
| CLI and Operator Interface | an OI method, a `seedling-ctl` command and an offline command | one offline command, nothing in the OI | one offline command and a new fault kind |
| CI | fence, future-stamp check and edit check, needing tags, the clock and file history | one prefix check of one file against the base branch, run on PRs, in the merge queue and on main | fixture databases for every release in the horizon |
| release process | the release workflow gains an authoritative gate | unchanged; releases are cut from main, and main only appends | the horizon is raised by hand, with pruning |
| cost to own in five years | two CI scripts and a rule about restamping | a file of a few hundred names, shortened by a baseline | an engine the team maintains and must trust with every row |
| works outside the context it was drawn in | the fence assumes rare releases, which is false here today | assumes one main; a release line would need the late policy | assumes every release keeps a fixture |

A is the direction that shows overfocus.
Its stories are internally consistent, but they were refined against a weekly cadence the repository does not have.

## Calls left for the person

1. **A late step on a database: apply and record, or refuse.**
   Recommended: apply it, record the position and log it, as A does.
   The alternative is B's refusal, which then needs either the `allow` command back or acceptance that a development database is reset whenever main gains a step ahead of a branch step it has run.
   This depends on how much the team values development and prototype databases surviving a rebase, which the directions cannot know.
2. **Whether refusal keyed on steps satisfies the settled rollback answer.**
   The settled answer says a database written by a newer Seedling refuses, naming both versions.
   A and B both refuse on an unknown step and name both versions, but a rollback across a release that added no step starts.
   With several releases a day, most of them without a step, a version-keyed refusal would block nearly every rollback and would refuse a developer switching to a branch cut before a version bump.
   Recommended: confirm the step-keyed reading and the empty-step convention.
   If the literal reading is wanted, add C's one-row record of the last version to write the database, and nothing else of C.
3. **Whether the baseline happens at the switchover instead of later.**
   Both A and B defer folding the 100 legacy steps into one baseline, and both note that Seedling being unshipped means it could be soon.
   Doing it at the switchover would remove legacy conversion, the frozen hash table, the pre-A9 question and v58's and v67's dependence on current code in one move, at the price of refusing any database not already at v101.
   Recommended: decide this before speccing, because it removes more than it adds; if the answer is "later", bring A's marker for pre-A9 binaries into stage 1.

## What would make this recommendation wrong

- **Releases become much rarer than step merges.** If releases went to weekly or monthly while several steps merged between them, A's fence would fire seldom and A would be the cheaper model for contributors. The December tag history says the opposite, but it is a fact about process and process changes.
- **The conflict turns out to queue work.** B concedes that the last of several step-carrying branches may rebase several times. If measured CI time or review-loop reruns make that a real queue for the team's agent-driven cards, the cost is higher than judged here. The migrations directory saw 26 commits in December, which suggests a handful of step merges a week, not a constant stream.
- **Branch-build databases matter.** If test or prototype hosts run branch builds against data nobody wants to lose, applying late steps silently is the wrong default and the first open call should go the other way.
- **Seedling starts shipping from release lines as well as main.** Backported steps break the property that each release's order begins with the previous release's whole order, and the model would need a stated answer for them.
- **Someone wants the schema readable in one place, or hand edits detected.** Those are the things C offers that the recommended model does not. They were not asked for by the card, and if they are wanted they are a separate piece of work whose cost should be argued on its own.
