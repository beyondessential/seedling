# Forward-looking review of the mesh protocol

Félix asked on 1 January 2027 for a review loop on how well the mesh protocol can be extended once its first release is in use. Run as a review loop at Medium: cap 3, clean is no critical.

**Scope:** all of the mesh's wire formats and what the first release does with what it doesn't know, not only this card's diff. Fixes go in the specs, since no code for this card is written yet. What the code gets wrong goes in this card's plan.

**Lenses:** later work walked against the first release (futures); handshake, packets and keys (outer); messages and their unknown values (messages); trust, statements and joining (trust); whether the code does what the spec's rules for the unknown say (code).

## Ledger

- Maps with integer keys, and one rule for unknown fields in every map: settled by Félix.
- A result of its own for a request refused for an unknown negative key: settled by Félix.

- The device year limit, and a message asking a peer to connect anew: sent to R10 on 1 January 2027.
- How a hop connection is marked, and the ports of built-in services: asked of R10, with the specs as written meanwhile.
- A text in a refusal to join, and an upgraded node taking up kept statements: turned down.

## Rounds

- Round 1: 3 critical, 16 suggestions, 6 nits. Specs fixed in c5ba4cce3, 69e602d98 and 6cc04fd49, and what the code has to do listed in the plan in 990482d6c. Two suggestions were sent to R10 and two nits skipped. The run ended when the client restarted, so this round isn't reported on the card.
- Round 2: the first of a new run, also Medium with a cap of 3. Four fresh reviewers look at the changed rules: statements, versions meeting, whether it can be built, and a plain reading. They work from `brief2.md` and write to `r2/` in the card's work directory.
