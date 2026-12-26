# Concept loop: A9, migration approach

Rigour: Strong (rounds until one comes back clean, no critical and at most three suggestions; cap 5).

## Where it stands

- Step 0: the card needs concept work (reason below).
- Step 1: working doc at `.workhorse/working-docs/a9/working-doc.md`, `status: draft`, holding the concept model.
- Step 2: research done (`research/`), three directions drafted (`directions/`), convergence critique done (`critique/convergence.md`). Direction B's frame with five changes from A is written into the working doc; the choice is with the person as q3.
- Step 3: rounds.

## Step 0: does the card need concept work

Yes. The card replaces an ordinal `version` as a migration's identity, which is the thing that collides on merge, and drops the tamper hash, which is state the database holds today. Both are met by a contributor in the repository and by an operator at upgrade. Not a fix or a tweak within the concepts already there.

## Ledger

| call | made by | weighed against |
| --- | --- | --- |
| Keep Seedling's own runner, adopt no crate | the person (q1) | refinery (no live connection for a backfill), rusqlite_migration (identity is a Vec position), sqlx (no Rust step) |
| Refuse to start on a database a newer Seedling wrote | the person (q2) | filing a fault and carrying on; carrying on silently as today |
| Direction B's frame (named steps, one order file) | convergence critic, fresh eyes | A (dated identity + release fence): the fence assumes rare releases, and the repository tagged 21 releases in December 2026. C (reconciled schema): 1,500 to 2,000 owned lines on every host's start-up path, 42 of 100 shipped changes still hand-written |
| A late step is applied and recorded, not refused | me | B as drafted refused and offered `seedling schema allow`; that fires at every rebase, costs a database reset, and the affected databases are branch builds only |
| No command, flag or debug exception past a foreign step | taken from A | B's allowance, which would be used on production the first time a rollback was refused |
| The refusal keys on steps, not on a version number | convergence critic | a version high-water mark would block nearly every rollback, since most releases carry no step. With the person as q5 |
| "schema ledger", not "step record" | taken from A | "record" appears over 300 times in the specs as a plain word |
| Legacy conversion refuses what it cannot place | taken from A | B invented `v<n>-unreleased` names and a `rename` command; only four branch databases are affected |
| The order lives in a separate file, not the `MIGRATIONS` array | B | the array is five lines of near-identical Rust per entry in a 1,000-line file, and a prefix check would have to parse Rust |
| No check that a step's text is unchanged | the card | A's edit check, which brings enforcement back in a softer form and cannot see data |

## Rounds

| round | lenses | critical | suggestion | nit | outcome |
| --- | --- | --- | --- | --- | --- |
