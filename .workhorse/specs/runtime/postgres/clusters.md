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
| dynamic shared memory | memory PostgreSQL's processes allocate while running to share with each other, mostly for parallel queries, as [PostgreSQL](https://www.postgresql.org/docs/18/runtime-config-resource.html#GUC-DYNAMIC-SHARED-MEMORY-TYPE) defines |
| extension image | a container image holding one PostgreSQL extension's files, laid out as CloudNativePG's [image volume extensions](https://cloudnative-pg.io/docs/current/imagevolume_extensions) define |
| image catalog | a list of PostgreSQL base images by major version, each with its extension images, in CloudNativePG's [`ClusterImageCatalog`](https://cloudnative-pg.io/docs/current/image_catalog) form |
| backup source, instance | a backup type with an optional instance that a machine agent registers, as Canopy's [device backups](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/backup.md#capabilities) (BAK) define |

## Terminology

### Postgres cluster

A PostgreSQL server the runtime runs on a host under a name an operator gives it, holding the Postgres databases mapped to it.

### Cluster key

`_postgres/` followed by the cluster's name, the name by which the runtime files a cluster's faults and reports it to Canopy.

### Host catalog

The image catalog the runtime uses on a host: the published catalog it last fetched, with the entries an operator added or replaced laid over it.

### Postgres budget

The memory and processors of a host that its clusters share.

### Budget weight

A positive number setting a cluster's part of the Postgres budget, against the other clusters' weights.

### Shared memory limit

The most memory a cluster's container can hold in shared memory segments, which is where PostgreSQL keeps its dynamic shared memory.

## Clusters

The runtime MUST create and delete clusters only on operator commands.

An operator creates a cluster with a name, and optionally a major version, a base image, a budget weight and an app priority.
A cluster's name follows the [name rules](../../language/overview.md#names), and no two clusters on a host share a name.
A cluster's name MAY be the name of an app: the runtime MUST keep clusters apart from apps, listing and managing them through the [Postgres methods](../../interface/postgres.md) and never as apps.
The major version MUST be 18 or later.
A cluster created without a major version MUST take the latest major version the host catalog lists.
A new cluster holds no Postgres databases.

The runtime MUST record a cluster's definition with the `"built_in"` [definition provenance](../../interface/definitions.md#provenance-reporting).
Where a cluster's recorded definition does not evaluate as the runtime starts, the runtime MUST build the definition again from what it records of the cluster, and where that one evaluates, MUST record it as a new [generation](../generation.md) of the cluster's.
Where recording that generation fails, the runtime MUST keep the cluster on the definition it loaded and MUST start, rather than failing to start, and MUST build the definition again the next time it starts.

> [!NOTE]
> A cluster's definition is written by the release that created or last changed the cluster, and a later release may no longer accept what that one wrote.
> No operator can update the definition, so the runtime does.

The runtime MUST keep each cluster running while it exists, restarting it after a failure as it restarts an app's [Deployment](../../language/deployment.md) instance, with the same [crash-loop detection](../autonomous.md#crash-loop-detection).
The runtime MUST store a cluster's data as a [snapshottable volume](../actuation.md#volume-storage) where the [data directory](../actuation.md#data-directory) is on the host's snapshotting volume store.

The runtime MUST file each fault about a cluster against the app name that is its cluster key, as [FLT](../faults.md#fault-records) specifies.
The runtime MUST emit an [event](../../interface/events.md#postgres-events) and record an [audit log](../audit-log.md#entries) entry when an operator creates, deletes, upgrades or restarts a cluster, or changes its base image, budget weight, app priority or settings.

> [!NOTE]
> A cluster's key holds a character no app name can, so a cluster named like an app never shares that app's faults or its Canopy application.

### Cluster states

The runtime MUST report each cluster in one of these states:

| state | the cluster |
| --- | --- |
| `starting` | is being started, or restarted, and does not yet accept connections |
| `running` | accepts connections |
| `stopped` | is stopped by an upgrade or by its deletion |
| `upgrading` | is being upgraded or rolled back |
| `failed` | does not run after a failure, is crash-looping, or awaits an operator after a failed rollback |
| `unknown` | could not be observed |

The runtime MUST report `unknown` when observing the cluster fails, and MUST NOT report any other state from an earlier observation in its place.

### Cluster workloads

A cluster's containers are workloads of the runtime as an app's are.
The runtime MUST run them under the [container hardening](../actuation.md#container-hardening) an app's workload containers get, with only the privileges PostgreSQL needs added.
The runtime MUST deliver a cluster's logs through [`/logs/stream`](../../interface/logs.md#log-stream-request) with the cluster's key as the app, sample its [app metrics](../metrics.md#app-metrics) with the cluster's key as `app`, and give it an [app priority](../priority.md#app-priority).

### Reaching a cluster

The runtime MUST let a pod reach a cluster only through the mount of a Postgres database mapped to it, as [PGDB](../../language/postgres.md#mounting) specifies.
The runtime MUST NOT make a cluster reachable from outside the host.
The runtime MUST NOT give a cluster's superuser credentials to any app.

The runtime reaches a cluster as its superuser through the cluster's socket, which stands in a directory on the host the runtime keeps for that cluster alone.
Before each start of a container that mounts that directory, the runtime MUST bring it into being, owned by the user and group the cluster's base image runs PostgreSQL as and open to that user alone, whatever stands there at the time.
The runtime MUST NOT start the container where it cannot, and MUST treat that start as failed.
The runtime MUST keep that directory beneath directories only the runtime can traverse.

> [!NOTE]
> The directory need not outlive a host restart, so the first start after one can find it gone, and a directory made by whatever mounts it is owned by neither the cluster's user nor anyone who can hand it over.
> A server that cannot create its socket accepts no connection, and the runtime's access as superuser rests on nobody else being able to enter the directory.

### Cluster deletion

The runtime MUST reject the deletion of a cluster while any [mapping](databases.md#mappings) names it, whether or not its Postgres database is live, unless the operator asks for the cluster to be deleted with its mappings.
The runtime MUST reject a deletion with its mappings unless it has determined that the cluster is not running.
On a deletion with its mappings, the runtime MUST remove every mapping that names the cluster without [holding](databases.md#held-databases) its database, and MUST emit a `PostgresDatabaseUnmapped` event with no held database for each.
Checking the mappings that name the cluster, removing them and deleting the cluster MUST be one indivisible step.
When it deletes a cluster, the runtime MUST stop it and [hold](../actuation.md#held-volumes) its data as a held volume, with the app name that is its cluster key and the volume name `data`.
When it deletes a cluster, the runtime MUST clear every fault filed against the cluster's key and the `backup_failed` fault of its backup source, and MUST stop reporting it to Canopy.
The cluster's [held databases](databases.md#held-databases) go with that data: the held volume's reason MUST name each of them, with its app and Postgres database, and the runtime MUST then discard their records.
On a deletion with its mappings, the held volume's reason MUST also name each Postgres database whose mapping was removed, with its app.

> [!NOTE]
> A cluster that never runs again cannot have a database held on it, so without this its mappings could not be removed and its apps' uninstalls would wait on it forever.
> Its data is held whole, so a restored cluster can take its databases back by [adoption](databases.md#adoption-of-placed-databases).

## Images

A cluster runs a base image, an image of PostgreSQL itself, which the runtime records when the cluster is created and changes only on an operator's command or an [upgrade](#major-upgrades).
A cluster created without a base image MUST run the host catalog's image for its major version, as the catalog lists it then.
An operator MAY set a cluster's base image to another image of the same major version, such as the catalog's newer image for it, or an image of the operator's choosing.
The runtime MUST reject a base image whose PostgreSQL major version is not the cluster's, or whose major version it cannot determine.
After a base image changes, the runtime MUST restart the cluster on it, and MUST emit a `PostgresClusterRestarted` event for the restart.

The runtime MUST report a cluster as behind when the host catalog's image for its major version carries a later PostgreSQL version than its base image, naming that version, and MUST report that it cannot tell where it cannot determine either version.

The runtime MUST reject, with the image's registry named, a base image or an extension image whose registry is outside the [registry allowlist](../../language/container.md#registry-allowlist), when an operator creates a cluster, sets a base image, upgrades a cluster, or adds an entry to the host catalog.
While a registry a cluster's base image or one of its extension images comes from is outside the allowlist, the runtime MUST hold the [`disallowed_registry`](../faults.md#app-faults) fault against the cluster's key, MUST NOT pull an image from that registry for the cluster, and MUST keep running a cluster whose images are already on the host.
[Pins](../images.md#pins) apply to a cluster's images as to an app's.

> [!NOTE]
> A cluster stays on its recorded image when the catalog moves on, so a minor update is the operator's to start, at a time that suits every app on the cluster.

### Fetching the catalog

The runtime MUST fetch CloudNativePG's published image catalog of minimal images with extensions, for the Debian release its images are built on, and MUST fetch it again at least once a day.
The runtime MUST keep the catalog it last fetched durably, and MUST go on using it while a fetch fails.
A failed fetch MUST NOT empty or shorten the host catalog.
After a fetch fails, the runtime MUST retry with a wait that starts at one minute, doubles with each consecutive failure, and is capped at one hour, and MUST hold the [`postgres_catalog_fetch_failed`](../faults.md#host-faults) fault after 5 consecutive failures, until a fetch succeeds.
Until a fetch has succeeded, the host catalog holds only the entries an operator added, and the runtime MUST reject creating a cluster that names no base image the catalog can supply.

An operator MAY add an entry to the host catalog, as a base image for a major version or an extension image for a major version, or replace a fetched entry, and MAY remove an entry the operator added, which brings back the fetched entry it replaced, if any.
The runtime MUST emit a `PostgresCatalogChanged` event and record an audit log entry for each such change.
A change to the host catalog MUST NOT change the base image or the extension images of a running cluster; they take effect when the cluster next restarts with a need for them.

### Extensions

An extension image supplies each extension whose control file it holds.
An extension entry of the host catalog MAY also name library directories, each a path within the image, and environment variables, each a name and a value, that the image needs to load.
A fetched entry takes them from the published catalog.
An operator's entry takes those the operator gives, or, where the operator gives none and the entry replaces a fetched one, those of the entry it replaces as they stood when it was added.
A cluster has an extension when its base image holds the extension, or when the host catalog lists an extension image for the cluster's major version that supplies it.
An extension image is the operator's to match to the base image's operating system distribution and the host's architecture; one that does not load leaves the databases that need it not ready, as [readiness](databases.md#readiness) specifies.

The runtime MUST run a cluster with every extension image that supplies an extension some database on the cluster holds, held databases and extensions no longer declared included, or that a Postgres database mapped to it declares, and that its base image does not hold.
The runtime MUST run a cluster with each library directory of each extension image it runs on PostgreSQL's library search path, and with each of those images' environment variables set, writing the directory the image is mounted at wherever a value holds `${image_root}`.
The runtime MUST NOT start a cluster where two extension images it would run set one environment variable to different values, and MUST report the cluster as failed, naming the variable and both images.

When a Postgres database mapped to a running cluster declares an extension the cluster does not run, the runtime MUST NOT restart the cluster for it: the database stays not ready, naming the extension, and the runtime MUST report the cluster as awaiting a restart, naming the extension, until an operator restarts it.

> [!NOTE]
> A restart interrupts every app on the cluster, so the operator chooses when one happens, and an extension an app no longer declares keeps working for the data that still uses it.

## Settings

### Resource parts

Where an operator has set the host's [Postgres budget](#postgres-budget), it is what they set; otherwise the runtime MUST take it as what remains of the host's memory and processors once it sets aside headroom for the host and its apps.
The runtime MUST reject a Postgres budget greater than the host's memory or processors, and MUST take a budget an operator set earlier as no more than the host's memory and processors.
A cluster's part of the Postgres budget is its budget weight divided by the sum of the weights of every cluster on the host.
A cluster created without a budget weight has a weight of 1.
An operator MAY set a cluster's budget weight.

The runtime MUST reserve each cluster's memory part for it, so that apps and other clusters cannot reclaim it.
The runtime MUST meet a cluster's use of memory beyond its part by reclaiming the cluster's memory, and MUST NOT end a cluster's process for exceeding its part.
The runtime MUST NOT reclaim a cluster's memory below what its running settings hold, where that is more than its part.
When the host itself runs out of memory, a cluster's processes are shed in the [kill order](../priority.md#kill-order) as any app's are.
A cluster's processor part MUST NOT limit its use of processors, which is divided under contention by [app priority](../priority.md#contended-capacity) as any app's is.

The runtime MUST reject a change to a cluster's budget weight, a new cluster, or a change to the Postgres budget, where it would take any cluster below sustaining the sum of the connection minimums of the Postgres databases mapped to it, or lower how many connections a cluster already below that sum can sustain, naming each such cluster.
Where a change to the host's own memory or processors, or a re-evaluation of an app's definition that the runtime made of its own accord, leaves a cluster unable to sustain that sum, the runtime MUST hold a [`postgres_connections_unsustainable`](../faults.md#app-faults) fault against the cluster's key.

> [!NOTE]
> Reserving the part keeps an app's burst from evicting a cluster's cache.
> Ending one of a cluster's processes puts the whole cluster through crash recovery, interrupting every app on it, so the part is held by reclaiming memory instead.
> Equal weights split the budget evenly, which is the expected arrangement; a weight lets an operator favour one cluster.

### Computed settings

The runtime MUST compute each cluster's PostgreSQL settings from its memory part, its processor part, its major version and its connection count.

A cluster's connection count is the sum of the connection maximums of the [Postgres databases](databases.md#mappings) mapped to it, with the connections the runtime keeps for itself and for operators' shells, and no more than the cluster can sustain.
The runtime MUST compute how many connections each cluster can sustain from its memory part.
The runtime MUST run each cluster with its connection count as `max_connections`.

> [!NOTE]
> The default headroom, and the computation, start from the values [bestool's tuning](https://github.com/beyondessential/bestool/tree/main/crates/postgres) gives a PostgreSQL server, with its headroom for co-located workloads taken once from the host rather than from each cluster's part.

### Shared memory

The runtime MUST run each cluster with a [shared memory limit](#shared-memory-limit) of its memory part less the `shared_buffers` it computes for that part, whether or not an override of `shared_buffers` is in force.
The limit reserves nothing: the shared memory a cluster holds counts towards its use of its memory part.

> [!NOTE]
> A query that needs more shared memory than the limit leaves fails, and only that query.
> Shared memory in use is hard to reclaim, so with the computed shared buffers it is kept within the part, where a larger limit would let one query slow every app on the cluster.
> How much parallel queries need cannot be worked out from a cluster's settings: each join in each session takes its own, and a session can raise its own `work_mem`.

### Overrides

An operator MAY override a cluster's computed value for a setting, and MAY remove an override.
The runtime MUST run a cluster with each override in place of the computed value.
Where an operator overrides `max_connections`, the runtime MUST compute the cluster's other settings from the override in place of the connection count.
The runtime MUST reject an override of `max_connections` below the sum of the connection minimums of the Postgres databases mapped to the cluster with the connections the runtime keeps for itself and for operators' shells, naming that sum.
While an override of `max_connections` is in force, a cluster can sustain no more connections than the override leaves once the runtime's own and operators' shells are taken.
The runtime MUST reject an override of a setting it manages: `listen_addresses`, `port`, `unix_socket_directories`, `data_directory`, `config_file`, `hba_file`, `ident_file`, `password_encryption`, every setting whose name begins `ssl`, `archive_mode`, `archive_command`, `archive_library`, `restore_command`, `extension_control_path`, `dynamic_library_path`, `allow_alter_system`, `logging_collector`, `log_destination`, `superuser_reserved_connections`, `reserved_connections`, `wal_level` and `max_wal_senders`.
The runtime MUST check an override against the running cluster, and MUST reject one that names a setting the cluster's PostgreSQL does not know or gives a value it refuses.
The runtime MUST reject setting an override while the cluster is not running, and MUST accept the removal of an override whatever the cluster's state.
The runtime MUST run every cluster with `ALTER SYSTEM` turned off, so that the runtime alone sets a cluster's settings, from its part, its connection count and its overrides.

> [!NOTE]
> A superuser can still write a cluster's configuration files directly, so turning `ALTER SYSTEM` off guards against a setting changed by hand going unrecorded, and is not a security boundary.

### Applying settings

When a cluster's part or settings change, the runtime MUST apply them to the running cluster without restarting it.
A setting PostgreSQL applies only on a restart takes effect when the cluster next restarts, and until then the runtime MUST report the cluster as awaiting a restart, naming the setting.
A change to a cluster's [shared memory limit](#shared-memory) MUST take effect no later than when an operator next restarts the cluster, and until it does the runtime MUST report the cluster as awaiting a restart, naming its shared memory.
Where the runtime cannot tell whether the limit the cluster runs with is the one its part gives it, it MUST report that, and MUST NOT report the limit as waiting or as not waiting; what the settings and the extensions await MUST be reported all the same.
An operator MAY restart a cluster.

> [!NOTE]
> A host's resources change rarely, but the number of clusters changes each cluster's part, and mapping a database changes a cluster's connection count, so either can leave a cluster awaiting a restart.
> The shared memory limit changes only with a cluster's part, as its computed `shared_buffers` does, so one restart brings both.

## Major upgrades

An operator MAY upgrade a cluster to a later major version, naming a base image of that major version or taking the host catalog's image for it.
The runtime MUST reject the upgrade unless the cluster's data is stored as a snapshottable volume, the host catalog lists an image for the target major version where the operator names none, and the cluster has, at the target major version, every extension that a database on the cluster holds or a Postgres database mapped to it declares, judged against the target base image and the host catalog.
Before it stops anything, the runtime MUST pull the target base image and each extension image the cluster is to run with it, and MUST reject the upgrade where a pull fails.
Once the target base image is pulled, and before it stops anything, the runtime MUST check each of the cluster's overrides against the target major version's PostgreSQL, and MUST reject the upgrade where one names a setting it does not know or gives a value it refuses, naming each such override.

The runtime MUST record the upgrade durably, with the instances it stops, before it stops anything, and MUST record each step as it completes.
An upgrade MUST:

1. stop every instance of a pod that mounts a Postgres database mapped to the cluster;
2. stop the cluster;
3. snapshot the cluster's data;
4. upgrade the data in place to the target major version;
5. start the cluster on the target base image;
6. start again each instance it stopped.

An instance the upgrade stopped MUST stay stopped until the upgrade or its rollback starts it again.

When a step fails, the runtime MUST roll the upgrade back: restore the cluster's data from the snapshot where step 3 completed, start the cluster on its previous base image, discard the snapshot, and start again each instance it stopped.
It MUST then file the [`postgres_upgrade_failed`](../faults.md#app-faults) fault and emit a `PostgresClusterUpgradeFailed` event.
When the runtime starts and finds an upgrade recorded as unfinished, it MUST finish step 6 where step 5 is recorded as complete, and roll the upgrade back otherwise.

When a rollback fails, the runtime MUST leave the cluster stopped, its data and the snapshot as they are, and the stopped instances stopped, MUST report the cluster's state as `failed`, and MUST hold the `postgres_upgrade_rollback_failed` fault.
Once an operator restarts the cluster and it runs, the runtime MUST start again the instances the upgrade stopped.

After a successful upgrade, the runtime MUST hold the snapshot as a [held volume](../actuation.md#held-volumes), with the app name that is its cluster key and the volume name `pre-upgrade-` followed by the previous major version, and MUST emit a `PostgresClusterUpgraded` event.

While an upgrade of a cluster is in progress or awaits an operator after a failed rollback, the runtime MUST reject another upgrade of it, its deletion, a restart other than the one after a failed rollback, a change to its base image, budget weight or settings, a run of its backup source, a new database shell on it, every [mapping](databases.md#mappings) change that names it, and dropping a [held database](databases.md#held-databases) on it.
A hold that an uninstall needs on the cluster MUST wait until the upgrade ends.

> [!NOTE]
> The held snapshot keeps the pre-upgrade data until an operator confirms its deletion.
> Bringing held data or a backup back as a cluster is a restore, which is outside this spec.

## Canopy

While the host is [enrolled](../canopy.md#enrolled), each cluster is reported to Canopy as an application of its own, as [CNR](../canopy-reporting.md#applications) specifies.

## Backups

While the host is enrolled, the runtime MUST register each cluster with Canopy as a [backup source](../backups.md#backup-sources) of type `postgres` whose instance is the cluster's key.
A run of a cluster's backup source is a base backup of the cluster, taken as bestool's [`postgresql` backup method](https://github.com/beyondessential/bestool/blob/main/.workhorse/specs/canopy/backup.md#the-postgresql-method) takes one:

- where the cluster's data is stored as a snapshottable volume, a snapshot of that volume, which freezes the data together with its WAL;
- otherwise, a base backup streamed from the running cluster, carrying the WAL it needs to restore.

A run MUST NOT copy the live data directory.
Each base backup MUST carry the tags `pg-system-identifier`, `pg-timeline`, `pg-wal-start` and `pg-wal-segment-size`, as that method defines them.
The runtime MUST start, run and report a cluster's runs, and file and clear `backup_failed` for them, as [BKP](../backups.md#starting-a-run) specifies for every backup source.

> [!NOTE]
> Taking base backups as bestool does lets Canopy treat a Seedling cluster's backups as it treats any other host's, including placing them in a WAL archive.
