# Concept loop: A9, migration approach

Rigour: Strong (rounds until one comes back clean, no critical and at most three suggestions; cap 5).

## Where it stands

- Step 0: the card needs concept work. It changes what identifies a schema migration, the order migrations run in, and the state the database records about them, all of which a contributor meets directly and an operator meets at upgrade. Recorded in step 0 below.
- Step 1: working doc opened at `.workhorse/working-docs/a9/working-doc.md` (new, `status: draft`).
- Step 2: research in flight.

## Step 0: does the card need concept work

Yes. The card replaces an ordinal `version` as a migration's identity, which is the thing that collides on merge, and drops the tamper hash, which is a state the database holds today. Both are concepts a contributor meets in the repository and an operator meets through what an upgrade does. It is not a fix or a tweak within the concepts already there.

## Ledger

(one line per call, with what it was weighed against)

## Rounds

(one line per round)
