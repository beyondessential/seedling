---
id: PGCL
---

# Postgres clusters

Applies to the PostgreSQL servers the [runtime](../../overview.md#runtime) runs on a [host](../../overview.md#host) for apps' [Postgres databases](../../language/postgres.md#postgres-database): how operators create and delete them, the images and extensions they run, their versions and upgrades, their settings, and how they are reported to Canopy and backed up.

## Borrowed terms

| term | meaning |
| --- | --- |
| major version, minor version | the first and second components of a PostgreSQL version number, as [PostgreSQL's versioning policy](https://www.postgresql.org/support/versioning/) defines |
| superuser | a PostgreSQL role that bypasses every permission check, as [PostgreSQL](https://www.postgresql.org/docs/18/role-attributes.html) defines |
| extension image | a container image holding one PostgreSQL extension's files, laid out as CloudNativePG's [image volume extensions](https://cloudnative-pg.io/docs/current/imagevolume_extensions) define |
| backup source, instance | a backup type with an optional instance that a machine agent registers, as Canopy's [device backups](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/backup.md#capabilities) (BAK) define |

## Terminology

### Postgres cluster

A PostgreSQL server the runtime runs on a host under a name an operator gives it, holding the Postgres databases mapped to it.

### Cluster key

`_postgres/` followed by the cluster's name, the name by which the runtime files a cluster's faults and reports it to Canopy.

### Extension catalog

The host's list of extension images, each naming an extension and a major version.

### Budget weight

A positive number setting a cluster's part of the host's resources for PostgreSQL, against the other clusters' weights.

## Clusters

The runtime MUST create and delete clusters only on operator commands.

An operator creates a cluster with a name, a major version, and optionally a base image and a budget weight.
A cluster's name follows the [name rules](../../language/overview.md#names), and no two clusters on a host share a name.
A cluster's name MAY be the name of an app: the runtime MUST keep clusters apart from apps, listing and managing them through the [Postgres methods](../../interface/postgres.md) and never as apps.
The major version MUST be 18 or later.
A new cluster holds no Postgres databases.

The runtime MUST keep each cluster running while it exists, restarting it after a failure as it restarts an app's [Deployment](../../language/deployment.md) instance, with the same [crash-loop detection](../autonomous.md#crash-loop-detection).
The runtime MUST store a cluster's data as a [snapshottable volume](../actuation.md#volume-storage) where the [data directory](../actuation.md#data-directory) is on the host's snapshotting volume store.

The runtime MUST file each fault about a cluster against the app name that is its cluster key, as [FLT](../faults.md#fault-records) specifies.
The runtime MUST emit an [event](../../interface/events.md#postgres-events) and record an [audit log](../audit-log.md#entries) entry when an operator creates, deletes, upgrades or restarts a cluster, or changes its version, base image, budget weight or settings.

> [!NOTE]
> A cluster's key holds a character no app name can, so a cluster named like an app never shares that app's faults or its Canopy application.

### Reaching a cluster

The runtime MUST let a pod reach a cluster only through the mount of a Postgres database mapped to it, as [PGDB](../../language/postgres.md#mounting) specifies.
The runtime MUST NOT make a cluster reachable from outside the host.
The runtime MUST NOT give a cluster's superuser credentials to any app.

### Cluster deletion

The runtime MUST reject the deletion of a cluster while any app's Postgres database is [mapped](databases.md#mappings) to it.
When it deletes a cluster, the runtime MUST stop it and [hold](../actuation.md#held-volumes) its data as a held volume, with the app name that is its cluster key.
The cluster's [held databases](databases.md#held-databases) go with that data, and the runtime MUST discard their records.

## Images

A cluster runs a base image, an image of PostgreSQL itself, at the version the operator sets.
The runtime MUST ship, for each major version from 18, the image of the latest minor version it knows of, from the official PostgreSQL images or CloudNativePG's minimal images.
A cluster created without a base image MUST run the shipped image for its major version.
An operator MAY set a cluster's base image to another image of the same major version, such as a newer minor version or an image carrying extensions.
The runtime MUST reject a base image whose PostgreSQL major version is not the cluster's.
After a base image changes, the runtime MUST restart the cluster on it.

The runtime MUST report a cluster whose base image runs an older minor version than the shipped image for its major version as behind, naming the shipped minor version.

The runtime MUST check a cluster's base image and the extension images it runs against the [registry allowlist](../../language/container.md#registry-allowlist), as for an app's images, and MUST hold the [`disallowed_registry`](../faults.md#app-faults) fault against the cluster's key while any of them is outside it.
[Pins](../images.md#pins) apply to a cluster's images as to an app's.

### Extensions

The runtime MUST ship an extension catalog entry for each extension image it offers, from CloudNativePG's extension images, for each major version from 18.
An operator MAY add an entry to the host's extension catalog, or replace a shipped one, and MAY remove an entry the operator added, which brings back the shipped entry it replaced, if any.

A cluster has an extension when its base image holds the extension, or when the extension catalog names an image of the extension for the cluster's major version.
The runtime MUST make available to a cluster each extension image a Postgres database mapped to it needs and its base image does not hold, and no other.
An extension image MUST match the cluster's major version, the operating system distribution of its base image, and the host's architecture.

When a Postgres database mapped to a running cluster needs an extension image the cluster does not run, the runtime MUST restart the cluster with that image added.

> [!NOTE]
> A restart interrupts every app on the cluster, which is why an app's extensions are made available when it is mapped rather than added to every cluster up front.

## Settings

The runtime MUST compute each cluster's PostgreSQL settings from its part of the host's memory and processors, giving the values bestool's PostgreSQL tuning gives a server with those resources.
A cluster's part is its budget weight divided by the sum of the weights of every cluster on the host.
A cluster created without a budget weight has a weight of 1.
An operator MAY set a cluster's budget weight.

> [!NOTE]
> Giving bestool's values keeps a cluster's tuning in step with the hosts bestool tunes, and keeps bestool's own tuning check passing against it.
> Equal weights split the host evenly, which is the expected arrangement; a weight lets an operator favour one cluster.

An operator MAY override a cluster's computed value for a setting, and MAY remove an override.
The runtime MUST run a cluster with each override in place of the computed value.
The runtime MUST reject an override of a setting it manages for authentication, connections from pods, WAL archiving or extensions.

When a cluster's settings change, the runtime MUST apply them to the running cluster.
A setting PostgreSQL applies only on a restart takes effect when the cluster next restarts, and until then the runtime MUST report the cluster as awaiting a restart.
An operator MAY restart a cluster.

> [!NOTE]
> A host's resources change rarely, but the number of clusters changes each cluster's part, so creating or deleting a cluster can leave the others awaiting a restart.

## Major upgrades

An operator MAY upgrade a cluster to a later major version.
The runtime MUST reject the upgrade unless the cluster's data is stored as a snapshottable volume, the runtime ships a base image for the target major version, and the cluster has every extension each Postgres database mapped to it needs at the target major version.

An upgrade MUST:

1. stop every instance of a pod that mounts a Postgres database mapped to the cluster;
2. stop the cluster;
3. snapshot the cluster's data;
4. upgrade the data in place to the target major version;
5. start the cluster on the target major version's shipped base image;
6. start again each instance it stopped.

When any step from the upgrade of the data onwards fails, the runtime MUST restore the cluster's data from the snapshot, start the cluster on its previous base image, start again each instance it stopped, and file the [`postgres_upgrade_failed`](../faults.md#app-faults) fault.
After a successful upgrade, the runtime MUST hold the snapshot as a held volume, with the app name that is its cluster key.

While an upgrade of a cluster is in progress, the runtime MUST reject another upgrade of it, its deletion, a change to its base image, and every [mapping](databases.md#mappings) change that names it.

> [!NOTE]
> The held snapshot is the way back to the previous major version after an upgrade that succeeded but left an app unable to work with it.

## Canopy

While the host is [enrolled](../canopy.md#enrolled), the runtime MUST report each cluster as a Canopy application of type `postgres`, keyed by its cluster key, as [CNR](../canopy-reporting.md#applications) specifies.

## Backups

While the host is enrolled, the runtime MUST register each cluster with Canopy as a backup source of type `postgres` whose instance is the cluster's key, beside its [own backup types](../backups.md#registration).
A run of a cluster's backup source is a base backup of the cluster: a snapshot of the volume holding the cluster's data, which holds its WAL too, frozen at one moment.
The runtime MUST start, run and report a cluster's runs, and file and clear `backup_failed` for them, as [BKP](../backups.md#starting-a-run) specifies for an own backup type, with the fault's subject the backup source's instance.
