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

| mesh | held | opened in |
| --- | --- | --- |
| 5 hosts | 84 KiB | 0.7 ms |
| 20 hosts | 216 KiB | 2.6 ms |
| 20 hosts and 1,000 devices | 10 MiB | 135 ms |

Nearly all of it is signed statements as encoded: a signature is 3,309 bytes and the key beside it 1,952. They are read only to send to a peer. Three hundred meshes of 20 hosts come to about 65 MiB, which is no trouble. With 1,000 devices each they come to about 3 GiB, so devices are what makes this matter.

## Several nodes on one endpoint

- **A `Port` owns the socket and the `noq` endpoint,** and nodes are added to it. `Node::start` stays, as a port with one node on it, so the mesh process and the tests don't change.
- **The transport splits in two.** The endpoint, the hidden socket and the door belong to the port. Each node has its own handle, with its secrets and identities at the door, its arrivals, its beacons, its paths through relays and its open connections.
- **One task takes arrivals from `noq`** and hands each to its node's queue. A node whose queue is full loses the packet, and the opener sends it again.
- **The door says which node as well as which secret.** A match on the node tag wins. Where a packet authenticates under a secret but its tag is for nobody here, it goes to the node that holds the secret, which answers as its primary identity, as now.
- **Closing a node can't close the endpoint.** `Transport::close` and `wait_idle` act on every connection of the endpoint, so a node has to keep track of its own, including those still in their handshake, and wait for those alone. This is the likeliest place for one node to disturb another.
- **A change to the machine's network** is told to the port, once.
- **Adding a node whose identity is already on the port is refused.**
- Each connection already takes its own transport configuration, so whether it reports addresses, and its limits, can differ between nodes with no fork of `noq`.

### What could pass between nodes today

Each of these is shared by an endpoint, and has to be split or made fair:

- **Packets through relays.** One that arrives over a node's path is tried against that node's secrets only. The door would otherwise let a peer in one mesh open a connection to a node of another.
- **The door's list of recent openings,** 4,096 long with the oldest making way. Someone holding one mesh's leaked secret could push out the openings of every other mesh. Each node gets a share.
- **Handshakes under way.** Each costs signatures and lasts up to 30 seconds. Each node has a cap, past which first packets are dropped and the opener tries again.
- **Packets waiting to be read from paths,** 4,096 over all paths together, become a limit for each node.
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

- **Everything decoded stays in memory, and the encoded statements don't.** Trust, addresses, counters and the comparison of held statements all work from decoded facts and statement IDs. Only sending needs the bytes.
- **`State` gains a way to read signed statements by ID.** Loading hands them over one at a time, so that opening a large mesh doesn't hold all of it at once.
- **Reads happen outside the node's lock,** a batch at a time as a stream has room, so a slow read holds up one stream and not the node.
- **A statement that can't be read is never treated as one the node doesn't hold.** The connection closes and the peer connects again, rather than being sent a list with a gap in it.
- **A statement can be dropped between listing it and reading it.** That is a definite answer, told apart from a failed read, and it is passed over.
- **Of a peer's mesh key statement, only the counter stays in memory.** The statement is read when a counter is refused.
- The mesh process gets the same through its SQLite store. `statement` is already indexed by ID. `announcement` is keyed by node, so it is read by node and checked against the ID.
- Whole nodes aren't put away and brought back. Every host keeps a path open to its Canopy node, so few meshes would ever be quiet enough.

## Limits

- **The program gives each node its limits:** streams at once, bytes waiting on a stream and on a connection, connections, handshakes under way, and paths relayed. The defaults are today's figures, which a Seedling keeps. The Canopy node's own card picks Canopy's.
- **They are fixed for a connection's life.** `noq` can lower a window on an open connection, but not take back what it has already let the peer send, so a pool shared between connections would not hold to its total.
- **The stream limit has to leave room for relaying,** since each path through the node takes a stream and a neighbour may have 512.
- **What waits to be relayed gets a limit for the port.** It is 64 MiB for each node today, which 300 nodes would multiply.

### Memory that the windows don't bound

Found while reading the code, and it affects a Seedling today. `noq`'s windows cover only what grove hasn't read, and grove gathers some items whole before looking at them. A held-statements stream reads its summary at up to 16 MiB before checking whether the peer is trusted, and a peer may have 4,096 such streams open. A statement stream does the same at 1 MiB an item. Someone holding only the stealth secret could have a node hold gigabytes.

This card fixes it for every node:

- A summary is about 8 KB, so anything much longer is refused before trust is settled.
- A connection takes only as many streams at once of each of grove's own kinds as the formats give a use for.

## Connection IDs

- **The program may give the port a maker of connection IDs,** which makes them, at one fixed length, and says of any ID whether it is this process's, another's, or nobody's. Without one they are 8 random bytes, as now.
- **Three answers, and not two,** so that rubbish isn't passed around between processes.
- **A packet for another process is handed to the program whole,** with the address it came from, the address it came to and its congestion mark. The port also takes in packets that another process hands over, as if they had come from the socket.
- **Handshake packets count as well as those of open connections,** since after the first reply the opener uses the ID it was given. Only a packet that opens a connection has an ID the opener chose, and that goes to the door.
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
- Félix settled on #N12 that a DNS name may resolve to 8 addresses, so a Canopy node can have at most 8 processes.

### Keeping the state in step

Two processes can still run one node for a while, in a deploy or a failover, so they have to agree without a leader.

- **A save says which revision of the state it was worked out from.** If another process has saved since, storage refuses it. Grove takes up what changed, works its own change out again, and saves that. A counter or an announcement number can then never be used twice, and nothing is reported twice.
- **Whichever process gets there first does the periodic work.** The other finds it done.
- **The program tells a node to look again** when storage has changed, and the node reads what is new since its revision, or everything where storage can't say. A removal must reach every process that has the node running, so Canopy has to pass these on promptly.
- **Each process has a mesh key of its own,** signed under the counter they share, so no private mesh key goes into storage. Peers refuse only a lower counter, so they accept both. R10 agreed this on 31 December 2026, and this card has made the edits it asked for, to Counters and Shared identities in MIDN and to Mesh key statements in MWIR.
- **Starting raises the counter, as now,** and so does replacing a mesh key. The node's other processes then sign their own keys afresh under it. A raise has to reach them quickly, since until it does, a peer that has seen the higher counter refuses them.
- **A refused counter is read from storage first.** If storage already holds one as high, another process of the same node raised it, and this one only signs afresh under it. If it holds a lower one, another machine really has the identity, and it is dealt with as now. If it can't be read, the process raises nothing, reports nothing, and tries again.
- **The time a node has been running** is the longest that any process has saved, and never goes back.

With one process no save is ever refused, so a Seedling behaves as before. Draining the mesh process can rely on the same rules.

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
- A flood of rubbish, and one of real first packets under one mesh's secret, while another mesh's node still takes connections
- The number of dear checks made for each rubbish packet, counted rather than timed, so that it holds on any machine
- A statement that can't be read, which closes the connection rather than leaving a gap
- Two ports sharing one state, for one node at two addresses: both answer, neither reports a shared identity through any number of renewals, and a removal taken in by one reaches the other
- Two processes saving at once, where the second works its change out again
- A process standing by, which stays silent while the home answers and takes over when it doesn't
- An identity that really is on another machine, which is still reported
- A counter refusal whose counter storage already holds, which signs afresh and raises nothing, and one where storage can't be read, which raises nothing and reports nothing
- Every test there is now, unchanged, since a port with one node has to behave as before
