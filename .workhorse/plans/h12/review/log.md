# Review loop: the host's tailnet left out of the mesh

Rigour Medium, cap 3 rounds. Base `7e2dbe1f9` (R10's branch), card branch `workhorse/h12`.
Diff and reports in the card's work directory (not committed).

## Setting out

- The branch is clean against its base, nothing uncommitted. 55 files, +2219/-263.
- **No suppressions**: the repository has no `.github/review-hero/suppressions.yml`.
- **No custom reviewers**: `.github/review-hero/config.yml` holds project metadata and
  `ignore_patterns` (lockfiles) only, so the repository's own lens is its AI rules files.
- **No rejections** on the card.
- **The diff changes no instruction or configuration file** an agent reads: no `AGENTS.md`,
  `CLAUDE.md`, `.cursorrules`, `.claude/`, `.mcp.json` or `.github/review-hero/`. Checked as
  the round's first act.
- **What the reviewers ran with**: this worktree has no `.mcp.json`, and `.claude/` holds
  only a `.gitignore`, so no project MCP server was started for them and no project settings
  shaped them. They ran as `Explore` agents, the harness's read-only type: no file-writing
  tool, though the type does carry Bash, so "read-only" here is the agent type's limit on
  writing files, not a sandbox.
- **Accessibility was not run**: the diff is Rust and markdown, with no UI. The CLI's text
  output is reviewed by the conventions lens instead.

## Round 1

Lenses: bugs and correctness (Sonnet), security (Opus), performance (Sonnet), design and
architecture (Opus, the Fable row at Medium), the repository's own rules (Sonnet). Cold: the
reviewers were given no earlier findings, there being none.

**Found:** 1 critical, 15 suggestions, 7 nits, after merging the duplicates between lenses.
Two reviewers found the critical independently.

**The critical.** `Told.own_networks` became `excluded_networks` with the control `REVISION`
left at 2. The constant's own rule is that it goes up for a change a process of the earlier
form could not take, and this is one: an older mesh process reads the member as absent and
excludes nothing, while the daemon believes it can direct it. The plan's reasoning covered
released versions; the mechanism exists for the running process, which an upgrade leaves
alone. The same rename makes the process's own stored direction read as "exclude nothing".

**Fixed (15):** the critical; the exclusion change not hurrying the peer search; a judged way
going stale when a connection's remote address moves, which `learn` then trusts; the grace for
an unresolved given name restarting per connection and polling for ever after; `led_to`
growing without bound; the spec's silence on an address whose route cannot be told;
`exclude` keeping the new set when announcing fails; `given_anew` drained before its seeks
exist; the `AnyRoute` default documented; spec citations on the new fault, the CLI output and
two that pointed at a definition; the `Found` shape; the `Excluded` conversion; a
single-address race overwriting a peer's left-out set; `before` advanced while the node is not
running; three spec sentences carrying several MUSTs.

**Left as they are (8), each recorded with its reason:** an unjudged connection reading as not
excluded (bounded by the 30-second retry; the three-valued version belongs with relaying);
unread interfaces reading as nothing excluded (mostly closed by the critical's fix); a route
change with no link or address event (the spec's own note says a connection is kept either
way); the left-out set riding on the error type; container churn re-judging connections;
`tell_ways` batching its lookups; a netlink socket per lookup; `is_given` matching by IP alone
(a recorded decision of this card).

Fixers: grove's node (Opus, the tricky area), the control interface and the edges (Sonnet),
the specs (Sonnet). Partitioned so no two share a file.

### Round 1, stopped partway

The client had to restart for an update while the grove fixer was still working, so the round
is unfinished. What landed is committed; the rest is still to do.

**Landed (11 of the 15).** The critical (`REVISION` 3 with `own_networks` kept as an alias);
the stored direction caught up when a node starts; the `Excluded` conversion at one seam; the
spec changes and the citations; the exclusion change hurrying the peer search; `exclude`
rolling back when announcing fails; `given_anew` drained below the sought loop; the race no
longer overwriting a peer's left-out set; `led_to` bounded; the judged way recorded with the
address it was told of.

**Still to do.** The grace for an unresolved given name (`d4d964a8`), whose half-made edit was
backed out and kept as a patch in the card's work directory; the `Found` shape (`58534279`);
`before` advanced while the node is not running (`fab12aab`); the `AnyRoute` default's note
(`f66260e0`). Then the round-1 checkpoint, the dispositions for what landed, and round 2.
