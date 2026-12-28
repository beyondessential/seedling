# Test cases: relaying through peers

Scenarios for automated tests. Unless a section says otherwise, they run in grove on its simulated network, whose links need a rate, a delay, a loss and a largest packet for this.

R10's own test cases list relaying more broadly. Once a case here covers one of those, tell R10 so that it can tick it.

What needs real hosts, a real poor link or somebody's judgement is among the card's manual test cases. A facility syncing through another when it loses its route to central is on R10.

## Finding paths

- [ ] In random meshes with random links going up and down, every node that some path leads to is found, no path names a node twice, and nodes stop sending routes once nothing changes (verifies spec: MWIR)
- [ ] A path of several hosts is chosen ahead of a shorter one through a device, and one through a host ahead of one through a Canopy node (verifies spec: MRLY)
- [ ] A node that says it relays for less than the default for its kind is counted at the default (verifies spec: MRLY)
- [ ] A direct link that loses more than 2% of its packets costs more than a clean path through one host, and one that loses less does not (verifies spec: MRLY)
- [ ] One delay far from the others does not change which path is used (verifies spec: MRLY)
- [ ] Packets sent to find how large a packet can be, which are lost by design, do not count as loss
- [ ] A small change in cost is not told to neighbours, and one of more than a tenth and more than 100 is (verifies spec: MWIR)
- [ ] A lost link is told to neighbours at once, and several other changes made within a second go together (verifies spec: MWIR)
- [ ] A device is told of routes to hosts and never of routes to other devices (verifies spec: MWIR)
- [ ] A node is never sent a route that goes through itself (verifies spec: MWIR)
- [ ] A route to a node that has just joined arrives before its admission does, and is used once the admission arrives (verifies spec: MWIR)
- [ ] When a node is removed, routes to it and through it stop being used at once (verifies spec: MWIR)
- [ ] A neighbour that disconnects takes its routes with it, and one that closed its connection for being out of use keeps them until it can't be reached (verifies spec: MWIR)
- [ ] A stream of routes that can't be decoded, has a map over 1 MiB, or adds up to more than 16 MiB is refused with its routes forgotten, and the connection goes on (verifies spec: MWIR)

## Opening a path

- [ ] Two hosts that can't reach each other connect through one relay, and through three in a row (verifies spec: MRLY)
- [ ] A host whose direct attempts go unanswered is connected through a relay within a few seconds, and not after the 30 seconds that a direct attempt takes to fail
- [ ] A relay with no connection open to the next node opens one for the path (verifies spec: MRLY)
- [ ] A path goes through a relay to a host behind address translation, which only ever opened connections outwards (verifies spec: MWIR)
- [ ] The node that asked is given the result and the node it came from, from each place along a path of three relays: relaying off, next node out of reach, next node not trusted, either end not trusted, link too small, too many paths (verifies spec: MWIR)
- [ ] After a refusal the next best path is tried at once, and the refused one only after a route it depends on changes or 30 seconds pass (verifies spec: MWIR)
- [ ] A relay that never answers is given up on after 10 seconds by the node that asked, and no relay gives up before it (verifies spec: MWIR)
- [ ] A request that names any node twice, or doesn't name the receiver after the start, is refused as not trusted (verifies spec: MWIR)
- [ ] Both ends of a path through three relays know every relay on it, in order (verifies spec: MSHM)
- [ ] A request or an answer that is malformed, or over 65,536 bytes, resets its stream and leaves the connection open (verifies spec: MWIR)
- [ ] A node that isn't trusted can't open a path through a relay (verifies spec: MWIR)

## Carrying traffic

- [ ] A transfer through three relays arrives whole, in both directions at once (verifies spec: MRLY)
- [ ] Nothing recorded at a relay, after it takes off its own link's encryption, shows the contents, the service or the stealth secret (verifies spec: MRLY)
- [ ] A relay that alters packets has them dropped at the far end, and the transfer still arrives whole (verifies spec: MESH)
- [ ] A packet with a number that no open path has, or with its QUIC bit clear, is dropped without a word (verifies spec: MWIR)
- [ ] A link that carries 1,247 bytes of UDP payload relays, and one that carries 1,246 refuses the path as too small (verifies spec: MWIR)
- [ ] With A to C relayed by B, and B to C relayed by A, cutting every direct link to C ends both and no packet goes round between A and B (verifies spec: MWIR)
- [ ] A relayed address is never remembered, announced, or reported as silent or as where this node is seen from (verifies spec: MWIR)
- [ ] Transfers through four relays with no loss all finish, over many seeds. One stalled in R10's testing and was never explained
- [ ] Nothing that another node sends about routes or paths, or as a relayed packet, makes a decoder panic, as fuzzing finds it (verifies spec: MWIR)
- [ ] Routes, requests, answers and relayed packets match the bytes worked out by hand from the spec (verifies spec: MWIR)

## Limits and turning relaying off

- [ ] A node at its limit relays no faster than it, counting each packet once however many directions are busy (verifies spec: MRLY)
- [ ] The node's own traffic to its peers runs at full speed while its relaying is at the limit (verifies spec: MRLY)
- [ ] One pair with many streams and another with one get equal shares, and when one stops the other takes the rest (verifies spec: MRLY)
- [ ] Pairs held only as backups don't take a share from one that is busy (verifies spec: MRLY)
- [ ] A limit that is set, changed or taken away during a transfer takes effect without cutting it
- [ ] Turning relaying off withdraws every route and closes every path, and the pair moves to another relay where there is one (verifies spec: MWIR)
- [ ] Turning it back on makes the node a relay again with no one reconnecting (verifies spec: MWIR)
- [ ] Removing either end of a path, or the next node on it, closes the path at each relay that removes it (verifies spec: MWIR)
- [ ] One path closing leaves the others through the same relay open

## Which connection is used

- [ ] Two hosts connected through a relay go on looking for a direct route, and begin new work on the direct connection once there is one (verifies spec: MWIR)
- [ ] What is open on the relayed connection finishes there, and the connection closes only after it (verifies spec: MRLY)
- [ ] Two hosts that connect to each other at the same moment settle on the same connection, whether both are direct, both relayed, or one of each (verifies spec: MWIR)
- [ ] The connection not chosen stays open while anything is in use on it, however long that is (verifies spec: MWIR)
- [ ] A relay doesn't close a connection that carries a path for others for being out of use (verifies spec: MCON)
- [ ] A new connection to a service begins on a direct connection ahead of a newer one through relays, from either end (verifies spec: MWIR)

## Several paths in one connection

These wait for the fix to `noq` issue 904.

- [ ] A connection whose first path closes before its handshake is confirmed goes on, as in the upstream case for 904
- [ ] A live transfer goes on over the backup within a second of the direct link being cut, with nothing lost and the connection never closed (verifies spec: MRLY)
- [ ] It moves back once the direct link works again, with no pause (verifies spec: MRLY)
- [ ] With no backup open, a cut direct path is replaced by the next best path without closing the connection (verifies spec: MWIR)
- [ ] The relay on the path in use stops, and the connection moves to another relay
- [ ] Both ends lose the direct path at the same moment and agree on which path is next (verifies spec: MRLY)
- [ ] A satellite link of 600 ms with uneven delays is never taken for dead while it works
- [ ] A backup opens as an app connects, stays while any app is connected, and closes 5 minutes after the last. Statements alone open none (verifies spec: MRLY)
- [ ] Each relay sees its path change from backup to in use as the ends change it (verifies spec: MWIR)
- [ ] Two paths of nearly equal cost don't trade places as measurements wander, and a dead path is left whatever the margin (verifies spec: MRLY)
- [ ] Where only the acceptor can reach the opener directly, it opens a direct connection after 30 seconds, and an app already connected stays on the relay (verifies spec: MWIR)
- [ ] Two neighbours that hold a relayed backup for each other still relay for a third node, over links of 1,252 bytes (verifies spec: MWIR)
- [ ] Paths between other nodes go over a connection with one path, and routes and services never go on it (verifies spec: MWIR)
- [ ] A change to the host's network leaves relayed paths that still work alone (verifies spec: MPRC)
- [ ] Where traffic is shared across paths, two of similar cost carry more than the better one alone, and none goes through a device (verifies spec: MRLY)

## The mesh process

These run real mesh processes in network namespaces, or its store with a clock that is given.

- [ ] Of three hosts, two that can't reach each other connect through the third, and each lists the other as relayed, with the relay named (verifies spec: MSHM)
- [ ] The third lists the pair once, with a rate that falls to 0 within 10 seconds of the traffic stopping, and drops it when the path closes (verifies spec: MSHM)
- [ ] The amount carried outlives a restart, loses at most 5 minutes when the process is killed, and leaves out what is over a day old (verifies spec: MPRC)
- [ ] Amounts that can't be saved don't stop the relaying, and are saved once they can be (verifies spec: MPRC)
- [ ] A mesh process that restarts while the daemon is stopped keeps to the limit, and keeps relaying off, as it was last told (verifies spec: MPRC)

## The daemon

- [ ] A new host relays, with no limit (verifies spec: MSHM)
- [ ] A host upgraded from a version without the setting relays, with no limit
- [ ] Setting only the limit leaves relaying as it was, and turning relaying off and on leaves the limit (verifies spec: MSHM)
- [ ] A limit of null takes the limit away, and one left out leaves it (verifies spec: MSHM)
- [ ] A limit of 0, a negative one, and a request with neither member are refused with `requirements_invalid`, and change nothing (verifies spec: MSHM)
- [ ] Both methods answer `mesh_unavailable` while the mesh process is out of reach, and a change is refused while the host is leaving its mesh (verifies spec: MSHM)
- [ ] A change emits one event with whether the host relays and its limit as they are afterwards, and with who made it (verifies spec: EVT)
- [ ] The setting is still there, and the mesh process is told it, after the daemon restarts (verifies spec: MPRC)
- [ ] A setting that can't be read is an error, and the mesh process goes on by what it was last told
- [ ] A mesh process too old to be told not to relay is replaced and not left relaying
- [ ] The configuration backup holds whether the host relays and its limit (verifies spec: BKP)

## The command line

- [ ] `mesh relaying` shows the rate against the limit where there is one and alone where there is none, and each pair with its use, rate and amount (verifies spec: CLI)
- [ ] `mesh relaying off` lists the pairs, says that one with no other path is cut off, and changes nothing without `--yes` (verifies spec: CLI)
- [ ] `mesh relaying limit 10` sets 10,000,000 bits per second, and `--clear` takes the limit away (verifies spec: CLI)
- [ ] `mesh nodes` names the relays a node is reached through, in order (verifies spec: CLI)

## The console

- [ ] The Mesh page shows the rate against the limit, the rate alone with no limit, and that relaying is off (verifies spec: UI)
- [ ] The pairs being relayed appear and go while the page stays open, with a backup marked as one, and the table isn't there when there are none (verifies spec: UI)
- [ ] A node reached through relays shows which, and is not shown as unreachable (verifies spec: UI)
- [ ] The limit takes a rate in Mbit/s, and clearing the field takes the limit away
- [ ] In `write` mode the limit can be set and relaying turned on, and turning it off needs `dangerous` mode (verifies spec: UI)
- [ ] Turning relaying off lists the pairs first, and cancelling leaves it on (verifies spec: MSHM)
