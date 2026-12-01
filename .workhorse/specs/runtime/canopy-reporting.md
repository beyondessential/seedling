---
id: CNR
---

# Canopy reporting

Applies to the status reports the [runtime](../overview.md#runtime) sends [Canopy](../overview.md#canopy) about its [host](../overview.md#host), the Seedling daemon on it, and the [apps](../overview.md#app) it runs.

## Terminology

### Report tick

One turn of the runtime's reporting schedule, which recurs whether or not a report is sent on it.

### Relying on Canopy

An app relies on Canopy while its current definition declares a [Canopy application type](../language/app.md#canopy-type).

## Report schedule

The runtime MUST run a report tick every 60 seconds for as long as it runs.
On each tick, while the host is [enrolled](canopy.md#enrolled), the runtime MUST send one [Seedling report](#seedling-report) and one [host report](#host-report).
A failure to put together or send one of them MUST NOT keep the runtime from sending the other.
While the host is not enrolled, the runtime MUST NOT attempt a report.

Reports travel over the runtime's [Canopy connection](canopy.md#connection), and the paths below are relative to the registration's API address.

## Report payload

A report is a `POST` to `/status/<server_id>`, where `server_id` is the [registration](canopy.md#registration)'s server identifier, with a JSON body.

Each check in a report is an object with members `check`, its name, `result`, one of `passed`, `warning`, `failed`, `skipped` or `broken`, and the detail members of that check.

If the runtime cannot determine a check's result, it MUST report the check as `broken`, and MUST NOT report it as `failed`.
A `broken` check MUST carry a `reason` detail member saying why.

> [!NOTE]
> Canopy neither opens nor closes a check's issue on `broken`, so a known failure keeps its standing while the inability to check is itself visible.
> Reporting the proxy as stopped when the runtime could not ask would open an incident against a component that may be healthy, across every host at once.

No report carries the version of any app.

## Seedling report

The Seedling report describes the Seedling daemon and the apps it runs.

| member | type | meaning |
| --- | --- | --- |
| `source` | string | `seedling` |
| `healthy` | boolean | false when any Seedling check's result is `failed` or `warning`, otherwise true |
| `machine` | object | `health`, an array of the [Seedling checks](#seedling-checks), and `detail`, the [Seedling detail](#seedling-detail) |
| `applications` | object | the [applications](#applications), keyed by app name |

If the runtime cannot read the apps to report, the Seedling report MUST fail, and MUST NOT be sent without them.

> [!NOTE]
> Canopy reads an application missing from a report as unreachable.

### Seedling checks

The Seedling checks are a fixed set describing Seedling itself, so that Canopy's check catalogue does not grow with the apps an operator installs.

| check | `passed` | `warning` | `failed` | detail members |
| --- | --- | --- | --- | --- |
| `health/apps` | no app is `degraded` or `faulted` | an app is `degraded`, none `faulted` | an app is `faulted` | `degraded` and `faulted`, arrays of app names; `total`, the number of apps |
| `health/faults` | no counted fault is active | | a counted fault is active | `count`, the number of active counted faults; `kinds`, their distinct kinds |
| `health/proxy` | the ingress proxy is running | | the ingress proxy is not running | |
| `health/resolver` | the resolver is running | | the resolver is not running | |

Every active fault is counted in `health/faults` except [`canopy_unreachable`](canopy.md#unreachable-fault) and [`canopy_report_failed`](#report-failure-fault).

> [!NOTE]
> Both faults are still active when the report that ends them is put together, so counting them would fail the check for one report after every outage or failed report, describing a problem that has already passed.

App statuses, and their names in a report, are those of [app status](../interface/apps.md#status-derivation).
An app that is `not_installed`, `installing`, `uninstalling` or `operating` MUST NOT affect the result of `health/apps`.

### Seedling detail

| member | type | meaning |
| --- | --- | --- |
| `seedlingVersion` | string | the running Seedling version |
| `seedlingUptimeSecs` | integer | seconds since the daemon started |
| `appsTotal` | integer or null | the number of registered apps |
| `appsByStatus` | object or null | the number of apps in each status, keyed by status name |
| `activeOperations` | integer or null | the number of [lifecycle operations](../overview.md#lifecycle-operation) in progress |
| `activeFaults` | integer or null | the number of active [faults](../overview.md#fault) counted in `health/faults` |

The runtime MUST report a member of the Seedling detail it cannot determine as `null`, and MUST NOT report it as 0.

## Host report

The host report describes the host itself, in the shape and under the source bestool's daemon reports a host with.

| member | type | meaning |
| --- | --- | --- |
| `source` | string | `alertd` |
| `machine` | object | `health`, an array of the [host checks](#host-checks), and `detail`, the [host facts](#host-facts) |

> [!NOTE]
> Canopy identifies a check by the source that reports it as well as its name, and keeps each figure from the last source to report it.
> Reporting the host under bestool's source gives a Seedling host the same checks, check policies and figures as a host running bestool's daemon, which never runs beside Seedling.

### Host checks

The [Linux platform](../platform/linux.md#host-reporting) settles how the clock's synchronisation and the Tailscale daemon are read.

The runtime MUST run the host checks on each report tick, whether or not the host is enrolled, and MUST report each as it last ran.
It MUST bound how long a host check takes, and MUST report one that runs past that bound as `broken`.

| check | `passed` | `warning` | `failed` | `skipped` |
| --- | --- | --- | --- | --- |
| `disk_free` | each instance below 80% used | an instance at least 80% used | an instance at least 95% used | |
| `inodes` | each instance below 85% of its inodes used | an instance at least 85% used | an instance at least 95% used | no filesystem qualifies |
| `memory` | below 90% of memory used | at least 90% used | at least 98% used | |
| `load` | the five-minute load average at most 1.5 times the logical processors | above 1.5 times | above 4 times | |
| `btrfs` | each instance has no finding | an instance has a warning finding and no failing one | an instance has a failing finding | no BTRFS filesystem is mounted |
| `time_sync` | the system clock is synchronised to a time source | it is not | | |
| `distrusted_roots` | the host's trust store trusts no [distrusted root](#distrusted-roots) | the trust store cannot be read, or holds no certificates | it trusts a distrusted root | |
| `tailscale_config` | the Tailscale daemon is set to start when the host boots | | it is not | the host has no Tailscale daemon |

Each host check with a single result MUST carry a `summary` detail member, a short line describing its result for an operator.
A check whose result is graded across instances carries them as Canopy's [instances](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/statuses.md#instances), each keyed by the mount point it describes, and has no result of its own.

> [!NOTE]
> These are bestool's daemon's checks for a host, with its names, thresholds and detail members, so that Canopy grades a Seedling host's checks by the policies operators already set for them.

#### Disk space

`disk_free` has one instance for each distinct filesystem holding the root directory, the runtime's data directory or its [volume storage](../platform/linux.md#volume-storage).
An instance's percentage used is the filesystem's size less the space available to unprivileged users, over its size, rounded to the nearest whole percent.
An instance carries `mountpoint`, `free_bytes`, `total_bytes` and `percent_used`.

#### Inodes

`inodes` has one instance for each mounted filesystem that has a fixed inode count, other than those the runtime mounts for its workloads.
An instance carries `mountpoint`, `fstype`, `inodes_total`, `inodes_used` and `percent_used`.

> [!NOTE]
> BTRFS allocates inodes as it needs them, so it has no fixed count and never qualifies.

#### Memory and load

Memory used is the host's total memory less the memory available to start new work without swapping.
`memory` carries `used_bytes`, `total_bytes` and `percent_used`.
`load` carries the one-, five- and fifteen-minute load averages as `one_min`, `five_min` and `fifteen_min`, and the number of logical processors as `cores`.

#### BTRFS

`btrfs` has one instance for each distinct mounted BTRFS filesystem.

| finding | warning | failing |
| --- | --- | --- |
| unallocated device space | below 3 GiB | below 1 GiB |
| metadata used, over metadata allocated | at least 90% | at least 95% |
| [unrecorded subvolumes](#unrecorded-subvolumes) | more than 100 | more than 300 |
| a device error counter above zero | any | |

An instance carries `mountpoint`, `device_size`, `device_unallocated`, `metadata_size`, `metadata_used`, `metadata_pct`, `subvolumes`, the number of subvolumes on the filesystem, `unrecorded_subvolumes`, the number of them unrecorded, and `device_errors`, an array of each non-zero error counter as an object with `counter` and `value`.
An instance for a filesystem the runtime cannot inspect MUST be a `warning`, carrying an `error` member saying why.

##### Unrecorded subvolumes

A subvolume is unrecorded when the runtime holds no record of it as a [volume](../overview.md#volume) it created, a [snapshot site volume](site-resources.md#site-volume-snapshots), or a volume a [promotion](site-resources.md#snapshot-promotion) created, records of volumes being created or removed included.
The runtime MUST match a subvolume against its records by its exact path, and MUST NOT treat a subvolume as recorded because its name resembles a recorded one.
When the runtime cannot read its volume records, it MUST NOT count any subvolume as unrecorded, MUST leave `unrecorded_subvolumes` out, and MUST make the instance a `warning` carrying an `error` member saying why.

> [!NOTE]
> Seedling makes a subvolume for every snapshottable volume and snapshot, so the total grows with what operators ask for, which they can see.
> A subvolume Seedling has no record of was left behind by a failed removal or made outside Seedling, and an accumulation of those is what the finding is for.

#### Time synchronisation

`time_sync` carries `synchronized`, a boolean saying whether the clock is synchronised.

#### Distrusted roots

The distrusted roots are root certificate authorities no trust store on a host is to carry.

| name | SHA-256 fingerprint of the certificate |
| --- | --- |
| emSign ECC Root CA - G3 | `86:A1:EC:BA:08:9C:4A:8D:3B:BE:27:34:C6:12:BA:34:1D:81:3E:04:3C:F9:E8:A8:62:CD:5C:57:A3:6B:BE:6B` |

`distrusted_roots` carries `stores`, an object with the one member `host trust store`, which is an object with `trusts`, the names of the distrusted roots it trusts, or with `unreadable`, saying why it could not be read.

#### Tailscale

`tailscale_config` carries `enabled`, a boolean saying whether the Tailscale daemon is set to start when the host boots.

### Host facts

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

The [Linux platform](../platform/linux.md#host-reporting) settles where the operating system's name, version and kernel release, and the virtualisation technology, come from.

The runtime MUST leave out a host fact it cannot determine, and MUST NOT report it as empty, as zero or as `false`.

> [!NOTE]
> A fact left out holds the value last reported for it in Canopy, rather than reading as absent.

#### Local addresses

The host's local addresses are the addresses its network interfaces hold, other than loopback and link-local addresses, addresses on the host's tailnet, and addresses on the bridges and virtual links of containers, Seedling's pod networks included.

#### Public addresses

A public address is the address of the host as a service outside the host sees it, over the address family it names.
The runtime MUST look a public address up no more than once an hour while it runs.
While a lookup fails, the runtime MUST report the address it last found, and MUST leave the address out if it has found none.

## Applications

Each registered app relying on Canopy MUST be reported as an application of its declared type, keyed by its app name.
Several apps MAY declare the same type, and each MUST be reported as an application of its own.

| member | type | meaning |
| --- | --- | --- |
| `type` | string | the app's Canopy application type |
| `health` | array | the one check `health/app` |
| `detail` | object | empty |

> [!NOTE]
> Canopy identifies an application by its key and type together.
> An app replaced by one of another name, or reported with another type, is a new application to Canopy, and starts without the permissions an operator granted the old one, such as managing its DNS names and TLS certificates.
> An app no longer reported reads to Canopy as unreachable, with its checks as last reported, until an operator archives it.

## Application health

The runtime MUST grade an application's `health/app` check from the app's status:

| status | result |
| --- | --- |
| `running` | `passed` |
| `degraded` | `warning` |
| `faulted` | `failed` |
| `operating` | the result last graded before the operation began, or `skipped` if there is none |
| `not_installed`, `installing`, `uninstalling` | `skipped` |

The runtime MUST record each `passed`, `warning` or `failed` result durably, so that a restart during an operation does not change the result the operation reports.
When an app becomes `not_installed`, the runtime MUST discard its recorded result.

> [!NOTE]
> A lifecycle operation is neither a failure nor evidence of recovery.
> Canopy closes a check's issue when the check is `skipped`, so an operating app carries its earlier result instead.

The check's detail members are `status`, the app's status name, and `faults`, the app's active faults.
Each fault is an object with members `kind` and `description`, and `resource` where the fault records a resource type or name.
`resource` is `<type>/<name>` where the fault records both, and otherwise whichever one it records.

## Report outcome

The runtime MUST record durably the outcome of the latest Seedling report and of the latest host report: when each was attempted, whether it succeeded, and the failure when it did not.

## Report response

The response to the Seedling report lists the certificates Canopy holds for the server, which the runtime MUST use as [Canopy revocation](tls/canopy.md#revocation) specifies.

A response can also list backups to run now.
That list is addressed to the agent that owns backups on a host, and the runtime MUST NOT act on it.

## Report failure fault

If a report fails for any reason other than a failure to make [contact](canopy.md#contact) with Canopy, the runtime MUST file a [`canopy_report_failed`](faults.md#reporting-faults) fault whose subject is `seedling` for the Seedling report and `host` for the host report, and MUST log the failure.

> [!NOTE]
> Canopy answering a report with an error points to a defect on one side or the other, so it is filed at once.
> A host that cannot reach Canopy is covered by [`canopy_unreachable`](canopy.md#unreachable-fault), which waits out short outages.
