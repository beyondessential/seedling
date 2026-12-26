---
id: PGM
---

# Postgres methods

Applies to the [Operator Interface](../overview.md#operator-interface) methods through which an operator manages a [host](../overview.md#host)'s [Postgres clusters](../overview.md#postgres-cluster), its [host catalog](../runtime/postgres/clusters.md#host-catalog), apps' [Postgres databases](../overview.md#postgres-database) and their mappings, held databases, and database shells.

## Requests

The server MUST reject with `requirements_invalid` every cluster, app, Postgres database and role name a method below takes that breaks the [name rules](../language/overview.md#names).
A held database's identifier is a UUID in its hyphenated text form, and the server MUST reject an identifier that is not with `requirements_invalid`.
The server MUST reject with `not_found` a request naming a cluster, app, Postgres database or held database that does not exist, other than the cluster a create names.
The server MUST reject with `operation_in_progress` a request that the runtime rejects because an [upgrade](../runtime/postgres/clusters.md#major-upgrades) of the cluster is in progress.
The server MUST reject with `registry_not_allowed` a request the runtime rejects because an image's registry is outside the allowlist.
Where the runtime rejects a request for any other reason [PGCL](../runtime/postgres/clusters.md) or [PGDA](../runtime/postgres/databases.md) gives, the server MUST answer with `requirements_invalid`, and its `message` MUST give the reason.

A request the server answers with an error MUST leave the host's clusters, host catalog, mappings and held databases, their records and their data, as they were before the request.

Every event a method below emits carries the request's [actor](wire.md#actor-attribution), and the runtime records it in the [audit log](../runtime/audit-log.md#entries).

## Clusters

### Listing clusters

`/postgres/clusters/list` takes no parameters, and its result is an array with one record for each cluster, ordered by `name` in ascending byte order.

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the cluster's name |
| `key` | string | the cluster's [key](../runtime/postgres/clusters.md#cluster-key) |
| `major` | integer | the cluster's major version |
| `version` | string or null | the PostgreSQL version the cluster runs, `null` until the runtime has observed it |
| `base_image` | string | the cluster's recorded base image |
| `behind` | string or null | the later PostgreSQL version of the host catalog's image where the cluster is [behind](../runtime/postgres/clusters.md#images), otherwise `null` |
| `behind_known` | boolean | `false` where the runtime cannot tell whether the cluster is behind, in which case `behind` is `null` |
| `state` | string | the cluster's [state](../runtime/postgres/clusters.md#cluster-states) |
| `budget_weight` | number | the cluster's [budget weight](../runtime/postgres/clusters.md#budget-weight) |
| `priority` | string | the cluster's app priority |
| `overrides` | object | the operator's setting overrides, keyed by setting name |
| `connections` | object | the cluster's [connections](../runtime/postgres/clusters.md#computed-settings): `capacity`, how many it can sustain, `count`, its connection count, and `minimum`, the sum of the connection minimums of the Postgres databases mapped to it |
| `awaiting_restart` | object or null | what waits for the cluster to [restart](../runtime/postgres/clusters.md#applying-settings), with the members `settings` and `extensions`, each an array of names, and `shared_memory`, `true` where a change to its shared memory limit does, `false` where it does not and `null` where the server cannot tell; `null` where nothing waits |
| `awaiting_restart_known` | boolean | `false` where the runtime cannot tell what waits for a restart, in which case `awaiting_restart` is `null` |
| `extensions` | array of string | the extension images the cluster runs, by extension name |
| `databases` | integer | how many apps' Postgres databases are mapped to the cluster |
| `held_databases` | integer | how many held databases the cluster holds |
| `backup` | object | the cluster's backup runs, with the members `running`, `last_run`, `last_success` and `retry_after` that [backup status](backups.md#status) gives a type |

If the server cannot read a cluster's record, it MUST answer with `internal`, and MUST NOT leave that cluster out of the result.

### Creating a cluster

`/postgres/clusters/create` creates a cluster, as [PGCL](../runtime/postgres/clusters.md#clusters) specifies.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the cluster's name |
| `major` | integer | no, default the latest major version the host catalog lists | the major version, 18 or later |
| `base_image` | string | no, default the host catalog's image for the major version | the base image |
| `budget_weight` | number | no, default 1 | the budget weight, greater than 0 |
| `priority` | string | no, default `high` | the cluster's [app priority](../runtime/priority.md#priority-setting): `high`, `normal` or `low` |

The server MUST reject a `name` another cluster has with `requirements_invalid`.
The server MUST reject a request with `requirements_invalid` where `base_image` is absent and the host catalog lists no image for the major version.
The server MUST reject a cluster that would leave another cluster short of its connections, as [resource parts](../runtime/postgres/clusters.md#resource-parts) specifies, with `requirements_invalid`, naming each cluster left short.
The server MUST answer once the cluster is recorded and its start has begun, without waiting for it to run.
On success the result is `{ "created": true }`, and the server MUST emit a `PostgresClusterCreated` event.

### Changing a cluster

`/postgres/clusters/update` changes a cluster's base image, budget weight and app priority.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the cluster's name |
| `base_image` | string or null | no | the new base image, or `null` for the host catalog's current image for the cluster's major version |
| `budget_weight` | number | no | the new budget weight, greater than 0 |
| `priority` | string | no | the new app priority |

A member left out leaves its value as it was.
The server MUST reject a `budget_weight` that would leave a cluster short of its connections, as [resource parts](../runtime/postgres/clusters.md#resource-parts) specifies, with `requirements_invalid`, naming each cluster left short.
On success the result is `{ "updated": true }`, and the server MUST emit a `PostgresClusterUpdated` event.

### Overriding settings

`/postgres/clusters/settings` sets and removes a cluster's setting overrides, as [settings](../runtime/postgres/clusters.md#settings) specifies.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the cluster's name |
| `set` | object | no | overrides to set, keyed by setting name, each a string |
| `unset` | array of string | no | setting names whose overrides to remove |

The server MUST reject a request naming one setting in both `set` and `unset` with `requirements_invalid`.
The server MUST reject an override of a setting the runtime manages, or one the cluster's PostgreSQL does not know or whose value it refuses, with `requirements_invalid`, naming the setting.
The server MUST reject a request with `set` with `requirements_invalid` while the cluster is not running.
The server MUST reject an override of `max_connections` below the connections the cluster promises, as [overrides](../runtime/postgres/clusters.md#overrides) specifies, with `requirements_invalid`, naming the sum it falls below.
On success the result is `{ "updated": true, "awaiting_restart": <object or null>, "awaiting_restart_known": <boolean> }`, each as the listing gives it, and the server MUST emit a `PostgresClusterUpdated` event.

### Restarting a cluster

`/postgres/clusters/restart` restarts a cluster.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the cluster's name |

The server MUST answer once the cluster is running again, or after 5 minutes with `internal`, its `message` giving the cluster's state, while the restart goes on.
On success the result is `{ "restarted": true }`, and the server MUST emit a `PostgresClusterRestarted` event.

### Upgrading a cluster

`/postgres/clusters/upgrade` upgrades a cluster to a later major version, as [major upgrades](../runtime/postgres/clusters.md#major-upgrades) specifies.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the cluster's name |
| `major` | integer | yes | the target major version |
| `base_image` | string | no, default the host catalog's image for `major` | the base image to upgrade to |

The server MUST reject a `major` that is not later than the cluster's with `requirements_invalid`.
The server MUST reject an upgrade the cluster's overrides prevent with `requirements_invalid`, naming each override the target major version does not accept.
The server MUST answer once the upgrade has succeeded or been rolled back.
On success the result is `{ "upgraded": true, "held_id": <string> }`, giving the held volume holding the pre-upgrade snapshot.
An upgrade rolled back, or whose rollback failed, MUST be answered with `internal`, its `message` giving the failure and whether the rollback succeeded.
The server MUST emit a `PostgresClusterUpgraded` event on success, and a `PostgresClusterUpgradeFailed` event on a rollback.

### Backing up a cluster

`/postgres/clusters/backup` starts a run of a cluster's [backup source](../runtime/postgres/clusters.md#backups), whatever back-off is in force for it, as [running a backup](backups.md#running-a-backup) does for an own backup type.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the cluster's name |

The server MUST reject the request with `not_enrolled` while the host is not enrolled, and with `operation_in_progress` while a run of the cluster's backup source is in progress.
The result is `{ "run_id": <string> }`, once the run has started, and the server MUST emit a `BackupStarted` [event](events.md#server-events).

### Deleting a cluster

`/postgres/clusters/delete` deletes a cluster, as [cluster deletion](../runtime/postgres/clusters.md#cluster-deletion) specifies.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the cluster's name |
| `unmap` | boolean | no, default `false` | when `true`, the cluster is deleted with the mappings that name it |

Without `unmap`, the server MUST reject the request with `requirements_invalid` while a Postgres database is mapped to the cluster, and its `message` MUST name each such database's app and name.
With `unmap`, the server MUST reject the request with `requirements_invalid` unless the runtime has determined that the cluster is not running.
If the cluster's data cannot be held, the server MUST answer with `internal`.
On success the result is `{ "deleted": true, "held_id": <string>, "unmapped": [{ "app": <string>, "database": <string> }] }`, giving the held volume holding the cluster's data and each Postgres database whose mapping was removed, and the server MUST emit a `PostgresClusterDeleted` event.

## Postgres budget

### Reading the budget

`/postgres/budget/get` takes no parameters, and its result is an object giving the host's [Postgres budget](../runtime/postgres/clusters.md#resource-parts).

| member | type | meaning |
| --- | --- | --- |
| `memory` | integer | the Postgres budget's memory, in bytes |
| `processors` | integer | the Postgres budget's processors |
| `default_memory` | integer | the memory the budget takes where no operator has set it, in bytes |
| `default_processors` | integer | the processors the budget takes where no operator has set it |
| `set` | boolean | whether an operator has set the budget |

### Setting the budget

`/postgres/budget/set` sets or clears the host's Postgres budget.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `memory` | integer or null | no | the budget's memory in bytes, greater than 0, or `null` for the default |
| `processors` | integer or null | no | the budget's processors, greater than 0, or `null` for the default |

A member left out leaves its value as it was.
The server MUST reject a budget greater than the host's memory or processors, or one that would leave a cluster short of its connections, as [resource parts](../runtime/postgres/clusters.md#resource-parts) specifies, with `requirements_invalid`, naming the limit exceeded or each cluster left short.
On success the result is `{ "updated": true }`, and the server MUST emit a `PostgresBudgetUpdated` event.

## Host catalog

`/postgres/catalog/list` takes no parameters, and its result is `{ "fetched_at": <string or null>, "entries": [...] }`: when the published catalog was last fetched, `null` before any fetch has succeeded, and one record for each entry of the [host catalog](../runtime/postgres/clusters.md#host-catalog), ordered by `major`, then `kind`, then `name`.

| member | type | meaning |
| --- | --- | --- |
| `kind` | string | `base` for a base image, `extension` for an extension image |
| `major` | integer | the major version the image is for |
| `name` | string or null | an extension image's name, `null` for a base image |
| `image` | string | the image |
| `library_dirs` | array of strings | an extension image's library directories, each a path within the image, empty for a base image |
| `env` | object | an extension image's environment variables, each a name with its value as a string, empty for a base image |
| `source` | string | `fetched`, or `operator` for an entry an operator added or replaced |
| `replaces` | string or null | for an operator's entry, the image of the fetched entry it replaces, otherwise `null` |

`/postgres/catalog/add` adds an entry, replacing any entry of the same `kind`, `major` and `name`, and `/postgres/catalog/remove` removes an operator's entry.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `kind` | string | yes | `base` or `extension` |
| `major` | integer | yes | the major version |
| `name` | string | for `extension` | the extension image's name |
| `image` | string | for `add` | the image |
| `library_dirs` | array of strings | no | for `add` of an extension image, its library directories |
| `env` | object | no | for `add` of an extension image, its environment variables |

Where `add` gives neither `library_dirs` nor `env` for an extension image that replaces a fetched entry, the entry takes those of the fetched entry, as [extensions](../runtime/postgres/clusters.md#extensions) specifies.
The server MUST reject an extension image name that breaks the [extension name rules](../language/postgres.md#builder-methods) with `requirements_invalid`.
The server MUST reject with `requirements_invalid` `library_dirs` or `env` given for a base image, a library directory that is not a relative path or that holds a `..` component, and an environment variable whose name is not ASCII letters, digits and `_`, starting with a letter or `_`.
The server MUST reject a removal naming no operator's entry with `not_found`.
On success the result is `{ "updated": true }`, and the server MUST emit a `PostgresCatalogChanged` event.

## Databases

### Listing databases

`/postgres/databases/list` takes no parameters, and its result is an array with one record for each Postgres database a registered app's current definition declares, or has a mapping for, ordered by `app`, then `database`.

| member | type | meaning |
| --- | --- | --- |
| `app` | string | the app |
| `database` | string | the Postgres database's name in the app's definition |
| `declared` | boolean | whether the app's current definition declares it |
| `cluster` | string or null | the cluster it is mapped to, or `null` |
| `dbname` | string | its recorded database name |
| `roles` | array of object | each role, with `role`, the declared role name or `null` for the owner role, and `name`, its recorded name |
| `extensions` | array of string | the extensions it declares |
| `min_major` | integer | its minimum major version |
| `ready` | boolean | whether it is [ready](../runtime/postgres/databases.md#readiness) |
| `not_ready` | string or null | why it is not ready, otherwise `null` |

No member carries a role's password.
For a Postgres database the app's definition no longer declares, `extensions`, `min_major` and `roles` are those last [recorded](../runtime/postgres/databases.md#declarations).
If the server cannot read a Postgres database's record or its mapping, it MUST answer with `internal`, and MUST NOT leave that database out of the result.

### Mapping a database

`/postgres/databases/map` maps a Postgres database to a cluster, as [mappings](../runtime/postgres/databases.md#mappings) specifies.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | yes | the app |
| `database` | string | yes | the Postgres database's name |
| `cluster` | string | yes | the cluster |
| `adopt` | boolean | no, default `false` | when `true`, the mapping [adopts](../runtime/postgres/databases.md#adoption-of-placed-databases) the database the cluster holds under the recorded name |
| `held_database_id` | string | no | a held database on `cluster` to [restore](../runtime/postgres/databases.md#held-databases) |

The server MUST reject a request carrying both `adopt` `true` and `held_database_id` with `requirements_invalid`.
The server MUST reject the request with `requirements_invalid` if the Postgres database already has a mapping, live or not.
On success the result is `{ "mapped": true }`, and the server MUST emit a `PostgresDatabaseMapped` event.

### Remapping a database

`/postgres/databases/remap` changes a Postgres database's mapping to another cluster by adoption, as [remapping](../runtime/postgres/databases.md#remapping) specifies.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | yes | the app |
| `database` | string | yes | the Postgres database's name |
| `cluster` | string | yes | the target cluster |

The server MUST reject the request with `not_found` if the Postgres database has no mapping.
On success the result is `{ "remapped": true, "held_database_id": <string> }`, giving the held database left on the previous cluster, and the server MUST emit a `PostgresDatabaseRemapped` event.

### Unmapping a database

`/postgres/databases/unmap` removes a Postgres database's mapping, as [removing a mapping](../runtime/postgres/databases.md#removing-a-mapping) specifies.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | yes | the app |
| `database` | string | yes | the Postgres database's name |

The server MUST reject the request with `not_found` if the Postgres database has no mapping.
On success the result is `{ "unmapped": true, "held_database_id": <string or null> }`, giving the held database made, or `null` where the runtime established that the cluster held no database to hold, and the server MUST emit a `PostgresDatabaseUnmapped` event.

## Held databases

`/postgres/held/list` takes no parameters, and its result is an array with one record for each held database, ordered by `cluster`, then `app`, then `database`, then `id`.

| member | type | meaning |
| --- | --- | --- |
| `id` | string | the held database's identifier |
| `cluster` | string | the cluster holding it |
| `app` | string | the app it was held from |
| `database` | string | the Postgres database's name in that app's definition |
| `dbname` | string | the name the held database has on the cluster |
| `reason` | string | why it was held, for a person to read |
| `held_at` | string | when it was held, as an [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) timestamp |

If the server cannot read a held database's record, it MUST answer with `internal`, and MUST NOT leave that held database out of the result.

`/postgres/held/drop` confirms the dropping of a held database.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `id` | string | yes | the held database's identifier |

If the held database cannot be dropped, the server MUST answer with `internal`.
On success the result is `{ "dropped": true }`, and the server MUST emit a `PostgresHeldDatabaseDropped` event.

## Database shells

`/postgres/shell` opens a [shell session](shells.md#shell-session) on a cluster, on a new session stream framed as for [`/shells/start`](shells.md#opening-an-app-shell), as [database shells](shells.md#database-shells) specifies.
