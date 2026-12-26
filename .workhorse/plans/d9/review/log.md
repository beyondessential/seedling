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

### How round 1 ended

A client restart split the round across two turns. Every finding marked for fixing is fixed, each with a test where it is a defect, and recorded against its commit. Two findings were half wrong once checked: the metrics spec requires a series that cannot be read to have no sample, so only the extra database calls were fixed there; and a view's copies in peer mount namespaces go when it is unmounted, so only the comment was wrong.

Afterwards the person asked for four of the findings above to be fixed on this card after all: the host-wide limit, the fault for a view that cannot be cleared, the cap on unsent reports, and the Backups page's focus and polling. They are fixed with round 2's.

## Round 2

Run after the branch was rebased onto main. Workhorse had ended the first run by then, so it shows on the card as round 1 of a second run. The same six lenses and models.

Found: 2 critical, 9 suggestions, 3 nits. Accessibility and performance came back clean. Not clean, so a round 3 follows.

- **What kopia is let see of a volume.** During a live read an app can swap a file for a symlink and have a host file read into its backup; the view no longer follows symlinks. kopia also honours a `.kopiaignore` and a `CACHEDIR.TAG` inside a volume, so files go missing from a backup that succeeds, confirmed with real kopia. The second needs an option in bestool-kopia, so it is with the person.
- **Which source is whose.** Round 1's `Kind` was more than was needed: listed sources are matched against the host's own, and `reserved.rs` alone says which types are not an app's.
- **Regression from round 1**: the new subvolume probe did not follow a symlinked volume path as the old one did.
- **The rest**: a length limit on backup types, the start-up sweep keeping out of folders it does not know, the registration back-off outliving an enrolment, a console newer than its daemon, and spec and guide wording.
- **Needing a card**: a stall limit on a run, and cancelling one by hand.

### How round 2 ended

The person decided that kopia's ignore files stay as they are, documented as a way for an app to leave files out, and that a stalled upload fails on this card. Everything else marked for fixing is fixed, along with the four findings carried over from round 1.

## Round 3

The same six lenses and models, over the whole branch.

Found: 3 critical, 7 suggestions, 2 nits. Not clean.

- **Ignore files turned against the host** (critical, two findings). kopia follows a symlinked `.kopiaignore` out of the volume even through a mount that follows no symlink, because it reads the link and opens the path itself, and it can print a line of the outside file. A 4 MB ignore file cost about 860 MB of memory. Both confirmed with real kopia. The person accepts the risk: settled.
- **One long upload holds up every other backup** (critical), the host's configuration and logs included. The person keeps strictly one at a time: settled.
- **What the queue left behind**: the status could hide the run others wait for, durations counted the wait, and a run could back up a namesake of an app deregistered while it waited.
- **Wrong**: `backup_view_left` was said to keep its first failure. `file_once` re-describes an active fault, so it never did; a test now pins it.
- **Skipped**: a limit on how many backups an app declares, since definitions are the operator's to install and nothing else in one is limited.
- **Needing a card**: bestool-kopia goes on sending progress for a run that was dropped.

## Round 4

One reviewer (Opus) over what round 3's fixes changed, for correctness, conventions and accessibility. The original run's cap was 3; the second run Workhorse started for the same loop left room for this one.

Found: no critical, 1 suggestion, 1 nit. Clean, so the loop ends. The reviewer rated the suggestion critical; it is an error alert announced too often, so it was taken down. Nothing was found in the Rust code. Both are fixed, and those last console fixes were not reviewed again.
