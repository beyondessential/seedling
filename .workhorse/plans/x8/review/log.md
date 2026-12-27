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

### Round 1 fixes: NOT STARTED

Three fixers were briefed and launched, then stopped before any of them made an edit, for a client restart. **No edits were made and no commits lost; the tree is clean.** Relaunch them as briefed:

1. **Fixer A (opus)** owns `runtime/tls/issuance.rs` and `runtime/tls/issuance/`. Themes "The cert_issue_failed fault sync" (3 issues, rework `sync` and `note_faults` together so each hostname's state is decided once), "Asking for work that is already backing off" (1), and the error-tidying half of "Pins and text outside the chain's own state" (`issuance.rs:642`, `zones.rs:195`, through the Canopy path's `tidy`).
2. **Fixer C (sonnet)** owns `crates/web/frontend/src/` and `crates/ctl/src/`: the three console accessibility issues and the CLI's duplicated strategy and mode literals. It may not edit `crates/core/`, so a core change it needs comes back as a report line.
3. **Fixer D (sonnet)** owns `system/reconcile/faults.rs`: restore the `update_description` branch the base had.

Then, **after Fixer A has committed** (it shares `issuance.rs`), a second wave in `runtime/tls/serve.rs`, `site.rs`, `chain.rs` and `.workhorse/specs/runtime/tls/canopy.md`: the proxy gate's pin check, the tailnet refusal in `mode_refused`, the two `chain.rs` nits, and the spec heading rename with its anchors and citations.

Each fixer writes the failing test first, commits per finding, and owns only its own paths.

### Containment, for the report

The reviewers ran in this worktree, so they had whatever its configuration gave them. That configuration is the base branch's `AGENTS.md` (unchanged by this branch), no `.mcp.json` at all, and a `.claude/` holding only a `.gitignore`. The Explore agent type turned out to be genuinely read-only here: every reviewer reported it could not write its report file, and returned its findings in its reply instead. The security reviewer looked for text addressed to an agent in the diff and found none.
