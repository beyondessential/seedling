# Brief shared by every package of the refactor loop

Work only in this worktree, on branch `workhorse/l11`. It is a plain git worktree, so commit with git, whatever AGENTS.md says of jujutsu. Do not push. Do not spawn agents.

Read `AGENTS.md` first and follow its code rules.
Your entries are in "Round 1 triage" in `.workhorse/plans/l11/plan.md`. The surveys behind them, with file and line references (which drift as commits land), are `r1-altitude.md`, `r1-duplication.md`, `r1-reuse.md` and `r1-structure.md` beside this file. A survey's claim is a lead: check it against the code before acting on it.

## Rules

- Behaviour does not change: not what the product does, its copy, its looks, its API answers, its data, nor what is logged or filed as a fault.
- A bug you find is written in your report and left alone.
- Shorter must also be clearer. No code golf.
- Count every line. An entry whose net is not down is reverted, unless it buys a clarity you can name. A new helper counts against what it replaces. An entry that does not work out is reverted, with the reason in your report; that is a useful result.
- Never delete or loosen a test to get a refactor through. One that repeats another may be merged into it once you have checked nothing is lost.
- Where the behaviour an entry touches is not covered, write the smallest test that would catch the regression first, at the public entry point.
- Keep each `// spec:` citation beside the code that implements it. Change no spec.
- One commit per entry (small ones may share a commit where they are one idea), conventional subject ending `(L11)`, body giving lines before and after. Add files by name.

## The machine

It is shared, and was wedged once by heavy jobs side by side.
Run one command at a time, prefix cargo with `nice` and pass `-j 4`.
Never run a whole workspace's or `seedling-core`'s whole test suite: only the filters that cover what changed.
No VMs, rigs or end-to-end runs. CI covers the rest.

## Finishing

Run `cargo fmt --check`, `cargo clippy -j 4 --all-targets` for the crates you touched and those that use what you changed, the narrow tests, `etc/ci/check-spec-citations.sh` and `etc/ci/check-spec-style.sh`.
Write your report to the path you were given as you go: a table of entry, commit, lines before, after and net; the package's net for product code and for tests; what you left and why; surprises; bugs.
Reply in ten lines at most.

## Sharing the checkout, and time

- Packages 4 and 5 run at the same time and share no files. Commit with `git commit -m ... -- <paths>`, naming only your own files, and try again if the index is locked. Never use `git add -A`, `git stash`, `git checkout .` or `git reset`.
- Only package 4 may run cargo. Package 5 runs `tsc`, eslint and vitest on named test files alone, with at most two workers.
- `python3 -I /tmp/l11-tests.py <package>...` builds the tests of the packages named once and then runs their binaries at the same time. Prefer it to separate `cargo test` calls. Do not set `CARGO_INCREMENTAL`: sccache refuses it.
