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

### Round 1, closed

The client restarted for an update partway through the grove fixes, and the round was finished
in the next turn. All 15 are fixed.

- The grace for an unresolved given name now runs from the name's first failed lookup. A name
  that leads somewhere for the first time has every connection judged again, since the poll
  that used to notice that is gone.
- Checking the fixes turned up one of their own: an address that a node had stopped announcing
  stayed among its left-out ones for ever. A search that goes through everywhere the node could
  be now speaks for all of its addresses.
- `Config`'s two members for exclusion stay apart, and the docs on them say what each needs.

## Round 2

The same five lenses and models, given what round 1 fixed and settled, and told to break the
fixes. Every one found something, so none is clean yet.

**Found:** 1 critical, 4 suggestions, 4 nits.

**The critical** came of a round 1 fix. A judged way no longer stands once a connection has
moved to another address, and nothing made a new judgement, so the connection read as not
excluded until some unrelated event. Three lenses found it.

**Also from round 1's fixes:** the search for peers beginning again with every container that
comes or goes; `exclude` putting the former set back when announcing fails, with nothing to try
again. The second is decided the other way now: the new set stays in force, and the announcement
is tried again with a back-off.

**The rest:** a peer able to grow the set of its left-out addresses; a failed join naming what
was left out as tried; networks recorded as given to a node that never had them; one large DNS
answer passing the bound; two spec sentences; a test of this card's that failed two times in
five, found by the checkpoint.

Nothing skipped. Fixers: grove and the join's refusal (Opus), the mesh process and the specs
(Sonnet).

Workhorse had ended the run by the time this round was reported, most likely with the client's
restart, so rounds 2 and 3 are in this log and not on the card. The cap of 3 still holds.

All nine are fixed, and the checkpoint is green.

## Round 3

The same five lenses and models, given both rounds' fixes and what was settled.

**Clean:** nothing critical from any lens, which is what Medium asks for, and the cap. Eleven
suggestions and four nits remained, and twelve of the fifteen are fixed all the same.

**Fixed:** the five minutes a given name has put in the spec; a test that the Tailscale poll
stores the addresses; `EINVAL` counted as no route; the search hurried only for an address whose
own interface is no longer excluded; excluded connections told without the whole listing; a
ticket's places counted as given where they were given for its issuer; one record of what a given
name led to, written only while it is given; the mesh process's own copy of the networks taken
out; a limit on route lookups at once; one spec sentence; `control::Excluded` renamed; the same 32
addresses tried as are remembered.

**Left (2):** an excluded connection of the primary identity goes before a clear one of another,
since the identity spec has the primary used; a given name is looked up again each time
connections are judged, which costs a query or two.

**Sent to R10 (1):** nothing limits how many addresses a node may announce as its own. That was so
before this card, and the limit belongs in the wire formats.

**Checkpoint green** on the last commit. No reviewer has read round 3's own fixes, the cap being
reached. The orchestrator, who wrote none of them but the change to `network_changed`, read them
through. `a_departure_cut_off_is_seen_through` takes 35 or 67 seconds from run to run, and does so
on the base as well.
