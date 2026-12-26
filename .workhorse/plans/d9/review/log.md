# Review loop: Back up apps through Canopy

Rigour Medium, cap 3 rounds. Scope: `workhorse/d9` against `origin/main` (merge base 5dc60b669), plus anything uncommitted. Lockfiles excluded, as the repository's Review Hero configuration asks. No suppressions file and no custom reviewer prompts in `.github/review-hero/` on the base branch. The card had no rejections at the start of the run.

The branch changes no `CLAUDE.md`, `AGENTS.md`, `.cursorrules`, `.claude/` or MCP configuration, so the instructions the reviewers ran under came from the base branch and were already trusted. This worktree has no `.mcp.json` and its `.claude/` holds only a `.gitignore`, so no project MCP server was started for them.

Reviewers run as the harness's read-only agent type. It turned out to have no way to write at all: each reported back in its reply because it could not create its report file. Findings are recorded here instead.

## Round 1

Six lenses: bugs and correctness (Sonnet), security (Opus), performance (Sonnet), design and architecture (Opus, the Fable row at Medium), accessibility (Sonnet, the diff touches the console), repository conventions (Sonnet).

Found: 3 critical, 11 suggestions, 4 nits. Not clean, so a round 2 follows.

Two reviewers reached the snapshot-probe defect independently, and the security and design reviewers reached the instance-keying one independently. The round's worst finding was nobody's single finding: the security reviewer's unmount point and its `remove_view` point compose into a path that deletes an app's live volume, which is what the plan had set out to prevent.

Fixed, by four fixers over disjoint files:

- **Clean-up must never delete through a mount it did not take away** (Opus): the unmount and `remove_view` chain, the snapshot probe swallowing its error, `freeze::clear` unlinking while it walks, and the mount propagation comment.
- **A source's identity is what it is, not what its instance looks like** (Opus): the stale registration belief, `named`/`delete_app`/`clear_faults_of_gone` keying on instance shape, and `figures` reading a failed query as a host with no app backups.
- **Specs and citations the code has outrun** (Sonnet): the reserved `bestool-sql-audit-logs` type, the unspecified live views and validator throw, the citation that landed on the wrong function, citations on internal structures, and sentences carrying two MUSTs.
- **Console** (Sonnet): repeated "Back up now" buttons and unnamed progress bars.

Not fixed:

- **A host-wide cap on concurrent uploads** is the person's: BKP requires one run per source and says nothing about the host, so a cap is a new requirement, and it would cover the runtime's own types and R9's clusters as much as app backups.
- **Needing a card**: a fault for a view that cannot be cleared (a new fault kind wants its own FLT entry); the host-wide cap on unsent reports; and the Backups page's focus and polling behaviour, which predates this card and is shared with other console pages.
- **Skipped**: the `*_view` trio's placement on `VolumeStore` and the staged tree's two clean-up disciplines, both structure. The ownership guard added for the first theme answers what was concretely wrong with the former.

### Where round 1 stopped

A client restart ended the turn with two of the four fixers part-way through their first finding. Both were stopped deliberately, and what they had written compiles (`cargo check --all-targets` on `seedling-core` and `seedling-linux` is clean), but **no Rust test has been run against either**. The work is committed as WIP.

Done and committed: the console fixes, the whole specs-and-citations theme, and the instance-keying half of the identity theme (`c53ab70a4`). The console suite passes in full, 722 tests, which also covers `ActionButton` gaining a pass-through `aria-label` — a shared component the console fixer edited outside the files it was given.

Left to finish, in order:

1. **The mount guard.** `is_mount_point` now errors where the kernel will not say, `unmount_all` uses it, `VolumeStorage::is_mounted` is added with its stub, and `remove_view` refuses to remove anything while the path is still mounted. Still to do: confirm `unmount_all` ends with the path actually unmounted before returning success, and run the `volume_storage` tests, including the one that re-runs itself under `unshare --user --map-root-user --mount`. The new test for the guard leans on a `STUCK_MOUNT_COMPONENT` in the stub: check it is wired up.
2. **The registration belief.** `register` clears `live.registered` before sending, with a test in `tests/apps.rs`. Run it.
3. **Not started**: the snapshot probe swallowing its error (`6726828d`), `freeze::clear` unlinking while it walks (`e9fd7b2e`), the mount propagation comment (`9338029e`), and the `figures` fallback and its 1+N round trips (`7a2c573a`).
4. Then the round 1 checkpoint (`cargo fmt` from the root, workspace clippy, the affected tests, both spec scripts), dispositions for every issue, and round 2.

No issue has had its disposition recorded yet, so every one of the 15 triaged issues is still open.
