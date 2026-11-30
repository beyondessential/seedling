# Seal the secret key to the TPM

Where the host has a TPM and the daemon was not started with `--without-tpm`, the secret key lives sealed in `seedling.db.key.sealed`; otherwise it stays plain in `seedling.db.key`, with the runtime converting between the two at start (SEC#secret-key, SEC#sealing, SEC#changing-form, LINUX#secret-key-sealing). `/server/status` reports the form as `secret_key` (STS#server-status), and the console shows it on a Host page (UI#operator-capabilities).

## Tech notes

- **TPM library: `tss-esapi` 7.7.0**, as bliti uses for its Endorsement Key board ID. It links the tpm2-tss C library (`libtss2-dev` to build, the esys and tctildr runtime libraries on the host). The daemon is built natively on x86_64 and aarch64 Ubuntu runners, so linking C is no cross-compiling burden; ctl and web never link it, since only `seedling-linux` depends on it.
- **Device:** `/dev/tpmrm0` (the kernel resource manager), falling back to `/dev/tpm0`, as bliti does.
- **Split:** core gets a platform-neutral `KeyStore` trait (seal bytes, unseal bytes) and owns every decision: which form is called for, conversion, the both-files case, errors. `seedling-linux` implements it over the TPM. Core tests drive the decisions with an in-memory fake store.
- **Probe result is three-way:** present (with a store), absent, or undetermined with the reason. Undetermined never collapses into absent (failure-modes rule), and it is only asked for when the daemon runs without `--without-tpm`.
- **Seal:** a keyed-hash sealed-data object holding the 32-byte key, created under a primary storage key derived from the owner (storage) hierarchy with a fixed template, empty auth, no policy, so no PCRs. The primary is re-derived on every start rather than persisted at a handle, so nothing outside the file needs to survive. The object carries `noDA` so unsealing never feeds dictionary-attack lockout.
- **Sealed file format:** a short versioned envelope (magic, format version, then the marshalled public and private areas). The version lets the template change later without guessing at old files.
- **Writes:** reuse `write_new_private_file` for the new form (0600, `create_new`), fsync the file and the data directory, then remove the old file. A crash between the two leaves both files, which the both-files rule settles on the next start.
- **Console placement:** a Host page (`/host`), reached by its own icon link in the app bar like the other areas, showing the server status as a key/value table: name, version, uptime, OI fingerprint and secret key. Sealed reads as plain text; unsealed shows an outlined warning `unsealed` chip with the reason. See the Host mockups.
- **Test launchers:** `--stub-backends` keeps its meaning; the e2e fixture and the DAST stack pass `--without-tpm`, so a developer's own TPM is never touched by a test daemon.

## Checklist

### Core: key store and key file logic

- [ ] Add `KeyStore` trait and `KeyStoreProbe` (present / absent / undetermined) in `crates/core/src/runtime/secrets.rs`, or a `secrets/key_store.rs` submodule if the file grows past comfort
- [ ] Rework `Cipher::load_or_create` to take the data directory, the probe result and whether sealing is opted out, and to: work out the called-for form; read whichever files exist; settle the both-files case (same key: remove the other; different or unreadable: error naming both); convert the form, new before old; create a fresh key in the called-for form only when neither file exists and nothing is protected
- [ ] Return the form the key ended up in (`Sealed` / `Unsealed` / `OptedOut`) alongside the cipher, for the status member
- [ ] New `Error` variants, each naming its file(s): key store undetermined (naming `--without-tpm` via a platform-supplied opt-out name), seal failed (naming the opt-out), unseal failed with the reason, both files disagree or one is unreadable; extend `MissingKey` to name both files
- [ ] Keep the permission check on whichever key file is read, sealed included (INFRA#file-permissions)
- [ ] `// spec:` citations at each decision: SEC#secret-key, SEC#sealing, SEC#changing-form
- [ ] Unit tests with a fake store: fresh host with and without a store; opted out with a store; plain key sealed at start and the plain file gone; sealed key unsealed under the opt-out; sealed key with the store now absent fails naming the file; unseal refused; undetermined probe fails naming the opt-out, and is never consulted under the opt-out; seal failure names the opt-out; both files with the same key, with different keys, with one unreadable; a crash between writing the new form and removing the old (simulate by leaving both) recovers on the next start

### Linux: TPM key store

- [ ] `cargo add tss-esapi@7.7.0 -p seedling-linux`
- [ ] `crates/linux/src/tpm.rs`: probe (`/dev/tpmrm0`, then `/dev/tpm0`; a TPM whose sysfs `tpm_version_major` is not 2 counts as absent; any error other than not-found is undetermined), and the `KeyStore` impl doing seal and unseal as the tech notes describe, cited `LINUX#secret-key-sealing`
- [ ] Envelope encode/decode with a round-trip unit test and a test that a wrong magic or version is refused
- [ ] An `#[ignore]`d integration test that seals and unseals against a TPM simulator (swtpm) through a TCTI given on the command line of the test run, plus a note in `docs/` on how to run it

### Daemon wiring

- [ ] `--without-tpm` flag in `crates/daemon/src/main.rs`, documented like `--without-btrfs`
- [ ] Probe the TPM (skipped under the flag), pass the result to `Cipher::load_or_create`, and log at start which form the key is in
- [ ] Store the form in `OiState` (`crates/core/src/oi/state.rs`) and the test support state
- [ ] Pass `--without-tpm` in `crates/web/frontend/e2e/fixture.ts` and `etc/ci/dast-stack.sh`

### Status

- [ ] Add `secret_key` to `get_status` in `crates/core/src/oi/handler/status.rs`, cited STS#server-status, and extend its test
- [ ] `seedling-ctl status` prints the response as JSON, so it shows the member with no change; confirm in its test or snapshot if one exists
- [ ] Console (UI#operator-capabilities): `crates/web/frontend/src/routes/Host.tsx` reading `/server/status` into a key/value table (Name, Version, Up, OI fingerprint, Secret key), with a refresh button, at the 900px container width; the secret key row reads "Sealed to the TPM", or an outlined warning `unsealed` chip with "The host has no TPM" or "Started with `--without-tpm`"
- [ ] Register the `/host` route in `App.tsx`, and add a `Dns` icon link with the tooltip "Host" to `Navbar.tsx` after the restart history link
- [ ] `Host.test.tsx`: a fixture per key form checking the row's text and chip, a failed read shown as an error rather than an empty table, and `—` for a value the status leaves `null`

### Build and packaging

- [ ] Add `libtss2-dev` to the apt installs in `rust.yml`, `coverage.yml`, `dast.yml`, `frontend.yml`, `caddy-config.yml` and `release.yml`
- [ ] Add the tpm2-tss runtime libraries to the deb's `Depends` in `release.yml`, with package names checked against Ubuntu 24.04 (`apt-cache show`) rather than assumed

### Docs

- [ ] `docs/threat-model.md`: rewrite N5 (physical access) for sealing, including that it guards a copied disk and not a stolen host, and update the encryption-at-rest mentions
- [ ] `docs/deploying.md`: the state listing names both key files; `--without-tpm`; moving a sealed host's disk to new hardware (start once with `--without-tpm` on the old machine); that losing or clearing the TPM loses the key and recovery is from backups

### Finish

- [ ] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`
- [ ] Manual check on a host with a TPM: fresh start seals; restart unseals; `--without-tpm` converts to plain and back again without it; `status` shows each form
