# Plan: many mesh nodes sharing one port

The behaviour other nodes see is in R10's mesh specs, and R10's plan has the reasoning, under Connections on demand. This is a change inside grove. The program around it gets new interfaces, and a Seedling behaves as before.

## What was measured

On 31 December 2026, on an i7-10750H, in a release build. The figures come from throwaway tests that aren't in the branch.

**First packets,** for each stealth secret tried:

| check | for each secret | for 300 meshes |
| --- | --- | --- |
| full trial decryption, which every first packet gets today | 21 µs | 6.3 ms |
| node tag, as the code works it out today | 3.2 µs | 0.95 ms |
| one HMAC with its key kept ready | 0.85 µs | 0.25 ms |
| one AES block with its key kept ready | 11 ns | 3.3 µs |

`Door::inspect` runs where the endpoint reads its socket, so every connection on the port waits behind it. With 300 meshes, about 160 rubbish packets a second would keep a core busy.

**State held in memory,** for each mesh:

| mesh | held | opened in | held once statements are read as needed |
| --- | --- | --- | --- |
| 5 hosts | 84 KiB | 0.7 ms | 23 KiB |
| 20 hosts | 216 KiB | 2.6 ms | 34 KiB |
| 20 hosts and 1,000 devices | 10 MiB | 135 ms | 2 MiB |

Before that change, nearly all of it was signed statements as encoded: a signature is 3,309 bytes and the key beside it 1,952. They are read only to send to a peer. Three hundred meshes of 20 hosts came to about 65 MiB, which was no trouble. With 1,000 devices each they came to about 3 GiB, and now to about 600 MiB, so devices are what makes this matter.

**A port with 300 nodes on it,** each in its own mesh, once this was built. The other ends were 300 nodes in another process on the same machine, which had other work to do at the time:

| | measured |
| --- | --- |
| adding all 300 | 0.4 s, and 22 MiB between them |
| idle with no connections | no processor time that could be measured |
| each with one connection to a host | 136 MiB in all, or about 360 KiB more for each mesh |
| idle with those open | 9 to 17 ms of processor time a second in all |
| a rubbish packet that isn't a first packet | 6 to 10 µs, most of it to receive it at all |
| a rubbish first packet | 17 to 26 µs, where trial decryption alone would have been 6.3 ms |

The marks come to about 40 ns for each mesh rather than the 11 ns measured for one alone, since those of 300 nodes lie apart in memory. Rubbish would have to come at about 40,000 packets a second to keep a core busy.

## Several nodes on one endpoint

- **A `Port` owns the socket and the `noq` endpoint,** and nodes are added to it. `Node::start` stays, as a port with one node on it, so the mesh process and the tests don't change.
- **The transport splits in two.** The endpoint, the hidden socket and the door belong to the port. Each node has its own handle, with its secrets and identities at the door, its arrivals, its beacons, its paths through relays and its open connections.
- **One task takes arrivals from `noq`** and hands each to its node's queue. A node whose queue is full loses the packet, and the opener sends it again.
- **The door says which node as well as which secret.** A match on the node tag wins. Where a packet authenticates under a secret but its tag is for nobody here, it goes to the node that holds the secret, which answers as its primary identity, as now.
- **Closing a node can't close the endpoint.** `Transport::close` and `wait_idle` act on every connection of the endpoint, so a node closes its own, including those still in their handshake. It needn't wait for the other ends to hear, since the endpoint lives on and goes on sending. Only closing the port waits for that. This is the likeliest place for one node to disturb another, since the tasks a node leaves running today are ended by the endpoint closing under them.
- **A change to the machine's network** is told to the port, once.
- **Adding a node whose identity is already on the port is refused.**
- Each connection already takes its own transport configuration, so whether it reports addresses, and its limits, can differ between nodes with no fork of `noq`.

### What could pass between nodes today

Each of these is shared by an endpoint, and has to be split or made fair:

- **Packets through relays.** One that arrives over a node's path is tried against that node's secrets only. The door would otherwise let a peer in one mesh open a connection to a node of another.
- **The door's list of recent openings,** 4,096 long with the oldest making way. Someone holding one mesh's leaked secret could push out the openings of every other mesh. Each node gets a share.
- **Handshakes under way.** Each costs signatures and lasts up to 30 seconds. Each node has a cap, past which first packets are dropped and the opener tries again.
- **Packets waiting to be read from paths,** 4,096 over all paths together, become a limit for each node.
- **Arrivals that `noq` holds.** It keeps at most 1,024 that nobody has taken up yet, for the whole endpoint, and by default lets each buffer 10 MiB and all of them 100 MiB. Each node's queue holds 1,024 of its own and the endpoint 16,384 over them all, since a node takes them up as they come. An opener sends two packets, 2,400 bytes, before it has an answer, so each buffer comes down to 16 KiB and all of them to 4 MiB.
- **Senders.** `noq` finds a connection by its ID alone, whichever way a packet came. Someone in one mesh who has recorded another mesh's traffic could send a packet of it over their own path, and the other node's connection would then answer over that path. They could do the same from the open network by faking an address, so it gives nothing away, but nothing should pass between nodes at all. `noq` asks for a connection's sender within the call that opens or accepts it, so the port can mark each sender with its node, and refuse it any other node's paths.
- **Beacons.** A node with no local networks takes none, and a port with no such node drops them unread. Otherwise each would be tried against every mesh.

## Checking first packets

In this order, each step only for what passed the one before:

1. Whether it is a first packet at all, which costs 21 ns.
2. The secret mark against every secret, one AES block each, with the key made ready when the secret is accepted.
3. Trial decryption, under the secret that matched and no other.
4. The node tag, for which of the node's identities it is, or which node where two on the port hold the same secret.

**The mark is a change to the formats,** which R10 agreed on 31 December 2026 and this card has made in MWIR. Before it, an opener with no given node in mind sent 20 random bytes, which couldn't be told from rubbish, so every such packet had to be tried under every secret. Nodes from before the change can't connect to nodes from after it, which costs nothing while no mesh is in use.

**No budget for trial decryptions.** Someone who recorded a real first packet can put its connection ID on rubbish, and each packet then costs one trial decryption, 21 µs, however many meshes the node is in. That is what any rubbish costs a node of one mesh today. R10 left it open whether to bound this away from the socket, and it isn't worth the extra queue.

Along with the code go the test vectors, the first packet decoder (which now takes only a 20-byte ID) and its fuzzing, and T10 in the threat model, which describes the tag in a first packet. Someone holding the secret learns nothing new from the mark.

A node's former secrets and live invites are each a secret to check, so the cost follows the number of secrets rather than of meshes.

## State read as it is needed

- **Everything decoded stays in memory, and the encoded statements don't.** Trust, addresses, counters and the comparison of held statements all work from decoded facts and statement IDs. Only sending needs the bytes. The statements of stealth secrets are the exception, since there are only ever a few and they hold what is needed anyway.
- **Saving needs no reading.** A held announcement can come with an older one that this node can act on. When a newer one takes its place, the change says what becomes of the older one, and storage moves it, so nothing has to be read back to be written again.
- **`State` gains a way to read signed statements by ID.** Loading hands them over one at a time, so that opening a large mesh doesn't hold all of it at once.
- **Reads happen outside the node's lock,** a batch at a time as a stream has room, so a slow read holds up one stream and not the node.
- **A statement that can't be read is never treated as one the node doesn't hold.** The stream stops there and tries the read again, waiting 1 second at first and up to 5 minutes, and sends nothing past it meanwhile. So the peer is never sent a list with a gap in it, and the connection goes on carrying everything else. An earlier draft closed the connection, but with storage that stayed broken every peer would then have connected again over and over.
- **A statement can be dropped between listing it and reading it.** That is a definite answer, told apart from a failed read, and it is passed over.
- **Of a peer's mesh key statement, only the counter stays in memory.** The statement is read when a counter is refused.
- The mesh process gets the same through its SQLite store. `statement` is already indexed by ID. `announcement` is keyed by node, so it is read by node and checked against the ID.
- Whole nodes aren't put away and brought back. Every host keeps a path open to its Canopy node, so few meshes would ever be quiet enough.

## Limits

- **The program gives each node its limits:** streams at once, bytes waiting on a stream and on a connection, connections, handshakes under way, and paths relayed. The defaults are today's figures, which a Seedling keeps. The Canopy node's own card picks Canopy's.
- **They are fixed once the other end is trusted.** `noq` can lower a window on an open connection, but not take back what it has already let the peer send, so a pool shared between connections would not hold to its total.
- **Until then a connection has far less:** a few streams, and 2 MiB waiting. `noq` can raise both on an open connection, which happens as the other end becomes trusted. An admission by ticket fits within the smaller figures.
- **The stream limit has to leave room for relaying,** since each path through the node takes a stream and a neighbour may have 512.
- **What waits to be relayed gets a limit for the port.** It is 64 MiB for each node today, which 300 nodes would multiply.

### Memory that the windows don't bound

Found while reading the code, and it affects a Seedling today. `noq`'s windows cover only what grove hasn't read, and grove gathers some items whole before looking at them. A held-statements stream reads its summary at up to 16 MiB before checking whether the peer is trusted, and a peer may have 4,096 such streams open. A statement stream does the same at 1 MiB an item. Someone holding only the stealth secret could have a node hold gigabytes.

The windows are too wide for a stranger as well. A connection may have 256 MiB waiting from the moment it opens, and a node keeps up to 64 connections with nodes it doesn't trust yet, for up to 30 seconds each. That comes to 16 GiB, from someone holding only the stealth secret.

This card fixes it for every node:

- A summary is 8,200 bytes at most, so a longer one can't be decoded and is dealt with as MWIR says for that, without being read to its end.
- A connection reads only as many streams at once of each of grove's own kinds as the formats give a use for. Any past that wait their turn, and aren't refused, since a peer in good standing may send several.
- The windows start small, as above.

## Connection IDs

- **The program may give the port a maker of connection IDs,** which makes them, at one fixed length, and says of any ID whether it is this process's, another's, or nobody's. Without one they are 8 random bytes, as now.
- **Three answers, and not two,** so that rubbish isn't passed around between processes.
- **A packet for another process is handed to the program whole,** with the address it came from, the address it came to and its congestion mark. The port also takes in packets that another process hands over, as if they had come from the socket.
- **Handshake packets count as well as those of open connections,** since after the first reply the opener uses the ID it was given. Only a packet that opens a connection has an ID the opener chose, and that goes to the door. An opening can take more than one packet before the first reply, so whatever shares an address out between processes has to send them all to the same one. The documentation for a maker says so.
- **IDs are 8 to 19 bytes long.** An opener's own is 20, so the length alone says whether a packet goes to the door or to the maker.
- **A packet handed over is never handed on again,** so nothing goes round between processes that disagree about whose it is.
- **It is checked for each datagram.** One read from the socket can hold several, and two from the same address can be for different processes.
- The documentation for a maker repeats MWIR's rule: nothing in an ID may let someone without the stealth secret recognise the node or the mesh. A process's mark has to be encrypted.
- Draining the mesh process onto a newer version needs this too, along with a port that has stopped reading its socket and lives on what it is handed.

## Several processes as one node

Félix decided on 31 December 2026 that this card builds this in grove, and asked for no leader: connections shared out by a hash, and one node reachable at several addresses, with the process behind any of them able to serve it. R10's plan and this card's description had one process at a time renewing and announcing.

**One node, several addresses.** Each process has an address of its own, and the node's DNS name resolves to all of them. Grove already dials every address a name leads to at once and takes the first that answers, and an address that says nothing costs it nothing. So this needs no change to the protocol, no load balancer that understands QUIC, and no passing of packets between processes.

**A home for each mesh.** The program hashes each mesh over the processes it has, and the one that comes out is the mesh's home, which answers at once. Rendezvous hashing would do, since a process coming or going then moves only that process's meshes. Hashing by mesh, and not by peer, puts all of a mesh's peers in one process, so relaying between them stays inside it.

**The others stand by.** A process standing by for a node holds only its identities and secrets at the door, and none of its state. It lets an opening go unanswered at first. Where the opener is still trying 3 seconds later, the home hasn't answered, so the port tells the program, which starts the node there. The opener's next packet is then answered. An opener sends its first packet again after about 1, 3 and 7 seconds.

- **Nobody has to agree on who is alive.** If two processes both take themselves for home, both answer and the opener keeps one. If none does, one standing by takes over.
- **Going home again:** the program closes a node's connections with "connect again", and stands by. The peers dial every address, and the home answers first.
- Grove provides standing by, and starting and stopping a node on a port. The hash, the list of processes and the 3 seconds belong to the program.

**What it costs:**

- **Two peers on different processes aren't relayed to each other** until both are at the home, which for a failover lasts as long as the failover does. Canopy could instead carry the traffic between its own processes, which R10's plan has it do, so this isn't for good. It needs an onward end that the program carries, since a relay joins two hops that would be in different processes. The time it takes to carry a packet across isn't limited, and is only delay to the two ends: the 200 ms in the relay's code is how long a packet may wait in that relay's own queue. Not this card's, and recorded as work of its own.
- **The processes can be in different places,** with two things to mind. A save waits on the storage while the node is locked, so a process far from the database pays that round trip on every save, and the program does better to give a mesh a home near the database. Once traffic is carried between processes, the delay of that leg has to be added to the cost of a path through them, as a node works out delay from its hop connections alone and would announce such a path as better than it is.
- **A site whose firewall lets out only some of Canopy's addresses** can be left on a process that isn't the home, and goes without relaying until that carrying is built. Sites have to allow all of them.
- Félix settled on #N12 that a DNS name may resolve to 8 addresses, IPv4 and IPv6 together. One name then covers 8 processes with one address each, or 4 with both. A node can announce up to 8 names, so more processes would need a second name.

### Keeping the state in step

Two processes can still run one node for a while, in a deploy or a failover, so they have to agree without a leader.

- **A save says which revision of the state it was worked out from.** If another process has saved since, storage refuses it. Grove takes up what changed, works its own change out again, and saves that. A counter or an announcement number can then never be used twice, and nothing is reported twice.
- **Whichever process gets there first does the periodic work.** The other finds it done.
- **The program tells a node to look again** when storage has changed, and the node reads what is new since its revision, or everything where storage can't say. A removal must reach every process that has the node running, so Canopy has to pass these on promptly.
- **Each process has a mesh key of its own,** signed under the counter they share, so no private mesh key goes into storage. Peers refuse only a lower counter, so they accept both. R10 agreed this on 31 December 2026, and this card has made the edits it asked for, to Counters and Shared identities in MIDN and to Mesh key statements in MWIR.
- **Starting raises the counter, as now,** and so does replacing a mesh key. The node's other processes then sign their own keys afresh under it. A raise has to reach them quickly, since until it does, a peer that has seen the higher counter refuses them.
- **A refused counter is read from storage first.** If storage already holds one as high, another process of the same node raised it, and this one only signs afresh under it. If it holds a lower one, another machine really has the identity, and it is dealt with as now. If it can't be read, the process raises nothing, reports nothing, and tries again.
- **Every process announces the same things.** An announcement is the node's and not the process's, so the program gives each process every address or name of the node. Two that each announced their own address would go on replacing each other's announcement.
- **The time a node has been running** is the longest that any process has saved, and never goes back.

With one process no save is ever refused, so a Seedling behaves as before. Draining the mesh process can rely on the same rules.

Settled while building:

- **A mesh key is signed afresh at the next handshake that shows it,** and not as the counter goes up, so a process with nobody connecting signs nothing.
- **An identity that one process takes on reaches the others without its key.** The program gives them the key with `admit_own`. A process that has no key for a new primary identity stops, since it can sign nothing.
- **`save` takes no revision** where a node starts over whatever was there before, which can't be refused.
- **A process standing by remembers 256 openers.** Only somebody holding the secret, or with a recording of an opener, is remembered at all.
- **The patience should be a little under 3 seconds.** The packet at 3 seconds then has the node started, and the one at 7 is answered. With any longer, it is the packet at 7 seconds that has it started, and the opener waits until 15.

### Connection IDs are still needed

With an address for each process, packets always reach the right one. The maker of connection IDs is for processes that share an address: a drain on a Seedling, which has only one, and Canopy if it ever sits behind a load balancer. It stays in this card, as its description asks.

## Storage without waiting in the core

Félix's direction, 31 December 2026: a design with no I/O in it, so that synchronous and async storage could both work, with only the synchronous one built now.

- **`Book` stops saving anything.** It holds the state's trait today and saves from inside about 15 of its methods. Each will instead return the changes it wants, with whatever follows from them, and take them up only once told they are stored.
- **One function in the node does the saving:** ask the book, save, take up. It holds the node's lock throughout, so nothing is seen before it is stored, as now. A refused revision goes round again here.
- **Async storage could come later** by changing that one function, with a queue of changes for each node in place of the lock. `Book` would stay as it is.
- Until then, Canopy's side wraps its Postgres calls in `block_in_place`, on Tokio's multi-threaded runtime.
- `Book`'s tests can then check changes with no storage at all.

This comes first in the build, since reading statements as needed and the revisions both sit on it.

## How it is tested

- Two nodes in different meshes on one port, over the in-memory network: each reached under its own secret, and neither showing any sign of the other
- A node added, closed, and added again while a transfer runs on another, which carries on without a pause
- A packet relayed to one node and made under another's secret, which gets no answer
- A packet recorded from one node's connection and sent over another node's path, after which nothing goes out over that path
- A flood of rubbish, and one of real first packets under one mesh's secret, while another mesh's node still takes connections
- The number of dear checks made for each rubbish packet, counted rather than timed, so that it holds on any machine
- A statement that can't be read, past which nothing is sent until it can, while a service on the same connection carries on
- A stranger holding the secret, who can have no more than a few MiB waiting on a connection until it is trusted
- Two ports sharing one state, for one node at two addresses: both answer, neither reports a shared identity through any number of renewals, and a removal taken in by one reaches the other
- Two processes saving at once, where the second works its change out again
- A process standing by, which stays silent while the home answers and takes over when it doesn't
- An identity that really is on another machine, which is still reported
- A counter refusal whose counter storage already holds, which signs afresh and raises nothing, and one where storage can't be read, which raises nothing and reports nothing
- Every test there is now, unchanged, since a port with one node has to behave as before

## Checklist

Each section leaves the workspace passing `cargo clippy`, `cargo fmt`, grove's and mesh's tests and the two spec checks, and is committed as it goes. The specs are written already, so code cites MWIR, MIDN and MCON by section. The tests that were there before stay as they are, except where a step says otherwise.

### Before starting

- [x] Take in R10's latest specs, with Update on the card
- [x] Run the checks on the branch as it stands, and fix anything already failing
- [x] Write the scenarios under How it is tested into this card's test cases, to tick as tests come to cover them

### A book that saves nothing

- [x] `book.rs`: take `Arc<dyn State>` out of `Book`. `open` takes what was loaded, and each method that saves today returns a `Proposal` instead: the changes, the statements and view that would follow, and the connection they came by
- [x] `book.rs`: `take_up(Proposal)` as the only way to change a book
- [x] `node/saving.rs`: one function on `Changing` that asks the book, saves, and takes up, with the lock held throughout. `State` moves to `Changing`
- [x] Send every writer through it: `node.rs`, and `connection.rs`, `trusting.rs`, `admission.rs`, `finding.rs` and `invites.rs` under `node/`. What changes beside the book, such as `identities` and `credentials`, still changes only after the save
- [x] `book/tests.rs`: check changes with no storage. A proposal that is dropped leaves the book as it was

### State read as it is needed

- [x] `state.rs`: make `Saved` generic over what it keeps of a statement, so that `apply` serves both the book, which keeps facts, and `MemoryState`, which keeps the whole statement
- [x] The facts are the statement's ID, its signer, what it says and whether it is limited. Move `Set::of`, `goes_first`, `membership` and `announcement_number` onto them
- [x] `state.rs`: have `Change::Announcement` say what becomes of the older announcement the node can act on: none, the one being replaced, or the one already kept
- [x] `state.rs`: `State::load` hands over one change at a time, and `State::signed` reads statements by ID, telling one that has gone from one that can't be read. Give it the signer and the kind as well, since announcements and mesh key statements are kept by node
- [x] `book.rs`: `passing_between`, `admissions_of` and `highest_seen` give IDs and facts
- [x] `node/streams.rs`: read in batches with the lock let go, pass over what has been dropped, and wait with the back-off above on what can't be read, with an `error!` each time
- [x] The places that send a few statements once: `Grant::to` in `node/admission/wire.rs`, and the removals and counter refusals in `node/connection.rs`. There a failed read fails the attempt, as a failed save does
- [x] `crates/mesh/src/store.rs`: the same for SQLite, which needs no migration. An announcement is read by node and its ID checked
- [x] Tests: a statement dropped between listing and reading, one that can't be read and then can, and the store handing back each kind by ID
- [x] Measure the three meshes under What was measured again, and put the figures beside the old ones

### First packets

- [x] `secret.rs`: the secret mark, with its AES key made ready when a secret is accepted, and the node tag cut to 8 bytes. Every opener's ID carries the mark, so `Transport::connect` always chooses the ID
- [x] Test vectors for both, from an implementation that isn't `aws-lc-rs`
- [x] `transport/initial.rs`: decode only a 20-byte ID
- [x] `transport/door.rs`: check in the order set out above, comparing every mark in one pass
- [x] Count trial decryptions in tests: none for rubbish, and one for a real ID on rubbish, however many secrets are accepted
- [x] `fuzzing.rs`: have the first packet target also try input under a mark that matches, since random bytes would otherwise never get past it
- [x] `docs/threat-model.md`, in T10 and where it covers someone holding the stealth secret: the mark, and what putting a recorded ID on rubbish costs a node

### Limits

- [x] `node/limits.rs`: `Limits` in `Config`, defaulting to today's figures, and used by `transport_config`, the services and `relaying.rs`. Connections and handshakes under way get a cap each, and no one peer may take every connection
- [x] Refuse limits that leave no room for the paths a neighbour may have, as the node starts
- [x] Start each connection with a stranger's allowance, and raise it in `Connection::trust`
- [x] `node/streams.rs`: read a summary to 8,200 bytes at most, and only so many streams of each kind at once
- [x] Tests: the most a stranger can have waiting, an admission by ticket within the smaller allowance, a peer whose streams go past the limit for a kind and are all read in the end, and a long summary

### Several nodes on one port

- [x] `port.rs`: `Port`, holding the endpoint, the hidden socket and the door, with `add`, `network_changed` and `close`. `Node::start` makes a port, adds one node to it, and closes it along with the node
- [x] `transport.rs`: split into the port's part and a handle for each node, with the node's secrets, identities, arrivals, beacons and paths
- [x] `transport/door.rs`: keep secrets by node, and give the node along with the secret, by the rules above. Refuse a second node with an identity that is already there
- [x] One task takes arrivals and hands each to its node's queue
- [x] Give each node a signal that it is closing, which ends its handshakes, dials and every other task it has spawned. Close its connections with "connect again", a connection that finishes opening after that included
- [x] `node/finding.rs`: `Node::network_changed` tells the node its networks, and the port tells `noq` once
- [x] Tests: two nodes in different meshes, two nodes holding one secret told apart by their tags, a node added, closed and added again under a transfer on another, and one that closes during a handshake

### Nothing passing between nodes

- [x] `transport/relayed.rs`: addresses given out by the port, each path belonging to a node, and a limit on waiting packets for each node, with nodes taking turns to be read
- [x] `transport/door.rs`: try a relayed packet against its own node's secrets alone, and give each node its share of the recent openings
- [x] `transport/socket.rs`: mark each connection's sender with its node, and refuse it another node's paths
- [x] Lower `noq`'s buffers for arrivals that nobody has taken up, after measuring what a handshake needs there
- [x] Take beacons only for nodes with local networks, and drop them unread where there are none
- [x] `node/relaying/queue.rs`: a limit for the port on what waits to be relayed. Past it, only a node holding more than its share loses packets
- [x] Tests: a packet for one node over another's path, both under the other's secret and as a recording of its connection, a flood under one mesh's secret while another still takes connections, and a node with a full relay queue beside one that relays

### Connection IDs

- [x] `transport/connection_id.rs`: a public trait for a maker, which gives its length, makes an ID, and says whether one is this process's, another's or nobody's. The random maker stays as the default. Its documentation says that a process's mark has to be encrypted
- [x] `transport/socket.rs`: read the ID of each datagram and sort it by that answer, for handshake packets as well. Take what isn't this process's out of a read that holds several, closing the gap
- [x] `port.rs`: strays handed to the program whole, with both addresses and the congestion mark, through a queue that drops when full. Take in strays as a third source beside the socket and the paths
- [x] `port.rs`: stop reading the socket and live on what is handed over, while still sending through it
- [x] Fuzz the reading of IDs
- [x] Tests: two ports on one address, each passing on the other's packets through a whole connection, a mixed read, rubbish passed to nobody, and a port that has stopped reading and finishes its transfers

### Several processes as one node

- [x] `state.rs`: `load` and `save` give a revision, `save` takes the one its changes were worked out from, and refusing it is an error of its own. `State::since` gives what is new, nothing, or that everything has to be loaded
- [x] `MemoryState` can be shared by two nodes. The mesh process's store holds its database exclusively, so it keeps its revision in memory and never refuses
- [x] `book.rs`: `catch_up`, which takes in another process's changes with no happenings of its own, and has left where the other process has
- [x] `node/saving.rs`: on a refusal, catch up and work the change out again. Go round at once, since each refusal means that another process has saved, and give up with an error after a set number of rounds
- [x] `node.rs`: `Node::look_again`, which catches up and then does what follows: closing connections, accepting secrets, passing on
- [x] `node.rs`: split raising the counter from signing under it, and keep each mesh key with its certificate. Sign afresh, with the same keys, when the counter has gone up in storage
- [x] `node.rs`: `overtaken` reads the counter from storage first, with the three outcomes in MIDN. Where it can't be read, do nothing: the peer hands the statement over again at the next connection, which already backs off
- [x] The time running never goes back when a longer one is taken up, and the hourly work looks at what the other process has done first
- [x] `Announces` says in its documentation that every process of a node has to give the same
- [x] Tests: every one under How it is tested that has two processes or a counter in it, over one shared `MemoryState`

### Standing by

- [x] `port.rs`: `stand_by` with identities, secrets and how long to wait, giving a handle that takes new secrets and says when an opener is still trying after that long. `noq` never sees the packets
- [x] Remember only so many openers at once for each node standing by
- [x] Adding a node whose identity is standing by takes over from it
- [x] Tests: silence while the home answers, taking over when it doesn't, and going home again when the program closes the node

### Finishing

- [x] Measure a port with 300 nodes: memory, processor time while idle, and the cost of a rubbish packet. Put the figures in this plan
- [x] Review every new public item's documentation from the side of a program that isn't Seedling, `State` above all, since Canopy writes one of its own
- [x] Say in `docs/threat-model.md` that one program may run nodes of many meshes on one port, what keeps them apart, and what they share
- [x] Run `cargo fmt`, `cargo clippy --workspace --all-targets`, the scripts in `etc/ci` that cover what changed, and grove's and mesh's tests
