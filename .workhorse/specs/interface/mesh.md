---
id: MSHM
---

# Mesh management

Applies to the [Operator Interface](../overview.md#operator-interface) methods by which an operator sees the [mesh](../overview.md#mesh) their [host](../overview.md#host) is in, admits other hosts to it, joins and leaves one, decides whom the host trusts, exposes services to it, and sees and sets what the host relays.

## Shared forms

A node is named by its [node ID](../mesh/identity.md#node-id), in its [text form](../mesh/wire.md#keys-and-identifiers).
Wherever a request takes a node ID, the server MUST also take the node's [mesh name](../mesh/addresses.md#mesh-names).
Timestamps are [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) strings.

A [node type](../mesh/overview.md#node-type) is one of `host_signer`, `host_member`, `device_signer` and `device_member`.

An address is an IP address, or an IP address and a UDP port written as `<IPv4 address>:<port>` or `[<IPv6 address>]:<port>`.
Wherever a request takes an address, the server MUST also take a [DNS name](../mesh/connections.md#finding-peers), with or without a port in the same form.
An address or name given without a port has the [mesh port](../mesh/connections.md#mesh-port).
The server MUST refuse with `requirements_invalid` an address or name that the host itself may not [announce](../mesh/wire.md#announcements), and `message` MUST name the one refused.
Where that is because an [excluded interface](../mesh/process.md#excluded-interfaces) of the host holds the address, `message` MUST name the [network](../mesh/process.md#excluded-interfaces) it is on, and say that the mesh does not use the address.

A node summary is an object with these members, which every object below that describes a node carries:

| member | type | meaning |
| --- | --- | --- |
| `node_id` | string | the node's node ID |
| `mesh_name` | string | the node's mesh name |
| `description` | string or null | the node's own [description](../mesh/addresses.md#descriptions), `null` where it has none or the host does not know it |
| `node_type` | string or null | the node's type, `null` where the host holds no admission of it or does not know the type that one gives |
| `dormant` | boolean | whether the node is [dormant](../mesh/trust.md#dormant-node) |

## Long lists

Whoever holds the key of a signer can sign for any number of nodes that do not exist, and a list could then be longer than a client [accepts](wire.md#control-requests).
A list that this spec gives an order of what matters, and a member that counts what it leaves out, is a long list.
Where the long lists of an answer do not all fit in 4,194,304 bytes, the server MUST leave out the entries that come last in their orders, and as many of them as it has to.
The server MUST give the number of entries left out of each long list in the member that counts them, which is 0 where the list is whole.
It MUST NOT refuse a request because a long list does not fit.
Where an answer has several long lists, the server MUST leave each of them a share of the room, however long the others are.
It MUST NOT cut any of them while the answer has room for all of them.
Leaving an entry out MUST NOT change what the request does, nor what any other request does to the node left out.

A node is let in by a host where the host holds an [admission](../mesh/trust.md#membership-statement) of it by one of its own identities or by a host signer that it trusts, whether or not it can read that admission, and whether or not the node has been removed since.

Where a list is said to be in order of weight, what matters comes first as follows, and those alike in this come in order of their node IDs:

1. host nodes that the host trusts;
2. other nodes that are let in by a host;
3. other nodes that the host has been connected with or has [heard from](../mesh/trust.md#nodes-not-heard-from);
4. every other node.

> [!NOTE]
> A device can admit no host node that a host would trust, so the nodes that it makes up come after every real server, and after each device that a server let in, until a host [takes over](../mesh/trust.md#taking-over) from it.
> It can have the nodes that it makes up be heard from, and can remove them along with real ones, so neither tells a real node from a made-up one.
> The room is enough for a mesh of several thousand nodes to be listed whole.

## Refusals

The server MUST answer every method here, other than `/mesh/status` and `/mesh/process/replace`, with `mesh_unavailable` while the runtime cannot reach the [mesh process](../mesh/overview.md#mesh-process).
While the mesh process [cannot read its keys or state](../mesh/process.md#unreadable-state), or the state is [unusable](../mesh/process.md#mesh-state-migrations), the server MUST do the same for every method but `/mesh/status`, `/mesh/connections/list`, `/mesh/discard` and `/mesh/process/replace`.
The server MUST refuse with `mesh_refused` a request for what the [node type](../mesh/overview.md#node-types) of the host's [primary identity](../mesh/identity.md#primary-identity) does not allow.
Wherever this spec speaks of a host signer or a host member, it is by the primary identity's type.
It MUST refuse with `not_found` a node, removal, invite or identity that the host does not hold.
For [reviewing](#reviewing-a-removal) and [making](#removing-a-node) a removal, the host also holds each [unread node](../mesh/trust.md#unread-node).
While the host is [leaving its mesh](../mesh/joining.md#leaving), it MUST refuse with `mesh_refused` every request that would change anything but the host's description.

## Status

`/mesh/status` takes no parameters and returns the host's own place in its mesh.

| member | type | meaning |
| --- | --- | --- |
| `state` | string | `running`, `unreadable` while the mesh process cannot read its keys or state, `unusable` while the mesh state is [intact but unusable](../mesh/process.md#mesh-state-migrations) by the version running, or `unavailable` while the runtime cannot reach it |
| `problem` | string or null | what is wrong, naming the file where one is at fault and the [migration](../mesh/process.md#mesh-state-migration) where the state is unusable, `null` while `state` is `running` |
| `alone` | boolean or null | whether the host is in a [mesh of one](../mesh/joining.md#mesh-of-one), trusting no other node |
| `description` | string or null | the host's description |
| `node_type` | string or null | the node type of the host's primary identity |
| `identities` | array or null | the host's [identities](../mesh/identity.md#several-identities), the primary one first, each with `node_id`, `mesh_name`, `mesh_address`, `node_type` and `primary`, a boolean |
| `addresses` | array or null | each address the host [announces](../mesh/connections.md#finding-peers), with `address`, `learned`, a boolean that is true for a [learned address](../mesh/connections.md#learned-addresses), and `seen_at`, when a learned address was last seen, `null` for the host's own |
| `names` | array or null | the [DNS names](../mesh/connections.md#finding-peers) an operator gave the host to announce |
| `secret_behind` | array or null | a node summary of each node not known to hold the current [stealth secret](../mesh/connections.md#rotation), in [order of weight](#long-lists), empty where no other secret is accepted |
| `secret_behind_unlisted` | integer or null | how many nodes `secret_behind` [leaves out](#long-lists) |
| `canopy_nodes` | array or null | a node summary of each [Canopy node](../mesh/joining.md#canopy-nodes) the host trusts, whose description names the environment the mesh is of, in order of node ID |
| `canopy_nodes_unlisted` | integer or null | how many nodes `canopy_nodes` [leaves out](#long-lists) |
| `relaying` | object or null | how the host [relays](../mesh/relaying.md#relaying), with `enabled`, a boolean, `limit`, the fastest it may in bits per second or `null` for no limit, and `rate`, how fast it is [relaying now](#listing-what-is-relayed) for every pair together |
| `former_secrets` | integer or null | how many former stealth secrets the host still accepts |
| `secret_changed_at` | string or null | when the host came to hold the current stealth secret |

Every member but `state`, `problem` and `description` MUST be `null` unless `state` is `running`.
`description` MUST be null only where the host has none.
The result MUST NOT carry a stealth secret or a key.

## Listing nodes

`/mesh/nodes/list` takes no parameters and returns an object with these members.

| member | type | meaning |
| --- | --- | --- |
| `nodes` | array | an entry for every node the host trusts other than its own identities, and for every [unread node](../mesh/trust.md#unread-node), in [order of weight](#long-lists) |
| `unlisted` | integer | how many nodes `nodes` [leaves out](#long-lists) |

Each entry is a node summary that also has these members.

| member | type | meaning |
| --- | --- | --- |
| `unread` | boolean | whether it is an unread node, which the host does not trust and does not connect to |
| `mesh_address` | string | the node's [mesh address](../mesh/addresses.md#mesh-address) |
| `route` | string | `direct` while a connection with the node is open that has a direct [path](../mesh/relaying.md#path) in use, `relayed` while one is open that has not, `idle` while none is because the last was closed for being [out of use](../mesh/connections.md#open-connections) and the host has not failed to reach the node since, otherwise `none` |
| `relays` | array | a node summary of each of the first 8 relays on the path of lowest cost in use, in order from the host, empty unless `route` is `relayed` |
| `relays_unlisted` | integer | how many more relays are on that path |
| `addresses_left_out` | array | for a host node that the host has no direct connection with, an object for each address that the host [leaves out](../mesh/connections.md#finding-peers) when it tries the node, because of an [excluded interface](../mesh/process.md#excluded-interfaces), those found from a DNS name included and those the server would [refuse](#shared-forms) left off, and empty for any other node. Each has `address`, a string, and `network`, the [network](../mesh/process.md#excluded-interfaces) of that interface, which is `tailscale` or `containers` |
| `incompatible` | boolean | whether the host takes itself and the node to run [versions that do not work together](../mesh/wire.md#versions-that-do-not-work-together) |
| `last_connected_at` | string or null | when a connection with the node was last open, `null` where none has been |
| `last_heard_at` | string or null | when the host last [heard from](../mesh/trust.md#nodes-not-heard-from) the node, `null` where it has received no announcement by it |
| `admitted_by` | object | a node summary of the node whose [admission](../mesh/trust.md#admission) of it the host goes by, which is the host's own where that is one |
| `admitted_by_revoked` | boolean | whether a signer that the host has [revoked](../mesh/trust.md#revoking-a-signer) admitted it |
| `addresses` | array of string | the further addresses an operator of this host has given for it |

## Setting the description

`/mesh/describe` sets the host's description.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `description` | string or null | yes | the new description, or `null` for none |

The result is `{}`.
The server MUST refuse with `requirements_invalid` a description that an [announcement](../mesh/wire.md#announcements) could not carry.

## Setting the names the host announces

`/mesh/names` sets the [DNS names](../mesh/connections.md#finding-peers) the host announces, replacing any given before.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `names` | array of string | yes | the names, empty for none |

The result is `{}`.
The server MUST refuse with `requirements_invalid` more than 8 names, and an IP address given as a name.

> [!NOTE]
> The host does not check that a name resolves to it, since it is often given before the name is pointed at the host.

## Setting a peer's addresses

`/mesh/nodes/addresses` sets the further [addresses](../mesh/connections.md#finding-peers) at which the host tries a node, replacing any given before.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `node` | string | yes | the node |
| `addresses` | array of string | yes | the addresses, empty for none |

The result is `{}`.
The server MUST take an address that the host would send to by an [excluded interface](../mesh/process.md#excluded-interfaces), such as the peer's address on the tailnet.

> [!NOTE]
> Giving a peer such an address is how an operator has the mesh use that route.
> The peer accepts the connection, so giving the address on one of the two hosts is enough, which has to be one that leaves the other's address out.

## Setting how the host relays

`/mesh/relaying/set` turns the host's [relaying](../mesh/relaying.md#relaying) on or off, and sets the limit on how fast it relays.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `enabled` | boolean | no | whether the host relays |
| `limit` | integer or null | no | the most it may relay in bits per second, or `null` for no limit |

A setting whose member is absent MUST stay as it was.
The result is `{}`.
A host relays without a limit until an operator sets one.
The server MUST refuse the request with `requirements_invalid` where `limit` is less than 1, or where neither member is given.
A client MUST show the operator the pairs of nodes the host is [relaying for](#listing-what-is-relayed) before it turns relaying off.

> [!NOTE]
> A pair with no other path is cut off from each other when a relay is turned off, and the relay cannot tell whether they have one.

## Listing what is relayed

`/mesh/relaying/list` takes no parameters and returns an array of the pairs of nodes that the host is [relaying for](../mesh/relaying.md#relay-activity), the fastest now first.

| member | type | meaning |
| --- | --- | --- |
| `nodes` | array | a node summary of each of the two nodes |
| `use` | string | `in_use` where the pair is using any path through the host, and otherwise `backup` |
| `rate` | integer | how fast the host has relayed for them over the last 10 seconds, in bits per second |
| `carried` | integer | how many bytes it has relayed for them over the last 24 hours |

`rate` and `carried` MUST count everything that the host passed on for the pair and that its [limit](../mesh/relaying.md#relaying) would count, in both directions, each of them once.
A pair MUST be listed once, however many paths it has through the host, and only while it has one open.

> [!NOTE]
> A relay sees only what the two nodes put on the wire, which for [compressed](../mesh/services.md#compression) traffic is less than their apps sent.

## Issuing an invite

`/mesh/invites/issue` issues a [ticket](../mesh/joining.md#invites).

| member | type | required | meaning |
| --- | --- | --- | --- |
| `node_type` | string | no, default `host_signer` | the node type the ticket admits, `host_signer` or `host_member` |
| `addresses` | array of string | no | further addresses to put in the ticket, ahead of those the host [announces](../mesh/joining.md#invites) |
| `days` | integer | no, default 1 | how many days the ticket [lasts](../mesh/joining.md#invites), from 1 to 30 |

The result is an [invite entry](#listing-invites) that also has `ticket`, the [ticket's text](../mesh/wire.md#tickets).
The server MUST NOT return the ticket's text again.
The server MUST refuse the request with `requirements_invalid` where the ticket would have no address or name in it, and where `days` is outside 1 to 30.
The `message` of a refusal for want of an address MUST say that the host has no address or name the mesh uses.
That `message` MUST also say that the operator can give one here or have the host announce a DNS name.

> [!NOTE]
> A host behind address translation that has no peers has not [learned](../mesh/connections.md#learned-addresses) the address others reach it at, so the operator gives it.

## Listing invites

`/mesh/invites/list` takes no parameters and returns an array of the invites the host has issued that are neither used, cancelled nor expired, soonest to expire first.

| member | type | meaning |
| --- | --- | --- |
| `invite_id` | string | an identifier for the invite, from which nothing in it can be learnt |
| `node_type` | string | the node type it admits |
| `issued_at` | string | when it was issued |
| `expires_at` | string | when it expires |
| `held_for` | object or null | a node summary of the node that is part way through [joining with it](../mesh/joining.md#invites), `null` while there is none |

An invite is cancelled when the identity it names is no longer the host's [primary identity](../mesh/identity.md#primary-identity).

## Cancelling an invite

`/mesh/invites/cancel` takes `invite_id`, a string, and [cancels](../mesh/joining.md#invites) the invite.
The result is `{}`.

## Joining

`/mesh/join` [redeems a ticket](../mesh/joining.md#joining-two-hosts) that another host issued.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `ticket` | string | yes | the ticket |
| `confirmed` | array of string | no | the host nodes, from `hosts` in an earlier result, that the operator has agreed to join |

The result is an object with these members:

| member | type | meaning |
| --- | --- | --- |
| `outcome` | string | the outcome, from the table below |
| `node` | object | a node summary of the other host |
| `hosts` | array | a node summary of each host node that the other host trusts and this one did not, those that are not in `confirmed` first |
| `hosts_unlisted` | integer | how many nodes `hosts` [leaves out](#long-lists) |
| `devices` | integer | how many device nodes the other host trusts |
| `removed` | array | a node summary of each host node that this host [removed because the other had](../mesh/joining.md#joining-two-hosts), in order of node ID |
| `removed_unlisted` | integer | how many nodes `removed` [leaves out](#long-lists) |

| `outcome` | meaning |
| --- | --- |
| `joined` | the two hosts have admitted each other |
| `renewed` | they already trusted each other, and this host has the current [stealth secret](../mesh/connections.md#stealth-secrets) |
| `unconfirmed` | nothing has changed, since both hosts trust other hosts, and one that `hosts` has or leaves out is not in `confirmed` |

The server MUST answer the request once the join has finished or failed.
Where `outcome` is `unconfirmed`, a client MUST show its operator the other host, `hosts` and `devices`, and MUST redeem the ticket with those hosts in `confirmed` only once they agree.
Where `hosts` leaves any out, the client MUST add those in `hosts` to the ones confirmed before, for the next result to show the rest.
A client MUST show the operator the nodes in `removed`.
It MUST refuse a ticket it [cannot read](../mesh/wire.md#tickets), or that names one of the host's own identities, with `requirements_invalid`.
It MUST refuse the request with `mesh_refused` where the other host or this one [refuses the join](../mesh/wire.md#admission-request), and `message` MUST say which host refused and why.
Where a ticket begins as a [ticket](../mesh/wire.md#tickets) does but with a higher number, has a field with a negative key that this host does not know, or has only addresses and names that it cannot read, and where the other host refuses because this one has to run a later version first, `message` MUST say that this host has to be upgraded before it can join.
It MUST refuse the request with `mesh_refused` where the two hosts run [versions that do not work together](../mesh/wire.md#versions-that-do-not-work-together), and `message` MUST say so and MUST NOT speak of a firewall.
A host member that trusts any other node MUST refuse to join a host unless the two already trust each other.
It MUST refuse the request with `mesh_unreachable` where no address in the ticket answers, or the exchange is cut off.
The `message` of a `mesh_unreachable` refusal MUST name the addresses tried and the port and protocol a firewall has to allow, and MUST say that a ticket which has expired or been used or cancelled gets no answer either.
Where the host [left out](../mesh/connections.md#finding-peers) addresses in the ticket because of an excluded interface, the `message` MUST name them apart from those it tried, with the [network](../mesh/process.md#excluded-interfaces) that each leads over.
Where the host left out addresses in the ticket because of an excluded interface, the `message` MUST say that the two hosts need another route to join.

> [!NOTE]
> A node [gives no sign of being there](../mesh/connections.md#hiding) to someone whose stealth secret it no longer accepts, so the two cases look the same from here.
> What a host member admits counts for that host alone, so its mesh would not be joined to the other.

## Reviewing a removal

`/mesh/removals/review` returns what follows from [removing](../mesh/trust.md#removing-a-node) a node from this host, and changes nothing.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `node` | string | yes | the node to remove |
| `reason` | string | for a signer only | `retired` or `revoked`, as the signer is [one or the other](../mesh/trust.md#retired-and-revoked-signers) |
| `keep` | array of string | no | the nodes, from `admitted`, that are to stay trusted |
| `undo` | array of string | no | the nodes, from `removed`, that are not to stay removed |

The result is an object with these members:

| member | type | meaning |
| --- | --- | --- |
| `review` | string | a value that stands for the choices made and what this result shows |
| `node` | object | a node summary of the node to be removed |
| `node_is_unread` | boolean | whether that node is an [unread node](../mesh/trust.md#unread-node) to the host |
| `admitted` | array | each node the host trusts that the signer [let in, however many admissions deep](../mesh/trust.md#revoking-a-signer), other than the host's own identities, as a node summary that also has `admitted_by`, a node summary, and `kept`, a boolean |
| `admitted_unlisted` | integer | how many nodes `admitted` [leaves out](#long-lists) |
| `unread` | array | a node summary of each [unread node](../mesh/trust.md#retired-and-revoked-signers) that would stop being one and would not be trusted instead |
| `unread_unlisted` | integer | how many nodes `unread` [leaves out](#long-lists) |
| `removed` | array | each node whose [removal the operator can undo](../mesh/trust.md#revoking-a-signer), whether the signer removed it or a signer in `admitted` which is not kept did, as a node summary that also has `removed_by`, a node summary, `undone`, a boolean, and `trusted_after`, whether the host would trust it afterwards |
| `removed_unlisted` | integer | how many nodes `removed` [leaves out](#long-lists) |

The nodes in `admitted`, `unread` and `removed` MUST be in this order: those [let in by a host](#long-lists) before the rest, then signers before members, then host nodes before device nodes, then those the host has been connected with or has [heard from](../mesh/trust.md#nodes-not-heard-from) before the rest, and then by node ID.
Where a list is too long, the server MUST leave out a node that `keep` or `undo` names only once it has left out every one that they do not.
`review` MUST stand for every node that the lists would hold if none were left out.
The server MUST take in `keep` and `undo` a node that the lists leave out, and MUST go on without keeping or undoing one that neither names.
`admitted` and `removed` MUST be empty unless the signer is being revoked, and MUST be empty where it is an unread node, which has [admitted and removed nobody](../mesh/trust.md#retired-and-revoked-signers) as far as the host is concerned.
`unread` MUST be empty where the node is a member.
The removal of a signer of a type that the host does not know, made without a `reason`, counts as [revoking](../mesh/wire.md#membership-statements) it.
The server MUST refuse the request with `requirements_invalid` where:

- `node` is one of the host's own identities, or a node that the host has already removed or that has [departed](../mesh/trust.md#departure);
- `reason` is missing for a signer, or is given for a member, unless the host does not know the node's type;
- `keep` or `undo` names a node that the result would neither hold nor leave out, or is given where no signer is being revoked.

> [!NOTE]
> A device node whose removal is undone stays removed where another signer has removed it too, which is what `trusted_after` shows.
> Keeping a signer, or not, changes which removals there are to undo, so a client asks again as the operator chooses.

## Removing a node

`/mesh/removals/add` signs and goes by a [removal](../mesh/trust.md#removing-a-node), and is also how an operator confirms another host's [removal of a host node](../mesh/trust.md#removing-a-host-node).

| member | type | required | meaning |
| --- | --- | --- | --- |
| `node`, `reason`, `keep`, `undo` | | as for the review | the node and the choices, as the review takes them |
| `review` | string | yes | the `review` that [`/mesh/removals/review`](#reviewing-a-removal) gave with the same node and choices |

The result is `{}`.
The server MUST refuse the request with `requirements_invalid`, changing nothing, where the review would refuse the same choices, or would now show anything different.
Where the review would show something different, `message` MUST say that the removal has to be reviewed again.
Everything the request asks for MUST be in one [membership statement](../mesh/trust.md#membership-statement), or in as few as can hold it, of which the one that removes the node MUST be passed on last.

> [!NOTE]
> A statement can arrive between the operator looking and deciding, and what it did would otherwise be settled without ever having been shown.
> A node being kept is trusted throughout, and keeps its connections.

## Listing removals

`/mesh/removals/list` takes no parameters and returns an object with these members.

| member | type | meaning |
| --- | --- | --- |
| `removals` | array | an entry for each node that has been removed, in the order of the table of states below, and of those in one state those [let in by a host](#long-lists) first, then host nodes, then those the host has been connected with or has [heard from](../mesh/trust.md#nodes-not-heard-from), and then the rest |
| `unlisted` | integer | how many nodes `removals` [leaves out](#long-lists) |

Each entry has these members.

| member | type | meaning |
| --- | --- | --- |
| `node` | object | a node summary of the removed node |
| `state` | string | the state, from the table below |
| `signers` | array | a node summary of each of the first 8 nodes whose removal of it the host holds and goes by or [passes on](../mesh/trust.md#removing-a-host-node), the first the host heard of coming first |
| `signers_unlisted` | integer | how many more nodes removed it |
| `reason` | string or null | `retired` or `revoked`, as the first of those removals says, `null` where the node is a member |
| `keep` | array of string | for a node that is `pending` or `dismissed`, what an operator who confirms the removal [starts from](../mesh/trust.md#removing-a-host-node) as `keep` |
| `undo` | array of string | for the same, what they start from as `undo` |
| `choices_unlisted` | integer | how many nodes `keep` and `undo` together [leave out](#long-lists), each of them being in [order of weight](#long-lists) |

| `state` | meaning |
| --- | --- |
| `pending` | it is a host node that this host still trusts, and its removal awaits an operator of this host |
| `dismissed` | the same, but an operator of this host has dismissed it |
| `removed` | this host goes by the removal |
| `own` | it is one of this host's own identities, which another host has removed |

The server MUST leave out a removal that the host [disregards](../mesh/trust.md#trusted-nodes), and a node that has [departed](../mesh/trust.md#departure).

### Dismissing a removal

`/mesh/removals/dismiss` takes `node`, and [dismisses](../mesh/trust.md#removing-a-host-node) the removal of a host node whose state is `pending`.
The result is `{}`.
The server MUST refuse it with `requirements_invalid` for a node in any other state.
A node that has been dismissed MUST stay so when further hosts remove it, until an operator [removes it](#removing-a-node).

> [!NOTE]
> A new server that joins removes the nodes its admitting host had removed, so each would otherwise ask every operator again.

## Leaving

`/mesh/leave` takes no parameters and makes the host [leave its mesh](../mesh/joining.md#leaving), whether or not any peer can be reached.
The result is an object with these members:

| member | type | meaning |
| --- | --- | --- |
| `told` | array or null | a node summary of each peer that received the host's [departure](../mesh/trust.md#departure), in [order of weight](#long-lists), `null` where the host [announces none](../mesh/identity.md#shared-identities) |
| `told_unlisted` | integer | how many nodes `told` [leaves out](#long-lists) |

The host MUST wait for its peers to receive the departure for no more than 30 seconds before it leaves.
Where `told` is empty, a client MUST tell the operator that no other host knows the node has left, and that they will go on listing it as one they cannot reach.
A client MUST NOT suggest [removing](#removing-a-node) a node because it has left.

> [!NOTE]
> The key that signed the departure is gone once the host has left, so the departure cannot be announced later.
> One peer is enough, since each passes it on.
> The other hosts [take over](../mesh/trust.md#taking-over) from a node that has left, so the nodes it let in stay, and its host can join again as a new node.

The server MUST refuse the request with `requirements_invalid` while the host is in a mesh of one.

## Rotating the stealth secret

`/mesh/secret/rotate` takes no parameters and [rotates](../mesh/connections.md#rotation) the mesh's stealth secret.
The result is `{}`.

`/mesh/secret/end-former` takes no parameters and [ends the former stealth secrets](../mesh/connections.md#rotation) the host still accepts.
The result is `{ "ended": <integer> }`, how many it ended.
The server MUST refuse the request with `requirements_invalid` where the host accepts no former secret.
A client MUST show the operator the `secret_behind` nodes from the [status](#status) first, or the first of them and how many more there are, and MUST tell them that a node which has not received the current secret by then can return only with a new [invite](../mesh/joining.md#invites).

> [!NOTE]
> A [dormant](../mesh/trust.md#dormant-node) node does not hold a former secret open, so a host signer stops accepting one by itself once every node that is not dormant is known to hold a later one.
> This request ends them before then.

## Identities

These methods change which [identities](../mesh/identity.md#several-identities) the host holds.

| method | takes | does |
| --- | --- | --- |
| `/mesh/identities/add` | `ticket`, a string, only on a host member | makes a new identity and has it admitted, by the host itself where it is a host signer and by the ticket's issuer otherwise |
| `/mesh/identities/make-primary` | `node_id`, one of the host's identities | makes that identity the primary one |
| `/mesh/identities/give-up` | `node_id`, one of the host's identities | gives that identity up |

The result of `/mesh/identities/add` is `{ "node_id": <string> }`, and of `/mesh/identities/make-primary` `{}`.
The result of `/mesh/identities/give-up`, the wait before the identity is discarded, and what a client tells the operator MUST be as for [leaving](#leaving).
The server MUST refuse with `requirements_invalid` to give up the primary identity, and to add one with a ticket on a host signer or without one on a host member.
It MUST refuse a ticket given to `/mesh/identities/add` wherever [`/mesh/join`](#joining) would.
`/mesh/identities/add` MUST refuse with `mesh_refused` a ticket from a host that this one does not already trust and that does not trust this one, and MUST then keep nothing of the new identity.
Making an identity primary MUST first have it [admit and remove](../mesh/identity.md#several-identities) what the host trusts and has removed.

## Exposed service objects

An exposed service object describes a service the host [exposes](../mesh/services.md#exposed-services).

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the service's name |
| `port` | integer | the port at which peers connect to it, from 1 to 65535 |
| `protocol` | string | `"tcp"` or `"udp"` |
| `tags` | array of string | its tags |
| `target` | [service target](services.md#service-targets) | the site service or exported app service that receives its traffic |
| `target_port` | integer | the port of the target that does |
| `access` | string | `"all"` for every node, `"hosts"` for every host node, or `"nodes"` for the nodes listed |
| `nodes` | array | with `access` `"nodes"`, the nodes listed, and empty otherwise |
| `compression` | boolean or null | whether its traffic is [compressed](../mesh/services.md#compression), `null` for `"udp"` |

In a result, `nodes` is an array of node summaries, and the object also has `target_missing`, a boolean, which is true while the runtime holds a [`mesh_service_target_missing`](../runtime/faults.md#mesh-faults) fault for the service.
In a request, `nodes` is an array of strings, each naming a node.

## Listing exposed services

`/mesh/services/list` takes no parameters and returns an array of the exposed services, [built-in ones](../mesh/services.md#built-in-services) apart, ordered by name.

## Exposing a service

`/mesh/services/expose` exposes a service, and takes the members of an [exposed service object](#exposed-service-objects).

| member | required |
| --- | --- |
| `name`, `port`, `protocol`, `target` | yes |
| `target_port` | no, default `port` |
| `tags` | no, default empty |
| `access` | no, default `"nodes"` |
| `nodes` | no, default empty |
| `compression` | no, default `true` for `"tcp"` |

The result is `{}`.
The server MUST refuse the request with `requirements_invalid` where:

- the `name` or a tag breaks the [name rules](../language/overview.md#names), there are more than 16 tags, or the name is [reserved](../runtime/identity.md#reserved-names);
- another service has the name, or has the port with the same protocol;
- the target is [missing](../mesh/services.md#exposed-services), or is a site service that has a [link](../mesh/services.md#links) among its endpoints;
- `nodes` is not empty with an `access` other than `"nodes"`, or names one of the host's own identities;
- `compression` is given for `"udp"`.

The server MUST answer a request to expose, change or stop exposing a service only once the change is stored and the mesh process goes by it.

## Changing an exposed service

`/mesh/services/change` takes the `name` of an exposed service, together with any of `tags`, `target`, `target_port`, `access`, `nodes` and `compression`, and replaces each that is given.
The result is `{}`.
The server MUST refuse the request with `not_found` where the host exposes no such service, and otherwise as for [exposing](#exposing-a-service) a service with what would result.
The server MUST NOT refuse a request that leaves the target as it was because that target is missing.
The server MUST refuse with `requirements_invalid` a request that gives `nodes` without `access`.
An `access` other than `"nodes"` MUST discard the nodes listed before.
A node already listed MAY stay listed after the host has stopped trusting it.

> [!NOTE]
> Links name a node, a port and a protocol, so a service on another port is a new service.
> Replacing a server is a change of access here and of the links to it on the other hosts.

## Stopping exposing a service

`/mesh/services/unexpose` takes `name`, and stops exposing the service.
The result is `{ "closed": <integer> }`, how many open connections that [closed](../mesh/services.md#access).
The server MUST refuse the request with `not_found` where the host exposes no such service.

## Services a peer offers

`/mesh/services/offered` takes `node`, and asks that node which [services it offers](../mesh/services.md#discovery) this host.
The result is an object with these members.

| member | type | meaning |
| --- | --- | --- |
| `services` | array | an object for each, ordered by name, that has `name`, `port`, `protocol` and `tags` as an [exposed service object](#exposed-service-objects) does |
| `unlisted` | integer | how many services `services` [leaves out](#long-lists) |

The server MUST leave out the node's [built-in services](../mesh/services.md#built-in-services).
The server MUST refuse the request with `mesh_unreachable` where the node has not answered after 10 seconds.
A client MUST show the names and tags as that node's own words.

## Finding services

`/mesh/services/find` [searches](../mesh/services.md#searches) the host's mesh for services this host can use.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | no | find only services of this name |
| `tags` | array of string | no, default empty | find only services that have all of these tags |
| `protocol` | string | no | find only services of this protocol, `"tcp"` or `"udp"` |
| `devices` | boolean | no, default `false` | ask device nodes as well as host nodes |

The result is an object with these members.

| member | type | meaning |
| --- | --- | --- |
| `services` | array | an object for each service found, with `node`, a node summary, and `name`, `port`, `protocol` and `tags` as an [exposed service object](#exposed-service-objects) has them, ordered by node ID and then by name |
| `not_asked` | array | a node summary of each node that [could not be asked](../mesh/services.md#nodes-that-could-not-be-asked) or whose services are left out, in [order of weight](#long-lists) |
| `not_asked_unlisted` | integer | how many nodes `not_asked` [leaves out](#long-lists) |
| `devices` | boolean | whether the search included device nodes |

The server MUST leave out of `services` every service whose name is [reserved](../runtime/identity.md#reserved-names), and every other [built-in service](../mesh/services.md#built-in-services).
The server MUST answer the request once every node that the search asks has answered or counts as one that could not be asked, and MUST NOT refuse it because some or all of them could not be.
Where the services found are too many for one answer, the server MUST include those of the nodes with the fewest first, and MUST count each node whose services are left out in `not_asked`.
However many nodes could not be asked, the server MUST NOT leave out services for the sake of naming them.
The server MUST refuse the request with `requirements_invalid` where `name` or a tag breaks the [name rules](../language/overview.md#names), or there are more than 16 tags.
A client MUST show the names and tags as the words of the node that offers the service, and MUST show the nodes in `not_asked` wherever it shows what was found.

> [!NOTE]
> A host uses its peers' built-in services by itself, so an operator has nothing to do with one that is found.
> A node that offers an absurd number of services would otherwise make the search fail for every other.

## Listing connections

`/mesh/connections/list` lists entries of the [connection log](../mesh/services.md#connection-log), that with the highest `connection_id` coming first.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `limit` | integer | no, default 100 | the most entries to return |
| `before` | integer | no | return only entries whose `connection_id` is less than this |
| `node` | string | no | return only connections with this node, which the host need not trust or know of |
| `service` | string | no | return only connections to a service of this name |
| `direction` | string | no | return only connections in this direction |
| `state` | string | no | return only connections in this state |
| `from` | string | no | return only connections that were open at or after this time |
| `to` | string | no | return only connections that opened before this time |

The server MUST return only entries that meet every condition given.
It MUST treat a `limit` below 1 as 1, and one above 500 as 500.
The result is an object with `connections`, an array of the entries below, and `more`, whether older entries meet the conditions.

| member | type | meaning |
| --- | --- | --- |
| `connection_id` | integer | the entry's number, higher than that of every entry made before it |
| `direction` | string | `"in"` to a service this host exposes, or `"out"` to a peer's |
| `node_id` | string | the other node |
| `mesh_name` | string | its mesh name |
| `description` | string or null | its description when the connection opened |
| `service` | string or null | the service's name, `null` where the host does not know it |
| `port` | integer | the service's port |
| `protocol` | string | `"tcp"` or `"udp"` |
| `state` | string | the state, from the table below |
| `reason` | string or null | why the connection was refused, from the second table below, and `null` for every other |
| `count` | integer | how many refusals the entry stands for, and 1 for every connection that opened |
| `opened_at` | string | when the connection opened, or was first refused |
| `closed_at` | string or null | when it closed, or was last refused, `null` while it is open and where that is not known |
| `bytes_sent` | integer or null | the bytes this host has sent to the other node, so far where the connection is open, and `null` where that is not known |
| `bytes_received` | integer or null | the bytes it has received from it, in the same way, and `null` where that is not known |

| `state` | meaning |
| --- | --- |
| `open` | it is open |
| `closed` | it has closed |
| `lost` | the mesh process stopped before it closed |
| `refused` | it never opened |

| `reason` | meaning |
| --- | --- |
| `not_offered` | the exposing node has no such service that the other node can use |
| `target_refused` | the service's target refused it |
| `target_unreachable` | the service's target could not be reached, or it had none |
| `node_unreachable` | the exposing node could not be reached, or did not answer in time |
| `not_understood` | the request asked for something that the exposing node's version does not know |
| `given_up` | the client stopped waiting, or for a connection to this host's service, the client's node did |

The server MUST refuse the request with `internal` while it cannot read the log, and MUST NOT answer as though there were no connections.

### Connection log export

A client that exports the connection log MUST write it as CSV, as [RFC 4180](https://www.rfc-editor.org/rfc/rfc4180) defines it, in UTF-8.
The first line MUST be the names of the members above in the order given there, and each further line one entry, with nothing for a `null`.
A client MUST write a `description` that begins with `=`, `+`, `-`, `@`, a tab or a carriage return with an apostrophe before it.
An export MUST hold every entry the log has that meets the conditions, however many there are.

> [!NOTE]
> A description is another node's own words, and a spreadsheet would run one that looks like a formula.

## Discarding an unreadable node

`/mesh/discard` takes no parameters, and has the host discard the keys and state it [cannot read](../mesh/process.md#unreadable-state) and begin a new [mesh of one](../mesh/joining.md#mesh-of-one).
The result is `{}`.
The server MUST refuse the request with `requirements_invalid` unless the `state` in `/mesh/status` is `unreadable`.

## Replacing the mesh process

`/mesh/process/replace` takes no parameters, and [replaces](../mesh/overview.md#mesh-process-lifetime) the running mesh process with the installed version, or starts it where it is not running.
The server MUST answer once the new mesh process answers the runtime.
Where it has not answered after 30 seconds, the server MUST refuse the request with `mesh_unavailable`, and `message` MUST say why where the runtime knows.
The result is `{ "version": <string> }`, the version now running.

> [!NOTE]
> The versions running and installed are in the [infrastructure status](status.md#infrastructure-status).

## Events

The server MUST emit the [mesh event](events.md#mesh-events) for each change made through these methods.
The server MUST NOT put the text of a ticket in an event, a log or an error message.
