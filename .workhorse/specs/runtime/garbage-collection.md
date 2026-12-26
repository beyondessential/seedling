---
id: GC
---

# Garbage collection

Applies to the [runtime](../overview.md#runtime)'s deletion of stale records from its operational store on a [host](../overview.md#host).

## Collection

The runtime MUST periodically delete stale operational records, so that the store's size stays bounded.
The runtime MUST run a collection pass once per collection interval, in the background.
A failure to delete one kind of record MUST NOT prevent the pass from deleting the others.

| setting | default | daemon option |
| --- | --- | --- |
| collection interval | 3600 seconds (one hour) | `--gc-interval-secs` |
| action log retention | 86400 seconds (24 hours) | `--gc-retain-action-log-secs` |
| cleared fault retention | 604800 seconds (7 days) | `--gc-retain-cleared-faults-secs` |
| completed autonomous operation retention | 604800 seconds (7 days) | `--gc-retain-completed-operations-secs` |
| event retention | 7776000 seconds (90 days) | `--gc-retain-events-secs` |
| events kept | 500000 | `--gc-retain-events` |
| unscheduled instance retention | 600 seconds (10 minutes) | `--gc-retain-unscheduled-instances-secs` |
| restart records kept per instance | 50 | `--gc-retain-restart-records` |

An operator MAY override each setting with its daemon option when the daemon starts.

## Retention

The runtime MUST delete each [action execution log](history.md#action-execution-log) entry recorded longer ago than the action log retention, unless it belongs to the [lifecycle operation](../overview.md#lifecycle-operation) in progress.

The runtime MUST delete each [fault](../overview.md#fault) record cleared longer ago than the cleared fault retention.

The runtime MUST delete each [autonomous operations log](history.md#autonomous-operations-log) entry completed longer ago than the completed autonomous operation retention.

The runtime MUST delete each event recorded in the [event history](history.md#event-history) longer ago than the event retention.
Where the event history then holds more events than the number of events kept, the runtime MUST delete the oldest until it holds that number.

> [!NOTE]
> The default matches how long the packaged log rotation keeps the [audit log](audit-log.md).
> The number of events kept bounds the store on a host where something changes state constantly, whose history then reaches back less far.

The runtime MUST delete every observation, autonomous operations log entry and [restart record](autonomous.md#restart-record) of a resource instance for which it no longer holds an instance record.

## Restart records

The runtime MUST keep the configured number of most recent restart records of each resource instance, and MUST delete that instance's older ones.
The runtime MUST record every restart, however quickly an instance is restarting.

> [!NOTE]
> A crash loop produces restart records fastest exactly when each attempt's exit status is the diagnostic, so the bound is per instance and applies to storage, not to recording.

## Instance retirement

Retiring a resource instance clears its active faults and then deletes its records.
The runtime MUST clear each active fault of the instance, emitting an event for each, as [FLT](faults.md#filing-and-clearing) specifies for a removed instance, before deleting any of the instance's records.
The runtime MUST delete the instance record together with its observations, its fault records and its autonomous operations log entries in one atomic step, leaving none of those records behind if any of them is deleted.

## Unscheduled instances

The runtime MUST retire each resource instance that has been `Unscheduled` for longer than the unscheduled instance retention, unless the instance is in its app's active desired state.
The runtime MUST count that time from the instance's last transition to `Unscheduled`, whatever it has recorded of the instance since without a further transition.
The runtime SHOULD look for such instances once per collection interval.

An app's active desired state is the [desired state](reconciliation.md#desired-state) the runtime computed from the app's definition in [steady state](reconciliation.md#steady-state): each singleton instance, and each instance a scaled group keeps.
A [stopped](../interface/app-control.md#resource-stop) singleton MUST count as part of its app's active desired state.
The active desired state of an app that is not installed, and has no lifecycle operation in progress, is empty.

The runtime MUST NOT retire an instance of an app whose active desired state it does not know.
Such apps include an app with a lifecycle operation in progress, an app that is uninstalling, an app whose desired state could not be computed, and an app the runtime could not load.

## Torn-down anonymous instances

Once the runtime has torn down an [anonymous](identity.md#anonymous-instances) instance and [forgotten its dynamic resource record](operations.md#completion), it MUST retire the instance when the unscheduled instance retention has passed since it last recorded an observation of it, whatever the instance's lifecycle state.
The runtime MUST NOT retire an anonymous instance under this section while it holds a dynamic resource record of the instance, or while the instance is one that [unscheduled instances](#unscheduled-instances) keeps for its app's desired state.

> [!NOTE]
> Nothing observes an anonymous instance after its lifecycle operation, shell session or gate check has torn it down, so its history can end before its removal was recorded, and its lifecycle state then never reaches `Unscheduled`.

## Demoted instances

When the desired state demotes a scaled instance to `Unscheduled`, or a deployment that has become scaled leaves a singleton instance behind, the runtime MUST retire that instance as soon as any of the following holds:

- it is [torn down](#instances-started-by-actions);
- it has no observations.

A failure to read the instance's observation history MUST NOT count as the instance having no observations.

## Instances started by actions

When an action starts a scaled group, the runtime MUST leave out of the group every instance whose observation history shows it torn down, and MUST allocate a fresh instance in place of each one left out.
An instance is torn down when its lifecycle state is `Unscheduled`, or when its most recent observation is one that moves an instance to `Unscheduled`.

For any `rt` call addressing a Deployment other than one starting it, the runtime MUST address every instance the Deployment has, whether torn down or not.

In steady state, the runtime MUST keep each scaled instance in its group, whatever its containers have done.

> [!NOTE]
> The instances an action leaves out are the ones retirement deletes, so an action's started instances and the runtime's retirements never name the same instance, and an action that starts between the runtime reading desired state and acting on it cannot have an instance deleted under it.
> In steady state, re-identifying a scaled instance would discard the restart records and observation history held against its identity.
