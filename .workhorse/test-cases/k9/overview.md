# K9: User-namespaced workload containers

## Isolation

- [ ] A process running as root in a workload container shows on the host as an ID in the container's range, and can't read a root-owned host file reached through a leaked path (verifies spec: ACTU#user-namespaces)
- [x] Two containers, in the same app and in different apps, have disjoint ranges; the proxy, the resolver and a shell session's container each have their own (verifies spec: ACTU#user-namespaces)
- [x] A container granted `NET_ADMIN` can configure its own network namespace and nothing on the host, and the proxy binds ports 80 and 443 as root in its namespace (verifies spec: ACTU#user-namespaces, CTR#privileges)
- [ ] A setuid executable or device node created on a volume by container root has no effect in any container mounting it (verifies spec: ACTU#volume-mounts)
- [x] A script granting a refused capability, such as `SYS_TIME`, throws (verifies spec: CTR#privileges)
- [x] `container.user("70000")` and `container.user("0:70000")` throw (verifies spec: CTR#privileges)
- [ ] An image whose named user resolves above 65535 does not start, and `start_failed` names the ID (verifies spec: ACTU#user-namespaces)

## ID ranges

- [x] Each range is a 64K-aligned block within the container ID range, and is published as `seedling-…` user and group records that `ps` and the journal resolve (verifies spec: LINUX#container-id-ranges)
- [x] The runtime skips a block that a `systemd-nspawn -U` container, or an `/etc/subuid` entry, already holds (verifies spec: LINUX#container-id-ranges)
- [x] After a runtime restart, every running container's range is published again, before any new container starts (verifies spec: ACTU#user-namespaces)
- [x] A range is released, and its records removed, once every unit and container of its holder is gone; a container listing that can't be read releases nothing (verifies spec: ACTU#user-namespaces)
- [ ] A Deployment instance restarted by its supervisor after a crash comes back on the same range (verifies spec: ACTU#user-namespaces)
- [ ] Killing the runtime between recording and writing a publication, or between removing one and releasing its range, leaves no orphan record after restart (verifies spec: ACTU#user-namespaces)
- [ ] With the systemd container range exhausted, a new instance does not start and `start_failed` names the exhaustion (verifies spec: ACTU#failures-to-start)
- [ ] A `seedling-` record the runtime did not make is left in place (verifies spec: ACTU#user-namespaces)
- [ ] A failed publication files `id_ranges_unpublished` naming the range and its container, keeps that container from starting, and clears once publication succeeds (verifies spec: FLT#host-faults)
- [ ] `/etc/passwd`, `/etc/group`, `/etc/shadow`, `/etc/gshadow`, `/etc/subuid` and `/etc/subgid` are unchanged after workloads run (verifies spec: LINUX#container-id-ranges)

## Volumes

- [ ] A file written by one app's container as ID 999 is owned by 999 on disk, and appears as 999 in another app's container through a site volume, after a hold and restore, and in a volume shell (verifies spec: ACTU#volume-mounts)
- [ ] A bind site volume shows the operator's files with their own owners (verifies spec: ACTU#volume-mounts)
- [ ] A file owned by an ID above 65535 appears as the overflow user and can't be changed through capabilities (verifies spec: ACTU#volume-mounts)
- [ ] A volume shell can read and modify a file owned by any ID in range (verifies spec: SHL#volume-shell-privileges)
- [x] An instance mounting a bind site volume on NFS doesn't start; `volume_not_mappable` names the volume and filesystem type, and the app is faulted (verifies spec: ACTU#volume-mounts, FLT#workload-faults)
- [x] Creating a bind site volume on an NFS path is rejected with `requirements_invalid` naming the filesystem type (verifies spec: SITE#site-volumes)
- [x] A volume shell referencing a volume on an NFS path is rejected with `requirements_invalid` (verifies spec: SHL#volume-shells)
- [ ] The proxy's certificate store survives a proxy upgrade and stays readable by the new proxy (verifies spec: ACTU#volume-mounts)
- [ ] Tmpfs volumes mount ID-mapped and keep their contents across a runtime restart (verifies spec: ACTU#volume-mounts)
- [x] The data directory and the tmpfs location are traversable by root alone (verifies spec: ACTU#volume-mounts)

## Host facilities and upgrade

- [ ] On a host whose image store can't be ID-mapped, no namespaced container starts, `user_namespaces_unavailable` names the facility, and no layers are copied (verifies spec: ACTU#user-namespaces, FLT#host-faults)
- [x] With `systemd` removed from `passwd` in `nsswitch.conf`, `user_namespaces_unavailable` names the user database (verifies spec: ACTU#user-namespaces)
- [ ] A check that errors files `user_namespaces_undetermined`, not `user_namespaces_unavailable`, and still holds starts back; neither fault is filed while podman is unreachable (verifies spec: ACTU#user-namespace-facilities)
- [ ] An upgrade from a host whose containers lack a user namespace replaces them without operator action and without touching volume data; the proxy goes through a proxy upgrade, a running Job finishes first, and a live shell session is left to end (verifies spec: ACTU#user-namespaces)
- [ ] A container whose mapping differs from its recorded range is replaced (verifies spec: ACTU#user-namespaces)
- [ ] On a VM of the latest BES cloud image, the CIS compliance scan reports nothing new with user-namespaced workloads running
