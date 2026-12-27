---
id: LCY
---

# Resource lifecycle

Applies to the [lifecycle states](../overview.md#lifecycle-state) of [resource](../overview.md#resource) instances and how the [runtime](../overview.md#runtime) derives them.

## Lifecycle states

A resource instance's lifecycle state is one of the following.

| state | meaning |
| --- | --- |
| `Pending` | The instance is in the [desired state](../overview.md#desired-state), and nothing has yet been done to realise it. |
| `Scheduled` | The instance's underlying primitives exist, and it is not yet operational. |
| `Running` | The instance is operational, and has not yet been confirmed ready. |
| `Ready` | The instance is operational, and meets the readiness criteria that apply to its kind. |
| `Terminating` | The runtime has initiated the instance's termination, and the instance has not yet stopped. |
| `Terminated` | The instance has stopped. |
| `Unscheduled` | The instance's underlying primitives have been cleaned up. |

Lifecycle states apply to instances of deployments, jobs, services, ingresses, volumes and external volumes.
Each such instance MUST be in exactly one lifecycle state at any time.

## Transitions

An instance's lifecycle state MUST advance only in the order `Pending`, `Scheduled`, `Running`, `Ready`, `Terminating`, `Terminated`, `Unscheduled`, except as this section permits.

An instance MAY skip states.

> [!NOTE]
> A container that exits by itself moves from `Running` or `Ready` directly to `Terminated`, without passing through `Terminating`.

A container MAY return from `Ready` to `Running`, as [containers](#containers) specifies.
A service MAY return from `Ready` to `Scheduled`, as [services](#services) specifies.

An instance in `Terminated` or `Unscheduled` that is observed being set up or running again MUST begin a new cycle from `Pending`.

## Derivation

Except for an [external volume](#external-volumes), the runtime MUST derive each instance's lifecycle state, and the time of its last transition, from the instance's [world observation history](history.md#world-observation-history) alone.
The runtime MUST be able to re-derive any instance's current lifecycle state from that history at any time.
The runtime MUST NOT keep a lifecycle state that cannot be re-derived from the history.

The runtime MUST NOT treat a failure to read an instance's observation history as an empty history.
While the runtime cannot read an instance's observation history, the instance's lifecycle state is undetermined.
The runtime MUST NOT decide a [barrier](../overview.md#barrier) on an instance whose lifecycle state is undetermined.
The runtime MUST NOT emit a [`ResourceStateChanged`](../interface/events.md#fault-and-resource-events) event for an instance whose lifecycle state is undetermined.
In an iteration of the [reconciliation loop](reconciliation.md#reconciliation-loop) in which an instance's lifecycle state is undetermined, the runtime MUST NOT act on that instance.

## Containers

The lifecycle states of a deployment or job instance have these meanings.

| state | meaning |
| --- | --- |
| `Scheduled` | The runtime has started the instance and the host has accepted it, the container's image pull has started, or the container has been created. |
| `Running` | The container's process is executing. |
| `Ready` | The container is running and, if it declares a [healthcheck](../language/deployment.md#health-checks), the healthcheck is passing. |
| `Terminated` | The container's process has exited, with an exit code. |
| `Unscheduled` | The container has been removed. |

A container with no declared healthcheck MUST become `Ready` as soon as it is `Running`.
A container with a declared healthcheck MUST stay `Running` until a passing healthcheck is observed.

A `Ready` container observed unhealthy MUST return to `Running`.
A later healthy observation MUST return it to `Ready`.

### Runs

A run of a deployment or job instance is one execution of its container.
An instance's latest run begins at the later of the last start the runtime [recorded](observation.md#recording) for it and the last observation of its container running, or at the first observation of its container having exited where neither is on record.
An instance with none of these on record has not run.

The runtime MUST decide how an instance's latest run ended only from the observations recorded since that run began.
The runtime MUST NOT report an outcome for an instance that has not run.

Between a start and the first observation of the container it sets up, the instance MUST stay `Scheduled` while its container is missing, until the supervisor also reports that its unit has ended.

> [!NOTE]
> The iteration that starts an instance observes it missing beforehand, and a later one can find it missing still, while the supervisor sets its container up.
> Neither absence is the end of a run.

## Services

The lifecycle states of a service instance have these meanings.

| state | meaning |
| --- | --- |
| `Scheduled` | The service's network plumbing exists. |
| `Ready` | Traffic can be answered: at least one of the service's [routing pools](#routing-pool) holds a backend, or the service has no routing pool and declares a [redirect route](../language/http-service.md#route-redirects). |
| `Terminated` | The service's network plumbing has been torn down. |
| `Unscheduled` | The service's network plumbing has been cleaned up. |

A `Ready` service that comes to meet neither condition of `Ready` MUST return to `Scheduled`.
A later observation that it meets either MUST return it to `Ready`.

> [!NOTE]
> A route bound only by a Job has a backend only while the Job runs, so waiting on every pool would leave such a service short of `Ready`.

## Routing pool

A routing pool is the set of running backends that receive one kind of a service's traffic.
An [HTTP service](../language/http-service.md#http-service) has a routing pool for each route a pod binds, of the pods that bind the route.
Any other service has one for each of TCP and UDP that a pod binds it for, of the pods that bind it for that protocol.

While the app's [desired state](reconciliation.md#desired-state) holds the service `Unscheduled`, each of its pools MUST be empty.
The runtime MUST compose each pool of any other service from the backends running at the time, as follows.
If at least one of the running backends that belong to the pool is currently observed healthy, the pool MUST hold exactly those currently observed healthy.
Otherwise, the pool MUST hold every running backend that belongs to it, and, where there is one, the runtime MUST file a [`service_degraded`](faults.md#ingress-and-service-faults) fault.

A backend with no declared healthcheck MUST count as healthy while it is running.
A backend whose declared healthcheck has not yet passed, such as one in its start period, MUST count as not healthy.

> [!NOTE]
> The pool prefers healthy backends and falls back to any running backend, so a pool of a service that is not stopped always has a backend to send traffic to while one is running.

## Ingresses

The lifecycle states of an ingress instance have these meanings.

| state | meaning |
| --- | --- |
| `Scheduled` | The ingress's configuration has been submitted to the proxy. |
| `Ready` | Proxy configuration including the ingress has been applied. |
| `Terminated` | The ingress's configuration has been removed. |
| `Unscheduled` | The ingress's configuration has been cleaned up. |

## Volumes

The lifecycle states of a volume instance have these meanings.

| state | meaning |
| --- | --- |
| `Ready` | The volume exists on the host, its declared writes were applied when its storage was created, and it is available for mounting. |
| `Terminated` | The volume has been removed. |
| `Unscheduled` | The volume has been cleaned up. |

A volume MUST move to `Ready` as soon as it is observed to exist on the host, without stopping at `Scheduled`.

## External volumes

The runtime manages an external volume's lifecycle state entirely itself.
An external volume MUST be `Ready` as soon as the desired state holds it `Ready`, and `Unscheduled` as soon as the desired state holds it `Unscheduled`.
An external volume's lifecycle state MUST NOT depend on whether a mapping exists for it.
The runtime MUST derive an external volume's lifecycle state from the desired state, and MUST NOT record observations of it.

> [!NOTE]
> A missing mapping is reported by the [`external_volume_not_mapped`](faults.md#workload-faults) fault.
