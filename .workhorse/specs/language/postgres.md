---
id: PGDB
---

# Postgres databases

Applies to the BSL `PostgresDatabase` and `PostgresRole` types, through which a script declares the Postgres databases its app needs, the roles, extensions and connections each needs, and hands their connection details to its workloads.

## Borrowed terms

| term | meaning |
| --- | --- |
| role | a PostgreSQL role, as [PostgreSQL](https://www.postgresql.org/docs/18/user-manag.html) defines |
| extension | a PostgreSQL extension, named by its control file, as [PostgreSQL](https://www.postgresql.org/docs/18/extend-extensions.html) defines |
| major version | the first component of a PostgreSQL version number, such as `18` in `18.2` |
| connection URI | the `postgresql://` URI form of a connection string, as [PostgreSQL](https://www.postgresql.org/docs/18/libpq-connect.html#LIBPQ-CONNSTRING-URIS) defines |

## Terminology

### Postgres database

A database an app declares by name, which the runtime creates on the [Postgres cluster](../runtime/postgres/clusters.md#postgres-cluster) an operator maps it to.

### Owner role

The role that owns a Postgres database and every object in it.

### Additional role

A role a script declares on one of its Postgres databases besides the owner role.

### Recorded names

The database name and role names the runtime allocates for a Postgres database on a cluster, as [PGDA](../runtime/postgres/databases.md#allocation) specifies.

## Declaration

`app.postgres(name: string)` MUST declare the Postgres database `name`, as for any [named resource](app.md#named-resources), and return a `PostgresDatabase` [builder](overview.md#builder).
`name` follows the [name rules](overview.md#names).
A `PostgresDatabase` is a resource of the type `ResourceType.PostgresDatabase`.

A Postgres database is declared only in the [static context](app.md#static-context).
In the action context, `app.postgres(name)` returns the static Postgres database `name`, and throws where the static context declared none.

## Builder methods

`db.min_major(major: number)` MUST require that the Postgres database be mapped only to a cluster running at least the major version `major`, and MUST return `db`.
`major` MUST be an integer of 18 or more, and `min_major` MUST throw otherwise.
Calling `min_major` again MUST replace the earlier requirement.
A Postgres database that never calls it requires major version 18 or later.

`db.extension(name: string)` MUST declare that the Postgres database needs the extension `name`, and MUST return `db`.
`name` MUST be between 1 and 63 characters long and consist of lowercase ASCII letters, ASCII digits, `_` and `-`, and `extension` MUST throw otherwise.
Declaring an extension already declared MUST leave the declaration as it was.

`db.connections(min: number, max: number)` MUST set the connections the Postgres database needs, and MUST return `db`.
`min` is the number of connections the app needs to the database to work, and `max` the most its roles hold open at once.
`min` and `max` MUST be positive integers with `min` no greater than `max`, and `connections` MUST throw otherwise.
Calling `connections` again MUST replace the earlier bounds.
A Postgres database that never calls it needs a minimum of 1 connection and a maximum of 20.
The runtime MUST NOT let the Postgres database's roles hold more than `max` connections to it open at once.

> [!NOTE]
> A cluster's [settings](../runtime/postgres/clusters.md#settings) are sized from the connections its databases need, so the bounds decide whether a database fits on a cluster as well as what it can hold there.

`db.port(port: number)` MUST set the port at which a pod reaches the Postgres database, and MUST return `db`.
`port` follows the [port rules](overview.md#ports).
A Postgres database that never calls it is reached at port 5432.

`db.description(text: string)` is as for every resource, as [descriptions](overview.md#descriptions) specifies.
A `PostgresDatabase` offers no `canopy_type`: a Postgres database belongs to its app's own [Canopy application](../runtime/canopy-reporting.md#canopy-applications-of-an-app), and the cluster it is mapped to is an application of its own.

In the action context, every builder method of a `PostgresDatabase` MUST throw, as [static resource immutability](app.md#static-resource-immutability) specifies.

## Roles

`db.owner()` is an [instance method](overview.md#instance-method) that MUST return the `PostgresRole` of the Postgres database's owner role.

`db.role(name: string)` is an instance method that, in the static context, MUST declare the additional role `name` on the Postgres database, if it is not declared yet, and MUST return its `PostgresRole`.
`name` follows the name rules.
In the action context, `db.role(name)` MUST return the `PostgresRole` of the additional role `name`, and MUST throw where the static context declared none.

An additional role logs in, and holds no privilege in the database other than to connect to it.
The app grants it whatever else it needs, as the owner role.

> [!NOTE]
> An app that keeps a role for reporting declares it here and grants it access in its own migrations, so the role's name is allocated like the database's rather than created by the app on a cluster other apps share.

## Connection details

| method | returns |
| --- | --- |
| `db.dbname()` | the database's recorded name |
| `db.host()` | `"localmount"` |
| `db.port()` | the port set by `db.port(port)`, or 5432 |
| `db.url()` | `db.owner().url()` |
| `role.name()` | the role's recorded name |
| `role.password()` | the role's password |
| `role.url()` | a connection URI naming the role, its password, the host `localmount`, the database's port and the database's recorded name |

`role.url()` MUST percent-encode each component that the connection URI syntax requires to be encoded.

Once the runtime has recorded a Postgres database's names and its roles' passwords, as [PGDA](../runtime/postgres/databases.md#allocation) specifies, each method in the table MUST return the same value in the static, validator and action contexts of every evaluation, whether or not the database is mapped, and to whichever cluster.
Before they are recorded, an evaluation gives proposed values, which can differ from those the runtime records.
An evaluation with no host to allocate from, such as a client checking a definition, MUST give placeholder values of the same form.

A role's password is a [sensitive value](../runtime/secrets.md#sensitive-value), and a connection URI holding one is withheld wherever the password is, as [redaction](../runtime/secrets.md#redaction) specifies.

> [!NOTE]
> The connection always goes through the pod's mount, so it reads the same whichever cluster serves it, and an operator remapping a database changes no workload's configuration.

## Mounting

`pod.mount(db: PostgresDatabase)` MUST make the Postgres database reachable from inside the pod at the hostname `localmount`, on the database's port, as for a [service mount](pod.md#service-mounts).
Mounting a Postgres database whose port matches a port the pod already mounts MUST throw, and MUST leave the earlier mount as it was.

The runtime MUST NOT let a pod reach a Postgres database it does not mount, whatever credentials the pod holds.
What a role can reach on the cluster is limited as [roles](../runtime/postgres/databases.md#roles) specifies.

The runtime MUST NOT start an instance of a pod that mounts a Postgres database that is not mapped, or not [ready](../runtime/postgres/databases.md#readiness), and MUST hold the [`postgres_database_unavailable`](../runtime/faults.md#workload-faults) fault for it.
