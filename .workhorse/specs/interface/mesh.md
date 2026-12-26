---
id: MSHM
---

# Mesh management

Applies to the [Operator Interface](../overview.md#operator-interface) methods by which an operator sees the [mesh](../overview.md#mesh) their [host](../overview.md#host) is in, admits other hosts to it, joins and leaves one, and decides whom the host trusts.

## Shared forms

A node is named by its [node ID](../mesh/identity.md#node-id), in its [text form](../mesh/wire.md#keys-and-identifiers).
Wherever a request takes a node ID, the server MUST also take the node's [mesh name](../mesh/addresses.md#mesh-names).
A statement is named by its [statement ID](../mesh/wire.md#statement-id), in its text form.
Timestamps are [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) strings.

A [node type](../mesh/overview.md#node-type) is one of `host_signer`, `host_member`, `device_signer` and `device_member`.

An address is an IP address, or an IP address and a UDP port written as `<IPv4 address>:<port>` or `[<IPv6 address>]:<port>`.
Wherever a request takes an address, the server MUST also take a [DNS name](../mesh/connections.md#finding-peers), with or without a port in the same form.
An address or name given without a port has the [mesh port](../mesh/connections.md#mesh-port).
The server MUST refuse with `requirements_invalid` an address or name that a node may not [announce](../mesh/wire.md#announcements).

A node summary is an object with these members, which every object below that describes a node carries:

| member | type | meaning |
| --- | --- | --- |
| `node_id` | string | the node's node ID |
| `mesh_name` | string | the node's mesh name |
| `description` | string or null | the node's own [description](../mesh/addresses.md#descriptions), `null` where it has none or the host does not know it |
| `node_type` | string or null | the node's type, `null` where the host holds no approval of it |
| `dormant` | boolean | whether the node is [dormant](../mesh/trust.md#dormant-node) |

## Refusals

The server MUST answer every method here, other than `/mesh/status` and `/mesh/process/replace`, with `mesh_unavailable` while the runtime cannot reach the [mesh process](../mesh/overview.md#mesh-process).
While the mesh process [cannot read its keys or state](../mesh/process.md#unreadable-state), the server MUST do the same for every method but `/mesh/status`, `/mesh/discard` and `/mesh/process/replace`.
The server MUST refuse with `mesh_refused` a request for what the [node type](../mesh/overview.md#node-types) of the host's [primary identity](../mesh/identity.md#primary-identity) does not allow.
Wherever this spec speaks of a host signer or a host member, it is by the primary identity's type.
It MUST refuse with `not_found` a node, statement, invite or identity that the host does not hold.
While the host is [changing mesh](../mesh/joining.md#joining-two-hosts), it MUST refuse with `mesh_refused` every request that would change anything but the host's description.

## Status

`/mesh/status` takes no parameters and returns the host's own place in its mesh.

| member | type | meaning |
| --- | --- | --- |
| `state` | string | `running`, `unreadable` while the mesh process cannot read its keys or state, or `unavailable` while the runtime cannot reach it |
| `problem` | string or null | what is wrong, naming the file where one is at fault, `null` while `state` is `running` |
| `mesh_id` | string or null | the [mesh ID](../mesh/joining.md#mesh-id) |
| `alone` | boolean or null | whether the host is in a [mesh of one](../mesh/joining.md#mesh-of-one), trusting no other node |
| `description` | string or null | the host's description |
| `node_type` | string or null | the node type of the host's primary identity |
| `identities` | array or null | the host's [identities](../mesh/identity.md#several-identities), the primary one first, each with `node_id`, `mesh_name`, `mesh_address`, `node_type` and `primary`, a boolean |
| `addresses` | array or null | each address the host [announces](../mesh/connections.md#finding-peers), with `address`, `learned`, a boolean that is true for a [learned address](../mesh/connections.md#learned-addresses), and `seen_at`, when a learned address was last seen, `null` for the host's own |
| `names` | array or null | the [DNS names](../mesh/connections.md#finding-peers) an operator gave the host to announce |
| `secret_behind` | array or null | a node summary of each node not known to hold the current [stealth secret](../mesh/connections.md#rotation), empty where no other secret is accepted |
| `former_secrets` | integer or null | how many former stealth secrets the host still accepts |

Every member but `state`, `problem` and `description` MUST be `null` unless `state` is `running`.
`description` MUST be null only where the host has none.
The result MUST NOT carry a stealth secret or a key.

## Listing nodes

`/mesh/nodes/list` takes no parameters and returns an array of every node the host trusts other than its own identities, ordered by node ID.
Each entry is a node summary that also has these members.

| member | type | meaning |
| --- | --- | --- |
| `mesh_address` | string | the node's [mesh address](../mesh/addresses.md#mesh-address) |
| `route` | string | `direct` while a connection with the node is open, `idle` while none is because the last was closed for being [out of use](../mesh/connections.md#open-connections) and the host has not failed to reach the node since, otherwise `none` |
| `last_connected_at` | string or null | when a connection with the node was last open, `null` where none has been |
| `last_heard_at` | string or null | when the host last [heard from](../mesh/trust.md#nodes-not-heard-from) the node, `null` where it has received no announcement by it |
| `admitted_by` | object or null | a node summary of the signer that [admitted](../mesh/trust.md#approvals) it, `null` for the node that began the mesh |
| `admitted_by_distrusted` | boolean | whether the host [distrusts](../mesh/trust.md#nodes-let-in-by-a-distrusted-signer) that signer, or one that the line of admissions above it leads through |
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

## Issuing an invite

`/mesh/invites/issue` issues a [ticket](../mesh/joining.md#invites).

| member | type | required | meaning |
| --- | --- | --- | --- |
| `node_type` | string | no, default `host_signer` | the node type the ticket admits, `host_signer` or `host_member` |
| `addresses` | array of string | no | further addresses to put in the ticket, ahead of those the host [announces](../mesh/joining.md#invites) |
| `days` | integer | no, default 1 | how many days the ticket [lasts](../mesh/joining.md#invites), from 1 to 30 |

The result is an [invite entry](#listing-invites) that also has `ticket`, the [ticket's text](../mesh/wire.md#tickets), and `may_move`, a boolean that is true where the host is in a mesh of one and [may join the other host's mesh](../mesh/joining.md#joining-two-hosts).
The server MUST NOT return the ticket's text again.
The server MUST refuse the request with `requirements_invalid` where the ticket would have no address or name in it, and where `days` is outside 1 to 30.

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

An invite issued in a mesh the host is no longer in is cancelled.

## Cancelling an invite

`/mesh/invites/cancel` takes `invite_id`, a string, and [cancels](../mesh/joining.md#invites) the invite.
The result is `{}`.

## Joining

`/mesh/join` [redeems a ticket](../mesh/joining.md#joining-two-hosts) that another host issued.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `ticket` | string | yes | the ticket |
| `admit_as` | string | no, default `host_signer` | the node type to give the other host where it is the one that changes mesh, `host_signer` or `host_member` |

The result is an object with these members:

| member | type | meaning |
| --- | --- | --- |
| `outcome` | string | `joined` where this host changed mesh, `admitted` where the other did, and `renewed` where both were in the same mesh already |
| `mesh_id` | string | the ID of the mesh both hosts are in |
| `node` | object | a node summary of the other host |

The server MUST answer the request once the join has finished or failed.
It MUST refuse a ticket it [cannot read](../mesh/wire.md#tickets), or that names one of the host's own identities, with `requirements_invalid`.
It MUST refuse the request with `mesh_refused` where the other host or this one [refuses the join](../mesh/wire.md#admission-request), and `message` MUST say which host refused and why.
It MUST refuse the request with `mesh_unreachable` where no address in the ticket answers, or the exchange is cut off.
The `message` of a `mesh_unreachable` refusal MUST name the addresses tried and the port and protocol a firewall has to allow, and MUST say that a ticket which has expired or been used or cancelled gets no answer either.

> [!NOTE]
> A node [gives no sign of being there](../mesh/connections.md#hiding) to someone whose stealth secret it no longer accepts, so the two cases look the same from here.

## Reviewing a removal

`/mesh/distrust/review` returns what follows from [distrusting](../mesh/trust.md#distrust-entries) a node, and changes nothing.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `node` | string | one of `node` or `statement_id` | a node to distrust |
| `statement_id` | string | one of `node` or `statement_id` | a distrust entry that is `pending` or `dismissed`, to be [confirmed](#confirming-and-dismissing) |
| `undo` | array of string | no | the statement IDs, from `entries`, of those that are not to stay in force |
| `keep` | array of string | no | the nodes, from `let_in`, whose [approval by the node concerned is to go on counting](../mesh/trust.md#approvals-by-a-distrusted-signer) |
| `approve` | array of string | no | the nodes, from `let_in`, to approve again |
| `also_distrust` | array of string | no | the nodes, from `let_in`, to distrust as well |

`undo`, `keep`, `approve` and `also_distrust` are the operator's choices, and the result MUST show what would follow with those choices made.
The server MUST refuse with `requirements_invalid` a choice that names what the result would not hold, one that gives a node in more than one of `keep`, `approve` and `also_distrust`, one that keeps an approval the result shows the entry may not keep, and one that undoes an entry which another entry, whether one the host applies or the one being confirmed, keeps in force.
The server MUST refuse `keep` with `requirements_invalid` where the request gives `statement_id`, since the signer of that entry chose what it keeps.

The result is an object with these members:

| member | type | meaning |
| --- | --- | --- |
| `review` | string | a value that stands for the choices made and what this result shows |
| `node` | object | a node summary of the node concerned |
| `let_in` | array | each node other than the host's own identities that the node concerned [let in](../mesh/trust.md#nodes-let-in-by-a-distrusted-signer), as a node summary with the members below |
| `entries` | array | each [distrust entry](../mesh/trust.md#entries-by-a-distrusted-signer) that the host holds by the node concerned or by a node in `also_distrust`, as an object with the members below |

| member of a `let_in` entry | type | meaning |
| --- | --- | --- |
| `trusted_after` | boolean | whether the host would still trust the node |
| `through` | array | a node summary of each signer whose approval would keep it trusted |
| `kept` | boolean | whether the entry keeps the approval of it by the node concerned |
| `may_keep` | boolean | whether that approval may be kept, which it may only where the host holds it and the entry is this operator's to sign |
| `may_approve` | boolean | whether the host may approve it again |

| member of an `entries` entry | type | meaning |
| --- | --- | --- |
| `statement_id` | string | the entry's statement ID |
| `node` | object | a node summary of the node it is against |
| `signer` | object | a node summary of the node that signed it |
| `in_force_now` | boolean | whether the host applies it now |
| `in_force_after` | boolean | whether the host would apply it afterwards |

> [!NOTE]
> Approving one node again, keeping its approval, or distrusting another, can change whether the nodes it let in are still trusted, so a client asks again as the operator chooses.
> A second entry against a node the host already distrusts awaits an operator only where it would [bring back into force](../mesh/trust.md#distrust-entries) an entry that is not in force now, or stop an approval counting that counts now, and those are the ones to look at.

## Distrusting a node

`/mesh/distrust/add` signs and applies a [distrust entry](../mesh/trust.md#distrust-entries).

| member | type | required | meaning |
| --- | --- | --- | --- |
| `node` | string | yes | the node to distrust |
| `review` | string | yes | the `review` that [`/mesh/distrust/review`](#reviewing-a-removal) gave for it with the same choices |
| `undo`, `keep`, `approve`, `also_distrust` | array of string | no | the choices, as the review takes them |

The result is `{ "statement_id": <string> }`.
The server MUST refuse the request with `requirements_invalid`, changing nothing, where the review with the same choices would now show anything different, and `message` MUST say that it has to be reviewed again.
The server MUST make every approval and distrust entry the request asks for together with the one against `node`, or none of them.
It MUST refuse with `requirements_invalid` a request against one of the host's own identities.

> [!NOTE]
> A statement can arrive between the operator looking and deciding, and would otherwise stay in force without ever having been shown.
> Making everything at once means that a node being kept is trusted throughout, and keeps its connections.

## Statements

`/mesh/statements/list` takes no parameters and returns an array of the distrust entries the host holds, those awaiting an operator first.

| member | type | meaning |
| --- | --- | --- |
| `statement_id` | string | the entry's statement ID |
| `node` | object | a node summary of the node it is against |
| `signer` | object | a node summary of the node that signed it |
| `state` | string | the entry's state, from the table below |
| `applied_by` | array | for an entry against a host node, a node summary of each host node known to have [applied it](../mesh/trust.md#distrust-entries) |

| `state` | meaning |
| --- | --- |
| `pending` | it awaits confirmation by an operator of this host |
| `applied` | the host applies it |
| `dismissed` | an operator of this host dismissed it |
| `against_self` | it is against one of this host's own identities |
| `disregarded` | the host does not apply it, since the host [distrusts its signer](../mesh/trust.md#entries-by-a-distrusted-signer) |

The server MUST leave out an entry that the host [disregards](../mesh/trust.md#distrust-entries) because its signer may not make it.

### Confirming and dismissing

`/mesh/statements/confirm` applies an entry whose state is `pending` or `dismissed`.
It takes `statement_id`, and `review`, `undo`, `approve` and `also_distrust` as `/mesh/distrust/add` does, and the same rules apply to them.
It does not take `keep`, since the signer of the entry chose which approvals it keeps.
`/mesh/statements/dismiss` takes `statement_id` and dismisses an entry whose state is `pending`.

The result of each is `{}`.
The server MUST refuse either with `requirements_invalid` for an entry in any other state.

## Leaving

`/mesh/leave` takes no parameters and makes the host [leave its mesh](../mesh/joining.md#leaving), whether or not any peer can be reached.
The result is an object with this member:

| member | type | meaning |
| --- | --- | --- |
| `told` | array or null | a node summary of each peer that received the host's [departure](../mesh/trust.md#departure), `null` where the host [announces none](../mesh/identity.md#shared-identities) |

The host MUST wait for its peers to receive the departure for no more than 30 seconds before it leaves.
Where `told` is empty, a client MUST tell the operator that no other host knows the node has left, and that they will go on listing it as one they cannot reach.
A client MUST NOT suggest [distrusting](#distrusting-a-node) a node because it has left.

> [!NOTE]
> The key that signed the departure is gone once the host has left, so the departure cannot be announced later.
> One peer is enough, since each passes it on.
> A node that has left is not a node to be wary of: its approvals [go on counting](../mesh/trust.md#departure), where distrusting it would cut off the nodes it let in, and its host can join again as a new node.

The server MUST refuse the request with `requirements_invalid` while the host is in a mesh of one.

## Rotating the stealth secret

`/mesh/secret/rotate` takes no parameters and [rotates](../mesh/connections.md#rotation) the mesh's stealth secret.
The result is `{}`.

`/mesh/secret/end-former` takes no parameters and [ends the former stealth secrets](../mesh/connections.md#rotation) the host still accepts.
The result is `{ "ended": <integer> }`, how many it ended.
The server MUST refuse the request with `requirements_invalid` where the host accepts no former secret.
A client MUST show the operator the `secret_behind` nodes from the [status](#status) first, and MUST tell them that a node which has not received the current secret by then can return only with a new [invite](../mesh/joining.md#invites).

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
`/mesh/identities/add` MUST refuse a ticket for another mesh with `mesh_refused`, and MUST then keep nothing of the new identity.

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
