---
id: DEB
---

# Debian package

Applies to the `seedling` package that installs Seedling on a Debian or Ubuntu [host](../overview.md#host): what it installs, what it does as it is installed, upgraded, removed and purged, how it opens the host's firewall to Seedling's own containers, and how it keeps bestool's daemon off the host.

## Borrowed terms

| term | meaning |
| --- | --- |
| Debian package | A software package in the format the Debian package manager installs, [Debian Policy Manual](https://www.debian.org/doc/debian-policy/). |
| conffile | A configuration file of a package whose local edits the package manager keeps across upgrades, [Debian Policy Manual, section 10.7](https://www.debian.org/doc/debian-policy/ch-files.html#configuration-files). |
| purge | Removing a package together with its configuration files, [dpkg(1)](https://manpages.debian.org/dpkg.1). |
| drop-in | A file that adds settings to a unit without replacing its unit file, [systemd.unit(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html). |
| AppArmor | A Linux security module that confines a program by a named profile, [AppArmor](https://apparmor.net/). |
| bestool | BES's deployment and host tooling, packaged as `bestool`, whose host daemon runs as the unit `bestool-alertd.service` and is also packaged on its own as `bestool-alertd`, [bestool](https://github.com/beyondessential/bestool). |
| ufw | A front end for the Linux packet filter, which keeps an ordered list of rules and applies them while it is enabled, [ufw(8)](https://manpages.ubuntu.com/manpages/noble/en/man8/ufw.8.html). |

## Publication

Each Seedling release MUST be built as a Debian package named `seedling` for the `amd64` and `arm64` architectures.
Each release MUST publish the package to the BES APT repository at `https://tools.ops.tamanu.io/apt`.

## Package relations

The package MUST depend on what the daemon needs on every host, and MUST only recommend what it needs for an optional facility, such as the [snapshotting volume store](linux.md#volume-storage) or the [backups](../runtime/backups.md) of its own state.
The package MUST recommend `apparmor`, which loads the [container confinement](#container-confinement) profile.
The package MUST recommend `bestool`, and MUST conflict with `bestool-alertd`.

> [!NOTE]
> bestool's CLI belongs on a Seedling host, so it is installed by default, but nothing in Seedling needs it.

## Contents

The package MUST install the daemon, the [web interface](../web/serving.md) and the [CLI](../interface/client.md) as `/usr/bin/seedling`, `/usr/bin/seedling-web` and `/usr/bin/seedling-ctl`.

The package MUST install these units:

| unit | runs | state after first install |
| --- | --- | --- |
| `seedling.service` | the daemon, with its data directory at `/var/lib/seedling` and its [audit log](../runtime/audit-log.md) at `/var/log/seedling/audit.log` | enabled and started |
| `seedling-web.service` | the web interface, configured from `/etc/seedling/web.toml` | enabled and started |
| `seedling-web-tailscale-serve.service` | a Tailscale front for the web interface, which supplies the [Tailscale identity](../web/serving.md#tailscale-identity) the web interface trusts | disabled |

`seedling.service` and `seedling-web.service` MUST attach the daemon's and the web interface's [journal fields](../runtime/actuation.md#container-logs) to every entry their processes write to the journal.

The package MUST create `/var/lib/seedling` and `/var/log/seedling`, owned by root and closed to other users.
The package MUST install `/etc/seedling/web.toml`, holding the web interface's [configuration](../web/serving.md#configuration) with every setting at its default, and a log rotation policy for the audit log, both as conffiles.

The package MUST install a [copyright file](https://www.debian.org/doc/debian-policy/ch-docs.html#copyright-information) at `/usr/share/doc/seedling/copyright`, holding the [licence notice](../licensing.md#licence-notice), the address of Seedling's [source](../licensing.md#seedlings-licence), the [infrastructure software](../licensing.md#infrastructure-software-credits), and every entry of the [package listing](../licensing.md#package-listing) with its texts.
For the full text of Seedling's licence, the copyright file MUST refer to the host's copy at `/usr/share/common-licenses/GPL-3`.

## Web interface bootstrap

On install and on every upgrade, the package MUST ensure the web interface has a client key at `/var/lib/seedling/web.key`, generating one if it is absent and leaving an existing one alone.
The package MUST add the key's fingerprint to the daemon's [bootstrap file of authorised keys](../interface/transport.md#client-authentication) with the label `seedling-web`, unless the file already holds it.
`seedling-web.service` MUST use that key, and MUST pin the daemon by the [fingerprint file](../interface/transport.md#server-identity) the daemon publishes in its data directory.

> [!NOTE]
> Each side learns the other from a file in the data directory, so the web interface reaches the daemon on a new host with no operator step.

## Container confinement

The package MUST install the [AppArmor profile](linux.md#container-confinement) the daemon runs containers under at `/etc/apparmor.d/seedling-container`, as a conffile.
On install and on every upgrade, where AppArmor is enabled, the package MUST load the profile, replacing one already loaded, before it starts or restarts the daemon.
The package MUST NOT take the absence of AppArmor's own tooling for a host that enforces no AppArmor policy.
A failure to load the profile MUST NOT fail the install, and the package MUST warn of it.
On removal, the package MUST leave a loaded profile loaded.

> [!NOTE]
> The host loads the profiles in that directory as it boots, before the daemon starts.
> The `apparmor` package is only recommended, so its tools are absent from some hosts whose kernel enforces AppArmor all the same.
> Unloading a profile leaves the processes under it unconfined, and containers can outlive the package.

## bestool identity

On install and on every upgrade, the package MUST ensure there is a client key at `/etc/bestool/seedling.key`, generating one if it is absent and leaving an existing one alone, whether or not bestool is installed.
The package MUST add that key's fingerprint to the bootstrap file of authorised keys with the label `bestool`, unless the file already holds it.

> [!NOTE]
> bestool on a Seedling host reaches the daemon with this key, so `sudo bestool` works on a new host with no operator step.
> The key is readable by root alone, and root can already authorise any key it likes by writing to the data directory, so the key grants nothing root lacks.

A failure to generate either client key or to authorise it MUST NOT fail the install.

## Host firewall

Where ufw is installed, the package MUST ensure on install and on every upgrade that ufw has a rule allowing incoming traffic to the port and protocols of each [runtime endpoint](../runtime/infrastructure.md#runtime-endpoints), on these interfaces:

| endpoint | arriving on |
| --- | --- |
| certificate endpoint | `sdl-proxy` |
| DNS relay | `sdl-resolver` |
| metadata endpoint | every interface whose name begins `sdp-` |

The package MUST likewise ensure that ufw has a rule allowing the host to forward each of these, where `sdp-` stands for every interface whose name begins with it:

| traffic | from | to |
| --- | --- | --- |
| requests to the [proxy](../runtime/proxy.md), from the network and from pods | any interface | `sdl-proxy` |
| the proxy's own connections, to pods and beyond the host | `sdl-proxy` | any interface |
| pods' lookups | `sdp-` | `sdl-resolver` |
| pods' connections to the [services](../runtime/infrastructure.md#mount-endpoint-addressing) of other pods | `sdp-` | `sdp-` |
| pods' other connections, which lead beyond the host | `sdp-` | any interface |
| the [resolver](../runtime/resolver.md)'s connections beyond the host | `sdl-resolver` | any interface |
| pods' connections to IPv4 addresses, once [translated](../runtime/nat64.md) | `sdl-nat64` | any interface |

The package MUST add each rule for traffic between two of these interfaces before any rule it adds for traffic from the same interface to any interface.

The package MUST add the rules whether or not ufw is enabled, and MUST NOT enable or disable ufw.
On a first install, the package MUST add the rules before it starts the daemon.
Each rule the package adds MUST carry a comment that names Seedling and what the rule is for.

On upgrade, the package MUST delete a rule that an earlier release of it added for traffic none of the rules above allows.

The package MUST NOT change, remove or take precedence over a rule it did not add.
Where ufw already has a rule for exactly the same traffic, whether it allows or denies it, the package MUST leave that rule as it is.

A failure to add or delete a rule MUST NOT fail the install, upgrade or removal.
On such a failure, the package MUST print a warning naming the rule.

> [!NOTE]
> A firewall that denies incoming or forwarded traffic otherwise drops these connections.
> Where it denies incoming traffic, containers do not resolve outside names, and an app does not answer over HTTPS unless the proxy already holds its certificate.
> Where it denies forwarded traffic, no app answers the network, and containers reach neither the resolver, nor each other's services, nor anything beyond the host.
> The [interface names](linux.md#network-interfaces) are Seedling's own, and the runtime's [forwarding policy](../runtime/infrastructure.md#forwarding-policy) still applies, so the rules open nothing to the network but the ports the proxy serves.
> A rule for incoming traffic does not decide who reaches those ports, since requests to the proxy are forwarded.
> ufw applies the first rule that matches, so the order of two rules decides which governs the traffic both cover.
> With the narrower rules first, an operator can deny pods' connections beyond the host and leave those they need on it.
> A rule ufw already holds keeps its place, which the order the package adds its own rules in does not change.
> A broader rule an operator added before Seedling was installed therefore governs the traffic of the narrower rules below it, as does one ufw holds when the package adds again a narrower rule the operator deleted.
> ufw treats an allow and a deny of the same traffic as one rule, so adding an allow replaces an operator's deny.
> A rule of the package's that an operator deletes returns with the next upgrade, while a deny put in its place stays.
> Where ufw is installed or reset after Seedling, the rules are missing until the next upgrade, and the runtime's [endpoint checks](../runtime/infrastructure.md#runtime-endpoint-checks) report what that blocks.

## Upgrade

On upgrade, the package MUST restart `seedling.service` and `seedling-web.service` where they are running, and MUST leave whether each is enabled as the operator set it.

> [!NOTE]
> Workloads keep running while the daemon restarts, so an upgrade does not interrupt the host's apps.

## Removal

On removal, the package MUST stop and disable each of its units.
Before disabling them, the package MUST record in the data directory which of its units are enabled.
On removal, the package MUST also delete the [firewall rules](#host-firewall) it or an earlier release of it added, and no others.

On purge, the package MUST also delete `/var/lib/seedling`, `/var/log/seedling`, `/etc/seedling`, `/etc/apparmor.d/seedling-container` and `/etc/bestool/seedling.key`.

> [!NOTE]
> Removal without purge keeps the data directory, so reinstalling the package brings the host back with its apps, keys and secrets.

## Install after removal

On an install that follows a removal, the package MUST enable and start each unit the removal recorded as enabled, and MUST NOT enable any other.
The package MUST then discard the record.

> [!NOTE]
> The package manager hands the package the version it last configured both on an upgrade and on an install that follows a removal, so the record is what tells the two apart.
> Without it, such an install leaves the units the removal disabled, and the host's apps stay stopped until an operator enables the daemon by hand.
> Restoring what the record names, rather than what a first install enables, keeps a unit the operator had disabled before the removal disabled.

## bestool's daemon

While the package is installed, `bestool-alertd.service` MUST NOT start, whether it is enabled or started by hand.
The package MUST enforce this with a drop-in on `bestool-alertd.service`, so that it holds whichever package installs that unit, and lifts when the package is removed.
An attempt to start `bestool-alertd.service` while the block holds MUST fail, with a logged reason naming Seedling, rather than be skipped.
On install, the package MUST stop `bestool-alertd.service` if it is running, and MUST leave whether it is enabled as the operator set it.
The package MUST NOT stop or hold back `seedling.service` on account of bestool's daemon.

> [!NOTE]
> Seedling takes on the daemon's responsibilities on its own hosts, and the two would contend for the same work.
> The block sits on the daemon's unit as well as on a package relation because the `bestool` package carries the daemon alongside its CLI, which belongs on a Seedling host; only the standalone `bestool-alertd` package can be conflicted with outright.
> A failed start shows up where an operator or deployment tooling looks for failures, where a skipped one would pass unnoticed.
