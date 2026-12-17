# Move to multiple rigs, with a VM rig on the BES Linux image

The repository has one rig today: the daemon on in-memory backend stubs plus `seedling-web`, good for front-end and high-level feature work.
This card moves it to the multi-recipe layout and adds a second rig that boots the real thing: the BES `linux-images` cloud image under QEMU, with the commit built and installed in it as a `.deb`, real podman, systemd, nftables and Caddy.
The same image backs a Lima setup for macOS developers, so every non-production Seedling host a developer touches starts from the image that is deployed.

## Decisions so far

- **Drive the VM with the built-in `machine:` recipe block**, not custom QEMU scripts. It supplies overlay disks per lease, Reset, the SSH config, `rig exec` and memory accounting.
- **Pin the image release in the recipe.** "Latest" is a hand-made bump of one release, which is acceptable. There is no undated alias on the download site (every file name carries its build date), so resolving latest at build time would have needed custom scripts.
- **Build inside the guest.** The guest has the deployed glibc, libsystemd and tss2. A host build would link the host's glibc, and the Arch dev machine's is newer than Ubuntu 26.04's.
- **Install the commit as a `.deb`.** The package assembly moves out of `release.yml` into a script used by both CI and the rig, so postinst key bootstrap, units and conffiles are exercised as deployed.
- **Hosts:** Linux (KVM) and macOS (HVF), both native acceleration only, no `emulate`. Lima is the human-facing path on macOS; the rig itself runs under QEMU on either.
- **Web auth in the VM rig is password login**, with the password listed under `provides.accounts`. `seedling-web --dev-no-auth` refuses any non-loopback address, and a QEMU forward reaches the guest's NIC, not its loopback.
- **The forwarded port is the web UI's HTTP port.** The `machine` block forwards one guest port, so the WebTransport listener (UDP, used for live events) is not reachable from the host. The VM rig is for daemon and backend behaviour, driven mostly through `rig exec`; front-end work stays on the stub rig. Say so in both RIG.md bodies.

## Layout

Move the legacy `.workhorse/rig/` to `.workhorse/rigs/`:

- `rigs/app/`: today's stub-backend rig, `default: true`. `rig.json` becomes RIG.md front matter, `NOTES.md` becomes its body, and `purpose` and `description` are added. Its scripts are unchanged apart from the shared-file path.
- `rigs/vm-x86_64/` and `rigs/vm-aarch64/`: one recipe per guest architecture, because a recipe declares exactly one image download and `machine.arch` cannot swap it. Each holds a RIG.md and thin entry points that `exec` the shared scripts. `needs.host` is KVM on Linux and the Hypervisor framework on macOS for that architecture.
- `rigs/shared/`: no RIG.md, so reached through `$RIG_SHARED_DIR`. Holds `lib.sh` (moved from `rig/`) and the VM scripts.

The pin (release tag, file names, sha256 per architecture) appears in two RIG.md files and in the Lima template. A small `etc/ci` check that the three agree is cheap and keeps a bump from missing one, in the style of the existing `check-caddy-tag-unused.sh`.

The pinned release is v2026.12.10, cloud variant, qcow2:

| arch | file | sha256 |
| --- | --- | --- |
| x86_64 | `ubuntu-26.04-bes-cloud-amd64-20261210.qcow2` | `ea1808b6fe2c104e41a9e0c8cfcbbda86db8481650160350262bbed7a2381dd3` |
| aarch64 | `ubuntu-26.04-bes-cloud-arm64-20261210.qcow2` | `36da059b21e71c55d670c98e66639d2bc9dce9bc0adcea9b8cb09b042dbad436` |

Each is about 3.4 GB under `https://tools.ops.tamanu.io/linux-images/2026.12.10/`, fetched once per machine by the manager into its download store.

## What the guest is

Facts about the image that shape the recipe:

- UEFI only, root on btrfs with `@` and `@postgres` subvolumes (so the snapshotting volume store works for real), cloud-init enabled, plaintext root, grown to the disk on first boot.
- No podman, no build tools, no Rust. Packages come from Ubuntu and the BES APT repository over the guest's NAT network.
- SSH admits only the `ssh-users` group (`ubuntu` is in it), no port or agent forwarding, and ECDSA P-384, RSA 3072+ or Ed25519 keys.
- ufw allows only SSH and HTTP inbound. The rig opens the web port it forwards.
- The guest runs the CIS Level 1 baseline, including a noexec `/tmp`. Build directories must live under the home directory or `/var`, never `/tmp`.

## Recipe flow

`machine:` settings to start from: `user: ubuntu`, a disk of around 40 GB (toolchain, a Rust target directory that is deleted after the build, the podman image store and the btrfs volumes), memory around 6 GB, `forward: 7890`. These are tunable once a first build is timed.

- **build** (guest booted from the pinned image, SSH reachable):
  1. rsync `RIG_SOURCE` to the guest's home directory. The frontend bundle is built on the host with npm, as the stub rig does, and rsynced in with the source, so the guest needs no Node.
  2. Install the build packages (`build-essential`, `pkg-config`, `libsystemd-dev`, `libtss2-dev`, and what `release.yml` installs) and rustup with the repository's pinned toolchain.
  3. Build with the `dist` profile's packaging script (below), producing the commit's `.deb`.
  4. Delete the target directory so the shared build stays small. The toolchain and the `.deb` stay.
- **seed** (a disk over the build's, so once per commit):
  1. `apt install` the `.deb`, with the BES APT repository configured, so podman and the other dependencies arrive as in production.
  2. Configure the web interface for password login on a NIC-reachable address and open that port in ufw.
  3. Register and install the demo apps through `seedling-ctl` on the guest, as `fixtures.sh` does, and pre-pull the infrastructure and demo images so a lease does not wait on a registry.
- **lease**: boots a disk over the seeded one, which Reset drops. `ready` runs once SSH answers and checks `/healthz` through the forward.

The recipe's `info` (written to `RIG_INFO_FILE`) names how to run `seedling-ctl` and read the daemon log in the guest, matching what the stub rig's `info.ctl` and `info.daemonLog` give.

## Extracting the package assembly

`release.yml` builds the `.deb` inline: about 170 lines of shell for the control file, conffiles, postinst, prerm and postrm. Moving it to a script (for example `etc/ci/build-deb.sh`, taking the target triple, version and binaries directory) means CI and the rig build one artefact one way.
The release job keeps its own `cargo build`; the script only assembles. The rig builds in the guest with the repository's normal build commands and calls the script on the result.
The existing `deb` spec (DEB) describes the package, so no spec text changes. Cite it from the script where it implements a requirement.

## Sharing compiled code between builds

The ask is to expose the host's sccache so rigs benefit from each other. What can work and what cannot:

- A cache entry's key includes the compiler's identity and the paths it was given. With the repository's pinned toolchain the compiler is the same on both sides, but registry sources sit under a different `CARGO_HOME` and the workspace under a different path, so host-compiled entries should not be expected to hit in the guest.
- Guest builds of different commits all use one toolchain and fixed paths, so a cache shared between them hits well. That is the realistic target.
- The built-in `machine` block adds no shared-folder device, so the only host-to-guest channels are SSH and the guest's route to the host (the NAT gateway address). Leading option: keep a dedicated cache directory on the host and rsync it into the guest before the build and back after it, additively (entries are content-addressed), under a lock so two builds do not interleave. It needs nothing beyond what the recipe already uses and works the same on macOS.
- Alternative if the sync cost bites: a short-lived cache server on the host's loopback, started and stopped by `build`, with the guest pointing sccache at the gateway address.

Where the cache directory lives (beside the person's `SCCACHE_DIR`, taken through `env.fromPerson`, versus under the card's work directory) is unsettled, because the rig root is kept free of anything the manager did not make.

## Lima and the dev document

`docs/dev-vm.md` is rewritten around the same image:

- A Lima template that boots the pinned qcow2 for the Mac's architecture, with its sha256, replaces the Ubuntu 25.04 instructions.
- The section on simulating a packaged install goes. Installing the commit's `.deb` into the VM gives the units, `/usr/bin` binaries and bestool identity for real.
- The 25.04 container-signals workaround is checked against 26.04 before it is kept, moved, or dropped (see spikes).
- The demo-app and disk-pressure sections stay, adjusted for the btrfs root.
- The same `build-deb.sh` produces the package in the Lima VM, so a developer builds in the VM and installs the result, matching the rig.

`DEVELOP.md` says development off Linux is impractical; it should point at this path.

## Spikes to run before building (each can change the design)

1. **Does `machine` mode boot a UEFI-only image?** The BES images have no BIOS path. If the manager's QEMU invocation cannot do UEFI (OVMF or AAVMF), the pinned `machine` decision falls apart and the fallback is custom scripts, using the pflash invocation `linux-images` already tests in its own `justfile`, or a change to Workhorse. This is the first thing to prove.
2. **SSH key type.** The image refuses some key types. Confirm the key the manager generates for `RIG_SSH_CONFIG` is accepted, and that `ubuntu` stays in `ssh-users`.
3. **Memory and time.** Time a cold build in the guest and size the guest's memory against the rig memory cap. Decide whether build and serve need different memory (the block gives one figure).
4. **Lima on the hardened image.** Lima's host agent relies on SSH stream-local forwarding to its guest agent, which the image's sshd settings may refuse; its mounts and `vz` need a raw disk where `qemu` takes qcow2. Settle `vmType` and any drop-in the template needs through cloud-init.
5. **The podman signal-denial issue** in `docs/dev-vm.md` was found on Ubuntu 25.04. Check whether the 26.04 image has it. If it does, the fix belongs in the image, so file it against `linux-images` rather than working around it here.
6. **Cache transport.** Measure the rsync round trip for a realistic cache size before choosing it over a host-side server.

## Order of work

1. Spikes 1 and 2 (they decide whether the plan stands).
2. Move the stub rig to `rigs/app/` and `rigs/shared/`, with no behaviour change; confirm `rig recipes` lists it as default.
3. Extract `build-deb.sh` and switch `release.yml` to it.
4. Build the `vm-x86_64` recipe, then derive `vm-aarch64` from it.
5. Cache sync.
6. Lima template and `docs/dev-vm.md` rewrite, `DEVELOP.md` pointer.
7. The pin-agreement check in `etc/ci`.
