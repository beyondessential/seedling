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
- **Ownership:** the runtime records the TUN device, addresses and routes it sets up before creating them, and judges what is the translator's own only by that record. Container and device names are matched exactly, never by prefix. `reserved.rs` covers operator-facing names validated at creation; host interfaces and container names aren't among them, so nothing goes there.
- **Image:** pin it like `RESOLVER_IMAGE` (an upstream image by exact tag), or build our own under `docker/tayga/` the way the Caddy image is. Building our own only pays off if the upstream image's entrypoint can't take a generated config and run in the foreground with journal logging. Check that first.
- **Supervision:** if the Tayga container exits while NAT64 is active, the reconciler treats it like a failed set-up. It files `nat64_setup_failed` and retries on each iteration, at the existing reconcile cadence and with the back-off used for infrastructure containers.

## Packet rules

Changes to the isolation table, `isolation.rs`, which is built from the host prefix alone:

- `nat64_marks` (prerouting, filter, priority -90) becomes a NAT chain: postrouting, `type nat`, matching `oifname <tun> ip6 daddr 64:ff9b::/96` from a pod bridge. It does `snat to <mount source>` for a connection the existing `match_ct_translated` (the translated ct mark) matches and `snat to <pod source>` otherwise. It stays in the isolation table because the to-host drops depend on it, and that table is in force whenever a pod runs.
- The IPv4 to-host drop (`input`) becomes `iifname <tun> ip saddr <pod v4> fib daddr type local drop`, with established/related accepted first. Translated traffic now arrives on the TUN device with conntrack, not on loopback untracked, so the comment and the rule both change.
- The `nat64_drops` (postrouting) IPv4 rule becomes `iifname <tun> ip saddr <pod v4> oifname { proxy, resolver bridges } drop`.
- The hairpin drop becomes an IPv4 forward-chain rule, `iifname <tun> oifname <tun> drop`. A pod addressing `64:ff9b::192.0.0.x` would otherwise loop back through Tayga to another pod.
- A NAT44 masquerade for `ip saddr 192.0.0.0/29` leaving any interface other than the TUN device. This rule is new: Jool's pool4 did the equivalent internally. Traffic to the host itself is delivered locally and needs no masquerade. Replies route back through the `192.0.0.0/29` route.

The `host_v4_nat64` set and the ingress redirects in `nft.rs` act on the IPv6 side before translation, so they don't change.

The forwarding spec's "MUST NOT filter forwarded traffic addressed outside the host prefix" still holds. Pod-to-TUN IPv6 traffic is addressed to `64:ff9b::/96`, and TUN-to-WAN IPv4 traffic has no host-prefix destination.

## Spec impact

Drafted and reviewed: NAT64, Linux platform, Debian package, actuation, infrastructure, host, faults, logs, backups and status specs. The NAT64 spec now carries the translator addresses, the set-up translator term, translator replacement, and the exclusion of loopback and link-local destinations.

## Rootless Podman later

Running rootless (with pasta for networking) is a possible future direction. It doesn't change any decision here, but it shapes one implementation habit:

- Tayga fits rootless better than Jool did. It needs only a TUN device and `CAP_NET_ADMIN` in the network namespace it runs in, and a user namespace grants that. Jool needs the host kernel and root.
- Under rootless, the pod bridges, the isolation table and the translator would all move into the rootless network namespace, with pasta carrying egress to the host. The translator's TUN device, routes and NAT rules go wherever the pod bridges are. So the code that sets them up should do its rtnetlink and nftables work, and set the container's network mode, against the namespace the pod networks are routed in, rather than assuming the host's. Don't build a namespace abstraction now; just don't hard-code the assumption in more places than the rest of the data plane already does.
- The larger rootless impact is outside this card: the pod-to-host isolation rules, the metadata endpoint and the ingress redirects all assume a rootful bridge on the host. Pasta's own handling of traffic to the host would need its own design.

## Risks

- **Collision with a host CLAT.** A host running 464XLAT (clatd) also uses `192.0.0.0/29`. Set-up refuses over an overlapping address or route it doesn't own, and files `nat64_setup_failed` naming it.
- **Throughput.** User-space translation is slower than Jool. For single-server egress this is acceptable. If it ever matters, Tayga's multiqueue `workers` option exists in newer releases.
- **Offline hosts.** The translator image has to be present before workloads start. This is the same dependency the resolver image already has, so it adds nothing new.

## Checklist

### Image and configuration

- [x] Evaluate the upstream Tayga image (0.9.6 or later): can it take a mounted config, run in the foreground logging to stdout, and run `--mktun` as a one-shot? If so, pin it by exact tag as `TRANSLATOR_IMAGE`, like `RESOLVER_IMAGE`. If not, add `docker/tayga/Containerfile` and an image workflow modelled on `caddy-image.yml`, building a pinned Tayga release.
- [x] Add `crates/core/src/system/translator.rs` with the translator's fixed addresses: the translator network and address (per NAT64#translator-addresses), and the pod and mount sources from the layout table. Follow the `resolver_network_prefix`/`resolver_addr` pattern and unit-test the derivation from a host prefix.
- [x] Render the Tayga config from those addresses: `tun-device`, `ipv4-addr`, `ipv6-addr`, `prefix 64:ff9b::/96`, `wkpf-strict no`, and two static `map` lines. Hash the rendered config plus image reference for the spec-hash label. Unit-test the rendering.

### Translator lifecycle (core)

As built, the platform trait became `TranslatorHost`: forwarding, the collision check, and the TUN device and its routes. `system/translator.rs` in core owns the record, the config and the container, following the resolver's pattern. The image is the upstream Tayga 0.9.6, pinned by the digest of its multi-architecture index (decided: keep the upstream pin rather than build our own), run with its entrypoint overridden to `/app/tayga --config /etc/tayga.conf --nodetach --stdout`. The TUN device is made by a one-shot `--mktun` run of the same image through the process manager, so the device's flags match what Tayga attaches with: the kernel refuses TUN creation over rtnetlink.

- [x] Widen `AddressTranslator` in `crates/core/src/system.rs`. `set_up` and `tear_down` take the container runtime and process manager the reconciler currently holds, since the backends can be swapped out of degraded mode. Add `inspect`, returning three states: set up with a given config hash, partly present, or absent. An unreadable listing is an error, never absent.
- [x] Add a `nat64_translator` record through a new `version < N` migration in `crates/core/src/runtime/db.rs`: the TUN device name, addresses, routes, image and config hash. Write it before creating anything, and clear it only after a confirmed teardown. Answer the four crash-recovery questions in the code comment: nothing else writes it; startup inspection reads it; abort branches leave it naming what may exist; a test severs memory between write and read.
- [x] Rework `nat64_step` and `Nat64Translator` in `reconcile.rs`:
  - inspect each non-idle iteration while NAT64 is active, and treat not set up as a failed set-up (file `nat64_setup_failed`, set up again);
  - replace on a config-hash or image mismatch;
  - adopt a matching translator at start;
  - while NAT64 isn't active, tear down anything the record or inspection finds, at start and again after each failed teardown.
  Extend the tests at the existing `nat64_step` test module.
- [x] Update `nat64_setup_failed` clearing in the reconciler to match FLT#host-faults: clear when an iteration finds the translator set up, or when it is torn down because no app is installed or NAT64 isn't active.
- [x] Update `StubTranslator` in `crates/core/src/system/stub.rs` for the new trait shape.

### Translator on Linux

- [x] Replace `crates/linux/src/jool.rs` with `crates/linux/src/tayga.rs` implementing `AddressTranslator`. Set-up runs these steps in order:
  1. Ensure forwarding (keep `ensure_forwarding_enabled`).
  2. Refuse if an address within, or a non-default route overlapping, `192.0.0.0/29` or `64:ff9b::/96` exists that the record doesn't own.
  3. Write the record.
  4. Create the persistent TUN device (one-shot `--mktun` container, or the daemon if the image can't).
  5. Add the routes via rtnetlink: `64:ff9b::/96`, the translator /64, and `192.0.0.0/29`, all to the TUN device.
  6. Write the config to the data directory.
  7. Start the transient unit `podman run --rm --network host --device /dev/net/tun --cap-drop ALL --cap-add NET_ADMIN --read-only --name <exact name> --label <spec hash> -v <config>:ro <image>` with `UnitStanding::Infrastructure` and `SEEDLING_INFRA=nat64`, modelled on `resolver/startup.rs`.
  8. Wait until the container is running and the TUN device has carrier.
- [x] Teardown: stop the unit, remove the container, delete the TUN device, then confirm that neither the container nor the device remains, and that no route to it remains. Clear the record last. Port the "unrecognised listing is an error" tests from `jool.rs`.
- [x] Check that `delete_managed_routes` in `data_plane/routes.rs` can never match the translator's routes, and that the translator's teardown never touches service routes. Add a test for the filter.
- [x] Wire `seedling_linux::tayga::Tayga` in `crates/daemon/src/main.rs` in place of `jool::Jool`, and drop `pub mod jool` from `crates/linux/src/lib.rs`.

### Packet rules (`crates/linux/src/data_plane/isolation.rs`)

- [x] Replace `nat64_marks` and the `MARK_POD_NAT64`/`MARK_MOUNT`/`MARK_MASK` marks with a `type nat` postrouting chain that SNATs pod traffic leaving on the TUN device for `64:ff9b::/96`: to the mount source when `match_ct_translated` matches, otherwise to the pod source.
- [x] Drop pod traffic to `64:ff9b::7f00:0/104` and `64:ff9b::a9fe:0/112` (embedded loopback and link-local) ahead of translation, per NAT64#translator.
- [x] Rewrite the IPv4 to-host drop in `to_host_rules`: `iifname <tun> ip saddr <pod v4>` addressed to a local address, after established/related accept.
- [x] Rewrite the IPv4 rule in `nat64_drop_rules`: drop `iifname <tun> ip saddr <pod v4>` towards the proxy or resolver bridge. Replace the IPv6 hairpin rule with a forward drop of `iifname <tun> oifname <tun>`.
- [x] Add the NAT44 masquerade for `ip saddr 192.0.0.0/29` leaving any interface other than the TUN device.
- [x] Add the translator's `192.0.0.0/29`, in NAT64 form, to the `host_v4_nat64` set elements in `data_plane/host_addresses.rs`, per INFRA#pod-traffic-to-the-host.
- [x] Update `data_plane/tests.rs` for every rule above, and remove the mark tests.

### Interfaces

- [x] Add `InfraComponent::Nat64` (`"nat64"`) in `crates/core/src/system/journal.rs`. This covers log queries in `oi/logs.rs` (update its component loop test) and journal backups via `Owner::Infra`.
- [x] Add the `nat64` member to `get_infra_status` in `crates/core/src/oi/handler/status.rs`: `"inactive"` when NAT64 isn't active, otherwise `"running"` or `"stopped"` from the translator's inspection, or `null` when undetermined. Add a test.
- [x] Update `seedling-ctl` infra status and logs (`crates/ctl/src/op.rs`) and the web console's infrastructure view to show and accept `nat64`.
- [x] Confirm `host_report/addresses.rs` already excludes the TUN device (its `Kind::Virtual` covers tun). Add a test and a `// spec: HOST#local-addresses` citation for it.

### Packaging and docs

- [x] Drop `jool-dkms, jool-tools` from `Recommends` in `.github/workflows/release.yml`, and fix the comment that mentions jool. `kmod` leaves `Depends` too: nothing loads a module any more.
- [x] `README.md` and `DEVELOP.md`: drop Jool and the kernel-module claim.
- [x] `docs/deploying.md`: no kernel module for NAT64, and no NAT64 recommends.
- [x] `docs/networking.md`: rewrite the NAT64 section for the Tayga layout (TUN device, NAT66, then SIIT, then NAT44, and the address table), and the line saying the rewrite happens before Jool.
- [x] `docs/plans/real-system-test-harness.md`: replace the Jool mentions.

### Verification

Done so far: lint, fmt, spec and CI greps clean. An end-to-end run in throwaway user and network namespaces, with the pinned Tayga binary, a pod and a WAN namespace and the generated isolation table, reached an IPv4-only host and was refused the host's own address, link-local metadata, loopback, the translator network and the translator's address. A control run without the drop chains showed the host-address and translator-address blocks come from them. The real-host checks below are still to do.

- [x] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`, and the `etc/ci/` greps.
- [ ] On a real host with kernel lockdown, with NAT64 enabled:
  - a pod reaches an IPv4-only internet host and a LAN (RFC 1918) host;
  - it cannot reach 169.254.169.254 or the host's own IPv4 addresses without a mount;
  - two pods cannot reach each other through the translator.
- [ ] Restart the daemon and check the translator is kept, not replaced. Bump the config and check it is replaced. Uninstall the last app and check nothing of the translator remains (`ip link`, `ip route`, `ip -6 route`, `podman ps -a`). Restart with `--nat64 disabled` and check it is torn down.
