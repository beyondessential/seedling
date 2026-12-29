# Relaying, second part: backup paths and moving live connections

For the work card "Backup paths, and live mesh connections moved between paths without closing". It was the second half of #G12's plan, kept here because that plan is removed when #G12 merges. #G12 builds the first half, with one path for each connection. The behaviour is in Mesh relaying (MRLY), Mesh wire formats (MWIR), Mesh management (MSHM) and Mesh process (MPRC). The measurements are under Nested QUIC in [R10's plan](plan.md#moving-a-live-connection).

## Blocked on `noq`

It starts once a `noq` release fixes upstream issue 904, a panic when the first path closes before the handshake is confirmed. On 29 December 2026 it was open, and 1.7.0 was the newest release. R10 watches it.

Issue 807 doesn't hold this up. It panics only where a node's own configuration turns ACK frequency on, which grove never does, and nothing the other end sends can reach it. ACK frequency has to stay off until 807 is fixed as well.

If the release also has upstream pull request 936, the wrapper in grove's `transport/congestion.rs` comes out in the same change, for the reason in [Transport library](plan.md#transport-library).

## Nodes from before and after this work

MWIR has a node take any connection whose opener did not offer multipath to be a hop connection, which carries relayed packets and no routes or services. #G12 offers multipath on none, so a node with this work would take every connection from a node without it to be a hop connection, and the two could not work together. No release has the mesh, so nothing is needed while that stays so. If R10's work is to be released before this, settle with Félix first how the two get along.

## What #H12 left for this work

#H12 merged on 29 December 2026 and leaves the host's tailnet out of what the mesh uses by itself. Two of its requirements need several paths in one connection:

- **An excluded connection moves to a proper path without closing** (Mesh process control, under Excluded interfaces). Until this work, grove opens a second connection by a proper route and closes the excluded one once nothing on it is in use. With multipath, the proper path is added to the same connection, and whether the connection is excluded is judged again each time its traffic moves to another path.
- **An unasked path over an excluded interface costs more than every other path between two hosts** (Mesh relaying, under Path choice), relayed ones included. The opener judges this for both ends, as it chooses their paths.

Félix settled on 29 December 2026 that **only the end that opens a connection judges whether it is excluded.** The acceptor takes it as it would any other, and raises no fault for it. A host never opens a connection by an excluded interface unless its operator gave the address, so one that arrives there was asked for at the other end, or the other end does not exclude that route. Giving the address on one server is therefore enough. The two ends need not tell each other anything, and a connection becomes excluded only where its opener's routes, interfaces or given addresses change under it, or where the opener could not tell the route when it tried. #G12 changes the specs and grove to match.

The check is in `crates/grove/src/node/excluding.rs`, and `is_excluded` on the node's state answers it for a connection. It goes by the connection's remote address, so a connection with several paths needs it for each path.

## Decisions already made

- **Relayed packets get a direct connection of their own between neighbours,** the hop connection, with multipath off. `noq` sizes every datagram for the smallest path of a connection, backups included, and a new path starts at 1,200 bytes. A shared connection would have no room for a relayed packet once it held a relayed backup, which is the usual case in a mesh of three. It costs one more handshake between two neighbours, the first time a path goes through them. #G12 carries them on the connection the neighbours already have, and the choice sits in one function, `hop_with` in `crates/grove/src/node/relaying.rs`.
- **The opener of a connection chooses its paths,** and the acceptor follows the path status that QUIC multipath carries. `noq` does not copy a status to the other end by itself.
- **A backup path is held only while an app is connected,** and for 5 minutes after the last app's connection, so that short requests don't open and close one each time. If every pair of hosts always held one, a mesh of 20 hosts would have up to 190, most of them through one relay.
- **A dead path is noticed by its silence, whatever its delay.** While an app is connected, each end sends something every 100 ms on the path in use. Arrivals are then spaced by that interval and not by the round trip, so a satellite link needs no longer wait than a fast one, only an allowance for how unevenly packets arrive. Start from 400 ms and four times that variation, and check it on the simulated links.
- **A move to a cheaper path needs a margin.** Without one, two paths of nearly equal cost trade places with each sample, and each change is told to the neighbours. The margin is each node's own, because the opener chooses for both ends.
- **A direct connection where the peer cannot add a direct path.** Only the opener can add a path to a connection. Where the other end is the one that can reach its peer directly, it opens a direct connection, both ends begin everything afterwards on it, and the relayed one closes once nothing on it is in use. What an app already holds open stays on the relays until the app ends it.
- **An open path is measured from end to end,** since a relay at its limit drops packets between two hops, where only the ends can notice.
- **Sharing traffic across paths comes last and only if it measures faster,** since MRLY allows it and does not require it.
- **Don't build on `noq`'s NAT traversal extension.** It is not a standard and has not been tried.

## Room for a relayed packet

Measured on 28 December 2026 with `noq` 1.7.0, by adding a case to R10's nested prototype. A connection with a direct path opened a backup through a relay. A relayed packet needs 1,209 bytes. Another connection between the same two addresses, with multipath off, was open the whole time.

| UDP payload of each link | room before the backup | just after it opens | how long there is too little |
| --- | --- | --- | --- |
| 1,472 bytes | 1,414 | 1,162 | about 40 ms |
| 1,300 bytes | 1,262 | 1,162 | 1.4 s |
| 1,252 bytes, as over a VPN with an MTU of 1,280 | 1,214 | 1,162 | still too little after 4 s, when it was refused as too large |

The other connection kept all of its room, and 50 of 50 packets of 1,209 bytes arrived over it each time. While the direct path worked, no datagram went over the backup.

## In the code already

- `carries()` on a grove connection counts its connections to services, and stirs the search when the last one ends. It says whether an app is connected.
- `connection_to` in `node/services.rs` chooses the connection that new work begins on, and `needless` in `node/finding.rs` which ones to close. Both have to pass over hop connections.
- One stream can have at most 1 MiB on its way (`MAX_STREAM_WAITING`), which holds it to about 14 Mbit/s over a round trip of 600 ms, whatever the congestion controller does. Allow for that when measuring satellite links.

## Checklist

### Turning multipath on

- [ ] Take the `noq` release that fixes 904, once R10 says there is one, and run the upstream case against it. Unless it fixes 807 too, say beside the transport configuration that ACK frequency stays off and why
- [ ] `transport.rs`: offer multipath with 8 paths. `node/relaying/hop.rs`: open hop connections without it, to the address of the direct path, and have `hop_with` use them. Close one that has had no path for a while
- [ ] Check that a connection holding a relayed backup still relays for others, at 1,252 bytes for each link

### Backups and moving

- [ ] `node/paths.rs`: a task for each connection that has the opener choose its paths and give each a status, and the acceptor copy it. It tells each relay the use of its path
- [ ] There, notice silence as above, abandon the dead path, put the backup in use or open the next best, and go on trying a direct one
- [ ] The margin for moving to a cheaper path, with a test where two paths of nearly equal cost do not trade places
- [ ] Open the backup as an app's connection begins, and close it 5 minutes after the last. This goes by `carries()`
- [ ] The acceptor opens a direct connection of its own after 30 seconds with none
- [ ] `network_changed`: `noq` closes and opens again every path of a connection's opener when it is given no hint, relayed ones included. Give it one that leaves those alone
- [ ] Measure an open path from end to end, and show the path in use in `view.rs`
- [ ] At the opener, judge each path of a connection for whether it is excluded, put an unasked excluded one after every other, and move an excluded connection onto a proper path without closing it, as above
- [ ] Tests: cut the direct path mid-transfer and see it go on within a second; bring it back; lose both; lose the relay; both ends lose the same path at once; a satellite's delay with no false alarm

### Sharing traffic

- [ ] Measure one transfer and many streams over two paths of similar cost, on the simulated links, against the better path alone. Turn sharing on only where it is faster, never over a device, and write the figures here. Where it is not, leave it off and say so on the card

### On real hosts

- [ ] Cut and restore the direct route during a transfer and a database connection, which is #G12's manual test case TC-2

## Test scenarios

For automated tests, on grove's simulated network. They go in the card's own test cases when it starts.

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
