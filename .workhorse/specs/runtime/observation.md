---
id: OBS
---

# Observation

Applies to how the [runtime](../overview.md#runtime) inspects the [host](../overview.md#host) for the state of each resource instance, and records the result for lifecycle derivation and barriers.

## Observations

On each iteration of the [reconciliation loop](reconciliation.md#reconciliation-loop), the runtime MUST observe each resource instance by inspecting the host, and MUST timestamp each fact it observes.

## Failed observation

The runtime MUST treat an attempt to observe an instance as succeeding in full or failing in full.
The runtime MUST NOT report the partial results of a failed attempt as fact.
A failed attempt yields no facts.

The runtime MUST NOT treat a failed observation as evidence that an instance is absent.
In an iteration where an instance's observation failed, the runtime MUST NOT stop the instance, detect it as terminated, or tear it down on the strength of that observation, and MUST derive the instance's lifecycle state from its last successful observation.

A state that is observed but not recognised is evidence that the thing exists, and the runtime MUST NOT treat it as absence.

When an instance's observation has failed on 3 consecutive iterations, the runtime MUST file an [`observe_failed`](faults.md#workload-faults) fault.
The runtime MUST NOT file it for a single failed observation.

## Containers

For a Deployment or Job instance, the runtime MUST observe whether the instance's network exists, the state of its container, the state of the supervisor unit that runs it, the supervisor's count of restarts of that unit with how its last run ended, and the result of its healthcheck where one is declared.

| container state | meaning |
| --- | --- |
| missing | a successful query found no container |
| created | the container exists and has not started |
| running | the container is running |
| exited | the container has exited and has not been removed |
| present but indeterminate | the container exists in a state that corresponds to no lifecycle transition, such as one still shutting down |

The runtime MUST distinguish a unit the supervisor reports as starting, including one paused before an automatic restart, from one it reports as started, and both from one that has failed or that the supervisor has stopped restarting because it reached its start limit.

## Volumes

For a Volume instance, the runtime MUST observe whether the named volume exists.

If a named non-tmpfs volume exists but its storage is not of the backend of the [data directory](actuation.md#volume-storage), the runtime MUST report a backend mismatch and MUST NOT report the volume as present.

> [!NOTE]
> A plain directory found where the data directory is on the snapshotting volume store is a backend mismatch, as is a snapshottable volume found where it is not.
> A volume with a backend mismatch is replaced as [volume removal](actuation.md#volume-removal) specifies.

## Ingresses

For an Ingress instance, the runtime MUST observe whether the proxy is reachable.

For each [managed hostname](tls/certificates.md#managed-hostname), whether an app's ingress or a site ingress declares it, the runtime MUST observe the hostname's [certificate status](tls/certificates.md#certificate-status), and whether a usable certificate is [served](tls/certificates.md#served-certificate) for it.

Whether a usable certificate is served determines whether an [`rt.warm_certs`](../language/rt.md#certificate-warming) barrier is satisfied.

## Recording

After each observation pass, the runtime MUST record the facts it observed in the [world observation history](history.md#world-observation-history), from which lifecycle states are derived and barriers decided.
The runtime MUST NOT treat a fact as recorded unless recording it succeeded.
Within one run, the runtime MUST NOT record a fact again for an instance while it is unchanged since it was last recorded.
The runtime MUST record a fact again whenever it differs from the fact last recorded for the instance, including a healthcheck result that changes back to a value recorded earlier.

When it builds the routes of a Service whose desired state is not `Unscheduled`, the runtime MUST record the Service's network as created.
It MUST also record whether each of the Service's [routing pools](lifecycle.md#routing-pool) holds at least one backend at that time.
The runtime MUST record an ingress whose desired state is not `Unscheduled` as configured and ready only after a proxy configuration that includes it has been [applied](reconciliation.md#applying-absolute-state) successfully.
For a resource whose desired state is `Unscheduled`, the runtime MUST record that it was sent the stop, and the removal and cleanup of its network or ingress.
The runtime MUST record these of an ingress only after a proxy configuration that leaves it out has been applied successfully.
The setting up of a Service's network or of an ingress and its removal each differ from the fact last recorded when they follow one another, so the runtime MUST record each of them every time the instance goes from one to the other.

When the host accepts the start of a Deployment or Job instance, the runtime MUST record the start against the instance, and MUST record it after the facts it observed of that instance in the same iteration.
The runtime MUST record every such start, and MUST record afresh whatever it next observes of the instance, whether or not it differs from what was recorded before the start.

> [!NOTE]
> The facts observed in that iteration describe the host before the start.
> Recorded after it, they would read as the end of the [run](lifecycle.md#runs) it began.
