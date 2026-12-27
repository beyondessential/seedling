---
id: ACTU
---

# Actuation

Applies to how the [runtime](../overview.md#runtime) realises resource instances on the [host](../overview.md#host): workload containers and their logs, the user namespaces and ID ranges of workload, shell session and infrastructure containers, volume storage and its mounts, and held volumes.

## Terminology

### Data directory

The host directory, named by the daemon's `--data-dir` option, in which the runtime keeps its persistent state and the storage of named non-tmpfs volumes.

### Tmpfs location

The host directory, on a tmpfs filesystem, in which the runtime keeps the storage of tmpfs volumes.

### Workload container

A container the runtime runs for a Deployment or Job instance.

### Infrastructure container

A container the runtime runs for itself rather than for an [app](../overview.md#app): the proxy, the resolver or the [NAT64 translator](nat64.md#translator).

### Breadcrumb

A log entry the runtime writes to record one of its own actions on an app.

### Held volume

The preserved data of a volume the runtime would otherwise have deleted, kept until an operator confirms its deletion or restores it.

### ID range

The block of 65536 host user and group IDs onto which the user namespace of each of a range holder's containers maps the container's own IDs 0 to 65535.

### Range holder

A pod instance, a shell session, the proxy or the resolver: that which an ID range is allocated to, whose containers all map that range.

## Deployment and Job instances

When starting a Deployment or Job instance, the runtime MUST ensure that the instance's pod network exists, ensure that the container image is present on the host, and start the container under process supervision.
The runtime MUST pull the image if it is not present, as [IMG](images.md#image-pulls) specifies.

Before the container starts, the runtime MUST ensure that each anonymous volume the container mounts exists, creating and seeding one it finds absent as [volume creation and seeding](#volume-creation-and-seeding) requires.

When stopping a Deployment or Job instance, the runtime MUST stop the supervised container process.
Once the process has stopped, the runtime MUST remove the instance's pod network and every anonymous volume created for the instance.

## Container hardening

The runtime MUST start every workload container with the settings below.
A script MAY change a setting only through the definition method the table names.

| setting | default | script adjustment |
| --- | --- | --- |
| Linux capabilities | all dropped | [`cap_add`](../language/container.md#privileges) adds a named capability back |
| privilege escalation | disabled | none |
| root filesystem | the default [`writable_rootfs`](../language/container.md#privileges) gives | `writable_rootfs` makes it writable, and no tmpfs is mounted at `/tmp` |
| process limit | the default [`pids_limit`](../language/container.md#resource-limits) gives | `pids_limit` sets another limit |
| open file limit | 65536, soft and hard | none |
| user namespace | a [user namespace](#user-namespaces) of its own | none |
| access confinement | the runtime's own policy, as [container confinement](#container-confinement) sets out | none |

A container whose definition [names a user](../language/container.md#privileges) MUST be started as that user.

> [!NOTE]
> With privilege escalation disabled, a process that starts as root and drops to another user from inside the container cannot be relied on to work.
> A container that needs to run as a non-root user names that user in its definition.

## Container confinement

This section applies to every workload container, every infrastructure container and the container of every [shell session](../interface/shells.md#shell-session).

Where the host enforces a mandatory access control policy on its programs, the runtime MUST start each container under a confinement policy of the runtime's own.
That policy MUST deny a container everything the container runtime's default policy denies it, except that it MUST let the processes of a container signal and inspect each other whatever further policies the container runtime has confined them under.
Where the host enforces no such policy, the runtime MUST start the container without naming one.

If the host enforces such a policy and the runtime's own is not loaded, or if the runtime cannot establish either, it MUST start the container under the container runtime's default policy.
The runtime MUST NOT start a container unconfined on that account.
Where the runtime's own policy is loaded, the runtime MUST start the container under it, including where it is loaded in a mode that denies the container nothing.

> [!NOTE]
> With privilege escalation disabled, a container can end up confined under two policies at once, and a default policy that only recognises its own name then denies the container's processes signals from each other.
> Programs that coordinate by signals, PostgreSQL among them, hang without an error.
> The default policy keeps the host protected and most programs working, so falling back to it and reporting it costs less than starting nothing.
> An operator who puts the runtime's own policy in a mode that denies nothing is watching what it would otherwise deny, and the default policy denies the very signals the runtime's own exists to allow.

The runtime MUST determine whether its policy is loaded each time it starts a container, and on each reconciliation iteration.
While the container runtime is [unavailable](infrastructure.md#unavailable-backends), the runtime MUST neither file nor clear the faults below.
While the host enforces such a policy and the runtime's own is not confining containers, whether because it is not loaded or because it is loaded in a mode that denies them nothing, the runtime MUST file [`confinement_policy_missing`](faults.md#host-faults).
While the runtime cannot establish whether the host enforces such a policy, or whether its own is loaded, the runtime MUST file [`confinement_policy_undetermined`](faults.md#host-faults), and MUST NOT report the policy as missing.

The [Linux platform](../platform/linux.md#container-confinement) settles which policy that is.

## User namespaces

The runtime MUST run every container of a [range holder](#range-holder) (every workload container, the proxy, the resolver, and the container of every [shell session](../interface/shells.md#shell-session)) in a user namespace of its own.
The user namespace MUST map the container's user and group IDs 0 to 65535 onto its holder's [ID range](#id-range), and no other IDs.
The runtime MUST create the container's network, mount, IPC, UTS and PID namespaces owned by its user namespace.

> [!NOTE]
> A process that breaks out of its container lands as a host user that owns no host file and holds no capability on the host, rather than as root.
> Each holder having a range of its own keeps an escape from one pod away from every other pod's processes, in the same app or another.
> The [NAT64 translator](nat64.md#translator) is not a range holder: it exchanges packets with the host through a device in the host's own network namespace, so it runs in that namespace rather than in one its own user namespace would own.
> A capability granted to a container acts on the namespaces its user namespace owns, so a network namespace owned elsewhere would leave a granted `NET_ADMIN` or `NET_BIND_SERVICE` with nothing to act on.

The runtime MUST allocate each range holder's ID range, and MUST record the allocation before the holder's first container is created.
The runtime MUST NOT allocate a range containing an ID that another holder's range holds, or that the host's user database holds for any user or group.
If no free range remains, the runtime MUST NOT start the holder's container, and the failure to start it MUST name the exhaustion.
If it cannot establish which IDs the host's user database holds, the runtime MUST NOT allocate a range.
The runtime MUST treat a user database it cannot read as one of the [user namespace facilities](#user-namespace-facilities) not established.
The runtime MUST publish each range it holds in the host's user database, from before its holder's first container is created until the range is released.
The runtime MUST record each publication before making it.
When it starts, the runtime MUST publish again every range it holds, and MUST remove every publication it recorded for a range it no longer holds.
The runtime MUST NOT start a container whose range it has not published.
If publishing a range, or removing the publication of a released one, fails, the runtime MUST file [`id_ranges_unpublished`](faults.md#host-faults), and MUST try again with successive attempts spaced by an increasing delay up to a fixed maximum, for as long as it fails.
The [Linux platform](../platform/linux.md#container-id-ranges) settles where ranges are drawn from and how they are published.

A holder MUST keep its range while any supervised unit or container of the holder exists, including between a container's exit and its supervisor's restart of it.
The runtime MUST release a range only once it has established that no supervised unit and no container of its holder exists, including for a holder whose first container was never created.
The runtime MUST release the range of a shell session that has ended, and of a pod instance it no longer intends to run, once it has established that no supervised unit and no container of the holder exists.
The runtime MUST remove a range's publication before it releases the range.
The runtime MUST remove only the publications it recorded making.

A container whose process would run as a user, group or supplementary group outside 0 to 65535 cannot run in its user namespace.
The runtime MUST NOT start such a container, and the failure to start it MUST name the ID.

> [!NOTE]
> Files in a container's image owned by IDs outside 0 to 65535 appear in the container as owned by an unmapped user, as files on a volume do.

### Failures to start

When this section keeps a range holder's container from starting, other than for a missing or undetermined [facility](#user-namespace-facilities), which is reported against the host alone, the runtime MUST report the failure, naming its reason, as below:

| holder | reported as |
| --- | --- |
| a pod instance | [`start_failed`](faults.md#workload-faults) for the instance |
| the proxy | [`caddy_failed`](faults.md#host-faults) |
| the resolver | [`resolver_failed`](faults.md#host-faults) |
| a shell session | the session's own failure, as [shell sessions](../interface/shells.md#session-startup) report it |


On each observation, the runtime MUST judge unfit a range holder's container that is not in a user namespace, whose holder has no recorded range, or whose user namespace maps a range other than the one recorded for its holder.
The runtime MUST replace an unfit container, except that:

- it MUST replace the proxy's through a [proxy upgrade](proxy.md#proxy-upgrades);
- it MUST leave a running Job instance's to finish;
- it MUST leave a live shell session's until the session ends.

### User namespace facilities

Range holders' containers depend on two facilities of the host:

- the container runtime giving a user-namespaced container its image without copying the image's content;
- the host's user database being readable and resolving the ranges the runtime publishes.

The runtime MUST determine whether each facility is present when it starts and on each reconciliation iteration.
While the container runtime is [unavailable](infrastructure.md#unavailable-backends), the runtime MUST NOT make this determination, and MUST neither file nor clear the faults below.
The runtime MUST NOT start a range holder's container while either facility is missing or cannot be established.
While either facility is missing, the runtime MUST file [`user_namespaces_unavailable`](faults.md#host-faults).
While neither facility is missing and either cannot be established, the runtime MUST file [`user_namespaces_undetermined`](faults.md#host-faults).
The runtime MUST NOT report a facility it could not establish as missing.

> [!NOTE]
> A container runtime that cannot map an image's content into a user namespace copies every layer re-owned for each container's range, which costs disk space and start time out of all proportion.
> A range published where the host's user database cannot see it can be handed out again by the host's own allocators.

## Container logs

The runtime MUST direct the standard output and standard error of every workload container and every infrastructure container to the host's system journal.

The runtime MUST tag every journal entry a container produces with the fields below, so that a log query can select an app, a resource, an instance, or an infrastructure component by field without relying on unit names.

| field | carried by | value |
| --- | --- | --- |
| `SEEDLING_APP` | workload containers and breadcrumbs | the app's name |
| `SEEDLING_RESOURCE_KIND` | workload containers and breadcrumbs | the resource's kind, in lower case |
| `SEEDLING_RESOURCE` | workload containers and breadcrumbs | the resource's name |
| `SEEDLING_INSTANCE` | workload containers and breadcrumbs | the instance's display name |
| `SEEDLING_INFRA` | infrastructure containers, the daemon and the web interface | `proxy`, `resolver`, `nat64`, `daemon` or `web` |
| `SEEDLING_RT_CALL` | breadcrumbs | the name of the `rt.*` method recorded without its `rt.` prefix, such as `start` or `warm_images`; `sub_action` for an action invocation; `unit_create`; `replay`; or `volume_write_withheld` |
| `SEEDLING_SCRIPT_POS` | breadcrumbs | the script position of the call, as `<file>:<line>:<column>` |

Every journal entry the daemon writes MUST carry `SEEDLING_INFRA` as `daemon`, and every entry the [web interface](../web/serving.md) writes MUST carry it as `web`.
An entry carrying `SEEDLING_APP` belongs to that app, whatever `SEEDLING_INFRA` it also carries.

> [!NOTE]
> The daemon writes breadcrumbs, so a breadcrumb can carry `SEEDLING_INFRA` as `daemon` beside its app's fields; it is still the app's.

A breadcrumb carries `SEEDLING_RESOURCE_KIND`, `SEEDLING_RESOURCE` and `SEEDLING_INSTANCE` only where its action names a single resource or instance.
It carries `SEEDLING_SCRIPT_POS` only where the script exposed the call's position.

## Breadcrumbs

The runtime MUST write a breadcrumb to the system journal, tagged as above, for each `rt.*` call an action closure makes, each action it invokes, each process supervision unit it creates, each replay pass of a [lifecycle operation](../overview.md#lifecycle-operation), and each declared path a pass over a tmpfs volume [leaves holding other contents](#bringing-a-directory-in-line).
A log query at any granularity MUST return breadcrumbs and container output together, in time order.

The runtime MUST write a call's breadcrumb when the call first executes, and MUST NOT write it again when the call is replayed.
The runtime MUST write one `replay` breadcrumb at the start of each replay pass.

A breadcrumb MUST NOT carry a [sensitive value](secrets.md#sensitive-value) of the app, or of the lifecycle operation or shell session whose closure made the call, as [matching](secrets.md#matching) defines them.
The runtime MUST mask a value a breadcrumb records that contains one, such as an `rt.exec` argument or an invoked action's parameter, as [withheld values](secrets.md#withheld-values) specifies for free text.

## Volume storage

The runtime MUST store each named non-tmpfs volume as a directory in the data directory and bind-mount it into the containers that use it.
A host's snapshotting volume store, where it has one, is storage in which each volume can be snapshotted on its own, and a snapshot taken read-only or writable.
A volume stored in it as such is a snapshottable volume.
The data directory's backend is the snapshotting volume store when the data directory is on it, and plain directories otherwise.
When the data directory is on the snapshotting volume store, the runtime MUST create each named non-tmpfs volume as a snapshottable volume.
The container runtime MAY manage anonymous non-tmpfs volumes.

The runtime MUST store each tmpfs volume, named or anonymous, as a directory in the [tmpfs location](#tmpfs-location), and bind-mount it into the containers that use it.
That directory MUST be the volume for every lifecycle step: starting creates and seeds it, observation reports it present or missing, and stopping removes it.
The runtime MUST NOT stand a container-runtime volume in for a tmpfs volume.

> [!NOTE]
> A container runtime's own tmpfs driver creates a fresh tmpfs at every mount, so writes applied to the volume's host directory never reach the container.
> A lifecycle step acting on a stand-in leaves the directory holding the data untouched, and a later volume of the same name inherits its files.

### Volume mounts

The runtime MUST mount every volume, and every other host storage it mounts into a range holder's container, such as the proxy's certificate store, through an ID mapping under which a file the container creates as ID N is stored as owned by ID N, and a file stored as owned by ID N appears in the container as ID N, whatever the container's ID range.
This applies to every volume, of whatever kind, and to whatever an external volume resolves to.

> [!NOTE]
> Volume content is stored as the container sees it, so a volume moves between apps, through a hold and a restore, and into a volume shell with its ownership intact, and a bind site volume shows an operator's files with their own owners.

The runtime MUST mount every volume into a container so that set-user-ID and set-group-ID bits and device files on it take no effect.

> [!NOTE]
> A file container root creates is stored as owned by host root, so a set-user-ID executable or a device file left on a volume keeps that ownership on the host.
> No container gains from one through its mounts; on the host, managed volume storage sits beneath directories only root can traverse, and a bind site volume's host path is as reachable as the operator makes it.

> [!NOTE]
> A file stored as owned by an ID outside 0 to 65535 appears in a container as owned by an unmapped user, and the container's capabilities do not extend to it.

The runtime MUST NOT mount a volume whose storage is on a filesystem that cannot be mounted through an ID mapping.
The runtime MUST NOT start an instance that mounts such a volume, and MUST file [`volume_not_mappable`](faults.md#workload-faults) for the instance.
If the runtime cannot establish whether a volume's filesystem can be mounted through an ID mapping, it MUST NOT start an instance that mounts the volume, and MUST neither file nor clear `volume_not_mappable` for that instance on the strength of it.
A [volume shell](../interface/shells.md#volume-shells) refuses such a volume as that section sets out.

## Volume creation and seeding

When starting a Volume instance, the runtime MUST create the volume's storage if it does not exist, then apply the volume's declared file writes to it.

Creating a non-tmpfs volume's storage, named or anonymous, and applying its declared writes MUST be one step.
The part of the runtime that creates the storage MUST apply the declared writes.
A part of the runtime that finds a non-tmpfs volume's storage already present MUST NOT apply them.

> [!NOTE]
> An app owns its non-tmpfs volume's contents once it has them, so seeding again would overwrite data the app wrote.
> A volume created without being seeded is never seeded afterwards, so a workload that happened to create the volume before the component responsible for it would start against empty storage.

Several parts of the runtime MAY find the storage absent at the same moment.
Exactly one of them MUST create it, and creation MUST report whether this caller created it.
A caller whose creation did not take effect MUST treat the storage as already present, and MUST NOT report the name being in use as an error.
A caller that reaches a volume's storage, tmpfs or not, while another is creating it MUST wait until that step has finished before using the storage, and MUST create and seed the storage itself if the step failed and removed it.

> [!NOTE]
> A container that mounted the storage mid-step would start with declared files missing, and would keep a mount of storage a failed step then removes.

If a declared write fails, the runtime MUST remove storage the same step created, so that the next attempt creates and seeds it from scratch.

The runtime MUST apply a tmpfs volume's declared writes each time it creates the volume's directory, including after the host restarts.
A tmpfs volume's directory and contents MUST survive a restart of the runtime while the host stays up.

## Volume ownership

The runtime MUST give a volume's root directory the volume's [owner](../language/volume.md#ownership) as part of the step that creates its storage, before any container mounts it.
A container mounting a volume MUST NOT change the owner of the volume's root directory or of anything in it.
A non-tmpfs volume's storage MUST keep the owner the runtime gave its root directory, declared files and the directories created for them when it created the storage, whatever owner the app declares later.

> [!NOTE]
> A container runtime may of its own accord re-own a volume it finds empty to the user the first container to mount it runs as, which would decide the owner by which workload started first rather than by what the app declared.
> An app owns its non-tmpfs volume's contents once it has them, as [volume creation and seeding](#volume-creation-and-seeding) sets out, and a workload with the capability to can change their owners itself.

A named tmpfs volume's owner is part of the app's current declared writes for the volume, so a change of owner brings its directory [in line](#in-line) as a change to its declared writes does.
A pass MUST give the volume's root directory, each directory the record names, and each declared path it writes or records as the runtime's, the volume's owner.
A path the pass leaves as the app's keeps the owner it has.

## Tmpfs declared write changes

While a named tmpfs volume's directory exists, the runtime MUST keep it [in line](#in-line) with the app's current declared file writes for the volume, without recreating the directory.
The app's current declared writes are those of the app's definition as the runtime last evaluated it, whether or not that evaluation came with a new [generation](../overview.md#generation).

> [!NOTE]
> A tmpfs volume holds nothing that survives a host restart, so its declared writes are derived from the definition, and a change to them is a change to what the volume should hold.
> The directory is kept rather than recreated because it may also hold files a workload wrote, such as uploads, which a change to the definition must not take away.
> An anonymous volume's declared writes come from the action closure that created it, not from the definition, so they do not change while it exists.
> A [seed rotation](secrets.md#app-seed-rotation) evaluates the definition again without a new generation, and a write built from a value derived from the seed changes with it.

### Applied write record

For each named tmpfs volume's directory, the runtime MUST keep a record holding a digest of the set of declared writes the directory was last brought in line with, and a digest of the contents of each path the runtime last wrote there, or last found holding its declared contents.
The runtime MUST compute each digest under the host's [secret key](secrets.md#secret-key), and MUST NOT record the contents themselves, nor anything from which they could be recovered without the secret key.

> [!NOTE]
> A declared write can carry a secret, such as a key built from a parameter.

Creating a named tmpfs volume's directory, applying its declared writes and committing the directory's record MUST be one step, as [volume creation and seeding](#volume-creation-and-seeding) requires of creating and seeding.
If the record cannot be committed, the runtime MUST remove the directory the step created.
A directory's record MUST NOT carry anything over from an earlier directory of the same volume.
The record MUST survive a restart of the runtime for as long as its directory does.

Where the runtime finds a named tmpfs volume's directory with no record, it MUST adopt the directory as it stands, bringing it in line as a pass does from a record that holds nothing.

> [!NOTE]
> A directory is left with no record by a creation that stopped before committing it, or by losing the record while the directory stayed.
> Adopting it records each declared path already holding its declared contents as the runtime's, writes each declared path that holds nothing, and leaves everything else as the app's, so it completes an unfinished creation without taking a file a workload wrote.
> A directory the runtime made on the way to a declared path before the record was lost is not named in the adopted record, and stays once nothing needs it.
Where the runtime cannot read a directory's record, it MUST leave the directory as it is, MUST NOT count it as in line, and MUST file a [`volume_update_failed`](faults.md#volume-faults) fault against the volume instance.
Where the runtime cannot determine the app's current declared writes, it MUST leave every named tmpfs volume's directory of the app as it is.

### In line

A directory is in line with a set of declared writes once a pass over that set has completed and the record's digest of the set names it.
The runtime MUST record the set's digest only once the pass has completed.
The runtime MUST start a pass on the first iteration of the [reconciliation loop](reconciliation.md#reconciliation-loop) after it finds that the app's current declared writes differ from the set the record names.
While a lifecycle operation of the app is in progress, the runtime MUST NOT start a pass over a volume outside the operation's [desired state](reconciliation.md#desired-state), and MUST start it once the operation names the volume or completes.

### Bringing a directory in line

A pass takes the declared writes in the order the script declared them, and for a path that more than one write names, only the last.
A path holds nothing when no entry of any kind exists at it.

A pass first deletes dropped paths.
For each path the record holds a digest for that the current declared writes do not name, the runtime MUST delete the path where it is a regular file holding the contents its digest names, and MUST leave it as it is otherwise.
The runtime MUST remove a dropped path's entry from the record once it has deleted the path or left it.
The runtime MUST then remove each directory it created on the way to a declared path where the directory holds nothing and no current declared path lies beneath it.
The record MUST name each directory the runtime creates on the way to a declared path, and the runtime MUST record a directory before creating it.

A pass then writes.
The runtime MUST write a declared path's contents where the record holds a digest for the path and the path is a regular file holding the contents that digest names.
The runtime MUST write a declared path's contents where the record holds no digest for the path and the path holds nothing.
A path that is a regular file already holding its declared contents MUST be recorded as holding them, whoever wrote them.
The runtime MUST leave every other declared path as it is, including a path that holds anything other than a regular file and a path beneath an entry that is not a directory, and such a path keeps its entry in the record.
Before a pass writes any declared path, the record MUST note the digest of the contents the pass is about to write at each, and the runtime MUST record a path's digest as the runtime's write only once it has written it.
A path found holding the contents the record notes for it MUST be recorded as the runtime's, and the note is then dropped.

Where a pass leaves a current declared path as it is and the path does not hold its declared contents, the runtime MUST write a `volume_write_withheld` [breadcrumb](#breadcrumbs) naming the volume and the path.
That breadcrumb MUST NOT carry the declared contents nor the contents the path holds.

The runtime MUST leave every path that neither the record nor the current declared writes name as it is.

> [!NOTE]
> A file a workload wrote at a declared path, or deleted from one, is the app's, and later declared writes leave it as the app left it.
> A file left by a write the runtime did not get to record holds the contents noted for it, and is the runtime's, so a later change still reaches it even if the declared writes changed again before the next pass.
> Noting before writing, and deleting before forgetting, leave a pass that stops part way with a record the next pass completes from, while the record is committed only a few times a pass rather than once for each file.

The runtime MUST replace each file so that a reader opening it finds either its previous contents or its declared contents in full.

> [!NOTE]
> A pass checks a path and then replaces it, so a workload writing the same path in between loses its write.
> Nothing short of keeping the workload out of the volume closes that window.

The runtime MUST create each file and directory as [storage confinement](#storage-confinement) requires.

### Ordering and workloads

The runtime MUST NOT start an instance that mounts a named tmpfs volume while the volume's directory exists and is not in line with the app's current declared writes.
That covers every instance the runtime starts, and not a restart the process supervisor performs on its own.
A gate run waits on the app's tmpfs volumes as [initiating runs](gates.md#initiating-runs) specifies.

The runtime MUST NOT stop, restart or signal a container because a tmpfs volume's declared writes changed.

> [!NOTE]
> A workload that reads a declared file only when it starts goes on with the contents it read.
> During a pass, a running instance can see some declared files already replaced and others not yet.
> An instance of a previous release that is still running, such as one a rolling update has not yet replaced, reads the current declared files whenever it opens them.
> An app whose workloads have to act on a change declares a [gate](../language/gate.md) keyed on the values the writes are built from.
> A workload [ordered after](../language/gate.md#start-order) the gate is replaced by its own update strategy once the gate is satisfied; the gate can instead stop it through its [exclusive selection](../language/gate.md#exclusive-selection), or signal it from its body.
> The ordering above means the gate's run always finds the volume holding the files of the definition that moved its key.
> Other lifecycle operations run against whatever the volume holds, as an `rt.write` does.

### Failed passes

If a pass fails, the runtime MUST file a [`volume_update_failed`](faults.md#volume-faults) fault against the volume instance.
The runtime MUST space consecutive failed passes over a directory by a delay that grows with each failure, up to a bounded maximum, and MUST go on starting passes at that maximum for as long as the directory is not in line.
The runtime SHOULD begin that delay at 30 seconds, double it with each consecutive failure, and cap it at ten minutes.
A pass that completes MUST reset the delay, and a change to the app's current declared writes MUST make the next pass due at once.

## Exported volumes

A listing of [exported volumes](../language/volume.md#export) MUST report, for each volume, the host path at which its contents are stored.

## Volume removal

When stopping a Volume instance, the runtime MUST remove the volume.
For a tmpfs volume, the runtime MUST delete its directory.
For a named non-tmpfs volume, the runtime MUST hold its data as a [held volume](#held-volume), and MUST NOT delete it.

## Held volumes

A named non-tmpfs volume of an app is removed, and its data held as [volume removal](#volume-removal) requires, when the volume's name is removed from the app's definition, when the app is uninstalled, and when the volume's storage cannot be changed in place to the [backend of the data directory](#volume-storage).
If the app still declares a volume under the same name, the runtime MUST create a fresh volume and keep the held one beside it.
Where an update replaces a definition whose declarations are [unknown](../interface/apps.md#unreadable-records) or [provisional](../language/parameter.md#provisional-declarations), the runtime MUST treat each named volume it has recorded for the app as one that definition declared.

The runtime MUST hold a managed [site volume](site-resources.md#site-volumes)'s data when an operator deletes it.
Deleting a snapshot site volume deletes its storage, as [SITE](site-resources.md#site-volumes) specifies.

A held volume MUST record the context it came from: an app volume its app, a site volume the app name `_site`, and a [Postgres cluster](postgres/clusters.md#cluster-deletion)'s data the cluster's key.

If the volume has no storage, holding it MUST succeed without recording a held volume, and the removal that required the hold MUST proceed.
The runtime MUST commit the held volume's record before it moves the volume's data.
If the move then fails, the runtime MUST remove the record.
If the volume has storage the runtime cannot hold, because the runtime does not own it or because moving it failed, the hold MUST fail and the removal MUST NOT proceed.

The runtime MUST NOT delete a held volume's data until an operator confirms its deletion.

An operator MAY restore a held volume into a new managed site volume instead of confirming its deletion.
The operator MAY name the new site volume.
If the operator names none, the runtime MUST use the held volume's recorded name.
The runtime MUST reject a restore whose target name is [taken](site-resources.md#site-volume-names).
The restored volume MUST be recorded as a managed site volume, whichever context the held volume came from.
The runtime MUST remove the held volume's record once its data has been moved.

The runtime MUST emit an [event](../interface/events.md) when it creates a held volume, when an operator confirms a held volume's deletion, and when an operator restores one.
A restore event MUST identify the held volume consumed and the name of the site volume it became.

## Storage confinement

Every host path the runtime creates, writes, moves or deletes on behalf of a definition or an operator command MUST be confined to the root that owns it.
Content written into a volume is confined to that volume's root.
A volume's own storage is confined to the directory holding volumes of its kind: in the data directory for a non-tmpfs volume, and in the tmpfs location for a tmpfs volume.

Confinement MUST cover every component of a path.
The runtime MUST resolve a parent directory it creates on the way to a write under the same confinement as the write.
The runtime MUST refuse a path that escapes its root, and MUST create nothing along the way to it.

The runtime MUST create each file a [declared file write](../language/volume.md#declared-file-writes) or [`rt.write`](../language/rt.md#volume-writes) writes with permissions no broader than `0640`, and each directory it creates on the way to one with permissions no broader than `0750`.

The runtime MUST create the data directory and the tmpfs location readable, writable and traversable by the user the daemon runs as alone.
When it starts and finds either with broader permissions, the runtime MUST narrow them to that.

> [!NOTE]
> Stored volume content is owned by low host IDs, which can belong to real host accounts; the directories around it are what keep those accounts out.

Storage whose own path is a symbolic link is not owned by the runtime.
The runtime MUST refuse to create, hold or delete such a path, with an error naming it.
The runtime MUST NOT act on the target of such a link, and MUST NOT report a deletion that removed only the link.

## Snapshotting check

When it starts, the runtime MUST determine whether the data directory is on the host's snapshotting volume store.
If it is not and the daemon was started without the platform's opt-out from snapshotting, the runtime MUST exit with an error that names that opt-out.
If this cannot be determined, the runtime MUST exit with an error.
