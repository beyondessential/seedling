---
id: PGDA
---

# Postgres databases on clusters

Applies to how the [runtime](../../overview.md#runtime) allocates the names and passwords of apps' [Postgres databases](../../language/postgres.md#postgres-database), maps them to [Postgres clusters](clusters.md#postgres-cluster), creates and keeps them there, and holds and adopts them.

## Terminology

### Database mapping

The binding of one app's Postgres database to the cluster on which it lives.

### Held database

A database the runtime keeps on a cluster, set aside under names of its own with its roles unable to log in, after its app stopped using it.

### Adoption

The runtime taking over, as an app's Postgres database, a database and roles an operator placed on a cluster under that Postgres database's [recorded names](../../language/postgres.md#recorded-names).

## Allocation

The runtime MUST allocate a Postgres database's recorded names, and generate its roles' passwords, in the first commit that makes the resource graph of an evaluation declaring the database or the role the app's current one, whether or not that commit records a [generation](../generation.md#generation-numbers).
An evaluation of a definition that declares a Postgres database or role with no recorded names MUST give it proposed names and a proposed password, which become its recorded names and password only when that commit records them.
An evaluation whose resource graph does not become the app's current one, such as one that plans a change or checks a definition, MUST discard its proposals.
At that commit, checking that each proposed name is free and taking it MUST be one indivisible step.
Where a proposed name was taken meanwhile, the runtime MUST reject a request's change with `requirements_invalid`, naming it, and leave the app's generation as it was.
Where a proposed name of an evaluation the runtime made of its own accord was taken meanwhile, the runtime MUST evaluate the definition again with fresh proposals.

> [!NOTE]
> The runtime evaluates an installed app's definition again of its own accord, such as when a [host constant](../../language/constants.md#determining-host-constants) is determined or the app's seed rotates, and acts on the result without recording a generation.
> A database or role such an evaluation first declares would otherwise get a new password at every evaluation, and its workloads' connection details would keep changing.

The runtime MUST keep a Postgres database's recorded names and passwords for as long as the app is registered, whether or not its definition still declares the database or the role.
The runtime MUST discard them when it [deregisters](../app-teardown.md#deregistration) the app, other than those a held database keeps.

A recorded name MUST be built from the app's name, the Postgres database's name and, for an additional role, the role's name, lowercased, with each character other than a lowercase ASCII letter, ASCII digit or `_` replaced by `_`, and shortened to fit PostgreSQL's identifier limit.
Where the name so built is taken, the runtime MUST add a suffix that makes it free.
A database name is taken when it is a recorded database name, held databases' included, or one proposed earlier in the same evaluation, and a role name when it is a recorded role name, held databases' included, or one proposed earlier in the same evaluation.
The runtime MUST NOT allocate a [reserved](../identity.md#reserved-names) Postgres role or database name.

A role's password MUST hold at least 128 bits drawn from a cryptographically secure random number generator, in characters that need no encoding in a connection URI.
The runtime MUST protect a password at rest as it protects [stored secret parameters](../secrets.md#storage).

> [!NOTE]
> Database and role names are shared by every app on a cluster, and an app's name and a database's name together can be longer than PostgreSQL allows, so a name built from them alone could meet another.
> Allocating the names before any mapping means a workload's connection details never wait on an operator, and do not change when the database moves.

## Declarations

What an app's definition declares of its Postgres databases, their roles, extensions, connection bounds, ports and minimum major versions, the runtime MUST take from the latest successful evaluation of the app's current definition, and MUST record durably with it.
While the definition fails to evaluate, or its evaluation is withheld by a [breaker](../engine-limits.md#breakers), the runtime MUST go on acting on what it recorded.
A failed or withheld evaluation MUST NOT stop a role from logging in, hold a database, or make a mapping count as unmapped.

> [!NOTE]
> A definition that fails to evaluate says nothing about which databases and roles the app uses, so the last known declarations stand, as they do for an app's [Canopy applications](../canopy-reporting.md#canopy-applications-of-an-app).

## Mappings

An operator maps an app's Postgres database to a cluster.
A Postgres database has at most one mapping, whether or not it is live.
Checking that a Postgres database has no mapping and mapping it MUST be one indivisible step, as MUST checking that no mounting instance runs and removing or changing a mapping.
The runtime MUST reject a mapping to a cluster whose major version is older than the Postgres database's [minimum](../../language/postgres.md#builder-methods).
The runtime MUST reject a mapping, or a change of mapping to another cluster, that would take the target cluster below sustaining the sum of the connection minimums of the Postgres databases mapped to it, naming the cluster, how many connections it can sustain and that sum.
The runtime MUST reject a request that changes an app's declarations, by registering or updating its definition or changing its parameters, where the new declarations would take any cluster below sustaining that sum, naming each such cluster.
Checking that a cluster can sustain the connection minimums and making the change that adds to them MUST be one indivisible step.
The runtime MUST limit the connections to each live Postgres database, across all of its roles, to the connection maximum its definition declares.
A definition that raises the minimum above its mapped cluster's major version leaves the database not ready, as [readiness](#readiness) specifies, until it is remapped or the cluster upgraded.
The runtime MUST keep a mapping whose Postgres database the app's definition no longer declares, as it keeps an [external mapping](../site-resources.md#external-mappings) whose target stops existing, and MUST treat the database as unmapped meanwhile.

A Postgres database is live while it is mapped, its app's [install phase](../../overview.md#install-phase) is `Installed` or an install of the app is in progress, and its app's definition declares it.
The runtime MUST create a live Postgres database on its cluster, unless the mapping adopted or restored one:

- a database under the recorded database name, owned by the owner role;
- the owner role and each additional role, under their recorded names, each able to log in with its password;
- each extension the definition declares, in that database, created by a superuser.

The runtime MUST NOT create a database or role under a recorded name that the cluster already holds and the runtime has not recorded as that Postgres database's.
Instead, it MUST leave the database not ready, holding the [`postgres_database_not_ready`](../faults.md#app-faults) fault, until an operator adopts it or removes the object.

After each mapping is created, removed or changed, the runtime SHOULD begin a [reconciliation loop](../reconciliation.md#reconciliation-loop) iteration without waiting for the next one to fall due.
The runtime MUST emit an [event](../../interface/events.md#postgres-events) and record an [audit log](../audit-log.md#entries) entry when a mapping is created, removed or changed, and when a held database is created, dropped or restored.

### Readiness

A live Postgres database is ready when its database and every role its app's definition declares exist on its cluster under their recorded names, each role logs in with its recorded password, every extension the definition declares is created in the database, the cluster runs a major version no older than the database's minimum, and the cluster is running.
The runtime MUST keep each live Postgres database ready, creating what its definition declares as the definition changes, and MUST create nothing on a cluster for a Postgres database that is not live.
While a live Postgres database is not ready, the runtime MUST hold the `postgres_database_not_ready` fault for it, naming why.

When the definition no longer declares an additional role, the runtime MUST stop the role from logging in and keep it, and MUST let it log in again if the definition declares it again.
When the definition no longer declares an extension, the runtime MUST leave the extension in the database.

> [!NOTE]
> A role can own objects and an extension can have objects that depend on it, so dropping either could take app data with it.

### Roles

The owner role MUST own the database and MUST NOT be a superuser.
A role of an app's Postgres database MUST NOT be able to create roles or databases, nor connect to any database on the cluster other than its own.

### Removing a mapping

The runtime MUST reject the removal or the change of a mapping while any instance of a pod that mounts the Postgres database is running.
Removing a mapping MUST hold the database, where one exists on the cluster.
Only a database the runtime has recorded as the Postgres database's counts as existing: one placed under its recorded name and never adopted is left as it is.
The runtime MUST determine whether one exists before it removes the mapping, and MUST reject the removal while it cannot.

### Remapping

An operator MAY change a mapping to another cluster only by adoption.
The runtime MUST reject the change unless the target cluster meets [adoption](#adoption-of-placed-databases)'s precondition.
On the change, the runtime MUST adopt the target's database as adoption specifies, and MUST hold the database on the previous cluster.

> [!NOTE]
> Moving a database's data between clusters is the operator's to do, by hand or by restoring a backup; the runtime only checks that what it is to take over is there, and takes it.

### Adoption of placed databases

An operator MAY create a mapping by adoption, where the cluster already holds a database under the Postgres database's recorded name that the runtime has not recorded.
The runtime MUST reject an adoption unless the cluster holds a database under the recorded database name, and neither that database nor a role under one of the recorded role names is recorded as another Postgres database's.

On adoption, the runtime MUST:

- record the database, and the roles under the recorded role names, as the Postgres database's;
- create each declared role the cluster lacks;
- bring each of the Postgres database's roles into line with [roles](#roles), removing any attribute or privilege that rule forbids;
- make the owner role own the database and every object in it;
- set each role's password to its recorded password;
- create each declared extension.

A declared extension the cluster cannot yet supply MUST NOT reject an adoption or a [restore](#held-databases): the database stays not ready, as [readiness](#readiness) specifies, until the cluster can supply it.

> [!NOTE]
> A cluster gains an extension only once a database declaring it is mapped to it, so refusing the mapping for want of the extension would leave no way forward.

> [!NOTE]
> A database placed from another host can hold objects owned by roles of that host, and a placed role can carry privileges an app's role never has, so adoption takes them over on the same terms as a database the runtime created.

## Held databases

The runtime MUST hold a Postgres database's database on its cluster when its app is [uninstalled](../app-teardown.md#teardown), when an operator removes or changes its mapping, and when the app is [deregistered](../app-teardown.md#deregistration).
The runtime MUST NOT hold it when the app's definition merely stops declaring it, but MUST stop each of its roles from logging in until the definition declares it again.

To hold a database, the runtime MUST first record the held database durably, with the app, the Postgres database's name, the cluster it is on, each of its roles with the declared name it had, the names allocated for the held database and its roles, why it is held and when, and only then stop each of its roles from logging in, end the sessions connected to it, and rename the database and each role to the held database's names.
The names allocated for a held database and its roles MUST be free among recorded names and on its cluster.
Where a hold is for an unmapping or a remapping, the runtime MUST record the held database and the removal or change of the mapping in one commit, and where the renaming fails MUST undo both in one commit.
While a hold has not finished, the runtime MUST create nothing on that cluster under the Postgres database's recorded names.
Where the cluster holds the Postgres database's roles but not its database, a hold MUST drop those roles rather than hold them.
A hold MUST fail while the cluster is not running.
Where the renaming fails, the runtime MUST rename back what it renamed, let the roles log in again, remove the held database's record, and fail the operation that needed the hold, leaving it as it was.
When the runtime starts and finds a held database recorded whose renaming it did not record as finished, it MUST finish the renaming.

A failed hold fails an unmapping, a remapping or a deregistration, which the runtime MUST reject or leave undone.
An uninstall MUST NOT complete while a hold it needs has not succeeded: the runtime MUST retry the hold, with a wait that starts at one minute, doubles with each consecutive failure and is capped at one hour, as soon as the cluster accepts connections again, and MUST hold the [`postgres_hold_failed`](../faults.md#app-faults) fault for the Postgres database until it succeeds.
An uninstall no longer needs a hold once the Postgres database's mapping is removed with its cluster's [deletion](clusters.md#cluster-deletion).
The next time the Postgres database is live on a cluster other than by a restore, the runtime creates a new database for it under its unchanged recorded names.
The runtime MUST NOT drop a held database until an operator confirms it.
Dropping a held database MUST drop its roles with it, and discard its record.
The runtime MUST record that a drop has begun before it starts it, MUST reject a restore of that held database from then on, and MUST finish the drop when it next can, after a restart included.

An operator MAY restore a held database into a Postgres database of the same app and name that is not mapped, by mapping that Postgres database to the held database's cluster with the held database named.
The runtime MUST reject a restore, naming the object and changing nothing, while the cluster holds a database or role under one of the Postgres database's recorded names.
On a restore, the runtime MUST rename the held database and every one of its roles to the Postgres database's recorded names, allocating a recorded name for a role that has none, adopt them as [adoption](#adoption-of-placed-databases) specifies, and discard the held database's record.

The runtime MUST retry work on a recorded held database that it did not record as finished, a renaming, a restore and a drop alike, with a wait that starts at one minute, doubles with each consecutive failure and is capped at one hour, as soon as the cluster accepts connections.
Where five consecutive attempts at that work fail, the runtime MUST file the [`postgres_held_database_stalled`](../faults.md#app-faults) fault for the held database, and MUST go on retrying at the capped wait.
The runtime MUST NOT file it for a hold an uninstall waits on, which [`postgres_hold_failed`](../faults.md#app-faults) covers.

> [!NOTE]
> That fault is against the cluster's key rather than the held database's app, so it outlives the uninstall or deregistration that most often leaves a held database with work to finish, and an operator sees the stuck work whether or not the Postgres database is mapped again.

> [!NOTE]
> A held database keeps its data on its cluster, as a held volume keeps an app volume's, so an uninstall or a mistaken unmapping loses nothing until an operator confirms it.
