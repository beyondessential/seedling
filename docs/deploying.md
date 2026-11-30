# Deploying Seedling

Seedling ships as three binaries — the `seedling` daemon, the `seedling-web`
interface, and the `seedling-ctl` operator CLI. On Debian/Ubuntu the supported
path is the `seedling` package from the BES APT repository; the same binaries
are also published as standalone tarballs for other Linux hosts, and
`seedling-ctl` and `seedling-web` are built for macOS and Windows too.

The daemon is Linux-only: it loads the jool kernel module for NAT64, programs
nftables, drives systemd, and controls podman. `seedling-ctl` and `seedling-web`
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
supported), `nftables`, `libsystemd0`, the tpm2-tss libraries, and `bestool` (the BES deployment CLI,
which drives Tamanu through the daemon on a Seedling host — see
[Host tooling](#host-tooling-bestool)), and recommends
`btrfs-progs` (for named-volume snapshots) and `jool-dkms` + `jool-tools` (for
NAT64). Recommends are installed by default; if you run without NAT64 or on a
non-btrfs data directory you can skip them with `--no-install-recommends`. It
also suggests `tailscale`, used to front the web interface (see below); install
it separately if you want that.

### What the package installs

- Binaries: `/usr/bin/seedling`, `/usr/bin/seedling-web`, `/usr/bin/seedling-ctl`.
- Units: `seedling.service` and `seedling-web.service` (both enabled and started
  on install), plus `seedling-web-tailscale-serve.service` (shipped **disabled**;
  enable it to expose the web interface over Tailscale).
- State: `/var/lib/seedling` (data directory: database, keys, authorized keys)
  and `/var/log/seedling` (audit log, rotated by `/etc/logrotate.d/seedling`).
- Config: `/etc/seedling/web.toml` (a conffile — your edits survive upgrades).
- Host tooling credentials: `/etc/bestool/seedling.key`, pre-generated and
  authorised with the daemon (see [Host tooling](#host-tooling-bestool)).

On first install the daemon starts immediately with sensible defaults
(`--data-dir /var/lib/seedling`). Workloads keep running while the daemon is
restarted, so upgrades (`apt-get upgrade`) are non-disruptive.

### Secret key

Secret values, app seeds and certificate keys are encrypted under a secret key
kept in the data directory. Where the host has a TPM 2.0, the daemon seals the
key to it, in `/var/lib/seedling/seedling.db.key.sealed`: on a host that has
never held the key unsealed, a copy of the disk is useless on any other
machine. Without a TPM, or when started with
`--without-tpm`, the key is kept unsealed in `/var/lib/seedling/seedling.db.key`.
The daemon converts between the two at start to match, and `seedling-ctl
status` and the web interface's Host page show which form the key is in.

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
(7 days), `--gc-retain-unscheduled-instances-secs` (10 minutes) and
`--gc-retain-restart-records` (the 50 most recent restart records of each
resource instance).

### Script limits

The `--script-max-*` options bound each evaluation of an app's script, and take 0 to remove a limit (other than the call depth). `--script-max-evaluation-time` (default 10 seconds of processor time) is the one most likely to need raising, on a slow host evaluating a large definition; a breaker tripped under the old limit is reset by the new one. See [Script engine limits](../.workhorse/specs/runtime/engine-limits.md) for the full set.

## Known host issue: AppArmor denies container signals

On hosts where AppArmor mediates signals between the container stack's
profiles without matching rules (seen on Ubuntu 25.04, `apparmor
4.1.0~beta5` with `crun 1.20` and `podman 5.4`; tracked upstream as
[Launchpad #2040483](https://bugs.launchpad.net/bugs/2040483)), workloads
break in two ways:

- Signals between processes inside a container are denied, because
  `no-new-privileges` (which Seedling sets on every workload container)
  prevents the exec-time profile transition and sibling processes end up
  under mismatched confinement. PostgreSQL 18 is a prominent casualty: its
  latch wakeups are SIGURG between backends and io workers, so with the
  default `io_method = worker` every connection hangs in authentication
  until `too many clients already`. Tools that drop privileges in-process
  (`gosu`) spin forever for the same reason.
- Stop signals from the runtime are denied, so every container stop
  escalates to SIGKILL after the timeout, and stateful workloads go through
  crash recovery on each restart.

The diagnostic signature is in `dmesg`:

```
apparmor="DENIED" operation="signal" ... signal=urg peer="containers-default-..."
```

Remedies, in preference order: a distribution whose AppArmor profiles carry
the signal rules (the Launchpad fix); otherwise disable the podman profile
(`ln -s /etc/apparmor.d/podman /etc/apparmor.d/disable/ && apparmor_parser
-R /etc/apparmor.d/podman`) and set `runtime = "runc"` in a
`/etc/containers/containers.conf.d/` drop-in, which restores working signal
delivery at the cost of confining podman no further than root already is.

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
annotation=$(seedling-ctl definitions pack demos/bundle-tour definition.tar.gz)
oras push ghcr.io/<org>/bundle-tour:1.4.0 \
    --artifact-type application/vnd.bes.seedling.definition.v1 \
    ${annotation:+--annotation "$annotation"} \
    definition.tar.gz:application/vnd.bes.seedling.definition.v1.tar+gzip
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

`bestool` is a hard dependency of the package. On a Seedling host it is the
tool that operates Tamanu — `bestool tamanu start`, `stop`, `restart`,
`status`, `logs`, `psql`, `doctor` — and it detects the host by the presence of
`seedling.service`, then acts through the OI instead of through the host
service manager.

So that it works on a freshly provisioned host with no operator step, the
package bootstraps a host-wide interface identity for it, the same way it does
for the web interface:

- `/etc/bestool/seedling.key`, generated on install (and backfilled on upgrade
  if absent), mode `0600` and owned by root.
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

### Reaching Canopy through bestool

Seedling has no Canopy identity of its own. Giving it one would mean a second
enrolment and a second key to rotate on every host, so instead the connected
`bestool` offers to carry Seedling's Canopy requests: Seedling hands over a whole
HTTP request on the interface connection, `bestool` issues it under the host's
device identity, and hands the response back. Seedling uses that channel to
report its own health to Canopy as the `seedling` source, alongside whatever
`bestool` reports as its own.

Nothing happens on a host where no client offers one. Seedling never dials out —
`bestool` initiates both the connection and the offer — so a host without it, or
without a Canopy auth path, simply has the facility sitting idle: no retry loop
and no connection timeout.

An app whose definition declares a Canopy application type (see
[`app.canopy_type`](bsl-scripting.md#reporting-to-canopy-appcanopy_type)) is
reported as an application of that type, keyed by its app name, with a
`health/app` check graded from its status and its faults as detail. Several apps
may share a type; each is its own application in Canopy. Replacing an app with
one of another name makes a new Canopy application, so its DNS and TLS
permissions in Canopy are granted again, and the old one shows as unreachable
until it is archived there.

Such an app relies on Canopy, so on a host where no offer has been live for
fifteen minutes it is faulted with `canopy_offer_absent`. The fault clears as
soon as an offer is live again. Disabling Canopy access files nothing.

To see the current state, or to turn the facility off on a host that has a
`bestool` but should not appear in Canopy:

```bash
seedling-ctl canopy status
seedling-ctl canopy disable
seedling-ctl canopy enable
```

Disabling refuses new offers and revokes any live one immediately, rather than
waiting for the carrying client to reconnect. The same state and the on/off
control are on the web interface's Canopy page.

### Certificates from Canopy

A hostname declared by a TLS-terminating ingress gets its certificate from the
first of these that is available, unless an operator policy says otherwise:

1. **Canopy**, for a hostname that a public CA can issue for and that is declared
   by at least one app with a [Canopy type](bsl-scripting.md#reporting-to-canopy-appcanopy_type).
   Seedling generates and keeps the key, sends Canopy a signing request, and
   asks again on each report until the certificate comes back.
2. **ACME HTTP-01**, which the proxy carries out itself.

A hostname with no certificate yet goes to Canopy first when an offer is live and
straight to the proxy when none is. A hostname that already has a usable
certificate is left alone until the certificate reaches its renewal point (a
third of its life from the end, or the start of the CA's suggested window), so
connecting a Canopy offer, giving an app a type or binding a policy never
replaces a working certificate early.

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
certificate. If Canopy revokes a
certificate or condemns its key, Seedling stops serving it, makes a new key and
asks again, and the hostname passes to the next strategy meanwhile.

A certificate from Canopy is stored and served by Seedling like any other it
manages, so it appears in the hostname view and satisfies `rt.warm_certs`. It
does not carry the `cert_expiring_soon` fault, since renewal is Canopy's.

There is deliberately no way to relay an arbitrary request through the OI. The
relay carries what the runtime itself needs, and an interface for relaying
anything else would hand every authorised operator the full authority of the
carrying client's Canopy identity. The path is exercised end to end by the
status reports the runtime already sends, whose outcome `canopy status`
reports.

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
