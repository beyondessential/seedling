# Enrol Seedling with Canopy

## Tech notes

- **Enrolment handshake comes from `bestool-canopy`.** Today it lives in bestool's CLI (`canopy register`): ticket decryption, `register/begin`, transcript signing, `register/complete`. It moves into `bestool-canopy` first, on bestool card Q4, and Seedling depends on that release. This card assumes that change and does not make it.
- **Registration store.** Seedling holds `bestool-canopy`'s `Registration` fields in its database, the device key encrypted under the secret key. Export and import use the crate's `encrypt_with_passphrase`, `decrypt_with_passphrase` and `generate_passphrase`, so the format matches bestool's.
- **Transport.** `bestool-canopy`'s transport, built from the stored registration, replaces the relay transport under the same typed client; reporting and Canopy certificates change transport and little else. Device certificate renewal runs on the transport's own schedule.
- **CLI passphrases.** `canopy enrol` and `canopy import` flatten algae's `PassphraseArgs` (`-P`/`--passphrase-path`, `--insecure-passphrase`, prompt otherwise).
- **Removal.** The relay, offers, the Canopy access setting, the `canopy` server-initiated stream kind, `CanopyOffered`/`CanopyWithdrawn`, `canopy_disabled` and `canopy_offer_absent` go, with a new migration dropping their tables. Code citing RLY and the removed CNR, WIRE, CLI and UI sections is rewritten with it.
- **Docs.** Rewrite the Canopy section of `docs/deploying.md` around enrolment, and delete `docs/plans/canopy-relay.md`.
- **Enrolment exchange timing.** Deregistration cancels in-flight Canopy requests outright, so the transport needs a cancellation handle per registration rather than letting requests drain.

## Checklist

### Dependency

- [x] Point `bestool-canopy` in `crates/core/Cargo.toml` at the bestool git repository, pinned to the merge commit of bestool PR #1028 (`2708fba9`), until the release is published
- [ ] Swap the git dependency back to the published `bestool-canopy` version, with the full x.y.z version, before merge
- [x] `cargo add algae-cli` to `crates/ctl` for `PassphraseArgs`, at the version `bestool-canopy` uses

### Registration store (CNPY#registration-storage, CNPY#registration-changes)

- [x] Add a new migration that creates the singleton `canopy_registration` table: server_id, device_id, api_url, `device_key_ciphertext`, registered_at, last_contact_at, and the latest report outcome (at, ok, error). Its name ends in `ciphertext` so the secret-key rotation covers it
- [x] In the same migration, drop `canopy_settings` and the `canopy_apps.since` column, keeping `canopy_apps`' type and last grade
- [x] Add `runtime/canopy/registration.rs` with typed reads. Loading gives three outcomes: enrolled, not enrolled, and unreadable (with the cause). Unreadable is never folded into "not enrolled"
- [x] Add `deregister` and `register` writes. Each change commits in one transaction, including clearing `canopy_report_failed` and `canopy_unreachable`, discarding last contact and report outcome, and the TCAN discards below
- [x] Rewrite `runtime/canopy/store.rs`, removing settings, `enabled_at`, `mark_offer_live` and the server-id cache
- [x] Unit tests: round trip, encryption under the secret key, an unreadable row and an undecryptable key, and that deregistration discards contact, the report outcome and both faults in one transaction

### Canopy link: transport, contact and cancellation (CNPY#connection, CNPY#deregistration)

- [x] Replace `oi::canopy::CanopyState` with a `CanopyLink` held on `OiState`. It holds one of three states: an enrolled transport plus a cancellation token, not enrolled, or unreadable
- [x] A serial change queue on the link runs enrolment, import and unenrolment one at a time, in order, deciding refusals when each change runs
- [x] Build `bestool_canopy::ReqwestTransport` from the registration: `api_url`, `tailnet_for(api_url)`, the device key PEM, and a client builder factory that uses Seedling's default TLS roots
- [x] Wrap the transport in a `CanopyTransport` that fails at once when there is no registration, aborts on the registration's cancellation token, and drops any answer that arrives after deregistration
- [x] The wrapper records the contact time on any HTTP answer. It flushes the time durably at most once per report tick and on registration change
- [x] Deregistration cancels the token before committing. A new registration gets a fresh token and transport
- [x] Daemon start (`crates/daemon/src/main.rs`) loads the registration into the link in place of the Canopy settings read. An unreadable registration is logged and holds `canopy_registration_unreadable`
- [x] Tests: no request is sent while not enrolled or while unreadable; an in-flight request cancelled by deregistration has no effect; contact is recorded for error statuses too

### Enrolment, import, export (CNPY#enrolment, #import, #export, #unenrolment)

- [x] Enrolment calls `bestool_canopy::enrolment::enrol` under a 60-second `tokio::time::timeout`. Success deregisters, then registers
- [x] Map `EnrolError` variants: `Ticket` to `requirements_invalid`; `Refused` and `BadResponse` to `canopy_refused`; `Unreachable`, `AnswerLost` and timeout to `canopy_unreachable`; `Setup` to `internal`
- [x] Import uses `registration::decrypt_with_passphrase` after trimming whitespace, then checks the version, non-empty members, a P-256 key and an https URL. A pass deregisters, then registers, with no Canopy contact
- [x] Export calls `generate_passphrase` and `encrypt_with_passphrase`, encoded in base64. First confirm `generate_passphrase` draws at least 128 bits
- [x] Unenrolment deregisters, with no Canopy contact
- [x] Tests: each import refusal; enrolment over an existing registration replaces it; a refused or unreachable enrolment leaves the held registration intact; an export round-trips through import; a fixture from bestool's export imports

### Reporting and faults (CNR, CNPY#not-enrolled-fault, CNPY#unreachable-fault, faults)

- [x] Rewrite `runtime/canopy.rs`'s `report_once` to report while enrolled, addressed to the registration's `server_id`. Remove `server_id()` resolution and the cache discard
- [x] Store the report outcome durably via the registration store in place of `CanopyState::set_last_report`. `canopy_report_failed` covers failures other than missing contact
- [x] Replace `runtime/canopy/absent.rs` with `not_enrolled`: `canopy_not_enrolled` is held against each relying app while not enrolled, through `sync_faults`, logged on filing, and neither filed nor cleared while unreadable
- [x] Add `runtime/canopy/unreachable.rs`. It holds `canopy_unreachable` for the host after 15 minutes counted from the latest of last contact, runtime start (monotonic) and the last registration (monotonic since then). It names the last contact or its absence and points at the network. It survives restart
- [x] Exclude `canopy_unreachable` and `canopy_report_failed` from `faults_check` (`health/faults`) and from `active_fault_count` / `activeFaults`
- [x] Update the fault-kind registry in `runtime/faults.rs`: drop `canopy_offer_absent`, add `canopy_not_enrolled`, `canopy_unreachable` and `canopy_registration_unreadable`
- [x] Tests: not-enrolled faults appear and clear on enrol; the unreachable threshold from each of the three start points; a clock step ignored; the fault persists over restart; neither enrolment fault changes while unreadable; the exclusions from `health/faults`

### Canopy certificates (TCAN#registration-changes, CHAIN)

- [x] Change `CanopyRelay` in `runtime/tls/canopy.rs` and `certificates.rs` to request over the link. Remove `asked_through`
- [x] Rename `offer_live` in `tls/chain.rs`, `tls/env.rs` and `oi/state.rs` to `canopy_enrolled`, meaning the host is enrolled
- [x] On deregistration, inside the change's transaction, discard open orders, recorded refusals, failed orders, rejected CSRs and their waits, and close each discarded order's attempt-log entry as a failure. Keys and stored certificates stay
- [x] Tests: a deregistration discards the TCAN state listed and keeps keys and certificates; the chain falls through while not enrolled

### Operator Interface (CNPM, WIRE, EVT)

- [x] Rewrite `protocol/src/canopy.rs` with params and results for `/canopy/enrol`, `/canopy/unenrol`, `/canopy/export`, `/canopy/import` and `/canopy/status`. Remove the relay framing, `OfferParams` and `OfferResult`
- [x] In `protocol/src/error.rs`, add `not_enrolled`, `canopy_refused` and `canopy_unreachable`, and remove `canopy_disabled`
- [x] In `protocol/src/events.rs`, add `CanopyEnrolled { server_id, via }`, `CanopyUnenrolled` and `CanopyExported`, and a `server_id` common member. Remove `CanopyOffered`, `CanopyWithdrawn` and `OfferId` (`names.rs`)
- [x] Rewrite `oi/handler/canopy.rs` with the five methods, routed in `oi/handler.rs`. Remove the connection-bound offer and withdraw methods and settings get/set. Export and status answer `internal` while unreadable
- [x] Remove the server-initiated `canopy` stream kind from `oi/server.rs` and the `accept_bi` doc in `protocol/src/client.rs`. Remove `remove_by_conn` on disconnect
- [x] Delete `oi/canopy/{peer,relay,transport}.rs`
- [x] Handler tests for each method, refusal and event

### ctl (CLI#canopy)

- [x] Rewrite `crates/ctl/src/canopy.rs`: `status`; `enrol [<ticket>]` and `import [<export>]`, reading stdin when the argument is absent, with flattened `PassphraseArgs` and `--yes` required over an enrolled host; `unenrol --yes`; `export`, writing the export to stdout and the passphrase to stderr
- [x] Refuse both passphrase sources at once; prompt on the controlling terminal otherwise, failing when there is none

### Web (UI#canopy, web/serving)

- [x] Remove the `/canopy/offer` and `/canopy/withdraw` refusals from `crates/web/src/proxy.rs` and its test
- [x] Rewrite `routes/Canopy.tsx` to the E8 mockup: enrolment state, latest report and relying apps. Enrol and import in write mode, or dangerous mode with a confirmation naming the replaced server; unenrol and export in dangerous mode; the export passphrase shown only while the view is open
- [x] Update `lib/types.ts` with the status shape, and the Navbar tooltip
- [x] Update `Canopy.test.tsx` for each state and mode gate

### Docs and citations

- [x] Rewrite the Canopy section of `docs/deploying.md` around enrolment, unenrolment, export and import, and the new faults
- [x] Update `docs/bsl-scripting.md`'s Canopy note and `docs/networking.md` where they mention offers or the relay
- [x] Delete `docs/plans/canopy-relay.md`
- [x] Rewrite or remove every `// spec:` citing RLY, CNR#canopy-access, CNR#server-identity, CNR#missing-offers, WIRE#canopy-relay-streams and CLI#canopy-access, until `etc/ci/check-spec-citations.sh` passes
- [x] Run `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh`, and the frontend tests
