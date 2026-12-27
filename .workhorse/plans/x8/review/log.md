# Review loop: X8

Rigour Medium, cap 3 rounds. Base `origin/main`, merge-base `47fe64d4d`.
Diff: 106 files, +8268 −4308. Written to the card's work directory, not committed.

Setup read before round 1:
- `.github/review-hero/config.yml` on the base names no custom reviewer prompts; `ignore_patterns` covers lockfiles alone. No `.github/review-hero/suppressions.yml`.
- The diff changes no `CLAUDE.md`, `AGENTS.md`, `.cursorrules`, `.mcp.json` or `.claude/` file.
- This worktree has no `.mcp.json`; `.claude/` holds only a `.gitignore`. So the reviewers ran with the repository's `AGENTS.md` (unchanged on this branch) and no project MCP servers.
- Rejections: one (design snapshots show the old top bar, made into card B12). Carried in every brief.

## Round 1

Reviewers (all six ran, round 1), each a read-only Explore agent given the diff as a file:

| Lens | Model | Found |
|---|---|---|
| Bugs and correctness | Sonnet | 3 critical |
| Security | Opus | 1 critical, 2 suggestions |
| Performance | Sonnet | 1 critical, 2 suggestions |
| Design and architecture | Opus (Fable row at Medium) | 4 suggestions, 3 nits |
| Accessibility | Sonnet | 2 suggestions, 1 nit |
| Repository conventions | Sonnet | 1 critical, 2 nits |

The bugs, performance and conventions reviewers converged on one function, `issuance/faults.rs::sync` with `drive.rs::note_faults`, from three directions.

After merging duplicates and confirming each against the code: **3 critical, 8 suggestions, 6 nits**, in 8 themes.

Verified by reading, not taken on the reviewers' word:
- The clear-and-refile loop: `file_once` inserts `ON CONFLICT DO NOTHING` against the active-fault index, and the row has just been cleared, so the insert succeeds and the error logs each tick.
- The unread-cover clear: `note_faults` fills `held.held` only on `DnsCover::None`, so `Unread` makes `over` true.
- The zone-read loop: the reader's `select!` treats a notification as equal to its sleep, so a retry that is never consumed defeats the 4 minute back-off.
- The proxy gate: the base checked the policy and the tailnet set *before* the managed check, so it withheld for a pinned hostname the cached managed set had not caught up with. The branch gives that up. `CHAIN#proxy-strategies` permits allowing when the runtime cannot decide, but here it can, from the policy in the same snapshot.

Dropped in triage, both filed and skipped so they become rejections:
- "The internal-CA issuer is decided twice" (`caddy/config.rs:325`): **does not hold**. `internal_ca` comes from `chain_decisions`, covering the cached managed set; `all_subjects` is built fresh each reconcile. A newly served internal-shaped name is in the second and not the first until the state is rebuilt, and without the guard Caddy would ask a public CA for a `.localhost` or `.internal` name. The guard covers that window.
- "The migration identifies the catch-all policy by a timestamp coincidence": known and chosen, recorded in the plan under Existing hosts.

Recorded as needing a card: `Identity`'s three states in two `Option`s. No reviewer traced a defect to it, and reshaping a type the whole chain rests on is more risk than this round should take.

### Corrections to round 1, made on resuming

The round was reported as 3 critical, 8 suggestions and 6 nits. That was wrong in four ways:

- "A site ingress mode on a tailnet name is accepted and then overridden" does not hold, and I had filed it as confirmed. `mode_refused` ends in `site_conflict`, which finds the discovered ingress and refuses. Skipped as wrong.
- Two reviewer findings had not been filed at all: `plan()` reading the whole state for each issuance (skipped: issuances run one at a time beside network work that dwarfs it), and `is_caddy_internal` making `state` and `site` import each other (to fix).
- The proxy gate finding was filed as a suggestion. It is a bug, and wider than filed: the same window also leaves a new public name pinned to `internal` out of the proxy's directions.
- Two issue ids were swapped between themes in the triage.

Corrected, the round stands at 4 critical, 8 suggestions, 6 nits. Recognising the no-zone fault by its text was then skipped, since the next issuance clears one a reworded release leaves behind.

### Round 1 fixes

| Finding | Outcome |
|---|---|
| Fault cleared and filed again each tick; no-zone fault cleared while cover is unread | `64dfbfdda` |
| Queued retry defeats the zone reader's back-off | `b17d365dd` |
| Newly managed hostname missing from the cached state | `bb5bd668c` |
| Foreign error text untidied | `fa7586059` |
| Accessible names, helper text | `1b0063dad`, `514ad0264`, `c8683c84e` |
| `is_caddy_internal` module, chain order, CLI lists, spec heading | `f337c2f8e`, `fdbd4fe2a`, `99a2c801c`, `9e21fc2af` |
| `cert_acquisition_failed` description never refreshed | Does not hold: `file_once` refreshes it. A second finding I had filed as confirmed without reading far enough |
| `ProxyFrom::Never` and `Unknown` | Skipped: each documents its own reason |

That leaves round 1 at 4 critical, 7 suggestions, 6 nits that held.

Checkpoint: clippy, formatting, spec checks, typecheck, 780 console tests and 1,156 core tests in the affected modules pass. CI runs the rest.

### Containment, for the report

The reviewers ran in this worktree, so they had whatever its configuration gave them. That configuration is the base branch's `AGENTS.md` (unchanged by this branch), no `.mcp.json` at all, and a `.claude/` holding only a `.gitignore`. The Explore agent type turned out to be genuinely read-only here: every reviewer reported it could not write its report file, and returned its findings in its reply instead. The security reviewer looked for text addressed to an agent in the diff and found none.

## Round 2

All six lenses again, since each found something in round 1. Fresh agents, given the ledger, the rejections and round 1's fixes as a diff to break.

| Lens | Model | Found |
|---|---|---|
| Bugs and correctness | Sonnet | Clean |
| Security | Opus | 1 critical, 2 suggestions |
| Performance | Sonnet | 1 nit |
| Design and architecture | Opus | 5 suggestions, 2 nits |
| Accessibility | Sonnet | 1 suggestion |
| Repository conventions | Sonnet | 1 suggestion, 1 nit |

After merging and checking each against the code: **2 critical, 5 suggestions, 5 nits**, and one more critical the fixer noticed beside one it was fixing. Security and design reached the first critical separately, and design had rated it a suggestion.

Workhorse had ended the loop's run by the time this round was reported, so it is recorded here and not on the card.

| Finding | Severity | Outcome |
|---|---|---|
| A hostname a running operation still routes has no chain decision, so the proxy could order it from a public CA | critical | `fbf0edd34` |
| `canopy_certificate_failed` clears and is filed again on every retry | critical | `120940e1d` |
| `cert_issue_failed` clears while another issuance runs (noticed while fixing the one above) | critical | `2c57f21da` |
| A zone read that fails before an issuance waits up to an hour | suggestion | `0b9e95959` |
| The tick remembers which retries it read zones for | suggestion | `e188e185b` |
| `IssueFaults` in five collections | suggestion | `74a3c85e4` |
| Renew now buttons share one name | suggestion | `670e83ad9` |
| A failed order or rejected CSR stops collection for the cycle, as only a refusal should | suggestion | Needs a card: predates the branch, and needs a recorded refusal |
| An app's Canopy type can move a DNS name a site ingress also declares | suggestion | Skipped: CDNS#withdrawing and CDNS#requests specify it |
| Managed ingresses read twice a tick | nit | `9578f8181` |
| Four raw error lines in `acme.rs` | nit | `6a03a69f1` |
| Contact email in the guide, and in TLS#acme-accounts-and-settings | nit | `22bc307c1`, `5dc9e8334` |
| Rejected CSR condition omits the chain | nit | `2247ccba4` |

A guard alone would have been the wrong fix for the first: withholding the proxy's configuration for as long as an operation runs would hold back every other app. The managed set now counts what the operation placed, and the guard only covers a definition that changes in the middle of a tick.

## Round 3

The last under the cap. All six lenses, with fresh agents, given the ledger, the rejections and round 2's fixes as a diff to break.

| Lens | Model | Found |
|---|---|---|
| Bugs and correctness | Sonnet | 1 suggestion (rated critical by the reviewer), and one that predates the branch |
| Security | Opus | 1 critical |
| Performance | Sonnet | Clean |
| Design and architecture | Opus | 2 critical, 1 suggestion |
| Accessibility | Sonnet | Clean |
| Repository conventions | Sonnet | 1 nit (rated suggestion) |

**3 critical, 2 suggestions, 1 nit** held, and round 2's fixes stood up to every lens.

| Finding | Severity | Outcome |
|---|---|---|
| A staged certificate lets the proxy order from a public CA for a hostname pinned away from it | critical | `4ca95d964`, with CHAIN#proxy-strategies limited to chains the proxy can carry out |
| While the proxy's cache cannot be located, every hostname it serves counts as having no certificate | critical | `a230f53c9` |
| With a Canopy order open, the renewal date stays where it was first recorded | critical | `a99c890fe` |
| The hostname list filtered by app never names a site ingress | suggestion | `9809184b1` |
| A replacement key is not asked about again if its first request goes unanswered | suggestion | `93bdd9073` |
| The contact email sentence covers a retry | nit | `699116583` |
| `canopy_certificate_failed` clears when a failed order becomes pending | suggestion | Skipped: Canopy has opened the order again, and one that stays failed keeps the fault |

The second fix reverses a test that chose to issue while the cache could not be found, so that something would be issued. CHAIN#cycles rules that out, and the wait ends once the proxy's volume exists: an empty cache reads as holding nothing.

Known and left: the state the decisions rest on is up to 30 seconds old, so a renewal point that moves later in the last half minute before the old date can still start its cycle at the old date.

## Where it stands

The cap of three rounds is reached without a clean round: criticals went 4, 3, 3. Performance, accessibility and bugs have each come back with no critical at least once, and conventions in rounds 2 and 3. Security and design found a critical in every round, in narrower states each time. The last round's fixes have been read by someone other than their maker, and have not had a review round of their own.
