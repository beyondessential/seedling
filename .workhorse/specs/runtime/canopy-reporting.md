---
id: CNR
---

# Canopy reporting

Applies to the status reports the [runtime](../overview.md#runtime) sends [Canopy](../overview.md#canopy) about the Seedling daemon on a [host](../overview.md#host) and the [apps](../overview.md#app) it runs.

## Terminology

### Report tick

One turn of the runtime's reporting schedule, which recurs whether or not a report is sent on it.

### Relying on Canopy

An app relies on Canopy while its current definition declares a [Canopy application type](../language/app.md#canopy-type).

## Report schedule

The runtime MUST run a report tick every 60 seconds for as long as it runs.
On each tick, while the host is [enrolled](canopy.md#enrolled), the runtime MUST send one report.
While the host is not enrolled, the runtime MUST NOT attempt a report.

Reports travel over the runtime's [Canopy connection](canopy.md#connection), and the paths below are relative to the registration's API address.

## Report payload

A report is a `POST` to `/status/<server_id>`, where `server_id` is the [registration](canopy.md#registration)'s server identifier, with a JSON body:

| member | type | meaning |
| --- | --- | --- |
| `source` | string | `seedling` |
| `healthy` | boolean | false when any machine check's result is `failed` or `warning`, otherwise true |
| `machine` | object | `health`, an array of the [machine checks](#machine-checks), and `detail`, the [machine detail](#machine-detail) |
| `applications` | object | the [applications](#applications), keyed by app name |

> [!NOTE]
> The source `seedling` sets the runtime's checks, and the issues Canopy derives from them, apart from those of any other agent on the host.

Each check is an object with members `check`, its name, `result`, one of `passed`, `warning`, `failed`, `skipped` or `broken`, and the detail members of that check.

If the runtime cannot read the apps to report, the report MUST fail, and MUST NOT be sent without them.

> [!NOTE]
> Canopy reads an application missing from a report as unreachable.

## Machine checks

The machine checks are a fixed set describing Seedling itself, so that Canopy's check catalogue does not grow with the apps an operator installs.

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

If the runtime cannot determine a check's result, it MUST report the check as `broken`, and MUST NOT report it as `failed`.
A `broken` check MUST carry a `reason` detail member saying why.

> [!NOTE]
> Canopy neither opens nor closes a check's issue on `broken`, so a known failure keeps its standing while the inability to check is itself visible.
> Reporting the proxy as stopped when the runtime could not ask would open an incident against a component that may be healthy, across every host at once.

## Machine detail

The machine's `detail` carries the [host facts](#host-facts) as its members, and the [Seedling detail](#seedling-detail) as its `seedling` member.

The report MUST NOT carry the version of any app.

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
| `filesystems` | array | each filesystem mounted on the host from a storage device, as an object with `mountpoint`, where it is mounted, and `fsType`, its filesystem type |
| `ipv4` | boolean | whether the host has IPv4 egress, as [`HOST_HAS_IPV4`](../language/constants.md#host-constants) determines it |
| `ipv6` | boolean | whether the host has [IPv6 egress](nat64.md#ipv6-egress) |
| `nat64` | boolean | whether the host's network provides NAT64, as [NAT64 detection](nat64.md#detection) finds it |
| `lanIps` | array of strings | the host's [local addresses](#local-addresses) |
| `wanIpv4` | string | the host's [public](#public-addresses) IPv4 address |
| `wanIpv6` | string | the host's [public](#public-addresses) IPv6 address |
| `instanceTags` | object | the tags of the cloud instance the host runs as, where its provider's instance metadata gives them, as strings keyed by tag name |
| `munin` | boolean | whether Munin's node agent is installed on the host |

The [Linux platform](../platform/linux.md#host-facts) settles where the operating system's name, version and kernel release, and the virtualisation technology, come from.

The runtime MUST leave out a host fact it cannot determine, and MUST NOT report it as empty, as zero or as `false`.

> [!NOTE]
> These are the facts bestool's daemon reports for its machine, under the names Canopy's figures read, so a host running Seedling presents the same figures as one running bestool.
> Canopy keeps each figure from the last source that reported it, so a fact left out holds its last reported value rather than reading as absent.

#### Local addresses

The host's local addresses are the addresses its network interfaces hold, other than loopback and link-local addresses, addresses on the host's tailnet, and addresses on the bridges and virtual links of containers, Seedling's pod networks included.

#### Public addresses

A public address is the address of the host as a service outside the host sees it, over the address family it names.
The runtime MUST look a public address up no more than once an hour while it runs.
While a lookup fails, the runtime MUST report the address it last found, and MUST leave the address out if it has found none.

### Seedling detail

| member | type | meaning |
| --- | --- | --- |
| `version` | string | the running Seedling version |
| `uptimeSecs` | integer | seconds since the daemon started |
| `appsTotal` | integer or null | the number of registered apps |
| `appsByStatus` | object or null | the number of apps in each status, keyed by status name |
| `activeOperations` | integer or null | the number of [lifecycle operations](../overview.md#lifecycle-operation) in progress |
| `activeFaults` | integer or null | the number of active [faults](../overview.md#fault) counted in `health/faults` |

The runtime MUST report a member of the Seedling detail it cannot determine as `null`, and MUST NOT report it as 0.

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

The runtime MUST record durably the outcome of the latest report: when it was attempted, whether it succeeded, and the failure when it did not.

## Report response

The response to a report lists the certificates Canopy holds for the server, which the runtime MUST use as [Canopy revocation](tls/canopy.md#revocation) specifies.

The response also lists backups to run now.
That list is addressed to the agent that owns backups on a host, and the runtime MUST NOT act on it.

## Report failure fault

If a report fails for any reason other than a failure to make [contact](canopy.md#contact) with Canopy, the runtime MUST file a [`canopy_report_failed`](faults.md#reporting-faults) fault, and MUST log the failure.

> [!NOTE]
> Canopy answering a report with an error points to a defect on one side or the other, so it is filed at once.
> A host that cannot reach Canopy is covered by [`canopy_unreachable`](canopy.md#unreachable-fault), which waits out short outages.
