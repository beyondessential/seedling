---
id: MSPL
---

# Splitting and merging meshes

Applies to dividing one [mesh](overview.md#mesh) of several nodes into two, and to making two such meshes into one.

## Terminology

### Restructuring statement

A signed statement that splits a mesh or merges two, assigning every node to the mesh it is to be in.

### Straggler

A node that a restructuring statement moves, and that has not moved yet.

## Restructuring statements

An operator of a [host signer](overview.md#node-type) asks for a split or a merge, and that node signs the restructuring statement.
A merge MUST also be signed by a host signer of the other mesh, at the request of an operator of that host.

A restructuring statement MUST name each mesh concerned and assign every node its signer knows of.
Before the node signs, it MUST show the operator the whole assignment.
A mesh MUST NOT be split or merged in any other way, whether by a [ticket](joining.md#joining-two-hosts) or by [Canopy](joining.md#joining-through-canopy).

A split MUST give the nodes that move a new mesh ID and a new [stealth secret](connections.md#stealth-secret).
A merge MUST keep the mesh ID and stealth secret of the larger mesh, unless the operator chooses the smaller one's.

> [!NOTE]
> A mesh is of several nodes whether those are hosts or devices, so a single server that people's devices have joined is merged into another mesh, and does not join it by ticket.

## Moving

A host node MUST pass on a restructuring statement it hears of, and MUST NOT act on it until an operator of its own host confirms it.
Until then, the runtime MUST hold a [`mesh_confirmation_pending`](../runtime/faults.md#mesh-faults) fault.
The operator MAY instead dismiss it, as they may a [distrust entry](trust.md#distrust-entries).
When a host node has acted on it, it MUST sign a statement that it has, on which device nodes MUST act as they do on one about a [distrust entry](trust.md#distrust-entries).

A node that moves MUST keep its [node ID](identity.md#node-id), and its [mesh address](addresses.md#mesh-addresses) changes with its mesh ID.
The runtime MUST keep each [link](services.md#links) to a node that is in the same mesh after the move.
Nodes that a split has put in different meshes MUST NOT connect to one another, whatever approvals they hold.

An operator who confirms one restructuring statement about a mesh dismisses every other about it, and the runtime MUST show them all together.
A node MUST NOT act on a restructuring statement about a mesh it has left.

### Trust after a move

A restructuring statement MUST give the [node type](overview.md#node-type) of each node it assigns, and MUST NOT assign a node that its signer distrusts.
Once a node has moved, it MUST count an [approval](trust.md#approval) made in its former mesh as if it named the resulting one, in either of these cases:

- the statement assigns the approved node to the resulting mesh, with that type;
- the statement does not name the approved node, and assigns the approval's signer to the resulting mesh.

It MUST count them whichever mesh their signer is now in, and MUST NOT count any that a signer in another mesh makes for a node the statement does not name.
[Distrust entries](trust.md#distrust-entries) and [trust roots](trust.md#trust-roots) MUST stay as they were.

A statement that merges two meshes MUST list the trust roots of both its signers.
Each node that acts on it MUST add those of the signer from the other mesh to its own.

> [!NOTE]
> Nobody has to approve anybody again after a split or a merge.
> A node the statement does not name was admitted somewhere its signer had not heard from.

## Stragglers

A node that has acted on a restructuring statement MUST go on answering stragglers under the former stealth secret, only to hand them the statement and what they need to act on it.
It MUST do so until every straggler has moved, or an operator writes off those that have not.
The runtime MUST show the operator which nodes are stragglers.

> [!NOTE]
> A host that was offline during a split would otherwise return to find nobody it can talk to.
