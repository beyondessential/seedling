---
id: MADR
---

# Mesh addresses and names

Applies to the IP address and the names by which a [mesh node](overview.md#node) is known.

## Borrowed terms

| term | meaning |
| --- | --- |
| proquint | an encoding of 16 bits as five letters that can be read aloud, as defined in [A Proposal for Proquints](https://arxiv.org/html/0901.4016) |

## Terminology

### Mesh address

The IPv6 address of a node within its mesh.

### Mesh name

The DNS name computed from a node's node ID.

### Description

Free text by which a node describes itself to people.

## Mesh addresses

A mesh address MUST be made of these parts:

| bits | value |
| --- | --- |
| 0 to 63 | the prefix `fd6d:6573:6800::/64`, the same for every mesh |
| 64 to 127 | the first 64 bits of the [node ID](identity.md#node-id) |

A signer MUST refuse to admit a node whose mesh address another node of the mesh has.

> [!NOTE]
> The bytes `6d 65 73 68` are "mesh" in ASCII.
> A node has a separate [identity](identity.md#several-identities), and so a separate address, in each mesh it is in, and its address stays the same when its mesh [joins another](joining.md#joining-two-hosts).
> The addresses are only seen inside a node, in its packet rules and in what its apps are told.
> Between nodes, traffic is UDP between the machines' ordinary addresses, so a firewall on the network never sees a mesh address.

A node MUST drop a packet from or to an address in `fd6d:6573:6800::/64` that did not arrive through its mesh connections and is not on its way to them, other than one to or from a host's [mesh link endpoint](../runtime/infrastructure.md#mesh-link-endpoint).

## Mesh names

A node's mesh name MUST be the 64 bits of its node ID that its mesh address holds, as four proquints joined by hyphens, followed by `.mesh.internal`.
Traffic addressed to a mesh name MUST go over the mesh to that node, and MUST NOT take any other route when the mesh cannot carry it.

> [!NOTE]
> A mesh name looks like `dahof-gatah-jijok-livam.mesh.internal`.
> It follows from the node's key, so there is nothing to register, to claim or to go out of date.

## Descriptions

A node MAY have a description, which the operator of its host or the holder of its device sets.
A device node's description MUST default to the device's model.
A [Canopy node](joining.md#canopy-nodes)'s description MUST name its environment as Canopy shows it.
A node MUST give its description in its [announcements](wire.md#announcements), and a change to it reaches the other nodes as its next announcement spreads.
A node MUST show a peer's description as that peer's own words, beside its mesh name wherever an operator is deciding something about it.
A node MUST NOT use a description to choose which node to connect to or whether to trust it.

> [!NOTE]
> Defaulting to the model keeps people's names from spreading through the mesh unless they choose it.
> An announcement is signed by the node it is about, so a description is nobody else's to set and no relay can alter it.
> A node too far away to reach is still described, since its announcements come by way of its peers.
