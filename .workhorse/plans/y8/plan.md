# Y8: default to ECDSA P-384 for generated keys

Every key Seedling generates where P-256 isn't required becomes P-384: ACME and Canopy certificate keys, keys from the CSR flow by default, Canopy device keys and OI transport keys.
Canopy certificate keys are replaced when Canopy asks (`key_should_be_replaced`) or refuses a retired key (`certificate-key-retired`). In both cases the current certificate keeps serving until the new key's certificate arrives.
The WebTransport certificate, the TPM storage key and the ACME account key stay as they are.

## Notes

- **bestool-canopy 0.8.3 is in.** It generates P-384 device keys at enrolment (bestool H5), authenticates mTLS with a P-256 or P-384 device key, and brings `bes-canopy-api` 3.1.2, whose `CertificateResponse` carries `key_should_be_replaced`. Its `KeyRefusal::from_error` reads a `bestool_canopy::Error`, but Seedling classifies the relay's raw status and body, so `classify_failure` keeps its own slug match. The bump also pulls in `age` 0.13.0 through `algae-cli`, inside the 7-day publish age.
- **Canopy key replacement reuses the existing row model.** A Canopy key is a `tls_certificates` row (origin `canopy`) that goes from `csr_pending` to `active` and is renewed in place. `find_canopy_key` takes the newest such row as the hostname's key. Replacement inserts a new `csr_pending` row with a fresh key, which becomes the hostname's key. The old `active` row keeps serving until `activate_canopy_chain` supersedes it. No migration is needed.
- **The rekey runs outside `apply`'s transaction.** Generating and encrypting a key needs the cipher, which `apply` doesn't have. So `apply` records the answer and reports that a new key is wanted, and the engine then generates the key and makes one request, as `reorder` does after a revocation. A crash in between is safe: the next tick asks with the old key, Canopy answers the same way, and replacement happens again.
- **The OI key moves from `ed25519-dalek` to `rcgen`.** `rcgen::KeyPair` reads PKCS#8 for both Ed25519 and P-384, generates both, and gives the SubjectPublicKeyInfo directly. That replaces the hand-built Ed25519 SPKI, and rustls's `any_supported_type` already signs with either kind. The ring provider's verification algorithms already include `ECDSA_NISTP384_SHA384` and `ED25519`, so neither verifier needs a code change. `rcgen` is already in the tree, so this drops `ed25519-dalek` rather than adding a dependency.

## Before starting

- [x] Run `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh`, and fix anything outstanding

## Certificate keys

- [x] `crates/core/src/runtime/tls/acme.rs`: generate `KeyType::EcdsaP384` for each issuance and record that key type on the stored row (`// spec: TLS#acme-dns-01-issuance`)
- [x] `crates/core/src/runtime/tls/canopy.rs` `key_for`: generate `KeyType::EcdsaP384` and store that key type (`// spec: TCAN#keys`)
- [x] `crates/core/src/runtime/tls/keypair.rs`: update the module doc, which says both flows generate P-256. `build_csr` already signs with the key pair's own algorithm, so a P-384 CSR is signed with SHA-384 without a change
- [x] `crates/core/src/runtime/tls.rs`: update the `KeyType` doc comment, which says the runtime generates P-256 only
- [x] `crates/core/src/oi/handler/tls.rs` `csr/begin`: accept `ecdsa_p256` and `ecdsa_p384`, defaulting to `ecdsa_p384`, and refuse anything else with `requirements_invalid` (`// spec: TLSM#certificate-signing-requests`). Update the `key_type` param doc
- [x] `crates/ctl/src/tls.rs`: make the `--key-type` default `ecdsa-p384` for both CSR commands, list both accepted values in the help text, and update the request-body tests
- [x] `crates/core/src/runtime/tls/keypair.rs` tests: P-384 generation yields PEM and a pair, and a P-384 CSR carries a SHA-384 signature
- [x] `crates/core/src/oi/handler/tls/tests.rs`: `csr/begin` with no `key_type` stores an `ecdsa_p384` row, `ecdsa_p256` still works, and `ecdsa_p521`, `ed25519` and `rsa` are refused
- [x] ACME and Canopy engine tests: a new issuance key is P-384, with the `key_type` column matching. ACME has no end-to-end harness, so its key and CSR generation is split into `order_key` and tested there, and the stored `key_type` is taken from the generated key

## Canopy key replacement

- [x] Bump `bestool-canopy` in `crates/core/Cargo.toml` to 0.8.3, which carries `CertificateResponse::key_should_be_replaced`; test fixtures set it `false`, and the fake status replies carry the now-required `wal_archive`
- [x] `crates/core/src/runtime/tls/canopy.rs`: add `Answer::KeyRetired { reason }` for `(409, "certificate-key-retired")` in `classify_failure`, documented as not a refusal and not a revocation (`// spec: TCAN#answers`)
- [x] `classify_response` keeps its classification order. `calls_for_new_key(answer, key_should_be_replaced)` says whether a replacement is wanted: always for `KeyRetired`, never for `Revoked`, otherwise the flag (`// spec: TCAN#key-replacement`)
- [x] `apply` takes the rekey flag and applies the answer as before (`apply_answer`), so an issued chain is still stored, then returns `ApplyResult::Rekey { key_id, next, done }`. `next` is the ask's own position, except when the answer stored the old key's certificate and ended the cycle: then `ahead_of_the_cycle` records a row replacing the stored certificate, step 0, measured from its renewal point. `KeyRetired` records its reason as `Unavailable` does, closes no attempt and leaves the serving certificate alone
- [x] `key_for` reuses the hostname's key or calls `new_key(hostname, None)`. `new_key(hostname, Some(old))` generates and stores a new `csr_pending` row and, in the same transaction, retires `old` if it is still `csr_pending` (`store::retire_pending_canopy_key`). An `active` row is left for activation to supersede
- [x] `Engine::ask`: on `Rekey`, `rekey` makes one request with the new key, the same single-shot shape as `reorder`, and a failure is reported against `next`
- [x] Collection: the new key's order is an open order on a running cycle, which `collect_canopy` and `ChainAct::AskCanopy` already ask about on every tick; `TCAN#key-replacement` is cited there
- [x] Classification tests: a flagged usable chain is issued and wants replacement; condemned and revoked answers with the flag stay revoked and don't additionally rekey; `certificate-key-retired` is `KeyRetired` and not a refusal; the same slug from outside Canopy's error namespace is unavailable
- [x] Engine tests: a flagged answer generates a new P-384 key, requests with its CSR and keeps the old certificate serving, and the new chain supersedes the old row on the next tick. A flagged renewal is stored and the new key's order keeps the renewed certificate's clock. A retired key's certificate keeps serving with nothing failed or moved. A pending key replaced before issuance is retired. A restart between the flagged answer and the new key asks with the old key again and replaces it then. Key reuse on unflagged answers stays covered by `the_first_request_stores_a_key_and_opens_one_order`

## Canopy device key

- [x] `crates/core/src/runtime/canopy/enrolment.rs` `check_device_key`: accept a PKCS#8 key whose algorithm is `PKCS_ECDSA_P256_SHA256` or `PKCS_ECDSA_P384_SHA384`, and update the refusal message and doc comment (`// spec: CNPY#import`)
- [x] `crates/core/src/runtime/canopy/enrolment/tests.rs`: replace `an_export_whose_device_key_is_not_an_ecdsa_p256_key_is_refused` with tests that a P-384 export imports, a P-256 export imports, and P-521 and Ed25519 exports are refused
- [x] `crates/core/src/runtime/canopy/link/testing.rs` and enrolment test doubles: mint P-384 device keys, keeping one P-256 case for an existing registration
- [x] Check that `BestoolEnroller` needs no change and that a registration made by enrolment now holds a P-384 key. It needs none: it passes bestool's registration through without checking the key, and bestool-canopy 0.8.3's own enrolment tests cover P-384 minting

## OI keys

- [x] `crates/protocol/Cargo.toml`: add `rcgen` with `cargo add` (ring backend, matching the rustls provider in use) and remove `ed25519-dalek`. Remove it from `crates/core/Cargo.toml` and the workspace `Cargo.toml` once nothing uses it
- [x] `crates/protocol/src/keys.rs`: make `load_or_generate` read a PKCS#8 file holding either an Ed25519 or a P-384 key, refuse any other algorithm with `InvalidData` naming the file, and generate P-384 when the file is missing (`// spec: CLI#client-identity-key`, `// spec: TRN#server-identity`). Keep the permission checks as they are
- [x] `crates/protocol/src/keys.rs`: replace the hand-built Ed25519 `spki_der` with the key pair's own SubjectPublicKeyInfo. `IdentityKey` holds the rustls signing key and SPKI, so a bad key is refused at load and `to_certified_key` cannot fail; `ClientIdentity` wraps it. `ephemeral()` generates P-384
- [x] `crates/core/src/oi/server.rs` `run` and `build_tls_config`: take the key type `keys` now returns, not `ed25519_dalek::SigningKey`
- [x] `crates/core/src/oi/auth.rs` and `crates/protocol/src/client.rs`: no change beyond a `// spec: TRN#client-authentication` / `TRN#server-identity` citation where each verifier advertises its supported schemes, now that both kinds are required
- [x] `crates/protocol/src/keys.rs` tests: a missing file generates P-384, an existing Ed25519 file loads with an unchanged fingerprint, a P-384 file round-trips, and a P-256 or RSA PKCS#8 file is refused
- [x] `crates/core/src/oi/server.rs` tests: replace the `ed25519_dalek::SigningKey` fixtures with `ClientIdentity`. Cover a P-384 client against an Ed25519 server key and an Ed25519 client against a P-384 server key, so both directions of compatibility are exercised over a real handshake
- [x] Check `crates/web/src/daemon.rs`, `crates/ctl/src/{client,main,op,subscribe}.rs` and `crates/core/src/runtime/db.rs` still build against the new `keys` API, with no behaviour change needed

## Finish

- [x] Update `docs/plans/seedling-web-as-app.md` only where it states the OI key algorithm (its WebTransport P-256 line stays). Check `docs/threat-model.md` for any key-algorithm statement
- [x] Run `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`, and targeted tests for `seedling-protocol` keys, `oi::server`, `oi::handler::tls`, `runtime::tls` and `runtime::canopy`
- [x] `grep -rn "P256\|P-256\|EcdsaP256\|ed25519"` over `crates`: what remains is deliberate (WebTransport, the CSR flow's P-256 option, P-256 import acceptance, upload classification, the TPM key, Ed25519 acceptance and its tests)
- [x] The web console's CSR dialog sent `ecdsa_p256` and promised a P-256 key; it now leaves the key type to the runtime's default and says P-384
- [x] Set the PR title
