---
status: draft
---

# User-namespaced workload containers

Workload containers stay under rootful podman but each runs in a user namespace of its own, with volumes reached through ID-mapped mounts, so that root in a container is an unprivileged, unmapped user on the host. Networking is unchanged. The card started as rootless podman with per-pod pasta networking. That design is set aside, and recorded under [Trade-offs](#trade-offs) for comparison.

## Decisions so far

- Goal: hardening. Shrink what a container escape, or an exploit reached from inside a container, gains on the host.
- The daemon, podman and the network stack stay rootful, as today.
- Every workload container runs in a user namespace with an ID range of its own, disjoint from every other container's and from the host's own users.
- Volume content stays stored unshifted (the IDs on disk are the IDs a container sees), as it is today. Containers reach volumes through ID-mapped mounts, so site, held and bind volumes stay shareable and portable, and no existing data needs migrating.
- One image store per host, as today.
- Pods stay IPv6-only, with NAT64 and DNS64 as today.
- On upgrade, a workload container found running without a user namespace is unfit and is replaced.
- Capabilities that only act on the host as a whole are refused by the language: a script naming one throws. There is no opt-out from the user namespace.
- A volume on a filesystem that cannot be ID-mapped is refused: the container is not started and a fault names the volume and its filesystem.
- The runtime creates and records its own reserved subordinate ID pool, refusing one that overlaps another user's subordinate IDs.
- A host whose image store cannot be ID-mapped starts no workload container and files a fault, until the support is there.
- Whether the NAT64 translator runs in a user namespace is for the plan, after checking whether the daemon can hand it a TUN device it owns.

## Behaviour

### What pods see

Nothing in the pod-facing contract changes:
- the network;
- `localmount` and `localmeta`;
- the metadata endpoint and its caller attribution;
- NAT64;
- the hardening defaults;
- volume contents and their ownership as seen from inside.

What changes is what a container's privileges mean:
- A container's root, and every other user in it, is a host user that owns nothing on the host.
- Capabilities a container is granted act only within its own namespaces: its network namespace, its mounts, its files reached through mapped mounts, its processes. A capability that acts on the host as a whole has no effect. Clear cases: loading kernel modules, setting the clock, raw I/O, creating device nodes, reading the kernel log, BPF and perf, audit control, setting immutable attributes. The exact set needs checking against the kernel.

### Ranges

- Each container's range covers container IDs 0 to 65535.
  A file on a volume owned by an ID outside that range reads, inside the container, as the overflow user, and the container cannot take ownership of it or change it through its capabilities.
- Ranges are drawn from a pool of subordinate IDs reserved for the runtime's containers.
  A container keeps its range for its lifetime; a replacement may get a different one, which nothing observable depends on, since volumes are mapped.
- The pool must be large enough for every container the host runs at once.

### Volumes

- Every volume mount (app volume, external volume, site volume of any kind, operation-scoped volume) is ID-mapped so that container ID N reads and writes on-disk ID N.
- Volume storage stays under a directory only root can traverse.
  On-disk IDs are low host IDs that may belong to real host accounts, so the directory permissions are what keep those accounts out.
- A volume on a filesystem that cannot be ID-mapped (NFS and most FUSE filesystems, which only a bind site volume can be on) is refused: a container mounting it is not started, and a fault names the volume and its filesystem.

### Shells

- A job shell's container runs in a user namespace like the job's own containers.
- A volume shell's container runs in a user namespace too.
  Its restored capabilities (read and modify any file, change ownership and mode) act on every file whose ID falls within the range, through the mapped mount.
  Files outside the range read as the overflow user and cannot be changed from the shell.

### Infrastructure containers

- The proxy and the resolver run in user namespaces like workloads.
  The proxy is internet-facing and terminates TLS, so it benefits most.
- The NAT64 translator works a TUN device in the host's network namespace that the daemon sets up.
  Whether it can run in a user namespace (the daemon handing it a device it owns) or stays outside one is for the plan to settle.

### Host requirements and checks

- The kernel supports ID-mapped mounts on the volume store's filesystem and on the image store's.
  Without the image store's support, every container start would copy its image's layers re-owned for its range, which costs disk and start time out of all proportion. On such a host the runtime fails the host check, files a fault, and starts no workload container until the support is there, as it holds workloads off while a backend is unavailable.
- The subordinate ID pool exists, does not overlap any other user's subordinate IDs, and is large enough.
  The runtime creates and records it, under a reserved name, and refuses to use one that overlaps another user's subordinate IDs.

### Host hardening baseline

Seedling hosts run the BES Linux images, hardened to the CIS Ubuntu Linux 26.04 Benchmark, Level 1 Server profile, minus the deviations the linux-images repository lists in its hardening register. Whatever this card adds has to run within that, as NAT64 had to when it moved to a user-space translator to run under kernel lockdown. Checked against the baseline:

- **Unprivileged user namespaces are restricted** by AppArmor (`kernel.apparmor_restrict_unprivileged_userns = 1`). Rootful podman creates each container's namespace as root, so the restriction does not apply, and the baseline needs no change. A workload that tries to create a user namespace of its own is still refused, as today.
- **Kernel lockdown** (integrity mode) does not restrict ID-mapped mounts or user namespaces, and the change needs no kernel module.
- **No sysctl changes.** The forwarding and reverse-path deviations already cover Seedling's networking, which is unchanged.
- **AppArmor** stays enforcing. Containers keep the container engine's default profile.
- **The subordinate ID pool** is an entry in the host's subordinate ID files. It does not need a login account. If podman needs the pool's name to exist as an account, that account must meet the profile's system-account rules: no login shell, locked password. The runtime keeps the files' ownership and mode as they are.
- **Settings that already narrow host-wide privileges match the refused capabilities:**
  - BPF is root-only (`kernel.unprivileged_bpf_disabled = 1`);
  - perf is unavailable to unprivileged users (`kernel.perf_event_paranoid = 3`);
  - the kernel log is restricted (`kernel.dmesg_restrict = 1`);
  - kexec is disabled.

  Under a user namespace a container can't get past any of these by being granted a capability, where today a granted capability acts as real root's would.
- **`io_uring` is root-only** (`kernel.io_uring_disabled = 1`, with an opt-in group for the host's own Postgres). Today a container granted `SYS_ADMIN` holds the real capability and so could use it. Under a user namespace it cannot, and a mapped container user can't be in the host group either. `io_uring` is effectively unavailable to workloads, which is in line with the baseline.
- **`ptrace` is admin-only** (`kernel.yama.ptrace_scope = 2`). Whether a granted `SYS_PTRACE` still lets a container trace its own processes under a user namespace needs checking.

### Upgrade

A workload or infrastructure container found without a user namespace, where it should have one, is unfit and is replaced, as the runtime already replaces unfit pod networks. Volume data needs nothing, since it is already unshifted.

### What changes in the specs

- Actuation, container hardening: add the user namespace row, ID-mapped volume mounts, and the unfit-container replacement.
- Container language, privileges: what a granted capability acts on; the capabilities that only act on the host leave the accepted set.
- Volume language and site resources: ID-mapped mounts, the range rule, and the rule for filesystems that cannot be mapped.
- Shells: volume shell privileges hold within the range.
- Host checks: ID-mapped mount support, and the subordinate ID pool.
- Linux platform: where the pool comes from.
- Unchanged: host infrastructure, NAT64, the resolver and proxy addressing, and the metadata endpoint.

## Evaluation against the current architecture

### Complexity

Small, and contained in container creation:
- a user namespace option per container;
- an ID-mapping option per volume mount;
- the subordinate ID pool (one reserved entry);
- two host checks;
- the unfit-container rule;
- the capability semantics.

No networking, address, rule, image store, supervision or operator tooling changes. `podman ps` as root still shows every container, and inspecting files on disk shows the IDs the container sees. The largest unknowns are the translator's placement and the rule for filesystems that cannot be mapped.

### Security

Gained over today:
- Container root is no longer host root. A process that breaks out through the runtime or the kernel interfaces it exposes lands as an unmapped user that owns no host file and holds no capability on the host.
  This covers the common class of runtime breakouts:
  - overwriting the host runtime binary through `/proc/self/exe`;
  - leaked host file descriptors or working directories;
  - writes through `/proc` and `/sys`.

  The process can reach host resources, but only as nobody.
- Every container is separated from every other at the user level, so an escape from one pod cannot touch another pod's processes or files on the host, within an app or across apps. This is stronger than the per-app user of the set-aside design.
- Granted capabilities lose their host-wide reach, so a definition granting one is far less dangerous if its container is compromised.
- It fits the [host hardening baseline](#host-hardening-baseline) as it stands: no new deviation, no sysctl, no module, no relaxing of the AppArmor user-namespace restriction. Under it, the baseline's own narrowing of BPF, perf, the kernel log and `io_uring` can no longer be got round by granting a container a capability.

Not gained:
- conmon, crun and netavark still run as root. They are reached from inside a container only through the container's stdio and the runtime's set-up, a narrow surface, and the payload of an exploit lands in the namespace. The set-aside design would have made them unprivileged too.
- Kernel exploits from inside a container are not stopped by a user namespace. Namespaced capabilities do widen what a container can reach in the kernel (for example network configuration in its own namespace). That's no wider than granting the capability does today, but it adds to the default for a container that is given capabilities.

Risks:
- On-disk volume IDs are low host IDs. Volume storage has to stay behind root-only directory permissions, as the data directory already is.
- Definitions that grant a capability expecting a host-wide effect stop loading. The language refuses those capabilities, so this is visible, not silent.

### Performance

- Networking is untouched, so there's no change on any traffic path.
- With ID-mapped overlay support, image layers are mapped, not copied: no disk or start-time cost. Without it, the cost is large, hence the host check.
- Range allocation happens once per container creation. Negligible.
- ID-mapped volume mounts cost nothing measurable on access.

### krun workloads

- krun runs on top of this unchanged. The krun handler's VMM is the container's process, so it runs in the container's user namespace as an unmapped user. A VMM escape lands where a container escape does.
- Networking is unchanged too. The VM's sockets are opened from inside the pod's network namespace (transparent socket impersonation), or through passt inside it. Pod addresses, isolation rules and metadata caller attribution keep working.
- Capability semantics line up: under krun, a capability acts on the guest kernel only, which is also "not on the host". A definition that works user-namespaced keeps working when moved to krun.
- To verify:
  - `/dev/kvm` must be usable by the container's unmapped user. Ubuntu makes it readable and writable by the `kvm` group only, and a container user under a user namespace can't be in a host group. So krun needs the device opened up to all users, or handed to the VMM some other way, and that is a decision for the hardening register when krun comes.
  - The container engine's default AppArmor profile must allow the VMM the device and what libkrun needs.
  - Volumes reach the guest through the VMM's virtio-fs server over an ID-mapped mount, and that combination needs checking.
- krun then becomes the opt-in stronger boundary, a VM per workload, for workloads that warrant it, on the same foundation.

### Assessment

Most of the hardening the card set out for, for a small and contained change, with no performance cost and no operational change. It also gives a sound foundation for krun. The one thing it gives up against the set-aside design (unprivileged runtime components) sits on a narrow surface, and a user-namespaced payload already blunts it.

## Trade-offs

### Set aside: rootless podman with per-pod pasta

Shape:
- One host user per app, allocated and recorded.
- Rootless podman for workloads, the proxy and the resolver.
- Each pod in its own network namespace joined to the host by pasta.
- Host nftables keyed on the socket's owning user.
- Mounts, the metadata endpoint and proxy-to-backend traffic go through pasta port forwards on host loopback.
- Unshifted volumes through ID-mapped mounts.
- A shared read-only image store.

Why it was set aside:
- **Complexity, much higher:**
  - user and ID-range lifecycle;
  - a podman service per app;
  - a shared image store across user namespaces, of unknown feasibility;
  - host port allocation for every mount, metadata endpoint and backend;
  - a pasta process per pod;
  - two container runtimes;
  - the loss of a single `podman ps` view.
- **Security, mixed:**
  - Gained: unprivileged runtime components, and no shared L2 or packet forwarding.
  - Risks:
    - unprivileged user namespaces opened to the app users, which the baseline restricts through AppArmor, so every app user's podman, pasta and helpers would need a profile exempting them: a new deviation from the hardening register;
    - host loopback as the path between pods;
    - weaker metadata caller attribution within an app;
    - NAT64-translated traffic losing its owner, which leaves the rule against pods reaching the host's own IPv4 addresses without a way to tell a pod's traffic from the host's own.

  Separation was per app, not per pod.
- **Performance:** the proxy reaching a backend, and a pod reaching a mounted service, cross two userspace pasta hops where today it's one kernel address rewrite.
- **krun:** compatible, but adds little over user-namespaced rootful podman, which already runs the VMM unprivileged.

## Open questions

- [ ] The exact set of capabilities that only act on the host, checked against the kernel, for the language's accepted set.
- [ ] Whether podman's automatic user namespaces need the pool's name to exist as an account (if so, a system account meeting the profile's rules).
- [ ] Whether a granted `SYS_PTRACE` works within a container's user namespace under `ptrace_scope = 2`.

## Testing notes

- A process running as root in a workload container shows on the host as an unmapped ID, and cannot read a root-owned host file reached through a leaked path.
- Two containers, in the same app and in different apps, have disjoint ranges.
- A file written by one app's container as ID 999 reads as 999 on disk and as 999 in another app's container through a site volume, after a hold and restore, and in a volume shell.
- A volume shell can modify a file owned by any ID in range, and reports a file outside the range as unmodifiable.
- A container granted `NET_ADMIN` can configure its own network namespace and nothing on the host.
- An upgrade from a host with containers lacking a user namespace replaces them without operator action and without touching volume data.
- A host whose image store lacks ID-mapped mount support fails the host check, and does not fall back to copying layers.
- A script granting a host-only capability throws.
- A container mounting a bind site volume on NFS is not started, and the fault names the volume and filesystem.
- The runtime refuses a subordinate ID pool that overlaps another user's entry.
- On a BES image host, the CIS compliance scan reports nothing new after the runtime has created its pool and started user-namespaced workloads.
