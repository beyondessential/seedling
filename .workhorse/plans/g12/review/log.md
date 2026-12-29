# Review loop log

Rigour Medium, cap 3. Base `workhorse/r10` at merge base `6238894ab`. Diff written to the card's work directory (`review/round1.diff`), lockfiles and card artefacts left out.

No `.mcp.json`; `.claude/` holds only a `.gitignore`. The branch changes no instruction file, MCP configuration or Review Hero configuration. No suppressions file; no custom reviewer prompts; no rejections at the start.

Reviewers run as the harness's read-only Explore agents, which still carry a shell.

## Round 1

Reviewers: bugs (grove), bugs (mesh, core, ctl, console), performance, accessibility and repository conventions on Sonnet; security and design on Opus.

Found 4 critical, 16 suggestions, 5 nits (filed). The hosted Review Hero's round 1 (six issues on the PR) was triaged with them.

- Fixed: left-out addresses cleared by a relayed connection; a relayed seek dropped from the wake-up; turning relaying off while the relayed list is unknown; pair queues expiring only on their turn, and no total cap (with the hosted finding); 240/4 addresses taken as relayed paths; paths waking on every stir; the path ask written twice; a lost hop answered as too small; a small rate shown as 0; invalid limit by colour alone; focus lost on the confirmation; `Node.relays` default; the guide's timing; a refused routes stream never replaced (hosted).
- Skipped: excluded-connection ranking (three, Steer 6c000d6d); path ends uncounted (needs a lying trusted node, bounded); acceptor leaving the peer's duplicates (deliberate); backup handling (relays must honour part-two openers); closed pairs' amounts (per spec); relay cost field (Canopy's API); naming and the dialog aside (taste); limit while off (follows the mockup); path-table rebuild (hosted; small meshes); needless order (hosted; wrong, groups are by ends).
- Sent to R10: invented pairs taking more of a relay's share (with the hosted finding); route flapping between near-equal relays (needs MWIR#routes to change).

Checkpoint green: fmt, clippy, spec scripts, grove lib (298), protocol (140), ctl mesh (21), console tsc and vitest (223). `datagrams_go_through_relays_at_a_steady_rate` failed once for the dialling fixer under a filtered run, then passed 30 runs alone and 8 runs of the relaying set; noted as a rare flake to watch.

## Round 2

All seven reviewers again (each found something in round 1), told round 1's ledger and asked to break its fixes. Found 2 critical, 8 suggestions, 7 nits (filed), and one wrong finding (operator-given relayed addresses; Place parsing already refuses them).

- Fixed: a relayed seek that never ends when every path fails slowly; a route told again unchanged undoing a pass-over; the routes stream replacement backing off; receive_service's wildcard; the confirmation's loading, failed and stale states, its announced question, and focus after on or off; unit edges in the console and CLI; disallowed's comment; the debugging guide's HopTooSmall row; 240/4 and mesh addresses written into MWIR#announcements.
- Skipped: a peer-named relay target noted unreached on failure (per MWIR#routes, bounded); route memory per stream not per node (lying trusted node); the queue's generic seam and hand-kept totals (smallest testable seam); dial inferring a relayed race from its leads (is_relayed is grove's single test).

Checkpoint green: fmt, clippy, spec scripts, grove lib (301), ctl (43), mesh lib (74), console tsc and vitest (825).

## Round 3

Every reviewer again, told rounds 1 and 2. Accessibility came back clean. Found 2 critical, 6 suggestions, 2 nits (one suggestion folded into a critical as a duplicate), most of them in round 2's own fixes.

- Fixed: a dial now takes its paths once and walks only those; a hop connect runs to its end in its own task, so a silent relay is noted unreached; route versions read from a stream still held rather than copied forward; announced and learned addresses filtered by what could be announced; the routes back-off resets after a quiet spell; one way to overfill a stream in tests; the console's table and dialog share one relayed-read state; the CLI's byte amounts move unit at the edge; the MWIR rule on untried addresses limited to what a peer or ticket gave.

Checkpoint green: fmt, clippy, spec scripts, grove lib (304), ctl (43), mesh lib (74) and its two-process tests (7), console tsc and vitest (825). `programs_on_two_hosts_reach_each_other` timed out once in the checkpoint, then passed the full two-process run and four runs alone; a flake to watch, like round 1's relaying one.

## Where it stands

The cap of three rounds is reached without a clean round: each round's fixes drew findings of their own, mostly in the dialling and routes code. That area has had the most rework and is where the hosted review is likeliest to find more.
