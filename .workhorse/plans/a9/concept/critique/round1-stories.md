# Round 1 critique: stories, concept definition, vocabulary

Critic: stories / concept definition / vocabulary lenses, against `.workhorse/working-docs/a9/working-doc.md` at round 1.

Read: the whole working doc, `concept/log.md`, `concept/research/product.md`, `.workhorse/specs/` (every file greppable for the vocabulary check), `.workhorse/rules.md`, `justfile`, `crates/daemon/src/main.rs` (open ordering), `.github/workflows/` (merge queue), `etc/ci/`.

Checked and found sound, so not reported: the caddy and resolver raw opens do come after the first `Db::open` (`main.rs:329` vs the driver at `:469`), which research left "not established"; the merge queue the CI section assumes exists (`merge_group` in four workflows); the claim that `verify_migrations`' hash is the only thing standing between a branch `v101` and silent divergence today; the rollback story's route (a), where the all-or-nothing run genuinely leaves the previous version a clean database.

Counts: 3 critical, 10 suggestions, 5 nits.

---

## Critical

### C1. The baseline rule adopts a colliding `v101` as if it were main's

**Where.** "The schema baseline" > "Databases arriving with the old table"; the bullet in the same section claiming the four open branches' databases are refused; the first Trade-off.

**What is wrong.** The rule reads one number. Research records that `workhorse/n11` and `workhorse/m10` each add a `v101.sql` holding the held-Postgres-databases change, while main's `v101` is the published-events change. A development database that ran either branch has `MAX(version) = 101` and is therefore *not* refused: it is at "exactly `v101`", so the rule records the baseline as applied, drops `schema_version`, and declares the database to be at the baseline's schema when it is missing main's `v101` objects and carries objects the baseline never creates. Every migration after that runs on a schema the model believes it knows. The doc asserts the opposite in the same section ("the databases this refuses ... including the four open branches' databases that ran a colliding `v101` or `v102`"); that holds for the `v102` branches (`r9`, `l11`) and is false for the two `v101` ones.

This is the precise failure the card exists to end, reintroduced at the one moment the model cannot check for it, and it is a regression: today `verify_migrations` panics on exactly these databases, because the stored hash for `v101` does not match the build's.

**Fix.** The old table has a `hash` column. Compare the `v101` row's hash against the one released value, as a single constant rather than the frozen table of a hundred that was rightly cut, and refuse on a mismatch or a null. Failing that, the adoption rule must be keyed on something other than the number, or the switchover has to refuse every database it cannot positively place and the doc has to say so plainly.

### C2. The later-baseline path contradicts the foreign rule

**Where.** "Stages", final paragraph ("A later baseline ... uses the same shape"); "The schema baseline"; the `foreign` row of the state table.

**What is wrong.** `foreign` is absolute: in the table, not in the order, refuse, no command or flag past it. A second baseline folds migrations that *every existing database has applied rows for*. The moment those names leave the order file, every host and every development database holds foreign migrations and is refused by name, with no way past. The second half breaks too: the new baseline is itself a name not in any existing table, so the run would apply its `CREATE TABLE`s against a populated database and fail. "With a release carrying both before the replaced files go" does not help: the problem is the release *after* that one.

So the model has exactly one transition mechanism, the one-shot `v101` rule, and claims a general one it does not have. The missing idea is already written down and given no semantics: the baseline SQL "naming the 100 migrations it replaces" is a comment nothing reads.

**Fix.** Give the baseline a fifth state and real state of its own: a baseline *declares the names it supersedes*, a row for a superseded name is neither applied-and-expected nor foreign, and a baseline whose superseded set is already fully applied is recorded without running. That one addition makes the later baseline work, makes C1's problem expressible, and lets the `v101` rule be the degenerate case of a general one rather than a rule with a shelf life. If instead the intent is that there will never be a second baseline without a flag day, the Stages paragraph should say that rather than promising the same shape.

### C3. No story, and no rule, for reverting a merged pull request that carried a migration

**Where.** Missing throughout: Stories, Hard cases, "CI", "Declined and cut".

**What is wrong.** A plain revert deletes the migration file and its line from the order. The prefix check then fails the revert PR, because main's order is no longer a prefix of the branch's. So the most ordinary recovery action in the repository has a hard stop, and the model offers no stated alternative. The half-case is worse than the blocked case: anyone who already pulled main and started the daemon has the migration in their `migrations` table, so if the line *were* removed, their database holds a foreign migration and there is no override by design. Every developer who pulled that day resets.

This is also the case the agent lens asks about: a revert is a routine unattended action, and the agent meets a red check whose message is about prefix order and whose remedy is nowhere written.

**Fix.** State the rule and tell the story: revert the code, keep the migration file and its line, and land a new migration that undoes the schema change where one is needed. Say what to do about a migration merged but not yet released (the same thing, because development databases are already past it). The prefix check's failure message should name this remedy, since that message is where a person or an agent will first meet the rule.

---

## Suggestions

### S4. The order-file conflict rule is under-specified for an unattended resolver

**Where.** "Migration order" > Actions; story 2, steps 4 and 5; the order file's header comment.

**What is wrong.** Three gaps, all of which bite an agent-driven card with nobody watching.

1. The rule is phrased by merge direction ("the branch you are merging into"), but this repository uses jujutsu and the story has Ana *rebasing*, where the sides are reversed relative to a merge and jj's default markers are not git's. An agent reading conflict markers cannot tell which side the rule means.
2. "Then your own after them" is ambiguous between "the lines on my side of the conflict" and "the lines I added". It must be the second. In the stacked case, where a branch already carries a migration main has since gained (a backport, or Ben's work rebased under Ana's), the literal rule produces a duplicate name. The build catches it ("listed twice"), but the stated rule is what produced it, and the agent has no next step.
3. The rule is mechanical, so it is checkable: resolved order == base order, then the branch's names not in the base, in the branch's order. Nothing says an agent can verify its own resolution.

**Fix.** Phrase the header rule in terms of content, not sides: the names already on the branch you are landing on keep their order and come first; your own new names follow in their order; a name already present is not added again. Note that `check-schema-order.sh` run locally is the confirmation.

### S5. "Migration run" and "migration check" collide with the specs' gate vocabulary

**Where.** The two concept headings, the glossary, and every operator-facing line that would use them.

**What is wrong.** The vocabulary call (one adjective separates the two senses) holds for "schema migration", and I would keep it. It does not hold for these two compounds, which are the ones an operator actually meets. In the specs, "run" is already a noun for a gate run (GRUN, RCN) and a backup run, and an app's migration is a thing that is *run through a gate*: RCN#desired-state puts both in one sentence, "A gate run holds only what the gate holds, so the rest of the app goes on being maintained while a migration runs", and CTL#gate-runs speaks of "re-running a migration". A journal line or a fault description saying a migration run failed will be read by an operator as an app's migration gate failing, which is the far commoner event on a host full of apps. "Migration check" sits the same way against a gate's check (GATE#check). This is a real misread, not a theoretical one.

The doc's own rule says the bare word is safe only "where the context is the runtime's database", and then puts it in `seedling migrations status`, a command an operator types on a host whose other migrations are all app ones. That is an internal inconsistency.

**Fix.** Keep the bare word in `db.rs` and in file names. In spec text, log lines, the CLI and anything an operator reads, write "schema migration run", "schema migration check" and `seedling schema status` (or `schema migrations status`). The cost is a word; the benefit is that no operator-facing string is ambiguous.

### S6. The empty migration is a compatibility fence wearing a migration's clothes

**Where.** "Schema migration" > Over time; the rollback story's last line; the Trade-off on refusal keying.

**What is wrong.** It carries the whole weight of the settled refusal model: because refusal keys on migrations rather than a version, a release that changes how existing data is interpreted is safe to roll back only if someone remembered to ship an empty migration. Judged as a concept it has no purpose of its own stated, no action, no trigger, no owner, no glossary entry, and no place in the planned spec section. The trade-off admits it "depends on contributors remembering it", with no moment at which anyone is prompted to remember. Nothing in the repository can detect a data-interpretation change, so there is no check to add later either.

It is also the one thing a baseline silently destroys: fold it away and the fence it stood for is gone, while the schema it describes is unchanged (see C2).

**Fix.** Name it and give it a purpose of its own in the model, something like a compatibility fence that happens to be carried by a migration row. Give it the one action it needs, which is a review-time obligation on any PR that changes how persisted data is read or written, and say so in the spec section and the glossary. If that is judged too heavy, say outright that the backward-compatibility guarantee is advisory and that a rollback across a data-shape change is not protected.

### S7. No story for the contributor who edits their own unmerged migration

**Where.** Missing from Stories; touched only by "The digest gates nothing" and the "no text check" trade-off.

**What is wrong.** Day to day, the commonest edit to a migration is to one that has not merged, by its own author, on a branch, against a development database that already ran the earlier text. Today that is caught loudly: `verify_migrations` panics on the hash mismatch, which is what tells the author their database is stale. Under the model nothing happens at all. The daemon starts, the migration is "applied", the database keeps the old shape, and the only signal is a status subcommand that does not exist until stage 2 and that the author has no reason to run. They debug a phantom.

I am deliberately not reopening the settled call that no check gates on unchanged text; the card asked for that and it is about released migrations. The gap is that the model has no story for the development loop it most affects, and the evidence the call did not have is that the hash's day job was this, not tamper detection.

**Fix.** Tell the story, and decide what the run does when a digest differs for an already-applied migration. A single `warn!` naming the migration costs nothing, gates nothing and is not enforcement. At minimum, `docs/dev-vm.md` should carry it.

### S8. Three stories end in "reset your development database", which is not an action the model or the repository has

**Where.** The switch-to-main story, option (c); the baseline section's "Each is reset"; story 2 implicitly after a late application that went wrong.

**What is wrong.** There is no named action, no `just` recipe and nothing in `docs/dev-vm.md`. The data directory is `/opt/seedling`, owned by root and shared with the secret key files, the registered apps and the reconciler's whole view of workloads that are still running. "Start from a fresh development database" therefore means more than the sentence suggests: a developer who deletes `seedling.db` loses every registered app while its containers keep running, and the doc prices this as "one reset dearer". The no-override call is right, but its cost is systematically understated because the recovery it leans on is unnamed.

**Fix.** Name the recovery in the model (it is not one of the forbidden commands: it declares nothing about a database, it discards one), add the recipe, and say in the story what else goes with it.

### S9. The common foreign case is the one the story does not tell

**Where.** "A contributor's development database ran a branch's migration, then switches to main"; the refusal text in that story and in the rollback story.

**What is wrong.** The story told is branch to main. The far commoner one is main to a stale branch: a developer on main applies this week's migrations, then checks out a branch cut a fortnight ago whose order does not carry them. Every one of them is foreign, so the daemon refuses with "this build does not have [it]. There is no way to run this build on this database" when the actual remedy is a one-line rebase. The message is accurate and useless. Since the repository rebases constantly, this will be the first and most frequent encounter anyone has with the refusal, and the model's judgement of its cost rests on the rarer story.

**Fix.** Tell this story, and have the refusal name the remedy when the recorded version is the running one or the migrations are not in the build at all: rebase the branch, or reset. The doc already has a precedent for version-sensitive wording ("another build of the same version").

### S10. The decision function's list is not the whole decision

**Where.** "Migration run" > Action, the five numbered steps; Hard cases, "Fresh database" and "A pre-A9 binary meeting a converted database".

**What is wrong.** The doc says this is "one function every caller goes through, in this order", which is the house rule about a central decision admitting no dispatch before it. The list then omits two branches that Hard cases relies on: the fresh database (no `migrations` table and no `schema_version`), and both tables present (the pre-A9 binary case, where `schema_version` must be ignored). As written, a fresh database falls through step 2's condition and lands in step 4 with no baseline and no table.

**Fix.** Make the list exhaustive over the four combinations of the two tables' presence, each naming its outcome, and make the "cannot be read" case distinct from "absent" for both tables, not only for `migrations` (an unreadable `schema_version` must not read as absent).

### S11. Nothing shows a reviewer that a PR edits a merged migration

**Where.** "Schema migration" > Actions, the house rule; "CI".

**What is wrong.** The house rule is the only protection left on merged migrations, and it is enforced by review, yet the reviewer gets no signal. In a diff, a changed `.sql` file and a new one look alike, and the order file diff does not distinguish them. The reviewer story is missing entirely, and it is the one the model depends on most.

**Fix.** Have the CI script, which already reads the base order, report in its output which migrations the PR adds and which already-listed ones it modifies. That is a report rather than a gate, so it does not reopen the settled call.

### S12. An edited migration leaves healthy hosts permanently flagged

**Where.** "The migrations table" > the digest paragraph; the failed-migration story, route (b).

**What is wrong.** The fix release edits `mesh-settings` so it copes with the data that tripped it. Hosts where it failed apply the new text; hosts where it succeeded keep the old. From then on those healthy hosts report "applied an earlier text of `mesh-settings` than this build carries" at every status call, for the rest of the database's life, with nothing that can acknowledge it and no way to tell it apart from the case the digest exists to catch. Evidence that never clears is noise within one release cycle.

**Fix.** Either say the digest line is informational and expected to persist after a fix release, and have the status output word it that way, or let a migration's text carry a declared revision so an intended edit is distinguishable from a surprise.

### S13. The failure stories are told from stage 2 and 3, but the risk ships in stage 1

**Where.** "Stages"; the failed-migration story.

**What is wrong.** Stage 1 brings the refusals, the all-or-nothing run and the removal of the hundred files. The operator's recovery in the story uses `sudo seedling migrations status`, which arrives in stage 2, and the back-off that keeps a long backfill from re-running every five seconds arrives in stage 3, packaging-only and last. A host that meets a failing run during stage 1 has a journal line and a five-second retry loop, which is the shape `docs/failure-modes.md` §5 warns about.

**Fix.** Either reorder so the back-off and the status command land with or before the refusals, or state in Stages which stories hold only from stage 2 onwards.

### S14. The planned spec carries transitional text the house style pushes against

**Where.** "Specs", the list of what the new spec says; `.workhorse/rules.md` "Present, not past" and "What, not how".

**What is wrong.** "The refusal of a database from before the baseline that is not at the baseline's schema" is a requirement about a legacy table that will not exist on any database after the switchover, which is migration narration by the house definition, and stating it without naming `schema_version` will be hard. Separately, "schema migration" will appear in at least the new spec, INFRA and DEB, so by the house rule it is a cross-spec term and belongs in the root spec's Terminology, not a leaf spec's. Defining only the new sense also leaves the commoner sense (an app's migration, used in six specs) undefined, which is half a fix.

**Fix.** Decide whether the adoption rule is spec material at all or belongs in `docs/` as a one-release note. Put "schema migration" in the root Terminology, and define the app sense beside it.

### S15. "Backfill" is already taken, in this codebase, for a different thing

**Where.** "Schema migration" > State; the glossary row.

**What is wrong.** The repository uses "backfill" for fill-ins the *running daemon* performs outside any migration: `backfill_vhost_ports` and `backfill_redirect_targets` in the proxy start-up serving PRX#proxy-upgrades, and `backfill_app_seeds`, which v83 sets a marker table for and which runs after the secret key is loaded. Those are the deferred-backfill pattern, and they are precisely *not* part of a migration, because they need things a migration does not have. Naming the Rust half of a migration "backfill" puts one word on both sides of that line, in the one document that has to explain the difference to the author of the next Rust-backed migration.

**Fix.** Call it the migration's code step, or its Rust step, and keep "backfill" for what the daemon does afterwards. The Hard cases entry on Rust-backed migrations would then be able to state the distinction instead of relying on it.

---

## Nits

### N16. The concept is named after two of its four states

"Foreign and late" is introduced as "the two states a comparison can produce", then given a four-row table. The concept is the comparison, or a migration's state here; `applied` and `pending` are as much part of it, and the status command reports all four. Rename the section and the glossary entries accordingly.

### N17. `position` is a second ordering that can disagree with the first

The table's only consumer for `position` is the status command's "applied out of order" line, which `applied_at` already supports, and the doc has to say twice that positions are never compared between databases. Either justify it (ties within one transaction) or drop it.

### N18. An adopted baseline row does not fit the table's stated state

The adoption rule writes a row "with its time and version unknown", but the state definition says a row carries when it was applied and the version that applied it. The digest is worse: recording this build's digest for a baseline that never ran asserts the opposite of what the digest is for ("the migration's text as applied"). Say that both are absent for an adopted baseline, and have the status command show that rather than a match.

### N19. "Late" and "applied out of order" are two names for one state

The state is `late`, the status command calls it "applied out of order", and the glossary carries only the first. Pick one for operator-facing text. Of the two, "applied out of order" says what happened; "late" suggests the migration is behind rather than that this database's history disagrees with the order.

### N20. "Read-only" is doing two jobs in the status command

The command is described as read-only and usable with the daemon down. A WAL database with no live connection cannot be opened by a connection that may not write, because the shared-memory file has to be created; as root it can be, so what is meant is "writes nothing to the schema or the `migrations` table". Worth saying, because "read-only" is also the promise that makes it safe beside a running daemon.

Theoretical and reported only for completeness: "foreign" sits next to "foreign key" in a document about SQLite schemas, and "baseline" is the word BES operations uses for a host's CIS security baseline. Neither appears in `.workhorse/specs/`, and I would not change either.
