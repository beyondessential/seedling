---
status: complete
---

# Seedling-managed Postgres

Seedling runs Postgres clusters itself, as a first-class kind of host resource, and apps get databases on them rather than each running and maintaining their own Postgres.

## Scope

R9 is the tracking card for managed Postgres. It absorbs E5's Postgres entries (WAL archiving, point-in-time restore, graphing clusters), redesigned for managed clusters, and its own breakdown will carry them.

## Context

- Today an app that needs Postgres runs it inside itself: its own container, volume, users, extensions, tuning and major upgrades, all written in its definition.
- E5's working doc planned for that model: a backup declaration marks its data as a Postgres cluster by naming the data directory's volume and path, and Seedling archives the WAL the app's Postgres hands it, restores to a point in time, and graphs the cluster. The E5 breakdown entries *Archive Postgres WAL through Canopy*, *Restore Postgres to a point in time* and *Graph Postgres clusters* rest on that and have no cards yet.
- Apps already consume host-provided things through declared needs that an operator maps onto site resources (external volumes onto site volumes, external services onto site services).

## Behaviour

### Relationship to E5's Postgres model

- Managed clusters replace E5's model. They are the only Postgres Seedling knows about: WAL archiving, point-in-time restore and cluster metrics are designed around managed clusters.
- An app can still run Postgres in a container of its own, but Seedling treats it as an opaque workload, backed up as volumes like any other.

### Clusters

- Operators create and delete named clusters on a host, each at a chosen major version, as they do site volumes.
- One shared cluster is the expected common case; several allow isolation, or two majors side by side.
- A cluster is a built-in app underneath: an app whose definition ships with Seedling, so it reuses reconciliation, lifecycle operations, gates and faults. The console, CLI and API list clusters apart from apps.

### Databases

- An app declares a named database need in BSL, as it declares an external volume.
- An operator maps the need to a cluster. Seedling then creates the database and the app's roles on that cluster. Until it is mapped, the need is unmapped, as for an unmapped external volume.
- The app reaches its database through the cluster's service. A pod that talks to the database mounts it explicitly, as for any service; a pod without the mount cannot reach it, whatever credentials it holds.
- A declaration can state a minimum major. Mapping it to a cluster of an older major is refused.
- Each database mounts at `localmount` on 5432 by default; a declaration can pick another port so one pod can mount two databases.

### Roles and privileges

- Each database has an owner role. The owner owns the database and everything in it, and is not a superuser: no access to other apps' databases or to cluster settings.
- Extensions the app declares are created by Seedling, as superuser, in the app's database.
- An app can declare additional login roles by name, such as a read-only role for reporting. Seedling creates them; the app grants them privileges itself, as the owner, in its own migrations.
- Each role authenticates with a random password Seedling generates when the role is first declared and keeps as a secret (not derived from the app seed, so seed rotation leaves it alone). Postgres checks it with SCRAM. BSL hands the app its connection details (a connection URL or its parts, password included), usable in env vars and files.

### Names on the cluster

- Database and role names are cluster-wide, so Seedling allocates them when a definition first declares the database or role (recorded with that generation, not at mapping, since evaluation needs them before any mapping can exist): readable (from the app and declared names), made unique on collision, and recorded. Seedling never derives them again from the app's name.
- BSL hands the app its allocated database and role names, which its migrations use in statements such as grants.

### Database lifecycle

- When its app is uninstalled, a database is held (decided at the split: holding renames the database and roles aside, so the app gets a fresh database under its unchanged names, as a volume does; an operator restores a held one by mapping with it named): Seedling detaches it and its roles (logins disabled) and keeps them, as for a held volume. An operator maps a held database to an app again, or drops it.
- An operator can remap a database need to another cluster only when the target cluster already holds a database and roles under the need's recorded names, put there by the operator (for instance by moving the data by hand). Seedling adopts them, resets the roles' passwords to its own, and holds the database on the old cluster.

### Versions

- An operator starts a major upgrade of a cluster, to a chosen major. Seedling stops the apps mapped to the cluster, snapshots its data, upgrades it in place, and rolls back to the snapshot if the upgrade fails. The manual path (new cluster, data moved by hand, remap) stays available.
- Each cluster has an operator-set version, which takes minor updates. Seedling flags a cluster running behind the latest minor of its major.
- PostgreSQL 18 is the floor. Clusters run official or CloudNativePG minimal images.
- Extensions come as separate extension images, mounted read-only into the cluster's container and found through PostgreSQL 18's extension control path, as CloudNativePG's image volume extensions do. An extension image matches the cluster's major, OS distribution and architecture.
- Seedling ships a catalog mapping extension names to extension images per major, starting from CloudNativePG's, and operators can add or override entries per host. A declared extension the catalog or the cluster's image cannot supply leaves the database unready, with a fault.
- Cluster and extension images are checked against the registry allowlist as any app's images are, catalog entries included. Pins apply to them as to any app's images.

### Cluster lifecycle

- An operator creates a cluster with a name, a major, a base image (from the catalog by default) and an optional budget share. A new cluster holds no databases.
- The console has a top-level section for clusters, each listing its databases and the apps mapped to them.
- Deleting a cluster is refused while any app's database need is mapped to it. Otherwise the cluster goes and its data is held, its held databases included, as for a deleted managed site volume.

### Tuning

- Seedling computes each cluster's settings the way bestool does (its pgtune-derived computation from host memory and CPUs, with headroom for the apps beside it), and an operator can override individual settings per cluster.
- bestool's budget assumes one server per host, so Seedling splits it evenly between the host's clusters, and an operator can give a cluster a different share.

### Backups and Canopy

- Each cluster is a Canopy application of type `postgres`, keyed by its name, with its own checks and backups, on Canopy's per-application backups.
- The unit of backup is the whole cluster: base backups of its data volume, frozen with its WAL, plus continuous WAL archiving, restorable to a point in time. This is E5's WAL archiving and point-in-time restore design, with Seedling configuring the cluster's archive and restore commands itself rather than an app's Postgres opting in.
- One database is recovered by restoring the cluster's backup as a new cluster, then remapping the database need onto it by adoption.

### Shells

- An operator can open a database shell on a cluster, as on an app's shells: the native psql inside the cluster's container, and bestool-psql, which Seedling embeds rather than running in a container.
- The operator chooses the role when opening the shell: a cluster superuser, or the owner of one database. bestool-psql starts read-only and needs an OTS for write mode; native psql has no such guard.
- bestool-psql's query audit is kept in Seedling's data directory, in bestool's own format, and Seedling backs it up in the shape bestool already uses for this data.
- Embedding bestool-psql gives a better story than an app could offer: it runs inside the daemon, with no client image to ship, and its query audit can join Seedling's own records.

## Implementation options

### BSL sketch

```rhai
let db = app.postgres("main")       // declared need, mapped by an operator
    .min_major(18)
    .extension("vector")
    .role("reporting");             // extra login role, granted by the app

pod.mount(db);                      // the cluster's service at localmount
api.env("DATABASE_URL", db.url());  // owner role, password included
api.env("REPORTING_ROLE", db.role("reporting").name());  // allocated name
```

Method names are placeholders until the split.

## Open questions

- [x] How an app asks for a database, and how that request reaches a cluster. Declared need, operator maps it to a cluster.
- [x] How the app connects. Through the cluster's service, with a generated password per role.
- [x] Who creates roles and extensions. Seedling, from the declaration; the app grants privileges as owner.
- [x] BSL shape, in outline. See the sketch under Implementation options; explicit pod mount; optional minimum major.
- [x] Database and role names on the cluster. Seedling allocates and records them; BSL hands them to the app.
- [x] Cluster deletion. Refused while mapped; otherwise held.
- [x] Cluster creation. Name, major, base image, optional share; starts empty.
- [x] Database lifecycle on app uninstall, and on remapping. Held on uninstall; remap only onto a matching database the operator placed.
- [x] Major version upgrades. Operator-run, in place, snapshotted first.
- [x] Minor version updates. Operator-set version per cluster.
- [x] Base images. PG18 floor, official or CloudNativePG minimal images.
- [x] How a declared extension name resolves to an extension image. A catalog Seedling ships, extendable per host.
- [x] Registry allowlist and pins. As for any app's images.
- [x] Tuning budget across several clusters. Even split, operator-overridable share.
- [x] Which role a database shell connects as. The operator chooses, superuser or one database's owner.
- [x] Where bestool-psql's query audit goes. Seedling's data directory, bestool's format.
- [x] (Tech design) Which shape bestool uses to back up bestool-psql's audit data. Each audit directory whole, as the `bestool-sql-audit-logs` type; Seedling registers that type as one of its own.
- [x] Backups. Whole cluster, base backups plus WAL, under the cluster's own Canopy application.
- [x] Restore of one database. Restore the cluster as a new cluster, then remap by adoption.
- [x] How clusters appear in the console. A top-level section, listing databases and mapped apps.
- [x] "Apps-shaped underneath". A built-in app, listed apart.
- [x] Which E5 breakdown entries this card replaces. R9 absorbs WAL archiving, point-in-time restore and cluster metrics; an issue on E5 asks for them to be dropped there. D9 needs no Postgres part on its backup declaration.

## Follow-on work

- Client certificate authentication for database roles, from Seedling's internal CA.
- Seedling rotating role passwords on its own.

## Trade-offs

- **Managed clusters over app-run Postgres.** Every Postgres app otherwise repeats the same container, tuning, upgrade and archiving work in its definition, and Seedling has to meet each through a generic interface (a named data directory, a WAL hand-off endpoint). Owning the cluster gives Seedling the facts directly and shrinks the BSL and API surface between apps and Seedling.
- **Built-in app over native infrastructure.** Clusters need lifecycle operations, gated upgrades and faults, which the app machinery already has; native actuation would rebuild them for one component.
- **Generated passwords over trust by address or client certificates.** Every Postgres client supports passwords; trust by address rests on the network layer being correct. Client certificates from Seedling's internal CA are a candidate follow-up, since Seedling would manage them.
- **Owner role over superuser or CREATEROLE.** A superuser app can read or break every other database on the cluster. CREATEROLE would let an app make cluster-wide role names Seedling has not allocated. An app that wants to create its own roles (such as reporting roles) instead declares them and copes with them already existing.
- **No name mapping at authentication.** Postgres maps user names only for peer, ident, certificate and GSS authentication, and the client still connects under the real role name. A pooler could alias names on the connection, but role names also appear inside SQL (grants), which no connection-level mapping reaches. So the app learns the allocated names instead.
- **Remap by adoption rather than by Seedling moving data.** Seedling stays out of copying databases between clusters; the operator moves them by hand, and Seedling only checks the target matches and takes it over.
- **Explicit database mounts over mounts inferred from use.** Inferring would mean tracking `db`'s values through the script, which breaks once a value is rebuilt by string formatting or passed through a volume, so the mount would be silently missing in the less obvious cases. Explicit mounts match services and keep network access visible in the definition.
- **Whole-cluster backups without per-database dumps.** Restoring as a new cluster and remapping by adoption already recovers one database, so dumps would add a second backup path for no new capability.
- **Named operator-made clusters over one per host or one per app.** One per host makes upgrades and outages hit every app at once and leaves no room for two majors side by side. One per app splits memory tuning across clusters and multiplies archives. Named clusters cover both cases at an operator's choice.
