# Review loop log

Rigour Medium, cap 3. Base `54f0bad8c` (origin/main). Diff and reports in the card's rig work directory under `review/`.

The diff changes no `CLAUDE.md`, `AGENTS.md`, `.claude/` or `.mcp.json`. The worktree has no `.mcp.json`, and `.claude/` holds only a `.gitignore`. No Review Hero custom prompts or suppressions on the base branch; `ignore_patterns` drops `Cargo.lock` and `package-lock.json`. No rejections on the card.

Reviewers run as the harness's read-only Plan agent type, whose toolset still includes Bash.

## Round 1

In flight: bugs (two agents, split by area, sonnet), security (opus), performance (sonnet), design (opus), conventions from AGENTS.md (sonnet). Accessibility run by the orchestrator: the UI change is a port column in two tables and a chip, and an `http2` option removed; nothing found.

### Round 1 triage

Found 1 critical, 11 suggestions, 7 nits (no rejections matched; no suppressions configured). The bugs reviewer's restart blackhole and the design reviewer's critical were one finding; the unparseable cache was raised by two reviewers; the empty-vhost server by two.

- Fix, reconciler (opus fixer): proxy address unknown blackholes HTTP routes (critical); kept listener recorded as ruled; unparseable cache read as no listeners; `proxy_failed` for an unreadable cache missing from FLT; no timeout on the proxy apply now gating rules; an ingress taking a listener's port gets mount traffic between the two applies; throwaway ledgers; services built three times a tick; services/rules cycle; citations on internal fields.
- Fix, proxy rendering (sonnet fixer): no server for a vhost with no routes; Forwarded value written twice; added forwarding values folded.
- Fix, runtime (sonnet fixer): ports read failure drops the app at load; CarriedPorts shape.
- Skipped: port assignment's rebuilt set, per-app fault sync (cost negligible); explicit port colliding with an assigned one (settled in SVC's note); ports recorded by a failed load (same terms as Postgres proposals).
- Needs a card: the older `continue`s at load that drop an unreadable app.

In flight: the three fixers. Next: checkpoint, then round 2 with every reviewer that found something (all of them).

### Round 1 fixes

All fourteen fix-now findings handled, one commit each. Félix asked for the load-failure issue that had been recorded as needing a card, so it was fixed here too (`9537da1bd`): an app whose definition, bundle, parameters, seed or recorded ports cannot be read is loaded as not evaluated and held, instead of reading as deleted.

Two settled differently from the reviewer's suggestion:
- The folded forwarding values (nit) were skipped. The proxy delivers a multi-valued replacement as one line, seen in the image as `X-Multi: a,b`, so splitting the added values would not give several field lines. The real gap is in how every route's header operations are rendered, which predates this card and is filed as needing one.
- The site_proxy caller of `of_apps` was left alone: it is test code.

Specs changed by the fixes: INFRA gained the criterion withholding routes while an HTTP service's proxy address is unknown, PRX the one on an ingress coming to claim a listener's port, and FLT's `proxy_failed` row the unreadable configuration.

Noted, not filed: an app whose definition row cannot be read shows its provenance as a push with no pusher, since `Source` has no unknown variant. Cosmetic, on a path where the app is held anyway.

`b844a1aa7` is a Workhorse auto-commit of mid-flight work, superseded by `405b8d069`.

Next: checkpoint, then round 2 with all six reviewers (every one found something).

## Round 2

Six reviewers again, briefed with round 1's fixes and the four rejections, and told to try breaking them. 2 critical, 11 suggestions, 4 nits. Most of it is in round 1's own new code, so two of the three themes are a rework of their area rather than another patch, per the loop's guard on findings returning to one place.

- The handover and the cached configuration: a listener the rules still name is dropped once the ingress withdraws its claim (found by the bugs and security lenses, cross-app delivery), and the cached row has two readers that disagree, so an unreadable one holds every apply for ever while the replay restores nothing. With them: kept listeners serving stale routes, held-back ingresses still reported ready and still owning DTLS routes, the cache written after the rules, and a filter that re-tests what its argument guarantees.
- An app whose record cannot be read: round 1 keeps it rather than letting it read as deleted, but nothing marks the half-loaded state, so parameters can be set on it, a reload evaluates the placeholder bundle and buries the real error, showing it reports the placeholder as the definition, re-pushing keeps corrupt bytes, and the cluster rebuild's write can stop the daemon.
- Specs, docs and citations: the bounded apply is in no criterion, the withholding criterion does not name the proxy's address, networking.md and debugging-runtime.md miss the new behaviour, citations went back onto internal fields, and the held-back warning has a run of spaces.

Checkpoint after round 1 was green: clippy, fmt, the three spec scripts, 4192 core tests and 213 linux tests.

### Round 2 fixes

All seventeen fixed, as two reworks and a docs pass.

- What the proxy serves (95f4d0352, 90f2b0ceb, 55be6d4e9, 4388334ae). One decision was being re-derived from different inputs in four places. The ledger now records what the proxy was given rather than inferring it from the applied listeners, and keeps every listener the rules in force may still name whatever this tick would stop serving it for. The claimed ports and the held-back ingresses are decided before the configuration is built, so the configuration, the ready observations and the DTLS owners follow one decision. The cached row has one reader, and the proxy's startup says whether it was given that configuration or was already running; where it was already running and the row cannot be read, it is given a configuration serving nothing, so the hold ends without an operator. The record is written as soon as the proxy takes the configuration, before the rules.
- An app whose record cannot be read (4c495d409, 173f87b3d, 4ad42f010, dd74c9bf9, d29d2f673). The state is now explicit on the entry, saying why and whether the definition itself is among what could not be read. Parameter changes are refused while the declarations are unknown, and whether a parameter is secret no longer collapses "not declared" into "could not read". A reload keeps the original error rather than evaluating the stand-in. Showing the app reports the definition as unreadable. A bundle's contents are written over a stored row of the same hash. The cluster rebuild's write no longer stops the daemon.
- Specs, docs and citations (9d066150b, be7699799, ba02575ce, 7b6829141, 39f045562). The bounded apply is now required in PRX and FLT, and the apply that gives the proxy a configuration serving nothing gained a bound it lacked. INFRA names the proxy's address and the host's routes. networking.md and debugging-runtime.md carry the new behaviour. Citations came off internal data again.

Image discovery, which the second rework flagged as another instance, was checked: it returns the evaluation error before it would probe the stand-in, so nothing was needed.

## Round 3, cold

Six fresh reviewers, given the branch with neither the earlier findings nor what was changed for them. Not clean: 3 critical, 10 suggestions, 3 nits. The run ends here at its cap of three rounds; the fixes carry on as the card's own issues.

The three criticals are one root cause, found independently by the security and design lenses: the ledger's applied listeners stand for both what the proxy serves now and which ports the rules in force may still name, and those differ after a rejected replay, an unreadable record, or an ingress removed from a port in the listener range. From it, a listener can take a port the kernel still redirects to the proxy (an outside client then reaches an internal service's listener, with its own forwarding fields passed through), ports are reissued when a replay is rejected, and a narrow unknown is answered by wiping the proxy's whole document, which takes every ingress on the host down with no bounded recovery. That area has now been reworked twice, so this pass separates the two records rather than patching again.

Also found: an unreadable app still answering as declaring nothing in four places the mark is not consulted (gate and registry faults cleared, generation history returning secrets in the clear, an update comparing volumes against nothing, allocations failures not marked at all), the proxy fault cleared and re-filed each tick while the record cannot be written, an L4 route searching for its service's listener, citations back on internal data, and three views of one assignment.

Recorded as needing a card: HTTP-terminating ingresses are still served by a virtual host proxying straight to the pods, so a service's routes and the forwarding fields are emitted twice. Serving them through the service's listener would leave one of each, but that changes behaviour this card settled.

Checkpoint after round 2 was green: clippy, fmt, the three spec scripts, 4219 core tests, 213 linux tests, and the frontend's typecheck and 771 tests.

### Round 3 fixes

All sixteen fixed. The run had ended at its cap, so these were handled as the card's own issues.

- A port is reused before the rules have left it (28e87e46e, f28e65199, fdfb8bc50). The invariant now stated in INFRA and held in the code: a listener port belongs to whatever the data plane in force may still direct to it, which is the listener each rule in force translates a service to, the ingress ports those rules redirect, and the listener ports live sessions' mount translations name; it goes to anything else only once rules of this run that direct nothing to it have been applied. What the proxy serves is a separate fact, known from what this run gave it or from the record, each with an unknown state distinct from its empty one. Wiping the proxy's document to establish what it serves is gone: an unparsable record costs the HTTP services one iteration instead, while the rest of the configuration is still applied and restores the record. A read failure is retried rather than read as corruption. A service with no recorded port waits one iteration after a restart rather than risk a redirected port.
- An unreadable app still answering as declaring nothing (89e3bdca1, fa5f2ca6c, eaa6bcb4e, c736ad905). Gate and registry faults are kept, generation values withheld, the volumes an update compares taken from the recorded instances, with scale, restart, stop and unstop refused, and an allocations failure at load now marks the app.
- The fault and tidying (b7757685e, 4f12f94b6, 79b325a88, e9abfe563). The proxy fault is filed or cleared in one place, never both in a tick. An ingress is handed the listener the rules follow, and routes for unserved or waiting services are left out. The assignment is carried rather than three views of it, and the citations moved off internal data.

Left alone, said in the reports: a record that will not parse can file and clear the proxy fault in one iteration, but only once; the breaker refusal path marks no unreadable app, which predates this card; showing an unreadable app still returns empty resources, params and actions, which a change would alter on the wire.

## After the run: two verification passes

The run ended at its cap with round 3 not clean, so its fixes went in as the card's own issues. Because nobody had read that code, a single reviewer checked each fix pass. That is not a round: one lens, over the new commits only.

**First pass**, over the round 3 fixes: two criticals. A proxy given nothing because the record could not be read was taken to serve nothing, so the rules could name listeners the ledger never kept. And ingress redirection could be applied for a port the proxy still served a listener at, after a failed apply, reaching a removed service from the network as though from the host. Both fixed (fdf4cfaa3, 70e45483f), with the proxy fault moved to the settling, a fallback to a service's other kept listener, a record of a proxy started without its outcome, and the citations moved (eeb8277c9, 4c0f40e57, 0a51d7b01, b233bd910).

**Second pass**, over those fixes: no criticals, both confirmed closed, and the reviewer could not get a listener port handed to anything while the rules or session mounts still named it. Five smaller findings, all fixed: the new check froze every app's rules after a restart where the proxy refused, which was a regression this work introduced (db07342cb); the started-unreported record was cleared before its outcome was used (c9cd95f3f); redirection was compared by port alone (c3f7e9c6b); and two in older code, an unparsable record keeping nothing back from a claiming ingress, now with a fault (60d1070eb), and an upgrade switching to an empty proxy with nothing to replay (a872a4da8).

The last of those fixes has not itself been read by anyone else.
