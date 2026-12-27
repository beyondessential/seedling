# Dev VM

How to run the daemon and real apps in a Linux VM, on macOS or on Linux. The
VM boots the BES [linux-images](https://github.com/beyondessential/linux-images)
cloud image, the one Seedling is deployed on, so it has the same Podman,
AppArmor profiles, firewall and hardening as a host.

This VM is for working in by hand. For a throwaway machine with a commit
already installed, lease the `vm-x86_64` or `vm-aarch64` rig, which boots the
same image: `workhorse-local rig lease --recipe vm-x86_64`.

## Starting the VM

[dev-vm.yaml](dev-vm.yaml) is a [Lima](https://lima-vm.io) template for it:

```bash
limactl start --name seedling docs/dev-vm.yaml
limactl shell seedling
```

The first start downloads the image, about 3.4 GB. The template also makes two
changes the image needs under Lima: it adds your account to the group allowed
to log in, and lets sshd forward what Lima's guest agent uses.

The image release is pinned there and in the two VM rig recipes under
`.workhorse/rigs/`. To move to another release, change all three;
`etc/ci/check-vm-image-pin.sh` checks that they agree.

## Building in the VM

Install the toolchain. The image mounts `/tmp` so that nothing runs from it,
and rustup's installer needs a directory it can run from:

```bash
sudo apt-get update
sudo apt-get install -y git build-essential pkg-config libsystemd-dev libtss2-dev
mkdir -p ~/tmp
curl --proto '=https' -fsSL https://sh.rustup.rs -o rustup.sh
TMPDIR=~/tmp sh rustup.sh -y --profile minimal
. ~/.cargo/env
git clone https://github.com/beyondessential/seedling.git ~/seedling
```

Your home directory is mounted in the VM read-only, so you can also clone from,
or `rsync`, a checkout on your machine. Build in the VM's own copy, on its own
disk.

The web UI bundle is the same on every architecture, so build it wherever you
have Node (`npm ci && npm run build` in `crates/web/frontend`) and copy its
`dist/` into the VM's checkout. With no use for the web UI, an empty `dist/`
is enough:

```bash
cd ~/seedling
mkdir -p crates/web/frontend/dist
SKIP_FRONTEND_BUILD=1 cargo build -p seedling -p seedling-web -p seedling-ctl -p seedling-mesh
```

### Switching between branches

Every checkout's daemon uses the same database, so one branch may start on a
database that has received another branch's migrations. A development build logs
which ones and starts anyway. If the branch then trips over a table the other
one changed, rebase it, or start with an empty database: stop the daemon and
move `seedling.db*` in its data directory aside. Its apps have to be installed again.

The mesh process has a database of its own, `mesh/mesh.db` in the data
directory, and goes on from another branch's in the same way. To start again
with an empty one, stop the mesh process, move `mesh.db*` out of `mesh/`, start
the process again and run `seedling-ctl mesh discard --yes`. It begins as a new
node, in a mesh of its own.

A migration runs once per database, so start again with an empty one after
editing one your database has already received.

## Installing the build as the package

Tooling that detects a Seedling host (e.g. `bestool tamanu <cmd>`) keys off
what the APT package installs, and the units, client keys and state
directories come from it too. So install a build as the package, assembled by
the script the release uses:

```bash
cd ~/seedling
target="$(uname -m)-unknown-linux-gnu"
TMPDIR=~/tmp etc/ci/build-deb.sh "$target" 0.0.0+dev target/debug
mv "seedling-$target-0.0.0+dev.deb" ~/seedling.deb
cd ~
bash seedling/.workhorse/rigs/shared/vm/guest-seed
```

`guest-seed` is what the VM rigs install with. It covers what a VM needs
beyond the package:

- It enables `podman.socket`, which neither the image nor the package does, and
  which the daemon drives Podman through.
- It sets `net.ipv6.ip_nonlocal_bind`. Without it, the daemon cannot listen
  for its proxy's certificate lookups until the proxy's network exists, and does
  not try again, so apps do not answer over HTTPS.
- It overrides the two units to listen without Tailscale, in
  `/etc/systemd/system/seedling*.service.d/rig.conf`. The packaged units name
  `tailscale0`, and the daemon does not start while that interface has no
  address. To use the units as packaged instead, run `sudo tailscale up`,
  delete the two files, then `sudo systemctl daemon-reload` and restart the
  services.
- It sets the web UI's password to `seedling-rig` and opens its port, 7894.
  Lima forwards it, so the web UI is at <http://127.0.0.1:7894/> on your
  machine.
- It installs `rig-ctl`, which is `seedling-ctl` pointed at the daemon and
  authorised, and `rig-curl`, which is `curl` with every hostname resolving to
  the VM.
- It installs the [demo apps](#bringing-up-a-demo-app).

The package loads the [AppArmor profile](deploying.md#apparmor) the daemon runs
containers under. A daemon run straight from a build, on a machine without the
package, needs it loaded by hand, or PostgreSQL and others hang.

Run it once for a VM. After that, install a newer build over the old one, as an
upgrade: `sudo cp ~/seedling.deb /var/cache/ && sudo apt-get install --reinstall /var/cache/seedling.deb`.

## Bringing up a demo app

The definitions under [`demos/`](../demos/) exercise Seedling on a dev VM;
none of them is a production definition. Each installs with no parameters
set, other than the one `params-tour` requires to show what a required
parameter looks like, and serves on a hostname under `.demo.internal`, which takes its
certificate from the proxy's internal CA without any TLS setup. Reach it from
inside the VM with `rig-curl`; Lima's default networking gives the VM no address
your machine can open. Where Seedling runs on a host you can reach, point the
hostname at it in your `/etc/hosts` instead.

`guest-seed` has installed several of them. For another, or on a host set up by
hand, where `seedling-ctl` with your own key stands in for `rig-ctl`:

```bash
rig-ctl apps create bundle-tour ./demos/bundle-tour/
rig-ctl apps install bundle-tour
```

`actions-and-gates` walks through gates, actions and shells:

```bash
rig-curl https://actions-and-gates.demo.internal/
```

The app stays `installing` until every gate it declares has been satisfied at
once. A gate whose run fails holds a `gate_failed` fault and is retried at a
growing delay, capped at an hour; `rig-ctl apps gate run actions-and-gates <gate>`
runs it now, and `apps show actions-and-gates` lists each gate's state. A gate
whose key moves, through `apps params set` or a new definition, runs again on
its own:

```bash
rig-ctl apps params set actions-and-gates format=3       # migrate steps the store up
rig-ctl apps params set actions-and-gates format=1       # migrate refuses, gate_failed
rig-ctl apps params set actions-and-gates greeting=Hello # render reruns, migrate does not
```

Params set through `apps params set` persist across definition updates.
Actions and shells take their params as `name=value`, and an action with a
`volume` param binds a site volume for that run alone:

```bash
rig-ctl apps action actions-and-gates note text=hi copies=3
rig-ctl volumes site create-managed scratch
rig-ctl apps action actions-and-gates export destination=scratch
rig-ctl apps shell actions-and-gates store user=root
```

If the app is wedged some other way, `apps uninstall` then `apps install`
resets the reconciler's view cleanly; clearing faults alone can leave it
oscillating (stopping and recreating a healthy container every few seconds).
Data volumes survive an uninstall, and an uninstall discards every gate's
record, so installing again runs each gate as for the first time.

## Disk pressure

Debug cargo target dirs run 6 to 12 GB each, and one per checkout fills the
VM disk quickly; a full disk surfaces as a linker error
(`No space left on device`). Keep target dirs on the VM disk (not the
mount of your home directory) but prune superseded ones, and `podman image prune` catches
multi-GB dangling images left by app installs.
