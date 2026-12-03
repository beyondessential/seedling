# Publish DNS names through Canopy

Build CDNS and its interface surface (CNPM DNS methods, CLI `canopy dns`, console section, `CanopyDnsChanged`, the `canopy_dns_failed` fault). The engine lives beside the certificate work in `crates/core/src/runtime/canopy/`, runs on the same report tick after it, and shares its request budget.

## Tech notes

- **Client.** The locked `bes-canopy-api` 2.0.1 (via `bestool-canopy` 0.8.1) already has `CanopyClient::names_register(&RegisterNameArgs) -> RegisteredName`, with `published` on the answer. No dependency bump needed.
- **Relay trait.** Mirror `tls::canopy::CertificateRelay`/`CanopyRelay`: a `NameRelay` trait with `register(name, addresses, app_type)` and `registration() -> Option<CancellationToken>`, so tests substitute a fake and an answer racing a deregistration is dropped.
- **Classification.** `tls::canopy::classify_failure` already reads Canopy's problem `type` under `/errors/`. Extract the problem-details parsing (cause, tidied detail) into a shared helper both use, per the "one wire contract, one implementation" rule, then classify per CDNS's table in a DNS-specific function. Reasons go through `canopy::tidy` (500-char cap, sanitised).
- **Budget.** `certificates::Budget` (8 requests, 20 s) becomes a tick-wide budget created in `canopy::report` and passed to `certificates::run` and then the DNS run, so DNS starts only after certificates and counts their time. DNS runs only on `Outcome::Reported` for the Seedling report.
- **Resume pointer.** Certificates keep their own in-memory cursor on `Link` (`asked_through`). DNS gets its own cursor, ordered by hostname, so the two don't fight.
- **Candidates.** `tls::state::managed_ingresses` is TLS-only (`tls || dtls`). CDNS candidates are any termination, so add a sibling walk over the registry: non-`NotInstalled` apps whose current definition has a `canopy_type`, every ingress hostname except internal names (`tls::state::is_caddy_internal` / the internal-name rule in `tls/certificates.md`), keyed by hostname with the set of (app, type) making it a candidate. Return a type that distinguishes "could not determine" (registry/definition unreadable) from an empty set, so neither registering nor withdrawing happens then.
- **Settings vs records.** Settings (enabled, addresses, updated_at) are a singleton row apart from `canopy_registration`, untouched by `registration::deregister`. Records (accepted names, refusal waits, latest request, failure-start) are discarded inside `deregister`, in the same transaction, like `tls::store::discard_canopy_orders`.
- **Refusal waits in memory or durable?** Durable, as CDNS's Records section requires; a settings change or operator retry clears them in the same write that makes the change.
- **Public-address suggestions.** `host::Lookups` holds `PublicAddress` per family behind `HostReporting.tasks` (a tokio mutex held across the tick). A suggestion lookup must go through the same `PublicAddress` so its result becomes "the address last found" (HOST change). Add a method on `HostReporting` that takes the lock, runs the lookup when none is known or older than an hour, and returns both families plus local addresses; it waits on a tick in progress rather than racing it.
- **Mismatch.** An address is `mismatched` when the host has a public address in its family, the address is not it, and it is not one of the host's local addresses; computed at status time from `HostReporting::latest()`, no fault. Nothing is reported as mismatched while the local addresses are unknown.

## Notes from building

- **Unreadable apps.** Candidacy is incomplete when an app registered with a current generation is missing from the registry (its definition failed to load) or an installed app's script threw. Then nothing is withdrawn while publishing is on, and a type change is held; known candidates are still registered. While publishing is off every held name is withdrawn regardless, since candidacy does not bear on it.
- **Migration number.** The schema change is migration 88. The K8 branch also adds a v88; whichever lands second renumbers its migration.
- **CLI confirmations.** Enrolling over a registration and unenrolling read the DNS status to name the names that stay published, so they confirm after connecting. The client spec now says they send no request that changes anything, matching `canopy dns disable`; the integration test that asserted unenrol sends nothing before connecting was removed, with the notices unit-tested instead.
- **Sending record.** A registration's addresses are recorded before it is sent and cleared only by an accepted or refused answer; an unavailable answer leaves the name held for withdrawing.

## Checklist

### Storage
- [x] New migration at the bottom of `runtime/db.rs` (next version after the current last): `canopy_dns_settings` singleton (enabled, addresses JSON, updated_at), `canopy_dns_names` (hostname PK, accepted addresses, accepted type, accepted_at, published, answer-unread flag, latest request kind/at/outcome/reason, refusal wait-until and which request it holds), `canopy_dns_failing` singleton (since). Use `ON CONFLICT DO UPDATE` naming own columns
- [x] Migration test in `db/tests.rs` alongside the existing ones
- [x] `runtime/canopy/dns/store.rs`: read/write settings, records; discard records; all reads return errors rather than defaults so "unreadable" is distinct

### Settings and validation
- [x] Address parsing and canonicalisation (IPv4-mapped to IPv4, canonical text, compare by value); refuse unspecified, loopback, multicast, link-local, `255.255.255.255`, duplicates
- [x] Refuse enabling with no addresses and emptying while enabled
- [x] A no-op set does not move `updated_at` or emit; a real change clears every refusal wait in the same write
- [x] Unit tests for each refusal and for canonical storage

### Candidates
- [x] Registry walk returning `Determined(BTreeMap<hostname, Vec<(AppName, type)>>)` or `Undetermined`
- [x] `application_type` chosen only when the contributing apps share exactly one type
- [x] Tests: internal names excluded, `NotInstalled` excluded, non-TLS ingress included, two apps one type, two apps two types

### Engine (`runtime/canopy/dns.rs`)
- [x] Decide per hostname: register (not accepted, address set differs, type differs via withdraw-then-register, a day since acceptance, hourly while `published` is false), withdraw (accepted and not a candidate, or publishing off), or nothing; respect refusal waits, with a registration's wait never holding a withdrawal
- [x] Nothing while candidacy is undetermined; nothing and a log while settings or records are unreadable
- [x] Record the request durably before sending (answer-unread counts as accepted for withdrawing)
- [x] Send one at a time under the shared budget, resuming after the DNS cursor
- [x] Apply answers: accepted (read only `published`; an unreadable success body is unavailable), refusal (wait an hour, end the accepted name for denied/undeclared, and for withdrawals refused for any cause but `auth-insufficient-permissions` or `name-management-paused`), unavailable
- [x] Drop any answer whose registration token was cancelled
- [x] Shared tick budget: refactor `certificates::Budget` out and thread it through `canopy::report`
- [x] Tests against a fake relay for every row of the decision and answer tables, the budget and cursor, and a restart between record and answer (sever in-memory state)

### Fault
- [x] `canopy_dns_failed`: durable failing-since, not counting contact failures; filed once a failure comes a day after it; cleared on accept/refusal, deregistration, or nothing left to ask
- [x] Filed per contributing app, or `_system` when none; `sync_faults` scoped to the kind; log on filing
- [x] Tests for filing, clearing, and the subject moving between apps

### Registration changes
- [x] Discard DNS records and failing-since in `registration::deregister`; keep settings; clear `canopy_dns_failed`
- [x] Keep everything while the registration is unreadable
- [x] Test: unenrol then re-enrol keeps settings, forgets accepted names, withdraws nothing

### Host lookups
- [x] Public lookups also run for a suggestion while not enrolled; a suggestion's result becomes the last-found address (HOST)
- [x] `HostReporting::suggest()` waiting for a fresh lookup when none is known or the last is over an hour old
- [x] Tests in `host/tests.rs`

### OI
- [x] Protocol types in `crates/protocol/src/canopy.rs`: status (enabled, addresses with `mismatched`, `updated_at`, names with hostname, apps, state, accepted, last_attempt, next_attempt), set params, retry params, suggest result
- [x] Status state computed by the CNPM table, first that applies
- [x] Handlers `/canopy/dns/status`, `/canopy/dns/set` (`requirements_invalid`, both members applied together), `/canopy/dns/retry` (`not_found`), `/canopy/dns/suggest`; work while not enrolled and while the registration is unreadable; routed in `oi/handler.rs` with the right access level
- [x] `CanopyDnsChanged { enabled, addresses }` in `protocol/src/events.rs`, emitted only on a real change; events test
- [x] Handler tests in `oi/handler/canopy/tests.rs`

### CLI (`crates/ctl/src/canopy.rs`)
- [x] `canopy dns status|addresses|suggest|retry|enable|disable`
- [x] `addresses`: `--public`/`--local` refusals, `--clear`, `--yes` while publishing (without it, report that accepted names will move and send nothing that changes)
- [x] `disable` needs `--yes`; without it, read the status and name each accepted name
- [x] Enrol/import-over/unenrol reports mention that accepted names stay published

### Console (`routes/Canopy.tsx`)
- [x] DNS section to the mockups: names table sorted by hostname with states, addresses with mismatch, not-enrolled and unreadable notices
- [x] Address edit (`write` while off, `dangerous` with confirmation while on), suggestion fill controls
- [x] On/off control; turning off is `dangerous`, confirmation lists the first five accepted names then "and N others", or says none is accepted
- [x] Retry control (`write`) on a row waiting after a refusal
- [x] Refresh on `CanopyDnsChanged`; enrol-over and unenrol confirmations mention names stay in Canopy
- [x] Types in `lib/types.ts`; tests in `Canopy.test.tsx`

### Docs and checks
- [x] `docs/deploying.md`: a "DNS names from Canopy" section beside the certificates one, covering the CLI and the fault
- [x] `docs/networking.md`: pointer from the Canopy paragraph
- [x] `// spec:` citations; `cargo clippy`, `cargo fmt`, both `etc/ci` spec checks, frontend tests
