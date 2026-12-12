---
status: draft
---

# Rootless podman and passt networking

Workload containers run under rootless podman, each app as a host user of its own, with per-pod pasta networking. This doc records the shape the interview settled and evaluates it against the current rootful architecture, to decide whether it is worth building.

## Decisions so far

- Goal: hardening. Shrink what a container escape, or an exploit in the container runtime, its monitor or its network helper, gains on the host.
- The daemon stays root. Only workloads move to rootless podman.
- One host user per app, created when the app is installed and removed, with its subordinate ID range released, once its teardown completes. User names and ID ranges are allocated and recorded, never derived, and the names are reserved.
- Per-pod pasta networking: each pod has its own network namespace, joined to the host by pasta. No pod bridges.
- The proxy and the resolver also go rootless, each under a reserved user of its own. The NAT64 translator stays rootful.
- Volume content is stored unshifted (the IDs on disk are the IDs a container sees). The daemon gives each app's containers ID-mapped mounts, so site, held and bind volumes stay shareable and portable.
- One image store per host, read by every app. The mechanism is for the plan.
- Pods stay IPv6-only, with NAT64 and DNS64 as today. Dual-stack is a separate decision.
- Volume shells run rootless under one reserved user.
- On upgrade, a workload container found under the root container runtime is unfit and is replaced under its app's user.
- The app is the containment boundary. A workload that escapes to its app's user reaches whatever any of that app's pods can, including sibling pods' metadata identity, and nothing of another app's.

## Behaviour

### What pods keep

The pod-facing contract is unchanged:

- `localmount` and `localmeta` resolve as today, and a pod mounts services at the ports it declares.
- The metadata endpoint answers at TCP port 80.
- The pod is IPv6-only, reaching IPv4 destinations through DNS64 and NAT64.
- A pod reaches another app's ingress through the host's own addresses.
- A pod reaches nothing else on the host.

Whether the mount and metadata endpoint addresses (`<host prefix>:fffe::1` and `::2`) stay literally the same inside the pod is open. Nothing observable depends on the literal address apart from the hostnames.

### What changes in the specs

- Host infrastructure (INFRA):
  - "Pod network" stops being a bridge with a /64 on the host and becomes the pod's own namespace.
  - Pod network cleanup, pod network sources (anti-spoofing), forwarding policy and pod traffic to the host are rewritten around host-side identity: the socket's owning user, not the packet's source prefix.
  - Mount and metadata endpoint addressing become forwards out of the pod's namespace.
- Metadata endpoint (META): caller attribution comes from which per-instance forward a connection arrives on, gated to the app's user. The source address no longer identifies the caller.
- Actuation: container hardening gains the host user (the app's user) and ID-mapped volume mounts. An unfit-container rule covers workloads found under the root runtime.
- Linux platform:
  - Host facilities add a per-user container runtime and the user and ID-range databases.
  - Packet filter tables change their contents.
  - Metrics take pod traffic from the pod's own interface.
- Proxy, resolver: addresses become host-side listeners reached through forwards.
- Shells: job shells run as the job's app user; volume shells run as the volume shell user.
- Images, garbage collection: stay host-wide, provided the shared store holds up.
- Faults: user and ID-range allocation failures, and per-user runtime unavailability.

## Implementation options

### Per-pod networking with pasta

- **Egress.** Pasta opens host sockets as the app's user. Host nftables, in the output path, match the socket's owner:
  - Destinations off the host pass.
  - The host's own addresses are dropped, apart from the forwards below and ingress ports, which are redirected to the proxy as host-originated traffic is today.
  - `64:ff9b::/96` routes to the rootful translator as today.
- **Mounts.** Pasta forwards the pod's mount endpoint and port out of the namespace (`-T`) to a host loopback port the daemon allocates for that instance and mount. Host nftables:
  - accept that port only from the app's user;
  - translate it to a backend's inbound host port, distributing across backends as mount translation does today.

  Forwards are fixed when the pod starts. Mounts are declared on the pod, so that's fine; scaling a backend changes only the host-side translation. Pasta's experimental control socket could make forwards live later.
- **Metadata endpoint.** Pasta forwards `localmeta:80` out to a per-instance host port. The daemon listens there and attributes the connection by port. Host nftables accept the port only from the app's user.
- **Inbound to a backend.** Pasta forwards a host loopback port into the pod (`-t`). Only the proxy's user and mounting apps' users may connect, enforced by owner match.
- **Proxy.**
  - Ingress ports are redirected to the proxy's pasta listener on the host. Pasta keeps the client's source address for non-loopback sources (to verify).
  - The proxy reaches backends through its mapped host-loopback address and the backends' inbound ports.
  - Service addresses may disappear as a host concept, since the proxy targets host ports.
- **Resolver.** Pods' DNS goes through pasta's DNS forward to the resolver's host-side listener.
- **Shell sessions.** Shell sessions get the same pasta set-up, with their job's forwards.

### Image store

Rootless podman can read additional read-only image stores. What's open is whether layers owned by the root side read correctly inside each app's user namespace, and how pins, warming and GC address that store. If it doesn't hold up, the fallback is one store per app, which multiplies disk use and pulls.

### Per-app container runtime

Each app user needs a podman API service, supervised by the daemon, with runtime and storage directories. Operators then need to target an app's user to inspect its containers (`podman ps` as root shows nothing of workloads).

## Evaluation against the current architecture

### Complexity

Removed:
- per-pod bridges and their naming;
- netavark's own isolation and the unfit-network replacement;
- the anti-spoofing chain;
- inter-pod forwarding rules;
- source-address caller attribution.

Added:
- host user and subordinate ID allocation, recording, reservation, cleanup and faults;
- a podman service per app, plus two infrastructure users;
- a shared image store across user namespaces (feasibility unknown);
- ID-mapped mounts on every volume mount, with a fallback for filesystems that don't support them (NFS and most FUSE filesystems, so some bind site volumes);
- per-instance host port allocation for every mount, metadata endpoint and backend, recorded for replay after a restart;
- a pasta process per pod;
- owner-keyed nftables on the output path alongside the remaining forward-path rules;
- two container runtimes to reason about (root for the translator, rootless for everything else).

Net: clearly more. The networking rules get simpler in places, but identity, storage and port bookkeeping grow by more, and on-call loses the single `podman ps` view.

### Security

Gained:
- An exploit in conmon, crun or the network helper lands as an unprivileged user, not root. Under per-container user namespaces with rootful podman, those components still run as root.
- No shared L2, no forwarding of pod packets, no spoofing. Pasta handles only L4 (plus ICMP echo), runs sandboxed, and drops raw traffic.
- Cross-app separation rests on distinct host uids and on rules in the host namespace that app users can't change.

Lost or at risk:
- Hosts must allow unprivileged user namespaces for the app users. That widens the kernel attack surface reachable from those users, and many user-namespace CVEs are only reachable that way. Some distributions restrict them by default (Ubuntu's AppArmor restriction, for example), and per-container user namespaces under rootful podman don't need that.
- Host loopback becomes the interconnect for mounts, metadata and backends. Every such port is reachable by any host process unless the owner-match rules are complete; today those paths sit on pod bridges.
- Metadata attribution moves from a network fact (source prefix on its own bridge, protected by anti-spoofing) to a port plus owner match. It's the same strength between apps and weaker within one.
- NAT64-translated traffic comes back into the host from the translator with the socket owner lost. The rule that drops pod traffic translated to the host's own IPv4 addresses can no longer tell a pod's connection from the host's own. That needs a design (marking before translation, or a translator per user) or it's a regression.
- Within an app, an escape reaches sibling pods' mounts and identity. Today an escape from a pod lands as root on the host, so this is still a net gain, but per-pod separation is gone.

### Performance

- Pasta moves pod traffic through a userspace process. Loopback forwards are spliced, and throughput is good for typical HTTP and database traffic. Every hop still costs per-packet CPU and latency that kernel forwarding over a bridge doesn't.
- Proxy to backend goes through two pasta processes, as does a pod reaching a mounted service (for example an app server reaching its database across pods). Today both are a kernel DNAT, so chatty database traffic across pods is where this would show.
- Small per-pod memory (a pasta process) and a podman service per app.
- With a working shared store, no image cost. Without one, disk and pull time scale with the number of apps.
- Install gains user creation; container start gains mapped mounts. Both cheap.

### krun workloads

- A krun container runs its workload in a microVM, with crun's krun handler as the container's process. The VM's networking lives inside the container's network namespace, through either transparent socket impersonation (the VMM opens the guest's sockets) or a virtio-net device backed by passt. So krun is indifferent to bridge vs pasta outside the namespace, and works under either architecture.
- Pasta and krun fit well, in that libkrun can use passt directly as the VM's network backend. Per-pod passt is already the krun shape, which saves the tap-in-namespace layer.
- Rootless and krun are complementary. Under rootless the VMM runs as the app's user, so a VMM escape lands unprivileged. Under rootful podman with per-container user namespaces, the VMM also runs as the mapped unprivileged uid, so most of that gain is available without rootless.
- krun needs `/dev/kvm` for whichever host identity runs the VMM: per-app users need a grant each; rootful needs nothing extra.
- ID-mapped volumes reach a krun guest through the VMM's virtio-fs server. That needs verifying under both architectures.
- For workloads that opt in, krun delivers a much stronger boundary (a VM) than uid separation does. If krun is where hardening is heading, rootless plus pasta adds less on top of it than it costs.

### Cheaper alternative

Rootful podman with a user namespace per container (`--userns=auto`) and ID-mapped volume mounts. This needs no networking change and no host users. It gets the main escape benefit: container root is an unprivileged, unmapped uid on the host. It leaves conmon, crun and netavark as root, and keeps today's bridge model, whose spoofing risk the anti-spoofing chain already covers. krun can be added on top for workloads that want a VM boundary.

### Assessment

As shaped, rootless plus per-pod pasta costs substantially more complexity than the current architecture. Its main security gain over rootful with per-container user namespaces is unprivileged runtime components. It brings new risks (unprivileged user namespaces, the loopback interconnect, the NAT64 owner gap) and a performance cost on cross-pod traffic. Rootful with per-container user namespaces now, and krun as the opt-in strong boundary later, gets most of the hardening for a fraction of the work. Rootless plus pasta is worth it only if runtime-component exploits are an explicit part of the threat model.

## Open questions

- [ ] Is the evaluation enough to decide, or does it need a spike (shared image store under user namespaces, pasta throughput across two hops, pasta source preservation)?
- [ ] If going ahead: how NAT64-translated pod traffic to the host's own IPv4 addresses is told apart once the socket owner is lost.
- [ ] If going ahead: whether bind site volumes on filesystems without ID-mapped mount support are refused, or mounted shifted.
- [ ] If going ahead: whether the mount and metadata endpoint addresses stay literally the same inside the pod.
- [ ] If not going ahead: whether this card becomes rootful with per-container user namespaces and ID-mapped volumes, or closes in favour of a krun card.

## Testing notes

- An escaped process as one app's user cannot reach another app's mount, metadata or backend ports, nor the host's own addresses.
- A pod still reaches `localmount`, `localmeta`, other apps' ingresses through the host's addresses, and IPv4 destinations through NAT64.
- A volume written by one app is read with the same ownership when mapped into another app, held and restored, and through a volume shell.
- An upgrade from a host with rootful workload containers replaces them under app users without operator action.
