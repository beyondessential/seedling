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

### Canopy applications of an app

The applications an app relying on Canopy is reported as: one of the app's own type, and one of each other type its resources [declare](../language/app.md#resource-canopy-types).
Each of the app's resources belongs to exactly one of them.

The runtime MUST take an app's Canopy applications, and the application each resource belongs to, from the latest successful evaluation of the app's current definition, and MUST record them durably with it.
While the definition fails to evaluate, the runtime MUST go on using the applications it recorded.

> [!NOTE]
> A definition that fails to evaluate says nothing about which applications the app runs, so the applications it last ran stay reported rather than reading to Canopy as gone.

## Report schedule

The runtime MUST run a report tick every 60 seconds for as long as it runs.
On each tick, while the host is [enrolled](canopy.md#enrolled), the runtime MUST send one [Seedling report](#seedling-report), one [host report](#host-report), and one [source report](#source-reports) for each source other than `alertd` under which it sends a [reported check](#reported-checks).
A failure to put together or send one of them MUST NOT keep the runtime from sending the others.
While the host is not enrolled, the runtime MUST NOT attempt a report.

Reports travel over the runtime's [Canopy connection](canopy.md#connection), and the paths below are relative to the registration's API address.

## Report payload

A report is a `POST` to `/status/<server_id>`, where `server_id` is the [registration](canopy.md#registration)'s server identifier, with a JSON body.
Every report carries `health`, an empty array, at the top level of its body, and its checks in `machine` and `applications`.

> [!NOTE]
> The top-level `health` is part of Canopy's status schema, which predates the `machine` and `applications` sections.
> Canopy reads a report carrying `machine` by its sections, as it reads bestool's daemon's reports, so the empty array closes no check.

Each check in a report is an object with the member `check`, its name, and either a single result or instances.
A check with a single result carries `result`, one of `passed`, `warning`, `failed`, `skipped` or `broken`, and `detail`, an object holding the check's detail members.
A check with a single result MUST NOT carry any member other than `check`, `result` and `detail`.
A check graded across instances carries `instances`, an object keyed by instance key, and MAY carry `detail`, an object holding the detail members its instances share.
Each instance is an object with `result`, one of `passed`, `warning`, `failed` or `skipped`, and `detail`, an object holding the instance's own detail members.
A check graded across instances MUST NOT carry `result`, and MUST NOT carry any member other than `check`, `instances` and `detail`.
A check graded across instances whose result is `broken` MUST be reported with a single result, and without instances.

If the runtime cannot determine a check's result, it MUST report the check as `broken`, and MUST NOT report it as `failed`.
A `broken` check MUST carry a `reason` detail member saying why.

> [!NOTE]
> Canopy neither opens nor closes a check's issue on `broken`, so a known failure keeps its standing while the inability to check is itself visible.
> Reporting the proxy as stopped when the runtime could not ask would open an incident against a component that may be healthy, across every host at once.

A report MUST NOT carry the version of any app.

## Seedling report

The Seedling report describes the Seedling daemon and the apps it runs.

| member | type | meaning |
| --- | --- | --- |
| `source` | string | `seedling` |
| `healthy` | boolean | false when any Seedling check's result is `failed` or `warning`, otherwise true |
| `machine` | object | `health`, an array of the [Seedling checks](#seedling-checks), and `detail`, the [Seedling detail](#seedling-detail) |
| `applications` | object | the [applications](#applications), keyed by application key |

If the runtime cannot read the apps to report, the Seedling report MUST fail, and MUST NOT be sent without them.

> [!NOTE]
> Canopy reads an application missing from a report as unreachable.

### Seedling checks

The Seedling checks are a fixed set describing Seedling itself, so that Canopy's check catalogue does not grow with the apps an operator installs.
The runtime MUST run the Seedling checks on each [report tick](#report-tick), whether or not the host is [enrolled](canopy.md#enrolled) in Canopy.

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
An app that is `awaiting_params`, `not_installed`, `installing`, `uninstalling` or `operating` MUST NOT affect the result of `health/apps`.

### Seedling detail

| member | type | meaning |
| --- | --- | --- |
| `seedlingVersion` | string | the running Seedling version |
| `seedlingUptimeSecs` | integer | seconds since the daemon started |
| `appsTotal` | integer or null | the number of registered apps |
| `appsByStatus` | object or null | the number of apps in each status, keyed by status name |
| `activeOperations` | integer or null | the number of [lifecycle operations](../overview.md#lifecycle-operation) in progress |
| `activeFaults` | integer or null | the number of active [faults](../overview.md#fault) counted in `health/faults` |
| `consoleUrl` | string | the [console address](host.md#console-address), the root of the console on the host's tailnet |
| `mesh` | object or null | the host's place in its [mesh](../overview.md#mesh): `nodeId`, the [node ID](../mesh/identity.md#node-id) of its [primary identity](../mesh/identity.md#primary-identity); `nodeType`, its [node type](../mesh/overview.md#node-type); `meshId`, the [mesh ID](../mesh/joining.md#mesh-id); and `meshOfOne`, a boolean, whether it is in a [mesh of one](../mesh/joining.md#mesh-of-one) |

The runtime MUST report a member of the Seedling detail it cannot determine as `null`, and MUST NOT report it as 0.
The runtime MUST leave `consoleUrl` out while there is no console address.

## Host report

The host report describes the host itself, carrying its [host facts and checks](host.md), in the shape and under the source bestool's daemon reports a host with.

| member | type | meaning |
| --- | --- | --- |
| `source` | string | `alertd` |
| `machine` | object | `health`, an array of the [host checks](host.md#host-checks), and `detail`, the [host facts](host.md#host-facts) |
| `applications` | object | the [reported applications](#reported-applications) of the `alertd` source, keyed by application key |

The host report MUST carry the results of the host checks run on its own tick.
It MUST NOT be sent before each of those checks has finished or reached its bound.

> [!NOTE]
> Canopy reads a check left out of a report as recovered, so a host report sent with no checks would close every issue open against the host's checks.

> [!NOTE]
> Canopy identifies a check by the source that reports it as well as its name, and keeps each figure from the last source to report it.
> Reporting the host under bestool's source gives a Seedling host the same checks, check policies and figures as a host running bestool's daemon, which never runs beside Seedling.

## Applications

Each registered app relying on Canopy MUST be reported as each of its [Canopy applications](#canopy-applications-of-an-app), keyed as the table gives:

| application | key |
| --- | --- |
| of the app's own type | the app's name |
| of any other type | the app's name, `/`, and the type |

Several apps MAY declare the same type, and each MUST be reported as an application of its own.

The runtime MUST also report each [Postgres cluster](postgres/clusters.md#canopy) as an application of type `postgres`, keyed by its [cluster key](postgres/clusters.md#cluster-key), with the members below as for an app.

| member | type | meaning |
| --- | --- | --- |
| `type` | string | the application's type |
| `health` | array | the one check `health/app` |
| `detail` | object | empty |

> [!NOTE]
> Canopy identifies an application by its key and type together.
> An app replaced by one of another name, or reported with another type, is a new application to Canopy, and starts without the permissions an operator granted the old one, such as managing its DNS names and TLS certificates.
> An app no longer reported reads to Canopy as unreachable, with its checks as last reported, until an operator archives it, and so does an application whose type no resource declares any longer.

> [!NOTE]
> An app's name holds no `/`, so the key of an application of another type can never be another app's key, and the keys of one app's applications never meet another app's.

> [!NOTE]
> Canopy files a check reported for an application under the application's type, and never under its key, so a check sent in an application keyed for an app still meets Canopy's settings and policies for that type and check.
> The key only tells apart the applications of one type on the machine.

## Application health

The runtime MUST grade each application's `health/app` check from the application's status, which is the [app status](../interface/apps.md#status-derivation) derived over the application's own resources and faults alone:

- the faults concerning one of the application's resources;
- for the application of the app's own type, also the faults concerning anything other than one of the app's resources, such as the app as a whole, a gate, an action or a shell.

| status | result |
| --- | --- |
| `running` | `passed` |
| `degraded` | `warning` |
| `faulted` | `failed` |
| `operating` | the result last graded for the application before the operation began, or `skipped` if there is none |
| `awaiting_params`, `not_installed`, `installing`, `uninstalling` | `skipped` |

The runtime MUST record each `passed`, `warning` or `failed` result durably, so that a restart during an operation does not change the result the operation reports.
When an app moves to the `NotInstalled` [install phase](../overview.md#install-phase), the runtime MUST discard the recorded results of all its applications.
When an application stops being one of the app's Canopy applications, the runtime MUST discard its recorded result.

A Postgres cluster's `health/app` check MUST be graded as for an app's own application, from the faults filed against the cluster's key: `running` while the cluster is running with none of them, `degraded` or `faulted` from those faults as an app's status is, and `operating` while an upgrade of it is in progress.
The runtime MUST discard a cluster's recorded result when the cluster is deleted.

> [!NOTE]
> A lifecycle operation is neither a failure nor evidence of recovery.
> Canopy closes a check's issue when the check is `skipped`, so an operating app carries its earlier result instead.

> [!NOTE]
> Grading each application from its own resources raises a fault once, against the part of the app it concerns, so a failing database inside an app reads in Canopy as a failing database and not also as a failing app.

The check's detail members are `status`, the application's status name, and `faults`, the application's active faults.
Each fault is an object with members `kind` and `description`, and `resource` where the fault records a resource type or name.
`resource` is `<type>/<name>` where the fault records both, and otherwise whichever one it records.

## Reported checks

The reported checks of an app are the checks in its pods' [check reports](metadata-endpoint.md#check-reports).
The runtime MUST send the reported checks of each app [relying on Canopy](#relying-on-canopy), and of no other app.

If the runtime cannot read the reported checks, it MUST send the host report without `applications`, MUST send no source report, and MUST hold a [`check_reports_unreadable`](faults.md#reporting-faults) fault until it next reads them.

> [!NOTE]
> Canopy reads a check left out of an application as recovered, but an application left out of a source's report as unreachable from that source, with its checks as they stood.
> Leaving the applications out says the runtime cannot tell, where sending them without their checks would say every check recovered, and the host report still carries the host's checks and brings back the backups to start.

The runtime MUST send a reported check in the report for its source: the host report's `applications` for the source `alertd`, and that source's [source report](#source-reports) for any other.
It MUST send it in the app's [Canopy application](#canopy-applications-of-an-app) of the type its qualified name gives, under the check's bare name.
A held reported check whose type is not, or is no longer, one of the app's Canopy applications MUST NOT be sent.

Where the reports of several pods of an app name one source and qualified name, the runtime MUST send the check from the report it accepted most recently, and none from the others.

A reported check from a report that has not [expired](metadata-endpoint.md#report-lifetime) MUST be sent with the result, instances and detail it was reported with.
A reported check from a report that has expired MUST be sent as `broken`, with a single result, carrying the check's own detail as reported, without its instances, with a `reason` detail member saying when the report was accepted in place of any `reason` it was reported with.

> [!NOTE]
> A reporter that has stopped is not evidence that what it checked recovered, and Canopy neither opens nor closes an issue on `broken`, so each finding keeps its standing until the reporter is back.

Reported checks MUST NOT affect an app's status, its `health/app` check, any [Seedling check](#seedling-checks), or the Seedling report's `healthy`.

> [!NOTE]
> App status is the runtime's own account of an app's workloads.
> A reported check is the app's account of itself, graded in Canopy by Canopy's policy for it, and counting it in the status as well would raise one finding twice.

### Reported applications

The runtime MUST send the reported checks of an app under one source in an application object for each of the app's Canopy applications they concern, under the application's [key](#applications).
The host report MUST carry an application object for every Canopy application of every app relying on Canopy, with an empty `health` where no reported check under `alertd` concerns it.

| member | type | meaning |
| --- | --- | --- |
| `type` | string | the application's type |
| `health` | array | the app's reported checks under the source whose qualified names give the type |
| `detail` | object | empty |

> [!NOTE]
> Canopy correlates an application by its key and type together, so the application under `alertd` is the same application the Seedling report reports, holding both sources' checks.

> [!NOTE]
> Canopy reads an application left out of a source's report as unreachable from that source, with its checks as last reported, and reads a check left out of an application's `health` as recovered.
> Sending every application with whatever it holds lets the checks of a reporter that is gone recover, rather than stay open against an application Canopy thinks it can no longer see.

### Source reports

A source report carries the reported checks of a source other than `seedling` and `alertd`, in the shape of the host report:

| member | type | meaning |
| --- | --- | --- |
| `source` | string | the source |
| `machine` | object | `health`, an empty array, and `detail`, an empty object |
| `applications` | object | the [reported applications](#reported-applications) of the source, keyed by application key |

> [!NOTE]
> Canopy reads the applications of a report only beside a `machine`, and treats each source's reports apart from every other's, so a source the runtime does not itself report on is given a machine section with nothing in it.

> [!NOTE]
> Once no reported check names a source, the runtime sends no further reports for it, and Canopy treats the source's silence as its reachability setting for that source says.

## Report outcome

The runtime MUST record durably the outcome of the latest Seedling report, of the latest host report, and of the latest source report for each source: when each was attempted, whether it succeeded, and the failure when it did not.

## Report response

The response to the Seedling report lists the certificates Canopy holds for the server, which the runtime MUST use as [Canopy revocation](tls/canopy.md#revocation) specifies.

The response to the host report lists the backup types to back up now, since Canopy sends that list only in answer to the `alertd` source.
The runtime MUST act on that list as [starting a run](backups.md#starting-a-run) specifies.

## Report failure fault

If a report fails for any reason other than a failure to make [contact](canopy.md#contact) with Canopy, the runtime MUST file a [`canopy_report_failed`](faults.md#reporting-faults) fault whose subject is `seedling` for the Seedling report, `host` for the host report, and `source/` followed by the source for a source report, and MUST log the failure.

> [!NOTE]
> Canopy answering a report with an error points to a defect on one side or the other, or to an administrator refusing a source by policy, and either way the report's checks are not reaching Canopy, so it is filed at once.
> A host that cannot reach Canopy is covered by [`canopy_unreachable`](canopy.md#unreachable-fault), which waits out short outages.
