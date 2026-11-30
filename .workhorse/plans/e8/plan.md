# Enrol Seedling with Canopy

## Tech notes

- **Enrolment handshake comes from `bestool-canopy`.** Today it lives in bestool's CLI (`canopy register`): ticket decryption, `register/begin`, transcript signing, `register/complete`. It moves into `bestool-canopy` first, as a bestool change, and Seedling depends on that release. This card assumes that change and does not make it.
- **Registration store.** Seedling holds `bestool-canopy`'s `Registration` fields in its database, the device key encrypted under the secret key. Export and import use the crate's `encrypt_with_passphrase`, `decrypt_with_passphrase` and `generate_passphrase`, so the format matches bestool's.
- **Transport.** `bestool-canopy`'s transport, built from the stored registration, replaces the relay transport under the same typed client; reporting and Canopy certificates change transport and little else. Device certificate renewal runs on the transport's own schedule.
- **CLI passphrases.** `canopy enrol` and `canopy import` flatten algae's `PassphraseArgs` (`-P`/`--passphrase-path`, `--insecure-passphrase`, prompt otherwise).
- **Removal.** The relay, offers, the Canopy access setting, the `canopy` server-initiated stream kind, `CanopyOffered`/`CanopyWithdrawn`, `canopy_disabled` and `canopy_offer_absent` go, with a new migration dropping their tables. Code citing RLY and the removed CNR, WIRE, CLI and UI sections is rewritten with it.
- **Docs.** Rewrite the Canopy section of `docs/deploying.md` around enrolment, and delete `docs/plans/canopy-relay.md`.
- **Enrolment exchange timing.** Deregistration cancels in-flight Canopy requests outright, so the transport needs a cancellation handle per registration rather than letting requests drain.
