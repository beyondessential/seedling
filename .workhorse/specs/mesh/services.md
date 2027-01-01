---
id: MSVC
---

# Mesh services

Applies to the services that [mesh nodes](overview.md#node) offer each other, the traffic to them, and who can use them.

## Borrowed terms

| term | meaning |
| --- | --- |
| QUIC datagram | an unreliable message within a QUIC connection, as defined in [RFC 9221](https://www.rfc-editor.org/rfc/rfc9221) |
| echo request | the ICMPv6 message by which one address tests whether it can reach another, as defined in [RFC 4443](https://www.rfc-editor.org/rfc/rfc4443) |

## Terminology

### Exposed service

A service a node offers to its peers.

### Link

A [site service](../runtime/site-resources.md#site-service) endpoint whose traffic goes to a peer's exposed service.

### Built-in service

A service Seedling exposes and uses itself, with no operator setting it up.

### Diagnostic journal

The record a host keeps of its own diagnostic observations, for Canopy.

## Exposed services

An exposed service has these members:

| member | meaning |
| --- | --- |
| name | what the exposing node calls the service, under the [name rules](../language/overview.md#names) and different from that of every other service it exposes |
| port | the port at which peers connect to it, which no other service the node exposes has with the same protocol |
| protocol | `tcp` or `udp` |
| tags | at most 16 words describing the service, each under the name rules, by which peers can [search](#discovery) for it |
| target | on a host, the [site service](../runtime/site-resources.md#site-service) or [exported](../language/service.md#export) app service that receives its traffic, and the port of it that does |
| access | which nodes can use it: every node, every host node, or the nodes listed; a list, which starts out empty, unless the operator chooses otherwise |
| compression | for `tcp`, whether its traffic is [compressed](#compression): on, unless the operator chooses otherwise |

A host MUST expose only the services an operator has chosen to, and its [built-in services](#built-in-services).
The runtime MUST refuse to expose a service whose name or port another has, those of built-in services included.
An `http` endpoint of a target site service counts as `tcp`.
The target of an exposed service is missing while:

- it does not exist;
- it is an app service that is not exported, or whose app has no pod that [binds](../language/pod.md#port-bindings) the target port;
- it is a site service with no endpoint at the target port and the service's protocol.

The runtime MUST refuse to expose a service whose target is missing.
The runtime MUST reject the deletion of a site service while it is the target of an exposed service.
The runtime MUST refuse to expose a site service that has a [link](#links) among its endpoints, and MUST refuse to add a link to a site service that is exposed.
A change to a service's target MUST apply to the connections opened after it.
A name and tags are what the exposing node says of itself, and a node MUST NOT take them as proof of what a service is.

> [!NOTE]
> A node that passed on a peer's service would hide from that peer who was using it, and so get around its access.

The runtime MUST keep an exposed service whose target goes missing, and MUST refuse connections to it meanwhile.
It MUST then hold a [`mesh_service_target_missing`](../runtime/faults.md#mesh-faults) fault.

> [!NOTE]
> An app that is stopped still has the pods it declares, so its service is out of reach and not missing.

### Access

The exposing node MUST know which node opened each connection, whichever relays it passed through.
The exposing node MUST refuse a connection from a node that the service's access leaves out, and one that [node types](overview.md#node-types) does not allow.
A device node MUST NOT use a service of another device node, whatever its access says.
Access given to a node MUST be recorded by its whole [node ID](identity.md#node-id).

When a node loses its access to a service, or the service stops being exposed, the exposing node MUST close the connections that are no longer allowed, without waiting for them to finish.
An exposing node MUST likewise close every connection from a node that it stops trusting.

> [!NOTE]
> A connection can stay open for weeks, so one left to finish could outlast the decision to end it.

## Links

An operator [adds a peer's service as an endpoint](../runtime/site-resources.md#mesh-endpoints) of a site service, and [maps](../runtime/site-resources.md#external-mappings) an app's external service to that site service.
An app MUST reach the mesh only through such a mapping.
The runtime MUST refuse to add a peer's [built-in service](#built-in-services) as an endpoint.
The runtime MUST NOT open a connection to a peer's service other than for a link or a [built-in service](#built-in-services).

> [!NOTE]
> An app that uses a service on another host is therefore written as if the service were anywhere else.
> A container cannot reach a mesh address by knowing it, as [mesh addresses](../runtime/infrastructure.md#mesh-addresses) sets out.
>
> A peer lets this host use its built-in services because the host is a server of the mesh, and cannot tell an app's connection from the runtime's own.
> A link to one would let an app read other hosts' journals, or call Canopy, as if it were the host.

When a peer refuses a link's connection because it exposes no such service to the host, the runtime MUST hold a [`site_service_endpoint_refused`](../runtime/faults.md#ingress-and-service-faults) fault for the site service.
While it holds the fault, the runtime MUST ask the peer which services it [offers](#discovery) at least every 5 minutes while it can reach it, and MUST take the link to be refused no longer once the peer offers the service or accepts a connection to it.
This MUST hold whatever the query asks for, and whether or not the peer narrowed its answer to it.

> [!NOTE]
> The peer does not say whether it has no such service or keeps it from this host, since it answers only for services the host can use.

## Traffic

A node MUST carry TCP and UDP traffic to an exposed service, in the forms that [Mesh wire formats](wire.md#service-traffic) sets out.
An app service MUST see the [mesh address](addresses.md#mesh-addresses) of the node that opened the connection as its source address.
A service outside the host, reached through a site service, sees the host's own address instead.

> [!NOTE]
> A machine outside the host could not send a reply to a mesh address.

A node MUST complete a TCP connection to its client only once the target has accepted it on the exposing node, and MUST refuse it to the client where the target refuses it or cannot be reached.

> [!NOTE]
> A client finds that a server is down at once, as it would without the mesh, and not after a connection that opens and goes nowhere.

An exposing node MUST take a target that has not answered after 10 seconds to be out of reach.
A client's node MUST refuse to its client a TCP connection that has not been completed after 20 seconds, whatever the reason.
A node MUST carry the end of each direction of a TCP connection to the other end by itself, and MUST reset the connection to its client or target when it is reset at the other end or the mesh connection carrying it is lost.

The UDP packets between one address and port of a client and one exposed service are one connection.
It opens with the first packet from the client, and closes once no packet has passed either way for 2 minutes.

A node MUST carry each UDP packet as a QUIC datagram where it fits in one, and MUST deliver a larger one by other means.
A node MUST answer an echo request a peer sends to its mesh address, and MAY carry other ICMP messages.

### Compression

The two nodes at the ends of a TCP connection to an exposed service MUST compress its traffic, in both directions, where the service's compression is on and they have a compression format in common.
They MUST agree the format as the connection opens, and MUST carry the traffic uncompressed where they have none in common.
A node MUST compress each connection by itself, using nothing from any other connection.
A node MUST NOT hold traffic back to compress it better.
A node MUST stop compressing a connection whose traffic is not getting smaller, and MAY try again later in the same connection.
A change to a service's compression MUST apply to the connections opened after it.

> [!NOTE]
> A connection to an exposed service does not pass through the [proxy](../runtime/proxy.md#compression) of either host, so nothing else compresses what an app sends over it.
> Traffic that the app has already encrypted or compressed does not get smaller, and giving up on it is what makes compression cheap to leave on.
> The size of compressed traffic says something of what is in it, and someone who can place their own text beside a secret can learn the secret from sizes alone.
> Compressing connections apart limits this to people who share one, and an operator can turn compression off for a service where that is still too much.

## Discovery

A node MAY ask one peer which services it offers, and MAY search its mesh for the services that its peers offer.
A node MUST answer only with services that the asking node can use.
Nodes MUST NOT pass on what services other nodes offer.

### Searches

A search MAY give a name, a protocol and any number of tags, and finds each service that has all of those given.
A name or tag matches only one that is the same.

A search by a host node MUST ask every host node it trusts, other than its own host's [identities](identity.md#several-identities).
It MUST ask the device nodes it trusts only where whoever makes the search has it include them.
A search by a device node MUST ask the host nodes on its [list](trust.md#hosts-a-device-trusts), and no device node.
A node MUST ask [host nodes](overview.md#host-node-and-device-node) before it asks device nodes.
It MUST ask the device nodes only once every host node has answered or counts as one that [could not be asked](#nodes-that-could-not-be-asked).
Whoever makes a search MAY end it at any point, and the node MUST ask nothing more for it then.
A node MUST ask all the host nodes of a search at the same time, and likewise all the device nodes.

> [!NOTE]
> Hosts keep paths open to one another, so asking them wakes nothing, while asking a device means opening a connection to it.
> A search that finds what it wants among the hosts can end there, and wakes no phone.
> Whether a node is a signer does not decide the order, because a signer can be a phone and a member can be a server.
> A device cannot use another device's services, so it has nothing to ask one.
> An app's connection never waits on discovery, since a link names its node.

### Nodes that could not be asked

A node that a search was to ask could not be asked where it has not given a usable answer within 10 seconds of the search beginning to ask it, the time taken to reach it included.
A host MUST also take a host node as one it cannot ask, without waiting, while it has no path to that node and is already [trying to reach it](connections.md#open-connections), however long it leaves between attempts.
A search that includes device nodes MUST take each [dormant](trust.md#dormant-node) one as a node it cannot ask, without trying to reach it.

What a search reports MUST name each node that could not be asked, or count those it [has no room to name](../interface/mesh.md#long-lists), and MUST NOT present one as having no such service.
It MUST say whether the search included device nodes.
A node MUST give each peer's answer to whoever makes the search as it arrives, without waiting for the others.

> [!NOTE]
> One server that is switched off would otherwise hold up every search for as long as a node is given to answer.
> Asking is nearly all waiting, so a search of thousands of devices takes no longer than one of a few.
> Nobody has heard from a dormant device for 30 days, and it stays trusted for a year, so trying them would mostly be trying phones that were lost or replaced.

## Built-in services

Seedling's built-in services are:

| service | what it is for |
| --- | --- |
| [journal copies](#journal-copies) | hosts keeping copies of one another's diagnostic journals |
| [Canopy calls](../runtime/canopy.md#canopy-through-the-mesh) | a host with no route to Canopy of its own reaching it through its peers |

While its host is in a mesh, the runtime MUST expose journal copies, and MUST use the built-in services of its peers without an operator linking them.
Canopy MUST expose Canopy calls on each [Canopy node](joining.md#canopy-nodes).
A node that tells a host node which services it [offers](#discovery) MUST include its built-in services.
A host node MUST refuse a built-in service to every device node.
Built-in services MUST be recorded in the [connection log](#connection-log) as every other service is.
An operator MAY turn each one off on their own host, which stops the host both exposing it and using its peers'.

The names of built-in services begin with `seedling-`, which is a [reserved name](../runtime/identity.md#reserved-names).
The port of a built-in service MUST be from 65,536 to 4,294,967,295, and that of any other service MUST NOT be above 65,535.
A node MUST take a peer's service at a port above 65,535 to be built in, whether or not it knows the service.

> [!NOTE]
> A built-in service that comes with a later version then never needs a port that an operator has already used.
> A host that does not know the service still has no way to let an app link to it, since no app can name such a port.

### Journal copies

Hosts in a mesh MUST copy one another's diagnostic journals, and a host that can reach Canopy MUST upload the entries it holds that Canopy does not, whichever host they are from.
A journal entry MUST be signed by the host it is from, and a host MUST NOT accept one whose signature does not match.
A diagnostic journal MUST NOT hold patient data.
Hosts MUST [compress](#compression) journal copies, and compression MUST NOT be a setting of this service.

A host MUST discard entries that Canopy has confirmed it holds.
A host MUST hold its peers' entries within a fixed amount of storage, divided evenly between the hosts they are from, and MUST discard the oldest of a host's entries when that host's share is full.
When it runs short of storage, a host MUST discard its peers' entries before its own.

> [!NOTE]
> A host with no word from Canopy cannot know what Canopy already holds, so the limit is what stops its copies from growing.
> The records of a host that never comes back still reach Canopy, through any peer that had copied them.

## Connection log

Each host MUST record every connection to a service it exposes and every connection it opens to a peer's:

| recorded | meaning |
| --- | --- |
| direction | whether the host exposes the service or opened the connection to a peer's |
| node | the node ID of the other node, and its [description](addresses.md#descriptions) as it was when the connection opened |
| service | the service's name, port and protocol |
| time | when the connection opened, and when it closed |
| volume | the bytes carried each way, counted before [compression](#compression) |

The connection log MUST NOT hold anything of a connection's contents.
It MUST also record each connection the host refused, each that a peer refused, and each given up on before it opened, with the reason.
Refusals of one node, service and reason within one minute MAY share an entry that says how many there were.
An operator MUST be able to read and export it.

> [!NOTE]
> Partners' firewalls cannot see into mesh connections, and this log is what their security teams are given instead.
> Counting refusals together, and discarding them before connections that opened, keeps a peer that tries again and again from pushing everything else out of the log.

A host MUST record a connection as it opens, and MUST add when it closed and its volume once it has.
Where the mesh process stopped before a connection closed, the host MUST record the connection as lost, and MUST NOT give a time at which it closed.

An entry ends when its connection closes, when the host records its connection as lost, or, for refusals, once no more can be counted in it.
An entry that has ended MUST NOT change.

The runtime MUST [back up](../runtime/backups.md#connection-log-files) the connection log.
A host MUST keep each entry for 90 days after it ended, or for 7 days where a successful backup holds it, and MUST then discard it.
Where the log would take more than 1 GiB of storage, the host MUST discard entries that have ended before then, first those that a successful backup holds, then those of connections that never opened, and then the others, the oldest of each first.
The host MUST log each time it discards entries that no successful backup holds.
An entry MUST NOT be discarded because the host left the mesh, stopped exposing the service or stopped trusting the node.

> [!NOTE]
> A host whose backups run holds about a week of the log, and an export of older entries is pulled from the backups.

A host MUST go on carrying traffic while it cannot write the log.
Once it can write it again, the host MUST record each connection then open that the log does not have, and MUST complete the entry of each connection that closed meanwhile.
The runtime MUST hold a [`mesh_connection_log_failed`](../runtime/faults.md#mesh-faults) fault for as long as the host cannot read or write it.
