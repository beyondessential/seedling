# AppArmor profile for Seedling's containers

## Decisions

- **AppArmor on, profile not loaded:** containers start under Podman's default and `confinement_policy_missing` is filed. Not being able to tell is its own fault, `confinement_policy_undetermined`, with the same fallback.
- **Where the profile is named:** in `seedling-linux`, at the one point every `podman run` goes through (`podman_run::for_this_host`), checked at each start. Core only learns whether it is loaded, for the faults.
- **Staying in step with Podman:** `etc/ci/check-apparmor-profile.sh` derives the profile from Podman's template at a pinned release and fails on any difference. A weekly run compares it with the latest release. `--write` regenerates it.
- **Upstream's own fix** (rules for `NAME//&*`) is on Podman's `main` and in no release as of 6.2.1. It only matches a name that sorts first in the stack, which `seedling-container` does not beside `crun`.
- **Removing the package leaves the profile loaded**, as unloading it would leave running containers unconfined.
- **Containers already running keep their old profile** until they are next started by the daemon. They are not replaced for it.

## With B10

B10 moves the package's assembly from `release.yml` to `etc/ci/build-deb.sh`. Whichever lands second carries four changes across: the installed file, the conffile entry, the `postinst` load and the `apparmor` recommendation.

## Checklist

- [x] Specs: ACTU, LINUX, FLT, DEB
- [x] Profile, derivation check and workflow
- [x] Daemon names the profile and files the faults
- [x] Package installs and loads it
- [x] Docs and threat model
- [x] Checked on the BES Linux image in the VM rig

## Checked in the VM

On linux-images 2026.12.10 (Podman 5.7.0, crun 1.21, AppArmor 5.0.2), with this change's package:

- Every container, infrastructure and shell sessions included, runs under `crun//&seedling-container`. The name sorts last, which upstream's rule would not match.
- An app's `postgres:18` answers in 7 s and a managed cluster in 12 s, with no denials. The app stops in 1 s.
- With the profile unloaded, the same app hangs with `urg` and `usr1` denied, and `confinement_policy_missing` is filed. Loading the profile clears the fault, and restarting the app fixes it.
- Removing the package leaves the profile loaded, reinstalling loads it, and a profile that does not parse warns without failing the install.
- After a reboot the profile is loaded before the daemon starts, and no fault is filed.
