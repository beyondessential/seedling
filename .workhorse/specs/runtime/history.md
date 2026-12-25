---
id: HIST
---

# Runtime history

Applies to the records the [runtime](../overview.md#runtime) keeps of its observations of a [host](../overview.md#host) of the operations it performs there, and of the events it publishes.

## Terminology

### World observation history

The timeline of observations the runtime has recorded about each resource instance.

### Autonomous operations log

The record of the operations the runtime has performed on a host without direction from an action closure.

### Action execution log

The record, in order, of the runtime calls each [lifecycle operation](../overview.md#lifecycle-operation)'s action closure has made.

### Operation provenance

The observations and the rule that caused the runtime to perform an autonomous operation.

### Event history

The record of the [events](../interface/events.md#event-objects) the runtime has published, kept for clients to read back.

## Durability

The runtime MUST store the world observation history, the autonomous operations log, the action execution log and the event history durably.
Every record MUST survive a restart of the runtime, including one after unexpected termination or loss of power to the host.
A write that changes several records together MUST be atomic.

Writers of these records follow the [database](infrastructure.md#database) rule on shared records.

## Observations

The runtime MUST record each observation in the world observation history against the [resource instance](identity.md) it concerns.

| member | meaning |
| --- | --- |
| time | when the runtime recorded the observation |
| instance | the identity of the resource instance observed: its resource type, its name, and its instance identifier |
| kind | the kind of observation, such as a container's status, a process exit, a healthcheck result or network reachability |
| payload | the observed value |

Every observation MUST correspond to a check the runtime made, an event it received, or an action it took on the host.
The runtime MUST NOT record an observation it has not made.

Observations recorded in one iteration of the [reconciliation loop](reconciliation.md#reconciliation-loop) MAY share a time.
The runtime MUST order an instance's observations by time, and observations with equal times in the order it recorded them.

> [!NOTE]
> [Lifecycle derivation](lifecycle.md#derivation) is sensitive to the order of observations, so an order left to storage would make it non-deterministic for an instance with several observations in one iteration.

## Autonomous operations

The runtime MUST record each operation it performs without direction from an action closure in the autonomous operations log.

| member | meaning |
| --- | --- |
| time | when the runtime recorded the operation |
| instance | the resource instance the operation affected |
| operation | the operation performed, such as starting a container or rebuilding ingress configuration |
| provenance | its operation provenance |
| outcome | success, failure with details, or interrupted; absent while the operation is in progress |

An entry's operation provenance MUST identify the observations that triggered the operation and the rule that applied.

> [!NOTE]
> Examples of operation provenance: "Container exited (observation at T), OnTerminate policy is Recreate."; "Observed 1 running instance, scale requires 2."; "Ingress controller unreachable (observation at T), rebuilding configuration."

When the runtime starts, it MUST complete every entry still in progress with the outcome interrupted, before it performs any autonomous operation.
The runtime MUST NOT record an interrupted operation as a success or as a failure, since its real outcome is unknown.

The runtime MUST detect repeated operations of one kind on one resource instance from the autonomous operations log, and MUST back off between them.
The delay between repetitions MUST grow with each repetition, up to a bounded maximum.
The back-off MUST prevent a tight loop, such as restarting at full speed a container that exits immediately after starting.

## Action calls

The runtime MUST record in the action execution log each runtime call a lifecycle operation's action closure makes, in the order the closure makes them.

| member | meaning |
| --- | --- |
| time | when the runtime recorded the call |
| operation | the identity of the lifecycle operation |
| position | the call's position in the closure's sequence of calls |
| call | the `rt` method called, such as `start`, `stop` or `warm_certs`, and the resources it named, or `Action.invoke` |
| invocation | for an `Action.invoke` call, the called action's name and the [param map](../language/action.md#param-map) its closure receives |
| barriers | each [barrier](suspension.md#barriers) the call reached: its resources, the lifecycle state it requires, and its deadline |
| satisfied | for each barrier, whether it has been satisfied |

An entry for a call that acts on the host also holds whether the call was begun or completed, and the values [side-effecting calls](suspension.md#side-effecting-calls) lists for it.
A barrier's record also holds when the barrier began to wait, as [barrier anchoring](suspension.md#barrier-anchoring) specifies.

Before [`Action.invoke()`](../language/action.md#action-invocation) runs the called closure, the runtime MUST record an entry for the invocation holding the called action's name and the param map its closure receives.
The entry MUST protect each value in that map that is a secret param's, or that contains a [sensitive value](secrets.md#sensitive-value) of the app or the operation, as [secret storage](secrets.md#storage) protects a secret parameter's value.
It MUST match the map's values as [matching](secrets.md#matching) specifies.
Replay of that entry is specified by [sub-action parameters](operations.md#sub-action-parameters).

The action execution log MUST hold enough to [replay](suspension.md#replay) an interrupted lifecycle operation from its beginning and fast-forward to the point of interruption.

## Published events

The runtime MUST record in the event history every event it publishes on the [event feed](../interface/events.md#event-types), other than an `EventsDropped` event written to one subscriber, and keep it until [garbage collection](garbage-collection.md#retention) deletes it.
Each event MUST be recorded as the event feed carries it, masked as [responses and events](secrets.md#responses-and-events) requires.
An event whose app's [sensitive values](secrets.md#sensitive-value) cannot be read is an event the runtime cannot record.
Deregistering an app MUST NOT remove its events from the event history.

The runtime MUST NOT delay or withhold an event from the event feed, or block or stop, because it fails to record the event.
While it cannot record events, the runtime MUST hold an [`event_history_unavailable`](faults.md#reporting-faults) fault, and MUST try again with each later event.
When it next records an event after failing to record others, the runtime MUST first record an `EventsDropped` event in the event history, whose `skipped` gives the number that went unrecorded where the runtime knows it.

> [!NOTE]
> The [audit log](audit-log.md) holds the same events and is the lasting record of them.
> Its rotation belongs to the host, so the runtime keeps a copy of its own to answer clients from.
