# Seal the secret key to the TPM

## Key form at start

- [x] A fresh host with a TPM seals a new key, and keeps no plain key file (verifies spec: SEC)
- [x] A fresh host without a TPM keeps a new key plain (verifies spec: SEC)
- [x] `--without-tpm` keeps the key plain beside a TPM, and never probes for one (verifies spec: SEC)
- [x] A sealed key opens again on the same TPM across restarts (verifies spec: SEC)
- [x] A plain key is sealed when a TPM is there, and the plain file is removed (verifies spec: SEC)
- [x] A sealed key is unsealed under `--without-tpm`, and then opens with no TPM at all (verifies spec: SEC)
- [x] Key files are created owner-only, are never written through a planted link, and are refused when others can read them (verifies spec: INFRA)

## Refusing to start

- [x] A sealed key on a host whose TPM is gone stops start-up, naming the file and the reason, and creates no fresh key (verifies spec: SEC)
- [x] A key sealed by another TPM stops start-up with the TPM's reason (verifies spec: SEC)
- [x] A TPM whose presence cannot be told stops start-up naming `--without-tpm` (verifies spec: SEC)
- [x] A TPM that will not seal stops start-up naming `--without-tpm`, and a plain key it could not seal is kept (verifies spec: SEC)
- [x] A missing key beside protected values stops start-up naming both key files (verifies spec: SEC)

## Interrupted changes of form

- [x] Both files holding the same key settle to the form called for (verifies spec: SEC)
- [x] Both files holding different keys, or one unreadable, stop start-up naming both, keeping both (verifies spec: SEC)
- [x] A temporary left by an interrupted write is cleared (verifies spec: SEC)

## TPM

- [x] The host has a key store only where the kernel exposes a TPM 2.0; a device or version that cannot be read leaves it undetermined (verifies spec: LINUX)
- [x] The sealed key file's format round-trips, and another format, version, a truncated or padded file is refused
- [x] A key seals and unseals against a TPM simulator, is not stored in the clear, and a tampered file is refused (ignored test, run against swtpm)
- [ ] On a real host with a TPM: a fresh start seals, a restart unseals, `--without-tpm` converts to plain and starting without it seals again

## Reporting

- [x] `/server/status` reports `secret_key` (verifies spec: STS)
- [x] The Host page shows the host's name, version, uptime, fingerprint and key form, flags an unsealed key with its reason, and shows a failed read as an error (verifies spec: UI)
