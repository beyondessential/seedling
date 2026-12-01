---
id: DEB
---

# Debian package

Applies to the `seedling` package that installs Seedling on a Debian or Ubuntu [host](../overview.md#host): what it installs, what it does as it is installed, upgraded, removed and purged, and how it keeps bestool's daemon off the host.

## Borrowed terms

| term | meaning |
| --- | --- |
| Debian package | A software package in the format the Debian package manager installs, [Debian Policy Manual](https://www.debian.org/doc/debian-policy/). |
| conffile | A configuration file of a package whose local edits the package manager keeps across upgrades, [Debian Policy Manual, section 10.7](https://www.debian.org/doc/debian-policy/ch-files.html#configuration-files). |
| purge | Removing a package together with its configuration files, [dpkg(1)](https://manpages.debian.org/dpkg.1). |
| drop-in | A file that adds settings to a unit without replacing its unit file, [systemd.unit(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html). |
| bestool | BES's deployment and host tooling, whose package carries a host daemon in the unit `bestool-alertd.service`, [bestool](https://github.com/beyondessential/bestool). |

## Publication

Each Seedling release MUST be built as a Debian package named `seedling` for the `amd64` and `arm64` architectures.
Each release MUST publish the package to the BES APT repository at `https://tools.ops.tamanu.io/apt`.

## Contents

The package MUST install the daemon, the [web interface](../web/serving.md) and the [CLI](../interface/client.md) as `/usr/bin/seedling`, `/usr/bin/seedling-web` and `/usr/bin/seedling-ctl`.

The package MUST install these units:

| unit | runs | state after first install |
| --- | --- | --- |
| `seedling.service` | the daemon, with its data directory at `/var/lib/seedling` and its [audit log](../runtime/audit-log.md) at `/var/log/seedling/audit.log` | enabled and started |
| `seedling-web.service` | the web interface, configured from `/etc/seedling/web.toml` | enabled and started |
| `seedling-web-tailscale-serve.service` | a Tailscale front for the web interface, which supplies the [Tailscale identity](../web/serving.md#tailscale-identity) the web interface trusts | disabled |

The package MUST create `/var/lib/seedling` and `/var/log/seedling`, owned by root and closed to other users.
The package MUST install `/etc/seedling/web.toml`, holding the web interface's [configuration](../web/serving.md#configuration) with every setting at its default, and a log rotation policy for the audit log, both as conffiles.

## Web interface bootstrap

On install and on every upgrade, the package MUST ensure the web interface has a client key at `/var/lib/seedling/web.key`, generating one if it is absent and leaving an existing one alone.
The package MUST add the key's fingerprint to the daemon's [bootstrap file of authorised keys](../interface/transport.md#client-authentication) with the label `seedling-web`, unless the file already holds it.
`seedling-web.service` MUST use that key, and MUST pin the daemon by the [fingerprint file](../interface/transport.md#server-identity) the daemon publishes in its data directory.

> [!NOTE]
> Each side learns the other from a file in the data directory, so the web interface reaches the daemon on a new host with no operator step.

A failure to generate the key or to authorise it MUST NOT fail the install.

## Upgrade

On upgrade, the package MUST restart `seedling.service` and `seedling-web.service` where they are running, and MUST leave whether each is enabled as the operator set it.

> [!NOTE]
> Workloads keep running while the daemon restarts, so an upgrade does not interrupt the host's apps.

## Removal

On removal, the package MUST stop and disable each of its units.
On purge, the package MUST also delete `/var/lib/seedling`, `/var/log/seedling` and `/etc/seedling`.

> [!NOTE]
> Removal without purge keeps the data directory, so reinstalling the package brings the host back with its apps, keys and secrets.

## bestool's daemon

While the package is installed, `bestool-alertd.service` MUST NOT start, whether it is enabled or started by hand.
The package MUST enforce this with a drop-in on `bestool-alertd.service`, so that it holds however that unit is installed and lifts when the package is removed.
The package MUST NOT stop or hold back `seedling.service` on account of bestool's daemon.

> [!NOTE]
> Seedling takes on the daemon's responsibilities on its own hosts, and the two would contend for the same work.
> The block sits on the daemon's unit rather than on a package relation because bestool's daemon ships in the same package as its CLI, which belongs on a Seedling host.
