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

# Review of the code

A review loop over the card's whole change, started 1 January 2027 at Medium: cap 3, clean is no critical. The diff is the branch against R10's, without lockfiles.

**What was in the room:** no `.mcp.json`; `.claude/` holds only a `.gitignore`; the branch doesn't change `CLAUDE.md` or `AGENTS.md`. Review Hero's configuration on R10's branch names no custom reviewers, and there are no suppressions.

**Reviewers:** bugs in two halves (statements, trust and the crates around grove; nodes, relaying and transport), performance, accessibility, and the repository's conventions, on Sonnet; security and design on Opus.

## Rounds of the code review

- Round 1, at 152cb269b: 2 critical, 12 suggestions, 5 nits, all fixed in 109a0d998 to 935ce8d96. The criticals were a task left behind by every two-way stream that this end resets, and limits on kept statements that an unread node could get past by admitting nodes it makes up. MWIR changed for the second: those nodes share one limit.
  Left as they are: a small entry that noq 1.7.0 keeps for each stream waited on and then reset, which the base had too; a "heard" row kept for a node whose admission is later displaced, which takes ever more hashing to add to; and no limit on how many unread nodes' announcements are kept, since those come only from trusted nodes.
- Round 2, at 8d263d780, with fresh reviewers for every lens: 2 critical, 7 suggestions, 11 nits. Fixed in e19e12535 to a414feaae, but for one suggestion skipped as settled and one sent to R10. The criticals were a relay that lost the last message on a path when its sender ended right after it, and a host that tried again every second, for good, where a later version closed its connection with code 4. MWIR changed again: a node's own statements are under no limit, and an unread node's statement that names more than 64 nodes isn't kept. MPRC says which stored statements are passed over.
  Sent to R10: a device signer that admits a lone server as a device member makes it take itself for one.
  Left as it is: a host refused after it was welcomed waits a fixed time before it connects directly, as the base has it, and the specs don't ask for more.
- Round 3, the last under the cap, at 72282584a, with fresh reviewers for every lens: 1 critical, 9 suggestions, 3 nits, all fixed in b11fb1229 to 1c4f7e02f. The critical was round 2's own limit of 64 nodes, which had a large revocation by this version not kept by others. A host now signs such a one as several statements.
- Re-check of round 3's fixes, by one reviewer who had written none of them: 1 critical, 4 suggestions, 1 nit, all fixed in 4e97107c5 to 6d7e9fb81. The critical came from signing in several statements: a host that had only the first trusted again a device that a signer named in it had removed. Removals of members now go first, then of device signers, then of host signers (MTRU).
  Sent to R10: a test of datagrams through relays that fails about once in 70 runs under load, on R10's branch too, and a removed host that can call a device signer a host member, so that what its phones sign counts against the limit for strangers.
  The loop ends here at its cap, without a clean round. Nobody but their author and the one who ran the loop has read the fixes of the re-check.
- After the loop, R10 settled the second of those and sent it back to be done here: for the limits on kept statements, a node that a host signer admits as a device signer is taken for one whatever else it is called.

## Second run of the code's review

- Round 1, at 4cd745c1f, with fresh reviewers for every lens: 1 critical, 6 suggestions, 5 nits. The critical: revoking a stolen device that this version can't read would by default have removed every node that its thief named. R10 is asked whether revoking an unread node is to settle nothing of what it signed, which is assumed meanwhile.
  Sent to R10: whether both sides of a join are to say which hosts they can't read.
  Skipped: splitting `statement.rs`, until R10's other cards that change it have merged.
  Fixed in 35ab58702 to 7e875d473. The passing on of what is said on a path was reworked and not patched, as it had given findings four times.
- Round 2, at 95f63dad7, with fresh reviewers for every lens: 3 critical, 3 suggestions, 7 nits. The criticals were one gap: a host signed in its own name what it had never gone by or can't judge (retiring an unread node, and a phone's removals of nodes of a later type), and a phone could have older hosts take a server of a later type for a device. R10 is asked about the rules assumed for these, in place of the first question.
  Fixed in 117796a88 to dccf3a900, the criticals as one rule in one pair of functions and not one by one.
- Round 3, at 96e0af57a, with fresh reviewers for every lens, two re-checks of its fixes and a last one of the trust code: 4 critical, 11 suggestions, 10 nits. The criticals:
  - A statement's ID left out its signature, so a stolen phone could plant a false copy of its own removal and keep the real one out. Fixed.
  - A stolen device could make up enough nodes that the lists and reviews were too long to answer, so that it couldn't be removed. Fixed, with lists bounded by their size.
  - A stolen server, and a stolen phone, could each have a removal taken over by first admitting a later type of server as a device. Both skipped here on R10's decision, as PC-42 closes them before any release. A rule that closed them here was written and then reverted.

  Fixed in f5810f280 to 822113777. A test that failed now and then turned out to be a real fault: a node dropped statements that had arrived, where the connection closed before it had read them.
  The last re-check found no critical, and its 4 nits are fixed. The loop ends here at its cap, without a clean round. Nobody has reviewed the whole branch afresh since these fixes.
