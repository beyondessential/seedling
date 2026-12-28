---
id: LINUX
---

# Linux platform

Applies to a [host](../overview.md#host) running Linux, settling for that platform each requirement the other specs leave to the platform.

## Borrowed terms

| term | meaning |
| --- | --- |
| systemd | The Linux service manager, [systemd](https://systemd.io/). |
| D-Bus | The message bus through which systemd exposes its API, [D-Bus](https://www.freedesktop.org/wiki/Software/dbus/). |
| unit | An object systemd manages, such as a service or a slice, [systemd.unit(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html). |
| transient unit | A unit created at runtime through systemd's API rather than from a unit file, [systemd.unit(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html). |
| slice | A unit that groups processes into a node of the control-group tree, [systemd.slice(5)](https://www.freedesktop.org/software/systemd/man/latest/systemd.slice.html). |
| control group | A kernel grouping of processes for resource control, [cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html). |
| journal | systemd's structured log store, [systemd-journald.service(8)](https://www.freedesktop.org/software/systemd/man/latest/systemd-journald.service.html). |
| journal export format | The serialisation of journal entries with all their fields, [journal export formats](https://systemd.io/JOURNAL_EXPORT_FORMATS/#journal-export-format). |
| OOM score adjustment | A per-process bias, from -1000 to 1000, on the kernel's choice of victim when memory runs out, [proc(5)](https://man7.org/linux/man-pages/man5/proc.5.html). |
| systemd-resolved | systemd's local resolver, [systemd-resolved.service(8)](https://www.freedesktop.org/software/systemd/man/latest/systemd-resolved.service.html). |
| Podman | A container engine, [Podman](https://podman.io/). |
| XDG base directories | The per-user directory layout of the [XDG Base Directory Specification](https://specifications.freedesktop.org/basedir-spec/latest/). |
| BTRFS | A copy-on-write Linux filesystem, [BTRFS](https://btrfs.readthedocs.io/). |
| subvolume | A part of a BTRFS filesystem that can be snapshotted on its own, [subvolumes](https://btrfs.readthedocs.io/en/latest/Subvolumes.html). |
| nftables | The Linux kernel's packet-filtering framework, [nftables](https://wiki.nftables.org/). |
| AppArmor | A Linux security module that confines a program by a named profile, [AppArmor](https://apparmor.net/). |
| stacked profiles | Two or more AppArmor profiles confining one process at once, whose label joins their names with `//&`, [AppArmor stacking](https://gitlab.com/apparmor/apparmor/-/wikis/AppArmorStacking). |
| TUN interface | A virtual network interface through which a user-space program sends and receives IP packets, [TUN/TAP](https://docs.kernel.org/networking/tuntap.html). |
| kernel lockdown | A kernel mode that, among other restrictions, refuses to load a kernel module not signed by a key the kernel trusts, [kernel_lockdown(7)](https://man7.org/linux/man-pages/man7/kernel_lockdown.7.html). |
| TPM | A Trusted Platform Module, a hardware security device, in its 2.0 version, [TPM 2.0 Library](https://trustedcomputinggroup.org/resource/tpm-library-specification/). |
| storage hierarchy | The TPM hierarchy under which keys for protecting data are created, controlled by the TPM's owner, [TPM 2.0 Library](https://trustedcomputinggroup.org/resource/tpm-library-specification/). |
| PCR | A Platform Configuration Register of a TPM, which records measurements of the host's boot state, [TPM 2.0 Library](https://trustedcomputinggroup.org/resource/tpm-library-specification/). |
| os-release | The file describing the operating system, `/etc/os-release`, [os-release(5)](https://www.freedesktop.org/software/systemd/man/latest/os-release.html). |
| virtualisation identifier | The name systemd gives a virtualisation technology, or `none` where there is none, [systemd-detect-virt(1)](https://www.freedesktop.org/software/systemd/man/latest/systemd-detect-virt.html). |
| user namespace | A kernel namespace that maps a range of user and group IDs inside it onto other IDs outside, [user_namespaces(7)](https://man7.org/linux/man-pages/man7/user_namespaces.7.html). |
| ID-mapped mount | A mount through which file ownership is translated by a user namespace's mapping, [mount_setattr(2)](https://man7.org/linux/man-pages/man2/mount_setattr.2.html). |
| systemd container range | The block of host user and group IDs systemd sets aside for container user namespaces, `524288` to `1879048191`, [systemd UID and GID ranges](https://systemd.io/UIDS-GIDS/). |
| user database | The host's user and group records as the name service switch resolves them, including the JSON user records systemd serves, [nss-systemd(8)](https://www.freedesktop.org/software/systemd/man/latest/nss-systemd.html) and [JSON user records](https://systemd.io/USER_RECORD/). |

## Host facilities

| facility named in the specs | on Linux |
| --- | --- |
| process supervisor | systemd, reached over its D-Bus API |
| container runtime | Podman, reached over its API socket at `/run/podman/podman.sock` |
| system journal | the journal |
| resource-control group | a slice, over cgroup v2 |
| system resolver | systemd-resolved, at its extra stub listener `127.0.0.54:53` |
| snapshotting volume store | a BTRFS filesystem, as [volume storage](#volume-storage) settles |
| packet-filtering rules | rules in nftables, as the [packet filter](#packet-filter) settles |
| NAT64 translator | a user-space translator exchanging packets with the host through a TUN interface, as the [NAT64 translator](#nat64-translator) section settles |
| machine identifier | the contents of `/etc/machine-id`, with surrounding whitespace removed |
| hardware key store | a TPM, as [secret key sealing](#secret-key-sealing) settles |
| ID range | a block of the systemd container range, as [container ID ranges](#container-id-ranges) settles |
| the host's user database | the user database |
| confinement policy | an AppArmor profile, as [container confinement](#container-confinement) settles |

The host MUST run systemd as its service manager, with the unified cgroup v2 hierarchy.
Unless the resolver is given its upstreams, the host MUST run systemd-resolved with its extra stub listener on `127.0.0.54`, which is the resolver's [default upstream](../runtime/resolver.md#upstreams).

> [!NOTE]
> systemd-resolved accepts queries at `127.0.0.54` that are relayed from a source outside the loopback range.

## Host reporting

The runtime determines the [host facts](../runtime/host.md#host-facts) and runs the [host checks](../runtime/host.md#host-checks) as follows on Linux.

| what is read | on Linux |
| --- | --- |
| operating system's name | the `NAME` field of os-release |
| operating system's version | the `VERSION_ID` field of os-release |
| kernel's release | the release the running kernel reports |
| virtualisation technology | the virtualisation identifier |
| addresses on the host's tailnet | addresses within Tailscale's ranges, `100.64.0.0/10` and `fd7a:115c:a1e0::/48` |
| whether Munin's node agent is installed | whether a `munin-node.service` unit file is installed, or a program named `munin-node` is on the daemon's search path |
| whether the clock is synchronised | systemd's NTP synchronisation property |
| the host's trust store | the system CA bundle the distribution maintains |
| a read-only filesystem | one mounted read-only, or of a type that cannot be written, such as `squashfs`, `iso9660` or `erofs` |
| a network filesystem | one of a type served over the network, such as `nfs`, `nfs4`, `cifs`, `smb3`, `ceph`, `glusterfs` or `fuse.sshfs` |
| the filesystems the runtime mounts for its workloads | those mounted at or below the directories the container runtime reports keeping its storage in |
| the Tailscale daemon | the `tailscaled.service` unit, absent when no unit file of that name is installed |
| whether the Tailscale daemon is set to start when the host boots | whether that unit's enablement state is `enabled`; no other state, `enabled-runtime` included, counts |
| Tailscale Serve's configuration, and the host's name on the tailnet | the serve configuration and the node's DNS name, as the Tailscale daemon's local API reports them |

> [!NOTE]
> A unit enabled for the running system only is enabled until the host next boots, so it does not start at boot.

### Tailnet interface

The interface that holds the host's tailnet addresses, which the runtime [excludes from the mesh](../mesh/process.md#excluded-interfaces), is the network interface holding any address that the Tailscale daemon's local API reports as the host's own.
The runtime MUST NOT recognise it by its name, or by the ranges its addresses are in.
There is no such interface where the daemon reports no address, or where no interface holds one it reports.

While the daemon cannot be asked, or has not finished starting, the runtime MUST go by the addresses it last reported, including those it reported before the runtime restarted.
Where it has never reported any, the runtime MUST go on as though there were no such interface.

> [!NOTE]
> [Host reporting](#host-reporting) recognises tailnet addresses by their ranges, where a mistake only leaves an address out of a report.
> Internet providers use `100.64.0.0/10` for address translation too, satellite ones among them, so excluding interfaces by that range could cut a site's uplink out of the mesh.

## Metrics

The runtime samples the [metrics](../runtime/metrics.md) as follows on Linux.

| what is read | on Linux |
| --- | --- |
| processor modes | `user`, `nice`, `system`, `idle`, `iowait`, `irq`, `softirq` and `steal`, as the kernel accounts them |
| disks | whole block devices, other than loop, RAM-backed, optical and device-mapper devices |
| a resource's containers' processor time, memory and storage I/O | the resource-control groups of its instances' containers |
| a resource's pods' network traffic | the host side of each instance's pod network link |
| a volume's [use](../runtime/metrics.md#volume-use) | the referenced space of the quota group of the volume's subvolume, where full or simple quotas are enabled on its BTRFS filesystem |

> [!NOTE]
> Under simple quotas a subvolume is charged only for the data first written in it, until that data is freed everywhere, so a volume made from a snapshot counts only what has changed since, and data a volume has since dropped still counts while a snapshot holds it.
> Full quotas count everything a subvolume references, but cost more as snapshots accumulate.

## Supervised units

The runtime MUST run each container instance, workload or infrastructure, as a transient service unit.
A workload container instance's unit MUST be named `seedling-<display name>.service`, where `<display name>` is the instance's [display name](../runtime/identity.md#display-name).
Every service and slice unit the runtime creates MUST have a name beginning `seedling-`.

The runtime MUST create each transient unit so that systemd discards it once it is inactive with no restart pending.
The runtime MUST keep a failed unit loaded until it has observed the unit's result, and MUST then discard the unit.

The runtime MUST create each transient unit with processor, memory and storage I/O accounting enabled, so that its resource-control group reports the use the [app metrics](../runtime/metrics.md#app-metrics) read.

The runtime MUST run each container it starts with the host's own overlay mount options for container storage, with the overlay's inode index and NFS export turned off, so that a container whose user namespace has ID mappings can have its root filesystem mounted.
The runtime MUST NOT replace the host's other overlay mount options.

> [!NOTE]
> Some kernels refuse an overlay mount whose lower layers carry different ID mappings unless those two are off, and a container started with ID mappings then never starts.
> Neither is used by container workloads.

> [!NOTE]
> systemd accounts storage I/O only where asked, so a unit started without it has a group with no `io.stat`, and its use cannot be read.

### Mesh process

The [mesh process](../mesh/overview.md#mesh-process) MUST run as the service unit `seedling-mesh.service`, which the runtime writes as a unit file so that it starts with the host.
Stopping, restarting or upgrading the daemon's own unit MUST NOT stop it.

### Exit status

A run's exit status, as [termination](../language/rt.md#termination) and the [restart record](../runtime/autonomous.md#restart-record) use it, is the exit status systemd records for the unit's main process.
A run the supervisor reports as succeeded is one whose unit result is `success`.

### Stopping

The runtime MUST set the unit's kill signal to the container's [stop signal](../language/container.md#stopping), where it declares one.
The runtime MUST set the unit's stop timeout to the container's stop timeout, where it declares one.
A container that declares no stop timeout MUST take systemd's default stop timeout, which is 90 seconds unless the host configures another.

### Restart pacing

The runtime MUST configure each unit's automatic restarts, as [restart pacing](../runtime/autonomous.md#restart-pacing) requires, with these settings:

| setting | value |
| --- | --- |
| delay between restarts | 5 seconds |
| start-limit interval | 600 seconds |
| start-limit burst | 10 starts |

The supervisor has given up restarting an instance when the unit's result, as the runtime observes it, is `start-limit-hit`.

## Resource-control groups

The runtime MUST realise [resource-control groups](../runtime/priority.md#resource-control-groups) as slices nested under one root slice, `seedling.slice`, which systemd creates as their parent and places under its own root slice.

| slice | holds | CPU and I/O weight |
| --- | --- | --- |
| `seedling-infra.slice` | the infrastructure containers and the [mesh process](#mesh-process) | 500 |
| `seedling-<app>.slice` | an app's workloads | 400 for a `high` app, 100 for `normal`, 25 for `low` |
| `seedling-<app>-<priority>.slice` | an app's workloads of one [Deployment priority](../language/constants.md#priority), within the app's slice | 400 for `critical`, 200 for `elevated`, 100 for `normal`, 25 for `low` |

In a slice name, `<app>` is the app's name with each `-` replaced by `_`, and `<priority>` is the Deployment priority in lower case.

> [!NOTE]
> systemd reads a `-` in a slice name as a step down the hierarchy, so an app named `a-b` would otherwise land inside the slice of an app named `a`.

The runtime MUST write each slice it creates as a unit file in `/etc/systemd/system`, so that its weights survive a restart of systemd.
The runtime MUST record each slice unit file it writes, and MUST remove only slice unit files it has recorded.
It MUST remove an app's slice and its priority slices once the app is uninstalled.
It MUST remove a priority slice of an installed app once none of the app's Deployments declares that priority, and MUST keep the app's `normal` priority slice, in which its other workloads run.
It MUST NOT remove a slice on an iteration that could not account for every app, as [absolute state](../runtime/reconciliation.md#applying-absolute-state) requires.

## Kill order

The runtime MUST realise the [kill order](../runtime/priority.md#kill-order) through the OOM score adjustment of each unit's processes.

An app workload's adjustment MUST be the sum of an app term and a Deployment term:

| app priority | app term |
| --- | --- |
| `high` | -500 |
| `normal` | 0 |
| `low` | 500 |

| Deployment priority | Deployment term |
| --- | --- |
| `critical` | -200 |
| `elevated` | -100 |
| `normal` | 0 |
| `low` | 200 |

An infrastructure container's adjustment MUST be -900.

The adjustment is fixed when a unit's processes start, so a change of priority reaches a running workload when it next restarts, as [priority setting](../runtime/priority.md#priority-setting) allows.

> [!NOTE]
> No workload takes -1000, which would exempt it from the kernel's choice altogether, so that a host out of memory always has a victim.

## Logs

The runtime MUST send the standard output and standard error of every container to the journal, through its supervised unit.
The runtime MUST attach the [journal fields](../runtime/actuation.md#container-logs) of a container to every entry its unit writes, as fields of that unit's log.
The runtime MUST read [log streams](../interface/logs.md) from the journal, selecting entries by those fields.
The export form of the entries in a [journal log file](../runtime/backups.md#journal-log-files) is the journal export format.

## Volume storage

The data directory is on the [snapshotting volume store](../runtime/actuation.md#volume-storage) when it is on a BTRFS filesystem.
The platform's [opt-out from snapshotting](../runtime/actuation.md#snapshotting-check) MUST be the daemon's `--without-btrfs` flag.

The runtime MUST create each snapshottable volume as a subvolume, and MUST remove one by deleting the subvolume.
A [snapshot site volume](../runtime/site-resources.md#site-volume-snapshots) MUST be a read-only snapshot of its source subvolume.
The managed site volume a [promotion](../runtime/site-resources.md#snapshot-promotion) creates MUST be a writable snapshot of the snapshot site volume's subvolume.

> [!NOTE]
> Snapshots of subvolumes share unchanged data with their source, so a snapshot or promotion takes no time or space in proportion to the volume's size.

## Secret key sealing

The host has a [hardware key store](../runtime/secrets.md#hardware-key-store) when the kernel exposes a TPM.
The platform's [opt-out from sealing](../runtime/secrets.md#secret-key) MUST be the daemon's `--without-tpm` flag.
The runtime MUST seal the secret key under the TPM's storage hierarchy, with no PCR in the seal's policy.

## Container ID ranges

The runtime MUST draw each [ID range](../runtime/actuation.md#id-range) from the systemd container range, as a block whose first ID is a multiple of 65536.
The runtime MUST NOT draw a block that overlaps a subordinate ID range listed in `/etc/subuid` or `/etc/subgid`.
The runtime MUST hold the host's password file lock from checking that a block is free until the block is published, or until it abandons the allocation.
If publishing a newly allocated block fails, the runtime MUST abandon the allocation before it releases the lock.
The runtime MUST also hold the lock while it publishes a range it holds again.
If the first ID of a range it is about to publish again resolves to a record other than its own, the runtime MUST give that range up without publishing it.

The runtime MUST publish each range it holds as drop-in records in `/run/userdb/`, laid out as [nss-systemd(8)](https://www.freedesktop.org/software/systemd/man/latest/nss-systemd.html) reads them:

| file | holds |
| --- | --- |
| `NAME.user` | a user record of disposition `container`, named `NAME`, whose ID is the block's first ID |
| `NAME.group` | a group record of disposition `container`, named `NAME`, whose ID is the block's first ID |
| `ID.user`, `ID.group` | links to the user and group record files, `ID` being the block's first ID in decimal |
| `NAME:NAME.membership` | the user's membership of its group |

A record's name MUST begin with `seedling-`, MUST identify the [range holder](../runtime/actuation.md#range-holder) the range is allocated to, and MUST be a valid user name under [systemd's user name rules](https://systemd.io/USER_NAMES/).
The runtime MUST NOT publish a record under a name the host's user database already resolves.
The runtime MUST NOT write to `/etc/passwd`, `/etc/group`, `/etc/shadow`, `/etc/gshadow`, `/etc/subuid` or `/etc/subgid`.

> [!NOTE]
> systemd's own allocators, and other container managers following its conventions, take a block only after finding its first ID unresolved under the password file lock, so a published block is never handed out twice.
> Published records also give host tools a name for a container's processes and files.
> Records under `/run/userdb/` do not survive a host restart; the runtime's own record is the allocation, and it publishes the ranges it holds again when it starts.

## User namespace facilities

The runtime determines the [user namespace facilities](../runtime/actuation.md#user-namespace-facilities) as follows on Linux.

| facility | present when |
| --- | --- |
| images without copying | the container runtime stores images as overlay layers it can mount through an ID mapping |
| the host's user database | the name service switch consults systemd's user database for users and groups, and every published range's first ID resolves to its record |

## Container confinement

The host enforces a [mandatory access control policy](../runtime/actuation.md#container-confinement) where its kernel reports AppArmor enabled.
A kernel without AppArmor enforces none.
The runtime's own confinement policy is the AppArmor profile named `seedling-container`, which is loaded where the kernel lists a profile of exactly that name.
A loaded profile denies what it specifies in the `enforce` and `kill` modes, and the runtime MUST take a profile in any other mode, one the runtime does not recognise among them, for a profile that denies nothing.

The profile MUST be Podman's default profile, with its rules for signals and process tracing between processes under the profile itself widened to processes under stacked profiles that include it.
Those rules MUST match the profile's name wherever it falls among the names in the stack.

> [!NOTE]
> AppArmor orders the names in a stack itself, so the profile's own name can come before or after the one Podman's low-level runtime adds.
> AppArmor gains modes over time, and a mode read as enforcement before anyone has established that it enforces would report protection the containers do not have.

The [Debian package](debian.md#container-confinement) installs and loads the profile.
Where Seedling is installed another way, loading it is the operator's.

## Packet filter

The runtime MUST hold all its packet-filtering rules in the nftables tables below, each of the `inet` family, and MUST NOT alter any other table.

| table | holds | built from |
| --- | --- | --- |
| `seedling_net` | [ingress redirection](../runtime/infrastructure.md#ingress-redirection), [mount translation](../runtime/infrastructure.md#mount-endpoint-addressing) for running pods, and [service translation](../runtime/infrastructure.md#service-translation) | the rules the runtime holds as absolute state |
| `seedling_isolation` | the rules on [pod network sources](../runtime/infrastructure.md#pod-network-sources), the [forwarding policy](../runtime/infrastructure.md#forwarding-policy), [mesh addresses](../runtime/infrastructure.md#mesh-addresses), [pod traffic to the host](../runtime/infrastructure.md#pod-traffic-to-the-host) and [access to runtime endpoints](../runtime/infrastructure.md#access-to-runtime-endpoints), and the source translation that gives [NAT64](../runtime/nat64.md#translator) traffic the source it is told apart by | the host prefix and the mesh prefix alone |
| `seedling_sessions` | mount translation for live shell sessions | the translations of the live sessions |

The runtime MUST replace the whole contents of a table in one atomic change whenever it writes that table.

> [!NOTE]
> Fixed tables of its own let the runtime replace its rules atomically without flushing the host's ruleset, so an operator's firewall in other tables keeps working, and make Seedling's rules easy to tell apart when inspecting the host.
> The isolation rules depend on nothing an app contributes, so they live apart from the translation rules and stay in force while an apply of those is withheld.

## Network interfaces

The host's side of each network the runtime creates MUST be a bridge interface with the name below:

| network | interface |
| --- | --- |
| [proxy network](../runtime/proxy.md#proxy-addresses) | `sdl-proxy` |
| [resolver network](../runtime/resolver.md#resolver-addresses) | `sdl-resolver` |
| [pod network](../runtime/infrastructure.md#pod-network) | `sdp-` followed by the fourth group of the network's prefix, as four hexadecimal digits |

The interface that carries the traffic of [mesh services](../mesh/services.md#traffic) between containers and the [mesh process](../mesh/overview.md#mesh-process) MUST be named `sdl-mesh`.
The runtime MUST make it, and the mesh process MUST be able to use it without the privilege to change the host's network.

> [!NOTE]
> Host firewall rules match these names, both an operator's and those the [Debian package](debian.md#host-firewall) adds.

## NAT64 translator

The [NAT64 translator](../runtime/nat64.md#translator) MUST need only kernel modules the host's distribution provides for its kernel.
The runtime MUST provide NAT64 on a host that enforces kernel lockdown.

> [!NOTE]
> Under kernel lockdown, a hardened host commonly trusts only its distribution's signing key, so a translator shipped as a separately built kernel module cannot be loaded there.

## Forwarding

The runtime MUST ensure that the host's IPv6 and IPv4 forwarding, as [NAT64](../runtime/nat64.md#translator) requires, are enabled through the `net.ipv6.conf.all.forwarding` and `net.ipv4.conf.all.forwarding` kernel settings.

## Egress

The default routes the runtime reads, for [IPv6 egress](../runtime/nat64.md#ipv6-egress) and for [`HOST_HAS_IPV4`](../language/constants.md#host-constants), MUST be those of the main routing table.
A globally routable IPv6 address MUST be one within `2000::/3`.

## Idle command

On Linux, [`IDLE_CMD`](../language/constants.md#idle-command) MUST be `["sh", "-c", "trap 'exit 0' TERM INT; sleep infinity & wait"]`.
A container using it needs an image with a POSIX shell and a `sleep` that accepts `infinity`.

> [!NOTE]
> A container's main process gets no default handling of the stop signal, so a bare `sleep` would ignore it and every stop would wait out the stop timeout.
> The shell exits on the stop signal instead.

## Per-user state

A client's state directory, in which the [client key](../interface/client.md#client-identity-key) and the web interface's client key are kept by default, MUST be `$XDG_STATE_HOME`, or `~/.local/state` where it is unset, as the XDG base directories define it.
