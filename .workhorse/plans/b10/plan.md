# Move to multiple rigs, with a VM rig on the BES Linux image

The repository had one rig: the daemon on in-memory backend stubs plus `seedling-web`, good for front-end and high-level feature work.
This card moves it to the multi-recipe layout and adds a second rig that boots the real thing: the BES `linux-images` cloud image under QEMU, with the commit built and installed in it as a `.deb`, real podman, systemd, nftables and Caddy.
The same image backs a Lima setup for macOS developers, so every non-production Seedling host a developer touches starts from the image that is deployed.

## Decisions so far

- **Drive the VM with the built-in `machine:` recipe block**, not custom QEMU scripts. It needs a Workhorse client with card Y63, which boots x86_64 guests with UEFI and adds named ports. It supplies overlay disks per lease, Reset, the SSH config, `rig exec` and memory accounting.
- **Pin the image release in the recipe.** "Latest" is a hand-made bump of one release, which is acceptable. There is no undated alias on the download site (every file name carries its build date), so resolving latest at build time would have needed custom scripts.
- **Build inside the guest.** The guest has the deployed glibc, libsystemd and tss2. A host build would link the host's glibc, and the Arch dev machine's is newer than Ubuntu 26.04's.
- **Install the commit as a `.deb`.** The package assembly moves out of `release.yml` into a script used by both CI and the rig, so postinst key bootstrap, units and conffiles are exercised as deployed.
- **Hosts:** Linux (KVM) and macOS (HVF), both native acceleration only, no `emulate`. Lima is the human-facing path on macOS; the rig itself runs under QEMU on either.
- **Web auth in the VM rig is password login**, with the password listed under `provides.accounts`. `seedling-web --dev-no-auth` refuses any non-loopback address, and a QEMU forward reaches the guest's NIC, not its loopback.
- **Three ports are forwarded.** The rig's own is the web UI's HTTP port, 7894. `events` (UDP) is the WebTransport listener, and `https` is the proxy's 443, for the demo apps. The web server advertises the port it bound, so `events` has the same number in the guest as on the host, which the guest reads from the credential the manager gives it at boot.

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

Seen on the v2026.12.10 image (Ubuntu 26.04.1, glibc 2.43):

- UEFI only, root on btrfs (so the snapshotting volume store works for real), cloud-init enabled, plaintext root, grown to the disk on first boot. Boots and finishes cloud-init in under 40 seconds.
- Podman 5.7.0, rsync and tailscale are installed. There are no build tools and no Rust. The BES APT repository is already configured.
- `podman.socket` is disabled, and installing Seedling does not enable it. The rig enables it itself.
- `tailscaled` runs logged out, so `tailscale0` exists with no usable address. The packaged unit names that interface, and the daemon refuses to start without an address on it (TRN, listen addresses). The rig overrides the unit.
- `/tmp` is `noexec`, so rustup's installer fails unless `TMPDIR` points elsewhere.
- The login umask is 027. `dpkg-deb` refuses a control directory made under it, so the package script sets its own.
- SSH admits only the `ssh-users` group (`ubuntu` is in it) and forwards nothing. The Ed25519 key the manager makes is accepted.
- ufw allows only SSH, HTTP and HTTPS inbound.

## Recipe flow

`machine:` settings: `user: ubuntu`, `forward: 7894`, 40 GB disk, 6 GB memory. An 8-CPU build peaked at 4.1 GB; a running guest with the demo apps used under 1 GB.

- **build** (guest booted from the pinned image, SSH reachable):
  1. Build the frontend bundle on the host with npm, as the stub rig does, then rsync `RIG_SOURCE` to the guest's home directory. The guest needs no Node.
  2. Install the build packages, then rustup with `TMPDIR` under the home directory.
  3. Bring in the shared cache (below), build the three binaries with the `dev` profile, and send the cache back.
  4. Assemble the `.deb` with the shared script, and delete the target directory. The directory is compressed, because deleting it does not shrink the build's disk.
- **seed** (a disk over the build's, so once per commit), in `guest-seed`, which the dev VM uses too:
  1. Enable `podman.socket`.
  2. Write unit drop-ins before installing: the daemon on `--interface lo`, and the web interface on all addresses without `--trust-tailscale-headers`. Both clear the wait for Tailscale.
  3. Open ufw to Seedling's own containers (proxy to the certificate endpoint on 7892, resolver to the DNS forwarder on 53), and set `net.ipv6.ip_nonlocal_bind`. Without them no app answers over HTTPS and containers resolve no outside name.
  4. `apt install` the `.deb`, set the web password hash, and open the forwarded ports in ufw.
  5. Install `rig-ctl` and `rig-curl`, then register and install the demo apps and wait until they answer. This also pulls their images, so a lease does not wait on a registry.
- **lease**: boots a disk over the seeded one, which Reset drops. `ready` checks `/healthz` through the forward and a demo app through the guest's proxy.

| step | time |
| --- | --- |
| build packages | 2 to 3 min |
| rustup | 20 s |
| cold build | 243 s |
| build with a full cache | 57 s |
| installing the `.deb` | 73 s |

The recipe's `info` names how to run `seedling-ctl` and read the daemon log in the guest, matching the stub rig's `info.ctl` and `info.daemonLog`.

## Extracting the package assembly

`release.yml` builds the `.deb` inline: about 170 lines of shell for the control file, conffiles, postinst, prerm and postrm. Moving it to a script (for example `etc/ci/build-deb.sh`, taking the target triple, version and binaries directory) means CI and the rig build one artefact one way.
The release job keeps its own `cargo build`; the script only assembles. The rig builds in the guest with the repository's normal build commands and calls the script on the result.
The script sets `umask 022` before it creates anything. Lifted out of the workflow as it stands, with that one addition, it built a package that installs on the image.
The existing `deb` spec (DEB) describes the package, so no spec text changes. Cite it from the script where it implements a requirement.

## Sharing compiled code between builds

- **The host's own cache is no use to the guest.** Offered to a guest build with the same rustc and the same registry path, it gave 0 hits in 1,025.
- **A cache made by a guest works.** Reused for the same commit it gave 1,025 hits in 1,025, and cut the build from 243 to 57 seconds. That is the best case: a different commit recompiles the workspace crates it changes.
- **Transport is rsync over SSH**, into the guest before the build and back after it. The cache was 560 MB and took 7 seconds to copy out and 3 to copy in, so a cache server is not worth running. Copying is additive and rsync puts each entry in place whole, so builds running at once share the directory without a lock.
- **It lives in the person's cache directory**, one per architecture, `~/.cache/seedling/rig-sccache-<arch>`, reached through `env.personHome`. Entries no build has used for 30 days are deleted.

## Lima and the dev document

`docs/dev-vm.md` is rewritten around the same image:

- A Lima template with the pinned qcow2 for each architecture and its sha256 replaces the Ubuntu 25.04 instructions.
- With Lima's defaults the image cannot be logged in to, because the account Lima creates is not in `ssh-users`. Naming the image's `ubuntu` account as the user fixes that, and so does a provisioning script that adds Lima's account to the group. Use the script: it keeps Lima's default account.
- Lima's QEMU driver also needs an sshd drop-in, named to sort before `10-bes-hardening.conf`, with `DisableForwarding no` and `AllowTcpForwarding local`. Without it the guest agent is unreachable and no ports are forwarded. With both changes Lima 2.3.1 reached `READY` on Linux, with mounts and a forwarded port working.
- On macOS the `vz` driver reaches the agent over vsock, so by its source it needs no drop-in, and the VM keeps the image's sshd settings. Not tested: this needs someone with a Mac.
- The section on simulating a packaged install goes. The commit's `.deb`, built in the VM with the shared script, gives the units, binaries and bestool identity for real. The Tailscale and Podman socket steps from the rig's seed apply here too.
- The signal-denial section stays, reworded for 26.04. It stops the stock PostgreSQL image from starting under the daemon. Running containers with `runc` is enough to avoid it; the podman AppArmor profile can stay on.
- The demo-app and disk-pressure sections stay, adjusted for the btrfs root, and `TMPDIR` is mentioned for rustup.

`DEVELOP.md` says development off Linux is impractical; it should point at this path.

## Workarounds in the seed to remove

Each makes up for a fault filed on this card as needing a card of its own:

- `podman.socket` is not enabled by the image or the package.
- The image's firewall blocks the ports Seedling's proxy and resolver need on the host.
- The daemon binds its certificate endpoint once, before its address exists.
- `workloads-tour` is left out of the VM rig's demo apps, because it holds back routes for every app.

## Still open

- **aarch64 is untested**, both the image and the recipe. It needs a Mac or an ARM Linux machine.
- **Lima on macOS is untested.**

## Checklist

- [x] Move the stub rig to `rigs/app/` and `rigs/shared/`
- [x] Extract `build-deb.sh` and switch `release.yml` to it
- [x] `vm-x86_64` recipe, with the compiler cache shared between builds
- [x] `vm-aarch64` recipe, kept the same as `vm-x86_64` by the pin check
- [x] Pin-agreement check in `etc/ci`
- [x] Named ports for live events and the demo apps
- [ ] Lease `vm-x86_64` with a stock client, and check live events in a browser
- [x] Lima template, `docs/dev-vm.md` rewrite and `DEVELOP.md` pointer
- [ ] Follow `docs/dev-vm.md` end to end on Linux
