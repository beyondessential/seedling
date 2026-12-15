# K9: User-namespaced workload containers

Every workload container, the proxy, the resolver and every shell session's container runs under rootful podman in a user namespace of its own. Each one maps container IDs 0 to 65535 onto a 64K block the runtime allocates from systemd's container range and publishes through userdb. Volumes are mounted ID-mapped so on-disk ownership is unchanged. Networking is untouched. Specs: Actuation (ACTU), Containers (CTR), Shells (SHL), Faults (FLT), Linux platform (LINUX).

The working doc keeps the full reasoning, including the set-aside rootless and per-pod pasta design and the evaluation.

## Design notes

### Container creation

- Pass explicit `--uidmap 0:<base>:65536` and `--gidmap 0:<base>:65536` (or the API equivalents) per container. Don't use `--userns=auto`: the runtime owns allocation.
- Volume bind mounts get podman's `idmap` mount option, with an identity mapping for the on-disk side, so container ID N maps to on-disk N. This covers app volumes, tmpfs volumes (tmpfs supports ID-mapped mounts from kernel 6.3), external and site volumes, and operation-scoped volumes.
- Images: containers/storage overlay uses ID-mapped lower layers when the kernel supports them. Confirm it does so with explicit maps as it does with `--userns=auto`, and find what podman reports so the runtime can tell support apart from a silent copy fallback.
- The NAT64 translator stays outside a user namespace unless the device check below shows it can be handed a TUN device it owns. The translator isn't in the spec's list, so it stays out by default.

### Range allocation

- New table, through a new `version < N` migration block in `crates/core/src/runtime/db.rs` (never edit an existing block). Columns:
  - block base;
  - owner kind (instance, shell session, proxy, resolver);
  - owner id;
  - publication record name;
  - published flag;
  - allocation time.

  Unique on base. Written with `ON CONFLICT ... DO UPDATE` naming only its own columns.
- Allocate:
  1. Take glibc's `lckpwdf()`.
  2. Enumerate users and groups through NSS (`getpwent`/`getgrent`) and the subordinate ID files.
  3. Pick the lowest free 64K-aligned block in `0x00080000`–`0x6FFFFFFF` that no record and no other recorded block touches.
  4. Commit the row.
  5. Release the lock.

  An enumeration that fails is an undetermined result, its own variant, never "free". It fails the start with `start_failed`.
- Publish: `/run/userdb/<name>.user` and `<name>.group` JSON records (disposition `container`), plus the UID and GID symlinks nss-systemd expects. Confirm the exact file naming against nss-systemd(8). Write atomically (temporary file, then rename).
- Record names: `seedling-` plus a short, unique, user-name-safe form of the owner. Add the prefix to `crates/core/src/reserved.rs`. Deletion only removes files whose name the table records: never a prefix scan alone.
- Republish every held block at start, before any container is created. Failures go to `id_ranges_unpublished`, retried with back-off up to a cap, keyed `(_system, id_ranges_unpublished, "")`.
- Release: only after observing the container gone (a removal that succeeded, or a listing that read and lacks it). A listing that could not be read releases nothing. Remove the publication first, then the row. A release that removed the file but not the row is retried.
- At start, sweep for rows whose owner no longer exists, by the same "established gone" rule.

### Unfit containers

During observation, inspect each container's ID mappings. Replace a container with no user namespace, or one whose mapping differs from the recorded block, as the runtime replaces unfit pod networks. That covers dev and test hosts that already run rootful containers.

### Host facilities (`user_namespaces_unavailable`)

- Image mapping support: decide the probe (podman's storage info, or a throwaway mapped container) during the image check below.
- User database: after publishing, resolve the record by UID through NSS. Not resolving, while `nsswitch.conf` leaves out `systemd`, means "missing"; an NSS error means "undetermined".
- The check runs each iteration while the fault is active, and holds back all namespaced container starts.

### Volumes that cannot be mapped

Per filesystem holding volume storage, probe once whether an ID-mapped clone mount (`open_tree` + `mount_setattr`) succeeds, and cache the result by device. A refusal files `volume_not_mappable` for each instance mounting such a volume, naming the volume and the filesystem type, and withholds the instance. A probe error is undetermined, not "cannot be mapped".

### Capabilities and users

- Remove from the accepted `cap_add` set: `AUDIT_CONTROL`, `AUDIT_READ`, `AUDIT_WRITE`, `BLOCK_SUSPEND`, `BPF`, `LINUX_IMMUTABLE`, `MAC_ADMIN`, `MAC_OVERRIDE`, `MKNOD`, `PERFMON`, `SYS_MODULE`, `SYS_PACCT`, `SYS_RAWIO`, `SYS_TIME`, `SYS_TTY_CONFIG`, `SYSLOG`, `WAKE_ALARM`. Every use of these is checked against the initial user namespace.
- `container.user` with a numeric uid or gid above 65535 throws.
- An image-named user that resolves outside the range fails at start with `start_failed` naming the ID.
- The image's user is resolved before the range is allocated, from its configured user and its own `/etc/passwd` and `/etc/group`, read by creating (never starting) and mounting a probe container and opening the files under its root with symlinks resolved inside it. Results are cached per image ID and user. A name the image does not have, or databases that can't be read, are left to podman's own start failure, so an unreadable image never holds back a container that would run.
- Update fixtures and tests that use the removed capabilities, and the web UI and CLI capability lists if they enumerate them.

### Directories

The runtime creates, or tightens to, `0700` on the data directory and the tmpfs location.

### Host baseline

Hosts run the BES linux-images CIS Ubuntu 26.04 Level 1 Server baseline. None of this needs a deviation:
- rootful podman creates the namespaces, so `apparmor_restrict_unprivileged_userns` doesn't apply;
- nothing writes to `/etc/passwd`, `/etc/group` or the subordinate ID files;
- no sysctl or kernel module is involved.

### Verification VM

The kernel-level checks run on a qemu VM booted from the latest BES Linux images build's cloud image (for 2026.12.10, `ubuntu-26.04-bes-cloud-amd64-20261210.qcow2` from `https://tools.ops.tamanu.io/linux-images/2026.12.10/`), not on a real host:

- boot it on a copy-on-write overlay (`qemu-img create -b ... -F qcow2`) so the download stays pristine, with KVM;
- seed it through cloud-init NoCloud (a `cidata` ISO made with `xorriso`: an SSH key for `ubuntu`, packages podman and btrfs-progs if the image lacks them);
- put the data directory on a BTRFS disk attached as a second drive, and an NFS or FUSE mount for the unmappable-volume cases;
- run the daemon built from this branch inside it, and the CIS scan with the image's own tailoring file.

The VM carries the image's sysctls, AppArmor and lockdown settings, so what passes there passes on a deployed host.

### Verification results (BES cloud image 2026.12.10: kernel 7.0.0-48, podman 5.7.0, systemd 259)

- **Namespace ownership.** `--uidmap 0:B:65536 --gidmap 0:B:65536` on rootful podman creates the net, mnt, ipc, uts, pid and cgroup namespaces owned by the container's user namespace. Root binds port 80 with `NET_BIND_SERVICE`, and `NET_ADMIN` adds a dummy link. `podman inspect` exposes `HostConfig.IDMappings`, which is what unfit detection reads.
- **Image layers.** Mapped, not copied: storage size is unchanged, and the overlay lowerdir is a `mapped/` idmapped view. `podman info` reports `store.graphStatus["Supports shifting"] = "true"`, which is the image-facility probe, through the existing `system_info_libpod` call.
- **Volumes.** `-v SRC:DST:idmap,nosuid,nodev` gives the identity view (on-disk N is container N) on BTRFS and tmpfs; both show `idmapped,nosuid,nodev` in `/proc/mounts`. NFS4 fails in crun's `mount_setattr` with `EINVAL`, so the daemon's probe is `open_tree(OPEN_TREE_CLONE)` + `mount_setattr(MOUNT_ATTR_IDMAP)` against a throwaway user namespace: `EINVAL` means cannot be mapped, any other error is undetermined.
- **userdb.** The BES image ships neither `libnss-systemd` nor `systemd-userdbd`, and `nsswitch.conf` reads `files` only, so the user-database facility is missing as shipped. Installing both packages makes their postinst add `systemd` to the `passwd` and `group` lines. The drop-ins (`NAME.user`, `NAME.group`, `ID.user` and `ID.group` links, `NAME:NAME.membership`, all world-readable) then resolve through `getent` by name and ID, and `ps` shows the container's process by name. The deb gains both as dependencies.
- **`SYS_PTRACE`.** Under `ptrace_scope = 2`, a granted `SYS_PTRACE` attaches strace to a process in the same container; without it the attach is refused. No CTR change.

## Checklist

- [x] Stand up the verification VM
- [x] Verify the userdb drop-in record shape and file naming, and that `ps`, `top` and the journal resolve a published block by name, in the VM
- [x] Verify rootful podman with explicit ID maps creates the container's network, mount, IPC, UTS and PID namespaces owned by its user namespace (a granted `NET_BIND_SERVICE` binds port 80, `NET_ADMIN` configures the pod network); if not, create the network namespace from inside the user namespace
- [x] Verify ID-mapped overlay layers with explicit maps on the VM's kernel, and settle the image-mapping probe
- [x] Verify a granted `SYS_PTRACE` works within a container's user namespace under `kernel.yama.ptrace_scope = 2`, and record the result in the CTR note if it doesn't
- [x] Add `libnss-systemd` and `systemd-userdbd` to the deb's `Depends`, and to `docs/deploying.md`
- [x] Range table migration and allocator, with the undetermined variant split from "free"
- [x] userdb publication, republish at start, removal by recorded name; reserved `seedling-` prefix
- [x] Ranges per range holder (pod instance, shell session, proxy, resolver), kept while the holder's supervised unit or any container exists; password file lock held through publication
- [x] Release on established removal of every unit and container of the holder; publication recorded before written and removed before release; start-up republish and orphan sweep
- [x] Explicit ID maps on workload, proxy, resolver and shell session containers
- [x] ID-mapped, `nosuid,nodev` mounts for every volume kind and for infrastructure containers' own storage (the proxy's certificate store); per-filesystem probe, `volume_not_mappable`, undetermined kept apart
- [x] Bind site volume creation refuses an unmappable `host_path` (`requirements_invalid`) or an undetermined one (`internal`); volume shells refuse unmappable volumes likewise
- [x] Facility determination at start and each iteration (skipped while podman is unreachable); `user_namespaces_unavailable` and `user_namespaces_undetermined`; hold-back of every range holder's container
- [x] Failure reporting per holder: `start_failed`, `caddy_failed`, `resolver_failed`, shell session failure; exhaustion named
- [x] `id_ranges_unpublished` fault with back-off
- [x] Unfit-container detection on observation (no namespace, no recorded range, wrong mapping); replace, except the proxy through a proxy upgrade, running Jobs left to finish, live shell sessions left to end
- [x] Capability set trimmed (`LEASE` included); numeric user/group bound in `container.user`
- [x] An image-named user or group resolving outside 0 to 65535 is refused before start, with `start_failed` naming the ID (pods) or the error naming it (app shells)
- [x] Data directory and tmpfs location at `0700`
- [x] Spec citations on the new code (`// spec: ACTU#user-namespaces`, `ACTU#volume-mounts`, `LINUX#container-id-ranges`, `CTR#privileges`)
- [x] Docs in `docs/` for operators: finding a container's processes and files by `seedling-` name, the new faults
- [x] Run the daemon end to end in the VM: proxy, resolver and a two-instance Deployment on distinct published ranges (`ps` names them), ID-mapped `nosuid,nodev` BTRFS volume with on-disk IDs matching the container's, NFS bind volume refused at creation by the real probe, republish after `/run/userdb` was lost, and `user_namespaces_unavailable` filed and cleared with `nsswitch.conf`
- Run the CIS compliance scan in the VM with workloads running: moved to its own card, A10

## Later (krun)

krun fits on top unchanged: its VMM runs in the container's namespace, and networking and metadata attribution keep working. When it comes:
- `/dev/kvm` is `kvm`-group only on Ubuntu, and an unmapped user can't be in that group, so opening it up is a hardening-register decision;
- check the containers' AppArmor profile, and virtio-fs over ID-mapped mounts.

## Refactor ledger

Run at Strong rigour (cap 4 rounds, clean = no critical and at most three suggestions). Base `e9ecbc0a`. Counts are `crates/` only; tests include inline `#[cfg(test)]` modules in product files.

### Baseline

- Product code: +2159 / −134
- Tests: +1056 / −2
- New files: `runtime/id_ranges.rs` (550), `runtime/id_ranges/tests.rs` (354), `linux/userdb.rs` (295), `linux/userdb/tests.rs` (114), `linux/idmap_probe.rs` (148), migration `v94.sql`
- Largest growth: `system/reconcile.rs` (+260 product, +270 tests), `system/stub.rs` (+123), `system/actuator.rs` (+110), `system/actuator/pod.rs` (+79), `system/reconcile/pods.rs` (+72), `system/reconcile/faults.rs` (+53 −24)

### Log

- Round 1: surveys (duplication, reuse, structure, altitude) and Fable triage in `refactor/round1-*.md`; ledger in `refactor/round1-ledger.md` (11 Do, 3 Do-with-tests, 15 Leave). Six bugs found and filed (B1-B6).
  - P1 translate tests: done (`f3744daf`, `81ba3afb`), tests -171+10 and -22.
  - P2 Linux adapters (product -23), P3 docs/citations (0), P4 reconciler/infra/test builders (product -35, tests +22; L13 skipped, no test reaches the proxy's allocation), P5 id-range lifecycle (product -21, tests +9). Reports in `refactor/round1-p*-report.md`.
  - Bugs B1-B6 fixed apart from the refactors (`refactor/round1-fixes.md`): +730 / -193 in `crates/`. A vacuous assertion in the unmappable-volume pod test was fixed; the stub harness gaps behind it are filed as needing a card.
  - Adversarial behaviour review of every refactor commit: nothing reachable; core 3548 passed, linux 177 passed.
  - Refactor commits net +335 / -558 in `crates/` (-223, guards included). Branch now: product and inline tests +2979 / -215, test files +839 / -210.
