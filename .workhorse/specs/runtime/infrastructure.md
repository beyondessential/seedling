---
id: INFRA
---

# Host infrastructure

Applies to the host-level state the [runtime](../overview.md#runtime) keeps beneath apps on a [host](../overview.md#host): its key and database files, its address space, pod networks, and the packet rules that carry traffic between them.

## Borrowed terms

| term | meaning |
| --- | --- |
| neighbour discovery | The ICMPv6 messages by which nodes on a link resolve each other's link-layer addresses and confirm reachability, [RFC 4861](https://www.rfc-editor.org/rfc/rfc4861). |
| unique local address | An IPv6 address within `fc00::/7`, routable only within a site, [RFC 4193](https://www.rfc-editor.org/rfc/rfc4193). |

## Terminology

### Host prefix

The IPv6 /48 unique local prefix the runtime derives for its host, within which every IPv6 address it assigns falls.

### Pod network

The IPv6 bridge network, with its own /64 prefix within the host prefix, to which one pod instance, or the container of one [shell session](../interface/shells.md#shell-session), is connected.

### Mount endpoint

The address at which a pod reaches the services it [mounts](../language/pod.md#service-mounts).

### Metadata endpoint

The address at which a pod reaches the runtime itself, to ask it for what the runtime holds on the pod's behalf, such as [identity tokens](metadata-endpoint.md#identity-tokens).

### Runtime endpoint

An address on the host at which containers connect to the runtime itself: the certificate endpoint, the DNS relay or the [metadata endpoint](#metadata-endpoint).

### Database migration

A named change to the runtime's own database, which each database receives once.

## Unavailable backends

If the container runtime or the process supervisor cannot be reached when the runtime starts, the runtime MUST NOT exit or restart repeatedly.
It MUST still bring up the [Operator Interface](../overview.md#operator-interface), the database and the reconciliation loop.

While either backend is unavailable, the runtime MUST NOT actuate workloads, or infrastructure that depends on the unavailable backend.
On each reconciliation iteration while either is unavailable, the runtime MUST file a [`container_runtime_unavailable`](faults.md#host-faults) fault.

The runtime MUST probe each unavailable backend again on later reconciliation iterations.
Successive probes of an unavailable backend MUST be spaced by an increasing delay up to a fixed maximum, and the runtime MUST keep probing at that maximum however long the backend stays unavailable.
Once both backends are reachable, the runtime MUST clear `container_runtime_unavailable` and actuate workloads as usual.

## File permissions

The runtime MUST create every private key file, every database file, and every file kept beside a database file for that database's own use, with permissions granting read and write to the owner and nothing to group or others (mode `0600`).
Each such file MUST carry those permissions from the moment it is created, before any content is written to it.
The runtime MUST refuse to use a key file or database file whose group or other permission bits are set, and MUST report an error naming the file and its mode.

## Database

The runtime MUST keep its database in the file `seedling.db` in its [data directory](actuation.md#data-directory).

A writer that updates a stored record that another writer also updates MUST change only the fields it owns.
It MUST leave every other field as it was, including fields added to the record after the writer was written.

The runtime MUST wait for a database write that is blocked by a concurrent writer, rather than failing it immediately.
It SHOULD wait at least five seconds before failing such a write.

## Database migrations

The runtime MUST carry every [database migration](#database-migration) it needs to create a new database, and to bring one last used by an earlier release up to date.
Before it uses its database, the runtime MUST apply each migration it carries that the database has not received, without any action by the operator.
It MUST apply them in the order they were created, including one created earlier than a migration the database has already received.

The runtime MUST apply all the outstanding migrations or none of them.
If one fails, the runtime MUST leave the database as it was, MUST NOT start, and MUST report an error naming the migration and the cause.

The database MUST record each migration it has received by name, with the time and the runtime version that applied it.
If the runtime cannot read that record, it MUST NOT start.

If the database has received a migration the runtime does not carry, a released build of the runtime MUST NOT start.
It MUST report an error naming the migration, the version that applied it and its own version.
A development build SHOULD log the same as a warning and start.

> [!NOTE]
> Going back to an earlier release works when no migration came between the two.
> When one did, the earlier release would misread the database, so it leaves the database for the later release to use.
>
> Development builds from many branches share one database, and a branch often lacks a migration that another has applied.

## Host prefix derivation

The runtime MUST derive the host prefix from the host's machine identifier, as the [platform](../platform/linux.md#host-facilities) provides it.
The prefix MUST be `fd5e:` followed by the first four bytes of the SHA-256 ([FIPS 180-4](https://csrc.nist.gov/pubs/fips/180-4/upd1/final)) digest of that identifier, as a /48:

| bytes | value |
| --- | --- |
| 0 to 1 | `fd 5e` |
| 2 to 5 | bytes 0 to 3 of the digest |

If the machine identifier cannot be read or is empty, the runtime MUST NOT start.

> [!NOTE]
> For a digest beginning `12 34 56 78`, the host prefix is `fd5e:1234:5678::/48`.
> The prefix is stable for as long as the machine identifier is, so addresses derived from it survive restarts.

## Pod networks

The runtime MUST connect each pod instance, and each shell session's container, to a pod network of its own.
A pod network MUST be IPv6 only, and the runtime MUST NOT allocate an IPv4 subnet on it.
Its prefix MUST be a /64 within the host prefix, disjoint from every address the runtime reserves for its own infrastructure.
Its gateway MUST be the first host address of its prefix (`<prefix>::1`).

The runtime MUST NOT give two concurrently running pod instances the same pod network prefix.
It MUST allocate each instance's prefix and record the allocation.

> [!NOTE]
> A prefix derived from an instance's identity guarantees uniqueness only to a probability, however wide the derivation, and a derivation from a part of the identity that distinct instances share guarantees nothing.
> Instances that carry no unique identifier of their own are where derived prefixes collide.

When the runtime replaces a pod network, it MUST create it again on the prefix recorded for it without waiting for its instance to be started again.
If an instance's pod network is missing while the instance's supervisor is bringing it back up, the runtime MUST create the network again.

> [!NOTE]
> The supervisor restarts an instance on its own, on the network the instance was started on.
> A restart onto a network that is gone fails every time, until the restarts are taken for a crash loop.

## Pod network cleanup

When it starts, the runtime MUST remove each workload container belonging to an app that is not registered, and the pod network that container used.
It MUST then keep a pod network only while a container belonging to a registered app, or to a live operator session, is using it, and remove the rest.
The runtime MUST judge whether a pod network is in use only after removing those containers.

The runtime MUST NOT take a container or network listing it could not read for an empty one.
If a listing cannot be read, the runtime MUST NOT remove any pod network on the strength of it.

The runtime MUST NOT remove the networks of its own infrastructure containers during this cleanup.

## Pod network sources

The runtime MUST drop every packet arriving from a pod network whose source address lies outside that network's prefix, before redirecting, translating or forwarding it.
The runtime MUST apply this rule ahead of translation by [NAT64](nat64.md#translator) as well, and to every IPv4 packet, as a pod network holds no IPv4 prefix.
The runtime MUST NOT drop an IPv6 packet under this rule for having a link-local or unspecified source address.
The runtime MUST keep this rule in force whenever a container on a pod network is running: before it first applies the rules it holds as absolute state, while an application of them is withheld, and across a restart of the runtime.

> [!NOTE]
> Every other rule that scopes traffic by its source prefix relies on this one: without it, a container that can send raw packets could take on another pod's address and be translated or forwarded as that pod.

## Mount endpoint addressing

The mount endpoint MUST be the address `<host prefix>:fffe::1`, the same for every pod on the host.
The runtime MUST resolve the hostname `localmount` to the mount endpoint in every pod that mounts a service or a [Postgres database](../language/postgres.md#mounting), and in the container of every shell session whose [job](../language/job.md) mounts one.

> [!NOTE]
> The mount endpoint is reached through translation, so no network interface needs to carry the address.

The runtime MUST translate traffic from a pod's network prefix to the mount endpoint, at the port of a service the pod mounts, to the destination below, whether the mounted service is the app's own or one an external service is mapped to:

| the traffic | destination |
| --- | --- |
| TCP, to an [HTTP service](../language/http-service.md#http-service) | the [proxy](proxy.md#http-service-serving), which serves that service |
| any other | the address and pod-side port of a backend of the mounted service |

The translation MUST NOT pass through the service's own address.
The runtime MUST scope each translation to the mounting pod's network prefix.
Several pods MAY mount services at the same port, each reaching its own mounted service.
Where translation is to a backend and the mounted service has several, the runtime MUST distribute new connections across them.
TCP traffic from a pod to an HTTP service it mounts MUST reach the proxy whether or not the service has a backend.

The runtime MUST translate traffic from a pod to the mount endpoint, at the port of a Postgres database it mounts, to the cluster the database is mapped to, scoped to the mounting pod's network prefix.
The runtime MUST NOT let a pod reach a cluster other than through such a translation.
In an iteration that cannot read the mappings, or cannot determine a mapped cluster's address, the runtime MUST NOT apply the translations, as for an app whose contribution it cannot compute when [applying absolute state](reconciliation.md#applying-absolute-state).

The runtime MUST translate traffic from a shell session's container to the services its job mounts as it does for a pod, scoped to the session's pod network.
The runtime MUST have those translations in place before the session's container starts, and MUST keep them until the session ends.

## Metadata endpoint addressing

The metadata endpoint MUST be the address `<host prefix>:fffe::2`, the same for every pod on the host.
The runtime MUST resolve the hostname `localmeta` to the metadata endpoint in every pod, and in the container of every shell session.
The runtime MUST make the metadata endpoint reachable from every pod network at TCP port 7895, and from nowhere else.
The runtime MUST have the metadata endpoint reachable from a pod network before the first container on it starts, and MUST keep it reachable while any container on it runs, including across a restart of the runtime.
These requirements do not extend to a host firewall that blocks pods from the endpoint, which the runtime reports through its [endpoint checks](#runtime-endpoint-checks).

While the runtime cannot serve the metadata endpoint, it MUST file a [`metadata_endpoint_failed`](faults.md#host-faults) fault, and MUST try again with successive attempts spaced by an increasing delay up to a fixed maximum, for as long as it cannot.

> [!NOTE]
> Unlike the mount endpoint, the metadata endpoint is the runtime's own, so it is one of the host's own addresses and [pod traffic to the host](#pod-traffic-to-the-host) excepts it.
> Workloads hold off starting while it cannot be served, as they do for the rules that keep pod networks apart, so no container finds it missing at start-up.
> A connection made while the runtime restarts is answered once the runtime is back, rather than refused.
> The port is one that neither an ingress nor other software on the host is likely to use, as software listening at it on every address of the host would keep the runtime from serving the endpoint.

## Service addresses

The runtime MUST NOT give two services on a host the same address.
A service's address MUST lie outside every pod network prefix.
A service's address MUST differ from every address the runtime reserves for its own infrastructure, including the mount endpoint and the metadata endpoint.

## Service translation

The runtime MUST translate traffic addressed to a service's address and port to the destination below:

| the traffic | destination |
| --- | --- |
| TCP, to an [HTTP service](../language/http-service.md#http-service) | the [proxy](proxy.md#http-service-serving), which serves that service |
| any other | the address and pod-side port of one of the service's backends |

The translation MUST apply to traffic arriving from the [proxy network](proxy.md#proxy-addresses) and to traffic originating on the host.
The runtime MUST NOT translate traffic addressed to a service's address that arrives from anywhere else.
Where translation is to a backend and the service has several, the runtime MUST distribute new connections across them.
TCP traffic from the host to an HTTP service MUST reach the proxy whether or not the service has a backend.
In an iteration in which an HTTP service is declared and the runtime does not know the [proxy's address](proxy.md#proxy-addresses), to which the host's traffic for that service is to be directed, the runtime MUST NOT apply the host's routes to the address of any service, as for an app whose contribution it cannot compute when [applying absolute state](reconciliation.md#applying-absolute-state).

> [!NOTE]
> A pod reaches a service through the mount endpoint, never through the service's address.

The runtime MUST apply the service translation, mount translation and [ingress redirection](#ingress-redirection) rules together, as one atomic replacement of the rules it last applied.
These rules are [absolute state](reconciliation.md#absolute-state).

The runtime MUST NOT apply rules that translate traffic to the proxy for an HTTP service until the proxy serves that service.
An iteration in which the proxy does not come to serve every HTTP service the rules name MUST withhold them, as for an app whose contribution it cannot compute when [applying absolute state](reconciliation.md#applying-absolute-state).
The runtime MUST leave out of the rules an HTTP service that it [cannot have the proxy serve](proxy.md#http-service-serving), and that service MUST NOT cause the rules to be withheld.

### What the proxy serves

The runtime MUST take a proxy it has started or replaced to serve the configuration it gave that proxy, and to serve nothing where it gave it none, whichever iteration it did so in.
It MUST take a proxy that was already running when the run began to serve the configuration [last recorded](proxy.md#proxy-upgrades) for it, and to serve nothing where no configuration has been recorded.
Where an iteration started a proxy and did not report what came of that, the runtime MUST take that proxy to have been given no configuration rather than to serve the configuration last recorded, and MUST go on doing so, across a restart of the runtime included, until it has applied a configuration to the proxy and recorded it.
Where such a proxy's recorded configuration cannot be read at all, the runtime MUST read it again on a later iteration rather than conclude anything from the failure, and MUST withhold both the proxy's configuration and the rules meanwhile.
Where it has read the configuration and cannot parse it, the runtime MUST NOT conclude what the proxy serves.

While it has not established what the proxy serves, the runtime MUST withhold the rules translating traffic to the proxy, MUST have the proxy serve no HTTP service, and MUST file a [`proxy_failed`](faults.md#host-faults) fault.
It MUST go on applying the rest of the proxy's configuration, which establishes what the proxy serves and restores the record.

> [!NOTE]
> Withdrawing the whole configuration to establish what the proxy serves would take every ingress on the host down for as long as anything else holds the configuration back.

The runtime MUST record each configuration the proxy takes before it applies rules translating traffic to that configuration's listeners.
It MUST withhold those rules while the record does not hold every listener the proxy serves, whether the recording failed in this iteration or in an earlier one.

> [!NOTE]
> The record is all a restarted runtime has to tell what the proxy it finds running serves.
> A listener the rules name that the record misses is neither kept nor held back, so an ingress claiming its port would be served there while the rules still send the service's traffic to it.

### Ports the data plane may direct to the proxy

Traffic reaches a listener port of the proxy by the rules in force translating a service's traffic to it, by the mount translations the runtime holds for live [shell sessions](#mount-endpoint-addressing) translating to it, and by [ingress redirection](#ingress-redirection) of that port.
The rules in force and the session translations the data plane holds outlive the run that applied them, whatever becomes of the proxy.

The runtime MUST keep the proxy serving an HTTP service at every port the data plane in force may direct to the proxy for that service, whatever else would have it stop serving the service there.
It MUST NOT have the proxy serve an HTTP service at a port the data plane in force may direct to the proxy for anything else.
The runtime MUST take the data plane in force to be the rules it last applied itself together with the session translations it last wrote.

In an iteration before it has applied rules of its own, the runtime MUST keep the proxy serving every listener of the configuration last recorded, MUST NOT conclude what else the rules in force direct to the proxy, and MUST therefore have the proxy serve an HTTP service only at a port at which the proxy already serves that service.
An HTTP service left unserved for that reason MUST NOT be reported [unserved](faults.md#ingress-and-service-faults), the rules the iteration applies being what establishes the reach.
Where the configuration last recorded cannot be read in such an iteration, and is not the configuration the runtime gave the proxy itself, the runtime MUST withhold both the proxy's configuration and the rules until a later iteration reads it, whatever it has established of [what the proxy serves](#what-the-proxy-serves).

Where it has read the configuration last recorded and cannot parse it, the runtime MUST NOT conclude which listeners the rules in force may send a service's traffic to.
Until it has applied rules of its own it MUST then leave out of the proxy's configuration every ingress, redirect and attachment claiming a port within the range it serves HTTP services at, and MUST file a [`proxy_failed`](faults.md#host-faults) fault.
It MUST file that fault whatever it has established of [what the proxy serves](#what-the-proxy-serves).

> [!NOTE]
> The rules in force send each service's traffic to a listener port, and only the record names those ports.
> A proxy the runtime gave nothing because the record did not parse serves nothing, which is established and says nothing about where the rules in force are still sending traffic, so the fault that reports the wait is its own.

> [!NOTE]
> Ingress redirection outlives the proxy's configuration in the kernel, and an ingress may claim a listener port: a port given to a service while a redirection of it stands would answer the network at the service's listener, as though the request had arrived from the host.

## Ingress redirection

The runtime MUST redirect traffic arriving from the network at an ingress port on any of the host's own addresses to the proxy, at the same port.
The ingress ports and their protocols are:

| source | port | protocols |
| --- | --- | --- |
| an app's [ingress](../language/ingress.md) | the port it declares | UDP for an ingress that terminates DTLS; TCP, and UDP as well, for one that terminates HTTPS; TCP otherwise |
| an app ingress's [HTTP redirect](../language/ingress.md#redirect-to-https) | the port the redirect names | TCP |
| a [site ingress attachment](site-resources.md#attachments) | the attachment's port | UDP for a `udp` attachment; otherwise TCP, and UDP as well for an `http` attachment on a site ingress that terminates TLS |

The runtime MUST redirect a port for a protocol only where the proxy serves a [claim](proxy.md#shared-ports) on that port and protocol.
The runtime MUST NOT redirect a port at which the proxy serves an [HTTP service's listener](proxy.md#http-service-serving).
While it has not established [what the proxy serves](#what-the-proxy-serves), the runtime MUST take the proxy to serve a claim on a port only where the proxy has taken a configuration serving that claim, or where the rules in force already redirect that port.
An iteration whose rules would redirect a port the proxy is then not taken to serve a claim on MUST withhold them, as for an app whose contribution it cannot compute when [applying absolute state](reconciliation.md#applying-absolute-state).

> [!NOTE]
> Once what the proxy serves is established, the rule above against redirecting a port the proxy serves a listener at is what keeps traffic from reaching another app's service, and a port the proxy has no claim on is one it answers with nothing.
> Withholding the whole rule set for such a port would hold every app's service translations and mount translations on the host, and a proxy that went on refusing its configuration would hold them indefinitely.
An ingress, redirect or site ingress attachment that is left out of the proxy configuration, whether for a [conflict](../language/ingress.md#claims-across-apps), because the ingress is [stopped](../language/ingress.md#stopped-ingresses) or because the attachment's target cannot be resolved, MUST NOT cause its port to be redirected.

The runtime MUST redirect IPv6 traffic to the proxy's IPv6 address.
The runtime MUST redirect IPv4 traffic to the proxy's IPv4 address.
The runtime MUST NOT redirect the ports of an app that is uninstalling.
The runtime MUST NOT redirect traffic addressed to the [metadata endpoint](#metadata-endpoint-addressing), at any port and wherever it comes from.

## Host-originated traffic

The runtime MUST redirect traffic originating on the host and addressed to an ingress port on any of the host's own addresses to the proxy, as it [redirects](#ingress-redirection) traffic arriving from the network.
The redirection MUST cover the same ports and protocols as the redirection of traffic from the network.
It MUST apply only to traffic addressed to a local address other than the [metadata endpoint](#metadata-endpoint-addressing).

The host's loopback addresses `::1` and `127.0.0.1` count as its own addresses here.
The runtime MUST NOT redirect traffic addressed to any other address within `127.0.0.0/8`.

A connection or datagram exchange that a host process opens to an ingress port, and that the runtime redirects, MUST receive the proxy's replies, whichever of the host's addresses it is addressed to, the loopback addresses included.
While the runtime cannot have the proxy's replies reach the loopback addresses, it MUST file a [`packet_filter_failed`](faults.md#host-faults) fault.

> [!NOTE]
> Names under `.localhost` resolve only to `::1` and `127.0.0.1`, so an app served under one is reached from its own host at those addresses alone.
> Host services listen at other addresses in `127.0.0.0/8`, such as a system resolver at `127.0.0.53`, and an ingress at the same port would take their traffic.

The runtime MUST drop every packet arriving from the [proxy network](proxy.md#proxy-addresses) whose source or destination address is a loopback address.
The runtime MUST keep this rule in force for as long as it has the proxy's replies reach the loopback addresses, including across a restart of the runtime.

> [!NOTE]
> A service that listens on a loopback address expects only the host's own processes to reach it.

## Forwarding policy

The runtime MUST drop forwarded packets addressed to the host prefix, except:

- packets of a connection already accepted, or related to one;
- packets of a connection whose destination the runtime rewrote, by ingress redirection, mount translation or service translation;
- packets arriving from the proxy network;
- TCP and UDP packets from within the host prefix, addressed to the [resolver address](resolver.md#resolver-addresses) at port 53.

The runtime MUST NOT translate the source address of a packet arriving from the proxy network and forwarded to a pod network.
The runtime MUST NOT translate the source address of a packet arriving from a pod network that mount translation sends to the proxy.

> [!NOTE]
> The proxy tells the pods that mount a service apart by their source addresses, to [attribute their requests](proxy.md#forwarding-fields).
> A pod tells the proxy's connections apart from others by their source address, as [`PROXY_SOURCE_SUBNETS`](../language/constants.md#host-constants) gives it.

The runtime MUST NOT forward a packet from one pod network to another unless it belongs to a connection whose destination [mount translation](#mount-endpoint-addressing) rewrote, or is related to one.
The runtime MUST keep this policy in force whenever a container on a pod network is running: before it first applies the rules it holds as absolute state, while an application of them is withheld, and across a restart of the runtime.

Other than under the [pod network source](#pod-network-sources) rule, and for destinations [NAT64](nat64.md#translator) does not translate, the runtime MUST NOT drop or otherwise filter forwarded traffic addressed outside the host prefix.
Other than under that rule, the runtime MUST NOT drop or otherwise filter forwarded packets this policy excepts from being dropped, whichever of its networks they pass between.

> [!NOTE]
> A pod still reaches another app's ingress through the proxy, by the host's own addresses, as any client on the network does.

## Pod traffic to the host

The runtime MUST drop packets arriving from a pod network and addressed to any of the host's own addresses, except:

- packets of a connection already accepted, or related to one;
- packets of a connection whose destination [mount translation](#mount-endpoint-addressing) rewrote;
- packets addressed to the [metadata endpoint](#metadata-endpoint-addressing) at TCP port 7895;
- neighbour discovery messages.

The runtime MUST count as the host's own addresses every address the host holds when the packet arrives, on any interface, including the multicast addresses it listens on.

The runtime MUST treat traffic from a pod network that [NAT64](nat64.md#translator) translates to one of the host's own IPv4 addresses, or to an address within the [proxy](proxy.md#proxy-addresses), [resolver](resolver.md#resolver-addresses) or [translator](nat64.md#translator-addresses) network, as addressed to the host.
The runtime MUST redirect such traffic at an ingress port to the proxy, as it [redirects](#ingress-redirection) traffic arriving from the network.
It MUST drop the rest of it, except packets of a connection whose destination mount translation rewrote, and packets of a connection already accepted or related to one.

The runtime MUST keep this rule in force whenever a container on a pod network is running: before it first applies the rules it holds as absolute state, while an application of them is withheld, and across a restart of the runtime.

> [!NOTE]
> Replies to the host's own connections into a pod, such as its probes and port-forward relays, are packets of an accepted connection.
> Traffic from a pod to an ingress port on one of the host's addresses is redirected to the proxy before it would reach the host, so it is forwarded rather than delivered here.
> A mount is a grant, so a pod mounting a [site service](site-resources.md#site-service) whose endpoint is one of the host's own addresses reaches the host at that endpoint.

## Runtime endpoints

The runtime MUST listen at these addresses:

| endpoint | connected to by | address | port |
| --- | --- | --- | --- |
| certificate endpoint, for [certificate lookups](tls/certificates.md#serving) | the proxy | the IPv6 host side of the [proxy network](proxy.md#proxy-addresses) | TCP 7892 |
| DNS relay, to the [system resolver](resolver.md#upstreams) | the resolver | the IPv6 host side of the [resolver network](resolver.md#resolver-addresses), while the resolver forwards to the system resolver | TCP and UDP 53 |
| metadata endpoint | pods | as [metadata endpoint addressing](#metadata-endpoint-addressing) sets | TCP 7895 |

> [!NOTE]
> These connections end at the host, so a host firewall that denies incoming traffic drops them unless it has rules for them, whatever the runtime's own packet rules accept.
> The [Debian package](../platform/debian.md#host-firewall) keeps such rules where the host's firewall is ufw.

### Access to runtime endpoints

The runtime MUST drop every packet addressed to the certificate endpoint at its port, unless it arrives from the proxy network or originates on the host.
The runtime MUST drop every packet addressed to the DNS relay at its port, unless it arrives from the resolver network or originates on the host.
The runtime MUST keep these rules in force whenever it is listening at either endpoint.
[Metadata endpoint addressing](#metadata-endpoint-addressing) sets who can reach the metadata endpoint.

> [!NOTE]
> A host accepts traffic for any of its addresses on any interface, so without these rules a machine that routes the host prefix to the host could reach the private keys' endpoint or the host's own DNS.
> They hold on a host with no firewall of its own.

## Runtime endpoint checks

The runtime MUST check that containers can reach each runtime endpoint, at least once a minute while the endpoint is in use:

| endpoint | in use while |
| --- | --- |
| certificate endpoint | the proxy is running |
| DNS relay | the resolver is running and forwards to the system resolver |
| metadata endpoint | a workload container is running and the runtime is serving the endpoint |

A check MUST connect from the network of a container that uses the endpoint, so that it meets the same packet rules as the container's own connections.
The check of the metadata endpoint MAY connect from the pod network of any one running pod.
The check of the DNS relay MUST cover both TCP and UDP, and fails when either does.
The check of the metadata endpoint MUST NOT send a request over the connection it makes.

A check fails when the endpoint refuses the connection or gives no answer within a bounded time.
While the proxy is running and sends traffic to a pod over TCP, the runtime MUST check as often that the proxy can reach pods, by connecting to one from the network of the proxy without sending a request over the connection.
Such a check fails when the pod gives the proxy no answer, or refuses the connection, and accepts one from the host itself.
A check that finds no pod accepting connections from either cannot be carried out.

A check of the DNS relay MUST NOT fail because the system resolver, or a server beyond it, does not answer.
A check that cannot be carried out MUST count as neither a success nor a failure.

A check MUST NOT delay the rest of a [reconciliation](reconciliation.md#reconciliation-loop) iteration.

When three consecutive checks of an endpoint, or of the proxy's way to pods, have failed, the runtime MUST file a [`runtime_endpoint_unreachable`](faults.md#host-faults) fault.
The runtime MUST NOT hold back or stop a workload because a check fails.

> [!NOTE]
> A connection to the metadata endpoint is attributed to the pod whose network it arrives on, so a request made by a check would be taken for the app's.
> The proxy's connections to pods are forwarded by the host, so a host firewall that denies forwarded traffic drops them, while the host's own connections to pods are not forwarded.
> A pod that answers the host and not the proxy is therefore cut off from the proxy, where one that answers neither may only be down.
> A check of a runtime endpoint from the host itself proves nothing, as the host's own traffic to its addresses does not pass the rules that apply to a container's network.
> The proxy asks the certificate endpoint about each hostname it does not hold a certificate for, whichever way that certificate is obtained, so while the endpoint is unreachable an app answers over HTTPS only if the proxy already holds its certificate.
> Other apps keep working, so the fault reports the block without stopping anything.
