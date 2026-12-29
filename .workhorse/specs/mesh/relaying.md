---
id: MRLY
---

# Mesh relaying

Applies to how [mesh nodes](overview.md#node) carry each other's traffic, and to how a node chooses the way its own traffic takes.

## Terminology

### Relay

A node that carries traffic between two others.

### Path

A way from one node to another, either direct or through one or more relays.

### Relay cost

A number each node gives itself for relaying, by which paths are compared.

## Relaying

A node that cannot reach a peer directly MUST reach it through relays where any path exists, through as many as are needed.
A relay MUST be able to read neither the contents of what it carries nor which [service](services.md) it is for.
Nodes MUST tell one another which peers they can reach, for others to find paths by, including those they have [no connection open](connections.md#open-connections) with but can open one to.
A relay MUST open the connections that a path through it needs.

Every node MUST relay by default.
An operator, or the holder of a device, MAY turn relaying off on their own node.
A device node MUST NOT relay over a mobile data connection unless its holder has turned that on.

Each node MAY limit the rate at which it relays, and MUST enforce its own limit.
The limit MUST count the [relayed packets](wire.md#relayed-packets) that the node passes on, each of them once, and MUST NOT count the node's own traffic to its peers.
A node at its limit MUST share it evenly between the pairs of nodes that have something to send through it, and MUST give what one pair leaves unused to the others.

> [!NOTE]
> One large transfer then cannot starve a facility's sync.
> A relay cannot see what it carries, so it has nothing but the pair to share by.
> A pair that holds a path only as a backup sends next to nothing, and so takes nothing from the others.

### Relay activity

A relay MUST know which two nodes each path through it joins, and MUST record how much it carries for each such pair.
Two nodes that hold a path open MUST tell each relay on it whether they are using the path or holding it as a [backup](#changing-paths).
The runtime MUST make available to operators each pair the host is relaying for, with the rate now, the amount over the last day, and whether the path is in use or a backup.
It MUST also make available the total rate at which the host is relaying.

> [!NOTE]
> An operator can then see who would be cut off by turning relaying off, and whether the host's limit is holding traffic back.

## Path choice

A path's cost MUST be the sum of the relay costs of the relays on it, together with what [measured quality](#measured-quality) adds.
The default relay costs are:

| node | relay cost |
| --- | --- |
| host node | 1 |
| device node | 100 |

A [Canopy node](joining.md#canopy-nodes) MUST give itself a relay cost of 10.

A node MUST count a relay's cost as no lower than the default for its kind of node, whatever that relay says.
A direct path has no relays, so its cost before measurement is 0.
A node MUST use the path of lowest cost, as far as the margin for [changing paths](#changing-paths) allows.
Between two host nodes, the opener of a connection MUST count a path on which it sends by one of its [excluded interfaces](process.md#excluded-interfaces), to an address that no operator of its own [gave](connections.md#finding-peers), as costing more than every other path, whatever their relay costs and measured quality.
The two ends of a connection MUST agree on which paths it uses.

> [!NOTE]
> A device is chosen only where no path of servers exists, short of a hundred of them.
> Canopy is reached over the internet, so a server closer by is chosen before it.
> A route over the host's tailnet that nobody asked for carries traffic only while there is no other, and gives way even to a relayed one.
> One that an operator gave the address for is compared as any other path is.
> A tailnet can itself carry traffic by way of a distant relay of its own, and the [delay](#measured-quality) that adds counts against the path.

### Measured quality

A node MUST measure the round-trip delay of each path it holds open, and the proportion of the packets sent over it that are lost.
It MUST add to the path's cost 1 for each 200 ms of that delay and 1 for each 2% of those packets, in proportion.
It MUST measure each [hop](wire.md#hop) it has in the same way, for the costs it [tells its peers](wire.md#routes).
For a path that it does not hold open, a node MUST go by the costs it has been told.
Every node MUST work these out in the same way, since the costs that several nodes measured are added together.
A node MUST smooth what it measures, so that a single sample out of keeping with the others does not change a path's cost.

> [!NOTE]
> A direct link that is barely working can then lose to a good relay.
> A direct path that loses 2% of its packets therefore costs what a clean path through one host does, which is near where the relayed path starts to carry more.
> What a relay drops for being over its limit is lost between one hop and the next, so only the ends of the path can measure it.
> The delays of a path's hops add up to about the delay of the whole path, and so do small losses, so a path that is open can be compared with one that is not.
> Smoothing also keeps a node from telling its peers of a change that the next sample takes back.

### Sharing paths

A node MAY spread its traffic over several paths whose costs are close to the lowest and whose delays are similar.
It MUST NOT spread traffic over a path that has a device node as a relay.

### Changing paths

While a node's connection with a peer carries an app's connection to a [service](services.md) over one path, the node MUST hold the next best path open as a backup where one exists.
It MUST open the backup as soon as the app's connection begins, without waiting for the path in use to fail.
It MUST NOT open a backup for anything else that the two nodes send each other, and MUST close one once there has been no app's connection for 5 minutes.
A node MUST notice that a path in use has stopped working, and MUST move the connections on it to the backup without closing them.
It SHOULD do so within one second.
A node MUST go on trying a direct path that has failed, and MUST move connections back to it once it works and costs less than the path in use by the margin below.
Where it can reach the peer directly and the peer cannot [add a direct path](wire.md#connections-over-several-paths) to the connection, the node MUST instead open a direct connection to that peer, and both ends MUST then begin on that connection everything they begin afterwards.
What is already open MUST go on through the relays until it ends.

A node MUST move its traffic from a path that works only to one that costs less by a margin.
The margin is of the node's own choosing, and MUST be wide enough that two paths of nearly equal cost do not trade places as what is measured changes.
The margin MUST NOT hold back a move off a path that has stopped working.

> [!NOTE]
> An app sees a pause, not a dropped connection.
> Two hosts with no app connected keep [one path](connections.md#open-connections) to each other, and look for another when it fails.
> An app that connects just then waits for the new path, and what the hosts had to tell each other goes on over it.
> The margin is each node's own because the node that [opened the connection](wire.md#connections-over-several-paths) chooses the paths for both ends, so no two nodes have to arrive at the same answer.
> A connection that an app holds open for a long time, such as one to a database, therefore stays on the relays until the app ends it, which is accepted because the alternative is cutting it.
