---
id: NAT64
---

# NAT64

Applies to the NAT64 translation and DNS64 synthesis the [runtime](../overview.md#runtime) provides so that workloads on IPv6-only [pod networks](infrastructure.md#pod-network) reach IPv4 destinations.

## Borrowed terms

| term | meaning |
| --- | --- |
| NAT64 | Stateful translation of IPv6 packets to IPv4 and back, [RFC 6146](https://www.rfc-editor.org/rfc/rfc6146). |
| DNS64 | Synthesis of AAAA records for names that have only A records, [RFC 6147](https://www.rfc-editor.org/rfc/rfc6147). |
| well-known prefix | The prefix `64:ff9b::/96` reserved for algorithmic IPv4-embedded IPv6 addresses, [RFC 6052 §2.1](https://www.rfc-editor.org/rfc/rfc6052#section-2.1). |
| `ipv4only.arpa` | The name whose A records are `192.0.0.170` and `192.0.0.171`, queried for AAAA records to discover DNS64, [RFC 7050](https://www.rfc-editor.org/rfc/rfc7050). |
| IPv4-mapped address | An IPv6 address of the form `::ffff:a.b.c.d` representing an IPv4 address, [RFC 4291 §2.5.5.2](https://www.rfc-editor.org/rfc/rfc4291#section-2.5.5.2). |
| private address | An IPv4 address within `10.0.0.0/8`, `172.16.0.0/12` or `192.168.0.0/16`, reserved for networks not connected to the internet, [RFC 1918](https://www.rfc-editor.org/rfc/rfc1918). |
| IPv4 service continuity prefix | The prefix `192.0.0.0/29` reserved for translators internal to a host, [RFC 7335](https://www.rfc-editor.org/rfc/rfc7335). |

## Terminology

### Active NAT64

The condition in which the runtime provides its own NAT64 translator for its host's workloads.

### Set-up translator

A translator that is running, with its addresses and the routes that lead to it in place on the host.

## Mode

The runtime MUST accept a `--nat64` option taking one of the values below:

| value | NAT64 is active |
| --- | --- |
| `auto` | when [detection](#detection) finds no existing NAT64 |
| `enabled` | always |
| `disabled` | never |

The option MUST default to `auto`.
The runtime MUST decide whether NAT64 is active once, when it starts.

## Detection

In `auto` mode, the runtime MUST detect existing NAT64 by resolving `ipv4only.arpa` through the host's system resolver when it starts.
If the response contains an IPv6 address other than the IPv4-mapped form of `192.0.0.170` or `192.0.0.171`, the network provides NAT64 and DNS64, and NAT64 MUST NOT be active.
If the resolver answers without such an address, NAT64 MUST be active.

A lookup that fails or receives no answer leaves detection undetermined.
The runtime MUST NOT report an undetermined detection as the network providing or lacking NAT64.
While detection is undetermined, NAT64 MUST be active, and the runtime MUST file a [`nat64_detection_failed`](faults.md#host-faults) fault.
The runtime MUST retry detection on each later reconciliation iteration until it succeeds.
A detection that succeeds after the runtime has started MUST NOT change whether NAT64 is active until the runtime next starts.

> [!NOTE]
> A translator that runs while the network also provides NAT64 costs little, while a missing one cuts workloads off from IPv4 destinations; an offline host whose resolver cannot answer still needs its workloads to start.

## Translator

While NAT64 is active, the runtime MUST run a stateful NAT64 translator using the well-known prefix.
Traffic from workload containers to an address within the well-known prefix MUST reach the translator.
The translator MUST translate traffic to any unicast IPv4 address, private addresses included, other than loopback addresses (`127.0.0.0/8`) and link-local addresses (`169.254.0.0/16`).
The translator MUST NOT translate traffic to a loopback or link-local IPv4 address.
Translated traffic remains subject to the rules on [pod traffic to the host](infrastructure.md#pod-traffic-to-the-host).
IPv4 traffic the translator sends off the host MUST carry as its source the address the host would itself use toward that destination.
Translated traffic delivered to the host itself MUST carry a source within the [translator network](#translator-addresses).
The runtime MUST ensure that IPv6 and IPv4 forwarding are enabled on the host.

> [!NOTE]
> RFC 6052 confines the well-known prefix to global IPv4 addresses, so that it never stands for an address that means different things on different networks.
> Here the prefix is only used inside the host, and workloads reach site services on the local network, and the host itself where a mount grants it, through it.
> Link-local addresses are excluded because they include the instance metadata services of cloud providers, which can hand out the host's credentials; workloads have the runtime's own [metadata endpoint](infrastructure.md#metadata-endpoint-addressing) instead.

## Translator addresses

The runtime MUST give the translator the addresses below, the IPv6 ones derived from the [host prefix](infrastructure.md#host-prefix):

| address | value |
| --- | --- |
| translator network | `<host prefix>:fc00::/64` and the IPv4 service continuity prefix |
| translator address | `<host prefix>:fc00::64` and `192.0.0.1` |

The translator MUST use the translator address as the source of the ICMP errors it originates.
While the translator is set up, the runtime MUST drop every packet whose source lies within the IPv4 service continuity prefix and that does not arrive from the translator.
The runtime MUST NOT set the translator up while the host holds an address within, or a route other than a default route that overlaps, the IPv4 service continuity prefix or the well-known prefix, that is not the translator's own, and MUST treat that as a failed set-up.

> [!NOTE]
> No network routes the IPv4 service continuity prefix, so the translator's IPv4 side does not collide with the networks the host is attached to.
> The sources within it are how translated traffic is told apart once it reaches the host, so they are only worth anything if nothing else can send from them.
> A host running its own 464XLAT client uses the same prefix, but such a host normally sits on a network that already provides NAT64, where the translator is not active.

## Translator lifecycle

The runtime MUST run the translator as an [infrastructure container](actuation.md#infrastructure-container).
While NAT64 is active, the translator MUST be [set up](#set-up-translator) before any workload container starts.
While NAT64 is active, the runtime MUST keep the translator set up whenever any app is installed.
While NAT64 is active, the runtime MUST set the translator up when it starts with an app installed, and when an app is installed after a period with none installed.
When it starts with no app installed, the runtime MAY leave the translator torn down.
The runtime MUST tear the translator down when no app is installed.
While NAT64 is not active, the runtime MUST tear down any part of a translator it finds on the host, whether or not any app is installed.

The runtime MUST NOT tear the translator down when it shuts down.

> [!NOTE]
> Workload containers keep running across a restart of the runtime, and depend on the translator to reach IPv4 destinations.

If the translator cannot be set up while NAT64 is active, the runtime MUST report an error and file a [`nat64_setup_failed`](faults.md#host-faults) fault.
It MUST NOT start workload containers until set-up succeeds, and MUST retry set-up on each later reconciliation iteration.
While NAT64 is active and any app is installed, the runtime MUST check on each reconciliation iteration that the translator is set up, and MUST set it up again if it is not.
A translator this run of the runtime had found set up or set up itself, found not set up on such an iteration, has failed set-up, even where setting it up again then succeeds.

> [!NOTE]
> When the runtime starts, a translator not yet set up is what it expects to find, not a failure: only one that was set up and stopped being so says something has gone wrong with it.
A check that cannot establish whether the translator is set up MUST NOT be reported as its being set up or not.
While that is undetermined, the runtime MUST file a [`nat64_state_undetermined`](faults.md#host-faults) fault, and MUST check again on each later iteration until it is established.
The runtime MUST NOT file a set-up failure for a check it could not make.

> [!NOTE]
> A check that cannot be made says nothing about the translator, which may be carrying traffic throughout.

A torn-down translator MUST leave none of the addresses or routes the runtime set up for it on the host, the route for the well-known prefix included.
A teardown that cannot establish whether any part of the translator remains on the host has failed.
The runtime MUST NOT report the translator removed while any part of it remains on the host.
After a failed teardown, the runtime MUST file a [`nat64_teardown_failed`](faults.md#host-faults) fault, and MUST attempt the teardown again on each iteration while no app is installed or NAT64 is not active.

## Translator replacement

The runtime MUST record the device it sets up for the translator before creating it, and MUST clear that record only once a teardown has established the device is gone.
The runtime MUST judge whether a device, or an address or route on one, is the translator's own only by that record.
The runtime MUST record on the translator's container the image and configuration it was started with.

If the set-up translator's image differs from the image the runtime runs, or its recorded configuration differs from the current one or is absent, the runtime MUST replace it.
When it starts and finds the translator set up from the current image and configuration, the runtime MUST keep it rather than set it up again.
A replacement interrupted at any point MUST be completed on a later iteration without operator action.

> [!NOTE]
> Workloads lose IPv4 reach only between the old translator stopping and the replacement being set up.

## IPv6 egress

When it starts, the runtime MUST determine whether the host has IPv6 egress to the internet.
The host has IPv6 egress when it has a default IPv6 unicast route (`::/0`) and an interface other than loopback carries a globally routable IPv6 address, which excludes unique local and link-local addresses.
The determination MUST rest only on the host's routing and address state, and MUST NOT depend on DNS resolution or on sending traffic.
If that state cannot be read, the determination is undetermined, and the runtime MUST NOT report it as the host having or lacking IPv6 egress.
While it is undetermined, the resolver MUST synthesise as for a host without IPv6 egress, and the runtime MUST file an [`ipv6_egress_undetermined`](faults.md#host-faults) fault.
The runtime MUST retry the determination on each later reconciliation iteration until it succeeds.

The runtime MUST record the first determined outcome, and MUST NOT change it while it runs.

## DNS64

While NAT64 is active, the [resolver](resolver.md) MUST synthesise AAAA records under the well-known prefix for names that have only A records.
While NAT64 is not active, the resolver MUST NOT synthesise AAAA records.

While NAT64 is active and the host has no [IPv6 egress](#ipv6-egress), the resolver MUST synthesise AAAA records under the well-known prefix for every name that has A records, including names that also have AAAA records of their own.
In every other case, the resolver MUST return a name's own AAAA records unchanged.

> [!NOTE]
> Without forced synthesis, a workload would attempt native IPv6 to a dual-stack destination that the host cannot route.
