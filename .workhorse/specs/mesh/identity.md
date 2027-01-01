---
id: MIDN
---

# Mesh node identity

Applies to the keys by which a [mesh node](overview.md#node) proves which node it is, and to how those keys are kept, renewed and replaced.

## Borrowed terms

| term | meaning |
| --- | --- |
| ML-DSA-65 | the post-quantum signature algorithm of that name and parameter set, as defined in [FIPS 204](https://csrc.nist.gov/pubs/fips/204/final) |
| ECDSA P-384 | ECDSA over the P-384 curve with SHA-384, as defined in [FIPS 186-5](https://csrc.nist.gov/pubs/fips/186-5/final) |

## Terminology

### Identity key

The long-lived key pair that a node is.

### Node ID

The cryptographic hash of a node's public identity key, as [Mesh wire formats](wire.md#keys-and-identifiers) sets out.

### Mesh key

A short-lived key pair that a node secures connections with, vouched for by a [mesh key statement](#mesh-key-statement).

### Mesh key statement

A statement, signed by a node's identity key, naming the node's current mesh key and its counter.

### Primary identity

The one of a host's identities that its outgoing connections use.

## Identity keys

An identity key MUST be an ML-DSA-65 key, or a key of another algorithm its peers [accept](#algorithm-changes).
A node MUST generate its own identity key, and MUST NOT disclose the private half to any other node, to Canopy or to an operator.
A node MUST use its identity key only to sign statements, and never to secure a connection.

An identity key never changes.
A node given a new identity key is a new node with a new node ID, and MUST be admitted as any other new node is.
Nothing that named the old node ID applies to the new one until someone changes it to.

Where the host has a [hardware key store](../runtime/secrets.md#hardware-key-store) and the daemon was started without the opt-out from sealing, the mesh process MUST keep the identity key sealed under the rules for [sealing](../runtime/secrets.md#sealing) the secret key.
A mesh process that cannot read or unseal its identity key MUST NOT connect to any peer, and MUST NOT generate another in its place until an operator asks it to.
A mesh process that cannot read the [membership statements](trust.md#membership-statement) or stealth secrets it keeps MUST NOT connect to any peer either.
An operator MAY discard an identity that cannot be read, and the host then begins a new [mesh of one](joining.md#mesh-of-one) with a new identity key.
While an identity key, its membership statements or its stealth secrets cannot be read, the runtime MUST hold a [`mesh_identity_unreadable`](../runtime/faults.md#mesh-faults) fault.
The daemon MUST have the mesh process [change the form](../runtime/secrets.md#changing-form) of its identity key whenever it changes that of its secret key.

> [!NOTE]
> Without its membership statements, a node would trust nodes that had been removed.
> A host rebuilt on new hardware therefore joins its mesh as a new node, unless its keys were [unsealed](../runtime/secrets.md#changing-form) beforehand, and links that name the old node are changed by an operator.

## Mesh keys

A mesh key MUST be an ECDSA P-384 key, or a key of another algorithm its peers [accept](#algorithm-changes).
A node MUST present its mesh key and mesh key statement in every handshake, in its [node certificate](wire.md#node-certificates).
A node MUST refuse a connection whose mesh key statement is not signed by the identity key of the node it claims to be, or whose peer does not prove that it holds the mesh key.
No certificate authority takes part, and a node MUST NOT accept a certificate in place of a mesh key statement.

A node MUST replace its mesh key each time it starts, and at an interval it draws at random between 7 and 45 days, without an operator asking.
A node MUST be able to connect to a peer after either has replaced its mesh key any number of times while they were apart.

> [!NOTE]
> The peer proves its identity key afresh with the statement it presents, so having missed earlier mesh keys does not matter.
> The random interval keeps a mesh's nodes from all renewing at once.

### Counters

A mesh key statement MUST carry a counter, which the node raises each time it starts and each time it replaces its mesh keys.
A node MUST save a counter before it signs anything under it, and MUST sign the statements of its mesh keys under the counter it has saved.
A node MUST remember the highest counter it has seen from each peer it remembers, and MUST refuse a mesh key statement whose counter is lower.
A node MUST NOT refuse a mesh key statement on account of a clock.

A node that refuses a statement for its counter MUST hand the peer the mesh key statement with the highest counter it has seen from that peer.
A node handed a statement that its own identity key signed, with a counter higher than the one it presented, MUST read the counter it has saved before it acts on the one it was handed.
Where the saved counter is lower, the node MUST save a counter higher still, sign new mesh key statements under it, and connect again.
Where the saved counter is at least as high, the node MUST sign new mesh key statements under the saved counter, MUST NOT raise it, and MUST connect again.
Where the saved counter cannot be read, the node MUST neither raise it nor sign under it, and MUST act on the statement only once it has read it.
A node MUST disregard any other claim about its counter.

Several processes MAY run one node at once, sharing the counter it has saved, and each holding mesh keys of its own.
Each process MUST sign its own mesh keys afresh under the saved counter, without raising it, once another process of the same node has raised it.

> [!NOTE]
> A node restored from an old snapshot recovers this way, with no operator and no clock involved.
> The signed statement is asked for because a peer could otherwise claim any number, and lock the node out with one it can never exceed.
> Peers refuse only a counter lower than the highest they have seen, so the processes of one node need share no private mesh key: each signs its own keys under the counter they share.
> A process that has not yet signed afresh is refused by a peer that has seen a higher one, and catches up when it reads the saved counter.

### Shared identities

A node whose counter is overtaken again after it has signed a higher one shares its identity with another machine.
The runtime MUST then hold a [`mesh_identity_shared`](../runtime/faults.md#mesh-faults) fault on each host concerned.
A node MUST NOT decide which of the two keeps the identity.
An operator settles it by giving one of the hosts a new identity.
That host MUST discard the shared identity without announcing its [departure](trust.md#departure), and so MUST a host that leaves its mesh while it holds the fault.

Being handed a counter that the node's saved counter already matches or exceeds is not an overtaking, since another process of the same node raised it.
A node that cannot read its saved counter MUST NOT take its identity to be shared on account of a statement it has been handed.

> [!NOTE]
> Restoring one machine overtakes a counter once, while two machines go on overtaking each other.
> A clone signs a new statement when it starts, so the two notice each other as soon as they share a peer.
> Processes of one node raise the counter between them as each starts, and each reads the saved counter before it acts, so none of them takes the others for a clone.
> Only a machine cloned with its identity key unsealed, or together with a virtual hardware key store, can share an identity.

## Several identities

A device MAY be in several meshes at once.
It MUST hold a separate identity in each, and MUST NOT relay from one to another, nor tell the nodes of one that it is in another.

> [!NOTE]
> Test and production are separate meshes, and a trainer or a support engineer needs both on one laptop.

A host MUST be in one mesh at a time, and MAY hold several identities in it.
Exactly one of a host's identities MUST be marked primary, and every connection the host opens MUST use it, other than one that redeems an invite for another identity.
The first identity a host holds in its mesh is primary until an operator marks another.
A host MUST sign its [membership statements](trust.md#membership-statement), its new [stealth secrets](connections.md#stealth-secrets) and statements that [end former ones](connections.md#rotation) with its primary identity, and what it may sign is that identity's [node type](overview.md#node-type).
Each identity MUST sign its own mesh key statements, [announcements](connections.md#finding-peers) and [departure](trust.md#departure).
A host MUST judge [which nodes it trusts](trust.md#trusted-nodes) as its primary identity.
Before an operator's change of primary identity takes effect, the new one MUST admit each host node that the host trusts, where it may, and MUST remove each that the host has removed.
A host signer MAY admit a further identity of its own, and a host member has one admitted by [redeeming a ticket](joining.md#joining-two-hosts) with it.
A host MUST answer connections to each of its identities.
An operator MAY give up any identity but the primary one, and the host MUST then announce its [departure](trust.md#departure) and discard its key.

> [!NOTE]
> A new identity can be admitted and linked to while the old one is still in use, and then made primary.
> A host member that has a further identity admitted as a host signer therefore signs as one only once that identity is primary.
> A connection that redeems an invite uses the identity being admitted, since that is the one the issuer admits.

## Algorithm changes

A mesh MAY hold identity keys and mesh keys of several algorithms at once.
A node MUST name the algorithms it accepts in its mesh key statement.
A node MAY hold a mesh key of each of several algorithms, each with its own mesh key statement.
Two nodes MUST use the strongest algorithm that both accept, and a node MUST refuse a connection that uses a weaker one.
Changing algorithm MUST NOT need an operator.

> [!NOTE]
> A node comes to accept a new algorithm, and stops accepting an old one, when its software is upgraded.
> No setting covers the whole mesh, so no one node can make the others refuse each other.
>
> A node [goes by nothing](wire.md#later-versions) that is signed with an identity key of an algorithm it does not know.
> While a mesh has such nodes, what a signer with such a key admits or removes has to be signed by another as well.
