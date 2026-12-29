# Plan: relaying through peers

R10's specs hold what relaying does, in Mesh relaying (MRLY) and the console's Mesh page. This card adds what they left open: the formats under Relaying in Mesh wire formats (MWIR), the operator's methods in Mesh management (MSHM), what the mesh process keeps and is told (MPRC), an event and the commands. The Nested QUIC section of R10's plan has the measurements behind it.

## Scope

This card builds one path for each connection, which gives a cut-off site its route back. An app's connection that is open when the direct route fails is lost, and new ones go through a relay.

Backup paths and moving live connections between paths are R10's work card PC-34. They wait for a `noq` release that fixes upstream issue 904, and their design, checklist and test scenarios are in `relaying-second-part.md` in R10's plans. The specs describe both parts.

## Decisions from drafting the specs

- **Routes are each node's word to its neighbours, unsigned.** A signed statement passed through the whole mesh was the alternative. An ML-DSA signature is over 3 KB and a link can go up and down often, while a route is well under 100 bytes. A node that lies gains only traffic it cannot read.
- **A route names its relays,** so it can't go in a circle, and each node can check the cost against the default for each kind of node.
- **A device is told only of routes to host nodes.** Phones coming and going at a busy node would otherwise wake every other phone.
- **The node that starts a path names every relay on it,** and each link carries relayed packets directly. If a link could itself be a relayed path, each crossing would add a layer of encryption, and a path could lead back into itself.
- **A request to open a path names the whole path,** and each relay passes it on as it came. The far end would otherwise know only the last relay, and MSHM has it show them all.
- **A path's number is the stream ID of its stream,** as F12 numbers UDP connections, so there is nothing to allocate.
- **Relayed amounts are saved every 5 minutes,** and are the one part of the mesh state not saved before it is acted on.
- **"Turn off" is inside the relaying dialog,** since R10's Mesh page has only an edit button there. It needs the `dangerous` mode while the rest of the dialog needs `write`. While relaying is off, the row says "Off" and its button turns it on.
- **A link's quality costs 1 for each 200 ms of round trip and 1 for each 2% of packets lost,** in proportion, which R10 settled. Loss weighs that much because a link losing 1% carries about as much as a clean path through one relay, so the two change places a little above 1%. Loss above 2% was never measured, so the weight is a starting point. Keep the formula in one place in grove, since retuning it means every node agreeing at once.
- **Measurements are smoothed,** so that one delay far from the others does not change which path is used.
- **A host relays without a limit until an operator sets one,** which R10 confirmed. A default would throttle a site at the moment it has lost its route, with nobody having chosen it. The console and the CLI therefore show the rate against a limit only where there is one, and the methods take and report no limit as null. The 10 Mbit/s in R10's Mesh page mockups is a limit an operator has set, not a default.
- **Two connections between the same nodes are settled by one rule on both ends:** a direct path first, then the lower opener's node ID, then the newest. grove keeps the newest, so `needless` in `crates/grove/src/node/finding.rs` and `connection_to` in `node/services.rs` have to change.
- **A limit is shared evenly between pairs,** which R10 settled. Weighting by node type, or a share for each node, can wait until a real site shows a need.
- **A path goes by the sum of what each node on it was told.**
- **A route to a node not trusted yet is held and judged again,** since it is sent once and can arrive before the admission does.

## Decisions from planning the build

- **Relayed packets use the connection the neighbours already have,** since it has only one path. The choice of connection sits in one function, `hop_with`, which PC-34 changes to give them a hop connection of their own.
- **A relayed path has an address of its own inside the process,** which grove's socket turns into the hop and path number. `noq` then needs to know nothing of relays, as in R10's prototype. The addresses never leave the process. They come from the mesh prefix, which is never announced, or from 240.0.0.0/4 where the socket is IPv4 only, since `noq` then refuses an IPv6 address.
- **BBR3 on every mesh connection, at both layers,** which R10 settled. "Only on lossy links" is not on offer: `noq` takes the congestion controller from the configuration as it makes a path, and nothing changes it afterwards, when the loss is known. So the choice is made before the first packet, and R10's measurements make it. BBR3 costs 7% to 22% on a clean nested network and gains between 2 and 7 times on one losing 1%, and the mesh exists for sites whose links are poor. It is one setting in grove's transport configuration, never a choice for each link or service, and it covers the connections of services too. BBR3 on the hops with Cubic inside gained nothing, so the connection carried inside needs it as well.
- **`noq` 1.7.0's BBR3 is wrapped to put two faults right,** in `transport/congestion.rs`, found on the simulated network. It forgets on every other acknowledgement that the app had little to send, so a connection that carries only keep-alives takes its link to be very slow. After a minute idle, a 20 Mbit/s path through one relay carried under 1 Mbit/s for its first 8 seconds. It also doesn't tell apart the packet numbers of a handshake's stages, and can take a 66 ms round trip to be 2 ms for the first 10 seconds. With both put right, a path through a relay reaches full speed within a second or two of a quiet spell, and 500 KB each way through four relays takes about 1 second, where it took between 5 and 9. An occasional connection still spends a few seconds at reduced speed after it opens. Take the wrapper out once a `noq` release fixes both.
- **A relayed attempt starts a second after the direct one,** and the first to work is taken. A direct attempt can take 30 seconds to fail.
- **A connection through relays is judged by the hop it leaves this node on,** for H12's excluded interfaces. Its address is never looked up in the host's routes, since the mesh prefix is routed by the mesh link device, which is excluded. It ranks with excluded connections where its hop to the first relay is one, and is never named as an excluded connection itself. An unasked excluded connection ranks after a relayed one, as Path choice in Mesh relaying has it. Each end ranks by its own view until R10 says whether the ends tell each other.
- **What relaying is allowed goes by the daemon's settings,** like the description, so it survives a rebuilt mesh state and is in the configuration backup.

## What F12 built that this builds on

F12 merged into R10's branch on 29 December 2026, so services are below this card.

- **Datagrams have one table of kinds in MWIR,** under Service datagrams, where relayed packets are kind 3. In code that is `Datagram` in `crates/grove/src/service.rs`, read in `receive_datagrams` in `node/services.rs`.
- **Services stay off hop connections,** which MWIR says under Hop connections alone. `connection_to` in `node/services.rs` has to pass them over.
- **Whether an app is connected** is `carries()` on a connection, which counts its connections to services and stirs the search when the last one ends. `needless` already spares a connection that carries one.
- **The two ends don't yet choose the same connection.** `connection_to` takes the newest, preferring the host's primary identity, and `needless` keeps the newest. MWIR's order puts a direct one first and then goes by the opener's node ID. Preferring the primary identity stays, since that chooses between nodes and not between connections of one.
- **Relaying shares revision 3 of the control interface with H12.** An older mesh process would ignore being told not to relay, so this needs a revision that says it understands. H12's step to 3 is on R10's branch and not on `main`, so no release has it and both can share it.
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
- [x] `runtime/mesh/control.rs`: `Told` gains both. `REVISION` is shared with H12, as above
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
