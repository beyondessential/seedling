# Plan: relaying through peers

R10's specs hold what relaying does, in Mesh relaying (MRLY) and the console's Mesh page. This card adds what they left open: the formats under Relaying in Mesh wire formats (MWIR), the operator's methods in Mesh management (MSHM), what the mesh process keeps and is told (MPRC), an event and the commands. The Nested QUIC section of R10's plan has the measurements behind it.

## Blocked on `noq`

Multipath stays off until upstream issue 904 is fixed in a release: a panic when the first path closes before the handshake is confirmed. On 28 December 2026 it was open, and 1.7.0 was the newest release. R10 watches it and says when it is fixed.

Issue 807 doesn't hold this card up, as R10 pointed out. It panics only where a node's own configuration turns ACK frequency on, which grove never does, and nothing the other end sends can reach it (checked in the source of 1.7.0). ACK frequency has to stay off until 807 is fixed as well.

The build is in two parts for that reason. The first uses one path for each connection, and would give a cut-off site its route back. The second adds backups and moving live connections, and waits for the fix.

## Decisions from drafting the specs

- **Routes are each node's word to its neighbours, unsigned.** A signed statement passed through the whole mesh was the alternative. An ML-DSA signature is over 3 KB and a link can go up and down often, while a route is well under 100 bytes. A node that lies gains only traffic it cannot read.
- **A route names its relays,** so it can't go in a circle, and each node can check the cost against the default for each kind of node.
- **A device is told only of routes to host nodes.** Phones coming and going at a busy node would otherwise wake every other phone.
- **The node that starts a path names every relay on it,** and each link carries relayed packets directly. If a link could itself be a relayed path, each crossing would add a layer of encryption, and a path could lead back into itself.
- **A request to open a path names the whole path,** and each relay passes it on as it came. The far end would otherwise know only the last relay, and MSHM has it show them all.
- **A path's number is the stream ID of its stream,** as F12 numbers UDP connections, so there is nothing to allocate.
- **The opener of a connection chooses its paths,** and the acceptor follows the path status that QUIC multipath already carries. `noq` does not copy a status to the other end by itself.
- **Relayed amounts are saved every 5 minutes,** and are the one part of the mesh state not saved before it is acted on.
- **"Turn off" is inside the relaying dialog,** since R10's Mesh page has only an edit button there. It needs the `dangerous` mode while the rest of the dialog needs `write`. While relaying is off, the row says "Off" and its button turns it on.
- **A link's quality costs 1 for each 200 ms of round trip and 1 for each 2% of packets lost,** in proportion, which R10 settled. Loss weighs that much because a link losing 1% carries about as much as a clean path through one relay, so the two change places a little above 1%. Loss above 2% was never measured, so the weight is a starting point. Keep the formula in one place in grove, since retuning it means every node agreeing at once.
- **Measurements are smoothed, and a move to a cheaper path needs a margin.** Without the margin, two paths of nearly equal cost trade places with each sample, and each change is told to the neighbours. The margin is each node's own, because the node that opened a connection chooses the paths for both ends, so no two nodes have to arrive at the same answer.

- **A host relays without a limit until an operator sets one,** which R10 confirmed. A default would throttle a site at the moment it has lost its route, with nobody having chosen it. The console and the CLI therefore show the rate against a limit only where there is one, and the methods take and report no limit as null. The 10 Mbit/s in R10's Mesh page mockups is a limit an operator has set, not a default.

- **A direct connection where the peer cannot add a direct path,** which R10 agreed to. Only the end that opened a QUIC connection can add a path to it, so where the other end is the one that can reach it directly, that end opens a direct connection. Both ends begin everything afterwards on it, in both directions, and the relayed connection closes once nothing on it is in use. What is already open finishes over the relays, so a connection an app holds open for a long time stays there until the app ends it. That cost is accepted because the alternative is cutting it.
- **Two connections between the same nodes are settled by one rule on both ends:** a direct path first, then the lower opener's node ID, then the newest. grove keeps the newest, so `needless` in `crates/grove/src/node/finding.rs` and `connection_to` in `node/services.rs` have to change.
- **A backup path is held only while an app is connected,** which R10 settled. It is there so that an app sees a pause and not a dropped connection, and statements can wait for whatever path comes next. If every pair of hosts always held one, a mesh of 20 hosts would have up to 190, most of them through one relay. It is kept for 5 minutes after the last app's connection, as a phone's connection is, so that short requests don't open and close one each time.
- **A limit is shared evenly between pairs,** which R10 settled. Weighting by node type, or a share for each node, can wait until a real site shows a need.
- **An open path is measured from end to end,** and one that is not open goes by the sum of what each node was told. A relay at its limit drops packets between two hops, where only the ends can notice.
- **A route to a node not trusted yet is held and judged again,** since it is sent once and can arrive before the admission does.
- **Don't build on `noq`'s NAT traversal extension.** It is not a standard and has not been tried. R10 has recorded it as worth looking at for the research card on replacing the mesh process with no connection dropped, which meets the same limit.

## Decisions from planning the build

- **Relayed packets get a direct connection of their own between neighbours,** which MWIR calls a hop connection, with multipath off. `noq` sizes every datagram for the smallest path of a connection, backups included, and a new path starts at 1,200 bytes. A shared connection would therefore have no room for a relayed packet once it held a relayed backup, which is the usual case in a mesh of three. It costs one more handshake between two neighbours, the first time a path goes through them.
- **Until multipath is on, relayed packets use the connection the neighbours already have,** since it has only one path. The choice of connection sits in one function, so that part two changes it there.
- **A relayed path has an address of its own inside the process,** which grove's socket turns into the hop and path number. `noq` then needs to know nothing of relays, as in R10's prototype. The addresses never leave the process. They come from the mesh prefix, which is never announced, or from 240.0.0.0/4 where the socket is IPv4 only, since `noq` then refuses an IPv6 address.
- **A dead path is noticed by its silence, whatever its delay.** While an app is connected, each end sends something every 100 ms on the path in use. Arrivals are then spaced by that interval and not by the round trip, so a satellite link needs no longer wait than a fast one, only an allowance for how unevenly packets arrive. Start from 400 ms and four times that variation, and check it on the simulated links.
- **BBR3 on every mesh connection, at both layers,** which R10 settled. "Only on lossy links" is not on offer: `noq` takes the congestion controller from the configuration as it makes a path, and nothing changes it afterwards, when the loss is known. So the choice is made before the first packet, and R10's measurements make it. BBR3 costs 7% to 22% on a clean nested network and gains between 2 and 7 times on one losing 1%, and the mesh exists for sites whose links are poor. It is one setting in grove's transport configuration, never a choice for each link or service, and it covers the connections of services too. BBR3 on the hops with Cubic inside gained nothing, so the connection carried inside needs it as well.
- **`noq` 1.7.0's BBR3 is wrapped to put two faults right,** in `transport/congestion.rs`, found on the simulated network. It forgets on every other acknowledgement that the app had little to send, so a connection that carries only keep-alives takes its link to be very slow. After a minute idle, a 20 Mbit/s path through one relay carried under 1 Mbit/s for its first 8 seconds. It also doesn't tell apart the packet numbers of a handshake's stages, and can take a 66 ms round trip to be 2 ms for the first 10 seconds. With both put right, a path through a relay reaches full speed within a second or two of a quiet spell, and 500 KB each way through four relays takes about 1 second, where it took between 5 and 9. An occasional connection still spends a few seconds at reduced speed after it opens. Take the wrapper out once a `noq` release fixes both.
- **A relayed attempt starts a second after the direct one,** and the first to work is taken. A direct attempt can take 30 seconds to fail.
- **What relaying is allowed goes by the daemon's settings,** like the description, so it survives a rebuilt mesh state and is in the configuration backup.
- **Sharing traffic across paths comes last and only if it measures faster,** since MRLY allows it and does not require it.

### Room for a relayed packet

Measured on 28 December 2026 with `noq` 1.7.0, by adding a case to R10's nested prototype. A connection with a direct path opened a backup through a relay. A relayed packet needs 1,209 bytes. Another connection between the same two addresses, with multipath off, was open the whole time.

| UDP payload of each link | room before the backup | just after it opens | how long there is too little |
| --- | --- | --- | --- |
| 1,472 bytes | 1,414 | 1,162 | about 40 ms |
| 1,300 bytes | 1,262 | 1,162 | 1.4 s |
| 1,252 bytes, as over a VPN with an MTU of 1,280 | 1,214 | 1,162 | still too little after 4 s, when it was refused as too large |

The other connection kept all of its room, and 50 of 50 packets of 1,209 bytes arrived over it each time. While the direct path worked, no datagram went over the backup.

## What F12 built that this builds on

F12 merged into R10's branch on 29 December 2026, so services are below this card. Nothing in either part waits for it any longer.

- **Datagrams have one table of kinds in MWIR,** under Service datagrams, where relayed packets are kind 3. In code that is `Datagram` in `crates/grove/src/service.rs`, read in `receive_datagrams` in `node/services.rs`.
- **Services stay off hop connections,** which MWIR says under Hop connections alone. `connection_to` in `node/services.rs` has to pass them over.
- **Whether an app is connected** is `carries()` on a connection, which counts its connections to services and stirs the search when the last one ends. `needless` already spares a connection that carries one.
- **The two ends don't yet choose the same connection.** `connection_to` takes the newest, preferring the host's primary identity, and `needless` keeps the newest. MWIR's order puts a direct one first and then goes by the opener's node ID. Preferring the primary identity stays, since that chooses between nodes and not between connections of one.
- **The control interface stays at revision 2.** An older mesh process would ignore being told not to relay, so this needs a revision that says it understands. F12's step to 2 is on R10's branch and not on `main`, so no release has it and both can share it. If R10's work reaches `main` before this does, it goes to 3.
- **One stream can have at most 1 MiB on its way** (`MAX_STREAM_WAITING`), which holds it to about 14 Mbit/s over a round trip of 600 ms, whatever the congestion controller does. Allow for that when measuring satellite links.

## Documents to change with the build

- [x] `docs/threat-model.md`: relaying in T10 and in the mesh mitigations, which now say it is not covered. What a relay learns (which two nodes, how much and when), what it can do (drop or delay), and what a node that lies about its routes gains
- [x] `docs/deploying.md`: relaying is on by default, limiting it, and what turning it off does
- [x] `docs/networking.md`: paths through relays
- [x] `docs/skill/debugging-runtime.md`: how to see which way a node is reached, and what to look at when a path does not open

## Checklist

Each section leaves clippy, fmt, the tests it touches and both spec checks passing, and is committed as it goes. Grove comes first, since its simulated network can test nearly all of the behaviour without a host. The daemon, command line and console need only the types in `crates/protocol`, so they can be built beside grove against the stub.

### Before starting

- [x] Run **Update** on the card for R10's later changes
- [x] Read `docs/failure-modes.md`, and get clippy and fmt clean
- [x] Draft `.workhorse/test-cases/g12/overview.md` for what tests cover, and add manual test cases to the card for what needs three hosts or a real poor link

## Part one: one path for each connection

### Grove: routes

- [x] `crates/grove/src/relaying/wire.rs`: changes to routes, path requests and answers, a change of use, and the header of a relayed packet, encoded and decoded with `cbor.rs` under MWIR's limits. Known-answer tests for each. Add the decoders to `fuzzing.rs` and `fuzz/fuzz_targets/decode.rs`
- [x] `relaying/quality.rs`: the cost of a delay and a loss, in one function, and the smoothing. Take loss from the change in `PathStats`' sent and lost packets, less the MTU probes, which are lost by design. A hop with too few packets to judge keeps its last cost
- [x] `relaying/routes.rs`: a table with no input or output of its own. It takes what each neighbour said, this node's hops and which nodes are trusted, and gives the paths to a node in order of cost and what to tell each neighbour. It applies the default relay costs, holds routes that are not trusted yet, and leaves out changes too small to send
- [x] Property tests of that table: with random meshes and changes, no route goes in a circle, every node that can be reached is, and the messages stop once nothing changes
- [x] `node/streams.rs` and `node/routes.rs`: a stream of kind 11 on each trusted connection, gathering changes for up to a second and withdrawing at once. Refuse one that is over the limits, and forget what it said. Routes stay while a peer is idle, and go when it is out of reach
- [x] `node.rs`: `Config` and `Node::set_relaying` take whether to relay, the limit and the node's own relay cost, for Canopy's node and for a phone on mobile data. Turning it off withdraws every route and closes every path

### Grove: carrying packets

- [x] `transport/relayed.rs`: the addresses that stand for relayed paths, given out as paths open and never used again in the same run
- [x] `transport/socket.rs`: send what is for such an address as a relayed packet, splitting what `noq` batches, and hand `noq` what arrives on a path that ends here. Those packets pass the same check for a stealth secret as any other
- [x] `transport.rs`: BBR3, and MTU discovery that searches in steps of 1 byte near the limit. A small buffer for datagrams to send, in place of `noq`'s 1 MiB, checking that UDP services still do well with it. The 4,096 streams a peer can have open now cover paths as well, so the cap on paths has to leave room for services
- [x] `node/services.rs`: give streams of kind 10 to the relaying code from `receive_two_way`, which already waits for trust, and datagrams of kind 3 from `receive_datagrams`. Both then serve more than services, so move them out of there. Add the kind to `Datagram`, which is fuzzed already
- [x] `node/relaying.rs`: open a path as its start, answer one as its end, and join two hops as a relay. Each result, the 10 second wait at the start alone, use passed along, one stream ending the other, and closing when a hop, trust or relaying goes. A cap on the paths each neighbour can open, and on the total
- [x] `node/relaying/queue.rs`: a short queue for each pair, served in turn by bytes within the limit, dropping what has waited too long. With no limit there is no wait. Count bytes for each pair here, once each
- [x] Only send a relayed packet on a hop whose direct path is in use, in one function, `hop_with`

### Grove: connecting through relays

- [x] `node/dial.rs`: a relayed attempt a second after the direct ones, at the best path known, then the next best where it is refused. Wait 30 seconds, or for a changed route, before asking again for one that was refused
- [x] `node/finding.rs`: a host reached only through relays counts as connected, and the search for a direct address goes on, with its usual wait. Look again when routes change
- [x] `finding.rs`: replace `needless` with MWIR's order, applied by both ends, and close a connection only once nothing is in use on it. Everything begins on the first in that order, through one function that `connection_to` uses too. A path between two other nodes counts as use, as `carries()` does for services
- [x] `node/services.rs`: `dial_for_use` tries relays as well, so that a phone reaches a service through one
- [x] `node/connection.rs`: `remote_address` and `met` take a relayed address to be no address. It is never remembered, announced, shown as silent or reported as one that others see this node at
- [x] `node/view.rs`: `Route::Relayed` with the relays, and what this node relays: each pair, its use, its rate over 10 seconds and its total
- [x] `testing.rs`: give links a rate, a delay, a loss and a largest packet, which the tests below need

### Grove: tests on the simulated network

- [x] `node/tests/relaying.rs`: through one relay and through three; each refusal; a relay that turns off or is removed mid-way; a route that arrives before its node is trusted; two hosts that connect through relays at the same moment; a direct path that comes back; an idle peer woken to relay
- [x] What a relay can see: record every packet at the relay and check that none is readable or names a service
- [x] A limit shared evenly between pairs, with what one leaves going to the others
- [x] Links of 1,246 and 1,247 bytes, either side of what a hop can carry
- [x] Rerun R10's nested transfers here, over many seeds in simulated time, looking for the one that stalled. If it comes back, find the cause before going on

### The mesh process

- [x] `just mesh-migration relayed-amounts`: bytes for each pair in 10 minute steps
- [x] `crates/mesh/src/relaying.rs`: save what grove counted every 5 minutes and on stopping, discard what is over a day old, and add up a day for the listing. A failure to save is logged once and tried again next time, with nothing lost from the count
- [x] `process.rs`: take whether to relay and the limit from what the daemon says, at the start and on each change, and go by the last known while the daemon is away
- [x] `process/answers.rs` and `forms.rs`: `relaying` in the status, `relayed` and `relays` in the node list, `/mesh/relaying/list`, and the check of `/mesh/relaying/set`
- [x] `tests/two_processes.rs`: a third host, with the first two unable to reach each other. They connect through it, amounts outlive a restart, and turning relaying off cuts them

### The daemon

- [x] `crates/protocol/src/mesh.rs`: `Relaying`, `RelayedPair`, `PathUse`, the parameters of the setting, `Route::Relayed` and `Node::relays`. A limit that is absent and one that is null mean different things, so it needs a type that keeps them apart, as `present` does for the description
- [x] `events/mesh.rs`: `MeshRelayingChanged`
- [x] `just migration mesh-relaying`: two columns on `mesh_settings`, for whether the host relays, on by default, and its limit, null by default. The existing trigger covers them for the configuration backup
- [x] `runtime/mesh/store.rs` and `runtime/mesh.rs`: read and set them, changing only what was given, with the event saying how it is afterwards. Settings that cannot be read stop the daemon telling the mesh process anything, as now, so it never relays because of a failed read
- [x] `runtime/mesh/control.rs`: `Told` gains both. `REVISION` stays at 2 unless a release has it by then, as above
- [x] `oi/handler/mesh.rs`: the two methods. `runtime/backups/config.rs`: both settings in `mesh.json`
- [x] `runtime/mesh/stub.rs`: a node reached through a relay, two pairs being relayed, one of them a backup, and the setting, for the console and its tests
- [x] Handler tests: each setting alone, both, neither, a limit of 0, a limit taken away, and a mesh process that is out of reach

### The command line

- [x] `crates/ctl/src/mesh.rs` and `mesh/show.rs`: `mesh relaying`, `on`, `off --yes`, and `limit` with a rate in Mbit/s or `--clear`. `off` lists the pairs first, with or without `--yes`. Relays in `mesh nodes`
- [x] Tests in `mesh/tests.rs`, with and without a limit

### The console

- [x] `lib/types.ts` and `lib/events.ts`: the new types and the event. `lib/metricUnits.ts`: a rate in bits per second, which nothing formats yet
- [x] `components/mesh/HostPanel.tsx`: the Relaying row, with its rate, and against its limit only where there is one
- [x] `components/mesh/RelayingDialog.tsx`, from its mockups: the limit, and Turn off inside it, which needs the `dangerous` mode and lists the pairs before it does it
- [x] `components/mesh/RelayedTable.tsx`: the pairs, from R10's Mesh page mockup, shown only while there are any. `NodeTables.tsx`: the relays a node is reached through
- [x] `routes/Mesh.tsx`: ask for both with the rest, every 10 seconds
- [x] Unit tests in `Mesh.test.tsx` and a case in `e2e/tests/mesh.spec.ts` that limits relaying and turns it off

### Documents

- [x] The [documents to change with the build](#documents-to-change-with-the-build)

## Part two: several paths, once 904 is fixed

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
- [ ] Tests: cut the direct path mid-transfer and see it go on within a second; bring it back; lose both; lose the relay; both ends lose the same path at once; a satellite's delay with no false alarm

### Sharing traffic

- [ ] Measure one transfer and many streams over two paths of similar cost, on the simulated links, against the better path alone. Turn sharing on only where it is faster, never over a device, and write the figures here. Where it is not, leave it off and say so on the card

### On real hosts

- [ ] Three VMs of the pinned BES image, with a firewall between two of them: a linked service through the third, the rates in the console against what the network carried, a limit, and turning relaying off
- [ ] Cut and restore the direct route during a transfer and a database connection
- [ ] The same with delay and loss added, for a satellite link and a poor mobile one, comparing BBR3 with Cubic, and on a clean link as well
- [ ] File those figures on R10, whichever way they come out, so they sit beside the simulated ones in its plan. Where BBR3 costs more than 22% on the clean link, raise that with R10 rather than switching to Cubic here
