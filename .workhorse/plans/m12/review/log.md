# Review loop

Medium rigour, cap 3. The scope is this branch against its merge base with R10's branch, `512b1b58f`.

## Round 1: clean

Nothing critical, 3 suggestions and 3 nits. All are fixed.

| Finding | Lens | Severity | Fixed in |
| --- | --- | --- | --- |
| Each idle device that doesn't answer a search cost a synced write under the node's main lock (2000 devices, 2000 writes) | Performance | suggestion | `be0bd3797` |
| A search held everything every node offers until it ended | Performance, security | suggestion | `361ca7521` |
| Opening the list of nodes that could not be asked had a screen reader read out all of it | Accessibility | suggestion | `a08c6afea` |
| A service that a peer offers twice gave two rows one key, and a row outlived the narrowing | Bugs | nit | `654f44acd` |
| A query repeating one tag was compared in full for every service | Security | nit | `c5d6d34d7` |
| A line of the threat model was not wrapped | Repository conventions | nit | `d036bcb5a` |

### How it was run

- The orchestrator ran all six lenses itself. Every subagent type the harness offers can run commands, so none is read-only in what it can do.
- Two Sonnet agents made the fixes, except for the unwrapped line. The orchestrator read each of their fixes, and a Haiku agent ran the checkpoint.
- The repository has no custom reviewer prompts and no suppressions. This branch changes no agent instructions, and there is no `.mcp.json`.
- No rejection matched a finding.

### Looked at and found sound

- Time limits between the console, the daemon and the mesh process, for a search that takes over 20 seconds.
- The cost of waking everything that waits, each time an attempt fails: 0.4 to 0.6 seconds of CPU for 2000 absent devices.
- Ending a search part-way, and starting another while devices are still being dialled.
- A connection staying in use at both ends until a query is answered.
- The order of nodes in an answer, and which services an asking node is told of.

### Checkpoint

Clippy, formatting and the two spec checks are clean. Tests passed: grove 317, seedling-mesh 79 (2 ignored), seedling-ctl's mesh tests 23, seedling-core's mesh and reserved names tests 70, and the console's three mesh pages 77. The end-to-end tests were not run again after the fixes.
