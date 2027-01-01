---
id: MTRU
---

# Mesh trust

Applies to how each [mesh node](overview.md#node) decides which other nodes it trusts, and to the statements it decides from.

## Terminology

### Membership statement

A statement, signed by a node's identity key, that [admits](#admission) nodes, [removes](#removal) nodes, or does both.

### Admission

What a membership statement says of a node that belongs to the mesh, with its [node type](overview.md#node-type).

### Removal

What a membership statement says of a node that is not to be trusted.

### Departed node

A node that has signed its own removal.

### Dormant node

A trusted node, or an [unread](#unread-node) one, that has not been [heard from](#nodes-not-heard-from) for 30 days.

### Unread node

A node that another does not trust, and would if it could [read every admission](wire.md#membership-statements) it holds.

### Followed host

The [host signer](overview.md#node-type) whose removals of host nodes a [device node](overview.md#host-node-and-device-node) goes by.

## Trusted nodes

A node MUST trust itself.
It MUST work out which other nodes it trusts from the membership statements it holds, in these steps:

| step | nodes it trusts | admitted by any of | and removed by none of |
| --- | --- | --- | --- |
| 1 | host nodes | itself, or a host signer already trusted in this step | itself, or the node being removed |
| 2 | device signers | itself, or a host signer trusted in step 1 | those same nodes, or the node being removed |
| 3 | device members | itself, or a signer trusted in step 1 or 2 | those same nodes, or the node being removed |

A device node MUST take the host nodes on [its own list](#hosts-a-device-trusts) in place of step 1.
A node trusted in one step MUST NOT be taken for a node of a later one, whatever an admission of it says.

A membership statement counts, for the node judging it, where that node goes by it in one of these steps.
A node MUST disregard any other, whether or not its signer was once trusted, except as this spec sets out.
What a node trusts MUST depend only on which statements it holds, and not on the order they arrived in or on any clock, except as [devices not heard from for a year](#devices-not-heard-from-for-a-year) and [hosts a device trusts](#hosts-a-device-trusts) set out.
A removal MUST prevail over every admission of the same node, whenever either was made.

A node MUST NOT exchange anything with a node it does not trust, other than to admit it, to give and receive membership statements, to tell it a [counter](identity.md#counters), or to hand it a statement that removes it.
When a node stops trusting a peer, it MUST close every connection it has with that peer.

> [!NOTE]
> Nobody can remove what they could not admit, so each step depends only on the ones before it, and every set of statements has exactly one answer.
> Two nodes that hold the same statements, and whose operators have removed the same hosts, trust the same nodes.
> A signer's word goes with it: once it is removed, whoever holds its key can change nothing, whatever they sign and whenever it arrives.
> What a [host member](overview.md#node-type) signs counts for that host alone.

## Removing a node

An operator of a host, or the holder of a device signer, asks for a node to be removed, and their own node signs the removal.
A removal is for good.
A person whose device was removed by mistake joins again with a new identity.
A node MUST also be able to remove an [unread node](#unread-node).

> [!NOTE]
> Losing a phone is common and urgent, so any signer can remove a device member, and every node that hears of it goes by it at once.
> A server that has not been upgraded may be the only one at hand when a device of a type it does not know is stolen.
> A device signer can be removed only by a host signer, so two phones cannot remove each other and leave the others to guess which one was stolen.

### Retired and revoked signers

The person removing a signer MUST choose whether the signer is retired or revoked, and the removal MUST say which.

- A signer is retired when nobody else can have had its key, and what it did goes on counting.
- A signer is revoked when somebody else may have had its key, or when the person who held it is no longer trusted.

The removal of a [member](overview.md#signer-and-member) carries no such choice.
A host that removes an [unread node](#unread-node), as retired or as revoked, MUST take it to have admitted and removed nobody, and so MUST remove that node alone.

Before an operator removes a signer, either way, the runtime MUST show them each [unread node](#unread-node) that would stop being one and would not be trusted instead, or how many more of them there are where it [has no room to list them all](../interface/mesh.md#long-lists), and MUST say that such a node stays in the mesh only where another host lets it in again or, for a signer that is retired, can take it over.
The host MUST NOT remove any of those along with the signer.

Before an operator removes an unread node that is not known to be a [member](overview.md#signer-and-member), other than as retired, the runtime MUST say that this does not settle what that node admitted and removed, and that a host of a later version can settle it.

> [!NOTE]
> A replaced phone or a rebuilt server is retired, and nobody it let in notices.
> A stolen one is revoked.
>
> Nothing that an unread node signed has counted for the host, so it can neither undo any of that nor vouch for it.
> Whoever has stolen such a device could otherwise sign admissions and removals of any nodes they like, and have an operator remove the first along with it or sign all of them as a host signer.
> The nodes that trust it take over from it once they hear that it is retired.

### Taking over

A host takes over from a signer by signing a membership statement that:

- admits each node that the signer admitted, with the same type;
- removes each node that the signer removed and that the host knows to be a [device node](overview.md#host-node-and-device-node).

It MUST leave out:

- each admission and each removal that it knows not to have counted for it, which is everything that an [unread node](#unread-node) signed;
- the admission of each node that it does not trust;
- the removal of each node that may be a host node, whatever else is said of it.

A node may be a host node where an admission that the host holds, readable or not, gives it a [type](overview.md#node-type) that is that of a host node or that the host does not know, and that admission is by one of these:

- the host itself;
- another node that may be a host node by this same rule, unless the host has itself removed that node or every such admission of it gives the type of a host member.

Where that would come to more than [one statement can hold](wire.md#membership-statements), the host MUST sign as many as it needs.
It MUST then sign and pass on every admission ahead of any removal, and a removal of each [member](overview.md#signer-and-member) ahead of any of a signer, and of each device signer ahead of any of a host signer, except where the two are in one statement.

A host that removes a signer as retired MUST take over from it in the same statement, or in ones that it signs and passes on ahead of it where one is not enough.
Every other host MUST take over from a signer, without anyone asking, when a statement naming that signer has it stop trusting the signer, and that statement either retires the signer or is the signer's own [departure](#departure).
It MUST do so before it goes by that statement.

> [!NOTE]
> A node that has received only the first of several statements would otherwise stop going by a signer before it had another removal of whatever that signer had removed, and would trust it again.
>
> A host puts its own name only to what it went by and is able to judge.
> A field of an admission that it does not know is not carried over for that reason.
> Nor is the removal of a node whose [type](overview.md#node-type) it does not know, whoever made it.
> The hosts that know the type can judge that, and each takes over what counted for it.
> They would refuse such a removal from a stolen phone that is not allowed to make it, and go by it once an older host had signed it.
> Whoever has stolen a signer can also have it admit a server of a later type as a phone, and then remove it, so no admission that calls a node a device settles this.
> The same holds where another signer has removed the one that let the node in, since that removal can lapse while what the host signs cannot.
> A node always goes by its own removals, so the older host would also find, once it was upgraded, that it had cut off a server with no operator asked.
>
> Each host takes over what it knew of, so what one had not yet heard is kept by another that had.
> A host that lost its latest statements to a restored snapshot takes over again once they come back to it from a peer.
> A signer that is not itself named by any removal, and only lost whoever had admitted it, is taken over with the rest of what that one did.

### Revoking a signer

Before an operator revokes a signer, or confirms doing so, the runtime MUST show them:

- each node that the signer admitted, or that was admitted by one it had admitted, however many admissions deep;
- each node that the signer removed, other than one that the host knows to be a host node, or one that the host knows the signer's [node type](overview.md#node-types) does not let it remove.

Where it [has no room to list them all](../interface/mesh.md#long-lists), it MUST show how many more of either there are.
It MUST let them choose, all at once or one by one, which of those nodes to keep and which of those removals to undo.
The host MUST then sign a membership statement that:

- revokes the signer;
- admits each node they keep that would otherwise stop being trusted, and removes each that they do not keep;
- removes each node whose removal they do not undo.

Where a node they do not keep is itself a signer, it MUST be revoked in the same way and at the same time.
Where all of that would come to more than [one statement can hold](wire.md#membership-statements), the host MUST sign as many as it needs, in the order that [taking over](#taking-over) has them in, and MUST sign the removal of the signer being revoked last.

A node MUST go on showing which of the nodes it trusts were admitted by a signer it has revoked, including those it first hears of later.
It MUST leave out each admission by a node that is an [unread node](#unread-node) to it, or would be if it had not been removed.

> [!NOTE]
> A stolen device of a later type could otherwise admit every server, and have each of them shown as let in by it.
>
> Whatever the revoked signer did that the operator had no way of knowing about stops counting.
> A stolen phone can remove device members until it is itself removed, and what it did can then be undone.

### Removing a host node

Where a host holds a statement by a host signer it trusts that removes another host node it trusts, it MUST NOT remove that node until an operator of its own host confirms it, and MUST pass the statement on.
Until then, the runtime MUST hold a [`mesh_removal_pending`](../runtime/faults.md#mesh-faults) fault.
An operator who confirms it removes the node from their own host, and their own node signs the removal.
An operator MAY instead dismiss it, and MAY confirm it later.

The runtime MUST have an operator who confirms a removal start from the choices of the other node that removed it, or of the one whose removal this host held first where several did.
For a signer, those are whether it is retired or revoked and, where it is [revoked](#revoking-a-signer):

- to keep each node that the host would show or count for them as admitted, other than one that the other node has also removed;
- to undo each removal that the host would show or count for them, other than of a node that the other node has also removed.

The runtime MUST go by every statement of the other node that the host holds in working these out, and MUST have the operator start from keeping each host node whose removal an operator of this host has dismissed.

A host that hears of its own removal by another MUST NOT ask its operator to confirm it, and the runtime MUST hold a [`mesh_removed`](../runtime/faults.md#mesh-faults) fault instead.
A device that hears of its own removal MUST tell its holder.

> [!NOTE]
> Removing a server is rare, and waiting for each host's operator means that one compromised server cannot cut the other servers off from each other.
> Until a host's operator confirms, that host goes on by whatever the server being removed signs.
> A mesh is divided in two by removing, at each host on one side, the hosts on the other.

## Departure

A node that is leaving its mesh for good MUST sign its own removal, and MUST pass it on to its peers.
Every node MUST go by it, whoever admitted the departing node.
A node MUST NOT connect to a departed node, nor accept a connection from one.

> [!NOTE]
> Whoever finds the disk of a server that has left can do nothing with its key, since the other hosts have [taken over](#taking-over) from it.

## Hosts a device trusts

A device node MUST keep a list of the host nodes it trusts, and MUST follow one of the host signers on it.
The list MUST start out as the host nodes that the signer admitting it trusts.
The followed host MUST start out as the signer that admitted the device or, where that is a device signer, the one that signer follows.

The device MUST add each host node that a host signer on its list admits.
It MUST drop a host node when the followed host has removed it, or when it has [departed](#departure), and MUST NOT add it again.
It MUST NOT drop one because another host has removed it.

When the followed host has departed, or is [dormant](#dormant-node), the device MUST follow another host signer on its list, one that no other host signer on the list has removed.
Where there is none, it MUST go on as it is.

> [!NOTE]
> A device has nobody to ask whether a server should be removed, so it goes by one host whose operator has been asked.
> Whichever server replaces a lost one is trusted at once, as soon as any host the device trusts has admitted it.
> Whoever holds a stolen server's key can cut a device off from other servers only where the device follows that server, and the device then has to join again.

## Nodes not heard from

A node hears from another when it receives an [announcement](connections.md#finding-peers) by that node later than any it already held, whether from that node or from a peer passing it on.
Where it has received none, it MUST count from when it first held an admission of that node.
A node MUST measure how long it has not heard from another by the time it has itself been running since, and MUST NOT let a change to its clock alter that.

> [!NOTE]
> A host whose clock jumped a year ahead would otherwise stop trusting every device at once.

### Dormant nodes

Going dormant MUST NOT change whether a node is trusted, and a [dormant node](#dormant-node) MUST stop being dormant as soon as it is heard from.
A node MAY try to reach a dormant host node less often than others, and MUST still try at least once an hour.

> [!NOTE]
> A phone in a drawer, or a server that left when no peer could hear it say so, goes dormant.
> Either comes back by itself, or with a new [invite](joining.md#invites) where the [stealth secret](connections.md#rotation) it holds stopped being accepted while it was away.
> Two servers cut off from each other are each dormant to the other, so each has to go on trying.

### Devices not heard from for a year

A node MUST NOT trust a device node that it has not heard from for 365 days.
It MUST take such a device off the result of [the steps](#trusted-nodes), rather than leave the device out of them.
What that device signed MUST go on counting until the device is removed.
It MUST trust the device again once a peer that it trusts passes on a later announcement by the device.
It MUST NOT count an announcement that the device itself brings as having been heard from.
The runtime MUST emit an [event](../interface/events.md) when its node stops trusting a device in this way.

> [!NOTE]
> A forgotten phone would otherwise be a way into the mesh for whoever finds it.
> A device signer left in a drawer stops being trusted, and the phones it let in, which are in daily use, go on working.
> Only a removal takes the signer's work with it, and then a host takes over.
> Someone who comes back after more than a year joins again.
> A facility cut off for that long has gone on hearing from its own devices, and the other sites trust them again once it is back in reach.
> Nobody signs anything for this: each node judges it for itself.

## Passing on statements

Nodes MUST pass the membership statements they keep on to the peers they connect with, so that each reaches every node there is any route to, whichever node made it and whether or not that node can still be reached.
A node MUST accept a statement by its signature, whichever peer passes it on and however long ago it was made.

A host node MUST keep every membership statement it holds, within the [limits](wire.md#kept-membership-statements) on them.
A device node MUST keep each one that admits or removes a host node or a signer, and each that removes any node it keeps a record of, and MAY discard the others.
A node MUST keep the admission of itself and of each signer that its own admission depends on, and MUST present them to a peer that does not hold them.

A device signer MUST show its holder which of the statements it has signed no host node is yet known to hold.

> [!NOTE]
> A removal that no server had heard of by the time the phone that signed it was itself removed is lost.
