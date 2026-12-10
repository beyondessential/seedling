# Support user-space NAT64 with Tayga

Hosts that enforce kernel lockdown refuse to load the out-of-tree Jool module, so the translator Seedling provides moves to Tayga, which runs in user space against a TUN device using only in-tree kernel facilities (TUN, nftables NAT, plain routes).

## Decisions

- **Tayga replaces Jool outright.** There is no translator choice flag and no auto-pick. Keeping both would mean two sets of isolation rules that each have to stay correct, for a translator that only carries one server's egress. Seedling is unshipped, so the change needs no migration path. `jool.rs`, the DKMS and `jool-tools` notes in `DEVELOP.md` and `README.md`, and the Jool-specific comments in the isolation table all go.
- **Tayga runs as an infrastructure container**, like the proxy and resolver. It runs on the host network with `/dev/net/tun` and `CAP_NET_ADMIN`. It gets the infrastructure slice, OOM adjustment, `SEEDLING_INFRA` journal tagging and image pinning from the existing infrastructure-container machinery. A container keeps running across a daemon restart, which the NAT64 spec's "MUST NOT tear the translator down when it shuts down" requires. The Debian package then has no NAT64 package to recommend.
- **Translated traffic is identified by source address, not mark.** Tayga is stateless SIIT behind a TUN device, and the skb mark does not survive the round trip through user space. So pod traffic bound for the NAT64 prefix is SNATed (NAT66) to one fixed translator source before it reaches the TUN device. Mount-translated traffic is SNATed to a second fixed source. Tayga statically maps each of those to an address in `192.0.0.0/29` (the RFC 7335 IPv4 service continuity prefix, reserved for host-internal translators). On the IPv4 side, `iifname <tun> ip saddr <pod v4>` replaces `MARK_POD_NAT64`, and `<mount v4>` replaces `MARK_MOUNT`. A NAT44 masquerade on egress completes stateful NAT64: NAT66, then SIIT, then NAT44.
- **No dynamic pool.** Every pod flow arrives at Tayga from one of the two mapped sources, so there is no pool to size, persist across restarts, or let expire. A packet that reaches Tayga without being SNATed has no mapping and is dropped, so a missing SNAT rule fails closed.

## Translator layout

The translator network and translator address are in the NAT64 spec's translator addresses section. The two sources are internal to the implementation:

| what | IPv6 | IPv4 |
| --- | --- | --- |
| translator network | `<host prefix>:fc00::/64` | `192.0.0.0/29` |
| Tayga's own (`ipv6-addr`, `ipv4-addr`) | `<host prefix>:fc00::64` | `192.0.0.1` |
| pod source | `<host prefix>:fc00::2` | `192.0.0.2` |
| mount source | `<host prefix>:fc00::3` | `192.0.0.3` |
| NAT64 prefix | `64:ff9b::/96` | |

`fc` sits in the same byte as the resolver's `fd`, proxy's `ff` and the `fffe` endpoints, outside the resource-kind range pod networks use.

Tayga config needs `wkpf-strict no`. Without it, Tayga refuses to translate RFC 1918 destinations under the well-known prefix, and pods would lose LAN site services and the host's own IPv4 addresses. That setting needs Tayga 0.9.4 or later. The pinned image must be at least that, and ideally 0.9.6, for `sd_notify` readiness and journal logging.

Routes (main table, owned by the daemon through rtnetlink, as `routes.rs` already does):

- `64:ff9b::/96 dev <tun>`
- `<translator /64> dev <tun>`. Tayga's ICMPv6 errors come from its own address in the host prefix. The pod-source rule's `fib saddr . iif oif` check then needs that address to route back out the TUN device, or those errors get dropped.
- `192.0.0.0/29 dev <tun>`

## Lifecycle

- **Set-up:** ensure forwarding, ensure the TUN device exists and is persistent, ensure the routes, then ensure the container is running and ready. The TUN device is made persistent (Tayga's `--mktun`, or the daemon creating it) so the routes survive a container restart. Set-up is idempotent, as `AddressTranslator::set_up` already promises.
- **Teardown:** remove the container, then delete the TUN device, which takes its routes with it. Removal has to confirm absence: a container or device listing that can't be read is a failed teardown, never "already gone" (`nat64_teardown_failed`). The current `parse_instance_names` discipline carries over to the container and link listings.
- **Ownership:** the container name and TUN device name are names the daemon grants itself in operator-shared namespaces, so they go in `crates/core/src/reserved.rs`. Teardown matches them exactly, never by prefix.
- **Image:** pin it like `RESOLVER_IMAGE` (an upstream image by exact tag), or build our own under `docker/tayga/` the way the Caddy image is. Building our own only pays off if the upstream image's entrypoint can't take a generated config and run in the foreground with journal logging. Check that first.
- **Supervision:** if the Tayga container exits while NAT64 is active, the reconciler treats it like a failed set-up. It files `nat64_setup_failed` and retries on each iteration, at the existing reconcile cadence and with the back-off used for infrastructure containers.

## Packet rules

Changes to the isolation table, `isolation.rs`, which is built from the host prefix alone:

- `nat64_marks` (prerouting, filter, priority -90) becomes a NAT chain: postrouting, `type nat`, matching `oifname <tun> ip6 daddr 64:ff9b::/96` from a pod bridge. It does `snat to <mount source>` when `ct status dnat` (a mount translation rewrote it) and `snat to <pod source>` otherwise. It stays in the isolation table because the to-host drops depend on it, and that table is in force whenever a pod runs.
- The IPv4 to-host drop (`input`) becomes `iifname <tun> ip saddr <pod v4> fib daddr type local drop`, with established/related accepted first. Translated traffic now arrives on the TUN device with conntrack, not on loopback untracked, so the comment and the rule both change.
- The `nat64_drops` (postrouting) IPv4 rule becomes `iifname <tun> ip saddr <pod v4> oifname { proxy, resolver bridges } drop`.
- The hairpin drop becomes an IPv4 forward-chain rule, `iifname <tun> oifname <tun> drop`. A pod addressing `64:ff9b::192.0.0.x` would otherwise loop back through Tayga to another pod.
- A NAT44 masquerade for `ip saddr 192.0.0.0/29` leaving any interface other than the TUN device. This rule is new: Jool's pool4 did the equivalent internally. Traffic to the host itself is delivered locally and needs no masquerade. Replies route back through the `192.0.0.0/29` route.

The `host_v4_nat64` set and the ingress redirects in `nft.rs` act on the IPv6 side before translation, so they don't change.

The forwarding spec's "MUST NOT filter forwarded traffic addressed outside the host prefix" still holds. Pod-to-TUN IPv6 traffic is addressed to `64:ff9b::/96`, and TUN-to-WAN IPv4 traffic has no host-prefix destination.

## Spec impact

- **NAT64 spec:** "a stateful NAT64 translator using the well-known prefix" still holds. Nothing in the spec names Jool, so the change is mostly in the platform spec. Check whether the translation of RFC 1918 destinations under the well-known prefix should become an explicit criterion, since that's what `wkpf-strict no` exists to guarantee.
- **Linux platform spec:** add the translator to the host facilities table, as a user-space translator in an infrastructure container on a TUN device. Note that the platform needs no out-of-tree kernel module, which is the requirement this card exists for. Include the `192.0.0.0/29` and translator-/64 interface contracts if other components depend on them. They're operator-visible in `ip route`, so they probably belong there.
- **Infrastructure spec, pod traffic to the host:** the criteria are behavioural and survive as written. The rules implementing them change.
- **Debian package spec:** drop NAT64 from the list of optional facilities whose dependencies are recommended.
- **Actuation spec:** `SEEDLING_INFRA` gains a value for the translator container.
- **Faults spec:** the NAT64 fault kinds keep their names and shapes. Check whether a translator container that exits needs its own condition or folds into `nat64_setup_failed`. The current lean is to fold it in.

## Rootless Podman later

Running rootless (with pasta for networking) is a possible future direction. It doesn't change any decision here, but it shapes one implementation habit:

- Tayga fits rootless better than Jool did. It needs only a TUN device and `CAP_NET_ADMIN` in the network namespace it runs in, and a user namespace grants that. Jool needs the host kernel and root.
- Under rootless, the pod bridges, the isolation table and the translator would all move into the rootless network namespace, with pasta carrying egress to the host. The translator's TUN device, routes and NAT rules go wherever the pod bridges are. So the code that sets them up should do its rtnetlink and nftables work, and set the container's network mode, against the namespace the pod networks are routed in, rather than assuming the host's. Don't build a namespace abstraction now; just don't hard-code the assumption in more places than the rest of the data plane already does.
- The larger rootless impact is outside this card: the pod-to-host isolation rules, the metadata endpoint and the ingress redirects all assume a rootful bridge on the host. Pasta's own handling of traffic to the host would need its own design.

## Risks

- **Collision with a host CLAT.** A host running 464XLAT (clatd) also uses `192.0.0.0/29`. A host like that normally has network NAT64, so auto mode wouldn't activate ours, but `--nat64 enabled` on such a host would collide. Consider detecting an existing `192.0.0.0/29` route at set-up and failing with a clear fault rather than overriding it.
- **Throughput.** User-space translation is slower than Jool. For single-server egress this is acceptable. If it ever matters, Tayga's multiqueue `workers` option exists in newer releases.
- **Offline hosts.** The translator image has to be present before workloads start. This is the same dependency the resolver image already has, so it adds nothing new.

## Docs to update with the code

- `README.md` and `DEVELOP.md`: drop Jool and the kernel-module claim.
- `docs/deploying.md`: the daemon no longer loads a kernel module for NAT64, and `jool-dkms`/`jool-tools` leave the package's recommends.
