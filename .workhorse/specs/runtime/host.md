---
id: HOST
---

# Host facts and checks

Applies to the facts the [runtime](../overview.md#runtime) determines about its [host](../overview.md#host), and the checks it runs on the host's health, which the [host report](canopy-reporting.md#host-report) carries to Canopy and the [operator interface](../interface/status.md#host-checks) shows.

## Host checks

The [Linux platform](../platform/linux.md#host-reporting) settles how the clock's synchronisation, the host's trust store and the Tailscale daemon are read.

The runtime MUST run the host checks on each [report tick](canopy-reporting.md#report-tick), whether or not the host is [enrolled](canopy.md#enrolled) in Canopy.
It MUST bound each run of a host check to a time shorter than the interval between report ticks, and MUST grade a check whose run passes that bound as `broken` for that tick.
The runtime MUST NOT start a host check while an earlier run of it is still in progress.
A host check that cannot start on a tick for that reason MUST be graded `broken` for that tick, with a `reason` saying its earlier run has not finished.

| check | `passed` | `warning` | `failed` | `skipped` |
| --- | --- | --- | --- | --- |
| `disk_free` | each instance below 80% used | an instance at least 80% used | an instance at least 95% used | |
| `inodes` | each instance below 85% of its inodes used | an instance at least 85% used | an instance at least 95% used | no filesystem qualifies |
| `memory` | below 90% of memory used | at least 90% used | at least 98% used | |
| `load` | the five-minute load average at most 1.5 times the logical processors | above 1.5 times | above 4 times | |
| `btrfs` | each instance has no finding | an instance has a warning finding and no failing one | an instance has a failing finding | no BTRFS filesystem is mounted |
| `time_sync` | the system clock is synchronised to a time source | it is not | | |
| `distrusted_roots` | the host's trust store trusts no [distrusted root](#distrusted-roots) | the trust store holds no certificates | it trusts a distrusted root | |
| `tailscale_config` | the Tailscale daemon is set to start when the host boots | | it is not | the host has no Tailscale daemon |

Each host check with a single result MUST carry a `summary` detail member, a short line describing its result for an operator.
Each host check with a single result other than `passed`, and each instance with a result other than `passed`, MUST carry a `reason` detail member saying why it has that result.
A check whose result is graded across instances carries them as Canopy's [instances](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/statuses.md#instances), in the [shape a report gives them](canopy-reporting.md#report-payload), each keyed by the mount point of the filesystem it describes, and has no result of its own.
Where a filesystem is mounted at several points, the runtime MUST key its instance by the shortest of them, and by the first in byte order among the shortest.

> [!NOTE]
> These are bestool's daemon's checks for a host, with its names, thresholds and detail members, so that Canopy grades a Seedling host's checks by the policies operators already set for them.

### Disk space

`disk_free` has one instance for each distinct filesystem holding the root directory or the runtime's [data directory](actuation.md#data-directory).
An instance carries `mountpoint`, `free_bytes`, the space on the filesystem available to unprivileged users, in bytes, `total_bytes`, the filesystem's size, in bytes, and `percent_used`.
An instance's percentage used is `total_bytes` less `free_bytes`, over `total_bytes`.
The runtime MUST grade an instance by its percentage used unrounded, and MUST report `percent_used` rounded to the nearest whole percent.

> [!NOTE]
> The runtime [stores](actuation.md#volume-storage) named volumes other than tmpfs ones in the data directory, so its filesystem holds them.

### Inodes

`inodes` has one instance for each mounted filesystem that has a fixed inode count, other than read-only filesystems, network filesystems, and those the runtime mounts for its workloads.
The [Linux platform](../platform/linux.md#host-reporting) settles which filesystems are read-only and which are network filesystems.
An instance carries `mountpoint`, `fstype`, `inodes_total`, `inodes_used` and `percent_used`.

> [!NOTE]
> BTRFS allocates inodes as it needs them, so it has no fixed count and never qualifies.

### Memory and load

Memory used is the host's total memory less the memory available to start new work without swapping.
`memory` carries `used_bytes`, `total_bytes` and `percent_used`.
`load` carries the one-, five- and fifteen-minute load averages as `one_min`, `five_min` and `fifteen_min`, and the number of logical processors as `cores`.

### BTRFS

`btrfs` has one instance for each distinct mounted BTRFS filesystem.

| finding | warning | failing |
| --- | --- | --- |
| unallocated device space | below 3 GiB | below 1 GiB |
| metadata used, over metadata allocated | at least 90% | at least 95% |
| [unrecorded subvolumes](#unrecorded-subvolumes) | more than 100 | more than 300 |
| a device error counter above zero | any | |

An instance carries `mountpoint`, `device_size`, `device_unallocated`, `metadata_size`, `metadata_used`, `metadata_pct`, `subvolumes`, the number of subvolumes on the filesystem, `unrecorded_subvolumes`, the number of them unrecorded, and `device_errors`, an array of each non-zero error counter as an object with `counter` and `value`.
An instance for a filesystem the runtime cannot inspect MUST be a `warning`, carrying an `error` member saying why.
When the runtime can inspect none of the mounted BTRFS filesystems, `btrfs` MUST be `broken`, with a `reason` saying why.

#### Unrecorded subvolumes

A subvolume is unrecorded when the runtime holds no record of it as an app's [volume](../overview.md#volume), a [managed site volume](site-resources.md#site-volumes), a [snapshot site volume](site-resources.md#site-volume-snapshots) or a [held volume](actuation.md#held-volumes), records of volumes being created or removed included.
The runtime MUST match a subvolume against its records by comparing the host path at which the subvolume is reachable with the recorded path, exactly, and MUST NOT treat a subvolume as recorded because its name resembles a recorded one.
The runtime MUST read its volume records after listing the filesystem's subvolumes, so that a subvolume created between the two is not counted as unrecorded.

> [!NOTE]
> A subvolume's own path is relative to the filesystem's top level, which need not be where the filesystem is mounted.
> Where `/` is the subvolume `@`, the subvolume `@/srv/data` is reachable at `/srv/data`, which is the path a record holds.

When the runtime cannot read its volume records, it MUST NOT count any subvolume as unrecorded, MUST leave `unrecorded_subvolumes` out, and MUST grade the instance at least `warning`, carrying an `error` member saying why.
An instance whose other findings make it `failed` MUST stay `failed`.

> [!NOTE]
> Seedling makes a subvolume for every snapshottable volume and snapshot, so the total grows with what operators ask for, which they can see.
> A subvolume Seedling has no record of was left behind by a failed removal or made outside Seedling, and an accumulation of those is what the finding is for.
> A [promotion](site-resources.md#snapshot-promotion) and a held volume's restore each record what they create as a managed site volume.

### Time synchronisation

`time_sync` carries `synchronized`, a boolean saying whether the clock is synchronised.

### Distrusted roots

The distrusted roots are root certificate authorities no trust store on a host is to carry.

| name | SHA-256 fingerprint of the certificate |
| --- | --- |
| emSign ECC Root CA - G3 | `86:A1:EC:BA:08:9C:4A:8D:3B:BE:27:34:C6:12:BA:34:1D:81:3E:04:3C:F9:E8:A8:62:CD:5C:57:A3:6B:BE:6B` |

When the runtime cannot read the host's trust store, `distrusted_roots` MUST be `broken`, with a `reason` saying why.

`distrusted_roots` carries `stores`, an object with the one member `host trust store`, which is an object with `trusts`, the names of the distrusted roots it trusts, and with `empty` as `true` when it holds no certificates, or with `unreadable`, saying why it could not be read.

### Tailscale

`tailscale_config` carries `enabled`, a boolean saying whether the Tailscale daemon is set to start when the host boots.

## Host facts

The runtime MUST determine the host facts on each [report tick](canopy-reporting.md#report-tick), whether or not the host is enrolled in Canopy, except that it MUST look up the [public addresses](#public-addresses) only while the host is enrolled or for an [address suggestion](canopy-dns.md#address-suggestions).

| member | type | meaning |
| --- | --- | --- |
| `hostname` | string | the host's name, as [server status](../interface/status.md#server-status) gives it |
| `uptimeSecs` | integer | whole seconds since the host booted |
| `osKind` | string | the operating system's family: `linux`, `windows`, `macos` or `other` |
| `osName` | string | the operating system's name |
| `osVersion` | string | the operating system's version |
| `kernel` | string | the kernel's release |
| `arch` | string | the host's CPU architecture, as [`CPU_ARCHITECTURE`](../language/constants.md#host-constants) names it |
| `cpuCores` | integer | the number of logical processors on the host |
| `totalMemoryBytes` | integer | the host's total physical memory, in bytes |
| `osTimezone` | string | the IANA time zone name of the host's local time zone |
| `virtualised` | boolean | whether the host is a virtual machine or a container |
| `virtualisation` | string | the virtualisation technology the host runs under, or `none` |
| `filesystems` | array | each filesystem mounted on the host from a storage device, other than those the runtime mounts for its workloads, as an object with `mountpoint`, where it is mounted, and `fsType`, its filesystem type |
| `ipv4` | boolean | whether the host has IPv4 egress, as [`HOST_HAS_IPV4`](../language/constants.md#host-constants) determines it |
| `ipv6` | boolean | whether the host has [IPv6 egress](nat64.md#ipv6-egress) |
| `nat64` | boolean | whether the host's network provides NAT64, as [NAT64 detection](nat64.md#detection) finds it |
| `lanIps` | array of strings | the host's [local addresses](#local-addresses) |
| `wanIpv4` | string | the host's [public](#public-addresses) IPv4 address |
| `wanIpv6` | string | the host's [public](#public-addresses) IPv6 address |
| `instanceTags` | object | the tags of the cloud instance the host runs as, where its provider's instance metadata gives them, as strings keyed by tag name |
| `munin` | boolean | whether Munin's node agent is installed on the host |
| `metricsUrl` | string | the URL of the console's [Metrics page](../web/console.md#navigation), where the host's [metrics](metrics.md) are graphed: the [console address](#console-address) followed by `/host` |

The `filesystems` fact MUST list each filesystem once, at the mount point that would key its instance.

The [Linux platform](../platform/linux.md#host-reporting) settles where the operating system's name, version and kernel release, and the virtualisation technology, come from, how the addresses on the host's tailnet are recognised, how Munin's node agent is detected, and where Tailscale Serve's configuration is read.

The runtime MUST leave out a host fact it cannot determine, and MUST NOT report it as empty, as zero or as `false`.
While whether the host has IPv4 egress, whether it has IPv6 egress, the host's local time zone, or whether its network provides NAT64 is undetermined, the runtime MUST leave out `ipv4`, `ipv6`, `osTimezone` or `nat64` respectively, and MUST NOT report the value the host constants or NAT64 detection take meanwhile.
The runtime MUST bound the time it takes to determine each host fact, the cloud instance's tags and the public addresses included, so that no fact holds up the host report.
A fact whose determination runs past its bound is one the runtime cannot determine on that tick.

> [!NOTE]
> Canopy replaces what a source reported with each report it receives from that source, keeping only an application's version, so a fact left out drops from what Canopy shows for the host until a report carries it again.

### Local addresses

The host's local addresses are the addresses its network interfaces hold, other than loopback and link-local addresses, addresses on the host's tailnet, addresses on the bridges and virtual links of containers, Seedling's pod networks included, addresses on the [NAT64 translator's](nat64.md#translator) interface, and [mesh addresses](../mesh/addresses.md#mesh-addresses).

### Public addresses

A public address is the address of the host as a service outside the host sees it, over the address family it names.
While the host is enrolled, the runtime MUST look up the public address of each address family once an hour.
The result of an address suggestion's lookup MUST be taken as the address last found for each family it looked up.
The runtime MUST leave a family's public address out while the host has no egress in that family.
While the host has egress in a family and the lookups of its public address fail or run past their bound, the runtime MUST report the address it last found, and MUST leave the address out if it has found none.

### Console address

The console address is the URL at which Tailscale Serve exposes the [web interface](../overview.md#web-interface)'s HTTP listener on the host's tailnet.
The runtime MUST determine it from the HTTP listener addresses each connected web interface [reports](../interface/status.md#web-interface-listeners), and from Tailscale Serve's configuration.
A Tailscale Serve HTTPS handler whose proxy target is one of those addresses gives the console address `https://<name>:<port><path>`, where `<name>` is the host's name on the tailnet, `<port>` the port the handler serves on, and `<path>` the path it is mounted at, without a trailing `/`.
A proxy target naming `localhost` MUST match a reported loopback address on the same port.
A reported wildcard address MUST match a proxy target naming `localhost` or a loopback address on the same port.
Where several handlers match, the runtime MUST take the one whose URL is first in byte order.

The runtime MUST leave the console address out while no web interface is connected, while no handler matches, and while it cannot read Tailscale Serve's configuration, and MUST then leave out every fact and detail member derived from it.

> [!NOTE]
> The web interface and the daemon are separate processes, and only Tailscale Serve knows where it exposes the web interface, so neither can name the console address alone.
> A console reached by password login on an address of the operator's own has no console address, and Canopy offers no link to it.
