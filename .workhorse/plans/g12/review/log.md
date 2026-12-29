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

Next: the reviewers that found something (all but none), each told round 1's ledger.
