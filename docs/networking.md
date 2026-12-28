# Networking internals

This document describes the low-level networking architecture that
seedling uses to connect containers, services, and the outside world.

## Address space

Every seedling node derives a stable /48 ULA prefix from
`/etc/machine-id`. The raw content is SHA-256 hashed and the first four
bytes of the digest fill octets 2–5:

    fd5e:XXYY:ZZWW::/48

where XX YY ZZ WW are `digest[0..4]`. The `fd5e` prefix is fixed.

Within that /48, addresses are carved up as follows:

    fd5e:XXYY:ZZWW::/48              node prefix
    fd5e:XXYY:ZZWW:KKUU::/64        pod network (one per pod instance)
    fd5e:XXYY:ZZWW:KKUU::1/128      bridge gateway (assigned by netavark)
    fd5e:XXYY:ZZWW:KKUU:..../128    pod container address (SLAAC)
    fd5e:XXYY:ZZWW:fd00::/64        seedling-resolver network (CoreDNS)
    fd5e:XXYY:ZZWW:fd00::1/128      resolver bridge gateway + in-process DNS forwarder
    fd5e:XXYY:ZZWW:fd00::53/128     CoreDNS container address
    fd5e:XXYY:ZZWW:fc00::/64        NAT64 translator network (routed to sdl-nat64)
    fd5e:XXYY:ZZWW:fc00::64/128     Tayga's own address
    fd5e:XXYY:ZZWW:fffe::1/128      node-wide mount endpoint
    fd5e:XXYY:ZZWW:fffe::2/128      metadata endpoint (held on loopback)
    fd5e:XXYY:ZZWW:ff00::/64        seedling-proxy network (Caddy)
    10.89.254.0/24                   seedling-resolver IPv4 subnet (dual-stack)
    10.89.255.0/24                   seedling-proxy IPv4 subnet (dual-stack)
    192.0.0.0/29                     NAT64 translator IPv4 network (RFC 7335)

    64:ff9b::/96                     NAT64 well-known prefix (RFC 6052)

The `KK` byte is a `ResourceKind` discriminant:

| Value | Kind            |
|-------|-----------------|
| 0     | Parameter       |
| 1     | Service         |
| 2     | Ingress         |
| 3     | Deployment      |
| 4     | Job             |
| 5     | Volume          |
| 6     | ExternalVolume  |
| 7     | ExternalService |
| 8     | Action          |

The `UU` byte and bytes 8–15 come from the resource instance's persisted
UUID (bytes 0–8 of the UUID). This makes every resource instance's /128
address and every pod's /64 prefix stable across restarts.

Three subnet discriminants sit above the `ResourceKind` range in byte 6
and can never collide with a pod or service prefix:

| Byte  | Subnet                              |
|-------|-------------------------------------|
| 0xfd  | `seedling-resolver` (CoreDNS)       |
| 0xfe  | node-wide mount endpoint (`fffe::1`) and metadata endpoint (`fffe::2`) |
| 0xff  | `seedling-proxy` (Caddy)            |

The NAT64 prefix `64:ff9b::/96` is not derived from the node prefix; it
is the IANA well-known NAT64 prefix (RFC 6052) and is used unchanged so
that any DNS64-aware resolver on the network — including an external
one — produces synthetic AAAAs that match the same translator pool.

## Pod networks

Each pod instance gets its own Podman bridge network named
`seedling-<display_name>` with a /64 prefix derived from the instance
identity. Netavark (Podman's network backend) assigns:

- `::1` on the bridge as the gateway
- A SLAAC address to the container

Seedling sets the `localmount` hostname inside each pod container to the node-wide mount
endpoint `fd5e:XXYY:ZZWW:fffe::1`. This address lives in the `fffe` subnet, which is above
the resource-kind range and the proxy discriminant and can never collide with a pod or service
address. Containers route it via their pod bridge gateway; nftables prerouting DNAT intercepts
the packet before any forwarding decision. No address assignment to bridge interfaces is
needed.

A shell session's container gets a pod network of its own in the same
way, with a /64 allocated for the session and released when it ends.

### Bridge names

Seedling names every bridge it creates, passing the name to Podman when
it creates the network:

| Network                     | Bridge                                   |
|-----------------------------|------------------------------------------|
| pod network (or session)    | `sdp-` + the /64's subnet ID, e.g. `sdp-0401` for `fd5e:XXYY:ZZWW:0401::/64` |
| `seedling-proxy`            | `sdl-proxy`                              |
| `seedling-resolver`         | `sdl-resolver`                           |

The subnet ID is the four hex digits between the node's /48 and the /64
(the `KKUU` group above). A pod network's name is unique because its
prefix is allocated and recorded, and every name fits Linux's
15-character limit on interface names.

The bridge interface only exists in the kernel while at least one
container is connected to the network: netavark creates it for the
first container and deletes it once the last one leaves, and reuses the
configured name each time it creates it again. The packet filter
matches pod bridges by the pattern `sdp-*` (see [Packet
filtering](#packet-filtering)), so a bridge is covered from the moment
it exists, with no rule to update.

Interface names starting `sdp-` and `sdl-` are taken by seedling.
**Operators must not create interfaces with either prefix.** An
interface named `sdp-…` is treated as a pod bridge: every IPv4 packet
arriving on it, and every IPv6 packet whose source is outside the node
prefix, is dropped.

### Netavark's own isolation

seedling creates every network with the `isolate=false` option. Under
Netavark 2 a bridge network created without it is isolated strictly:
netavark installs `NETAVARK-ISOLATION-*` chains in its own `inet
netavark` table that drop all forwarded traffic between bridge
networks. An accept in `seedling_isolation` doesn't stop another
table's base chain from dropping, so mount-translated connections
between pod networks, and Caddy reaching pods, would be dropped there.
With the option off, `seedling_isolation` is the only isolation layer.

The option is fixed when a network is created. A network whose options
don't turn isolation off (one created before seedling set the option,
or by hand) is replaced like a misnamed one, below.

### Replacing unfit networks

A network created before seedling named its bridges carries a
Podman-assigned name (`podman3` and the like), which the `sdp-*` rules
do not match. At startup, before Caddy is brought up, seedling removes
every pod, proxy or resolver network whose bridge is not named as
above, or whose netavark isolation is on, together with the containers
on it, and reconciliation creates them again. A pod network whose
recorded prefix cannot be read is kept while its bridge starts `sdp-`
and its isolation is off, and removed otherwise. Everything is left
alone when the network listing cannot be read or the container runtime
is unavailable, and the check is retried from the reconciliation loop
until it completes.

Starting a pod instance checks its network the same way: an existing
network on any bridge but the one named for its prefix, or with
netavark isolation on, is removed with its containers and created
again, and the start fails if it cannot be removed. A network Podman
creates on a bridge other than the one requested, or without the
isolation option off, is removed again, and the start fails.

## Service routing

Every Service resource gets a stable /128 IPv6 address derived from
the node prefix and the service's persisted instance ID:

    fd5e:XXYY:ZZWW:01UU:UUUU:UUUU:UUUU:UUUU/128

where `01` is the Service kind discriminant and the remaining bytes are
from the UUID. That derived address is the service's first choice: the
address it takes is allocated and recorded in the database, so two services
whose UUIDs agree on those bytes never share one. A service whose first
choice is taken takes the next free address, moving only the low eight
bytes, so it stays clear of pod networks and infrastructure addresses. The
record goes with the service's instance.

An `ip -6 route replace` installs a host route for each service:

| Backends | Route                                                           |
|----------|-----------------------------------------------------------------|
| 0        | `blackhole <svc_ip>/128 proto static`                           |
| 1        | `<svc_ip>/128 via <pod_ip> proto static`                        |
| N        | `<svc_ip>/128 nexthop via <pod1> nexthop via <pod2> ...`        |

A service an action has stopped with `rt.stop` has no backends until it is
started again or the action ends, whatever pods bind it: its route is the
blackhole, it has no DNAT rule, and mounts of it are refused. An HTTP
service's requests are answered with a 503.

An HTTP service's route always goes via Caddy, whichever pods run, since
Caddy is what answers for it (see [HTTP services](#http-services)).

These routes provide IP-level reachability and ECMP load balancing at
the address layer. Before adding new routes each tick, all existing
seedling-managed routes (static /128s in `fd5e::/16`) are deleted.

Only Caddy and the host reach a service by its address. A pod reaches a
service through its mount endpoint (see [Service
mounts](#service-mounts)); a packet from a pod addressed to a service
address is not translated, and the forwarding policy drops it.

## Port translation (service DNAT)

A service has one port of its own, given by `app.service("database", 5432)` or
assigned. The **pod port** a container listens on is another number: a
binding like `.tcp(15432, db)` means the container listens on 15432 and the
service is reached at 5432.

The IP routes above only translate addresses, not ports. Port
translation is handled by nftables DNAT rules in the translation
table's prerouting chain, for traffic arriving from the proxy network:

    iifname "sdl-proxy" meta nfproto ipv6 ip6 daddr <service_ip> tcp dport 5432 \
      ct mark set ct mark | 0x04000000 dnat ip6 to [<pod_ip>]:15432

The output chain carries the same rules without the `iifname` guard,
for traffic originating on the host. Traffic addressed to a service
address from anywhere else is not translated.

For multiple backends, nftables `numgen inc mod N` provides round-robin
load balancing:

    iifname "sdl-proxy" meta nfproto ipv6 ip6 daddr <svc_ip> tcp dport 5432 \
      ct mark set ct mark | 0x04000000 \
      dnat ip6 to numgen inc mod 2 map { 0: <pod1>, 1: <pod2> } : 15432

An HTTP service has one backend, Caddy, at the service's
[listener](#http-services).

Service DNAT rules are rebuilt from scratch on every reconciliation tick
alongside the rest of the translation table.

## Service mounts

A pod can consume another service via `.mount(db)`. Inside the container,
the service is reachable at `localmount` on the service's port, here
`localmount:5432`.

The `localmount` hostname resolves to the node-wide mount endpoint
`fd5e:XXYY:ZZWW:fffe::1` (injected via `--add-host localmount:<addr>` on
every pod container). No interface is ever assigned that address;
nftables DNAT rules in the prerouting chain intercept the packet before
any routing decision and rewrite it to the backing pod, gated on the
consuming pod's /64 so each mount binding targets only its own
consumer:

    ip6 saddr <pod_prefix>::/64 ip6 daddr fd5e:XXYY:ZZWW:fffe::1 tcp dport 5432 \
      ct mark set ct mark | 0x04000000 dnat ip6 to [<backend_ip>]:<backend_port>

Mount rules resolve backends at rule-building time using the same
backend collection as service DNAT rules. This avoids a double-DNAT
problem: nftables only processes the prerouting chain once per packet,
so chaining mount DNAT → service DNAT would not work.

A mount of an HTTP service is translated to Caddy, at the service's
[listener](#http-services), rather than to a pod.

A mount is the only way one pod's traffic reaches another pod: the
forwarding policy accepts the translated connection because seedling
translated it (see [Translated connections](#translated-connections)),
and drops anything else between pod networks. The mount rules of running pods live in the translation
table; those of shell sessions live in the sessions table (see [Shell
session mounts](#shell-session-mounts)).

## Metadata endpoint

The runtime serves pods an HTTP endpoint of its own at
`fd5e:XXYY:ZZWW:fffe::2`, port 7895, which every pod container and shell
session container resolves as `localmeta` (injected with `--add-host`
beside `localmount`). It is where a pod obtains a Canopy identity token
for its app; see [`pod.canopy_oidc`](bsl-scripting.md#identity-tokens-podcanopy_oidc).

Unlike the mount endpoint, which is only ever a DNAT target, the
metadata endpoint is one of the host's own addresses. The runtime holds
it on the loopback interface, deprecated so the kernel never picks it as
the source of the host's own connections, and binds its listener to it
directly. No translation rule touches the traffic, so the listener sees
the caller's own source address. Ingress redirection leaves it alone,
and the isolation table makes the one exception to [pod traffic to the
host](#pod-traffic-to-the-host) for it:

    iifname != "sdp-*" ip6 daddr fd5e:XXYY:ZZWW:fffe::2 drop
    ...
    iifname "sdp-*" ip6 daddr fd5e:XXYY:ZZWW:fffe::2 tcp dport 7895 accept

The first rule keeps the uplinks, and the host itself over loopback,
away from it; the second lets every pod bridge reach it. Every pod can
connect. Which pod may obtain what is decided per request, once the
caller is known.

### Caller attribution

The [pod sources](#pod-sources) chain already drops a packet whose
source lies outside the prefix of the bridge it arrives on, so a
connection's source address names its pod network, and the pod network
names the caller: the pod instance it was allocated to, or the shell
session whose job runs on it. A volume shell's session is a caller that
belongs to no app. The runtime keeps a caller table mapping each
recorded pod network prefix to its instance, built again on each
reconciliation pass and whenever a lookup cannot be answered from it.
Live shell sessions are asked directly. A lookup the runtime cannot
complete, such as one made while the records cannot be read, or for an
action's job before the interrupted operation is replayed, is answered
503 rather than as an unknown caller.

### Hop limit

The listener sends every packet with a hop limit of 1, which the
connections it accepts inherit, SYN-ACK included. A reply reaches the
containers on the pod's own network and no further, so a container that
forwards others' traffic (a VPN, a NAT gateway) cannot complete a
connection to the endpoint on their behalf.

### Across restarts

The listening socket is kept in systemd's file descriptor store under the
name `metadata`, and the next run takes it back if it still listens at
the current endpoint address; otherwise it binds afresh and replaces the
stored one. Connections made while the runtime restarts wait in the
backlog. The address stays on loopback across the restart.

### Readiness and faults

No workload container or shell session starts until the endpoint is
served: its address held and its listener bound. Like the isolation
install, serving it is retried on each iteration and by each session
start, five seconds after the first failure and doubling up to five
minutes. Once served, the address is ensured again each iteration.

While it cannot be served, the runtime holds a `metadata_endpoint_failed`
condition fault on `_system` with an empty subject, naming the failure
and stating that no workloads or shell sessions will start; it clears
once the endpoint is served.

## Site service backend resolution

A site service endpoint's `remote_host` may be an IPv6 literal, an IPv4
literal, or a DNS name. The data plane is IPv6-only, so non-IPv6 hosts
have to be turned into IPv6-routable addresses before they can become
DNAT backends.

The reconciler does this through a single `resolve_endpoint` function
(`crates/core/src/runtime/site_services/resolve.rs`) called once per
endpoint per tick. Inputs:

- `nat64_active` — whether the host has NAT64 (auto-detected upstream
  or seedling-managed; see `--nat64`).
- `has_ipv6_egress` — whether the host has a default IPv6 route plus a
  non-loopback global unicast source. Same probe that decides DNS64
  `translate_all` (see "Forcing translation on IPv4-only hosts" under
  NAT64). While the probe has not determined it, endpoints are routed as
  for a host without IPv6 egress.
- A read-only borrow of the resolver cache.

The decision matrix is:

| `remote_host` shape    | `nat64_active` | `has_ipv6_egress` | Outcome                           |
|------------------------|---------------:|------------------:|-----------------------------------|
| IPv6 literal           |              — |              true | use literally                     |
| IPv6 literal           |              — |             false | unroutable → fault                |
| IPv4 literal           |           true |                 — | synthesise `64:ff9b::a.b.c.d`     |
| IPv4 literal           |          false |                 — | unroutable → fault                |
| DNS, AAAA + IPv6 egress|              — |              true | use AAAA records literally        |
| DNS, A + NAT64         |              — |             false | synthesise `64:ff9b::` per A      |
| DNS, A only, no NAT64  |              — |                 — | unroutable → fault                |
| DNS, no records yet    |              — |                 — | unresolved (no backends)          |
| DNS, repeated failure  |              — |                 — | unresolved → fault after threshold|

DNS resolution is performed by a background `SiteServiceResolver` task
that runs alongside the reconciler. It uses the host's
`/etc/resolv.conf` via hickory-resolver, so split-DNS, MagicDNS, and
corporate resolvers configured on the host are honoured. The cache is
keyed by hostname and refreshed at the minimum of the answer TTL and a
maximum age (currently 5 minutes); the reconciler is kicked when a
host's resolved set actually changes so route / nftables state catches
up promptly.

The A and AAAA queries are independent: when one fails and the other
returns records, the host resolves from those records, the failed family
keeps its last answer, and the host is looked up again after a few
seconds. Only a lookup that returned no records from either family counts
towards the unresolvable threshold, whether a query failed or both found
none; a lookup that returned records ends the run. The resolver-status
entry lists every family whose most recent lookup failed in
`failed_families`, so a host resolving on one family alone is visible as
such rather than looking healthy. A system DNS configuration that cannot
be read is read again on each refresh, and until it can be, every lookup
is unanswered.

Endpoints that can't be turned into a routable address surface as
faults on the affected site service:

- `site_service_endpoint_unresolvable` — 5 lookups in a row have been
  unanswered, even while answers kept from before still route the endpoint.
- `site_service_endpoint_unroutable` — the endpoint requires NAT64 but
  NAT64 isn't active on this host, or it needs IPv6 egress the host lacks.

Both auto-clear on the first tick where the condition no longer
applies. They are non-blocking: a misbehaving endpoint reduces only
its own site service's backend pool — it never affects other site
services or any apps.

While the site services or the external service mappings cannot be
read, neither the routes nor the nftables rules are applied: both stay
as last applied rather than withdrawing every external service's
backends, and a `site_services_unreadable` fault is held on `_system`
until a read succeeds. The two site service endpoint faults are left as
they are meanwhile, and external services keep their lifecycle state.

## HTTP services

A service declared with `.http()` is served by Caddy however its traffic
arrives, since picking a route takes reading the request:

    pod → localmount:80        → nftables mount DNAT   ┐
    host → [<service_ip>]:80   → nftables service DNAT ┼→ Caddy listener
    client → host:8080 → Caddy, plain or TLS ingress   ┘  → pod_ip:pod_port

An HTTPS ingress reaches the same routes without the listener: Caddy picks
one from the request it has already read.

### Listeners

Each HTTP service has a Caddy server of its own, named
`seedling_service_<port>`, at a port from 61000 to 65535. That is above the
range the kernel gives outgoing connections from, of which Caddy makes
many. A service keeps its port for as long as it has one, and moves only if
an ingress claims it. With no port left, the service is not served and holds
an `http_service_unserved` fault.

An ingress claiming a listener's port does not get it at once, as the rules
in force still send the service's traffic there. The service takes a second
port, Caddy serves it at both, and the ingress is left out of the proxy until
rules naming the new port have been applied. No fault is filed for the wait:
the daemon logs `leaving the ingress out of the proxy`.

A listener:

- answers for its service whatever the `Host`, over HTTP/1.0 and HTTP/1.1;
- answers 404 for a path no route matches, and 503 where the route it
  matches has no pod;
- listens over IPv6 alone (`tcp6/:<port>`). The forwarding policy admits
  only translated connections to Caddy's IPv6 address, and a pod's NAT64
  traffic could otherwise arrive at the IPv4 one;
- takes a PROXY protocol header, from `::1` alone. That is how a plain or
  TLS-terminating ingress passes its connection on: Caddy dials its own
  listener over loopback, and the header gives the client's address and the
  ingress's port.

To see them, with the port each service has:

    sudo curl --unix-socket /opt/seedling/caddy-run/<blue|green>/admin.sock \
      http://localhost/config/apps/http/servers

The configuration cached in `caddy_proxy_config` in the state database names
the app and service of each, under `service_listeners`.

### Order of applying

The rules send traffic to a listener that Caddy must already have, so each
tick applies the Caddy configuration first. The rules are applied only when
every listener they name is in the configuration Caddy last took; otherwise
the previous rules stay. A listener is removed only after rules without it
have been applied. The configuration Caddy takes is cached before the rules
are applied; while Caddy holds a configuration the cache does not cover, the
rules stay and a `proxy_failed` fault is held, whether the write failed this
tick or an earlier one. Caddy has ten seconds to take a configuration, after
which the apply has failed.

What Caddy serves and what the data plane may still send to a listener port
are tracked apart. The data plane's reach is the listener each rule in force
translates a service to, every ingress port those rules redirect to Caddy,
and the listener ports the mount translations held for live shell sessions
name. All three sit in the kernel whatever becomes of Caddy, so a port is
given to a service only once rules of this run that send nothing there have
been applied: an ingress may be declared within the listener range, and the
redirection of a removed one stands until the next rules replace it.

The routes to service addresses lead to Caddy for HTTP services, so until
Caddy has come up once since the daemon started, and while any HTTP service
is declared, none of those routes are applied, raw services' included. The
host keeps the routes it already has.

A daemon that starts or replaces Caddy knows what it serves: the cached
configuration it replayed into it, or nothing where there was none or Caddy
would not take it. One that finds Caddy already running takes it to serve what
the cache holds, and Caddy is served the cached listeners again where it was
replaced and took no replay. Either way the cache is what names the listeners
the previous run's rules may still send traffic to, so they are kept until
this run's own rules do not name them.

Until this run has applied rules of its own, no listener port is free: the
ingress ports the rules in force redirect are nowhere recorded. A service that
already has a port in the cache keeps it, and one that does not waits for the
tick's own rules, which is logged and holds no fault.

A cache that cannot be read at all may read later, so nothing is concluded
from it: neither the Caddy configuration nor the rules are applied, a
`proxy_failed` fault is held, and each tick tries again. A cache that reads
but does not parse is past recovery: no HTTP service is served for that tick,
the `proxy_failed` fault says so, and the configuration the tick applies, with
every ingress in it as ever, establishes what Caddy serves and rewrites the
cache. The tick after it serves the services again.

### Forwarding fields

A request that arrived straight at a listener, from a pod or the host, is
passed on with Caddy's own forwarding fields where it carries none. Where it
carries any of `X-Forwarded-For`, `X-Forwarded-Proto`, `X-Forwarded-Host`,
`X-Forwarded-Port`, `X-Real-IP` or `Forwarded`, exactly those it carried are
passed on and nothing is added: the pod is forwarding for a client of its
own. A request an ingress passed on never keeps the client's. The fields
themselves are under [HTTP ingress](#http-ingress).

Changing the configuration closes no upgraded connection straight away:
`stream_close_delay` gives WebSockets a day.

## Ingress

An Ingress exposes a service to external traffic. All ingress traffic
flows through Caddy, which runs in a container on the dual-stack
`seedling-proxy` network. The proxy network has both an IPv6 /64
(`fd5e:XXYY:ZZWW:ff00::/64`) and a fixed IPv4 /24 (`10.89.255.0/24`).

Caddy uses a custom image (`ghcr.io/beyondessential/seedling-caddy`) built
with the [caddy-l4](https://github.com/mholt/caddy-l4) plugin,
enabling it to proxy both HTTP and raw TCP/UDP streams. The image is
prebuilt and published to GHCR by the `caddy-image` workflow (its
Containerfile is under `docker/caddy/`); if the image is not present
locally, seedling pulls it on first startup. It is not built on the host
at runtime, so there is no Go toolchain, docker.io, or Go-proxy dependency
at deploy time.

Caddy runs in one of two container slots — `seedling-caddy-blue` and
`seedling-caddy-green` — for blue/green upgrades. The active slot is
recorded in the database; the default for fresh installations is blue.
During an image upgrade, the new container is started in the inactive
slot, configured, and health-checked before traffic is switched over. If
the replacement rejects the persisted configuration, the upgrade is
aborted: the replacement is stopped, the running proxy stays active and
serving, and a `caddy_failed` fault names the rejection until an upgrade
succeeds. A bring-up failure's `caddy_failed` clears once an iteration
finds the proxy healthy. Both clear when the proxy is stopped because no
app is installed, as do `resolver_failed` and the NAT64
translator.

### nftables ingress rules

Every ingress port gets nftables DNAT rules in the prerouting chain, and
the same ones in the output chain, that redirect traffic to Caddy. The ports
are those the proxy is given to serve, read from its configuration:
app ingresses (UDP alone for a DTLS ingress; TCP, and UDP as well, for an
HTTPS one; TCP otherwise) and their HTTP redirects, and the attachments of
site ingresses (UDP for a `udp` attachment; otherwise TCP, and UDP as well
for an `http` attachment on a site ingress that terminates TLS). An ingress or attachment left out of the configuration (a conflict
loser, an attachment whose target cannot be resolved, a site ingress that
has lost its source) forwards nothing, so a DTLS ingress that lost its port
leaves no UDP forwarded to the proxy.
For IPv6:

    meta nfproto ipv6 fib daddr type local tcp dport <port>
    ct mark set ct mark | 0x04000000 dnat ip6 to [<caddy_ipv6>]:<port>

For IPv4:

    meta nfproto ipv4 fib daddr type local tcp dport <port>
    ct mark set ct mark | 0x04000000 dnat ip to <caddy_ipv4>:<port>

Caddy always has an IPv4 address, taken from the proxy network's own
`10.89.255.0/24`, whatever the host's uplink, IPv6-only hosts included.
Bringing Caddy up waits until its container holds both its IPv6 and its
IPv4 address on the proxy network; one still missing either at the
deadline fails with a `caddy_failed` fault naming the missing address.

For a pod reaching an ingress port by one of the host's IPv4 addresses
through NAT64 (`64:ff9b::<a.b.c.d>`), the prerouting chain also carries:

    iifname "sdp-*" ip6 daddr @host_v4_nat64 tcp dport <port>
    ct mark set ct mark | 0x04000000 dnat ip6 to [<caddy_ipv6>]:<port>

The rewrite happens before the packet is routed to the translator, so it
reaches Caddy over IPv6 and never NAT64. See [The `host_v4_nat64`
set](#the-host_v4_nat64-set).

The prerouting chain carries the IPv6, IPv4 and NAT64 rules. The
output chain carries the same IPv6 and IPv4 rules, so host-originated
traffic to an ingress port reaches Caddy at any of the host's addresses:
`curl http://[::1]:80`, `curl http://127.0.0.1:80`, or by the address of
an uplink. Loopback addresses take more than the DNAT, as [Loopback
connections](#loopback-connections) sets out.

The kernel counts the whole of `127.0.0.0/8` as local, and host services
listen at other addresses in it, such as systemd-resolved at
`127.0.0.53`. The output chain carries a rule that leaves them alone,
ahead of its redirects, so an ingress on port 53 doesn't take the host's
own DNS:

    ip daddr 127.0.0.0/8 ip daddr != 127.0.0.1 return

Both chains begin with a rule that takes the [metadata
endpoint](#metadata-endpoint) out of all of these, at every port, since
its address is local too:

    ip6 daddr <metadata endpoint> return

Without it, an ingress would send connections to the endpoint at its port
to Caddy, instead of leaving them to the isolation table.

The `fib daddr type local` guard is essential: without it, the
prerouting dport rule would catch Caddy's own upstream traffic to
`service_ip:<port>` and loop it back to Caddy.

While the site ingresses or their attachments cannot be read, neither
these rules nor the proxy configuration is applied: both stay as last
applied rather than withdrawing every site ingress port, and a
`site_ingresses_unreadable` fault is held on `_system` until a read
succeeds. The `ingress_conflict` and `site_ingress_target_missing` faults
are left as they are meanwhile.

### Ingress conflicts

Each transport an ingress serves on its port is a claim on that port.
Claims on the same port and transport are served together only when both
are for a hostname, are of the same kind, and name different hostnames;
every other pair conflicts. The kinds are TLS on TCP (including HTTPS),
HTTP/3 on UDP, and plaintext HTTP on TCP (a plaintext ingress, or an HTTP
redirect). Pass-through TCP or UDP and DTLS claim their whole port,
because traffic that is passed through carries nothing the proxy reads a
hostname from, and DTLS clients commonly send no SNI.

The proxy routes each connection on a shared port by SNI (TLS and
HTTP/3) or by the request's `Host` (plaintext HTTP), and refuses a TLS
handshake with no SNI or one that names no ingress on the port.

Within one app, conflicting claims make the definition fail to evaluate.
Between apps and site ingresses, the proxy configuration leaves one or
both out and an `ingress_conflict` fault names the party left out, the
port and transport, and each claim's hostname:

- an app ingress and a site ingress attachment: both are left out;
- the ingresses of two apps: the app whose install completed first is
  served;
- the attachments of two site ingresses: the attachment created first is
  served;
- an app ingress's HTTP redirect and a conflicting claim of a site ingress
  attachment on the redirect's port: the redirect and the attachment are
  left out, and the ingress itself is still served.

A stopped ingress (`/apps/resource/stop`, or `rt.stop` in an action) makes
no claim, so another app's ingress takes its port. It is left out of the
proxy configuration with its HTTP redirect, and its ports are no longer
redirected to Caddy, but its certificate is still kept current so that it
serves as soon as it is unstopped.

An ingress that loses is left out whole, not per transport. A conflict on
one port never affects other ports on the same hostname, nor claims on
the same port that do not conflict. As a last check, the proxy
configuration is refused, as one failed apply, if any address would still
be bound by two servers.

While an app is held back from reconciliation (its desired state, its
stopped resources or its priority cannot be read, or its ingresses
cannot be built), its claims are unknown rather than absent, and the
proxy configuration is not applied. The `ingress_conflict` and
`site_ingress_target_missing` faults are left as they are until every
app's claims are known again.

### Loopback connections

A connection from the host to an ingress port on `::1` or `127.0.0.1`
needs its source rewritten on the way out, and its replies let back in.

When host-originated traffic to `localhost:80` is DNAT'd to Caddy in
the output chain, the source address stays `127.0.0.1` (or `::1`).
Caddy receives the packet and tries to respond to the loopback
address, which routes to its own container loopback — the reply never
leaves the container.

A `postrouting` chain with masquerade rules has the reply sent back:

    meta nfproto ipv4 ip saddr 127.0.0.0/8 ct status & dnat == dnat masquerade
    meta nfproto ipv6 ip6 saddr ::1 ct status & dnat == dnat masquerade

MASQUERADE rewrites the source to the bridge gateway IP so the
response goes back through the bridge, where conntrack reverses both the
SNAT and DNAT. Caddy sees the bridge's address as the client's.

The `ct status & dnat == dnat` guard scopes the masquerade to
connections that actually hit a DNAT rule. Without it, the rule also
catches plain loopback traffic like DNS queries to `127.0.0.53`: the
rewritten source (the host's LAN address) is then silently dropped by
systemd-resolved's BPF filter, which only accepts loopback-sourced
queries on the primary stub.

Reversing the SNAT leaves a reply addressed to a loopback address that
arrived on `sdl-proxy`, which the kernel refuses. The runtime sets the
bridge up to take it, one way per family:

    ip -6 route replace local ::1 dev sdl-proxy table local proto static metric 4096
    sysctl net.ipv4.conf.sdl-proxy.route_localnet=1

- **IPv6:** a loopback destination is looked up only among routes through
  the interface the packet arrived on, and the kernel's own route to `::1`
  is through `lo`. The metric keeps that route preferred for everything
  else.
- **IPv4:** without `route_localnet`, the kernel neither sends a packet
  with a loopback source out of the bridge nor takes one with a loopback
  destination from it.

`route_localnet` also has the host take whatever the Caddy container
addresses to `127.0.0.0/8`, where services expect only local callers. The
isolation table's `pod_sources` chain drops that:

    iifname "sdl-proxy" ip daddr 127.0.0.0/8 drop
    iifname "sdl-proxy" ip saddr 127.0.0.0/8 drop

It runs at raw priority, ahead of conntrack, so a reply is still addressed
to the bridge there and passes. IPv6 needs no such rule: the kernel drops a
packet arriving with a `::1` address on any interface but `lo`.

The route and the setting go with the bridge, so both are ensured on every
tick Caddy is up in, apart from the translation table. While they cannot
be, a `packet_filter_failed` fault with the subject `loopback` is held.

### HTTP ingress

Ingresses with `.tls(Terminate.Https, Output.Http1)` use Caddy's HTTP
reverse proxy. Caddy matches on the `Host` header, picks the service's route
by path, and proxies to the pods bound to it over IPv6:

    client → host:443
      → nftables DNAT → Caddy
      → Caddy matches Host and path, reverse-proxies to http://[<pod_ip>]:3000
      → pod receives on :3000

A path no route matches is answered with a 404. An `http` site ingress
attachment to an app's service routes the same way.

A pod sees each proxied connection come from Caddy's own address in the
proxy network, `fd5e:XXYY:ZZWW:ff00::/64`, which BSL gives scripts as the one
entry of `PROXY_SOURCE_SUBNETS` (see [Proxy sources](#proxy-sources)). Caddy trusts
nothing in front of it, so it attributes every request to the connection's
peer, and sets these on each request it forwards, over whatever the client
sent:

- `X-Forwarded-For`, `X-Forwarded-Proto` and `X-Forwarded-Host`, which
  `reverse_proxy` sets itself;
- `Forwarded`, as `for="<client>";proto="<scheme>";host="<host>"`, with an
  IPv6 client in brackets;
- `X-Forwarded-Port`, the port the request arrived on.

It also deletes any `X-Real-IP`. These are set ahead of the route's own
request header operations, which ride on `reverse_proxy` itself so that an
app's operation on one of these fields is the last word. Redirect routes
carry none of them, and nor does traffic for a service that is not an HTTP
service.

Caddy runs one server per ingress port, so an ingress is reachable only on the
port it was declared on: the same hostname on `:80` and `:8080` reaches two
different services, one on each.

Caddy handles TLS termination, ACME certificate management, path-based
routing, and HTTP/HTTPS redirects. Where a certificate comes from Canopy or
another source Seedling manages, Seedling hands it to Caddy at handshake time
through a local endpoint, and Caddy's own ACME ordering is held back from a
hostname until the strategies ahead of it have run out of time (see
[Deploying](deploying.md#certificates)).

Seedling can also have Canopy publish ingress hostnames in public DNS at
addresses an operator sets (see
[Deploying](deploying.md#dns-names-from-canopy)).

### TCP/UDP ingress (Caddy L4)

Ingresses without HTTP termination use Caddy's L4 plugin. Caddy
listens on the ingress port and proxies raw TCP or UDP streams to the
service upstream, at the service's port whatever the ingress's own is:

    client → host:15432
      → nftables DNAT → Caddy
      → Caddy L4 proxies to [<service_ip>]:5432
      → nftables service DNAT: service_ip:5432 → pod_ip:5432
      → pod receives on :5432

Where the service is an HTTP service, Caddy proxies to that service's
[listener](#http-services) instead, over loopback and with a PROXY protocol
header.

The L4 config is generated as `layer4.servers` entries in the Caddy
JSON, separate from the `http.servers` entries used for HTTP ingress.

An ingress with no `tls()` gets a TCP listener only. A
`tls(Terminate.Tls, Output.Tcp)` ingress puts the L4 `tls` handler
ahead of the proxy, so Caddy terminates TLS (1.2 and 1.3) with the
certificate its TLS app holds for the hostname (the same chain as HTTPS
ingresses) and the service receives the plaintext stream. Each such
route matches the SNI of its hostname, so several share a port; where an
HTTPS server holds the same port, the routes go in a `layer4` listener
wrapper ahead of that server's TLS and other names fall through to it.

A `tls(Terminate.Dtls, Output.Udp)` ingress is terminated by the
`seedling_dtls` Caddy app, built into the proxy image from
`docker/caddy/dtls` on pion/dtls (DTLS 1.2 and 1.3, connection IDs, and
the return routability check). It is not a layer4 server: caddy-l4 splits
a UDP listener into a flow per remote address before any handler runs,
which could neither follow a session whose client changed address nor
keep it for the idle period. Each ingress is a server of the app with its
port, hostname, upstream and name.

- Every session is presented the certificate for the ingress's own
  hostname, whatever SNI the client sends or omits, looked up through the
  proxy's TLS app so runtime-managed certificates apply.
- A handshake is not completed before the cookie exchange, and a session's
  upstream UDP flow is opened only after its handshake completes, with a
  source port of its own, so the service tells clients apart as over plain
  UDP. The cap is the source ports the proxy has toward one service, and
  across every DTLS ingress, half the proxy's open-file limit, so sessions
  cannot spend the descriptors the other routes need; a session beyond
  either is refused.
- A datagram from the service too big for one DTLS record is dropped, and
  the session goes on.
- A datagram that is not DTLS is dropped without a reply. A session ends
  when its client closes it, or after five minutes with no datagram in
  either direction, and its flow is closed.
- A configuration apply that leaves an ingress's hostname, port and
  upstream as they were keeps its sessions; a proxy upgrade may end them.
- When no flow can be opened, the session is refused and logged, and the
  proxy records the time against the ingress. The runtime polls
  `/seedling/dtls/refusals` on the admin API each iteration and holds a
  `dtls_session_refused` fault (condition) against the ingress for five
  minutes after the last refusal. An unreadable route files and clears
  nothing.
- The service does not see the client's address; that is separate work.

Because all ingress flows through Caddy, dual-stack works uniformly
for both HTTP and TCP/UDP: IPv4 clients connect to Caddy over IPv4,
and Caddy proxies upstream over IPv6. No IPv4 addresses are needed on
pod networks.

### Caddy admin API

Caddy's configuration is applied via its admin API (`POST /config/`), on a
Unix socket at `caddy-run/<slot>/admin.sock` in the state directory. The
JSON payload always includes the socket as the `admin` listener, to keep it
across full-config replacements.

## DNS resolver

Every pod runs with `--dns <resolver_addr>` so its `/etc/resolv.conf`
points at a single node-local resolver. The resolver is a CoreDNS
container running on a dedicated dual-stack bridge network
`seedling-resolver` (IPv6 `fd5e:XXYY:ZZWW:fd00::/64` and IPv4
`10.89.254.0/24`). CoreDNS itself listens at the static address
`fd5e:XXYY:ZZWW:fd00::53`; the `::53` host byte is chosen only for
memorability.

The resolver network is dual-stack so CoreDNS can forward queries to
upstream IPv4 DNS servers when the operator supplies any via
`--dns-upstreams`.

Like Caddy, the resolver runs in blue/green container slots
(`seedling-resolver-blue` / `seedling-resolver-green`). The active slot is recorded in the database. The
resolver address can be held by one container at a time, so a
replacement stops the running resolver, records the other slot as
active, and starts there at the same well-known address; resolution is
briefly unavailable. An interrupted replacement is finished by the next
tick, which starts the recorded slot afresh.

Each resolver container carries a label holding a hash of the Corefile
and address it was started with. CoreDNS is not told to reload its
Corefile, so a container whose hash differs from the one now generated
(or that has none) is replaced the same way as on an image change.

The Corefile is generated from two inputs:

- `forward .` — the list of upstreams. Either the operator's explicit
  `--dns-upstreams` list, or (default) a single entry pointing at
  seedling's in-process DNS forwarder on the resolver bridge gateway
  (`[<prefix>:fd00::1]:53`).
- `dns64 { prefix 64:ff9b::/96 }` — added if and only if NAT64 is
  active (see below), so lookups of IPv4-only names return a
  synthesised AAAA.

### Host DNS forwarder

When no `--dns-upstreams` is given, seedling would ideally point
CoreDNS at `127.0.0.53` to inherit all of systemd-resolved's features
(split DNS, Tailscale MagicDNS, DNSSEC, per-link resolvers, search
domains). Two problems block the direct approach: CoreDNS runs inside
a container and cannot reach the host's loopback, and `127.0.0.53`
only accepts queries sourced from `127.0.0.0/8`.

Seedling bridges these with a small UDP+TCP forwarder process embedded
in the daemon. It binds to `[<prefix>:fd00::1]:53` — the
netavark-assigned gateway address of the resolver bridge — and
proxies every query to `127.0.0.54:53`, systemd-resolved's "extra
stub". The extra stub, unlike `127.0.0.53`, accepts queries whose
source address is not in `127.0.0.0/8`, so the host's LAN-sourced
packets from the bridge are served normally.

A UDP datagram shorter than a DNS header (12 bytes) cannot be a query.
The forwarder sends it straight back, which lets the [endpoint
checks](#endpoint-checks) tell a forwarder that cannot be reached from
an upstream that does not answer.

`--dns-upstreams` disables the forwarder entirely; CoreDNS then talks
directly to the operator-supplied servers.

## NAT64 egress

Pod networks carry only IPv6 ULA addresses — no IPv4 and no GUA — so
reaching any IPv4-only destination on the internet requires NAT64. On
hosts where the upstream network does not already provide it, seedling
stands up its own translator.

### Mode selection and detection

The `--nat64` flag takes one of three values:

- `auto` (default) — seedling probes for existing NAT64 infrastructure
  at startup by resolving `ipv4only.arpa` for AAAA (RFC 7050). If a
  synthetic AAAA comes back (i.e. an address outside the canonical
  `192.0.0.170` / `192.0.0.171`), the network already has a NAT64+DNS64
  setup and seedling leaves it alone. Otherwise seedling activates its
  own.
- `enabled` — always activate.
- `disabled` — never activate.

Detection is performed once, before the reconciliation loop starts.

### Translator

When NAT64 is active, seedling runs [Tayga](https://github.com/apalrd/tayga),
a user-space translator, so NAT64 needs no kernel module and works on
hosts with kernel lockdown. Tayga runs as an infrastructure container,
`seedling-nat64`, from the upstream image, on the host network, attached
to a persistent TUN device, `sdl-nat64`. The image is pinned by the
digest of its multi-architecture index rather than by tag: it runs with
`NET_ADMIN` on the host's network, out of a repository that is not ours.

Tayga is a stateless translator (SIIT): it maps one IPv6 address to one
IPv4 address. Seedling makes it stateful around it:

1. **NAT66.** Pod traffic routed to `sdl-nat64` for `64:ff9b::/96` is
   source-translated to `<node>:fc00::2`, or to `<node>:fc00::3` for a
   connection a mount translation rewrote (see [NAT64
   sources](#nat64-sources)).
2. **SIIT.** Tayga maps those two sources statically to `192.0.0.2` and
   `192.0.0.3`, and the destination out of the NAT64 prefix.
3. **NAT44.** What Tayga sends off the host is masqueraded to the
   address the host would itself use.

| Address                     | IPv6                    | IPv4          |
|-----------------------------|-------------------------|---------------|
| translator network          | `<node>:fc00::/64`      | `192.0.0.0/29` |
| Tayga's own                 | `<node>:fc00::64`       | `192.0.0.1`   |
| pod source                  | `<node>:fc00::2`        | `192.0.0.2`   |
| mount source                | `<node>:fc00::3`        | `192.0.0.3`   |

`192.0.0.0/29` is the RFC 7335 range set aside for translators internal
to a host. Tayga runs with `wkpf-strict no`, so private IPv4 destinations
are translated under the well-known prefix: pods reach site services on
the LAN through it. Loopback and link-local destinations are dropped
before they reach Tayga, as the latter hold cloud metadata services.

Setting the translator up:

1. `net.ipv6.conf.all.forwarding` and `net.ipv4.conf.all.forwarding`
   are both set to `1`.
2. Set-up refuses, filing `nat64_setup_failed`, while any address within,
   or non-default route overlapping, `192.0.0.0/29` or `64:ff9b::/96`
   exists that is not the translator's own (a host running 464XLAT, for
   instance), or while a device named `sdl-nat64` exists that seedling
   did not create.
3. The device and its routes are recorded in the database, before they
   are created, so a teardown after a restart knows what is seedling's.
4. The image is pulled if missing, and the config is written to
   `<data dir>/tayga.conf`.
5. If the device is missing, a one-shot run of the image with `--mktun`
   creates it, with exactly the flags Tayga attaches with. (The kernel
   does not create TUN devices over rtnetlink.) It runs as the unit
   `seedling-nat64-mktun.service`, the same image with the same
   privileges as the translator itself, and what it says goes to the
   journal with the translator's other logs. Set-up waits for the
   device, not for the process: a one-shot that exits having made
   nothing has failed whatever its status says.
6. The device is brought up and `64:ff9b::/96`, `<node>:fc00::/64` and
   `192.0.0.0/29` are routed through it.
7. The container is started as the transient unit
   `seedling-nat64.service`, unless one is running with the current
   image and config, which is kept.
8. Set-up waits until the container is running and the device has
   carrier.

The reconciler checks the translator on every iteration while an app is
installed: container running, device up with carrier, routes in place,
image and config current. A stale image or config is replaced. A
translator found not set up after being set up files
`nat64_setup_failed`, which clears only once a later iteration finds it
set up, so a crash loop stays visible. A check that cannot be made is
neither set up nor not: it files `nat64_state_undetermined` and says
nothing about the translator, which may be carrying traffic throughout.
Workloads are held back while it is not known to be set up.

A translator holds the device it started with, so a device deleted and
made again under a live translator gets a new one: the running Tayga
cannot attach to a device made after it started.

It is torn down when no app is installed (an uninstalling app counts as
installed for this), and whenever NAT64 is not active, so restarting with
`--nat64 disabled` removes a translator an earlier run left. Teardown
stops the unit, removes the container and deletes the device, which takes
its routes; it confirms neither remains before forgetting the record, and
otherwise files `nat64_teardown_failed` and tries again next iteration.
Forwarding sysctls are not flipped on idle (they are host-wide state).
The daemon does not remove the translator when it shuts down, since
workloads keep running across a restart and depend on it.

### DNS64

When NAT64 is active, the CoreDNS Corefile includes the `dns64` plugin
with the matching `64:ff9b::/96` prefix. For names that have only A
records (no AAAA), CoreDNS synthesises an AAAA record pointing into
the NAT64 prefix.

#### Forcing translation on IPv4-only hosts

By default, the `dns64` plugin leaves names alone when the upstream
already returns a real AAAA. That is the right behaviour when the
host has working IPv6 egress: pods reach dual-stack destinations
natively over v6 and fall back to NAT64 only for IPv4-only names.

It is the *wrong* behaviour when seedling is managing NAT64 on an
IPv4-only host. The pod sits in a v6-only namespace; if DNS hands it
a real GUA AAAA and the host has no v6 default route, the packet
hits a dead routing path and the flow either ICMPv6-unreaches or
times out. There is no IPv4 fallback inside the pod.

At startup, seedling probes the host's IPv6 egress by reading
rtnetlink state — no DNS, no outbound packets:

- Is there a default IPv6 unicast route (`::/0`) in the main table?
- Is there at least one non-loopback interface carrying a global
  unicast source address (within `2000::/3`)? ULAs and link-locals
  don't count.

If both hold, the host has IPv6 egress.

When seedling is providing its own NAT64 (not standing down to an
external NAT64+DNS64) *and* the probe reports no IPv6 egress, the
Corefile emits `translate_all` inside the `dns64` block. CoreDNS then
synthesises AAAAs for every A-resolvable name, including those with
real AAAA records. Every pod flow goes through the NAT64 translator
and egresses as IPv4 — the only path that actually works on this
host. The tradeoff is that native IPv6 to dual-stack destinations is
also routed through the translator; given the host can't use native
IPv6 anyway, that is the intended behaviour.

The decision is cached once at startup and does not re-evaluate. A
host that gains IPv6 egress mid-run keeps `translate_all` until the
daemon restarts.

### End-to-end egress flow

For a pod reaching an IPv4-only host `ipv4only.example.com`:

1. Pod's libc queries `<prefix>:fd00::53` (CoreDNS) for AAAA.
2. Upstream returns NXDOMAIN / empty AAAA; the `dns64` plugin
   synthesises `64:ff9b::<a.b.c.d>`.
3. Pod sends a TCP/UDP packet to `[64:ff9b::<a.b.c.d>]:<port>`.
   Source is the pod's SLAAC ULA; default route sends the packet via
   the pod bridge gateway.
4. On the host, the route for `64:ff9b::/96` sends the packet to
   `sdl-nat64`, and on its way out its source is translated to the pod
   source, `<node>:fc00::2`.
5. Tayga reads it from the device, translates it to an IPv4 packet from
   `192.0.0.2` to `a.b.c.d`, and writes it back.
6. The kernel forwards it via the host's normal IPv4 uplink,
   masquerading the source to the host's own address.
7. Replies are un-masqueraded to `192.0.0.2`, routed to `sdl-nat64`,
   translated back by Tayga, and un-translated by conntrack to the
   pod's own address, then routed back to the pod via its bridge.

For a destination that already has a real AAAA record, DNS64
normally leaves it alone and the pod reaches it directly over IPv6
through whatever native IPv6 connectivity the host has. On
IPv4-only hosts this flips — see "Forcing translation on IPv4-only
hosts" below — and every flow, dual-stack or not, ends up going
through the translator.

## Packet filtering

Seedling keeps its packet rules in three `inet` (dual-stack) nftables
tables. Each has a single writer, and no write to one touches another:

| Table                | Holds                                                | Written                                                  |
|----------------------|------------------------------------------------------|----------------------------------------------------------|
| `seedling_net`       | translation: ingress, mount and service DNAT, the `host_v4_nat64` set, loopback masquerade | replaced on every rules apply; the set also between applies |
| `seedling_isolation` | isolation: pod sources, forwarding policy, pod traffic to the host, NAT64 sources and drops | at startup, then replaced on every reconciliation tick |
| `seedling_sessions`  | the mount translations of live shell sessions        | emptied at startup; replaced on every rules apply while a session is live, and whenever a session's translations change |

In outline:

    table inet seedling_net {
      set host_v4_nat64 { type ipv6_addr; flags interval; }
      chain prerouting {
        type nat hook prerouting priority dstnat; policy accept;
        # ingress DNAT (IPv6, IPv4, and pod NAT64 to @host_v4_nat64)
        # mount DNAT (running pods)
        # service DNAT (from sdl-proxy only)
      }
      chain output {
        type nat hook output priority dstnat; policy accept;
        # leave the metadata endpoint alone
        # leave 127.0.0.0/8 alone, but for 127.0.0.1
        # ingress DNAT (IPv6 and IPv4)
        # service DNAT
      }
      chain postrouting {
        type nat hook postrouting priority srcnat; policy accept;
        # loopback masquerade (for localhost access)
      }
    }

    table inet seedling_isolation {
      chain pod_sources   { type filter hook prerouting priority raw; policy accept; }
      chain forwarding    { type filter hook forward priority filter; policy accept; }
      chain to_host       { type filter hook input priority filter; policy accept; }
      chain nat64_drops   { type filter hook postrouting priority filter; policy accept; }
      chain nat64_sources { type nat hook postrouting priority srcnat; policy accept; }
    }

    table inet seedling_sessions {
      chain prerouting {
        type nat hook prerouting priority dstnat; policy accept;
        # mount DNAT (live shell sessions)
      }
    }

### The translation table

`seedling_net` is absolute state. Every apply replaces it in one atomic
batch (create, flush, then its chains, set and rules), so it always
matches the reconciler's last computed rules. Idle teardown applies it
empty, and clearing the data plane deletes it. A translation table
removed by hand comes back with the next apply. The postrouting chain
carries masquerade rules for loopback-sourced traffic (see [Loopback
connections](#loopback-connections) above).

Writes to the translation table and the sessions table, and the
address listener's writes to the `host_v4_nat64` set, are serialised
under one lock.

### The isolation table

`seedling_isolation` holds the rules that keep pods apart from one
another and from the host. Every rule in it depends only on the node
prefix, the fixed bridge and device names, the translator addresses and
the NAT64 prefix, never on any app, so it is built from the node prefix
alone. It is replaced in one batch
(create, flush, then its chains and rules), which the kernel applies
atomically, so the rules never lapse during a replace.

The runtime installs it at startup, before anything can start a
container on a pod network (see [Startup install and
faults](#startup-install-and-faults)). It never removes it: not on idle
teardown, not when the data plane is cleared, and not when the daemon
stops. Workload containers outlive the runtime and need the rules while
it is down. Workload units are transient systemd units that don't
survive a reboot, so after a reboot nothing starts a workload before
the runtime has installed the table.

Once installed, the table is replaced with the same rules on every
reconciliation tick that isn't idle, in one atomic batch, so the rules
never lapse during the replace. If something removes or alters it (an
`nft flush ruleset`, a firewall manager reloading its own ruleset), the
next tick restores it, within five seconds while any app is installed.
If restoring it fails, the table counts as missing again: the
`isolation` fault is filed and new workloads and shell sessions are held
back, as at startup.

| Chain           | Hook, priority            | Does                                                              |
|-----------------|---------------------------|-------------------------------------------------------------------|
| `pod_sources`   | prerouting, -300 (raw)    | drops sources a pod network may not send from, and traffic between the proxy network and the host's `127.0.0.0/8` |
| `forwarding`    | forward, 0 (filter)       | drops forwarded traffic into the node prefix that nothing admits, and NAT64 traffic to loopback and link-local |
| `to_host`       | input, 0 (filter)         | drops pod traffic to the host's own addresses                     |
| `nat64_drops`   | postrouting, 0 (filter)   | drops translated pod traffic routed towards the proxy, resolver or back into the translator |
| `nat64_sources` | postrouting, 100 (srcnat) | translates pod traffic for the translator to the pod or mount source, and masquerades what the translator sends off the host |
| `proxy_sources` | postrouting, 99 (srcnat - 1) | keeps Caddy's source on its traffic into a pod network |

#### Pod sources

    iifname != "lo" ip6 saddr <node/48> fib saddr . iif oif missing drop
    iifname "sdp-*" meta nfproto ipv4 drop
    iifname "sdp-*" ip6 saddr != { <node/48>, ::, fe80::/10 } drop

The first rule puts each internal /64 on the one interface its route
points at. A pod can't send from another pod's address, nor from the
proxy's or the resolver's, and node-prefix sources arriving from an
uplink are dropped. The other two drop every IPv4 packet from a pod
bridge (pod networks have no IPv4) and every IPv6 source outside the
node prefix, except the unspecified and link-local addresses neighbour
discovery and SLAAC use. Together, a pod bridge passes only sources
within its own /64.

The chain also holds the IPv4 counterpart for the translator network:

    ip saddr 192.0.0.0/29 fib saddr . iif oif missing drop

The translator's sources are how its traffic is told apart once it
reaches the host, so a `192.0.0.x` source must arrive where its route
points, which while the translator is set up is `sdl-nat64` alone. The
check is on the route rather than the device's name, so a host's own
464XLAT client, which routes the same prefix to its own device, keeps its
traffic. With no translator up, a default route covers the prefix and
nothing is dropped, as there is nothing to forge.

It also keeps the proxy network away from the host's loopback addresses,
which [loopback connections](#loopback-connections) would otherwise open
to it:

    iifname "sdl-proxy" ip daddr 127.0.0.0/8 drop
    iifname "sdl-proxy" ip saddr 127.0.0.0/8 drop

The chain runs at raw priority, ahead of every DNAT (-100) and of the
route to the translator. Every other rule that scopes traffic by source prefix, mount
translations above all, relies on it.

#### Forwarding policy

    ip6 daddr { 64:ff9b::7f00:0/104, 64:ff9b::a9fe:0/112 } drop
    ct state { established, related } accept
    ct mark & 0x04000000 == 0x04000000 accept
    iifname "sdl-proxy" accept
    ip6 saddr <node/48> ip6 daddr <resolver_addr> tcp dport 53 accept
    ip6 saddr <node/48> ip6 daddr <resolver_addr> udp dport 53 accept
    ip6 daddr <node/48> drop

The first rule keeps loopback and link-local IPv4 destinations, in
NAT64 form, from reaching the translator: link-local holds cloud
instance metadata services. The third rule accepts every connection
seedling translated, because
each of its translations is a grant: ingress redirection, mount
translation, and service translation for traffic from the proxy or the
host. It matches the translation mark (see [Translated
connections](#translated-connections)), not `ct status dnat`, which a
DNAT or redirect by any other software on the host also sets. Caddy may
reach anything, as its upstreams are pods, and service addresses translated
to pods. A pod reaches Caddy only where a mount of an HTTP service was
translated to it. Pods reach CoreDNS at `<node/48>:fd00::53` on port 53 and nothing
else on the resolver network.

Everything else addressed to the node prefix is dropped: one pod to
another, a pod to a service address, a pod to Caddy directly, and
unsolicited inbound traffic from an uplink. A pod still reaches another
app's ingress through Caddy, by the host's own addresses, as any client
on the network does. Traffic addressed outside the node prefix passes,
having already met the pod sources chain.

#### Pod traffic to the host

    iifname != { "sdl-proxy", "lo" } ip6 daddr <prefix>:ff00::1 tcp dport 7892 drop
    iifname != { "sdl-resolver", "lo" } ip6 daddr <prefix>:fd00::1 tcp dport 53 drop
    iifname != { "sdl-resolver", "lo" } ip6 daddr <prefix>:fd00::1 udp dport 53 drop
    iifname != "sdp-*" ip6 daddr <metadata endpoint> drop
    iifname "sdp-*" ct state { established, related } accept
    iifname "sdp-*" ct mark & 0x04000000 == 0x04000000 accept
    iifname "sdp-*" icmpv6 type { nd-router-solicit, nd-neighbor-solicit, nd-neighbor-advert } accept
    iifname "sdp-*" ip6 daddr <metadata endpoint> tcp dport 7895 accept
    iifname "sdp-*" drop
    iifname "sdl-nat64" ct state { established, related } accept
    iifname "sdl-nat64" ip saddr 192.0.0.2 drop

The input hook only sees packets addressed to the host, so no address
list is needed: the kernel's routing decision counts every address the
host holds at that moment, on any interface, multicast included.
Replies to the host's own connections into a pod, such as health probes
and port-forward relays, are established. From a pod, only mount
translation rewrites a destination to the host (a mount of a site
service whose endpoint is one of the host's addresses), and a mount is a
grant. The [metadata endpoint](#metadata-endpoint) is the one host
address a pod may connect to, and nothing but a pod bridge reaches it.
Everything else from a pod to the host is dropped, so a pod
cannot reach its gateway, the in-process DNS forwarder, or any host
service, nor ping the host.

The first three rules keep the certificate endpoint and the [DNS
forwarder](#host-dns-forwarder) to the container network each serves,
and to the host itself, whose traffic to its own addresses arrives over
loopback. The kernel accepts traffic for any of the host's addresses on
any interface, so without them a machine that routes the host prefix
here could reach both. They come before the accept for translated
connections, so a mount cannot lead to either. Neither endpoint listens
until the isolation table has been installed.

An accept in this table does not stop another table dropping the same
packet, so a host firewall still needs rules of its own for these
connections; see [Host firewall](deploying.md#host-firewall) and
[Endpoint checks](#endpoint-checks).

The last rule catches a pod's NAT64 traffic translated to one of the
host's IPv4 addresses: it arrives from the translator with the pod
source. Traffic of a mount arrives with the mount source, and is let
through; see below.

#### Translated connections

Every rule in the translation and sessions tables that rewrites a
destination first sets a bit on the connection's conntrack mark,
leaving its other bits as they are:

    ct mark set ct mark | 0x04000000 dnat ip6 to ...

The isolation table admits a translated connection by that bit: the
third forwarding rule, the second `to_host` rule and the mount rule of
the NAT64 sources. A pod cannot set it, as its network namespace has its
own conntrack table. `ct status dnat` would not do: it is set by any
DNAT or redirect the packet meets, so another tool's rule on the host
(a container engine publishing a port, a transparent proxy, a VPN client)
that rewrote a pod's packet would be accepted as a grant. A nat chain
sees only a connection's first packet, so the grant is held on the
connection rather than on the packet.

**Leave the bit `0x04000000` of the conntrack mark to seedling**:
a host rule that sets it on a pod's connection admits that connection,
and one that overwrites the whole conntrack mark drops seedling's
translated connections.

### NAT64 sources

Tayga runs in user space behind a TUN device, so a translated IPv4
packet carries nothing of the IPv6 packet it came from: no packet mark,
no connection. It arrives on `sdl-nat64` as a new connection. What tells
a pod's traffic from a mount's is the source the translator gives it,
which the `nat64_sources` chain chooses before the packet reaches the
device:

    iifname "sdp-*" oifname "sdl-nat64" ip6 daddr 64:ff9b::/96 ct mark & 0x04000000 == 0x04000000 snat ip6 to <node>:fc00::3
    iifname "sdp-*" oifname "sdl-nat64" ip6 daddr 64:ff9b::/96 snat ip6 to <node>:fc00::2
    iifname "sdl-nat64" ip saddr 192.0.0.0/29 oifname != "sdl-nat64" masquerade

A connection keeps the first source translation it meets, so the mount
rule comes first. Tayga has no mapping for any other source, so a pod
packet that somehow reached the device untranslated is dropped there.

The drops then match the translator's IPv4 sources on the device:

- IPv4 input (`to_host`): from `sdl-nat64` with the pod source
  `192.0.0.2`. This catches every local delivery of a pod's NAT64
  traffic, whatever addresses the host holds at that moment.
- IPv4 postrouting out `sdl-proxy` or `sdl-resolver` (`nat64_drops`):
  the same. Caddy's and CoreDNS's IPv4 addresses are not the host's, so
  traffic to them is routed out rather than delivered.
- IPv4 postrouting from `sdl-nat64` back out `sdl-nat64` (`nat64_drops`):
  only a pod addressing the translator network through the NAT64 prefix
  sends the translator's output straight back into it, towards another
  pod.

The mount source lets a pod reach a site service it mounts whose IPv4
endpoint, reached through NAT64, is one of the host's addresses or
within the proxy or resolver network. Traffic the translator delivers
to the host keeps its `192.0.0.x` source, as only what leaves the host
is masqueraded, so host firewall rules can tell it apart.

When the network provides NAT64 rather than seedling, the translator
isn't set up, `64:ff9b::/96` is routed like any other destination, and
the `nat64_sources` chain matches nothing, as nothing leaves on
`sdl-nat64`.

### Proxy sources

Netavark masquerades whatever leaves a network's subnet, in its own
postrouting chain at the srcnat priority, so without help a pod would see
every proxied connection come from its own bridge's gateway. The
`proxy_sources` chain runs just ahead of it:

    meta nfproto ipv6 iifname "sdl-proxy" oifname "sdp-*" snat ip6 to ip6 saddr

The source is translated to itself. A connection keeps the first source
translation it meets, so netavark's masquerade never applies, and the pod
sees Caddy's address within the proxy network's /64.

A second rule does the same the other way, for a mount of an HTTP service,
so that Caddy sees the mounting pod's own address:

    meta nfproto ipv6 iifname "sdp-*" oifname "sdl-proxy" \
      ct mark & 0x04000000 == 0x04000000 snat ip6 to ip6 saddr

### The `host_v4_nat64` set

The NAT64 source drops catch a pod's traffic to the host's IPv4
addresses, but traffic to an ingress port must still reach Caddy. The `host_v4_nat64`
set in the translation table lists, in `64:ff9b::` form:

- each IPv4 address the host holds, as a /128;
- the proxy, resolver and translator IPv4 subnets, as
  `64:ff9b::a59:ff00/120`, `64:ff9b::a59:fe00/120` and
  `64:ff9b::c000:0/125`. Host addresses within them, such as the
  bridge gateways, are covered by these rather than listed, as the
  set's intervals may not overlap.

The ingress rule for pod traffic to `@host_v4_nat64` (see [nftables
ingress rules](#nftables-ingress-rules)) rewrites it to Caddy's IPv6
address before it is routed to the translator, so it is forwarded to
Caddy and never translated.

The set is kept current two ways:

- Each apply of the translation table reads the IPv4 addresses the host
  holds and writes the set whole. An apply that cannot read them fails.
- Between applies, a listener follows the kernel's IPv4 address
  notifications and adds or deletes single elements. It tracks each
  address per interface, so an address held on two interfaces stays
  until both release it. On a point-to-point link it takes the local
  address, not the peer's. If the kernel reports dropped notifications,
  it rewrites the set whole.

Both go through the lock that serialises writes to the translation
table, so a notification cannot land in a table that is about to be
replaced. Before the first apply, and after the data plane is cleared,
the listener writes nothing and leaves the set to the next apply.

When the listener fails (subscribing, reading, writing, or its
subscription closing), it reports the failure, subscribes again after a
delay that starts at one second and doubles up to a minute, where it
stays, and on subscribing rewrites the set whole. While the set lags an
address change, pod traffic to an ingress port on a new address isn't
redirected, and falls to the NAT64 mark drops: it fails closed.

### Shell session mounts

A shell session's container starts at once, without waiting for a
reconciliation apply that includes it, so its mount translations can't
live in the translation table. They live in `seedling_sessions`, in one
nat prerouting chain at the same priority (-100) and in the same shape
as a pod's mount rules, scoped to the session's /64. The data plane is
the table's only writer. It holds no translations of its own: each
write is handed every live session's translations, and deletes and
recreates the table with them in one batch, so a write that succeeds
also removes whatever an earlier failed one left.

- After a session's pod network is created and before its container
  starts, the session registers its mounts. The translations are built
  from the backends of the last successful apply of the translation
  table; before any apply, the session holds none and gains them with
  the first. A session that mounts nothing is not registered.
- If registering fails, the session doesn't start: its network is
  removed and it reports the error.
- After each successful apply of the translation table, every live
  session's translations are rebuilt from the new backends, and the
  sessions table is written whole even when nothing changed, so
  translations removed by hand come back with the translation table.
  While an apply is withheld or fails, sessions keep the last applied
  backends, as pods' mount rules do.
- When a session ends, on every path that removes its network, its
  translations are removed. If that fails, its /64 stays allocated
  until a later write replaces the table, so stale translations never
  match a new pod.
- Sessions don't survive a restart (stray shell containers are
  removed), so the runtime writes the sessions table empty at startup,
  as part of installing the isolation table.

### Startup install and faults

At startup, before it connects to the container runtime, replaces
unfit networks or brings Caddy up, the runtime installs the isolation
table and empties the sessions table. A failure doesn't stop the
daemon, but until both succeed:

- each reconciliation iteration settles its faults, probes the
  backends and goes no further, so no workload container is started;
- shell sessions and volume shells refuse to start, with the reason.

The install is tried again on each iteration, and by each session
start, once a delay has passed: five seconds after the first failure,
doubling up to five minutes, where it stays for as long as the install
keeps failing. Containers already running from before a restart keep
the isolation table that survived the restart.

The runtime files `packet_filter_failed` faults on `_system`, one per
subject. Each is a condition:

| Subject          | Filed when                                                         | Clears when                                          |
|------------------|--------------------------------------------------------------------|------------------------------------------------------|
| (empty)          | applying the translation table fails                               | the translation table is next applied                |
| `isolation`      | installing or replacing the isolation table, or emptying the sessions table at startup, fails; states that no workloads or shell sessions will start until it is installed | the install succeeds |
| `host_addresses` | the address listener fails                                         | the listener follows the host's addresses again      |
| `loopback`       | the route or setting that has Caddy's replies reach the host's loopback addresses cannot be made | both are in place, or Caddy is stopped because no app is installed |
| `sessions`       | writing shell sessions' translations fails, other than as a session starts | the table holds what the live sessions need |

A withheld apply neither files nor clears the empty-subject fault.

### Endpoint checks

Containers connect to the runtime at three addresses on the host: the
certificate endpoint, the DNS forwarder and the metadata endpoint. A host
firewall can drop these connections whatever the isolation table accepts,
so the runtime checks each of them every 20 seconds
(`system/endpoint_checks.rs`). It checks the proxy's way to apps as well, as
a firewall that denies forwarded traffic drops that.

A connection from the host is neither incoming nor forwarded, and meets none
of the rules that apply to a container's, so a check connects from a container's
own network: the proxy's, the resolver's, or that of any one running pod.
The runtime opens the container's network namespace on a thread made for
it, creates the sockets there, and uses them from its own.

- TCP is a connection, closed as soon as it opens. No request is sent.
- UDP, for the DNS forwarder alone, is a short datagram that comes back.
- An endpoint is checked only while something uses it: a running proxy; a
  running resolver, unless `--dns-upstreams` is given; or a running
  workload container while the metadata endpoint is served.
- For apps, the check connects from the proxy's network and from the host to
  a pod the proxy sends TCP traffic to, by the configuration and rules last
  applied. It fails only where the host gets through and the proxy does not:
  a pod that answers neither may be down, so the next is tried, up to three.
- A check that cannot be carried out, such as one whose container
  restarts meanwhile, counts neither way.

Three failures in a row file `runtime_endpoint_unreachable` on `_system`,
with the subject `certificates`, `dns`, `metadata` or `apps`. One success, or the
endpoint going out of use, clears it. For `certificates` and `dns`, the runtime also
connects from the host, to say whether it is listening there at all. If it
is, the host's firewall is the likely cause. The fault holds back no
workload.

## Host service interactions

### avahi-daemon

By default `avahi-daemon` binds to every interface on the host, including
the transient Podman bridges that seedling creates for each pod. When a
pod bridge comes up or goes down, avahi tries to discover clients on the
new network and logs noisy warnings about "Got SIGTERM, quitting" /
"interface going down" churn, and it can also leak mDNS responses onto
networks that have no business participating in service discovery.

The fix is to constrain avahi to the host's uplink interface(s) in
`/etc/avahi/avahi-daemon.conf`:

    [server]
    allow-interfaces=eth0

(`deny-interfaces=` also works, but each pod and shell session has a
bridge of its own (`sdp-0401`, `sdp-0a17`, ...; see [Bridge
names](#bridge-names)), and `avahi-daemon.conf` supports neither
wildcards nor drop-in snippets, so an allow-list scoped to the real
uplink is much easier to maintain than a deny-list that grows with every
pod.)

Reload avahi after editing: `systemctl reload avahi-daemon`.

## Reconciliation order

### Daemon startup (once, before the loop)

1. Derive the node `/48` prefix from `/etc/machine-id`.
2. Decide NAT64 activation (`--nat64` mode + RFC 7050 probe in `auto`).
   The translator itself is set up by the reconciler (see
   "NAT64 egress — Translator" above).
3. Probe the host's IPv6 egress (rtnetlink-only: default v6 route +
   at least one global unicast source). The result decides whether
   CoreDNS's DNS64 plugin should force-translate dual-stack names;
   see "Forcing translation on IPv4-only hosts" under NAT64.
4. Build system-driver handles: install the isolation table and empty
   the sessions table (a failure is retried from the loop; see
   [Startup install and faults](#startup-install-and-faults)), connect
   to the container runtime and process manager, replace networks whose
   bridge is misnamed or whose netavark isolation is on (see [Replacing
   unfit networks](#replacing-unfit-networks)), and bring
   Caddy up best-effort.
5. Start the in-process DNS forwarder (unless `--dns-upstreams` is
   set), once the isolation table is installed. It retry-binds until
   the resolver bridge comes up on the first tick.
6. Start the [endpoint checks](#endpoint-checks).
7. Spawn the reconciliation loop.

### Per-tick phases

Within each reconciliation tick:

0. **Isolation gate** — install the isolation table if it is still
   missing and its retry delay has passed, or replace it if it is
   installed, and settle the
   `packet_filter_failed` faults for `isolation`, `host_addresses` and
   `sessions`. While the table is missing, the tick stops once the
   backends have been probed.
1. **Observe + actuate (concurrent)** — `tokio::join!` runs four
   phases side by side:
   - **Pods** — observe and actuate containers for each app; collect
     running pod IPs.
   - **Volumes** — observe and actuate volume resources.
   - **Caddy** — ensure the Caddy container is running and healthy.
   - **Resolver** — ensure the CoreDNS container is running and
     healthy; regenerate the Corefile if upstreams or NAT64 status
     changed; blue/green upgrade on image change.
   If Caddy fails, the nftables and proxy-config apply steps are
   skipped for this tick. Resolver failure is recorded as a fault but
   does not block the rest of the tick — workloads keep whatever
   `/etc/resolv.conf` they already have.
2. **Uninstall** (sequential, needs pod results) — for apps being
   uninstalled, check whether all pods and systemd units are gone.
3. **Compute** (sync, in-memory) — build service routes, nftables
   rules, and the Caddy JSON config from the observed state.
4. **Apply** — another `tokio::join!` writes the three data-plane
   surfaces, the last two one after the other:
   - `ip -6 route replace` for every service;
   - the Caddy admin API `POST /config/`, and then the atomic replacement
     of the translation table (ingress, mount and service DNAT rules, the
     `host_v4_nat64` set, and loopback masquerade), which is held back
     while it names an [HTTP service listener](#order-of-applying) Caddy
     does not have.
   Each write's success or failure is recorded as a system fault. Just
   before them, the proxy bridge is set up to take Caddy's replies to
   [loopback connections](#loopback-connections).
   After a successful translation table apply, every live shell
   session's mount translations are rebuilt from the new backends.
5. **Emit + retire** — surface state-change events and retire any
   unscheduled excess instances.

### Idle teardown

When no apps remain registered, the reconciler flushes routes,
applies an empty translation table (the isolation and sessions tables
stay), tears down the Caddy and resolver containers and
their networks, and tears down the NAT64 translator's container and
device. Forwarding sysctls stay set. The translator is set up again on the first subsequent tick that sees a registered
workload (see "NAT64 egress — Translator" above).