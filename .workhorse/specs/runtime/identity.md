---
id: IDN
---

# Resource identity

Applies to how the [runtime](../overview.md#runtime) identifies resource instances, and to the names it reserves for itself in namespaces [operators](../overview.md#operator) also use.

## Borrowed terms

| term | meaning |
| --- | --- |
| UUID | A 128-bit universally unique identifier, [RFC 9562](https://www.rfc-editor.org/rfc/rfc9562). |

## Terminology

### Instance ID

A 128-bit identifier that the runtime assigns to one resource instance and never changes.

### Display name

The human-readable name of a resource instance, used where the instance appears on the host and to operators.

## Instance identity

The runtime MUST assign each resource instance an identity that stays the same across iterations of the [reconciliation loop](reconciliation.md#reconciliation-loop) and across runtime restarts.
An instance's identity consists of:

| member | meaning |
| --- | --- |
| instance ID | assigned when the instance is created and never changed |
| app | the name of the [app](../overview.md#app) the instance belongs to |
| resource type | the kind of [resource](../overview.md#resource) the instance realises |
| resource name | the resource's name, absent for an anonymous resource |
| variant | the one instance its resource keeps, or one of several the runtime holds of it at once |

The runtime MUST derive an instance's display name when it creates the instance, and MUST store it with the identity.
A stored display name MUST NOT change.
Two instances the runtime holds at the same time MUST NOT share a display name.
Where a display name carries a suffix derived from the instance ID, the suffix MUST be the first eight hexadecimal digits of the instance ID.

The runtime MUST match an instance by its recorded identity, never by the shape of its display name or of any name derived from it.

The runtime MUST record an instance's identity before it records anything it observes of the instance.
The runtime MUST NOT drop an instance's identity on the ground that it already holds an instance of the same resource.

## Scaled instances

A scaled resource, such as a Deployment with `scale(N)`, has N instances.
Each instance MUST have its own instance ID, chosen at random, so that identifiers imply no order or position.

## Anonymous instances

An anonymous resource MUST receive an identity that is stable for the resource's lifetime and cannot equal the identity of a named resource.
The display name of an anonymous Deployment, Job or Service instance MUST carry the suffix derived from its instance ID.

## Job instances

The instance ID of a Job instance depends on what started it:

| Job | instance ID |
| --- | --- |
| the instance [steady state](reconciliation.md#steady-state) holds of a Job declared at the top level of a definition (static) | a random UUID chosen when the instance is created |
| one started inside an action closure (dynamic) | the name-based UUID, version 5 per [RFC 9562](https://www.rfc-editor.org/rfc/rfc9562), with the [lifecycle operation](../overview.md#lifecycle-operation)'s ID as namespace and `job:<name>` as name |
| the target of a shell `attach()` | a random UUID chosen when `attach()` is called |

A Job declared at the top level and started inside an action closure has an instance for that operation as well as the instance steady state holds of it, and the runtime MUST record both.
The runtime MUST NOT hold either of them in place of the other.

> [!NOTE]
> A static Job's instance ID is recorded with its identity, so the Job keeps the one instance across iterations and restarts, and no two Jobs on a host share an ID.
> A dynamic Job instance keeps its identity within one lifecycle operation, including across replay passes, while separate operations, and separate shell sessions, get distinct instances of the same Job.
> Each run of the Job is held against the instance that ran it, so [retiring](garbage-collection.md#unscheduled-instances) an operation's instance leaves the Job's own untouched.

## Reserved names

The runtime grants itself these names in namespaces operators also use:

| namespace | reserved | held for |
| --- | --- | --- |
| site ingress names | `tailscale` | the site ingress of the [Tailscale discovery provider](site-resources.md#tailscale-discovery) |
| app names | `infra` | the [resource-control group](priority.md#resource-control-groups) of the runtime's infrastructure |
| app names | `seedling` | faults about the runtime's own reporting, as [FLT](faults.md#fault-records) specifies |
| Postgres role names | `postgres`, `seedling`, and every name beginning `pg_` | each [cluster](postgres/clusters.md)'s superuser and the roles the runtime keeps for itself, and the roles PostgreSQL reserves |
| Postgres database names | `postgres`, `template0` and `template1` | the databases PostgreSQL creates in every cluster |
| [exposed service](../mesh/services.md#exposed-services) names | every name beginning `seedling-` | the mesh's [built-in services](../mesh/services.md#built-in-services) |
| external volume mapping names | every name beginning `seedling-op-` | [operation-scoped volume bindings](operations.md#operation-scoped-volumes) |

The runtime MUST reject every operation that would bring a site volume, site ingress, external volume mapping, exposed service or app into being under a reserved name, including each operation that [site volume names](site-resources.md#site-volume-names) lists, and MUST NOT allocate a reserved name to a [Postgres database](postgres/databases.md#allocation) or role.
The runtime MUST NOT reject an update, rename or deletion of an object because its name is reserved.

A component that deletes, disables or replaces objects it considers its own MUST identify them by the ownership the runtime recorded, whatever they are named.
A discovery provider MUST NOT disable or replace a manual site ingress.
