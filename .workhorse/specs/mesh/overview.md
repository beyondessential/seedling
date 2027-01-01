---
id: MESH
---

# Seedling mesh

Applies to the private, encrypted network that the [hosts](../overview.md#host) of one deployment form with each other and with their users' devices, and to every node of it.

## Terminology

### Mesh

A set of nodes that [trust](trust.md#trusted-nodes) one another and carry traffic for one another.

### Node

A participant in a mesh, holding one [identity key](identity.md#identity-key).

### Host node and device node

A host node is a server, and a device node is something a person uses.

### Signer and member

A signer can admit other nodes to the mesh, and a member cannot.

### Node type

One of the four combinations of host node or device node with signer or member:

| | **Signer**: can admit other nodes | **Member**: cannot admit other nodes |
| --- | --- | --- |
| **Host node**: a server | **Host signer**, such as a Seedling server | **Host member**, such as another server that has no reason to admit anyone |
| **Device node**: something a person uses | **Device signer**, such as the phone of someone who lets others in at their site | **Device member**, such as a clinician's phone or laptop |

> [!NOTE]
> The two halves are independent, so knowing that a node is a signer says nothing about whether it is a server.
> "Host node" is always given in full, because a [host](../overview.md#host) is the machine a Seedling daemon runs on, and a mesh node is not one of those when it is a phone.

### Mesh process

The program that runs a node on a host.

### Peer

Another node of the same mesh.

## Node types

A node's type MUST be set when it is admitted, by the [admission](trust.md#admission) of it, and never by what the node says of itself.
It MUST NOT change afterwards, and a signer MUST NOT admit a node as any other type than the one it was first admitted as.
Where the admissions of a node that count give it different types, other nodes MUST take it to be a host node if any of them does, and a signer if any of them does.
A host in a [mesh of one](joining.md#mesh-of-one) MUST be a host signer.
A host MUST take itself for a host node, and MUST disregard an [admission](trust.md#admission) of it as a device node, whoever signed it.
It MUST take itself for a host signer where no admission of it as a host node counts.

> [!NOTE]
> A node that is to have another type joins again with a new identity.
> A stolen phone cannot have a server removed by calling it a device, since the server is still [admitted as a host node](trust.md#trusted-nodes).
> Nor can it do so to a mesh's only server, which no other server has admitted.
> That server would otherwise take itself for a device, and could neither admit anyone nor remove the phone.

A host that joins a mesh MUST join it as a host signer unless the operator admitting it chooses host member.
Canopy takes part in a mesh as a host signer too, by a [Canopy node](joining.md#canopy-nodes).

What each node type can do is:

| | host signer | host member | device signer | device member |
| --- | --- | --- | --- | --- |
| use services on a host node | yes | yes | yes | yes |
| use services on a device node | yes | yes | no | no |
| [relay](relaying.md) for others | yes | yes | yes | yes |
| [admit](joining.md) a device member | yes | no | yes | no |
| admit a device signer | yes | no | no | no |
| admit a host node | yes | no | no | no |
| [remove](trust.md#removing-a-node) a device member | yes | for itself only | yes | no |
| remove a device signer | yes | for itself only | no | no |
| remove a host node | yes, and each host's operator confirms | for itself only | no | no |
| remove itself, by [leaving](trust.md#departure) | yes | yes | yes | yes |
| [rotate](connections.md#rotation) the stealth secret, or end a former one | yes | no | no | no |

Where a node does not know the type of another, as that is one that a later version added, it MUST take the other for a device member in working out from this table who may admit or remove it.
Every node MUST refuse what this table does not allow, whichever node asks for it and whichever node passes it on.
The table is the same for every mesh, and an operator cannot change it.

> [!NOTE]
> A stolen device signer can therefore let in only device members, and can remove only those.
> At a node that does not know the type of another, it can remove that one as well, and nodes that know the type refuse the removal where they have to.
> A device node still relays and passes on what it hears, and a device signer admits people in person: only a device's own services are out of other devices' reach.

## Operators and the mesh

A node MUST sign everything it says to other nodes with its own keys.
Nothing in the mesh is signed by an [operator](../overview.md#operator), and a node MUST NOT rely on recognising an operator of another host.
An operator directs the node on their own host, and confirms there what this area leaves to a host's operator.
The runtime MUST emit an [event](../interface/events.md) and record an [audit log](../runtime/audit-log.md#entries) entry for each change an operator makes to the host's node, and for each [removal](trust.md#removing-a-host-node) they confirm or dismiss.

> [!NOTE]
> Hosts do not necessarily share operators, so another host has no way to check who an operator is.

## Independence

A mesh MUST work without [Canopy](../overview.md#canopy), without the internet, and while any of its nodes cannot reach any other.
No node of a mesh is needed for the others to go on working with one another.
An app MUST NOT need to know that its traffic is carried over a mesh.

## Mesh process lifetime

The mesh process MUST run apart from the rest of the daemon, and MUST keep its connections open while the rest of the daemon is stopped, restarted or upgraded.
The mesh process MUST hold its own keys, its [membership statements](trust.md#membership-statement), its [remembered addresses](connections.md#finding-peers), and the services, links and settings it was last given, so that it can start and rejoin its peers without the rest of the daemon.
The runtime MUST start the mesh process and keep it running, and MUST tell it which services to [expose and link](services.md).
The mesh process MUST go on applying what it was last told until it is told otherwise.

A daemon MUST be able to direct a mesh process left running by the version it was upgraded from.
Upgrading the daemon MUST NOT restart a mesh process that the new version can direct.
The runtime MUST show the operator when the running mesh process is older than the one installed, or uses a library that has been replaced since it started, and MUST replace it when the operator asks.

While the runtime cannot start or reach the mesh process, it MUST hold a [`mesh_unavailable`](../runtime/faults.md#mesh-faults) fault.

> [!NOTE]
> Replacing the mesh process can drop the connections passing through it, so the operator chooses when.
> A security fix to a library reaches the mesh process only once it is replaced, so it is shown in the same way as a newer Seedling.

## Confidentiality

Traffic between two nodes MUST be readable only by those two nodes, whichever nodes [relay](relaying.md) it.

> [!NOTE]
> A mesh carries whatever its apps send, which can include patient data.
