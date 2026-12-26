---
id: MTRU
---

# Mesh trust

Applies to how each [mesh node](overview.md#node) decides which other nodes it trusts, and to the lists it decides from.

## Terminology

### Approval

A statement, signed by a [signer](overview.md#signer-and-member)'s identity key, that a node belongs to a mesh and is of a given [node type](overview.md#node-type).

### Trust list

The approvals a node holds.

### Distrust entry

A statement, signed by a signer's identity key, that a node is not to be trusted.

### Distrust list

The distrust entries a node holds.

### Trust root

A node from which another node's trust starts, with no approval of it needed.

### Departed node

A node that has announced that it has left the mesh.

### Dormant node

A trusted node that has not been [heard from](#nodes-not-heard-from) for 30 days.

## Trusted nodes

A node MUST trust its [trust roots](#trust-roots).
A node MUST trust any other node when it applies no distrust entry against that node, and holds an approval of it from a signer it also trusts.
Trust MUST lead back, through such approvals, to one of the node's trust roots.
Approvals that lead back only to one another give no trust.
An approval that its signer's [departure](#departure), or a distrust entry against its signer, [keeps](#approvals-by-a-distrusted-signer) MUST count as it would if that signer were still trusted.

A node MUST disregard an approval whose signer may not admit a node of the type it gives, as [node types](overview.md#node-types) sets out.
A node MUST NOT exchange anything with a node it does not trust, other than to admit it, to give and receive approvals, to tell it a [counter](identity.md#counters), to hand it a [split or merge statement](restructuring.md#stragglers), or to hand it a distrust entry against it.

> [!NOTE]
> Judging an approval by whether its signer is trusted, and not only by whether that signer has a distrust entry, means that removing a stolen signer also removes whatever it let in, however many approvals deep, unless the person removing it chooses to keep some of that.

### Trust roots

A node's trust roots MUST start out as itself, the signer that admitted it, the signer that admitted that one, and so on up to the node that began the mesh.
A signer admitting a node MUST give it the approvals that show this line, and the node MUST keep them.

When a node applies a [distrust entry](#distrust-entries) against one of its trust roots, that node MUST stop being a trust root.
The signer of the entry MUST become one in its place, where the node trusted that signer until then.

> [!NOTE]
> A phone that another phone admitted can reach servers this way, since a device signer cannot approve a server itself.
> Without a new root, removing a stolen central server would leave every phone it had admitted trusting nobody.

## Approvals

A signer MUST sign an approval of each node it admits.
A signer MUST also sign an approval of each node it trusts and connects with, where it may admit a node of that type and has not yet approved it.

> [!NOTE]
> A device signer can be lost or replaced without everyone it had admitted losing access: each has been approved by every server they connected to since.

An approval MUST name the mesh, the node, its node type and its signer.
An approval MUST also name the signer that admitted the node.
Where the node joined by an [invite link](joining.md#invite-links) that another signer had issued, that is the issuer.
A node MUST disregard an approval that names another mesh.

## Distrust entries

An operator of a host signer, or the holder of a device signer, asks for a distrust entry, which that node signs.
The one entry that nobody asks for is against a [device not heard from for a year](#devices-not-heard-from-for-a-year).
A node MUST disregard a distrust entry whose signer may not distrust a node of that type, as [node types](overview.md#node-types) sets out, or whose signer the node would not trust even if there were no distrust entries.

A node that hears of a distrust entry against a device node MUST apply it at once.

A host node that hears of a distrust entry against a host node MUST pass it on, and MUST NOT apply it until an operator of its own host confirms it.
Until then, the runtime MUST hold a [`mesh_confirmation_pending`](../runtime/faults.md#mesh-faults) fault.
An operator who asks for a distrust entry has confirmed it for their own host.
A host MUST apply without asking its operator each entry against a host node that the signer admitting it had applied, as that signer's statements given with its [admission](joining.md#invites) show, and MUST show those entries to its operator.
It MUST NOT apply any other entry against a host node in this way, including one that the same signer applies later.
A host that already applies a distrust entry against the same node MUST apply another without asking its operator, unless applying it would bring into force an entry made [by that node](#entries-by-a-distrusted-signer) or [by a signer it let in](#entries-by-signers-that-a-distrusted-signer-let-in) that the host does not already apply, or would stop an [approval made by that node](#approvals-by-a-distrusted-signer) from counting.
An operator MAY instead dismiss an entry, which MUST NOT withdraw it from other hosts, and MAY confirm it later.
A host that hears of a distrust entry against itself MUST NOT ask its operator to confirm it, and the runtime MUST hold a [`mesh_distrusted`](../runtime/faults.md#mesh-faults) fault instead.
A device that hears of one against itself MUST tell its holder.
When a host applies a distrust entry against a host node, it MUST sign a statement that it has, and MUST pass it on.
A device node MUST apply such an entry once it holds that statement from a host node among its [trust roots](#trust-roots), other than the one the entry is against and any that are [dormant](#dormant-node).
A device node with no such host node among its trust roots MUST apply it once it holds the statement from any other host node it trusts.

> [!NOTE]
> Losing a phone is common and urgent, and a device removed by mistake can be admitted again.
> Removing a server is rare, and waiting for each host's operator means that one compromised server cannot cut the other servers off from each other.
> It can cut the devices admitted through it off from other servers, and they then have to join again.
> A root that is gone for good would otherwise keep a device trusting a removed server for ever.
> A host that joins already takes the signer admitting it at its word for its trust roots and the lists it keeps, so asking its operator about each server removed before it joined would only leave it trusting a stolen one meanwhile.
> A second entry against a server the host already distrusts changes nothing for the host, except where it would put back in force something that server did and the operator chose to undo, or cut off a node that the operator chose to keep.

A distrust entry overrides every approval of the node.
It is permanent, including after the signer that made it departs, except as [entries by a distrusted signer](#entries-by-a-distrusted-signer), [entries by signers it let in](#entries-by-signers-that-a-distrusted-signer-let-in) and [devices not heard from for a year](#devices-not-heard-from-for-a-year) set out.
A person whose device was distrusted by mistake joins again with a new identity.

When a node stops trusting a peer, whether by an entry against that peer or against a signer above it, it MUST close every connection it has with that peer.

### Entries by a distrusted signer

A distrust entry against a signer MUST list the distrust entries made by that signer that are to stay in force.
Before signing it, the node MUST show the person asking for it every distrust entry it holds from that signer, and MUST list all of them except those the person leaves out.

While a node applies distrust entries against a signer, it MUST apply an entry made by that signer only where one of these holds, whenever that entry was made:

- one of the entries against the signer lists it;
- it is against the signer of each of the entries against the signer.

A signer MUST show its operator or holder each entry it disregards under this rule or [the next](#entries-by-signers-that-a-distrusted-signer-let-in), and they MAY make the same entry themselves.

> [!NOTE]
> A stolen phone can remove other devices until it is itself removed, and what it did can then be undone.
> If every entry lapsed along with its signer, a stolen phone would be let back in by the removal of the phone that had removed it.
> Two signers that distrust each other are both distrusted, until a third settles it.

### Entries by signers that a distrusted signer let in

This section applies to an entry whose signer the node does not trust, applies no distrust entry against, and would trust if there were no distrust entries.

A node MUST apply such an entry only where a distrust entry that it applies against another signer lists it, whenever either was made.
A host node MUST NOT ask its operator to confirm one that is not listed.

A distrust entry against a signer MUST therefore also list the distrust entries that are to stay in force of each signer that will stop being trusted because of it.
Before signing it, the node MUST show those to the person asking for it, and MUST list all of them except those the person leaves out, as for the signer's own.

> [!NOTE]
> Whoever holds a removed signer's key can go on approving new signers with it.
> Without this rule, each of those could remove any device in the mesh, since nothing would be against it by name.
> When an entry was made cannot be told from the entry itself, so those made in good faith are the ones that are listed.
> A signer that others have approved as well stays trusted, and so do its entries.

### Approvals by a distrusted signer

A distrust entry against a signer MUST list the approvals made by that signer that are to go on counting, which the person asking for the entry chooses.
While a node applies distrust entries against a signer, it MUST count an approval made by that signer only where every one of those entries lists it.

> [!NOTE]
> When someone leaves, their phone is distrusted and the approvals it made are kept, so nobody they let in notices.
> When a phone is stolen, none are kept unless the person removing it knows them to be good.
> An approval is listed by what it says, so whoever holds the removed phone can admit nobody else with it.

### Nodes let in by a distrusted signer

Before an operator or the holder of a device signer distrusts a signer, or confirms doing so, the node MUST show them each node that the signer admitted, or that was admitted by one it had admitted, however many admissions deep.
For each, it MUST show whether the node will stop being trusted or stays trusted through another signer's approval.
It MUST let the person asking for the entry keep the approvals the signer made, all at once or one by one.
It MUST let any of them approve again a node that would stop being trusted, where the node they are using may admit it, and distrust one that would not.

A signer MUST go on showing which of the nodes it trusts were admitted by a signer it distrusts, including those it first hears of later.

> [!NOTE]
> A device let in by a thief gains the approval of each signer it later connects with, so those that stay trusted need looking at as well.

## Departure

A node that is leaving its mesh for good MUST announce its departure to its peers, in a statement signed by its identity key.
A node MUST NOT connect to a departed node, nor accept a connection from one.

A departing signer MUST list in its departure the approvals it has made.
Those MUST go on counting, and a node MUST disregard any other approval by a departed signer.

> [!NOTE]
> Whoever finds the disk of a server that has left can therefore admit nobody with its key.

## Nodes not heard from

A node hears from another when it receives an [announcement](connections.md#finding-peers) by that node later than any it already held, whether from that node or from a peer passing it on.
Where it has received none, it MUST count from when it first held an approval of that node.
A node MUST measure how long it has not heard from another by the time it has itself been running since, and MUST NOT let a change to its clock alter that.

> [!NOTE]
> A host whose clock jumped a year ahead would otherwise stop trusting every device at once.

### Dormant nodes

A [dormant node](#dormant-node) MUST stay trusted, and MUST stop being dormant as soon as it is heard from.
A node MAY try to reach a dormant host node less often than others, and MUST still try at least once an hour.

> [!NOTE]
> A phone in a drawer, or a server that left when no peer could hear it say so, goes dormant.
> Either comes back by itself, or with a new [invite](joining.md#invites) where the [stealth secret](connections.md#rotation) it holds stopped being accepted while it was away.
> Two servers cut off from each other are each dormant to the other, so each has to go on trying.

### Devices not heard from for a year

A host signer that has not heard from a trusted device node for 365 days MUST sign a [distrust entry](#distrust-entries) against it, without anyone asking, unless it already holds one it applies.
The entry MUST list every approval and every distrust entry made by the device that the host signer holds, and MUST name the latest announcement by the device that it has heard.
The runtime MUST emit an [event](../interface/events.md) when its node signs one.

A node MUST disregard such an entry while it holds a later announcement by the device than the entry names.
A node that applies one MUST go on accepting the device's announcements from the peers it trusts.

> [!NOTE]
> A forgotten phone would otherwise be a way into the mesh for whoever finds it.
> Someone who comes back after more than a year joins again.
> A facility cut off for that long has gone on hearing from its own devices, and once it is back in reach their announcements undo the entries made without it.

## Passing on the lists

Nodes MUST pass approvals, distrust entries and departures on to the peers they connect with, so that each reaches every node there is any route to, whichever node made it and whether or not that node can still be reached.
A node MUST accept a statement by its signature, whichever peer passes it on and however long ago it was made.

A signer MUST keep the whole trust list and the whole distrust list.
A member MUST keep the whole distrust list and the approvals of every signer.
It MAY discard its record of other members, except those it links to or gives access to a service by name.
A node MUST keep the approvals of itself and of each signer in the line above it, and MUST present them to a peer that does not hold them.
