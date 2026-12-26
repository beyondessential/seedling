---
id: BKP
---

# Backups

Applies to the backups the [runtime](../overview.md#runtime) runs through [Canopy](../overview.md#canopy) of its own state and logs, of [Postgres clusters](postgres/clusters.md#backups), and of the volumes apps [declare backups](../language/backup.md) of: the backup types it registers, how it stages the journal logs they carry, what starts a run, and how a run reaches Canopy's repository and reports to it.

## Borrowed terms

| term | meaning |
| --- | --- |
| backup type | the name a machine agent registers a kind of backup under, and Canopy schedules, issues credentials and tracks snapshots under, per Canopy's [device backups](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/backup.md#backup-type) (BAK) |
| backup source, instance | a backup type with an optional instance, which a machine agent registers and Canopy schedules and tracks snapshots under, per Canopy's [capabilities](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/backup.md#capabilities) (BAK) |
| run | one attempt at a backup of one backup source, named by a run identifier the machine agent mints, per BAK |
| snapshot moment | the moment a run froze the data it backs up, per BAK |
| backup target | the coordinates and passphrase of the group's repository that Canopy hands a machine agent, per BAK's [target](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/backup.md#target) |
| repository | the kopia repository a backup target names, in the [kopia](https://kopia.io/docs/) repository format |
| ignore file | a file named `.kopiaignore`, whose rules leave files out of a snapshot, per kopia's [ignore files](https://kopia.io/docs/advanced/kopiaignore/) |
| cache directory tag | a file named `CACHEDIR.TAG` marking the directory that holds it as one not worth backing up, per the [Cache Directory Tagging Specification](https://bford.info/cachedir/) |

## Terminology

### Own backup type

A backup type the runtime registers for its own state, which no app declares.

| type | holds | started by |
| --- | --- | --- |
| `seedling-config` | the host's [configuration](#configuration) | a [configuration change](#configuration-changes), Canopy, or an operator |
| `seedling-logs` | the [audit log](audit-log.md) and the [journal logs](#journal-logs) | Canopy, or an operator |
| `bestool-sql-audit-logs` | the [database shell audit](#database-shell-audit) | Canopy, or an operator |

### Backup sources

The runtime's backup sources are each own backup type, as a source with no instance, each [Postgres cluster](postgres/clusters.md#backups)'s source, of type `postgres` with the cluster's key as its instance, and each [app backup](#app-backups)'s source, of the type the app declares with the app's name as its instance.
Where this spec speaks of a type's runs, back-off, snapshots, outcome and fault, it means those of a backup source.

### Configuration

What an operator asked of the host and would have to recreate by hand without it.

### Journal logs

The entries in the [system journal](actuation.md#container-logs) that carry `SEEDLING_APP` or `SEEDLING_INFRA`: those of the daemon, the [web interface](../web/serving.md), the infrastructure containers and apps' workload containers, and the [breadcrumbs](actuation.md#breadcrumbs).

## Configuration contents

A `seedling-config` snapshot MUST hold, for each registered [app](../overview.md#app):

- its [definition bundle](../overview.md#definition-bundle) and the [provenance](../interface/definitions.md#provenance-reporting) recorded with it;
- the value of each of its parameters, the values of [secret parameters](secrets.md#secret-parameter) included;
- its [app seed](secrets.md#app-seeds);
- its [app priority](priority.md#app-priority), the scale an operator set for each of its deployments, the resources an operator [stopped](../interface/app-control.md#resource-stop), and its [action schedules](scheduled-actions.md#schedule-records);
- the images [pinned](images.md#pins) to it.

It MUST also hold, for the host:

- its [templates](../interface/templates.md#template);
- its [site volumes](site-resources.md#site-volume), [site services](site-resources.md#site-service) and [site ingresses](site-resources.md#site-ingress), with their [attachments](site-resources.md#attachment) and the mappings of apps' external volumes and services onto them;
- its TLS [policies](tls/certificates.md#policies), [DNS providers](tls/certificates.md#dns-providers) with their credentials, and [ACME settings](tls/certificates.md#acme-accounts-and-settings);
- its [operator-supplied certificates](tls/certificates.md#operator-supplied-certificates) with their keys, and its pending [certificate signing requests](tls/certificates.md#certificate-signing-requests) with their keys;
- its allowed image registries;
- its authorised and revoked [keys](../interface/keys.md);
- its [crash-loop settings](../interface/faults.md#crash-loop-settings);
- its [Canopy DNS settings](canopy-dns.md#settings);
- its [Postgres clusters](postgres/clusters.md#clusters), each with its major version, base image, budget weight and setting overrides, and the entries an operator added to its [host catalog](postgres/clusters.md#host-catalog).

For each registered app, it MUST also hold each of its [Postgres databases](../language/postgres.md#postgres-database)' recorded names, its roles' passwords and its mapping.
It MUST hold the record of each [held database](postgres/databases.md#held-databases).

A `seedling-config` snapshot MUST NOT hold the Canopy registration, the [records of DNS names](canopy-dns.md#records), the generation history, gate holds, ACME accounts, runtime-managed certificates, or any record of what the runtime has running or has observed.

> [!NOTE]
> A rebuilt host derives its running state again from its configuration, and enrols afresh rather than restoring a registration.

### Configuration secrets

A snapshot MUST hold secret parameter values, seeds, Postgres role passwords, DNS provider credentials and certificate keys in plain form, protected by the repository's own encryption.
The runtime MUST NOT put the [secret key](secrets.md#secret-key) in a snapshot, or anything protected under it.
Where the runtime stages a `seedling-config` snapshot's content on the host before it is uploaded, it MUST write it readable by its owner only, MUST remove it when the run ends, and MUST remove any it finds left behind when it starts.

> [!NOTE]
> A host whose secret key is sealed to hardware that has failed can only be recovered from a snapshot that does not depend on that key.

### Configuration consistency

The runtime MUST read a snapshot's configuration from one consistent view of its records, and the snapshot moment is the moment of that view.
When any part of the configuration cannot be read or decrypted, the run MUST fail, naming the part, and MUST NOT snapshot the rest without it.

### Configuration layout

A `seedling-config` snapshot is a directory tree.

| path | holds |
| --- | --- |
| `FORMAT` | the layout's version, as the text `seedling-config 1` |
| `apps/<app>/definition/` | the app's definition bundle, file for file |
| `apps/<app>/seed` | the app's seed, as its raw bytes |
| `apps/<app>/` other files | the app's provenance, parameter values and operator settings |
| `host/` | the host's configuration |

Each file other than the definition bundle and the seed MUST be a JSON document, or the format the thing it holds is conventionally kept in, such as PEM for a certificate or a key.
The runtime MUST change the version in `FORMAT` whenever it changes the layout or the shape of a file in a way an earlier version of the runtime could not read.

> [!NOTE]
> One file per thing lets the repository store only what changed between snapshots, and lets a person find an app's parameters in a restored snapshot by hand.

## Log contents

A `seedling-logs` snapshot is a directory tree.

| path | holds |
| --- | --- |
| `FORMAT` | the layout's version, as the text `seedling-logs 1` |
| `audit/` | the [audit log](#audit-log-files)'s files, each under its own name |
| `journal/` | the [journal logs](#journal-logs) |

The runtime MUST change the version in `FORMAT` whenever it changes the layout or the shape of a file in a way an earlier version of the runtime could not read.

### Audit log files

A `seedling-logs` snapshot MUST hold under `audit/` the [audit log](audit-log.md#storage)'s live file and the files an external tool has rotated it into, and nothing else.
A rotated file is a file in the live file's directory whose name is the live file's name followed by `.` or `-` and a suffix, such as `audit.log.1`, `audit.log.2.gz` or `audit.log-20261203`.
The snapshot MUST hold the live file as it stood at the snapshot moment, up to its last complete entry, even as entries are written during the run.
A run MUST fail when the live file's directory cannot be read, and MUST NOT fail only because the live file is absent.

> [!NOTE]
> The live file can be briefly absent between a rotation and the next entry, so its absence alone is not a failure.
>
> Other files an operator keeps beside the audit log are not Seedling's to back up.
>
> An entry still being written at the snapshot moment is in the next snapshot instead, so no snapshot holds a part of an entry.

### Journal log files

The runtime MUST stage the [journal logs](#journal-logs) into a staging directory on the host as they are written to the system journal, whether or not the host is [enrolled](canopy.md#enrolled).
A `seedling-logs` snapshot MUST hold under `journal/` every entry staged by the snapshot moment that no earlier successful run's snapshot holds, up to the last complete entry.

| path under `journal/` | holds |
| --- | --- |
| `infra/<component>/<date>.export` | the snapshot's entries of that day from the infrastructure component `proxy`, `resolver`, `nat64`, `daemon` or `web` |
| `apps/<app>/<date>.export` | the snapshot's entries of that day from the app's workload containers, and its breadcrumbs |

`<date>` is the UTC day on which the journal recorded an entry, as `YYYY-MM-DD`.
An entry belongs to an app by its `SEEDLING_APP` field, and otherwise to an infrastructure component by its `SEEDLING_INFRA` field, as [container logs](actuation.md#container-logs) attaches them.
The runtime MUST stage an app's entries whether or not the app is still registered.

Each file MUST hold its entries in the system journal's [export form](../platform/linux.md#logs), in the order the journal holds them, with every field the journal recorded for each entry.

The runtime MUST record durably the journal position of the last entry it staged, and MUST resume staging after it when it starts, so that no entry the journal still holds is staged twice or skipped.
When the journal no longer holds that entry, the runtime MUST resume from the oldest entry the journal holds, MUST log that the entries between were lost, and MUST file [`logs_culled`](faults.md#reporting-faults) naming the timestamps either side of the gap.
With no position recorded, the runtime MUST start from the oldest entry the journal holds.

The runtime MUST write the staging directory readable by its owner only.

When the runtime cannot read the journal or write the staging directory, it MUST log the failure, file [`log_staging_failed`](faults.md#reporting-faults), and retry, with a wait that starts at one second, doubles with each consecutive failure, and is capped at one minute.
A run MUST snapshot the entries already staged whether or not staging is failing, and MUST fail when the staging directory cannot be read.

> [!NOTE]
> The journal's own retention is often only a few days, so staging as entries are written keeps them through a gap in runs, including on a host not yet enrolled.
>
> Container output carries whatever an app prints, secrets included, which is why the staging directory is as private as the configuration staging.

#### Staging retention

The runtime MUST remove a staged entry once a successful run's snapshot holds it.
While the host is not enrolled, the runtime MUST remove staged entries more than 3 days old.
While the host is enrolled, or the [registration](canopy.md#unreadable-registration) cannot be read, the runtime MUST remove staged entries more than 30 days old.
An entry's age is the time since the journal recorded it.

The filesystem holding the staging directory is under pressure while less than 10% of its size is free to unprivileged users.
The runtime MUST check for pressure at least once a minute.
While the filesystem is under pressure, the runtime MUST remove staged entries oldest first until it is not, and MUST NOT remove an entry less than 7 days old for pressure.
The runtime MUST log each removal of staged entries that no successful run's snapshot holds.
When a removal for pressure takes such entries, the runtime MUST also file [`logs_culled`](faults.md#reporting-faults).
A removal MUST NOT fail a run in progress, nor change what its snapshot holds.

> [!NOTE]
> In normal running the staging directory holds only what the next run carries; the age limits bound it while runs are not succeeding, and pressure bounds it before it can crowd out the apps whose storage shares the filesystem.
> A host still enrolled but cut off from Canopy keeps the longest record, as that is when the logs are most wanted afterwards, while a host with no registration may never upload what it stages.
>
> Each snapshot holds only the entries staged since the previous successful run, so one day's entries are spread over several snapshots, and an entry leaves the repository with the snapshot holding it.
> A retention policy for `seedling-logs` that thins out snapshots within its window loses entries; one that keeps every snapshot until it expires does not.

## Database shell audit

A `bestool-sql-audit-logs` snapshot MUST hold the [database shell audit](../interface/shells.md#database-shell-audit) directory whole, as it stands at the snapshot moment, mapped to its absolute path, as bestool backs up its own client's audit directories under that type.

> [!NOTE]
> Sharing bestool's type and shape lets Canopy and bestool's audit tools read a Seedling host's database shell audit as they read any other host's.

## App backups

The runtime's app backups are the [backups](../language/backup.md#app-backup) declared by the current generation of each app in the `Installed` [install phase](../overview.md#install-phase).

> [!NOTE]
> An app backup's instance is its app's name, which is also the key of the application an app [relying on Canopy](canopy-reporting.md#relying-on-canopy) is reported as, so Canopy names such an app's backups by its application.
> Canopy names the backups of any other app by the instance alone.

### App backup contents

An app backup's snapshot is a directory tree holding the contents of each volume the backup covers, as they stood when the run froze them, or as they stand during the upload where the run [reads them live](#freezing-app-volumes).

| path | holds |
| --- | --- |
| `volumes/<name>/` | the app's volume `<name>` |
| `external/<name>/` | what the app's external volume `<name>` is mapped to |

A run MUST resolve each external volume the backup covers against the host's [external mappings](site-resources.md#external-mappings) when it freezes the volumes.
An external volume mapped to a managed or snapshot [site volume](site-resources.md#site-volumes), or to another app's exported volume, is backed up as that volume.
A run MUST fail, naming the external volume, where one the backup covers is unmapped or mapped to a bind site volume.

> [!NOTE]
> A bind site volume is a host path the operator supplies and keeps, so it is the operator's to back up.
> A site volume mapped into several apps that each back it up is in each of their snapshots.

A snapshot leaves out the files that an ignore file in a volume excludes, and what a directory holding a cache directory tag has in it.

> [!NOTE]
> An app keeps what is not worth restoring, such as thumbnails or a cache, out of its backups by writing these files in its own volumes.
> Nothing reports what was left out, so an app that did not mean to write one finds out when it restores.

### Freezing app volumes

Where every volume an app backup covers, external volumes resolved, is stored as a [snapshottable volume](actuation.md#volume-storage), a run MUST freeze them by taking a read-only snapshot of each.
Such a run MUST read the backup's contents from those snapshots alone.
The run's snapshot moment is the moment it began taking them.
The runtime MUST remove a run's read-only snapshots when the run ends.
It MUST remove any read-only snapshot of a run it finds left behind when it starts.

> [!NOTE]
> The volumes are frozen one after another, each consistent within itself, rather than together at one instant.

Where a volume the backup covers is not stored as a snapshottable volume, the run MUST read every volume the backup covers as it stands during the upload.
Such a run has no snapshot moment.
The runtime MUST NOT report a snapshot moment for such a run.
The runtime MUST NOT record a snapshot moment on such a run's snapshot.

> [!NOTE]
> A host runs without a snapshotting volume store only where it was started with the platform's opt-out, as for development, so a backup read live is better than none there.
> A live read has no single moment its data describes, and Canopy dates a run that reports none by when it received the run's report.

Such a run MUST read each volume through a view through which it cannot be written.
A view MUST NOT follow a symbolic link in the volume to what it names.
The runtime MUST take a run's views away when the run ends.
It MUST take away any view it finds left behind when it starts.
The runtime MUST NOT remove what is in a view by descending into it.
Where the runtime cannot confirm that a view is gone, it MUST fail rather than remove anything where the view stood.

When the runtime cannot take away one of a run's snapshots or views, it MUST file [`backup_view_left`](faults.md#reporting-faults).
It MUST log the failure.
The runtime MUST try again until none of that app backup's are left, with a wait that starts at one minute, doubles with each failure, and is capped at one hour.
It MUST NOT try again while a run of the same backup source is in progress.

> [!NOTE]
> What is in a view is the volume itself, so removing a view's contents, or removing a view that is still there, destroys the data the backup is of.
> Were a view to follow symbolic links, an app writing to its volume during the upload could have the run back up a file of the host's.

A run MUST fail, naming the volume, where the runtime cannot tell how a volume the backup covers is stored.

The app's workloads MUST go on running while a run freezes and uploads its volumes.

### Runs outliving their app backup

An app backup stops being one of the runtime's app backups when its app is uninstalled, or when a new generation of the app no longer declares it.
A run in progress at that moment MUST go on to its end, covering the volumes the backup declared when the run started.
The uninstall, the new generation, or a [deregistration of the app](app-teardown.md#deregistration) MUST NOT wait for the run.

The runtime MUST report such a run's outcome to Canopy as it does any other run's.
The runtime MUST NOT file `backup_failed` when such a run fails.
When the app is deregistered, the runtime MUST keep any report of its backups' runs still waiting to be sent.
When the app is deregistered, the runtime MUST NOT record the outcome of a run that ends afterwards.

> [!NOTE]
> A run that has frozen its volumes no longer depends on the app, so letting it finish leaves a last backup of data that is going away.
> A run that has yet to freeze them, or that reads them live, can fail as they go.
> An outcome recorded under a deregistered app's name would be inherited by the next app registered under it.

## Registration

While the host is [enrolled](canopy.md#enrolled), the runtime MUST register every backup source with Canopy, naming each in Canopy's `sources`.
It MUST register them after each [new registration](canopy.md#new-registration), each time it starts while enrolled, each time a Postgres cluster is created or deleted, and each time the app backups change.
It MUST retry a registration that does not succeed until one does.
While it cannot read the Postgres clusters, or the apps and their declarations, the runtime MUST NOT register, so that no source is left out as though it were gone.

> [!NOTE]
> Canopy records a type the machine has not registered before as enabled only where the type's fleet-wide default enables it, so participation, like the schedule, is set in Canopy.

## Starting a run

The runtime MUST start a run of a backup source when the response to the [host report](canopy-reporting.md#report-response) lists that source in `backup_sources_now`, and MUST NOT act on `backup_now`.
It MUST ignore a source the response lists that is not one of its backup sources.
It MUST start a run of a source when an operator asks for one, through [`/backups/run`](../interface/backups.md#running-a-backup) for an own backup type or an app backup, or [`/postgres/clusters/backup`](../interface/postgres.md#backing-up-a-cluster) for a cluster, whatever back-off is in force for the source.

The runtime MUST run at most one run of each backup source at a time.
A start of a source while a run of it is in progress MUST NOT start a second run.

The runtime MUST carry out one run at a time on the host, whatever the backup sources.
A run started while another is being carried out MUST wait its turn.
Waiting runs MUST take their turns in the order they were started.
A waiting run is in progress.
A run MUST NOT fetch anything from Canopy or freeze anything before its turn.
A run of an app backup MUST fail where its app was deregistered before the run's turn, whether or not another app has been registered under the name since.

> [!NOTE]
> Canopy can list every source of a host at once, as after an outage, and uploading them together would take the disk and the network from the apps.

After a run of a backup source fails, the runtime MUST NOT start another run of it until a back-off has passed, which starts at one minute, doubles with each consecutive failure of that source, and is capped at one hour.
A successful run MUST reset the back-off of its source.
A restart MUST NOT reset a back-off.

> [!NOTE]
> Canopy keeps listing a type as due on every report until a run of it succeeds, so without a back-off a persistent failure would start a run every minute.

### Configuration changes

The runtime MUST start a run of `seedling-config` once the configuration has changed and then gone 5 minutes without changing again.
A change made after a run of `seedling-config` has read the configuration MUST start one further run once that run ends and the change has settled.
The runtime MUST record durably that the configuration has changed since the last successful run of `seedling-config`, and MUST start a run for a change recorded before a restart.
Until a run of `seedling-config` has succeeded under the registration the runtime holds, the configuration counts as changed.

While the host is not enrolled, or Canopy cannot be contacted, the runtime MUST keep a change pending and start the run once it can.

> [!NOTE]
> Settling lets a burst of edits, such as installing an app and setting its parameters, make one snapshot.

## Running a backup

For each run, the runtime MUST mint a run identifier, a random UUID, and MUST send it with every request it makes for the run.

A run MUST:

1. fetch the backup target;
2. fetch credentials for the run's backup source, with the `backup` purpose;
3. freeze what the type holds, recording the moment it did so as the snapshot moment, unless it reads the data live as [freezing app volumes](#freezing-app-volumes) allows;
4. snapshot it into the repository;
5. report the run's outcome.

The runtime MUST fetch the backup target afresh for each run, and MUST NOT keep the repository passphrase once the run ends.
It MUST fetch fresh credentials before those it holds expire, for as long as the run needs them.
It MUST NOT give storage credentials to anything other than the run they were issued for.

### Stalled runs

A run is stalled when an hour has passed during its upload in which no more was read, hashed or uploaded.
The runtime MUST end a stalled run as failed, with a failure that says it stopped making progress.

> [!NOTE]
> The host's other backups wait for a run to end, so one that never ended would stop them all.

### Skipped runs

When Canopy refuses the backup target because the device belongs to no live machine, because the machine belongs to no group, or because its group has no backup configuration or one that is not ready, the run is skipped.
A skipped run MUST end without fetching credentials or reporting to Canopy, and MUST NOT file or clear `backup_failed`.
A skipped run MUST record Canopy's reason as its outcome, and MUST count as a failure for the type's back-off.
A skipped `seedling-config` run MUST leave a configuration change pending.

> [!NOTE]
> Canopy has nowhere to put a backup until an operator sets the group up, which is not a fault on the host.

When Canopy refuses the target or credentials because a rotation of the group's passphrase is in progress, the runtime MUST retry the request without failing the run, with a wait between attempts that grows up to a cap.
It MUST fail the run once Canopy has refused it this way for an hour.

### Snapshot identity

The runtime MUST file each backup source's snapshots under one snapshot source that is the same for every run of the source on the host, as BAK's [snapshot sources](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/backup.md#snapshot-sources) give it, so that Canopy and its retention policies see the source's snapshots as one series.
A snapshot MUST name as its user `canopy`, and as its host the [registration](canopy.md#registration)'s server identifier.
An app backup's snapshot source MUST name a path ending in `apps/<app>/<type>`, with the app's name and the backup type.
A snapshot MUST carry the tags `canopy-type`, the backup type, `canopy-run`, the run identifier, and `canopy-device`, the registration's device identifier, and for a source with an instance, `canopy-instance`, the instance.

> [!NOTE]
> These are the snapshot source and tags bestool's agent files its snapshots under, so a group's repository reads the same whichever agent a machine runs.

### Progress

While a run is uploading, the runtime MUST report its progress to Canopy, no more often than once every 10 seconds.
The runtime MUST NOT fail or abandon a run because a progress report was refused or could not be sent.

### Outcome

The runtime MUST report the outcome of every run it started, successful or failed, once, other than a [skipped run](#skipped-runs).
A successful run's report MUST carry the snapshot identifier, the snapshot moment where the run has one, and the bytes the run uploaded.
A failed run's report MUST carry the failure.

The runtime MUST record durably the outcome of the latest run of each backup source, and when the latest successful run of each source ended.

When a report cannot be sent because Canopy cannot be contacted, or cannot take it just now, the runtime MUST keep it durably and send it once Canopy can be contacted.
A report Canopy refuses outright is not kept.
For each backup source, the runtime MUST keep at most the 100 most recent reports waiting to be sent, dropping the source's oldest to keep a newer one.
It MUST log each report it drops.
The runtime MUST send kept reports oldest first.

> [!NOTE]
> Canopy can go on handing out targets while it cannot take reports, and each run then keeps one more; the bound stops that growing without limit, at the cost of Canopy never hearing the oldest outcomes.

A [deregistration](canopy.md#deregistration) MUST cancel any run in progress, and the runtime MUST discard the reports it holds for runs under the discarded registration.
A run so cancelled MUST NOT be recorded or reported.

## Failure fault

When a run fails, the runtime MUST file a [`backup_failed`](faults.md#reporting-faults) fault whose subject is the run's type, or for a source with an instance its instance, and MUST log the failure.
For an app backup, the runtime MUST instead file `backup_failed` against the app, as an [app fault](faults.md#app-faults) whose subject is the backup type.
The fault MUST carry the latest failure of that source.
The fault MUST clear when a run of that source succeeds, when a cluster whose source it is is deleted, when the app backup whose source it is stops being one of the [app backups](#app-backups), or on a [deregistration](canopy.md#deregistration).
