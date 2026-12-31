# Review loop log

Medium rigour, cap 3. Base is R10's branch. Finished after round 2.

**How it was reviewed.** Every subagent type on offer could run commands or edit files, so none was held to reading.
The lenses were run one after another by the agent that wrote the change, and nobody else has read it.
The branch changes none of its own agent instructions, and has no MCP configuration, suppressions or custom reviewers.
Accessibility did not apply, as nothing here has an interface.

## Round 1

| severity | finding | outcome |
| --- | --- | --- |
| suggestion | What waits for an answer looked through every connection on each change in the node. One search visited 760, 5,020 and 36,040 connections with 10, 20 and 40 hosts | fixed in 5970f512e, now 310, 1,220 and 4,840 |
| nit | "They" in Mesh wire formats no longer followed the two nodes it means | fixed in 3fc427e90 |
| nit | The networking guide did not say how traffic resumes after a kill | fixed in a1566110b |

## Round 2

Nothing found. The new signal was given the name of what it is for, since "overtaken" already means a cloned identity here.
Two tests fail where the signal is taken out.

## Looked at and left

- Where a node runs as several processes, a peer can still close a spare connection to one of them that is not in use, when the two were opened from different ends. That was so before this card, and the counters only change which of the two it is.
- A restarted server could tell a peer that it has no such service in the moment before it offers its services. Only one local query comes between, and new requests always had that chance.
- A path asked for through a relay that has just been killed waits out its 10 seconds.
