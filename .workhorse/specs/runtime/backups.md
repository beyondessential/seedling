---
id: BKP
---

# Backups

Applies to the backups the [runtime](../overview.md#runtime) runs through [Canopy](../overview.md#canopy) of its own state: the backup types it registers, what starts a run, and how a run reaches Canopy's repository and reports to it.

## Borrowed terms

| term | meaning |
| --- | --- |
| backup type | the name a machine agent registers a kind of backup under, and Canopy schedules, issues credentials and tracks snapshots under, per Canopy's [device backups](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/backup.md#backup-type) (BAK) |
| run | one attempt at a backup of one backup type, named by a run identifier the machine agent mints, per BAK |
| snapshot moment | the moment a run froze the data it backs up, per BAK |
| backup target | the coordinates and passphrase of the group's repository that Canopy hands a machine agent, per BAK's [target](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/backup.md#target) |
| repository | the kopia repository a backup target names, in the [kopia](https://kopia.io/docs/) repository format |

## Terminology

### Own backup type

A backup type the runtime registers for its own state, which no app declares.

| type | holds | started by |
| --- | --- | --- |
| `seedling-config` | the host's [configuration](#configuration) | a [configuration change](#configuration-changes), or Canopy |
| `seedling-logs` | the [audit log](audit-log.md) | Canopy |

### Configuration

What an operator asked of the host and would have to recreate by hand without it.

## Registration

While the host is [enrolled](canopy.md#enrolled), the runtime MUST register every own backup type with Canopy.
It MUST register them after each [new registration](canopy.md#new-registration), and each time it starts while enrolled, and MUST retry a registration that does not succeed until one does.

> [!NOTE]
> Canopy records a type the machine has not registered before as enabled only where the type's fleet-wide default enables it, so participation, like the schedule, is set in Canopy.

## Starting a run

The runtime MUST start a run of a type when the response to the [host report](canopy-reporting.md#report-response) lists that type to back up now.
It MUST ignore a type the response lists that is not an own backup type.

The runtime MUST run at most one run of each type at a time.
A start of a type while a run of it is in progress MUST NOT start a second run.

After a run of a type fails, the runtime MUST NOT start another run of it until a back-off has passed, which starts at one minute, doubles with each consecutive failure of that type, and is capped at one hour.
A successful run MUST reset the back-off of its type.
A restart MUST NOT reset a back-off.

> [!NOTE]
> Canopy keeps listing a type as due on every report until a run of it succeeds, so without a back-off a persistent failure would start a run every minute.

### Configuration changes

The runtime MUST start a run of `seedling-config` once the configuration has changed and then gone 5 minutes without changing again.
A change while a run of `seedling-config` is in progress MUST start one further run once that run ends and the change has settled.
The runtime MUST record durably that the configuration has changed since the last successful run of `seedling-config`, and MUST start a run for a change recorded before a restart.

While the host is not enrolled, or Canopy cannot be contacted, the runtime MUST keep a change pending and start the run once it can.

> [!NOTE]
> Settling lets a burst of edits, such as installing an app and setting its parameters, make one snapshot.

## Running a backup

For each run, the runtime MUST mint a run identifier, a random UUID, and MUST send it with every request it makes for the run.

A run MUST:

1. fetch the backup target;
2. fetch credentials for the run's type, with the `backup` purpose;
3. freeze what the type holds, recording the moment it did so as the snapshot moment;
4. snapshot it into the repository;
5. report the run's outcome.

The runtime MUST fetch the backup target afresh for each run, and MUST NOT keep the repository passphrase once the run ends.
It MUST fetch fresh credentials before those it holds expire, for as long as the run needs them.
It MUST NOT give storage credentials to anything other than the run they were issued for.

When Canopy refuses the target or credentials because a rotation of the group's passphrase is in progress, the runtime MUST retry the request without failing the run, until the run's other requirements give it up.

### Snapshot identity

The runtime MUST file each type's snapshots under one snapshot source that is the same for every run of the type on the host, so that Canopy and its retention policies see the type's snapshots as one series.
A snapshot MUST name as its user `canopy`, and as its host the [registration](canopy.md#registration)'s server identifier.
A snapshot MUST carry the tags `canopy-type`, the backup type, `canopy-run`, the run identifier, and `canopy-device`, the registration's device identifier.

> [!NOTE]
> These are the snapshot source and tags bestool's agent files its snapshots under, so a group's repository reads the same whichever agent a machine runs.

### Progress

While a run is uploading, the runtime MUST report its progress to Canopy, no more often than once every 10 seconds.
The runtime MUST NOT fail or abandon a run because a progress report was refused or could not be sent.

### Outcome

The runtime MUST report the outcome of every run it started, successful or failed, once.
A successful run's report MUST carry the snapshot identifier, the snapshot moment, and the bytes the run uploaded.
A failed run's report MUST carry the failure.

When a report cannot be sent, the runtime MUST keep it durably and send it once Canopy can be contacted.

A [deregistration](canopy.md#deregistration) MUST cancel any run in progress, and the runtime MUST discard the reports it holds for runs under the discarded registration.
