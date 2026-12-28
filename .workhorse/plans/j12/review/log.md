# Review loop, J12

Rigour Medium, cap 3. Scope: `e35f9d9bd...HEAD`, two commits, plus nothing uncommitted.
Diff written to the card's work directory (`review/diff.patch`), 1,125 lines.

## How it ran

This harness has no read-only subagent type: `Explore` and `Plan` exclude Edit and Write
but keep Bash, which can write files, commit and reach the network. The skill says not to
spawn a reviewer with tools a brief cannot take away, so every lens was run by the
orchestrator instead. That is weaker evidence than independent reviewers, and weaker again
because the orchestrator wrote the diff under review.

Configuration in the room: no `.mcp.json`; `.claude/` holds only a `.gitignore`. The diff
changes no instruction file (`CLAUDE.md`, `AGENTS.md`, `.claude/`, `.mcp.json`,
`.github/review-hero/`), checked before the lenses ran. The repository's Review Hero config
defines no custom prompts and no suppressions; it ignores lockfiles only, which this diff
does not touch. The card had no rejections.

Lenses: bugs and correctness, security, performance, design and architecture, repository
conventions (`AGENTS.md` from the base branch). No accessibility lens: the diff touches no UI.

## Round 1

Findings confirmed against the code, two of them by running the package's maintainer
scripts against the real ufw in a throwaway container.

| # | Severity | Finding |
|---|---|---|
| 1 | suggestion | The package's ufw rules take precedence only by the order they are added, which the spec states as a MUST and nothing establishes or checks. Two instances found. |
| 2 | suggestion | An upstream address that does not parse drops out silently, so "could not read where the proxy sends traffic" reads as "the proxy serves no app" and clears the fault. |
| 3 | nit | `AppAddrs`, its `follow` and `check_apps` carry no `// spec:` citation, which `AGENTS.md` asks for at the code that implements a requirement. |

### Checked and found not to hold

- **An upstream that is not a pod.** Traced whether `AppAddrs::follow` could take an address
  outside the host through an L4 route backed by a site service, which would make the fault
  name a remote endpoint as an app. It cannot: a route whose target is an HTTP service
  carries `http_service` and no upstream, and an L4 route's upstream is an app service's own
  address, whose translation rule has pod backends. External-service rules are keyed to a
  different instance address and are never an L4 upstream.
- **The proxy's admin API exposed by `route allow out on sdl-proxy`.** It listens on a Unix
  socket, not a port.
- **The proxy's internal service listeners (61000+) exposed to the network.** The runtime's
  forwarding policy drops forwarded traffic addressed to the host prefix that did not arrive
  from the proxy network, so ufw's rule does not reach them.
- **Only the first three app addresses are checked.** Deliberate and documented: an app that
  answers neither the proxy nor the host may be down, so the next is tried. It degrades to
  undetermined, which files no fault.

### Not findings, recorded as measurements

- `AppAddrs::follow` runs once per reconciliation tick and dedupes by linear scan. Tens to a
  few hundred addresses, so the cost is immaterial.
- The apps check can take up to 15s of its 20s budget with three addresses. Fits, and a
  check that overruns counts as undetermined rather than failing.

### Evidence from the ufw experiments

A hardened host that denies pods' forwarded traffic before Seedling is installed:

    deny in on sdp-+ comment 'hardening: apps do not route'   <- operator's, added first
    allow in on sdp-+ out on sdl-resolver                     <- the package's, never reached
    allow in on sdp-+ out on sdp-+                            <- never reached

An upgrade that re-adds a narrow rule the operator had deleted appends it after the broad
deny, with the same effect. In both, containers lose DNS and mounted services silently: no
check covers the pod-to-resolver path, which is forwarded.

The default-policy case this card is about (`ufw default deny routed`, no explicit rule) is
unaffected, and was verified working end to end on the VM rig before this loop.

## Round 2 of 3

Re-ran the lenses that found something in round 1 (bugs and correctness, design and
architecture, repository conventions) over the three fix commits. Security and performance
came back clean in round 1 and the fixes touch neither.

**Clean: no findings at any severity.**

What the round checked, beyond re-reading the diffs:

- The ordering requirement is true of `each_firewall_rule`'s actual order, and the only
  interface whose rules overlap is `sdp-+`, which is exactly the pair the new CI case checks.
- The requirement does not contradict "MUST NOT change, remove or take precedence over a rule
  it did not add": the package appends, so an operator's earlier broad rule still wins, which
  is what the note now says.
- The upgrade case satisfies the requirement as written, because a run that re-adds only the
  narrow rule adds no broad rule to come before. The note states the consequence rather than
  hiding it.
- `follow` stores `Some` only when a list is empty for a reason it could read, so an
  unreadable upstream can no longer clear the apps fault.
- `check_apps` cannot reach `why.join` with an empty vector, since a non-empty address list is
  guaranteed by the first match arm and every non-returning branch pushes.
- An undetermined check leaves `failures` alone, so it neither files nor clears.
- Added lines carry no em dashes, double spaces, US spellings, `TODO`s or `#[allow]`.
- Mid-sentence colons in the new guide prose are house style here, used 35 times in that file.

### Considered and not filed

- `follow` sets its `unreadable` flag from a closure called inside lazy iterators. Correct as
  written, because the chain is consumed by the `for` loop directly below, but it would stop
  being correct if someone later short-circuited the iteration. Too small and too local to
  file at medium rigour.
- The warning `follow` logs fires once per reconciliation tick while an upstream stays
  unreadable. The path is unreachable today, since upstreams are always written by the proxy
  config builder, so a rate limit would be machinery for nothing.

## Checks at the end of the run

`cargo fmt --check`, `cargo clippy -p seedling-core -p seedling --all-targets` (no warnings),
`cargo test -p seedling-core --lib endpoint_checks` (19 passed), `etc/ci/check-spec-style.sh`,
`etc/ci/check-spec-citations.sh`, `shellcheck` on both changed scripts, and
`etc/ci/check-deb-firewall.sh`. All pass.
