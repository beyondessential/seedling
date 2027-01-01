---
id: MPRC
---

# Mesh process control

Applies to the [mesh process](overview.md#mesh-process) as a program on a [host](../overview.md#host): what it keeps on disk, how the [runtime](../overview.md#runtime) directs it, and how one is replaced by another version.

## Terminology

### Mesh directory

The directory in which the mesh process keeps its keys and its state.

### Mesh state

Everything the mesh process has to remember between runs other than its [identity keys](identity.md#identity-keys): its [stealth secrets](connections.md#stealth-secrets), its [membership statements](trust.md#membership-statement), the [removals an operator has dismissed](trust.md#removing-a-host-node), the [remembered addresses](connections.md#finding-peers) and latest [announcement](wire.md#announcements) of each node it knows of, host nodes that were removed or have departed included, its [invites](joining.md#invites), its [counters](identity.md#counters), how long since it last heard from each node, whether each node's last connection was closed for being [out of use](connections.md#open-connections), how much it has [relayed](#relayed-amounts) in the last day, the [secret endings](wire.md#secret-endings) and statements of [unknown kinds](wire.md#unknown-kinds) it keeps, the [reports](#reports) the runtime has not taken, and what the runtime last [told it](#direction).

### State key

The key under which the secret parts of the mesh state are encrypted.

### Mesh state migration

A named change to the database that holds the mesh state, which each such database receives once.

### Control interface

The interface through which the runtime directs the mesh process.

### Excluded interface

One of the host's network interfaces that the runtime has told the mesh process the mesh does not use by itself.

## Mesh directory contents

The mesh directory MUST be the directory `mesh` in the [data directory](../runtime/actuation.md#data-directory), and MUST be closed to every user but the one the daemon runs as.

| file | holds |
| --- | --- |
| `<node ID>.key.sealed` or `<node ID>.key` | the identity key with that [node ID](identity.md#node-id), sealed or unsealed |
| `mesh.db` | the mesh state |
| `mesh.db.key.sealed` or `mesh.db.key` | the state key, sealed or unsealed |
| `connections.db` | the [connection log](services.md#connection-log) |
| `mesh.sock` | the [control interface](#control-interface) |

`<node ID>` is the node ID in its [text form](wire.md#keys-and-identifiers).

The state key MUST be 32 bytes drawn from a cryptographically secure random number generator.
The mesh process MUST keep the state key and each identity key under the rules for the runtime's [secret key](../runtime/secrets.md#secret-key), with the names above, and MUST [change their form](../runtime/secrets.md#changing-form) when the runtime tells it that the secret key's has changed.
The mesh process MUST protect every stealth secret in the mesh state, every statement that holds one, and the token of every invite with authenticated encryption under the state key.

> [!NOTE]
> The identity key cannot protect the state itself, since it is [only ever used to sign](identity.md#identity-keys).

Other than for [relayed amounts](#relayed-amounts), the mesh process MUST have saved a change to the mesh state durably before it acts on the change or tells another node or the runtime of it.
A change that cannot be saved MUST leave the mesh state as it was.

### Relayed amounts

The mesh process MUST save how much it has carried for each [pair of nodes it relays for](relaying.md#relay-activity) at least every 5 minutes while it is relaying, and when it stops.
It MUST discard what it carried more than a day ago.
A mesh process that cannot save these amounts MUST go on relaying.

> [!NOTE]
> Every other change is saved before it is acted on, which for these would mean a write for each packet.
> A mesh process that is killed can lose the last few minutes of them.

### Unreadable state

The runtime MUST record that the mesh process has begun a [mesh of one](joining.md#mesh-of-one), once it has.
A mesh process MUST begin a mesh of one by itself only where it finds no identity key and no mesh state, and the runtime has [told it](#direction) that there is no such record.
One that finds neither MUST wait to be told.

A mesh process that cannot read its mesh state, its state key or an identity key, or that finds one missing where it is not to begin a mesh of one, MUST NOT listen on the [mesh port](connections.md#mesh-port), send a [beacon](connections.md#beacons) or connect to any peer.
It MUST go on answering the runtime, and MUST tell it which file is missing or cannot be read.
The runtime MUST then hold a [`mesh_identity_unreadable`](../runtime/faults.md#mesh-faults) fault with that file as its subject, a missing file counting as one that cannot be read, as [identity keys](identity.md#identity-keys) requires.
The mesh process MUST begin a new mesh of one there, with a new identity key, only when an operator [asks for it](../interface/mesh.md#discarding-an-unreadable-node).

A mesh process MUST disregard a [statement](wire.md#signed-statement) in its mesh state that is as it was written and that it would disregard if a peer had sent it.
It MUST leave such a statement where it is, unless another takes its place.
Where it cannot tell such a statement from a damaged one, or one of the node's own identities signed it, the mesh state is one that it cannot read.

> [!NOTE]
> An older version can have kept a statement that it could not check, such as one by a signer whose key is of an algorithm that it did not know, and the version that can check it may find that it was never good.
> A node that passed over what it had signed itself could go back to trusting a node that it has removed.

### Mesh state migrations

The mesh process MUST carry [mesh state migrations](#mesh-state-migration) of its own, and MUST apply and record them in `mesh.db` under the rules for the runtime's [database migrations](../runtime/infrastructure.md#database-migrations), with the mesh process in place of the runtime.
Where it cannot read its record of the migrations that `mesh.db` has received, or a mesh state migration fails because `mesh.db` is damaged, the mesh state is one it [cannot read](#unreadable-state).

The mesh state is unusable while a mesh state migration fails for any other reason, or while those rules have a released build refuse one that it does not carry.
A mesh process whose state is unusable MUST go on answering the runtime, and MUST tell it the error that those rules call for.
It MUST NOT listen on the [mesh port](connections.md#mesh-port), send a [beacon](connections.md#beacons) or connect to any peer, and MUST keep its keys and state as they are.
The runtime MUST then hold a [`mesh_state_unusable`](../runtime/faults.md#mesh-faults) fault.

> [!NOTE]
> An unusable state is undamaged, and the version of Seedling that it belongs to can go on with it.
> Discarding it would lose the node's identity for nothing, so only an [unreadable](#unreadable-state) one can be discarded.
>
> A mesh process that did not start could only be reported as out of reach, without the reason.

### Connection log storage

The connection log is not part of the mesh state, and the mesh process MUST go on without it where `connections.db` is missing, unreadable or cannot be written.
The mesh process MUST begin a new log where the file is missing, and MUST leave a file that it cannot read as it is.
It MUST bring the file up to date under the rules for [mesh state migrations](#mesh-state-migrations), and MUST treat a file for which one fails, or that a released build has to refuse, as one it cannot read.
While it cannot read or write the log, the mesh process MUST try again at least every 5 minutes, and MUST tell the runtime why it cannot.
Discarding the mesh state, or leaving the mesh, MUST NOT discard the connection log.

The mesh process MUST give the runtime, when asked, the entries that have [ended](services.md#connection-log) and that it has not marked as backed up, and MUST mark those the runtime then tells it a successful backup holds.
It MUST NOT mark an entry of one log for being told of an entry of another, as where a new log was begun between.
It MUST tell the runtime of each time it discards entries for want of space that are not marked, with the times at which the oldest and newest of them opened, and MUST keep that until the runtime has taken it.

> [!NOTE]
> A damaged log costs the host its record of connections and not its place in the mesh.
> An operator who moves the damaged file away has the log begin again, with the old one kept.

## Direction

The mesh process MUST offer the control interface as a local socket in the mesh directory, and MUST refuse a connection to it from a process of any user but its own.
Each request and response on it MUST have the form of a [control request](../interface/wire.md#control-requests) and its response.
Where an operator asked for what a request does, the request MUST carry that operator as its [actor](../interface/wire.md#actor-attribution).
The mesh process MUST NOT act on the actor of a request, other than to give it back in the [reports](#reports) of what the request did.

Each time the runtime connects to the mesh process, and whenever any of it changes, the runtime MUST tell the mesh process the whole of the following:

- the host's [description](addresses.md#descriptions);
- the [DNS names](connections.md#finding-peers) the host announces;
- the further addresses an operator has given for each [peer](overview.md#peer);
- whether the host [relays](relaying.md#relaying), and the limit on how fast;
- whether keys are to be kept sealed;
- whether it has a record of a mesh of one having been [begun](#unreadable-state);
- the host's [excluded interfaces](#excluded-interface), and which [network](#excluded-interfaces) each is of;
- the [exposed services](services.md#exposed-services), each with the addresses and ports its traffic goes to and whether they are outside the host, or that it has no target;
- the [links](services.md#links), each as a node ID, a port and a protocol.

The mesh process MUST keep what it was last told, and MUST go on by it while the runtime is away.
The runtime MUST NOT tell the mesh process anything while it cannot read one of these, and MUST NOT present what it could not read as empty.
While it cannot read the exposed services, the runtime MUST hold a [`mesh_services_unreadable`](../runtime/faults.md#mesh-faults) fault.

### Excluded interfaces

The runtime MUST exclude the interfaces that are its own, made for containers, among them the [NAT64 translator's](../runtime/nat64.md#translator) and [the one that carries the traffic of mesh services](../platform/linux.md#network-interfaces), and the interface that holds the host's tailnet addresses, which the [Linux platform](../platform/linux.md#tailnet-interface) settles how to recognise.
It MUST NOT exclude any other.
While the Tailscale daemon cannot be asked for the host's tailnet addresses, the runtime MUST go by what the Linux platform settles for that time.
The runtime MUST NOT count the excluded interfaces as something it [cannot read](#direction) during that time.
An excluded interface is of one of two networks: Tailscale, for the interface that holds the host's tailnet addresses, or the host's own containers, for any other.
The mesh process MUST treat every excluded interface alike, whichever network it is of, other than in naming that network.
Where an address is left out or refused because of an excluded interface, whatever tells an operator so MUST name the network.

The mesh process MUST NOT send a beacon on an excluded interface, answer one that arrives there, or [announce](wire.md#announcements) an address that is on one.
It MUST leave excluded interfaces out when it [tries a peer's addresses](connections.md#finding-peers) and when it [learns its own](connections.md#learned-addresses), as those sections set out.
It MUST accept a connection that arrives on an excluded interface as it would on any other.

When the excluded interfaces change, the mesh process MUST go by the new ones without restarting.
It MUST keep the connections it has open, and MUST use one that runs over an excluded interface as it does any other.

> [!NOTE]
> A beacon on a pod network would reach the host's own containers, and an address there means nothing to another host.
>
> The tailnet is how administrators reach a host, and the mesh is how applications reach each other.
> Two hosts that connected over the tailnet by themselves would hide that the mesh port is blocked on the route meant for it.
> An operator who wants the tailnet used gives the peer's address on it.
>
> A VPN that an operator set up as the route between two sites is that route, so the mesh uses it as it does any other network.
>
> An operator knows what to do about Tailscale, or about a clash with the containers, once told which of the two it is.
> Wording that covers both tells them neither.
>
> A host opens a connection over the tailnet by itself only where it could not tell the route.
> One that runs there otherwise was opened by the other host, or its route changed while it was open.
> Each of them works, and where the tailnet is the only route, cutting one would cut the two hosts off from each other.
> Once it closes, the host's next attempt leaves the address out again.
>
> Where the tailnet is the only route between two hosts, giving the address on one that leaves it out is enough, since the other accepts the connection.

### Reports

The mesh process MUST report to the runtime each change that the runtime emits an [event](../interface/events.md#mesh-events) for, including those made while the runtime was away.
It MUST save each report together with the change it is of, and MUST keep it in the mesh state until the runtime has taken it.
The runtime MUST have recorded the event a report asks for before it takes the report.
An event recorded from a report MUST carry the actor of the request that made the change, and none where no request did.

The mesh process MUST tell the runtime which conditions it finds that the runtime holds a fault for, whether a [mesh fault](../runtime/faults.md#mesh-faults) or that a [link is refused](services.md#links), as they stand each time the runtime connects to it and whenever they change.
While the runtime cannot reach the mesh process, it MUST leave each fault for a condition that the mesh process finds as it was.
It MUST go on filing and clearing those for conditions it finds itself.
Where there are more of one condition than an answer has room for, the mesh process MUST say how many it has left out, those that matter [least](../interface/mesh.md#long-lists) being left out first.
The runtime MUST then leave as it was each fault for that condition that the mesh process does not name.

> [!NOTE]
> Another host can redeem a ticket while the daemon is being upgraded, and the audit log is to show it all the same.
> A mesh process that cannot be asked has not said that a fault is over.

## Network changes

When the host's addresses or network interfaces change, the mesh process MUST go on without restarting.
It MUST keep each connection that still works, connect again to each peer whose connection does not, and [announce](connections.md#finding-peers) its new addresses.

## Versions

The mesh process MUST tell the runtime its own version, and the revision of the control interface it offers, before the runtime directs it.
Whenever the runtime asks, the mesh process MUST also tell it which libraries it uses have been replaced on the host since it started.
Where the mesh process cannot tell, it MUST say so rather than that there are none.

Each release of Seedling MUST be able to direct the mesh process of the release before it.
A mesh process MUST ignore a member of a request that it does not know, and the runtime MUST ignore a member of a response that it does not know.

Where the running mesh process is of a revision that the runtime cannot direct, the runtime MUST replace it with the installed one, without an operator asking.
Otherwise the runtime MUST replace a running mesh process of another version only when an operator [asks for it](../interface/mesh.md#replacing-the-mesh-process).
A mesh process that stops and is started again MUST be started from the installed version.

> [!NOTE]
> A host that skips releases, or goes back to an earlier one, can be left with a mesh process its daemon cannot speak to.
> Leaving it running would leave the operator with a mesh they can neither see nor change.
