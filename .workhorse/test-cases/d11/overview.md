# Test cases: AppArmor profile

- [x] A host without AppArmor, or with it off, names no profile (verifies spec: LINUX)
- [x] A loaded profile is named on `podman run`, after the subcommand (verifies spec: ACTU)
- [x] A profile that is not loaded is not named, and one with a similar name does not count (verifies spec: ACTU)
- [x] State that cannot be read is undetermined, not missing (verifies spec: ACTU)
- [x] Each fault is filed and cleared as the state changes, and containers still start meanwhile (verifies spec: FLT)
- [x] The shipped profile has the name the daemon uses, and its signal and ptrace rules match the name anywhere in a stack (verifies spec: LINUX)
- [x] The shipped profile is what Podman's template derives to (`etc/ci/check-apparmor-profile.sh`)
