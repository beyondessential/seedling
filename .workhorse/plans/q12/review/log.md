# Forward-looking review of the mesh protocol

Félix asked on 1 January 2027 for a review loop on how well the mesh protocol can be extended once its first release is in use. Run as a review loop at Medium: cap 3, clean is no critical.

**Scope:** all of the mesh's wire formats and what the first release does with what it doesn't know, not only this card's diff. Fixes go in the specs, since no code for this card is written yet. What the code gets wrong goes in this card's plan.

**Lenses:** later work walked against the first release (futures); handshake, packets and keys (outer); messages and their unknown values (messages); trust, statements and joining (trust); whether the code does what the spec's rules for the unknown say (code).

## Ledger

- Maps with integer keys, and one rule for unknown fields in every map: settled by Félix.
- A result of its own for a request refused for an unknown negative key: settled by Félix.

## Rounds

- Round 1: all five reviewers have reported. Nothing is triaged, confirmed, filed, fixed or reported with `report_round` yet.

## Where it stands

Paused for a restart of the client on 1 January 2027, with no agent or job running. The reviewers' brief, the planned work cards and the reports are in the card's work directory (`workhorse-local rig workdir`), as `brief.md`, `planned.md` and `r1/{futures,outer,messages,trust,code}.md`.

What the reports claim, merged, none of it checked yet:

- Critical, from three reviewers: only 64 statements of unknown kinds are kept, oldest out first, so three or more old nodes could pass them round without end. Two of them modelled it, and neither ran grove. One reviewer called the limit a suggestion.
- Critical or suggestion: `MAX_SUMMARY` in the code is 8,200 bytes and a summary as a map is 8,203, so everything would be sent again on each connection.
- The code reviewer's third critical is what converting the code to this card's spec has to cover: unknown path uses, relays passing on bytes, and results for a negative key.
- Suggestions: MWIR's hop connection and multipath rules contradict what the first release does; statements by a signer with an unknown key algorithm are dropped; a limited admission has old nodes ignore the removals beside it; nodes whose admission can't be read; a counter that can't be recovered from a statement that can't be read; no way to tell an operator that a node's version is too old; unknown list items lose the good ones beside them; data after "nothing more"; refusing an unknown stream kind looks like any failure; statements sorted into different sets by old and new nodes; ports for built-in services; phones taking every announcement; the year limit on lost phones; moving peers off a process being replaced; a limited statement whose required fields changed is dropped.
- The nits are in the reports.

Next: read the five reports, confirm each finding against the spec and code, file and triage them, fix the specs, record what the code has to do in this card's plan, report round 1, then run round 2 with fresh reviewers.
