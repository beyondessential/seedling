---
id: BKD
---

# App backups

Applies to the BSL `Backup` type, through which a script declares the backups of its app's volumes that the runtime runs through Canopy.

## Borrowed terms

| term | meaning |
| --- | --- |
| backup type | the name a machine agent registers a kind of backup under, and by which Canopy sets the schedule and retention policy backups of that kind follow, per Canopy's [device backups](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/backup.md#backup-type) (BAK) |

## Terminology

### App backup

A backup of some of an app's volumes, declared under a backup type, which the runtime runs as one of the host's [backup sources](../runtime/backups.md#backup-sources).

## Declaration

`app.backup(type: string)` MUST declare the app's backup of the backup type `type`.
`app.backup` MUST return the backup as a `Backup` [builder](overview.md#builder).
Calls that give the same `type` MUST return the same backup.
How the runtime registers and runs an app backup is specified in [app backups](../runtime/backups.md#app-backups).

An app backup is declared only in the [static context](app.md#static-context).
`app.backup` MUST throw when called in the action context.
`app.backup` MUST throw when called in the [validator context](app.md#validator-context).

A backup type MUST begin with a lowercase ASCII letter.
A backup type MUST consist of one or more segments of lowercase ASCII letters and digits joined by single hyphens, as the regular expression `^[a-z][a-z0-9]*(-[a-z0-9]+)*$` gives.
A backup type MUST be at most 63 characters long.
`app.backup` MUST throw when given any other value.
`app.backup` MUST throw when given one of the runtime's [own backup types](../runtime/backups.md#own-backup-type), or `postgres`, the type of [Postgres cluster backups](../runtime/postgres/clusters.md#backups).

> [!NOTE]
> A backup type takes its schedule and retention from Canopy across the whole fleet, so an app declaring one of the runtime's own types would take on the policy set for the runtime's state.

## Builder methods

`backup.volume(volume: Volume)` and `backup.volume(volume: ExternalVolume)` MUST add `volume` to the volumes the backup covers.
`backup.volume(volume: Volume)` and `backup.volume(volume: ExternalVolume)` MUST return `backup`.
Adding a volume the backup already covers MUST leave the backup as it was.
`backup.volume` MUST throw when given a [tmpfs](volume.md#storage-options) volume.
`backup.volume` MUST throw when called in the [action context](app.md#action-context).
`backup.volume` MUST throw when called in the [validator context](app.md#validator-context).
A definition in which a volume a backup covers is a tmpfs volume MUST fail to evaluate, with an error naming the volume, whichever of the two was declared first.

A backup covering an [external volume](volume.md#external-volume) covers whatever the external volume is mapped to when a run freezes it, as [app backup contents](../runtime/backups.md#app-backup-contents) specifies.

A volume MAY be covered by more than one of the app's backups.
Files in a volume can leave others out of its backups, as [app backup contents](../runtime/backups.md#app-backup-contents) specifies.

A definition that declares a backup covering no volume MUST fail to evaluate, with an error naming the backup's type.

> [!NOTE]
> Every volume declared in the static context is named, so a backup always covers volumes a restore can find again by name.
