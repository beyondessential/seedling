# Plan: relaying through peers

R10's specs hold what relaying does, in Mesh relaying (MRLY) and the console's Mesh page. This card adds what they left open: the formats under Relaying in Mesh wire formats (MWIR), the operator's methods in Mesh management (MSHM), what the mesh process keeps and is told (MPRC), an event and the commands. The Nested QUIC section of R10's plan has the measurements behind it.

## Blocked on `noq`

Checked on 28 December 2026: upstream issues 904 and 807 are both still open, and 1.7.0 is the newest release. Multipath stays off until both are fixed in a release. Everything up to the paths of one connection can be built before then: routes, opening a path, carrying packets, limits, and what the operator sees.

- [ ] Check 904 and 807 again before turning multipath on

## Decisions from drafting the specs

- **Routes are each node's word to its neighbours, unsigned.** A signed statement passed through the whole mesh was the alternative. An ML-DSA signature is over 3 KB and a link can go up and down often, while a route is well under 100 bytes. A node that lies gains only traffic it cannot read.
- **A route names its relays,** so it can't go in a circle, and each node can check the cost against the default for each kind of node.
- **A device is told only of routes to host nodes.** Phones coming and going at a busy node would otherwise wake every other phone.
- **The node that starts a path names every relay on it,** and each link carries relayed packets directly. If a link could itself be a relayed path, each crossing would add a layer of encryption, and a path could lead back into itself.
- **A path's number is the stream ID of its stream,** as F12 numbers UDP connections, so there is nothing to allocate.
- **The opener of a connection chooses its paths,** and the acceptor follows the path status that QUIC multipath already carries. `noq` does not copy a status to the other end by itself.
- **Relayed amounts are saved every 5 minutes,** and are the one part of the mesh state not saved before it is acted on.
- **"Turn off" is inside the relaying dialog,** since R10's Mesh page has only an edit button there. It needs the `dangerous` mode while the rest of the dialog needs `write`. While relaying is off, the row says "Off" and its button turns it on.
- **A link's quality costs 1 for each 200 ms of round trip and 1 for each 2% of packets lost,** in proportion, which R10 settled. Loss weighs that much because a link losing 1% carries about as much as a clean path through one relay, so the two change places a little above 1%. Loss above 2% was never measured, so the weight is a starting point. Keep the formula in one place in grove, since retuning it means every node agreeing at once.
- **Measurements are smoothed, and a move to a cheaper path needs a margin.** Without the margin, two paths of nearly equal cost trade places with each sample, and each change is told to the neighbours. The margin is each node's own, because the node that opened a connection chooses the paths for both ends, so no two nodes have to arrive at the same answer.

- **A host relays without a limit until an operator sets one,** which R10 confirmed. A default would throttle a site at the moment it has lost its route, with nobody having chosen it. The console and the CLI therefore show the rate against a limit only where there is one, and the methods take and report no limit as null. The 10 Mbit/s in R10's Mesh page mockups is a limit an operator has set, not a default.

- **A direct connection where the peer cannot add a direct path,** which R10 agreed to. Only the end that opened a QUIC connection can add a path to it, so where the other end is the one that can reach it directly, that end opens a direct connection. Both ends begin everything afterwards on it, in both directions, and the relayed connection closes once nothing on it is in use. What is already open finishes over the relays, so a connection an app holds open for a long time stays there until the app ends it. That cost is accepted because the alternative is cutting it.
- **Two connections between the same nodes are settled by one rule on both ends:** a direct path first, then the lower opener's node ID, then the newest. grove now closes the older after 30 seconds whether or not it is in use, which would cut live connections once there are relays, so `needless` in `crates/grove/src/node/finding.rs` has to change.
- **A backup path is held only while an app is connected,** which R10 settled. It is there so that an app sees a pause and not a dropped connection, and statements can wait for whatever path comes next. If every pair of hosts always held one, a mesh of 20 hosts would have up to 190, most of them through one relay. It is kept for 5 minutes after the last app's connection, as a phone's connection is, so that short requests don't open and close one each time.
- **An open path is measured from end to end,** and one that is not open goes by the sum of what each node was told. A relay at its limit drops packets between two hops, where only the ends can notice.
- **A route to a node not trusted yet is held and judged again,** since it is sent once and can arrive before the admission does.
- **Don't build on `noq`'s NAT traversal extension.** It is not a standard and has not been tried. R10 has recorded it as worth looking at for the research card on replacing the mesh process with no connection dropped, which meets the same limit.

## Asked of R10

Assumed as below until R10 answers.

- **How a limit is shared between pairs.** Assumed: evenly between those that have something to send, with what one does not use going to the others.

Also raised there: beacons stop once a local peer is reached through a relay, which is Mesh connections' to change.

## Shared with F12

F12 is being built at the same time and changes the same table of streams. It has stream kinds 6 to 9 and datagram kinds 1 and 2, so this card has stream kinds 10 and 11 and datagram kind 3.

- [ ] When both are on R10's branch, keep one statement that every node offers to receive QUIC datagrams, and one table of datagram kinds
- [ ] Merge the two drafts' borrowed terms for QUIC datagrams and stream IDs, which are the same

## To settle when planning the build

- [ ] Whether `noq` can keep relayed packets on the direct path of a connection that has several. If not, neighbours need a second connection for them, with multipath off
- [ ] How long a path is silent before it is given up. In testing, 400 ms gave a pause of 0.9 s, but a satellite link can take longer than that to answer, so it has to follow the measured delay
- [ ] BBR3 everywhere, or only on links that lose packets
- [ ] The nested transfer that stalled in testing and was never explained
- [ ] Sharing traffic across paths, which was not tested properly

## Documents to change with the build

- [ ] `docs/threat-model.md`: relaying in T10 and in the mesh mitigations, which now say it is not covered. What a relay learns (which two nodes, how much and when), what it can do (drop or delay), and what a node that lies about its routes gains
- [ ] `docs/deploying.md`: relaying is on by default, limiting it, and what turning it off does
- [ ] `docs/networking.md`: paths through relays
