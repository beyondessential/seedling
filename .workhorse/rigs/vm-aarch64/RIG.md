---
purpose: >-
  The commit's own .deb installed in a virtual machine on the BES Linux image, the one Seedling is
  deployed on: real podman, systemd, nftables, Caddy and btrfs. For daemon, runtime, networking,
  packaging and sign-in work on an aarch64 machine; not for front-end work, which the app rig does
  sooner, and which this rig's web UI has no live events for.
description: >-
  A virtual machine on the deployed Linux image, with the commit installed from its package and demo
  apps running. Slower to build than the app rig.
deps:
  lockfiles: [crates/web/frontend/package-lock.json]
  link: [crates/web/frontend/node_modules]
needs:
  host:
    - { os: linux, arch: aarch64, commands: [qemu-system-aarch64, qemu-img, rsync, npm], paths: [/dev/kvm] }
    - { os: macos, arch: aarch64, commands: [qemu-system-aarch64, qemu-img, rsync, npm] }
  memoryMb: { deps: 1024 }
downloads:
  - name: image.qcow2
    url: https://tools.ops.tamanu.io/linux-images/2026.12.10/ubuntu-26.04-bes-cloud-arm64-20261210.qcow2
    sha256: 36da059b21e71c55d670c98e66639d2bc9dce9bc0adcea9b8cb09b042dbad436
  - name: sccache.tar.gz
    url: https://github.com/mozilla/sccache/releases/download/v0.21.0/sccache-v0.21.0-aarch64-unknown-linux-musl.tar.gz
    sha256: 3665b29aa28a6bf40eb13cbc559a0597822d3cf6c868015de1dacd8372266918
machine:
  image: image.qcow2
  arch: aarch64
  user: ubuntu
  cpus: 8
  memoryMb: 6144
  diskGb: 40
  forward: 7894
serve:
  ready: { timeoutSeconds: 300 }
env:
  personHome: true
provides:
  baseUrl: http://127.0.0.1:{port}
  accounts:
    - name: operator
      how: sign in to the web UI with the password seedling-rig
  fixtures:
    - "the daemon and web interface installed from the commit's package, as systemd services"
    - "demo apps registered, installed and running: hello-world, http-tour, actions-and-gates, paired-provider, paired-consumer"
    - params-tour registered and not installed, missing its required parameter
    - "in the guest, rig-ctl: seedling-ctl pointed at the daemon and authorised; and rig-curl: curl for an app's hostname"
---

# VM rig on the BES Linux image

A lease is a virtual machine booted from the pinned `linux-images` cloud image, with the commit built in it, packaged by the script the release uses, and installed with `apt`.

Drive it with `rig exec`, which runs a command in the guest as `ubuntu`, who has `sudo`:

- `workhorse-local rig exec <lease> -- rig-ctl apps show hello-world` runs the CLI.
- `workhorse-local rig exec <lease> -- sudo journalctl -u seedling -n 100` reads the daemon's log. `seedling-web` is the web interface's unit.
- `workhorse-local rig exec <lease> -- sudo podman ps` lists what the daemon runs. Podman, systemd and nftables in the guest are the lease's own, so change them freely: `rig reset` puts the machine back as it was seeded.
- `workhorse-local rig exec <lease> -- rig-curl https://hello-world.demo.internal/` reaches a demo app through the proxy, as an outside client would.

The rig's port reaches the web UI's HTTP port and nothing else in the guest, because a machine rig forwards one TCP port. Live events use a UDP port, so the web UI here does not update by itself, and the demo apps cannot be opened in a browser on the host.

What the seed changes beyond installing the package, all in `rigs/shared/vm/guest-seed`:

- The guest is not logged in to Tailscale, so the daemon listens on loopback alone, and the web UI signs in by password and listens on every address of the guest.
- `podman.socket` is enabled, the firewall lets Seedling's proxy and resolver containers reach the daemon, and `net.ipv6.ip_nonlocal_bind` is on. Each makes up for something the image, the package or the daemon does not do, so a problem in one of those areas may be hidden here.

The binaries are a debug build, so timings say nothing about a release.

Two faults of the system under test show here:

- AppArmor denies signals between processes in the containers the daemon starts, which hangs PostgreSQL among others. `docs/dev-vm.md` has the remedy.
- `workloads-tour` is left out of the demo apps, because installing it takes every other app offline.

A build takes several minutes. The compiler cache is kept between builds in `~/.cache/seedling/`, and the image (about 3.4 GB) is downloaded once per machine.

The image boots only by UEFI. If a build stops waiting for SSH and the machine's console log is empty, the installed Workhorse client starts QEMU without UEFI firmware, and needs updating.

The image release is pinned here, in the other architecture's recipe and in `docs/dev-vm.yaml`. `etc/ci/check-vm-image-pin.sh` checks that they agree.
