# Test cases: AppArmor profile

- [x] A host without AppArmor, or with it off, names no profile (verifies spec: LINUX)
- [x] A loaded profile is named on `podman run`, after the subcommand (verifies spec: ACTU)
- [x] A profile that is not loaded is not named, and one with a similar name does not count (verifies spec: ACTU)
- [x] State that cannot be read is undetermined, not missing (verifies spec: ACTU)
- [x] Each fault is filed and cleared as the state changes, and containers still start meanwhile (verifies spec: FLT)
- [x] The shipped profile has the name the daemon uses, and its signal and ptrace rules match the name anywhere in a stack (verifies spec: LINUX)
- [x] The shipped profile is what Podman's template derives to (`etc/ci/check-apparmor-profile.sh`)

The package's maintainer scripts have no committed test, so these are unticked. They were checked this card with a throwaway harness that runs the scripts as the workflow writes them, against a stub service manager.

- [ ] A first install enables and starts the daemon and the web interface, and leaves the Tailscale front disabled (verifies spec: DEB)
- [ ] An upgrade restarts what is running and leaves every unit's enablement as the operator set it (verifies spec: DEB)
- [ ] A removal records which units are enabled, and an install that follows enables and starts exactly those (verifies spec: DEB)
- [ ] A unit the operator had disabled before a removal stays disabled through the install that follows (verifies spec: DEB)
- [ ] A removal with every unit disabled records that, and the install that follows enables none (verifies spec: DEB)
- [ ] An upgrade after such an install finds no record left to act on (verifies spec: DEB)
