# Review loop log

Rigour Medium, cap 3. The base is `workhorse/r10` at 512b1b58f. The repository's
Review Hero configuration has no custom reviewers and no suppressions, and the
branch changes no instruction file. There is no `.mcp.json`.

No agent type here was limited to reading, so the orchestrator, which also wrote
the code, ran every lens itself. No fresh eyes have been on this diff.

## Round 1

Lenses: bugs and correctness, security, performance, design and architecture,
accessibility, and the conventions in the base branch's `AGENTS.md`.

| Finding | Severity | Outcome |
| --- | --- | --- |
| A left-out address was hidden from the node list once its IP was given at another port, though still not tried | suggestion | fixed in 814deeb10, with a test that failed first |
| `addresses_left_out` changed form without raising the control revision | suggestion | fixed in e1a38eb95, a constant, so without a test of its own |

Looked at and found to hold:

- A report of an address that arrives as its connection closes leaves nothing
  behind, since the end of the connection is dealt with after the task that
  learns from it.
- A route query that never answers holds up neither, as that task ends with the
  connection.
- What is left out of a node is replaced at each try of every address, so a name
  that leads somewhere new each time does not make it grow.
- An address typed twice, or typed and chosen, is kept once by the server.
- The mark and the control are in the table of nodes not heard from as well.

Not a finding: an address learned just before its interface is excluded stays
until the peer's next report. The spec goes by the routes as they stand when the
peer tells it.

Clean at this rigour, with no critical.
