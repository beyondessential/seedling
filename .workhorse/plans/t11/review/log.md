# Review loop log

Rigour Medium, cap 3. Base `54f0bad8c` (origin/main). Diff and reports in the card's rig work directory under `review/`.

The diff changes no `CLAUDE.md`, `AGENTS.md`, `.claude/` or `.mcp.json`. The worktree has no `.mcp.json`, and `.claude/` holds only a `.gitignore`. No Review Hero custom prompts or suppressions on the base branch; `ignore_patterns` drops `Cargo.lock` and `package-lock.json`. No rejections on the card.

Reviewers run as the harness's read-only Plan agent type, whose toolset still includes Bash.

## Round 1

In flight: bugs (two agents, split by area, sonnet), security (opus), performance (sonnet), design (opus), conventions from AGENTS.md (sonnet). Accessibility run by the orchestrator: the UI change is a port column in two tables and a chip, and an `http2` option removed; nothing found.

### Round 1 triage

Found 1 critical, 11 suggestions, 7 nits (no rejections matched; no suppressions configured). The bugs reviewer's restart blackhole and the design reviewer's critical were one finding; the unparseable cache was raised by two reviewers; the empty-vhost server by two.

- Fix, reconciler (opus fixer): proxy address unknown blackholes HTTP routes (critical); kept listener recorded as ruled; unparseable cache read as no listeners; `proxy_failed` for an unreadable cache missing from FLT; no timeout on the proxy apply now gating rules; an ingress taking a listener's port gets mount traffic between the two applies; throwaway ledgers; services built three times a tick; services/rules cycle; citations on internal fields.
- Fix, proxy rendering (sonnet fixer): no server for a vhost with no routes; Forwarded value written twice; added forwarding values folded.
- Fix, runtime (sonnet fixer): ports read failure drops the app at load; CarriedPorts shape.
- Skipped: port assignment's rebuilt set, per-app fault sync (cost negligible); explicit port colliding with an assigned one (settled in SVC's note); ports recorded by a failed load (same terms as Postgres proposals).
- Needs a card: the older `continue`s at load that drop an unreadable app.

In flight: the three fixers. Next: checkpoint, then round 2 with every reviewer that found something (all of them).
