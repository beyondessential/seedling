# Review loop

Medium rigour, cap 3. Base: R10's branch at 49e90d578. The branch has been replayed since, and the commits are named here as they are now. No suppressions in the repository, and no reviewers of its own. The base's `AGENTS.md` is the conventions lens. No UI in the diff, so no accessibility lens.

**How the lenses ran:** by the orchestrator, one after another. The harness has no agent type that can only read: every one it offers has Bash, and it did not load a type made for this. The branch changes no agent instructions, no `.claude/` settings and no MCP configuration.

## Round 1, on 2ced77238

Not clean: 1 critical, 2 suggestions, 1 nit.

| finding | severity | decision |
| --- | --- | --- |
| A process with no key for the new primary identity can run on, on stale trust (`tick`, `overtaken`) | critical | fix, inside `catch_up` |
| `sort_keys` can leave no identities, and `primary()` then panics | suggestion | fix |
| `StandingBy::wanted` can be true once more after the node has started | suggestion | fix |
| `Port::add` ends standing by even where it fails, undocumented | nit | fix |

Traced and found sound: the wakers and turns of the three packet sources, taking a read apart, the door's locks as nodes come and go, one node's paths and senders kept from another, what a stranger can have held, refusing and working out saves again, catching up from changes and from everything, the mesh process's store, and reading statements back.

Fixed in 494f39bc7, 900016112, 5fd5fd2da and e1e89e7e4. Checkpoint green: 364 grove tests, 87 mesh tests, clippy, format and the spec checks.

## Round 2, on e1e89e7e4

Clean: no critical, 2 suggestions. The bugs and design lenses again, over the fixes and the whole of what they touch, and over the door, the socket, storage, admission and limits once more. Security, performance and conventions came back clean in round 1, and were looked at again only in the fixes.

| finding | severity | decision |
| --- | --- | --- |
| A renewal can save a counter for an identity that another process has just given up | suggestion | fix, inside `renew` |
| What follows from another process's save is worked through twice, since round 1's first fix | suggestion | fix |

Fixed in 197ab19a4, corrected by bd9c5165a, and in 3f70b672d. The first fix for a renewal broke joining with a further identity, which makes mesh keys before the identity is the node's. The full suite caught that. Each fix was read again by someone other than the fixer, and the second one also closed a race that its finding had not mentioned.

The loop ends here, on a round with no critical.
