# Y8: default to ECDSA P-384 for generated keys

Every key Seedling generates where P-256 isn't required becomes P-384: ACME and Canopy certificate keys, keys from the CSR flow by default, Canopy device keys and OI transport keys.
Canopy certificate keys are replaced when Canopy asks (`key_should_be_replaced`) or refuses a retired key (`certificate-key-retired`). In both cases the current certificate keeps serving until the new key's certificate arrives.
The WebTransport certificate, the TPM storage key and the ACME account key stay as they are.

## Notes

- **Cross-repo dependency.** Seedling's enrolment exchange, the Canopy mTLS transport and the `CertificateResponse` schema all come from `bestool-canopy`. P-384 device keys at enrolment come from bestool card H5. The `key_should_be_replaced` field also needs bestool-canopy's schema regenerated from Canopy A8's API document, which H5 doesn't list yet. The Canopy steps below wait for a bestool-canopy release that carries both. Pick its version with `cargo update` or `cargo add` once it's published (it's an internal crate, so the publish-age wait is waived). Everything else ships without it.
- **Canopy key replacement reuses the existing row model.** A Canopy key is a `tls_certificates` row (origin `canopy`) that goes from `csr_pending` to `active` and is renewed in place. `find_canopy_key` takes the newest such row as the hostname's key. Replacement inserts a new `csr_pending` row with a fresh key, which becomes the hostname's key. The old `active` row keeps serving until `activate_canopy_chain` supersedes it. No migration is needed.
- **The rekey runs outside `apply`'s transaction.** Generating and encrypting a key needs the cipher, which `apply` doesn't have. So `apply` records the answer and reports that a new key is wanted, and the engine then generates the key and makes one request, as `reorder` does after a revocation. A crash in between is safe: the next tick asks with the old key, Canopy answers the same way, and replacement happens again.
- **The OI key moves from `ed25519-dalek` to `rcgen`.** `rcgen::KeyPair` reads PKCS#8 for both Ed25519 and P-384, generates both, and gives the SubjectPublicKeyInfo directly. That replaces the hand-built Ed25519 SPKI, and rustls's `any_supported_type` already signs with either kind. The ring provider's verification algorithms already include `ECDSA_NISTP384_SHA384` and `ED25519`, so neither verifier needs a code change. `rcgen` is already in the tree, so this drops `ed25519-dalek` rather than adding a dependency.

## Before starting

- [ ] Run `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh`, and fix anything outstanding

## Certificate keys

- [ ] `crates/core/src/runtime/tls/acme.rs`: generate `KeyType::EcdsaP384` for each issuance and record that key type on the stored row (`// spec: TLS#acme-dns-01-issuance`)
- [ ] `crates/core/src/runtime/tls/canopy.rs` `key_for`: generate `KeyType::EcdsaP384` and store that key type (`// spec: TCAN#keys`)
- [ ] `crates/core/src/runtime/tls/keypair.rs`: update the module doc, which says both flows generate P-256. `build_csr` already signs with the key pair's own algorithm, so a P-384 CSR is signed with SHA-384 without a change
- [ ] `crates/core/src/runtime/tls.rs`: update the `KeyType` doc comment, which says the runtime generates P-256 only
- [ ] `crates/core/src/oi/handler/tls.rs` `csr/begin`: accept `ecdsa_p256` and `ecdsa_p384`, defaulting to `ecdsa_p384`, and refuse anything else with `requirements_invalid` (`// spec: TLSM#certificate-signing-requests`). Update the `key_type` param doc
- [ ] `crates/ctl/src/tls.rs`: make the `--key-type` default `ecdsa-p384` for both CSR commands, list both accepted values in the help text, and update the request-body tests
- [ ] `crates/core/src/runtime/tls/keypair.rs` tests: P-384 generation yields PEM and a pair, and a P-384 CSR carries a SHA-384 signature
- [ ] `crates/core/src/oi/handler/tls/tests.rs`: `csr/begin` with no `key_type` stores an `ecdsa_p384` row, `ecdsa_p256` still works, and `ecdsa_p521`, `ed25519` and `rsa` are refused
- [ ] ACME and Canopy engine tests: a new issuance key is P-384, with the `key_type` column matching

## Canopy key replacement

Waits on the bestool-canopy release (see Notes).

- [ ] Bump `bestool-canopy` in `crates/core/Cargo.toml` to the release carrying `CertificateResponse::key_should_be_replaced`
- [ ] `crates/core/src/runtime/tls/canopy.rs`: add `Answer::KeyRetired { reason }` for `(409, "certificate-key-retired")` in `classify_failure`, documented as not a refusal and not a revocation (`// spec: TCAN#answers`)
- [ ] `crates/core/src/runtime/tls/canopy.rs` `classify_response`: keep the classification order, and return alongside it whether a replacement is wanted: `key_should_be_replaced` true and the answer is not `Revoked`. The `Answer` stays the single classification and the flag rides beside it (`// spec: TCAN#key-replacement`)
- [ ] `apply`: add `ApplyResult::Rekey { done: Outcome }`. Apply the classification as usual, so an issued chain is still stored, then return `Rekey` when replacement is wanted or the answer was `KeyRetired`. `KeyRetired` itself records the reason like `Unavailable`, closes no attempt as a failure and leaves the serving certificate alone
- [ ] `key_for`: take a `fresh: bool`. When it's true, always generate and store a new `csr_pending` row. If the row it replaces is still `csr_pending` (never issued), retire it in the same transaction, so stray pending keys don't pile up. An `active` row is left for activation to supersede
- [ ] `Engine::ask`: on `Rekey`, call `key_for(hostname, fresh = true)` and make one request with the new key, the same single-shot shape as `reorder`. Later ticks carry on through the existing collection logic. A failure here is reported against the position `apply` wrote
- [ ] Collection (`crates/core/src/runtime/canopy/certificates.rs`): confirm a hostname with a pending replacement key is asked again every report tick until the new chain is stored or refused, and that the "must not ask except…" gate allows requests for a replacement key. Cite `TCAN#key-replacement` at the gate
- [ ] `crates/core/src/runtime/tls/canopy/tests.rs`: `key_should_be_replaced` with a usable chain is classified issued and wants replacement. `key_must_be_replaced` and `revoked` with the flag set stay revoked and don't additionally rekey. `certificate-key-retired` is `KeyRetired` and not a refusal. The same slug from outside Canopy's error namespace is unavailable
- [ ] Engine tests (beside `a_condemned_key_calls_for_a_new_one`): a flagged answer generates a new P-384 key, requests with its CSR and keeps the old certificate serving. When the new chain is issued it activates and supersedes the old row. A restart between the flagged answer and the new key asks with the old key again and replaces it then. A retired pending key's row is retired when replaced. An unflagged answer reuses the key

## Canopy device key

Waits on the bestool-canopy release carrying bestool H5 (P-384 device keys at enrolment, SHA-384 proof of possession, mTLS with a P-384 client certificate).

- [ ] `crates/core/src/runtime/canopy/enrolment.rs` `check_device_key`: accept a PKCS#8 key whose algorithm is `PKCS_ECDSA_P256_SHA256` or `PKCS_ECDSA_P384_SHA384`, and update the refusal message and doc comment (`// spec: CNPY#import`)
- [ ] `crates/core/src/runtime/canopy/enrolment/tests.rs`: replace `an_export_whose_device_key_is_not_an_ecdsa_p256_key_is_refused` with tests that a P-384 export imports, a P-256 export imports, and P-521 and Ed25519 exports are refused
- [ ] `crates/core/src/runtime/canopy/link/testing.rs` and enrolment test doubles: mint P-384 device keys, keeping one P-256 case for an existing registration
- [ ] After the bump, check that `BestoolEnroller` needs no change and that a registration made by enrolment now holds a P-384 key (assert it in the enrolment tests through the fake enroller's contract, or note the bestool test that covers it)

## OI keys

- [ ] `crates/protocol/Cargo.toml`: add `rcgen` with `cargo add` (ring backend, matching the rustls provider in use) and remove `ed25519-dalek`. Remove it from `crates/core/Cargo.toml` and the workspace `Cargo.toml` once nothing uses it
- [ ] `crates/protocol/src/keys.rs`: make `load_or_generate` read a PKCS#8 file holding either an Ed25519 or a P-384 key, refuse any other algorithm with `InvalidData` naming the file, and generate P-384 when the file is missing (`// spec: CLI#client-identity-key`, `// spec: TRN#server-identity`). Keep the permission checks as they are
- [ ] `crates/protocol/src/keys.rs`: replace the hand-built Ed25519 `spki_der` with the key pair's own SubjectPublicKeyInfo. Make `ClientIdentity` hold the PKCS#8 DER and SPKI, so `to_certified_key` stops re-encoding. `ephemeral()` generates P-384
- [ ] `crates/core/src/oi/server.rs` `run` and `build_tls_config`: take the key type `keys` now returns, not `ed25519_dalek::SigningKey`
- [ ] `crates/core/src/oi/auth.rs` and `crates/protocol/src/client.rs`: no change beyond a `// spec: TRN#client-authentication` / `TRN#server-identity` citation where each verifier advertises its supported schemes, now that both kinds are required
- [ ] `crates/protocol/src/keys.rs` tests: a missing file generates P-384, an existing Ed25519 file loads with an unchanged fingerprint, a P-384 file round-trips, and a P-256 or RSA PKCS#8 file is refused
- [ ] `crates/core/src/oi/server.rs` tests: replace the `ed25519_dalek::SigningKey` fixtures with `ClientIdentity`. Cover a P-384 client against an Ed25519 server key and an Ed25519 client against a P-384 server key, so both directions of compatibility are exercised over a real handshake
- [ ] Check `crates/web/src/daemon.rs`, `crates/ctl/src/{client,main,op,subscribe}.rs` and `crates/core/src/runtime/db.rs` still build against the new `keys` API, with no behaviour change needed

## Finish

- [ ] Update `docs/plans/seedling-web-as-app.md` only where it states the OI key algorithm (its WebTransport P-256 line stays). Check `docs/threat-model.md` for any key-algorithm statement
- [ ] Run `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`, and targeted tests for `seedling-protocol` keys, `oi::server`, `oi::handler::tls`, `runtime::tls` and `runtime::canopy`
- [ ] `grep -rn "P256\|P-256\|EcdsaP256\|ed25519"` over `crates`: what remains is deliberate (WebTransport, the CSR flow's P-256 option, P-256 import acceptance, upload classification, the TPM key, Ed25519 acceptance and its tests)
- [ ] Set the PR title
