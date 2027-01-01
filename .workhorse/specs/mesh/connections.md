---
id: MCON
---

# Mesh connections

Applies to the connections between [mesh nodes](overview.md#node): the port they use, how they are secured and hidden, and how nodes find each other.

## Borrowed terms

| term | meaning |
| --- | --- |
| QUIC | the transport protocol defined in [RFC 9000](https://www.rfc-editor.org/rfc/rfc9000) |
| QUIC version | the 32-bit field by which a QUIC packet names the version of the protocol it uses, as defined in [RFC 9000 §15](https://www.rfc-editor.org/rfc/rfc9000#section-15) |
| initial packets | the first packets of a QUIC handshake, protected under keys derived from the packet itself, as defined in [RFC 9001 §5.2](https://www.rfc-editor.org/rfc/rfc9001#section-5.2) |
| X25519MLKEM768 | the TLS key exchange group combining X25519 with the post-quantum ML-KEM-768, as defined in [RFC 10024](https://www.rfc-editor.org/rfc/rfc10024) |

## Terminology

### Mesh port

The port on which a node accepts mesh connections.

### Stealth secret

A key shared by every node of a mesh, without which a node gives no sign of being there.

### Beacon

A message a node sends on its local network to find peers there.

## Port reservation

Nodes MUST accept mesh connections at UDP port 6374.
The runtime MUST reserve port 6374 on both UDP and TCP, so that no ingress is served on either, as [shared ports](../runtime/proxy.md#shared-ports) sets out.

> [!NOTE]
> On a telephone keypad, 6374 spells MESH.
> The TCP port is held for carrying the mesh at a site where UDP cannot be used, and nothing listens on it.

## Transport security

Mesh connections MUST run over QUIC, secured by TLS 1.3 with the [mesh keys](identity.md#mesh-keys) of both ends.
Both ends MUST use X25519MLKEM768 for key exchange, and MUST refuse a connection that does not offer it.

> [!NOTE]
> Operator connections [fall back](../interface/transport.md#key-exchange) to X25519 for older clients.
> Every mesh node supports the post-quantum exchange, so there is nothing to fall back for.

## Hiding

A node MUST NOT answer a packet that does not belong to a connection already open, unless it is protected under a stealth secret the node accepts.
This includes a packet naming a QUIC version the node does not know, one naming a version it does, and one that is malformed.
A node MUST protect the packets that open a connection under keys that depend on the stealth secret as well as on the packet, as [Mesh wire formats](wire.md#first-packets) sets out.
A node MUST NOT send, outside encryption, anything by which someone without a stealth secret it accepts can identify the mesh or the node.
What a node sends outside encryption MUST NOT let someone holding a stealth secret learn a [node ID](identity.md#node-id) they do not already hold.

> [!NOTE]
> Someone scanning the network finds nothing listening, and someone recording it can tell that the traffic is QUIC but cannot read the packets that open a connection, nor tell which mesh or node they are for unless they hold the [stealth secret](#stealth-secrets).
> Disguising the traffic beyond that would hide only that it is QUIC, while the addresses, the port and the timing already show that two hosts are talking.
> Partners are told about the mesh openly: hiding is for strangers.

### Stealth secrets

A node MUST accept these stealth secrets, and no others:

| secret | accepted |
| --- | --- |
| the mesh's own | always |
| one the node's mesh used before a [rotation](#rotation), or before it [joined another](joining.md#stealth-secrets-of-two-meshes) | until every node that is not [dormant](trust.md#dormant-node) has a later one, or a host signer ends it |
| one an [invite](joining.md#invites) carries | by the signer the invite names, until it is used, cancelled or expires |

A stealth secret MUST NOT be taken as proof that a node is trusted, nor be used to protect traffic.
A node MUST keep a stealth secret as securely as it keeps its [identity key](identity.md#identity-keys).
A node that has lost its mesh's stealth secret, or holds only one that is no longer accepted, is given the current one when it redeems an [invite](joining.md#invites), and stays the node it was.

> [!NOTE]
> Every device in a mesh holds the secret, so it can be expected to leak in time.
> Someone holding it can tell the mesh's traffic from other traffic, and can learn a node's node ID and its public [identity key](identity.md#identity-keys) by connecting to it, since a node presents these before its caller has proven anything.
> Those last for the node's life, so whoever holds the secret can find and recognise every node they can reach, and the mesh is hidden from them no longer.
> They can neither read traffic, nor have any node trust them, nor read what is in a recording of a handshake.
> A node a connection is opened to is named in the packets that open it, so from a recording they can test a node ID they already hold and see that a connection was opened to that node, which is less than they learn by connecting to it themselves.
> [Rotation](#rotation) is what takes this back.

### Rotation

A mesh's stealth secret MUST stay the same until an operator of a host signer rotates it.
That node MUST sign a statement of the new secret, with a number one higher than the current secret's, and nodes MUST pass it on to the peers they trust, over encrypted connections only.
The current secret is the one with the highest number, and of two with the same number, the one that sorts first byte by byte.
A secret is later than another where it would be the current one of the two.
A node MUST take a new secret only from a statement by a host signer that it trusts, and MUST go on holding it should it later stop trusting that signer.

A node MUST connect under the current secret, and MUST also try each former secret it accepts where a peer does not answer.
A node MUST tell its peers which is the latest secret it holds, by its number and its [secret ID](wire.md#secret-id), and nodes MUST pass this on with its [addresses](#finding-peers).
A signer MUST stop accepting a former secret, without an operator asking, once every node it trusts, and every [unread node](trust.md#unread-node), other than those that are [dormant](trust.md#dormant-node), is known to hold a later one.
The signer MUST then tell the members it connects to, and they MUST stop accepting it too.
The runtime MUST show the operator which nodes are not known to hold the current secret, or how many more there are where it [has no room to list them all](../interface/mesh.md#long-lists).

An operator of a host signer MAY end the former secrets before then.
Before they do, the runtime MUST show them those nodes in the same way, and say that one which has not received it by then can return only with a new invite.
That host signer MUST sign a statement naming the secrets it ends, and nodes MUST pass it on as they do [membership statements](trust.md#passing-on-statements).
A node MUST stop accepting each secret named as soon as it holds a later one.

> [!NOTE]
> Rotation is for a secret that has leaked.
> It does not remove a node, which is what a [removal](trust.md#removing-a-node) does, and on a schedule it would only add to the secrets that nodes have to accept.
> A connection that is already open no longer depends on the secret, so a rotation interrupts nothing.
> A phone that is switched off keeps a former secret in use for at most 30 days, unless someone removes it sooner.
> A server cut off for longer than that while the secret was rotated needs a new invite to return, which [Canopy](joining.md#bringing-hosts-together) gives it where it is enrolled and an operator otherwise, and that is one reason to rotate only a secret that has leaked.

## Finding peers

A node MUST remember the last 8 addresses at which it has reached each peer it keeps a record of.
A node MUST announce its own addresses to its peers, in a statement signed by its identity key, and nodes MUST pass on those of the nodes they trust, and of [unread nodes](trust.md#unread-node), as they do [membership statements](trust.md#passing-on-statements).
Each announcement MUST carry a number higher than the node's last, and MUST replace every earlier one.
A node MUST make a new announcement when what it announces changes, and whenever it is connected to a peer and its last is more than 7 days old.
An operator MAY give a host further addresses for a peer.
Wherever an operator gives an address, whether for a peer or for their own host to announce, they MAY give a DNS name instead.
A node MUST look a DNS name up afresh each time it tries the peer, and MUST treat what it finds as any other address.
It MUST NOT try more than 8 of the addresses that any one name leads to, wherever it has the name from, and MUST NOT count towards the 8 those that it [could not itself announce](wire.md#announcements).

> [!NOTE]
> A central server whose public address changes would otherwise be lost to every facility that knew only the old one, since none could reach it to be told the new.
> The names are given ahead of time and announced, so nothing has to be done at each facility when the address changes.
> Whoever answers for a name in DNS chooses how many addresses it leads to, so the limit holds for every name.
> The weekly announcement is how nodes that never connect to one another know that each is [still there](trust.md#nodes-not-heard-from).

To reach a peer, a node MUST try, at the same time, every address it holds for that peer from any of these, together with any [beacon](#beacons) answered on its local network.
An address is only a hint: a node MUST NOT take having reached an address as evidence of which node is there.
A node that is trying to reach host nodes and is connected to none MUST also try the addresses and DNS names it holds for host nodes, those that have been removed and those that have departed included, with [no given node in mind](wire.md#first-packets), and MUST then judge the node that answers as it would any other.

Whichever addresses it is trying, whether to open a connection or to [add a path](wire.md#connections-over-several-paths) to one, a host MUST leave out each one that its routes, as they stand when it tries, would have it send to by an [excluded interface](process.md#excluded-interfaces), whether it holds the address itself or found it from a DNS name.
It MUST NOT leave out an address that an operator gave it for a peer, or that it found from a DNS name an operator gave it for one.
A host MUST try an address whose route it cannot determine.

> [!NOTE]
> A server that replaces another is a new node, and often has the old one's address or name.
> A phone that was away while that happened finds it this way, and trusts it through the admission it presents.
>
> A tailnet can carry traffic for a whole site's network, so a peer's ordinary local address can lead over the tailnet as well as its tailnet one does.
> Only the route tells.
>
> Leaving out an address for want of its route could cut a host off from its whole mesh over one failed query.

Finding peers MUST go on working without DNS and without DHCP, over link-local addresses where a node has no others.

### Learned addresses

A host behind address translation does not know the address that others reach it at, and learns it from those who see it.

A host MUST tell each trusted host node it has a direct connection with the address it sees that node at.

A host MUST announce each address it learns in these ways that is not already its own, with the [mesh port](#mesh-port), and MUST mark it in the announcement as learned.
It MUST stop announcing a learned address once 24 hours have passed in which no node it was connected to saw it there.
It MUST NOT learn an address from a peer over a connection that runs over an [excluded interface](process.md#excluded-interfaces), going by its routes as they stand when the peer tells it the address.
It MUST NOT learn one over a connection whose route it cannot determine.
It MUST hold at most 8 learned addresses, and MUST discard first those it was told of longest ago.

> [!NOTE]
> A learned address is of use only where the site forwards the mesh port to the host, as it might for a central server, and is otherwise one more hint that leads nowhere.
> The port a peer sees is not announced, because address translation can give each connection a different one.
> A [Canopy node](joining.md#canopy-nodes) tells a host its public address as any other peer does.
> Where the route is unknown, not learning an address costs one hint, while not trying one could cost the connection.
> A host that has no peers yet cannot learn its address, so its operator adds it to the first [ticket](joining.md#invites).

### Beacons

A node MUST listen for beacons on its local networks, and MUST answer one from its own mesh.
The networks of a host's [excluded interfaces](process.md#excluded-interfaces) are not among its local networks.
A node MUST send beacons when it starts, when its network changes, and while it cannot reach directly a peer it expects to reach, and MUST NOT send them otherwise.
The peers a node expects to reach are the trusted host nodes that are not [dormant](trust.md#dormant-node) and that it last reached at an address on one of its local networks, or every trusted host node while it is connected to none of them.
A device node MUST expect to reach a peer only while it is trying to [open a connection](#open-connections).
A node in a [mesh of one](joining.md#mesh-of-one) MUST NOT send beacons or answer them.
A beacon and its answer MUST be encrypted and authenticated under a key [derived from the stealth secret](wire.md#keys-derived-from-a-stealth-secret).
A beacon and its answer MUST carry nothing that identifies the node or the mesh, which the nodes tell each other over the connection that follows.

> [!NOTE]
> A broadcast at regular intervals would show that a mesh is there whatever it contained.
> A beacon can only find a node on the same local network, so a device, or a host elsewhere that is switched off, is no reason to send one.
> A beacon travels under the stealth secret alone rather than inside a connection, so whoever holds that secret reads whatever is in it by listening, and a node it named could not know they had.
> A node that follows an answer to its own beacon has not chosen whom it is calling, so it shows who it is to whoever answered.
> That gives away no more than [stealth secrets](#stealth-secrets) already concedes, since whoever holds the secret could learn as much by connecting to the node themselves.

## Open connections

A connection is in use while it carries an app's connection to a [service](services.md), while a [service query](wire.md#service-queries) on it has not been answered, while a [path](relaying.md#path) through relays that is in use or held as a backup goes over it, whether between two other nodes or from this one, or while either end has statements still to send on it.

A host node MUST keep a path open to every trusted host node that is not [dormant](trust.md#dormant-node), whether direct or through relays, and MUST go on trying to reach each one it has no path to.
A device node MUST open a connection when it has a use for one, and MUST close it once it has been out of use for 5 minutes.
A device node SHOULD also connect to a host node at least once a day.
A node MUST NOT open a connection to a device node unless it has a use for one, or has no path to any host node.

Either end MAY close a connection that is not in use, except that a host node MUST NOT close one with another host node unless the two have another path to each other.
A node that closes a connection for being out of use MUST tell the other end that this is why.
The other end MUST go on taking that node to be within reach, and MUST NOT open another connection to it until it has a use for one.
A node MUST NOT act on anything that reaches it on a connection after it has closed that connection for being out of use.
An end that had begun something there MUST begin it again on a new connection.

A node that closes a connection so that the other end opens it again, as when it is about to stop or is moving load, MUST tell the other end so.
The other end MUST then connect again without waiting for the old connection to time out, where it still has a use for one.

What two nodes send each other on connecting MUST depend on how far the statements they hold differ, and MUST NOT grow with the size of the mesh where they hold the same ones.

> [!NOTE]
> Holding a connection open means sending something every few seconds, which runs down a phone's battery, and a mesh can have many more devices than hosts.
> A node with a great many peers, such as a [Canopy node](joining.md#canopy-nodes), can let go of those it is doing nothing for, and is not taken to have failed.
> A host behind address translation can be reached only over a connection it opened itself, so a relay that let go of its last one would cut it off.
> The daily connection is how a device that nobody is using hears of removals and a new [stealth secret](#rotation), and does not become dormant.
> It is not a requirement because a phone's system decides when an app that is not on screen may run.

## Blocked port

When a host can reach an address that a trusted [host node](overview.md#host-node-and-device-node) that is not [dormant](trust.md#dormant-node) currently [announces](#finding-peers) as its own, and that node does not answer there at the mesh port for 15 minutes, the runtime MUST hold a [`mesh_port_blocked`](../runtime/faults.md#mesh-faults) fault.
While a host is [enrolled](../runtime/canopy.md#enrolled) in Canopy, the runtime MUST hold the same fault when the host can reach Canopy's API address, and for 15 minutes nothing has answered at the mesh port at any address or DNS name of a [Canopy node](joining.md#canopy-nodes) that the host trusts or holds a [ticket](joining.md#bringing-hosts-together) from.
The runtime MUST count only attempts that the host made in that time, and MUST NOT count a peer as failing to answer because the two have [no connection open](#open-connections).
An address that the host [leaves out](#finding-peers) because of an excluded interface MUST count as one it cannot reach.
The runtime MUST NOT hold the fault for a peer that the host has a direct connection with, whichever end opened the connection and whichever interface it runs over.
The fault MUST say that a firewall between the two may be blocking the port, and that the peer may instead have stopped its mesh, removed this host, stopped accepting the [stealth secret](#rotation) this host uses, or come to run a version that this host cannot connect with.

> [!NOTE]
> A node says nothing to those it does not answer, so the host cannot tell these apart.
> Between hosts, an address found from a DNS name does not count, since the name can be out of date.
> For Canopy it does, and so does a ticket not yet redeemed, since a site that blocks the port keeps a newly enrolled host from ever joining.
> A host that is not enrolled has no need to reach Canopy, and may have no internet, so it holds no fault about a Canopy node its mesh has.
> A [learned address](#learned-addresses) does not count either, since what answers there can be the site's router, with no mesh port forwarded and none needed.
