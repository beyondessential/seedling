# Forward-looking review of the mesh protocol

Félix asked on 1 January 2027 for a review loop on how well the mesh protocol can be extended once its first release is in use. Run as a review loop at Medium: cap 3, clean is no critical.

**Scope:** all of the mesh's wire formats and what the first release does with what it doesn't know, not only this card's diff. Fixes go in the specs, since no code for this card is written yet. What the code gets wrong goes in this card's plan.

**Lenses:** later work walked against the first release (futures); handshake, packets and keys (outer); messages and their unknown values (messages); trust, statements and joining (trust); whether the code does what the spec's rules for the unknown say (code).

## Ledger

- Maps with integer keys, and one rule for unknown fields in every map: settled by Félix.
- A result of its own for a request refused for an unknown negative key: settled by Félix.

- The device year limit, and a message asking a peer to connect anew: sent to R10 on 1 January 2027.
- How a hop connection is marked, and the ports of built-in services: R10 agreed to both.
- A stolen signer's phone that signs its own departure makes its removals permanent (critical), and a site that was offline misses a new secret once the server that rotated it has gone: sent to R10.
- A text in a refusal to join, and an upgraded node taking up kept statements: turned down.

## Rounds

- Round 1: 3 critical, 16 suggestions, 6 nits. Specs fixed in c5ba4cce3, 69e602d98 and 6cc04fd49, and what the code has to do listed in the plan in 990482d6c. Two suggestions were sent to R10 and two nits skipped. The run ended when the client restarted, so this round isn't reported on the card.
- Round 2, the first of a new run at the same cap: 1 critical, 12 suggestions, 5 nits. Fixed in 3ca7c5823 and 004c698d8, one nit skipped.
- Round 3: 1 critical, 8 suggestions, 2 nits. Fixed in 0651067bc and 91176e7b0, except the critical and one suggestion, which went to R10.
- Round 4, the last under the cap: no critical, 5 suggestions, 10 nits, three of them from round 3's own wording. All fixed in the commit that has this line. The loop ends here, clean at Medium, and nobody has reviewed the fixes of this round.
