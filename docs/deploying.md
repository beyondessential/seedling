# Deploying Seedling

Seedling ships as three binaries — the `seedling` daemon, the `seedling-web`
interface, and the `seedling-ctl` operator CLI. On Debian/Ubuntu the supported
path is the `seedling` package from the BES APT repository; the same binaries
are also published as standalone tarballs for other Linux hosts, and
`seedling-ctl` and `seedling-web` are built for macOS and Windows too.

The daemon is Linux-only: it programs nftables, drives systemd, and controls
podman, which also runs its NAT64 translator, so it needs no kernel modules
beyond the distribution's own and works under kernel lockdown. `seedling-ctl` and `seedling-web`
have no such coupling and run anywhere.

## Install from the APT repository

Configure the repository once:

```bash
curl -fsSL https://tools.ops.tamanu.io/apt/bes-tools.gpg.key | sudo gpg --dearmor -o /etc/apt/keyrings/bes-tools.gpg
echo "deb [signed-by=/etc/apt/keyrings/bes-tools.gpg] https://tools.ops.tamanu.io/apt stable main" | sudo tee /etc/apt/sources.list.d/bes-tools.list
sudo tee /etc/apt/preferences.d/bes-tools <<EOF
Package: *
Pin: origin tools.ops.tamanu.io
Pin-Priority: 999
EOF
sudo apt-get update
sudo apt-get install seedling
```

The package depends on `podman` (5.x — podman 4 is too old and 6 is not yet
supported), `nftables`, `libsystemd0`, the tpm2-tss libraries, and
`libnss-systemd` and `systemd-userdbd`. Every container runs in a user
namespace of its own, mapped onto a block of host IDs the daemon publishes in
the host's user database under a `seedling-` name; those two packages make the
name service switch resolve them (their install adds `systemd` to the `passwd`
and `group` lines of `/etc/nsswitch.conf`), so `ps` and the journal name a
container's processes, and systemd's own allocators leave the blocks alone. It
recommends
`btrfs-progs` (for named-volume snapshots), `bestool` (the BES deployment CLI, which drives Tamanu through the
daemon on a Seedling host — see [Host tooling](#host-tooling-bestool)), and
`kopia` (for [backing up Seedling's own state](#backing-up-seedlings-own-state)
through Canopy).
Recommends are installed by default; if you run on a non-btrfs data directory
you can skip them with `--no-install-recommends`. It
also suggests `tailscale`, used to front the web interface (see below); install
it separately if you want that.

The package conflicts with `bestool-alertd`, and keeps bestool's daemon from
running beside Seedling — see [bestool's daemon](#bestools-daemon).

### What the package installs

- Binaries: `/usr/bin/seedling`, `/usr/bin/seedling-web`, `/usr/bin/seedling-ctl`
  and `/usr/bin/seedling-mesh`, which the daemon runs (see [The mesh](#the-mesh)).
- Units: `seedling.service` and `seedling-web.service` (both enabled and started
  on install), plus `seedling-web-tailscale-serve.service` (shipped **disabled**;
  enable it to expose the web interface over Tailscale).
- State: `/var/lib/seedling` (data directory: database, keys, authorized keys)
  and `/var/log/seedling` (audit log, rotated by `/etc/logrotate.d/seedling`).
- Config: `/etc/seedling/web.toml` (a conffile — your edits survive upgrades).
- Host tooling credentials: `/etc/bestool/seedling.key`, pre-generated and
  authorised with the daemon (see [Host tooling](#host-tooling-bestool)).
- A drop-in, `/usr/lib/systemd/system/bestool-alertd.service.d/seedling.conf`,
  that stops bestool's daemon starting (see [bestool's daemon](#bestools-daemon)).
- Six ufw rules, where ufw is installed (see [Host firewall](#host-firewall)).
- Licences: `/usr/share/doc/seedling/copyright`, with the licence of Seedling and
  of every third-party package in it, and the licences of the software it runs
  in its own containers.

On first install the daemon starts immediately with sensible defaults
(`--data-dir /var/lib/seedling`). Workloads keep running while the daemon is
restarted, so upgrades (`apt-get upgrade`) are non-disruptive.

### Going back to an earlier version

`apt-get install seedling=<version>` installs an earlier version. Every release
stays in the repository, and `apt-cache madison seedling` lists them.

The daemon keeps its state in a database, and some versions change that
database's structure the first time they start. An earlier version refuses to
start on a database a later one has changed. Its log
(`journalctl -u seedling`) names the change and the version that made it:

    cannot open database /var/lib/seedling/seedling.db: the database has
    received migrations that Seedling 0.28.0 does not have:
    20270103160212-cert-owners (applied by Seedling 0.29.0)

Install that version again, or a later one. Apps keep running meanwhile, and
nothing in the database is lost.

If a change fails while upgrading, the daemon undoes it and does not start. The
version you upgraded from still works on that database, so go back to it and
report the error in the log.

The mesh process keeps a database of its own, and going back does not touch it at
first: the later version's mesh process goes on running until you replace it or
the host restarts. The earlier version's then takes over, and if the later one had
changed that database, the server drops out of [its mesh](#the-mesh) with a
`mesh_state_unusable` fault until the later version is installed again.

Versions that predate this check fail to start with a less helpful error, such
as `duplicate column name`. The answer is the same.

### Host firewall

Seedling's own containers connect to the daemon on the host, so a firewall that
denies incoming traffic has to let them in. Traffic between containers and
[other servers](#using-a-service-on-another-server) is forwarded by the host, so a
firewall that denies forwarded traffic has to let that through as well. Where ufw
is installed, the package adds these rules on install and on every upgrade, whether
or not ufw is enabled:

| Rule | For | Without it |
| --- | --- | --- |
| `ufw allow in on sdl-proxy to any port 7892 proto tcp` | certificates for the proxy | apps do not answer over HTTPS unless the proxy already holds their certificate |
| `ufw allow in on sdl-resolver to any port 53` | DNS for the resolver | containers cannot resolve names outside the host |
| `ufw allow in on sdp-+ to any port 80 proto tcp` | the metadata endpoint for pods | apps cannot use the metadata endpoint |
| `ufw route allow in on sdp-+ to fd6d:6573:6800::/64` | services of other servers of the mesh | containers cannot reach a service that is linked from another server |
| `ufw route allow in on sdl-mesh out on sdp-+` | services exposed to the mesh | other servers cannot reach an app's service that this one exposes |
| `ufw allow 6374/udp` | other servers of [the mesh](#the-mesh) | other servers cannot connect to this one |

Each carries a comment beginning `Seedling:`, which `ufw status` shows. Removing
the package deletes them.

- **After `ufw reset`, or where ufw was installed after Seedling**, run
  `sudo dpkg-reconfigure seedling` to add them. It restarts the daemon, as an
  upgrade does.
- **To keep one of these paths blocked**, replace the rule with a `deny` of the
  same traffic, such as `ufw deny in on sdl-resolver to any port 53`. The package
  adds nothing where ufw has a rule for the same traffic, but adds back a rule
  that is only deleted.
- **With another firewall**, add the equivalent rules to it. A firewall that drops
  forwarded traffic needs both of the `route` rules, whichever way services are
  used, and needs to let replies back. It also needs rules that let the proxy reach
  apps, from `sdl-proxy` to `sdp-+`, which ufw needs too where its policy for routed
  traffic is to deny. All but the last are for IPv6 addresses,
  and the last is for both IPv4 and IPv6.
- **With `IPV6=no` in `/etc/default/ufw`**, ufw drops all IPv6 but loopback, and
  all but the last have no effect. Set it to `yes`.

None of these but the last opens anything to the network. Seedling's own
packet rules drop connections to them from any other interface, with or without a
firewall on the host.

The rule for the mesh does open its port to the network, on every interface,
because that is where other servers connect from. Whoever sends to it without the
mesh's stealth secret gets no answer. To keep the port closed, run
`ufw deny 6374/udp`, which the package leaves alone.

A site service that runs on the host itself needs a rule of its own, as the
package cannot know its port. For one on port 5432, that is
`ufw allow in on sdp-+ to any port 5432 proto tcp`, or `in on sdl-nat64` where
the site service's endpoint is one of the host's IPv4 addresses.

The daemon checks the first four paths from inside a container's network, three times
a minute, and the one for links only while an app uses one. When one fails three
times in a row, it files a
`runtime_endpoint_unreachable` fault that says which path it is and whether the
daemon is listening. The fault clears once the path works. Dropped packets show
as `[UFW BLOCK]` in the kernel log (`journalctl -k`).

### The mesh

Seedling servers can connect to each other directly, as a mesh. Each server
begins in a mesh of its own, and no traffic flows between two servers until an
operator joins them. The mesh runs as a process of its own, in the unit
`seedling-mesh.service`, which the daemon writes and starts.

**The port.** Servers connect to each other over UDP port 6374. The package opens
it where ufw is in use (see [Host firewall](#host-firewall)). A firewall between
two servers has to allow it too, in at least one direction. A site behind address
translation can usually reach out without any change. At a central site behind a
router or a cloud firewall, forward UDP 6374 to the server, or allow it in the
security group, so that the other sites can reach it.

**Tailscale.** The mesh does not use the server's tailnet by itself. The tailnet is
how administrators reach a server, and a mesh that ran over it would hide a mesh port
that is blocked. Two servers whose only route to each other is Tailscale therefore do
not connect, and joining two servers needs another route between them. A VPN that you
set up between two sites, such as WireGuard, is used like any other network.

- The console's Mesh page marks such a peer "not tried over Tailscale", and
  `seedling-ctl mesh nodes` lists the addresses. No fault is filed. This includes a
  peer's local address that is reached through a Tailscale subnet router.
- A peer marked "address clashes with this server's containers" has an address in one
  of this server's own container networks. Giving the peer that address would not
  reach it, so give it another.
- To have the mesh use the tailnet for one peer, give that peer its address there,
  with Add address beside the mark or
  `seedling-ctl mesh addresses <node> <address>`. The command's addresses replace any
  given for the peer before. Doing this on one of the two servers is enough, since the
  other accepts the connection. It has to be one that leaves the other's address out.
- A connection that is already open is used whichever way it leads.

**Moved servers.** To reach a server that has moved while it was out of reach, choose
Addresses beside it on the Mesh page and add its new address or a DNS name, or use the
same command. A server not heard from in 30 days can be given an address too.

**Joining two servers.** On either of the two, choose New invite on the console's
Mesh page, or run:

```bash
seedling-ctl mesh invite > ticket
```

Take the ticket to the other server and paste it into Join with a ticket there, or
run:

```bash
seedling-ctl mesh join < ticket
```

- A ticket lasts a day unless `--days` gives it longer, up to 30, and works once.
  Whoever holds it can join, so send it the way you would send a password.
- The ticket carries the addresses the server knows for itself. A server behind
  address translation does not know its public address until another server has
  connected to it, so for the first ticket give the public address or DNS name
  with `--address`.
- Where both servers are already with others, you are shown any that yours does
  not trust yet, and asked before anything changes. Agreeing has all of them trust
  each other.
- `seedling-ctl mesh invite --member` makes a ticket for a server that cannot let
  others in.

**DNS names.** A server whose public address changes would be lost to the others.
Give it a DNS name with `seedling-ctl mesh names central.example.org`, and the
others look the name up afresh each time they try it.

**Relaying.** Each server carries traffic for others of its mesh that cannot reach
each other directly, so a facility that has lost its direct route to central still
reaches it through another server that can. A server that relays cannot read what it
carries. Every server relays by default, with no limit on how fast. To see whether it
relays, how fast, and which pairs of nodes it is relaying for with how much it carried
for each over the last 24 hours, run:

```bash
seedling-ctl mesh relaying
```

- `seedling-ctl mesh relaying limit 10` holds it to 10 Mbit/s for every pair of nodes
  together. Each pair with something to send gets an even share, and what one leaves
  unused goes to the others. `seedling-ctl mesh relaying limit --clear` takes the limit
  away.
- `seedling-ctl mesh relaying off --yes` stops it, and `seedling-ctl mesh relaying on`
  starts it again. Without `--yes`, `off` lists the pairs the server is relaying for
  and changes nothing. A pair with no other path is cut off from each other when it
  stops, and the server cannot tell whether they have one.

**Removing a server.** `seedling-ctl mesh remove <node>` first shows what would
follow. The server is cut off here at once, and at each other server once its own
operator confirms. Choose `--retired` for a server that was replaced or returned,
and `--revoked` for one that was lost or stolen, since whoever has it could have
let others in.

**Replacing a server.** The new server is a node of its own, so what used the old
one's [services](#using-a-service-on-another-server) does not follow by itself. On each server that
linked to it, add an endpoint for the new server's service and remove the old one's.
On each server that exposed a service to it by name, let the new server use the
service and take the old one off the list.

**Backups and rebuilt servers.** The server's identity in the mesh is a key under
`/var/lib/seedling/mesh`, sealed to the TPM where the [secret key](#secret-key)
is. It is not in any backup. A server that is rebuilt joins again with a new
ticket, and the old one is then removed as replaced.

**Upgrades.** Upgrading the package leaves the running mesh process as it is, so
that connections stay open. The console's Infrastructure page and
`seedling-ctl infra status` show when the installed version is a newer one, and
`seedling-ctl mesh replace-process --yes` or the page's Replace control switches
to it. Connections over the mesh can drop as it does. The mesh process is also
replaced when the host restarts, and when it is too old for the daemon to direct.
Where `needrestart` is installed, the package also keeps it from restarting
`seedling-mesh.service`, through `/etc/needrestart/conf.d/seedling.conf`. It then
lists the unit among the restarts it has deferred. A security update to a library
such as libc then reaches the mesh process only once you replace it, so the
Infrastructure page and `seedling-ctl infra status` name any library that was
updated since it started.

**A server that missed a new stealth secret.** A server that was away for more
than 30 days while the secret was rotated, or that was restored from a copy made
before the rotation, cannot reach the others and is shown as unreachable. Join it
again with a ticket from another server of its mesh. It stays the same node.

**A mesh state this version cannot use.** A `mesh_state_unusable` fault means that
the server is out of its mesh, and that nothing is damaged:

- Where the fault names a later version, install that version or one after it.
- Where a change to the database failed, clear up the cause, such as a full disk.
  The mesh process tries again by itself, at least every 5 minutes. Or go back to
  the version you upgraded from.

Either way the server comes back as the same node. After installing another
version, run `seedling-ctl mesh replace-process --yes`.

Only when you can do neither, give up the server's place in the mesh. It begins
again as a new node, alone, and needs a new ticket to join the others. Run these as
root:

1. Stop the daemon as well as the mesh process, which the daemon would otherwise
   start again within seconds. Apps keep running.

       systemctl stop seedling.service seedling-mesh.service

2. Copy the whole directory, since step 4 deletes the keys that its database is no
   use without:

       cp -a /var/lib/seedling/mesh /root/mesh-copy

3. Move the database out of it, along with `mesh.db-wal` and `mesh.db-shm` where
   they are there, and start the daemon, which starts the mesh process. A clean
   stop leaves neither of those two, and `mv` says so for the ones that are not
   there:

       mkdir /root/mesh-aside
       cd /var/lib/seedling/mesh
       mv mesh.db mesh.db-wal mesh.db-shm /root/mesh-aside/
       systemctl start seedling.service

4. The Mesh page now says that `mesh.db` is missing. Discard the identity there, or
   with `seedling-ctl mesh discard --yes`.
5. Join with a ticket from another server of the mesh. The others still list the old
   node, so have an operator of one of them remove it as replaced.

The copy holds the server's keys to the mesh, so keep it as secret as they are.
Never start it on another machine, or while the new node is in use. To return to the
old node once you have a version that can use it, stop both services and put the copy
back in place of `/var/lib/seedling/mesh`. Do that only if the old node has not been
removed, and have the new one leave the mesh first.

#### Using a service on another server

Servers of a mesh can use each other's services, such as a facility's Tamanu reaching
the one at central. One server exposes a service, the other links to it, and the app
is mapped to the link as it would be to any other service outside the host. The app
does not know that the mesh is there.

On the server that has the service, choose Expose on the console's Mesh page, or run:

```bash
seedling-ctl mesh services expose tamanu-sync 80/tcp tamanu/sync --allow <node>
```

- The target is a service that an app exports, as `<app>/<service>`, or a site
  service, as `_site/<name>`. `--target-port` names its port where that is not the
  same one.
- Nobody can use the service until you say who. `--allow` names one server or device
  and can be repeated, `--allow-hosts` lets every server of the mesh in, and
  `--allow-all` lets in phones and laptops too.
- TCP traffic is compressed unless you give `--no-compression`. Traffic that is already encrypted does
  not compress, so **for Tamanu, expose its plain HTTP port and not HTTPS**. The mesh
  encrypts everything it carries.
- An app sees the mesh address of the server that connected. A service outside the
  host, reached through a site service, sees this host's own address.

On the server that uses it, create a site service, add the other server's service as an
endpoint of it, and map the app's external service to it. The console's Services page
offers the other servers, and what each lets this one use.

If you don't know which server has the service, choose Find services on the Mesh page.
It asks every server of the mesh at once and lists what each lets this one use. You can
narrow the list by name, tag and protocol. It also names each server that could not be
asked, which may have the service all the same. Phones and laptops are asked only if you
include them, since asking wakes them.

From the command line, run:

```bash
seedling-ctl mesh services find --tag tamanu
seedling-ctl mesh services offered <node>
seedling-ctl services site create central
seedling-ctl services site add-port central 80 tcp <mesh name>:80
seedling-ctl services external map <app> <external service> _site/central
```

Taking a service away from a server, or no longer exposing it, closes the connections it
has open at once. A link that the other server refuses files a
`site_service_endpoint_refused` fault here, which clears when it lets this one in. An
exposed service whose target is gone files `mesh_service_target_missing`, and comes back
by itself when the target does.

**The connection log.** Each server records the connections to the services it exposes
and to those it uses on others, with the other server, the service, when it opened and
closed, and how many bytes went each way. It never records what was sent. Connections
that were refused are in it too, with why. The firewalls between the servers cannot see
inside the mesh, so this is what to give a security team that asks what crossed it.
Read it from the console's Mesh page, which exports it as CSV, or run:

```bash
seedling-ctl mesh connections list --node <node> --from 2026-12-01T00:00:00Z
seedling-ctl mesh connections export > connections.csv
```

The host keeps the log for 90 days, in at most 1 GiB. Where `seedling-logs` is
[backed up](#backing-up-seedlings-own-state), it keeps only the last 7 days, and the
backup has the rest. Traffic goes on while the log cannot be written, with a
`mesh_connection_log_failed` fault.

A `mesh_port_blocked` fault names a server that can be reached but whose mesh port
does not answer, which is nearly always a firewall. It can also be that the other
server's mesh is stopped, that it removed this one, that it runs a version too
far from this one's, or that it no longer accepts the stealth secret this one
uses. For the last, see "A server that missed a new stealth secret" above. The
other mesh faults say what to do in their descriptions.

### Secret key

Secret values, app seeds and certificate keys are encrypted under a secret key
kept in the data directory. Where the host has a TPM 2.0, the daemon seals the
key to it, in `/var/lib/seedling/seedling.db.key.sealed`: on a host that has
never held the key unsealed, a copy of the disk is useless on any other
machine. Without a TPM, or when started with
`--without-tpm`, the key is kept unsealed in `/var/lib/seedling/seedling.db.key`.
The daemon converts between the two at start to match, and `seedling-ctl
status` and the web interface's Metrics page show which form the key is in.

The seal is not tied to boot state, so firmware, bootloader and kernel updates
never lock the key out. It guards against a copied disk, not a stolen machine.
Sealing a key that was kept unsealed only deletes the plain key file, whose
bytes can survive on the disk or in an earlier snapshot of the data directory;
to be sure a disk holds no usable copy, seal the key on a fresh host, before it
holds any secrets.

- **Moving a disk to new hardware:** start the daemon once with `--without-tpm`
  on the old machine, so the key is unsealed, then move the disk. Without that
  step the key cannot be opened on the new machine.
- **Losing the TPM** (a failed motherboard, or the TPM cleared in firmware)
  loses the key and every value protected under it. The daemon refuses to start,
  naming the sealed key file and the reason; recover the host from backups.
- **A broken TPM** stops the daemon from starting, with an error naming
  `--without-tpm`; starting with it keeps the key unsealed, provided the key is
  not already sealed.

### Garbage collection

The daemon deletes stale operational records, and removes images that nothing has
used for 30 days, once per collection interval (`--gc-interval-secs`, default
3600). Retention is set with `--gc-retain-action-log-secs` (24 hours),
`--gc-retain-cleared-faults-secs` (7 days), `--gc-retain-completed-operations-secs`
(7 days), `--gc-retain-unscheduled-instances-secs` (10 minutes),
`--gc-retain-restart-records` (the 50 most recent restart records of each
resource instance), `--gc-retain-events-secs` (90 days) and
`--gc-retain-events` (the 500,000 most recent events). Events are deleted by
whichever of the last two limits they reach first. The web interface's Events
page and `seedling-ctl events list` show the events kept; the audit log is
separate, and its rotation is unaffected.

### Metrics and volume use

Seedling samples metrics every minute into `metrics.db` in the data directory, kept for up to 450 days at decreasing resolution.
Nothing needs configuring.

Volume use (`app_volume_used_bytes` and `seedling_site_volume_used_bytes`) is sampled only where BTRFS quotas are already enabled on the filesystem holding the data directory, because Seedling never turns them on and never measures a volume by reading its files.
Enabling quotas is the operator's choice, as it changes how the whole filesystem performs.
With simple quotas (`btrfs quota enable --simple`) a volume made from a snapshot counts only what has changed since; with full quotas (`btrfs quota enable`) it counts everything it references, at a cost that grows as snapshots accumulate.
Without quotas the filesystem metrics still show a filesystem filling up, and the volumes have no series.

### Resolver restart on upgrade

Sampling the resolver adds CoreDNS's `prometheus` plugin to its configuration, so each host's resolver restarts once on the first start of a Seedling that has it.

### Script limits

The `--script-max-*` options bound each evaluation of an app's script, and take 0 to remove a limit (other than the call depth). `--script-max-evaluation-time` (default 10 seconds of processor time) is the one most likely to need raising, on a slow host evaluating a large definition; a breaker tripped under the old limit is reset by the new one. See [Script engine limits](../.workhorse/specs/runtime/engine-limits.md) for the full set.

## AppArmor

Where the host has AppArmor enabled, Seedling runs every container under a profile of its own, `seedling-container`.
It is Podman's default profile with one change: processes in a container can signal each other when `crun` has stacked a second profile onto it, which happens because Seedling sets `no-new-privileges` on every container.
Under Podman's own profile those signals are denied, and programs that rely on them hang without an error: PostgreSQL never finishes its first start.

The package installs the profile at `/etc/apparmor.d/seedling-container` and loads it, and the host loads it again at each boot.
Two faults on `_system` say containers are not running under it:

- `confinement_policy_missing`: AppArmor is on and the profile is not confining containers.
  The description says which of two things it is.
  Not loaded: load it with `sudo apparmor_parser -r /etc/apparmor.d/seedling-container`.
  Loaded in a mode that denies nothing, complain among them: put it back with `sudo aa-enforce /etc/apparmor.d/seedling-container`.
- `confinement_policy_undetermined`: the daemon could not tell; the description says why.

Containers still start while either is active.
With the profile not loaded they run under Podman's default, so what hangs there hangs.
With it loaded in a mode that denies nothing they run under it, and nothing it specifies is denied them.
A container keeps the profile it was started with: after loading the profile, or upgrading from a Seedling without it, restart what needs it with `seedling-ctl apps restart <app> <deployment>`.

Denials show in the kernel log, naming the profile:

```
apparmor="DENIED" operation="signal" ... profile="seedling-container" ...
```

An operator can instead run containers with `runc`, which does not stack a second profile: install it and set `runtime = "runc"` under `[engine]` in a drop-in in `/etc/containers/containers.conf.d/`.

## Operator access (seedling-ctl)

`seedling-ctl` authenticates to the daemon with its own key. Authorise your
operator key once:

```bash
# Print your client key fingerprint (generates the key on first run).
seedling-ctl client fingerprint

# Authorise it with the daemon (needs write access to the data directory).
echo "<your-fingerprint> your-name" | sudo tee -a /var/lib/seedling/authorized_keys
sudo systemctl restart seedling.service   # the daemon imports new entries on start
```

On first connection `seedling-ctl` captures and asks you to confirm the daemon's
fingerprint (trust-on-first-use). You can read it ahead of time from
`/var/lib/seedling/oi.fingerprint`.

The daemon's OI listens on loopback and the tailnet (the unit binds
`--interface lo,tailscale0`), so you can run `seedling-ctl` remotely against the
host's MagicDNS name — `--endpoint` accepts a hostname, not just an IP:

```bash
seedling-ctl --endpoint <node>.<tailnet>.ts.net:7891 status
```

The OI is mTLS with authorised-key gating, so exposing it on the tailnet is
safe. The unit orders after `tailscaled` and waits (briefly, best-effort) for
the tailnet address at startup, so a normal boot binds `tailscale0`
automatically; if you enable Tailscale on an already-running host, `sudo
systemctl restart seedling.service` to pick it up.

`seedling-ctl about` prints the CLI's version, where Seedling's source is, and its
licence notice, without needing a server. `about licence` prints the full licence,
`about packages` lists the third-party packages in Seedling with their licences, and
`about package <name>` prints one package's licence texts. `about infrastructure`
lists the software Seedling runs in its own containers, such as Caddy and CoreDNS,
with its versions and licences. The web interface shows the same on its About page,
and `seedling --licences` prints it all.

## App definitions

An app's definition can be pushed from where the operator is, or fetched by
the daemon from an OCI registry. Either way the daemon records where it came
from, shown by `seedling-ctl apps show` and in generation history.

```bash
seedling-ctl apps create hello-world demos/hello-world/app.seed.rhai  # a lone script, kept under its own name
seedling-ctl apps create bundle-tour demos/bundle-tour/                # a folder, pushed as a bundle
seedling-ctl apps create bundle-tour \
    https://github.com/beyondessential/seedling/tree/main/demos/bundle-tour  # downloaded by ctl
seedling-ctl apps create bundle-tour --ref ghcr.io/<org>/bundle-tour:1.4.0   # fetched by the daemon
```

A folder push leaves out `.git` and `.jj`, and anything its `.seedignore`
excludes (gitignore syntax). A GitHub URL is resolved to a commit and
downloaded by `seedling-ctl` itself (set `GITHUB_TOKEN` for private
repositories), so the host needs no GitHub access; the URL and commit are
recorded as the reported origin.

A folder can include files from elsewhere in its repository with an
`[include]` table in its `seedling.toml` (see [BSL
scripting](bsl-scripting.md#sharing-files-between-definitions)).
`seedling-ctl` copies them in when it reads the folder, from a clone or from
the same commit of a GitHub URL, and never from outside the repository. A
folder written by `apps export` already holds its included files, and pushes
again as it stands.

Replace a definition and change parameters in the same generation, so an
upgrade runs under the definition written for it. Repeat `--set name=value`
and `--unset name` to change several parameters at once; `apps plan` takes the
same changes as `--param name=value` and `--unset name`:

```bash
seedling-ctl apps plan bundle-tour --ref ghcr.io/<org>/bundle-tour:1.5.0 --param hostname=tour.demo.internal
seedling-ctl apps update bundle-tour --ref ghcr.io/<org>/bundle-tour:1.5.0 --set hostname=tour.demo.internal
```

A definition that records the release it was published for in its
`seedling.toml` (`[metadata]` `version = "2.13.0"`) can default its version
parameter to it (see [BSL scripting](bsl-scripting.md#definition-bundles)), so
`--ref` alone upgrades both, and `--set version=…` is needed only to run a
different release.

An update that fails to fetch, breaks the bundle rules, fails to evaluate, or
is rejected by a parameter validator is refused, and the app keeps running
what it had. `seedling-ctl apps export bundle-tour ./out [--generation N]` writes
any generation's bundle back out as a folder, and `seedling-ctl templates export
<name> ./out` does the same for a template.

The web console takes a definition the same ways: written in its bundle editor,
as an archive written by `seedling-ctl definitions pack`, as a GitHub folder URL,
or as a reference. The web interface downloads a GitHub folder itself, with the
same 50 MB limit on the repository archive as `seedling-ctl`, so the machine
running `seedling-web` needs GitHub access; see [GitHub
access](#github-access-for-the-console) for private repositories.

Parameters that belong together change in one generation, with or without a
new definition, and each validator sees them together:

```bash
seedling-ctl apps params set actions-and-gates format=3 greeting=Hello --unset hostname
```

Neither a parameter change nor an update runs anything by itself. A change that
moves the key of one of the app's gates leaves the gate unsatisfied, and the
daemon runs it; `apps plan` lists those gates as `gates_would_run`. To run a
gate now, whether or not it is satisfied, for example to repeat a migration
after restoring its data from a backup:

```bash
seedling-ctl apps gate run actions-and-gates migrate
```

Every value an app derives from its seed, such as a generated database
password, changes when the seed is rotated, and every workload holding one
restarts. Data already written with the old values keeps them, so change any
stored password to match. Rotation is refused while an operation runs or is
queued for the app:

```bash
seedling-ctl apps seed rotate actions-and-gates --yes
```

`apps install params-tour` takes no parameters: set them first with `apps params
set`, or in the same generation as a definition with `apps update --set`.

### Publishing a definition to a registry

A definition artefact is an OCI manifest with artifact type
`application/vnd.bes.seedling.definition.v1` and one layer of media type
`application/vnd.bes.seedling.definition.v1.tar+gzip`: a gzipped tar whose
root is the bundle root. If the bundle's `seedling.toml` declares a Seedling
version requirement, the manifest carries the same string in the annotation
`vnd.bes.seedling.versions`.

`seedling-ctl definitions pack` writes the layer from a script, a folder or a
GitHub URL, read and assembled as a push would be. It refuses a bundle the
host would refuse, writes the same bytes for the same bundle, and prints the
annotation to give the manifest, if any. With [ORAS](https://oras.land):

```bash
annotation=$(seedling-ctl definitions pack demos/bundle-tour definition.seed.tgz)
oras push ghcr.io/<org>/bundle-tour:1.4.0 \
    --artifact-type application/vnd.bes.seedling.definition.v1 \
    ${annotation:+--annotation "$annotation"} \
    definition.seed.tgz:application/vnd.bes.seedling.definition.v1.tar+gzip
```

The artefact can instead be an entry in the app image's index, beside the
platform images, with the annotation on its index descriptor too. An index
may carry several definition entries for different Seedling versions; the
daemon picks the one whose requirement it satisfies with the highest minimum
version.

Fetching goes through the registry allowlist (`seedling-ctl registries
list`) and uses the same registry credentials podman uses for image pulls,
so a registry the host can pull images from needs no further setup.
`seedling-ctl registries tags <repository>` lists what is published.

The daemon re-resolves the tag of each fetched definition every few hours.
When the tag has moved, the app gets a `definition_source_moved` fault; it
never fetches or applies the new definition on its own.

## Host tooling (bestool)

The package recommends `bestool`. On a Seedling host it is the
tool that operates Tamanu — `bestool tamanu start`, `stop`, `restart`,
`status`, `logs`, `psql`, `doctor` — and it detects the host by the presence of
`seedling.service`, then acts through the OI instead of through the host
service manager.

So that it works on a freshly provisioned host with no operator step, the
package bootstraps a host-wide interface identity for it, the same way it does
for the web interface:

- `/etc/bestool/seedling.key`, generated on install (and backfilled on upgrade
  if absent) whether or not `bestool` is installed, mode `0600` and owned by
  root.
- Its fingerprint authorised in `/var/lib/seedling/authorized_keys` under the
  label `bestool`.

Because the key is root-only, the host identity is reachable by `sudo bestool
tamanu ...` and by root-run automation and by nothing else, and grants nothing
that root does not already have: root can authorise any key it likes by writing
to the data directory.

Picking the key up is `bestool`'s side of the contract, and is not in every
release yet. A `bestool` that reads it still prefers an operator's own key where
they have one, so the daemon's record of who acted names the person; it falls
back to the host identity otherwise, re-running itself under `sudo` to reach it
rather than asking the operator to. One that does not read it uses the
operator's own key only, which has to be authorised as under
[Operator access](#operator-access-seedling-ctl).

To see the entry, or to revoke it:

```bash
seedling-ctl user list
seedling-ctl user remove <fingerprint>
```

Removing the key file alone does not revoke it — the daemon imports
`authorized_keys` into its database on start, so revoke through
`seedling-ctl user remove` (or the web interface). A `dpkg --purge seedling`
deletes the key file along with the rest of the daemon's state.

### bestool's daemon

Seedling takes on the work of bestool's host daemon (`bestool-alertd`) on its
own hosts, so the two never run together:

- The package conflicts with the standalone `bestool-alertd` package, so apt
  removes it to install Seedling.
- The `bestool` package also carries `bestool-alertd.service`. Seedling ships a
  drop-in on that unit which fails every start while Seedling is installed:
  `systemctl start bestool-alertd` exits non-zero and the journal reports the
  unmet `AssertPathExists=!/usr/bin/seedling`. Restart policies do not retry it.
- Installing Seedling stops a running `bestool-alertd`, but leaves it enabled
  or disabled as it was; removing Seedling removes the drop-in, and an enabled
  unit starts again on the next boot or `systemctl start`.

Deployment tooling that enables `bestool-alertd` on every host should skip
Seedling hosts; on one, its start task fails.

### Enrolling with Canopy

Seedling reports its health to Canopy, and obtains certificates from it, under
a registration of its own. Until the host is enrolled it makes no Canopy
requests at all.

To enrol, create the machine in Canopy and have Canopy issue an enrolment
ticket for it. Canopy gives a ticket, a long base64 string, and a passphrase
beside it. Then, on the host:

```bash
seedling-ctl canopy enrol <ticket>          # asks for the passphrase
seedling-ctl canopy enrol -P passphrase.txt < ticket.txt
seedling-ctl canopy status
```

The ticket is encrypted, so it is safe on a command line or on standard input.
The passphrase is asked for on the terminal without echo, or read from the file
`-P`/`--passphrase-path` names. `--insecure-passphrase <passphrase>` takes it as
an argument, where it ends up in shell history. Seedling generates a fresh
device key, claims the machine with the ticket, and stores the registration in
its database with the device key encrypted under the secret key
(`seedling.db.key`). A ticket can be claimed once. A refused enrolment leaves
any registration the host already holds as it was. On a host that is already
enrolled, `enrol` only reports the server identifier it would replace, and goes
ahead with `--yes`; the same holds where the host's registration cannot be read
(see `canopy_registration_unreadable` below).

Claiming a machine moves it to the new device key, so whichever host held that
machine before stops being accepted by Canopy, including a `bestool` on the
same host. Where `bestool` on the host is already enrolled and should stay so,
import its registration into Seedling instead (see
[Moving a registration](#moving-a-registration-to-another-host)).

Once enrolled, Seedling makes every Canopy request over its own connection:
over Canopy's tailnet where the host is a node on it, and otherwise to Canopy's
API address over HTTPS, presenting a client certificate for the device key that
Seedling issues and renews itself. Either way the host needs outbound access to
Canopy; nothing connects in.

Every minute, Seedling sends Canopy two status reports. The Seedling report
describes Seedling itself and the apps it runs, under the `seedling` source. The
host report describes the host, under `alertd`, the source `bestool`'s daemon
reports a host with, carrying the same checks by the same names, thresholds and
fields: `disk_free`, `inodes`, `memory`, `load`, `btrfs`, `time_sync`,
`distrusted_roots` and `tailscale_config`, along with facts such as the
hostname, uptime, operating system and addresses. Canopy grades a Seedling
host's checks by the policies already set for them. `bestool`'s daemon never
runs beside Seedling on one host.

Seedling works out the host's facts and runs its checks every minute whether or
not the host is enrolled, so they can be read before enrolling:

```bash
seedling-ctl host
```

The web interface's Metrics page shows them too, along with when the checks last
ran. A fact Seedling cannot determine is left out of the host report, and shown
as missing rather than as `no` or `0`. Only the public addresses wait for
enrolment; once enrolled, Seedling looks each one up once an hour, over HTTPS
from `ipv4.icanhazip.com`, `api4.ipify.org` or `ifconfig.me` for IPv4 and
`ipv6.icanhazip.com`, `api6.ipify.org` or `ifconfig.me` for IPv6, so a firewall
that should let the lookups through needs to allow those.

The web interface's Canopy page shows the same state: the registration, when
Canopy was last contacted, the latest status reports, and the apps reported.
Enrolling there needs the `write` safety mode on a host that is not enrolled,
and the `dangerous` mode, after a confirmation naming the registration it
replaces, on one that is enrolled or whose registration cannot be read.

An app whose definition declares a Canopy application type (see
[`app.canopy_type`](bsl-scripting.md#reporting-to-canopy-appcanopy_type)) is
reported as an application of that type, keyed by its app name, with a
`health/app` check graded from its status and its faults as detail. Several apps
may share a type; each is its own application in Canopy. Replacing an app with
one of another name makes a new Canopy application, so its DNS and TLS
permissions in Canopy are granted again, and the old one shows as unreachable
until it is archived there.

Such an app relies on Canopy, so while the host is not enrolled it carries a
`canopy_not_enrolled` fault. The fault clears as soon as the host is enrolled,
or when a registration is imported.

#### Unenrolling

```bash
seedling-ctl canopy unenrol --yes
```

Unenrolling discards the registration, device key included. Without `--yes`
nothing is sent, and the command says what unenrolling does: each app relying on
Canopy is faulted with `canopy_not_enrolled`, and no certificate is obtained or
renewed through Canopy until the host is enrolled again. Certificates Canopy
already issued keep serving, and a hostname that needs a new one passes to the
next strategy in its chain. DNS names Canopy publishes for the host stay
published, and Seedling neither refreshes nor withdraws them (see
[DNS names from Canopy](#dns-names-from-canopy)); the command names them. Seedling
does not tell Canopy, which keeps the machine and its device until it is
archived there or another host enrols as it. On the web page, unenrolling needs
the `dangerous` mode.

#### Moving a registration to another host

```bash
seedling-ctl canopy export > registration.txt   # the passphrase goes to standard error
# then, on the other host:
seedling-ctl canopy import -P passphrase.txt < registration.txt
```

Export writes the registration, encrypted under a passphrase generated for that
export alone, to standard output, and the passphrase to standard error. Carry
the two to the other host by separate channels: together they are what Canopy
authenticates the host by. Import takes its passphrase the same ways enrol
does, needs `--yes` on a host that is already enrolled or whose registration cannot
be read, and does not contact
Canopy. Like unenrolling, replacing a registration leaves the host's published
DNS names in Canopy, and the command names them. On the web page, export needs the `dangerous` mode and shows the export
and the passphrase apart, each with a copy control; the passphrase is shown only
until you leave the page.

The format is `bestool`'s, so a registration moves between `bestool` and
Seedling hosts in either direction. Exporting leaves the source host enrolled,
and both hosts are the same server to Canopy until one of them is unenrolled.
When moving a server, unenrol the old host once the new one is reporting.

#### Canopy faults

- `canopy_not_enrolled`, on each app relying on Canopy: the host is not
  enrolled. Enrol it, or import a registration.
- `canopy_unreachable`, on the host: it is enrolled, but Canopy has not answered
  a request for fifteen minutes, counted from the last answer, start-up or
  enrolment, whichever is latest. The fault says when Canopy last answered.
  Check that the host's network reaches Canopy. A short outage files nothing,
  the fault touches no app, and it survives a restart; it clears at the next
  answer.
- `canopy_report_failed`, on the host, with the subject `seedling` or `host`
  naming the report: Canopy answered that report with an error. The fault
  carries the error, and clears at the next successful report of the same kind,
  so a failing host report and a failing Seedling report are each faulted and
  cleared on their own.
- `canopy_registration_unreadable`, on the host: Seedling cannot read the stored
  registration or decrypt its device key, for instance in a database restored
  beside a different `seedling.db.key`. The fault carries the failure. Seedling
  makes no Canopy requests meanwhile, `canopy status` and the web page show the
  registration as unreadable, and `canopy export` fails. Enrolling or importing replaces the registration and unenrolling
  discards it; any of the three clears the fault.

Neither `canopy_unreachable` nor `canopy_report_failed` is counted in the
`health/faults` check Seedling reports to Canopy, since both are still active
when the report that ends them is put together. Unenrolling clears both.

### Backing up Seedling's own state

Once the host is enrolled in a Canopy group whose backup configuration is ready, Seedling backs up its own state to the group's repository, as two backup types that Canopy schedules like any other. Install `kopia`, which the package recommends but does not require, since backups only run while the host is enrolled.

- `seedling-config` is what you asked of the host: each app's definition with where it came from, its parameter values, secret ones included, its seed, its priority, scale, stopped resources, schedules and image pins; and the host's templates, site volumes, services and ingresses, TLS policies, DNS providers with their credentials, ACME settings, the certificates you supplied with their keys, the registry allowlist, the authorised and revoked keys, the crash-loop settings, and whether Canopy publishes DNS names with the addresses it publishes them at. It is backed up five minutes after the last change to it, and whenever Canopy asks.
- `seedling-logs` is the audit log and the files a rotation made of it, under `audit/`: those named like `audit.log.1`, `audit.log.2.gz` or `audit.log-20261203`. Other files in the audit log's directory are not backed up. Beside them, under `journal/`, are the journal logs of the apps, the proxy, the resolver, the daemon and the web interface, one file per source per UTC day in the journal export format. Under `connections/` is the [connection log](#using-a-service-on-another-server) of the mesh, one file per UTC day with an entry on each line as JSON. It is backed up when Canopy asks, which is on the schedule you set for it in Canopy.

The journal logs are copied out of the journal as they are written, into `/var/lib/seedling/journal-staging`, whether or not the host is enrolled, so they survive the journal's own rotation, which on many hosts keeps only a few days. Each `seedling-logs` snapshot carries what has been copied since the last one that succeeded, and once it succeeds that copy is removed from the host. While backups are not succeeding, the copy is kept for 3 days on a host that is not enrolled and 30 days on one that is. When the filesystem holding it has less than 10% free, the oldest is removed first, though never anything less than 7 days old. Removing entries no backup holds yet is logged; when disk space forced it, or the journal had already dropped entries before they were copied, a `logs_culled` fault says what was lost, until you clear it. While the journal cannot be read or the copy cannot be written, a `log_staging_failed` fault is held.

Because each snapshot holds only what is new since the last, a retention policy for `seedling-logs` in Canopy that thins out snapshots (keeping one a day, say) loses log entries. Keep every snapshot for as long as you want the logs, and read a day's logs by joining that day's file from each snapshot that has one. To read one with the usual journal tools, convert it with `systemd-journal-remote --output=day.journal day.export`, then use `journalctl --file day.journal`.

Connections older than the host keeps are read the same way: restore each snapshot from the days in question and join that day's file from each that has one. An entry is in the file for the day its connection opened, in the first snapshot after it closed, and can be in more than one, with the same `connection_id`.

Secret values and seeds are in the repository in plain form, protected by the repository's own encryption, so the host's secret key never leaves the host. Canopy decides which types a machine runs, and on what schedule, so enable each type for the machine there. The runtime's state and the Canopy registration are not backed up.

```bash
seedling-ctl backups status
seedling-ctl backups run seedling-config
```

`backups status` shows each type's latest run, the one in progress, when the pause after a failure ends, whether a configuration change is waiting for a run, and for `seedling-logs`, the oldest journal log entry not yet backed up, how much is waiting and any failure copying them. The web interface marks `seedling-logs` as so many days out of date once what is waiting is a day old. `backups run` starts a run at once whatever pause is in force, and prints its identifier. The web interface's Backups page shows the same and has a button for it.

A run Canopy cannot take, because the machine belongs to no group or its group has no backup configuration that is ready, is skipped, with Canopy's reason in the status, and the runtime tries again after a pause. A run that fails files a `backup_failed` fault on the host, with the type as its subject and the latest failure, which clears when a run of that type succeeds or the host is unenrolled. The pause after a failure starts at a minute, doubles with each consecutive failure and stops at an hour.

A run's report that Canopy cannot take just then is kept and sent once it can, oldest first. At most the 100 most recent are kept; keeping another drops the oldest, which is logged. The metrics `seedling_backup_runs_total`, `seedling_backup_last_success_age_seconds`, `seedling_backup_duration_seconds` and `seedling_backup_uploaded_bytes_total` give each type's runs by outcome, how long ago it last succeeded, how long its latest run took and what it uploaded.

Restoring is by hand until Seedling does it: connect `kopia` to the group's repository with the group's passphrase and restore the snapshot. A `seedling-config` snapshot is a directory tree: `FORMAT`, a folder for each app under `apps/` holding its `definition/`, `seed`, `params.json`, `secret-params.json`, `provenance.json` and `settings.json`, and `host/` for the rest.

### Certificates from Canopy

A hostname declared by a TLS-terminating ingress gets its certificate from the
first of these that is available, unless an operator policy says otherwise:

1. **Canopy**, for a hostname that a public CA can issue for and that is declared
   by at least one app with a [Canopy type](bsl-scripting.md#reporting-to-canopy-appcanopy_type).
   Seedling generates and keeps the key, sends Canopy a signing request, and
   asks again on each report until the certificate comes back.
2. **ACME HTTP-01**, which the proxy carries out itself.

A hostname with no certificate yet goes to Canopy first while the host is
enrolled and straight to the proxy while it is not. A hostname that already has
a usable certificate is left alone until the certificate reaches its renewal
point (a third of its life from the end, or the start of the CA's suggested
window), so enrolling, giving an app a type or binding a policy never replaces a
working certificate early.

From its renewal point a hostname moves down the chain in steps. Each strategy
gets half of the time left before the certificate expires, so on a typical
two-strategy chain Canopy has from two thirds of the way through the
certificate's life to five sixths, and HTTP-01 takes over from there. Canopy is
tried again at the next renewal point. A refusal by Canopy of the kind an
operator has to resolve in Canopy (the server lacks the TLS grant, the name is
outside the group's domains, no zone covers it) moves a hostname that already has
a certificate on at once. A hostname with none stays with Canopy and is asked
again hourly, because the operator is expected to authorise the request in
Canopy, and falling back would turn that into a race over who set the name up
first.

Seedling does not look at what Canopy says a server may do before asking. The
request is how an operator comes to know the hostname wants a certificate.

To make Canopy the only source, so that a hostname never goes to HTTP-01 or the
proxy's own CA, bind it to the Canopy-only policy. It suits a hostname Seedling
does not yet receive traffic for, where a challenge could not succeed. The
policy takes the same hostname shapes as the other policies, including
wildcards, which result in one request per matching hostname:

```bash
seedling-ctl tls policies set-canopy app.example.com
seedling-ctl tls policies clear app.example.com
seedling-ctl tls hostnames          # shows the responsible strategy and when it falls through
seedling-ctl tls certs retry app.example.com   # start a new cycle now
```

A Canopy-only hostname that no app with a Canopy type declares cannot be asked
about, and is faulted with `canopy_certificate_failed` even while a certificate
serves it. So is a hostname whose last answer from Canopy rejected the signing
request, and any hostname whose request keeps failing while it has no usable
certificate. A Canopy-only hostname keeps waiting for Canopy while the host is
not enrolled. If Canopy revokes a certificate or condemns its key, Seedling stops serving it, makes a new key and
asks again, and the hostname passes to the next strategy meanwhile.

A certificate from Canopy is stored and served by Seedling like any other it
manages, so it appears in the hostname view and satisfies `rt.warm_certs`. It
does not carry the `cert_expiring_soon` fault, since renewal is Canopy's.

There is no way to send an arbitrary request to Canopy through the OI: the
connection carries only what the runtime itself needs.

### DNS names from Canopy

Seedling can have Canopy publish the hostnames its apps declare, at addresses
you set for the host. This is separate from certificates: it only makes the
names resolve.

```bash
seedling-ctl canopy dns suggest                 # the host's public and local addresses
seedling-ctl canopy dns addresses --public      # or: addresses 203.0.113.7 2001:db8::7
seedling-ctl canopy dns enable
seedling-ctl canopy dns status
```

The names published are the hostnames of every ingress, whatever its
termination, declared by an app with a
[Canopy type](bsl-scripting.md#reporting-to-canopy-appcanopy_type) that is not
uninstalled, other than internal names (IP literals, single labels, `.local`,
`.localhost`, `.internal`). Each is registered with Canopy at all of the
addresses, IPv4 and IPv6 alike, under the app's type when the apps declaring it
share one. Publishing is off until you turn it on, and it cannot be on with no
addresses. The addresses are not checked against the host: a host behind NAT or
a port forward is reached at addresses it does not hold. `status` marks an
address as mismatched when the host has found a different public address in its
family and the address is not one of its local ones, which usually means the
site's public address changed; nothing is published differently because of it.

Requests go out on the report tick, after the certificate requests and sharing
their limit of eight requests and twenty seconds a tick, and only on a tick
whose Seedling report got through. A name is registered again when the addresses
change, daily, and hourly while Canopy says it has not yet published it. A
hostname no app declares any more is withdrawn, and turning publishing off
withdraws every name:

```bash
seedling-ctl canopy dns disable --yes   # without --yes, lists the names it would withdraw
```

Changing the addresses while publishing is on moves every published name, so it
needs `--yes` too, and `dangerous` mode on the web page. While Seedling cannot
read an app's definition, nothing is withdrawn.

When Canopy refuses a name (it is denied to this server, not declared, outside
the group's domains, or management is paused), Seedling waits an hour before
asking again. The refusal shows in `status` with Canopy's reason, and no fault
is filed: it is for an administrator in Canopy to act on. Once they have, skip
the wait:

```bash
seedling-ctl canopy dns retry app.example.com
```

`canopy_dns_failed` is filed, against each app declaring the hostname or
against `_system` while none does, when
Canopy has answered the requests about a hostname with errors other than
refusals for a day. It clears once Canopy accepts or refuses a request about
it, or when nothing is left to ask. A network that cannot reach Canopy is
`canopy_unreachable` instead.

Unenrolling, enrolling as another server or importing a registration forgets
which names were published without withdrawing them, and keeps the addresses
and the on/off setting: the names stay in Canopy under the old registration for
an administrator there to deal with. It is exercised end to
end by the status reports the runtime sends every minute, whose outcome
`canopy status` shows.

## Postgres clusters

Seedling runs PostgreSQL servers itself, as named clusters, for apps' databases.
A cluster is created by an operator and never by an app's definition.

```bash
seedling-ctl postgres clusters create main
seedling-ctl postgres clusters create reports --major 18
seedling-ctl postgres clusters list
seedling-ctl postgres clusters update main --priority normal
seedling-ctl postgres clusters update main --catalog-image
seedling-ctl postgres clusters restart main --yes
seedling-ctl postgres clusters delete main --yes
```

The base image must be an image of PostgreSQL 18 or later; Seedling runs it once when the cluster is created, or its base image changed, to read its version and the user it runs PostgreSQL as, and refuses one it cannot read.
CloudNativePG's minimal images and the official `postgres` images both work.
Its registry must be on the registry allowlist.

### The image catalog

Seedling fetches CloudNativePG's catalog of minimal PostgreSQL images, with their extension images, once a day, and keeps the last copy it fetched.
A failed fetch is retried after a minute, then two, doubling to an hour; after five in a row Seedling holds the `postgres_catalog_fetch_failed` fault until a fetch succeeds, and goes on using the copy it has.
A host that has never fetched the catalog lists only the entries an operator added, and creates no cluster without a `--base-image`.

A cluster created without `--major` takes the latest major version in the catalog, and without `--base-image` the catalog's image for its major version.
It stays on that image when the catalog moves on: `clusters list` reports the cluster as `behind`, with the catalog's later version, and `clusters update <name> --catalog-image` (or `--base-image <image>` for another image of the same major version) moves it, restarting it on the new image.

```bash
seedling-ctl postgres catalog list
seedling-ctl postgres catalog add base 18 registry.example.com/postgres:18.7
seedling-ctl postgres catalog add extension 18 registry.example.com/postgis:3.7 \
  --name postgis --library-dir system --env 'GDAL_DATA=${image_root}/share/gdal'
seedling-ctl postgres catalog remove base 18
```

An operator's entry lies over the fetched entry of the same kind, major version and name, and removing it brings the fetched one back.
An extension entry added with neither `--library-dir` nor `--env` takes those of the fetched entry it replaces.
Changing the catalog changes no running cluster.

While a cluster's image comes from a registry off the allowlist, the cluster holds a `disallowed_registry` fault, and Seedling pulls nothing from that registry for it; a cluster whose images are already on the host keeps running.

A cluster runs as a set of workloads under its key, `_postgres/<name>`, which no app can be named, so a cluster can share a name with an app.
Its faults, restarts, logs and metrics are those of its key: `seedling-ctl faults --app _postgres/main`, `seedling-ctl restarts list --app _postgres/main`, and `seedling-ctl postgres clusters logs main`.
It gets the same container hardening as an app's workloads, with no added privileges, and defaults to the `high` app priority.
It does not appear among the apps.

A cluster's data is a volume in Seedling's volume store, a BTRFS subvolume where the data directory is on BTRFS.
Its socket is in `/run/seedling/postgres/<name>`, which only Seedling and the cluster can reach: Seedling connects as the `postgres` superuser over it, and every other connection is refused.
Deleting a cluster stops it and holds its data as a held volume under its key, named `data`, to delete or restore like any other held volume.
A cluster with databases mapped to it, or [held on it](#held-databases), is a case of its own.

### Tuning

Seedling tunes each cluster itself.
It sets aside headroom for the host and its apps (4 GiB of memory and up to 4 processors, or half the memory on a host with less than 8 GiB), and splits the rest, the Postgres budget, between the clusters by their budget weights.
Each cluster's settings (`shared_buffers`, `work_mem`, the parallel workers and the rest) are computed from its part, starting from the values bestool's tuning gives a server of that size.
Its part of the memory is reserved for it against the apps' memory demands, and memory it uses beyond its part is reclaimed rather than its processes being stopped.
The shared memory its parallel queries use is limited to what its part leaves once `shared_buffers`, as computed, is taken: three quarters of the part.
A query that needs more fails with "could not resize shared memory segment"; give the cluster a larger part, with the budget or its weight, or have the query use less `work_mem` or fewer parallel workers.

```bash
seedling-ctl postgres budget get
seedling-ctl postgres budget set --memory 17179869184 --processors 6
seedling-ctl postgres budget set --memory default
seedling-ctl postgres clusters update main --budget-weight 2
seedling-ctl postgres clusters settings main --set work_mem=64MB --unset jit
```

An override replaces one computed setting, and is checked against the cluster's own PostgreSQL first, so the cluster must be running to set one; removing one works in any state.
The settings Seedling manages (the listening address and port, the socket, file paths, TLS, archiving, the extension paths, logging destination, reserved connections, WAL level and senders, and `allow_alter_system`) cannot be overridden, and `ALTER SYSTEM` is turned off, so overrides are the only way to change a cluster's settings.
A change that PostgreSQL takes only on a restart shows in `clusters list` under `awaiting_restart`, with the settings it names, until the cluster is restarted.
A change to its shared memory limit waits the same way, as `awaiting_restart.shared_memory`.
Creating or deleting a cluster changes every other cluster's part, so it can leave them awaiting a restart too.

A cluster's connection count, run as `max_connections`, is the sum of the connection maximums of the databases mapped to it, within what its part can sustain, plus connections Seedling keeps for itself and for shells; `clusters list` gives each cluster's `connections` capacity, count and minimum.
A budget weight, budget or new cluster that would leave a cluster unable to sustain its databases' connection minimums is refused, as is an override of `max_connections` below them.
Where the host itself loses memory or processors and leaves a cluster short, the cluster holds a `postgres_connections_unsustainable` fault until it is not.

## The web interface (seedling-web)

`seedling-web.service` is **enabled and started on install**. Its daemon
credentials are already bootstrapped — the package pre-generated
`/var/lib/seedling/web.key`, authorised that key in
`/var/lib/seedling/authorized_keys`, and the unit pins the daemon from
`/var/lib/seedling/oi.fingerprint`. Its HTTP listener binds loopback only and
authenticates operators via Tailscale identity headers
(`--trust-tailscale-headers`), so out of the box it runs but the HTTP interface
is not reachable until you put a front-end in front of it. Its WebTransport
listener is bound separately on the tailnet (`--wt-interface lo,tailscale0`) —
see below.

### Tailscale (default)

Expose the loopback interface over your tailnet with `tailscale serve`, which
terminates HTTPS (the secure context WebTransport needs) and injects the
`Tailscale-User-*` identity headers seedling-web trusts. A unit for this ships
**disabled**; enable it once Tailscale is up on the host:

```bash
sudo systemctl enable --now seedling-web-tailscale-serve.service
```

That runs `tailscale serve --https=7895 --bg localhost:7894`, so the interface
is reachable at `https://<node>.<tailnet>.ts.net:7895/`. It uses **7895** (in
Seedling's 789x range), not 443 — 443 is reserved for app workloads (Caddy). If
Tailscale is not installed the unit is a no-op (a
`ConditionPathExists=/usr/bin/tailscale` gate skips it rather than failing), so
it is safe to leave enabled. To stop exposing the interface,
`systemctl disable --now seedling-web-tailscale-serve.service` (which runs
`tailscale serve --https=7895 off`).

Only loopback and the local `tailscale serve` reach the HTTP port, so the trusted
identity headers cannot be spoofed by tailnet peers.

Seedling finds this link by itself. Each seedling-web connection reports the
addresses its HTTP listener binds to the daemon, and the daemon matches them
against the HTTPS handlers in `tailscale serve`'s configuration (a proxy target
of `localhost` matches a loopback listener on the same port). The result, the
console address, is reported to Canopy as `consoleUrl`, and `<console
address>/host` is the host's `metricsUrl` fact, which links Canopy to the
console's Metrics page. While seedling-web is not connected, `tailscale serve`
does not proxy to it, or Tailscale cannot be read, both are left out. A console
reached any other way, such as by password login on an address of your own, has
no link.

WebTransport (used for the live session) is HTTP/3 over QUIC and **cannot** be
carried by `tailscale serve` (a TCP HTTP proxy), so the browser connects to it
directly at `<node>.<tailnet>.ts.net:7893`. The unit binds it there with
`--wt-interface lo,tailscale0`; it is gated by a per-session token and pins the
server certificate, so exposing it on the tailnet is safe without header trust.
The unit orders after `tailscaled` and waits (briefly, best-effort) for the
tailnet address at startup, so a normal boot binds `tailscale0` automatically.
If you enable Tailscale on an already-running host, `sudo systemctl restart
seedling-web.service` to pick it up — otherwise the browser reaches the login
page but the session can't connect and falls back to the password prompt.

### Password login (alternative)

To use a password instead of Tailscale, set an Argon2id hash in
`/etc/seedling/web.toml` (generate one with the `argon2` CLI from the `argon2`
package):

```bash
printf '%s' 'your-password' | argon2 "$(head -c16 /dev/urandom | base64)" -id -e
```

Paste the resulting `$argon2id$...` string as `password_hash` under `[auth]`,
drop `--trust-tailscale-headers` with a drop-in, bind a reachable interface, and
front the HTTP port with a TLS-terminating reverse proxy (WebTransport requires a
secure context). Note the WebTransport port cannot go through that proxy either,
so bind it on the reachable interface too (`--wt-interface eth0`, or
`--wt-listen`); the browser connects to it directly on `:7893`:

```bash
sudo systemctl edit seedling-web.service
# [Service]
# ExecStart=
# ExecStart=/usr/bin/seedling-web --config /etc/seedling/web.toml \
#     --daemon-fingerprint-file /var/lib/seedling/oi.fingerprint \
#     --key-file /var/lib/seedling/web.key \
#     --interface eth0 --wt-interface eth0
```

### GitHub access for the console

To let the console read private repositories, and to avoid GitHub's lower rate
limit for unauthenticated requests, give the web interface a token in a file,
and name it in `/etc/seedling/web.toml`. The token reaches whatever
repositories it was granted, so keep the file owned by root with mode `0600`,
the user `seedling-web` runs as:

```bash
sudo install -m 0600 -o root -g root /dev/null /etc/seedling/github-token
sudoedit /etc/seedling/github-token
```

```toml
[github]
token_file = "/etc/seedling/github-token"
```

The file holds the token alone; surrounding whitespace is ignored. An
unreadable or empty token file stops `seedling-web` from starting.

## Standalone binaries (no APT)

Every release also publishes each binary as a `.tar.zst` under
`https://tools.ops.tamanu.io/`:

- `seedling`, `seedling-ctl`, `seedling-web` for Linux (x64 and arm64).
- `seedling-ctl` and `seedling-web` for macOS (Intel and Apple Silicon) and
  Windows (x64).

```
https://tools.ops.tamanu.io/<name>/<version>/<name>-<target>-<version>.tar.zst
https://tools.ops.tamanu.io/<name>/latest/<name>-<target>-<version>.tar.zst
```

where `<target>` is a Rust target triple (e.g. `x86_64-unknown-linux-gnu`,
`aarch64-apple-darwin`, `x86_64-pc-windows-msvc`). Extract with
`zstd -d < file.tar.zst | tar -x`. These carry build-provenance attestations,
verifiable with `gh attestation verify <file> -R beyondessential/seedling`.

Running the daemon from a tarball means creating the state directories, the
systemd unit, and the log rotation yourself; the package is the supported way to
run the daemon.

### Postgres databases

An app declares its Postgres databases in its definition, and an operator maps each one onto a cluster.

```bash
seedling-ctl postgres databases list
seedling-ctl postgres databases map shop orders main
seedling-ctl postgres databases map shop orders main --adopt
seedling-ctl postgres databases remap shop orders other --yes
seedling-ctl postgres databases unmap shop orders --yes
```

`databases list` gives each database its recorded names (never a password), its cluster, and whether it is ready; where it is not, `not_ready` says why.
While a database is mapped and its app is installed, Seedling creates the database and its roles on the cluster, creates the extensions the definition declares, sets each role's password, and restricts the roles to their own database and a connection limit of the declared maximum.
It does this before the app's pods start, and again whenever a definition changes, so a password or role changed by hand is put back.
A database or role that the cluster already holds under a recorded name, which Seedling did not create, is left alone and the database is not ready until you adopt it or remove the object.

`--adopt` takes over a database an operator placed on the cluster under the recorded database name, as a restored backup would be: its roles are brought in line (no superuser, no database or role creation, no memberships), its objects are given to the owner role, and each role gets its recorded password.
`remap` changes the mapping to a cluster that holds the database placed there by adoption, and `unmap` removes the mapping; each is refused while an instance of a pod that mounts the database is running.
A declared extension the cluster does not run yet stops neither: the database is mapped and stays not ready until the cluster runs it.

#### Held databases

Seedling never drops a database because its app stopped using it.
Uninstalling the app, unmapping or remapping the database, and removing the app each hold it instead: it stays on its cluster under a name of its own, such as `shop_orders_held_1`, with its data, and its roles cannot log in.
A definition that merely stops declaring a database does not hold it.

```bash
seedling-ctl postgres held list
seedling-ctl postgres databases map shop orders main --held-database-id <id>
seedling-ctl postgres held drop <id> --yes
```

`held list` says why and when each was held.
Mapping the database again without `--held-database-id` creates a new, empty one beside it.
With it, the held database comes back under the recorded names with its roles' recorded passwords; it restores only into an unmapped database of the same app and name, on the cluster that holds it, and an app removed and registered again counts as the same.
`held drop` removes the database and its roles permanently, and is refused while one of the roles owns something elsewhere on the cluster.

Holding needs the cluster running.
An unmapping, a remapping or a removal of the app is refused where it cannot hold the database.
An uninstall waits instead, with a `postgres_hold_failed` fault for the database: it tries again after a minute, then two, doubling to an hour, and at once when the cluster comes back.
Where a restart or a lost connection interrupts a hold, a restore or a drop, Seedling finishes it once the cluster accepts connections, and makes nothing under the database's recorded names before then.
It tries again after a minute, then two, doubling to an hour, and after five failures in a row holds the `postgres_held_database_stalled` fault against the cluster's key, naming the held database and the last failure, until the work finishes.
That fault is on the cluster rather than the app, so it outlasts the uninstall or removal that most often leaves work to finish: `seedling-ctl faults --app _postgres/main` shows it.

A cluster cannot be deleted while a database is mapped to it, except where it is known not to be running, with `postgres clusters delete <name> --unmap --yes`.
That is the way out for a cluster that will not run again: its data is held whole, and its databases are unmapped without being held one by one.
Held databases go with their cluster's data when it is deleted, and can no longer be restored one by one; the held volume's reason names them.

#### Extensions

A cluster runs the extension images of the host catalog that supply the extensions its databases hold or declare and that its base image does not.
Seedling works the set out when a restart is recorded, whether you restart the cluster or change its base image, so mapping a database that declares a new extension leaves it not ready and the cluster under `awaiting_restart.extensions` until you restart it.
Two extension images that set one environment variable to different values stop the cluster from starting, and the failure names the variable and both images.
