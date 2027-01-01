# Plan: mesh and relays

How the mesh gets built, and what is still undecided.
The behaviour is in the specs under `.workhorse/specs/mesh/`, starting from the Seedling mesh spec (MESH), and the work is split into the work cards on R10.
Each child card writes its own plan. This one holds what more than one of them needs.

## Order of work

The work cards are in this order. The first two land on `main` by themselves, since nothing in them is specific to the mesh. Everything after them merges into R10's branch and lands through R10's own pull requests.

- [x] `aws-lc-rs` in place of `ring`, with post-quantum key exchange (#S10)
- [x] `noq` in place of `quinn` for operator connections (#C11)
- [x] Update R10's branch from `main` once `noq` has landed, before starting on mesh connections
- [x] Update it again once #X10 has landed, then write the mesh's firewall rules into the specs, before the membership card
- [x] Hidden, encrypted connections between two nodes (#F11)
- [x] Link to the wire formats spec from the identity and connections specs, once #F11 has merged and the file is on this branch
- [x] The crypto provider back in the protocol crate, before R10's first pull request (#K11)
- [x] Mesh messages that are arrays used as structs become maps, and room for later versions, before the first release (#Q12)
- [ ] What a stolen signer removed can still be undone after it signs its own departure, before the first release
- [ ] Servers vouching to each other for when they first held each statement, before the first release
- [ ] Trust in a device that nobody has heard from for a year ends, before the first release
- [ ] Figures on how the mesh's links do, in the reports to Canopy, before the first release
- [ ] Connections no longer crawling when traffic starts at the wrong moment, or stopping for a minute on a lossy link, before the first release
- [ ] A join also showing the operator the servers that the other side can't read, before the first release
- [ ] The mesh keeping its speed on links that lose more than 2% of packets, before the first release
- [ ] BES's own private enterprise number, before the first release, as soon as Félix has registered it
- [x] Membership, and joining by ticket (#L11)
- [x] Named migrations for the mesh state database, before another card changes it (#A12)
- [x] Services linked between hosts, with the connection log (#F12)
- [ ] In Canopy: each machine's node ID, with a second one refused until an administrator allows it, then Canopy's own node in each environment's mesh
- [ ] Joining through Canopy
- [ ] Relaying and several paths
- [ ] In Canopy: relaying, and serving its API over the mesh
- [ ] Canopy calls over the mesh
- [ ] Draining the mesh process onto a newer version on upgrade
- [x] Service discovery (#M12)
- [ ] In Canopy: the join page, with the mesh app to install
- [ ] Phones and laptops
- [ ] Follow-ups: taking over hostnames and IP addresses, and research into replacing the mesh process with no connection dropped
- [ ] Optional: try the finished mesh through a FortiGate, if we get one

**The first release comes part way through.** Félix uses the enterprise number's work card, PC-16, as the boundary: that card and every one above it on R10 have to land for the first release, and those below it don't. Félix's plan, from 1 January 2027: the private enterprise number is expected in the week after, and once its card has merged here, along with those marked above as coming before the first release, what R10's branch holds goes to `main` and is released. Canopy's cards start then, and the rest of this list goes on after it, landing through later pull requests of R10's. From that release on there are nodes in use, so:

- A change to the wire formats has to work with nodes that don't have it, or say what happens with them. A message with fields is a map with numbered keys, and an array is only for a list or a plain pair, as Félix decided on 1 January 2027. MWIR leaves room for changes: unknown fields, items, kinds and results each have a rule, and a new field in the mesh key statement can tell a peer in the handshake what a node supports. Nothing should be worked out from what a peer leaves out, unless the first release leaves it out too and means the same by it.
- `mesh.db` and `connections.db` hold real meshes, so a change to either is a migration.
- A version that adds a node type, a kind of statement or an identity key algorithm has to have an upgraded server take up what it kept and couldn't read until then. #Q12 has an older server keep such statements, and leaves taking them up to the version that can read them. Announcements and secrets kept that way are in the `statement` table, and have to move to their own.
- The first upgrade to a release that can drain still drops every mesh connection once.

Work in other repositories, such as Canopy and the Tamanu apps, can't merge into R10's branch and lands in its own repository. Each Canopy card has to be in service before the Seedling card after it is used.

### Canopy's side

Canopy is a full node of each environment's mesh. Félix's intent is that a mesh is functional locally with no Canopy, and that with Canopy it is a first-class experience: joining with no steps, a relay that every site can reach, invite links that work from anywhere, and a page that installs the app.

- **Cards, created in the Canopy workspace:** node IDs, the Canopy node, relaying and serving its API over the mesh, and the join page. Journals are outside this stream, as [below](#diagnostics-and-journals).
- **Joining reuses tickets.** Canopy gives each enrolled host a ticket for its node over its API, and the host redeems it as it would any other. Each admits the other, so a mesh that a site had before comes in whole. The host always connects outwards, so nothing has to reach into a site.
- **Tickets get an endpoint of their own.** Canopy keeps every status push in full as history, so a ticket sent in one would leave a secret there.
- **Canopy relays,** at a relay cost of 10, so servers nearby come first and phones last. It can't read what it carries. How much it carries is Canopy's to limit, since it pays for the traffic.
- **Calls to Canopy go to its node over the mesh** when a host has no route of its own. The peers in between only relay, and Canopy sees which node called and by which path, so nothing has to mark a relayed call.
- **Its node tells hosts their public addresses,** as any peer does, so Canopy needs no endpoint for that.
- **Its node is an ordinary host signer,** as Félix settled on 31 December 2026. The mesh gives it no more and no fewer rights than any other host, so it can find and use its peers' services wherever their access takes in host nodes, and can remove a node or rotate the secret. Which of these Canopy offers its administrators is for Canopy's own cards. The first of them leaves out starting a removal or a rotation. What the specs still say of a Canopy node is how Canopy runs one, or how a Seedling connected to Canopy behaves.
- **It keeps a mesh recoverable.** With every other host signer gone, Canopy can still admit a replacement server to the same mesh.
- **What it costs.** Canopy holds an identity key and the current stealth secret for each mesh. It could already have a host admitted with no operator asking, but a stolen key goes on working after a breach is closed, until the hosts remove that Canopy node. Whoever has the key can do whatever a host signer can.
- **Sites have to allow UDP 6374 out to Canopy** for all this. An enrolled host holds `mesh_port_blocked` where they don't, including one that has not managed to join yet. A host that isn't enrolled holds nothing about Canopy. Enrolment, monitoring and backups go on over HTTPS regardless.
- **Many meshes behind one port,** served by one process or several, as [Connections on demand](#connections-on-demand) sets out.
- **One mesh for each environment.** Canopy has no record called a deployment. Its groups hold environments, such as production and test, and the note in its Groups spec says that others call an environment a deployment. One mesh for a whole group would let test servers reach production's services.
- **Hosts join as host signers.** If they joined as members, nothing could join while Canopy was out of reach, and a type can't be changed later.

## Structure

- **Protocol crate.** The protocol goes in a standalone crate (grove), because it has to run without Seedling in phone apps and on users' computers, Windows included. It holds no Seedling types and does no supervision, storage layout or container networking of its own. It keeps no keys either: the program around it hands it an identity's 32-byte seed, and takes its state back through a trait.
- **Crates.** The operator interface's crypto provider is in `seedling-protocol`. Grove shares nothing with it, since the key exchange groups are all that provider changes and grove replaces them. Grove takes `aws-lc-rs`'s default provider directly, and doesn't depend on `seedling-protocol`, so a phone app doesn't pull in the operator interface's client. Grove isn't published. The name `grove` is taken on crates.io, so publishing it needs another name, which the phones and laptops card chooses. CI already builds grove for Android and iOS, and runs its tests on Linux, macOS and Windows.
- **Mesh process.** The mesh runs as its own process from the start, supervised by Seedling. The daemon and the mesh process are upgraded separately, so the interface between them has to be versioned, and the daemon has to be able to direct a mesh process one release older than itself. Félix decided on #L11 that an upgrade drains the running mesh process onto the new one by itself: the new one takes new connections and the old one finishes its own up to a time limit, with the operator's Replace as the override. #L11 doesn't build it, and until its card lands the operator replaces the process. Connection IDs need no change for it, since only the node that issued an ID reads it.
- **The mesh state database.** `mesh.db` takes migrations as named files, created with their own `just` command and collected by the build, under the rules for the runtime's database (#A12). One runs before the state key is loaded, so it can change a table and cannot read or write what is encrypted in it. A database holding a migration the running build does not carry leaves the state unusable: the process goes on answering the runtime but stops listening, beaconing and connecting, the runtime holds `mesh_state_unusable`, and discarding is refused, since nothing is damaged.
- **Finding services.** The search is in grove, as `Node::search`, so that a mesh app has it too (#M12). It gives each node's answer as it arrives, and ends when it is dropped. Which tags mark a Tamanu server or a diagnostics endpoint is left to whoever builds the app launcher and the diagnostics collector.
- **The connection log** is a database of its own, `connections.db` in the mesh directory, with its own migrations and `just connections-migration` (#F12). It is kept apart from the mesh state so that damage to it can't take a node off its mesh, and leaving or discarding the mesh doesn't empty it. It goes into `seedling-logs` backups, and a host keeps 7 days of what a successful backup holds and otherwise 90 days, up to 1 GiB.
- **Containers reach the mesh through `sdl-mesh`,** a persistent TUN device the daemon makes and routes the mesh prefix to. The mesh process attaches to it with no added privilege and runs a TCP stack in user space, so that an app's connection completes only once the far end has accepted (#F12). Access, queries and the wire format of services are in grove, so the phone apps can offer and use services too, and a phone's VPN interface hands over packets as the device does. Draining has to settle which process holds the device and writes the connection log while two run.
- **Built-in services are at ports above 65,535** (#Q12), which no TCP or UDP port can be. One that comes with a later release can't clash with a port an operator has used, and no app can be linked to one, on hosts of the first release included. It also means the daemon can't reach one through `sdl-mesh`, as an app reaches a link, so the first card to build one gives it another way through the mesh process.
- **A statement's ID takes in its signature as well as its body** (#Q12). A server can't check a signature by an algorithm from a later version, and only keeps the statement and passes it on. With an ID from the body alone, one false copy of a removal planted there first would keep the real one from getting past it. An identity key algorithm added later has to be one where nobody without the key can turn one valid signature into another, as ML-DSA is and plain ECDSA isn't.
- **Keep the way open** for running the mesh on a server that has no Seedling, and for taking over hostnames and IP addresses. A link must not assume that its destination was a hostname.
- **Operator Interface and CLI.** Each child adds the methods and commands for what it builds, and specifies them in `interface/` as it does. Everything in the console's Mesh page needs a command as well. Events for the mesh go in `interface/events.md`, and the console's Events page sorts every type of event into a kind, so new ones need a place in that table.
- **The threat model.** #F11 started its mesh sections, with what the mesh defends against, what a stranger holding the stealth secret can still do, and the mitigations for identity and connections. #L11 and #F12 added trust and services, and each section says relaying isn't covered yet, which the relaying card adds.
- **Documents each child keeps current.** `docs/threat-model.md` and the guides change with the card that changes what they describe. The recovery guide has to give one set of steps for replacing a server, whether or not the old one is still up: the new one joins as a new node, links and access lists are repointed to it, and the old one leaves or is removed as retired.

## Invites before there is a mesh app

The mesh app for phones and laptops doesn't exist yet, so the membership card builds only tickets. "New invite" offers the two host types and gives a ticket to copy, as in the mockups "New invite, first version for hosts only" and "New ticket for another host". Links, PINs, QR codes and the device types in the dialog come with the phones and laptops card. Nothing in the console mentions them before then.

## The private enterprise number

A node's certificate carries its mesh key statement in an X.509 extension, whose object identifier needs a private enterprise number from IANA, and BES hasn't got one. #F11 builds with 32473, which RFC 5612 sets aside for examples, held in one constant so it can be swapped. Félix registers the real number, and its own card swaps it in.

Two nodes with different numbers can't read each other's certificates, so they can't connect. There's no migration: every node has to change at once. That's why the swap lands before any mesh is in use, and in the worst case before R10's own pull request merges. Whatever BES assigns under its number needs recording somewhere, so one identifier is never used for two things; #F11 takes `.1.1` for this extension.

## Transport library

`noq` replaces `quinn`. It is a maintained fork with multipath. iroh itself is out, because it can't yet do post-quantum identities.

#C11 found the swap small, and moved the web interface's WebTransport endpoint to `noq` as well, through `web-transport-noq` in place of `wtransport`. `quinn` is no longer compiled at all. It stays in `Cargo.lock` only for a feature of `reqwest` that Seedling doesn't turn on.

`kuic`, the QUIC library that the `moq` project made for itself out of `quinn` in place of its `noq` fork, was read on 29 December 2026 and doesn't fit as it stands:

- **It can't hide the mesh.** Grove protects first packets with keys made from the stealth secret, which it gives `noq` through its crypto traits. Those of `kuic` are private to the crate, and it always derives the keys as RFC 9001 does.
- **It has no async layer to build on.** The one it has is inside `moq-tokio`, public only for tests and free to change in any release.
- **It is very new,** first published on 6 December 2026, and only `moq`'s own crates that are published use it.

It has multipath, address reports and a BBR3 without the first two of the faults below (the third was not checked there). It uses the same multipath and address report codes as `noq`, so changing later need not change what goes over the wire. Look again if it opens its crypto traits, or if `noq` leaves 904 and 936 standing.

What #C11 found in `noq` 1.7.0 that the mesh has to allow for:

- `RecvStream::read_to_end` fails with `ClosedStream` when an earlier read already reached the end of the stream, as happens when a short message arrives whole. #C11 works around it in Seedling's core crate and #F11 separately in grove. It is fixed upstream (pull request 948) but not released, and the workspace `Cargo.toml` carries a note to drop the workarounds on a later version.
- Grove takes `noq` with default features off and without `platform-verifier`, since the mesh has no certificate authorities.
- Two open upstream issues are panics that multipath can reach: 904, closing the first path before the handshake is confirmed, and 807, losing the last path with ACK frequency turned on. Grove keeps multipath off, so 904 holds up only the [second part of relaying](relaying-second-part.md), which turns it on. #G12 found that 807 can't happen while ACK frequency is off, as it is in grove.

What #G12 found measuring BBR3 on a simulated network, which the mesh works around in grove's `transport/congestion.rs`:

- **A quiet connection forgets how fast its link is.** BBR3 clears the mark for "the application had nothing more to send" and sets it again for the current round in one `else if`, so an acknowledgement that ends one application-limited period cannot open the next. Idle stretches then count as measurements of the link. A connection through one relay that had been idle for a minute carried between 0.1 and 0.8 Mbit/s over its first 8 seconds on a 20 Mbit/s link, against 1 to 2 seconds to full speed with the workaround. This is upstream issue 873, open since October 2026 and unanswered, filed by someone outside BES.
- **A new connection can take its round trip to be far too short.** BBR3 keeps its sent packets per packet number space, but the `Controller` trait it is reached through carries no space, so its implementation files every packet under the data space. A TODO in the source says so. An acknowledgement of a handshake packet can then match a data packet with the same number, and the round trip is measured from when that one was sent: a connection with a 66 ms round trip measured 2 ms and stayed at 0.5 Mbit/s until the measurement expired about 10 seconds later. It was described and fixed in the `moq-dev/noq` fork in September 2026 (its pull request 3).
- **A connection can settle on a speed far below its link's as it starts to carry traffic.** #Q12 found this on 1 January 2027, as a test that failed about once in 70 runs, and R10 traced it. BBR3 drops to a window of about four packets for a moment every few seconds to measure the round trip, which it calls ProbeRTT. Its specification says to ignore the speeds measured then, and `noq` 1.7.0 doesn't. Traffic that begins during one counts as rounds in which the link got no faster, and after three BBR3 takes the link's speed to be what it was while idle. A connection through one relay offered 4 Mbit/s fell to 0.25 Mbit/s and took about 9 seconds to reach 4. It happened in 14 of 820 runs, and in none of 484 with either fix below. Nothing in it depends on relaying, though only a relayed connection has been seen to do it. **The workaround for this one isn't built yet.**
- **All three are dealt with in upstream pull request 936,** a maintainer's draft that reworks BBR3 and brings in the fork's fix for the second. For the third it adds one line at the start of `handle_probe_rtt`, `self.app_limited = Ord::max(self.delivered + self.inflight, 1);`, which was one of the two fixes tried. The other was in grove's wrapper, telling BBR3 that there is little to send whenever its window is at four packets or fewer. On a link with a large window ProbeRTT stops above four packets, where that wouldn't catch it. The pull request was still a draft on 1 January 2027, so BES has nothing to report. R10 watches it and 873, beside 904 and 807.
- **The workaround has to come out in the same change that takes a `noq` release with 936 in it.** As the draft stands, BBR3 is marked as having little to send only through a new `Controller` method, `on_app_limited`, which does nothing by default. A wrapper that doesn't pass it on would still compile, and would leave BBR3 never told.

**A congestion controller of our own is possible, and isn't needed for these three faults.** Félix asked on 1 January 2027 about plugging in C4 (`draft-huitema-ccwg-c4-spec`) without ECN. `noq` takes any controller through its public `Controller` trait, and which one a node uses never shows on the wire, so it can change in any release. What was found:

- **C4 would fit.** The trait gives send times, losses, round trips and whether the application had little to send, and takes a window and a pacing rate. It says that packets were marked for congestion but not how many, so C4's own use of ECN can't be built. `noq` has no setting to stop marking packets as ECN-capable, so a mark still has to be taken as congestion.
- **C4 is still moving.** The draft lets a slow connection lose far more than 2% before backing off. The code in `picoquic` has backed off above 2% at any speed since 6 December 2026, and the changes went on through December. The only Rust port found is for `quinn` and follows an older draft.
- **The gap worth closing is loss above 2%,** which is where BBR3 takes a loss for congestion (`LOSS_THRESH`). Raising that one constant to 20% made most of the difference on a simulated 10 Mbit/s link with 30 ms each way, using the nested prototype. Medians of three 8-second runs over one link, nested, in Mbit/s:

| loss | Cubic, not nested | BBR3 as it is | BBR3, limit at 20% |
| --- | --- | --- | --- |
| 1% | 1.8 | 7.4 | 8.2 |
| 3% | 1.1 | 5.7 | 7.2 |
| 5% | 0.9 | 2.5 | 6.5 |
| 8% | 0.7 | 1.0 | 4.0 |

Two of the 12 runs over two links with the limit raised carried nothing, for the reason given below. A raised limit also takes more from others on the same line: somebody testing pull request 936 found a Cubic connection left with 90 KB/s beside it, against 700 beside an unchanged one. `noq` has no setting for the limit, and that person has asked for one there.

**The mesh stays on BBR3, and can improve on it with what a released `noq` allows,** as Félix settled on 1 January 2027. It doesn't switch to a controller from elsewhere, and it doesn't wait for `noq`'s own BBR3 improvements. So grove's wrapper can work around faults, and can change how BBR3 deals with loss.

`noq` 1.7.0 has no public setting for the loss limit: of `Bbr3Config`, only the initial window can be set. But grove's wrapper decides which lost packets BBR3 is told of. Measured on 1 January 2027, keeping quiet about them until losses pass a limit of the wrapper's own does as well as changing the constant did. The prototype is in `.workhorse/working-docs/r10/prototypes/loss`. Medians of 20 runs of 10 seconds on a simulated 10 Mbit/s link with 30 ms each way, in Mbit/s:

| loss | one link, now | over 10% | over 20% | nested over two links, now | over 10% | over 20% |
| --- | --- | --- | --- | --- | --- | --- |
| 0% | 8.9 | 8.9 | 8.9 | 8.1 | 8.2 | 8.4 |
| 1% | 7.8 | 8.7 | 8.7 | 4.8 | 7.9 | 8.0 |
| 3% | 5.0 | 8.2 | 8.1 | 2.4 | 5.6 | 7.0 |
| 5% | 2.6 | 7.0 | 7.1 | 0.8 | 2.0 | 5.6 |
| 8% | 1.2 | 3.7 | 6.2 | 0.3 | 0.4 | 2.1 |

"Over 20%" has BBR3 told of losses only while more than 20% of about the last 64 packets were lost. Losses that came in runs of four packets on average gave smaller gains of the same kind. Passing on one loss in ten did less well up to 5%.

- **What it takes from others.** Beside one Cubic connection on the same 10 Mbit/s link without loss, a mesh connection left it this much, in Mbit/s, where the last column is what another Cubic connection left it:

| the link's queue holds | now | over 10% | over 20% | Cubic |
| --- | --- | --- | --- | --- |
| 25 ms | 3.8 | 2.8 | 2.3 | 4.7 |
| 100 ms | 6.2 | 5.3 | 5.2 | 4.9 |
| 400 ms | 7.2 | 7.1 | 7.0 | 5.5 |

  So it takes more than its share only where the queue is short. With 3% loss the Cubic connection got 1.2 Mbit/s whatever was beside it. Beside BBR3 as it is now with no loss, the two stayed about even; with 3% loss, it was left about 2.2 in place of 2.9.
- **Delay.** On a link without loss, the round trip under load didn't change. With loss the middle one stayed the same and the highest twentieth rose by up to about 65 ms: nested over two links losing 5%, from 128 to 192 ms.
- **Not covered:** real links, links much faster or slower than 10 Mbit/s, and nested connections sharing a line.

**The runs that carried nothing had nothing to do with the limit.** After several bursts of loss `noq` takes it that the link no longer carries large packets, goes down to 1,200 bytes, and waits a minute before trying larger ones. A hop then has no room for the packets of a path through it, which need `HOP_ROOM`, and `Hop::send` drops every one. BBR3 as it is now does this too: of 16 three-minute runs through one hop with 5% or 8% loss, two stopped for over 60 seconds and closed. With `black_hole_cooldown`, a public setting, at 2 seconds in place of 60, 5 of 32 runs had such a drop, none closed, and the longest stop was 4.4 seconds.

One thing to look for in those figures is delay under load. `rayfish`, which also runs on `noq`, measured its BBR3 as slower than Cubic on a 100 Mbit/s link with a 40 ms round trip and up to 2% loss, with round trips of up to a second under load from a full queue. It carries TCP inside datagrams and ran a different build, so its speeds don't carry over to the mesh, and ours had BBR3 well ahead on lossy links. The mesh's delay under load hasn't been measured.

What #F11 found building grove, which later cards have to keep true:

- **Never call `noq`'s `rebind`** with a new socket wrapper. `noq` takes the sender it answers strangers with from the socket when the endpoint is made, and a new wrapper would hand it one that sends. Swap the socket underneath the wrapper instead, which matters to whatever handles a host's network changing.
- **`grease_quic_bit` stays off,** since a beacon is told from QUIC by that bit being clear.
- **Connection IDs are never validated,** so `noq` can't send a stateless reset in answer to a packet recorded and sent again.

## Figures for Canopy

Félix asked on 1 January 2027 for data about the mesh to reach Canopy, so that later choices rest on real sites. This goes in the first release, since nothing can be learnt about the time before it.

**Canopy needs no change for it.** It keeps the detail of every Seedling report whole, in a history stored by week that nothing deletes. The Seedling report already has a `mesh` member. Showing the figures is for #canopy/A9, and until then they are there to query.

What the figures have to answer:

| question | what answers it |
| --- | --- |
| Do sites lose more than 2% of packets, where BBR3 slows down? | packets sent and lost to each server, and how many minutes were above 2% |
| Is that loss random, or a full link? | loss while busy apart from loss while quiet, and the lowest and highest round trips |
| Does heavy traffic make everything else slow? | the lowest, middle and highest round trips |
| How often are relays used, and for whom? | how each server is reached, and by way of which others |
| Is UDP 6374 open where it should be? | the servers out of reach, and why |
| Do links carry large enough packets? | the largest packet found for each link, and how often it shrank |
| Which networks do links run over, and does IPv6 get used? | the address each connection uses, and whether it leads over the tailnet |
| Do connections last? | connections opened and lost, and restarts of the mesh process |

- **Totals, not rates,** since the mesh process started, with when that was. A report that never arrives then loses detail and not the count.
- **Every 15 minutes rather than every minute.** At about 300 bytes for each other server, a host in a mesh of 20 would otherwise add about 8 MB a day to Canopy's history. Every 15 minutes it is about half a megabyte.
- **Nothing is held back from Canopy for privacy.** In most deployments Canopy will have a node in the mesh, which sees what any other node does, so addresses go in, and so do the links to phones and laptops once those can join. Félix settled this on 1 January 2027.
- **What Canopy's node will see for itself stays out**, unless it is needed beside the figures. That node will hold every membership statement, and each node's announced addresses, description and latest stealth secret, so the report doesn't count or repeat them.
- **The links themselves have to be reported.** No node sees the delay, loss or traffic between two others, which address they use, or why one can't reach the other. Routes tell a neighbour only the best path and its cost, as they stand now. How each server is reached goes in the report as well, since the first release comes before Canopy's node and the figures mean little without it.
- **Only direct connections are measured,** as grove already does for its route costs. The servers at each end of a relayed path report their own hops.
- **A server that can't reach Canopy** is still covered from the other side by the servers that reach it.

## Diagnostics and journals

Félix decided on 1 January 2027 that the mesh stays the mesh, since it will land before the other vision cards that came out of the same design session. What is built on it for diagnostics belongs to those, and relies on the mesh being there.

- **Here:** the figures above, in the report that each server already sends, and calls to Canopy over the mesh, which keep that report arriving while a server has no route of its own.
- **On #bestool/V5:** the journal, and copying it between servers over the mesh. R10 had a work card and a section of the services spec for the copying, and both went there on 1 January 2027, in an issue.
- **On #canopy/A9:** taking in journal records, those that a peer uploads included, and showing what comes in.
- A report that can't be sent is lost with the figures in it, until the journal exists to keep it. The totals carry on in the next.

## Compared with rayfish

[rayfish](https://github.com/rayfish/rayfish) 0.5.25 was read on 1 January 2027, from its source. It is a peer-to-peer VPN for people's own computers, phones and servers, written in Rust on iroh, and calls itself experimental. It and grove share `noq` underneath.

| | grove | rayfish |
| --- | --- | --- |
| who admits and removes | any signer, each judged by its own history | whoever holds the network's one private key, which is copied to each coordinator |
| taking that right away | remove the signer, and undo what it did | no way found: a coordinator can't be kicked, and the key is never replaced |
| how changes spread | signed statements between any nodes | a signed list, found through the BitTorrent DHT or passed on by a peer |
| with no internet | everything works | members already connected go on, and it finds others on the same network |
| no direct route | other servers relay, over several steps | iroh's relay servers, and never another member |
| hidden from scans | yes | no, and the DHT record lists some members |
| keys | post-quantum identity and key exchange | Ed25519 and ordinary key exchange |
| what it carries | services that an operator offers and links | IP packets between computers, behind a firewall on each |
| message formats | maps, so fields can be added | arrays, so a new field needs a new protocol version |
| a computer that runs nothing else | not yet | yes, including without root |

Nothing in it is a reason to change the design. What it solves that the mesh doesn't is mostly for people's own devices, so it is worth reading again for the phones and laptops card:

- It closes a phone's connections after two quiet minutes but leaves the VPN and DNS up, so the next packet reconnects.
- It asks encrypted public DNS before the local network's, since a hotel's or airport's can answer every name with its own page. It does the reverse for names an operator configured, which may only exist locally.
- It stops Tailscale on the same computer from sending its own traffic through the mesh. That can't happen on a server, where mesh addresses never reach the host's own network, but could on a laptop.
- It needs no root where it offers a proxy rather than a network interface, which could suit a locked-down laptop.

## Cryptography

- The mesh uses `aws-lc-rs`'s default provider with X25519MLKEM768 as its only key exchange group. It shares no provider with operator connections, since the groups are all that theirs changes.
- **Node IDs:** SHA-256 of the identity key, as for operator key fingerprints. Félix chose it over BLAKE3, whose speed doesn't matter for hashing one key and which would be one more dependency to build for phones.
- **Key exchange:** X25519MLKEM768, required on both ends. Operator connections also accept X25519 for older clients, and the mesh has none to carry.
- **Identity keys:** ML-DSA-65. SLH-DSA-128s was the alternative, and LMS and XMSS were ruled out.
- **Mesh keys:** P-384 to start, and ML-DSA later. ML-DSA-65 on both sides already works in `noq` through `rustls` raw public keys, but the handshake was about 11 KB one way and 9 KB the other, which matters on poor links.
- **Sealing:** the TPM seals the identity key where there is one, as it already does for Seedling's secret key. What is kept is the 32-byte seed the ML-DSA key is made from. #F11 made Seedling's key file code keep any 32-byte key under the secret key's rules, reporting a missing or unreadable key without making another.
- **Avoid** `noq`'s `ring-ml-kem` feature. It uses the `ml-kem` crate, whose README says it has never been audited.

ML-DSA libraries, as checked on 25 December 2026:

| library | state |
|---|---|
| `aws-lc-rs` 1.20.0 | Chosen. Stable ML-DSA, by far the most used of these, and the default in `rustls`. C and assembly, so phone builds take more work |
| `ml-dsa` 0.1.3 | Pure Rust. Its README says it has never been audited |
| `libcrux-ml-dsa` 0.0.13 | Partly formally verified. Four advisories in 2026, all fixed |
| `fips204` 0.5.2 | Pure Rust. Two advisories in December 2026, both fixed |

Worth watching: Graviola, a `rustls` provider that builds without a C compiler. It has ML-KEM and no ML-DSA yet.

## Staying hidden

#F11 built this on `noq` 1.7.0 with no fork. One endpoint serves every accepted secret: the socket under it works out which secret a packet that opens a connection is under, and `noq` is given that secret's keys when it asks. Every reply `noq` would make to a stranger, such as listing the versions it accepts or answering a short connection ID, goes through a sender that discards it. The cost is that an opener whose very first packet is refused times out without being told.

The secret covers the packets that open a connection and nothing after them. Félix decided against disguising the rest: masking the QUIC version would have hidden only that the traffic is QUIC, while the addresses, the port and the timing already show that two hosts are talking. The mesh uses QUIC version 1 as everyone else does, so there is no private version to hide, and a connection once open doesn't depend on the secret at all. That also means a rotation can't interrupt a connection, and no former secret has to be kept for one.

A firewall can recognise the traffic as QUIC, which costs nothing, since sites are required to allow the port.

### The handshake

Measured by #F11 with a round trip of 100 ms, the acceptor's first reply is 7,919 bytes, 719 more than the 7,200 QUIC lets it send before the opener's address is proven. That costs one round trip each time two nodes connect, about 340 ms in all to be accepted. Connections are long-lived, so nothing was done about it. A third datagram in the opener's first flight would avoid it.

### Clocks between machines

#C11 backdates WebTransport's certificate by an hour, because a browser whose clock ran a little behind would refuse one made that instant. The mesh avoids the problem by never comparing times from two machines. Counters order the mesh key statements, and the signer that redeems an invite times its expiry by its own clock. For a link that a phone issued and a server holds, the server counts from when it accepted the link.

## Nested QUIC

Tested on 25 December 2026 with real `noq` 1.7.0 connections over a simulated network in one process. Nested QUIC is workable. It needs BBR3 on poor links, and the mesh has to manage paths itself.

Each link had its own connection between neighbours, and the end-to-end connection travelled as datagrams inside those. "Plain" is one ordinary QUIC connection routed over the same links. Speeds are the median of three 8-second runs, in Mbit/s.

| network, per link | links | plain, Cubic | nested, Cubic | plain, BBR3 | nested, BBR3 |
|---|---|---|---|---|---|
| 20 Mbit/s, 10 ms, no loss | 1 | 19.2 | 18.6 | 18.7 | 17.5 |
| | 2 | 19.2 | 18.6 | 18.5 | 14.3 |
| | 4 | 19.2 | 18.5 | 17.8 | 15.7 |
| 20 Mbit/s, 10 ms, 1% loss | 1 | 5.9 | 5.3 | 16.1 | 15.0 |
| | 2 | 2.1 | 2.0 | 12.4 | 11.0 |
| | 4 | 0.6 | 0.6 | 9.3 | 4.0 |
| 2 Mbit/s, 50 ms, 2% loss | 1 | 0.9 | 0.8 | 1.7 | 1.3 |
| | 2 | 0.3 | 0.3 | 1.2 | 1.0 |
| | 4 | 0.2 | 0.2 | 1.1 | 0.8 |

- **Nesting costs little on a clean network,** about 3% with Cubic at one link or four.
- **Loss matters far more than nesting.** Cubic, the default, collapses on lossy links with or without nesting. BBR3 at both layers was between about 2 and 7 times faster than nested Cubic there. BBR3 for the hops with Cubic inside gained nothing.
- **BBR3 everywhere, at both layers,** is what the mesh uses, as [Open questions](#open-questions) records.
- **BBR3 costs some speed when nested,** between 7% and 22% on a clean network, and more than half over four links with 1% loss. The spread between runs was wide with loss, so those figures are rough.
- **These runs used fresh, busy connections,** so the first of the two BBR3 faults in [Transport library](#transport-library) cannot have touched them. The second may be part of why the spread was so wide, which is a guess rather than something measured.
- **Acknowledgements don't pile up.** Nesting raised return packets on each link by about 2 times, and by up to about 2.5. They didn't multiply with each hop.
- **Packet size.** Each link has to carry at least 1,247 bytes of UDP payload, with 9 bytes allowed for a mesh header. That is an MTU of 1,275 over IPv4 or 1,295 over IPv6. A link with an MTU of 1,280, such as one over Tailscale or WireGuard, just fits over IPv4 and doesn't over IPv6. Near the limit, `noq`'s MTU discovery has to search in smaller steps than its default.
- **The queue for each hop** made no clear difference between 32 KB and 1 MB.

### Moving a live connection

With a relay open as a backup path, the direct link was cut during a transfer and later restored.

| how the dead path is dropped | longest pause |
|---|---|
| The mesh closes it after 400 ms of silence | 0.9 s |
| The mesh closes it after 1 s of silence | 1.5 s |
| `noq` closes it, with a path idle timeout of 3 s | 3.5 s |
| Never dropped during the outage (idle timeout of 30 s) | No recovery until the direct link returned |

The connection survived, and moved back to the direct path with no noticeable pause. What that asks of the [second part of relaying](relaying-second-part.md):

- Probe paths and close dead ones. `noq` keeps preferring a path marked available after it goes dead, and marking it as a backup isn't enough, because data already sent on it isn't resent until the path is closed.
- Apply the same choice at each end. `noq` doesn't copy a path's status to the other end, and in an early run without this the relay path was dropped as well and the connection failed.
- Try a closed direct path again.

Only the end that opened a connection can add a path to it, and `noq` refuses one from the other end. Where central opened a connection to a facility through a relay, and only the facility can reach central directly, the facility opens a new direct connection instead. Streams begun after that use it, in either direction, and those already open finish over the relay, so nothing is dropped. The relayed connection closes once nothing is left on it. A long-lived stream, such as a linked Postgres connection, stays on the relay until the app ends it. `noq`'s own NAT traversal extension might move it too, but it is not a standard and has not been tried.

### Turning delay and loss into cost

Every node adds its own link's measured quality to the path costs it is told, so the formula is the same everywhere, Canopy's node included, and goes in the relaying spec. The scale is a host's relay cost of 1: a relay is worth taking when it saves about that much.

- **Delay adds 1 for each 200 ms of round trip,** in proportion, so a relay through a host wins on delay alone when it saves more than 200 ms.
- **Loss adds 1 for each 2% of packets lost,** in proportion. Under BBR3 a direct link losing 1% ran at 15.0 Mbit/s against 14.3 for a clean path through one relay, so the crossing point is a little above 1%, and loss counts for far more than delay. One point for each 5% would keep a link losing 4% direct, though going by those runs it would carry well under what the relay does. Loss above 2% wasn't measured, so this is a starting point.
- **Measurements are smoothed, and a path is changed only for a clear gain.** Otherwise two paths of nearly equal cost trade places with every sample, and each change is told to the rest of the mesh.
- Costs go on the wire in thousandths, and the formula sits in one place in grove, so retuning it after real sites are measured is cheap.

### Not covered

The tests ran in one process, with no real network, devices, CPU limits or competing traffic. Sharing traffic across several paths wasn't tested properly. An early run that shared a direct link and a relay reached 32 Mbit/s over two 20 Mbit/s routes, which is promising. One of the 162 speed runs moved no data at all (four links, no loss, Cubic, 1 MB queue). It didn't happen again in 40 reruns and wasn't explained.

## Prototypes

The test programs are in `.workhorse/working-docs/r10/prototypes/`. They are throwaway code for the connection and relaying cards to refer to. Each is its own crate, outside Seedling's workspace.

- `nested`: `cargo run --release -- <mode>`. `smoke` is a quick comparison, `fail` cuts and restores the direct link, `mtufine` finds the smallest link that works, `stall big` and `stall small` repeat the run that stalled, and `matrix` is the full speed comparison, which takes several minutes.
- `stealth`: `cargo run`. It connects with ML-DSA keys and a stealth secret, and then probes the endpoint as a scanner would. Grove supersedes it.

- [ ] Before R10's first pull request, copy out anything from the prototypes worth keeping, since the folder is emptied when that merges

## Compression

The operator interface has no compression, which Félix recalls was judged not worth it for operator traffic. General traffic over a mesh link is a different case, and the poor links the mesh exists for are where it would pay most.

Three parts of this are settled.

It is not the connections card's. Compression has to happen before encryption, so a relay sees only ciphertext and can do nothing; only the two ends can. The connections card's own traffic is handshakes and signed statements, which are keys, signatures and hashes, and those do not shrink.

A node says what it supports as a stream opens, not in its mesh key statement. A mesh key lasts up to 45 days and the statement is the node's trust document, while what formats a build supports changes with an upgrade. Keeping them apart is what leaves the connections card's formats untouched.

Each stream compresses by itself and shares nothing with another. Compressing before encrypting lets size hint at content: someone who can put text of their own beside a secret and watch sizes guesses the secret piece by piece, which is why TLS 1.3 dropped compression. A mesh link can carry patient data and session tokens, one connection can carry several people's requests, and relays and onlookers both see sizes.

Service links are compressed too, as a setting on the exposed service, shown to the operator when the service is exposed and preselected on. It sits on the exposing end rather than on the link, because that end knows what the traffic is, and one service can be linked from several nodes. A stream that turns out not to shrink is given up on, which is what makes the default safe to leave on: compression only helps traffic that is not already encrypted or compressed, so a link whose target speaks HTTPS costs a few kilobytes of failed attempts and then stops trying.

Tamanu's sync traffic is the reason to care. Félix puts its ratio at something like 10 or 12 to 1. Seedling's proxy compresses responses by default, and a link doesn't go through the proxy, so moving sync onto a link without compression could make a facility's pulls about ten times bigger than over an ordinary route through that proxy. The proxy never compresses request bodies, so pushes over a link could come out smaller than they are there.

That gain is only there if the link's target is Tamanu's plain HTTP port. A target that speaks HTTPS hides it all from the mesh, so the guide for setting up a Tamanu link has to say which one to pick.

The ratio also means the bytes an app sends and the bytes on the wire differ widely. The connection log counts the app's bytes, since that's what a security team asks about. Relay rates and limits count what's on the wire, which is all a relay can see.

## HTTP over the mesh

Félix's idea, from 26 December 2026, for after the core work. An exposed service could be marked as HTTP. HTTP is then terminated before it enters the mesh, as the proxy does for ingresses, and each request and its response travel on a stream of their own inside the mesh connection. The app at each end sees ordinary HTTP. Nothing has been built or measured.

**What it gains over forwarding the TCP connection:**

- **Idle connections cost nothing.** Apps keep HTTP connections open between requests. Forwarded as TCP, each one keeps the mesh connection in use for as long as the app holds it, so a phone could seldom close it. Here the idle connection ends at the app's own host.
- **Upgrades hardly show.** Most requests finish in seconds, so a mesh process being replaced can finish the ones it has while the new one takes the rest. The connections that outlast a drain are left as WebSockets, long downloads and services that aren't HTTP.
- **A lost packet holds up one request.** This helps HTTP/2, which puts every request on one TCP connection. Over HTTP/1.1 each connection already has its own stream, so there is little to gain in speed. An HTTP/3 service would otherwise run its own QUIC inside the mesh's.
- **It makes more of several paths.** Every stream on a mesh connection gets multipath, forwarded TCP included. With several paths in use, `noq` puts each packet on whichever path has room, so packets arrive out of order wherever the paths' delays differ, and a stream waits for its missing ones. With a stream for each request, only that request waits.
- **Each request can go to a different node,** where a link has endpoints on several. TCP forwarding chooses once for each connection, and apps keep those for a long time.
- **Requests can be retried,** where the method is safe to repeat or the request never reached the service.
- **The two apps needn't speak the same version of HTTP.**

**Where HTTP is parsed.** Not in the mesh process, which holds the node's keys and which peers can reach. Félix suggested the daemon instead, but the mesh process is separate so that connections outlive a daemon restart, and HTTP passing through the daemon would end with each one. The daemon also holds more than the mesh process does.

The proxy fits better. It parses HTTP from strangers already, runs in a container with no mesh keys, balances and retries requests, and is upgraded by running two instances side by side.

**The likely design,** with no HTTP in the mesh process and no new wire format:

- The app's connection to a link marked as HTTP goes to its own host's proxy
- The proxy sends each request on a new TCP connection to the link, as HTTP/1.1 and with no reuse
- The mesh process forwards each of those as it does any TCP connection, on a stream of its own, so each request has a stream
- The exposing host forwards the stream to the service as it does today, and needs neither changes nor a newer version, unless the service wants HTTP/2

A phone app has no proxy, and could divide requests with a small HTTP library, since what crosses the mesh is the same.

**HTTP/2 to the workload (h2c),** which Félix asked for, is between the exposing host's proxy and the workload: `other node <> mesh <> [proxy <h2c> workload]`. The exposed service says that its target speaks HTTP/2, as an `http2` attachment on a site ingress does, and the mesh process then delivers its streams to the exposing host's proxy in place of the workload.

- A workload that speaks only HTTP/2 can be exposed to clients that speak HTTP/1.1, and requests from every node share a few connections to it.
- The workload sees the proxy's address as its source. The proxy sees the calling node's mesh address, and can pass it on in the forwarding headers it already sets for ingresses.
- What crosses the mesh doesn't change, so the calling host needn't know.
- The same works at the calling end, for an app that speaks h2c to its own host's proxy.

Between the two proxies it stays HTTP/1.1, one request to a connection, since HTTP/2 there would put many requests back on one stream. gRPC is the case to test: its calls end in trailers, which HTTP/1.1 can carry, but calls that stream both ways at once probably can't cross it, and would stay on a TCP link.

**HTTP/3 from the app to its own host's proxy** was considered and left out. That hop stays inside the host, where nothing is lost, and h2c already gives an app many requests at once. HTTP/3 has no form without TLS, so every link would need a certificate that its app trusts. Nor could the proxy pass the frames on as they are: it ends the app's connection, and header compression belongs to that connection. Two cases differ:

- A client on the site's network, over poor wifi, would gain from HTTP/3. It would come in through an ingress, which accepts HTTP/3 already, but a site ingress can only forward to an app's service and not to a link. Changing that is a work card of its own, which may not get built.
- WebTransport runs over HTTP/3. A service that uses it can be linked as UDP.

**What has to be worked out:**

- **A round trip for each request.** A link completes a TCP connection only once the service has accepted it, and the proxy sends nothing until then. Completing it at once for HTTP avoids the wait, but the proxy then can't tell a service that is down from one that failed partway, which is what makes a retry safe. Keeping a stream or two open in advance is another way.
- **Mounts go around the proxy.** An app's external service reaches its endpoint with no HTTP proxy in the path, so an HTTP link needs a way in to the proxy, and the proxy a way out to mesh addresses.
- **A service that is down** answers the app with an HTTP error, where a TCP link refuses the connection.
- **Both hosts still see the requests,** as the ends of any plaintext link do. Relays can't.
- **Only plain HTTP can be divided.** HTTPS passes through as TCP, as with [compression](#compression).
- **WebSockets, server-sent events, large uploads, trailers and cancelled requests** all have to go on working.
- **The connection log** would have an entry for each request, with no address or contents. Query strings stay out of any log, since they can hold patient identifiers.

The other way is a stream format of our own, or HTTP/3's framing of a request, parsed at both ends. It would save connections and carry two-way streaming, at the cost of a parser and a format to look after. It is worth it only if the proxy turns out not to be enough.

## Firewalls

Sites are required to allow UDP 6374 between the hosts of a mesh. We can ask for that and will, so the design doesn't depend on what any firewall does by default. A firewall sees only the hosts' ordinary addresses, never mesh addresses, so the rule is by port and those addresses.

Trying the finished mesh through a FortiGate would be nice to have. It's a check of how the finished system behaves, and no design decision or other card waits for it.

### The host's own firewall

The BES Linux image that Seedling is deployed on runs `ufw`, which drops incoming traffic it hasn't been told to allow, and accepting a packet in Seedling's own packet tables doesn't override that. #X10 fixed this for Seedling's own containers. The Debian package adds `ufw` rules on install and upgrade, leaving any rule of the operator's alone, and the runtime checks that containers can get through. The mesh builds on that:

- **UDP 6374 from the network.** The package adds a rule for it, on every interface, as the Debian package spec now says under Host firewall. The membership card builds it, in the rule list of `etc/ci/build-deb.sh`, with cases in `etc/ci/check-deb-firewall.sh`. Unlike #X10's rules, this one opens the host to the network, so the deployment guide's Host firewall section and `docs/threat-model.md` have to say so. TCP 6374 stays closed until there is a fallback that uses it.
- **Beacons.** Sent from and to port 6374, they come under the same rule. On any other port they would need their own.
- **Containers using a link.** Their traffic is forwarded to the mesh process's device, so `ufw` treats it as routed traffic, which ufw drops by default though the BES image allows it. #F12 added `route` rules for links and for traffic delivered to exposed services, and an endpoint check against the mesh link endpoint, which the mesh process answers by itself.

A host with a different firewall needs the port opened by hand. The VM rigs in `.workhorse/rigs/` boot the BES image, so they're the place to test this.

## Left to the child cards

- **Membership:** what #F11 left to it, listed on its work card, as well as the beacon's format, the interface between the daemon and the mesh process, the mesh process as a component of `/infra/status` and of the console's Infrastructure page, where it can be running a different version from the daemon, how long an invite link's PIN is, and how many wrong ones the link allows. The mockup shows six digits.
- **HTTP a request at a time:** if the connection log records HTTP paths, it leaves out query strings, which can hold patient identifiers.
- **Phones and laptops:** whether to split by platform, and the fallback for networks that block UDP.

### Quiet nodes

Asked by #L11 as what to do about a host that left with nobody in reach to hear it. Félix pointed out that whatever handles it has to work for phones, which go quiet far more often and in far greater numbers, so it is no longer about departures.

- **Dormant after 30 days, for hosts and devices.** The node is still trusted, but no longer holds up the end of a former stealth secret. A host that left unheard simply stays dormant, and nobody has to clear it away.
- **A device's trust ends after a year.** Each node judges this for itself, so nobody signs anything and nothing has to be undone. Hosts never lose trust this way.
- **Offboarding is a removal.** Someone whose device let nobody in is just removed. A signer who leaves is retired where they are trusted to have kept their phone to themselves, and revoked otherwise.
- **A host signer can end a former secret at once,** for a secret known to be in the wrong hands.

What this costs: a server cut off for over 30 days while the secret was rotated has to be sent a new invite. It stays the same node, so its links and its admission are kept.

Weekly announcements are the evidence that a node is there. Each is about 3.5 KB, nearly all of it the signature, so a thousand devices come to about 3.5 MB a week for each node that keeps them all.

#L11 builds dormancy, the change to when a former secret ends, and ending one at once. The year limit matters only once devices exist, but it has a card of its own that comes before the first release. A server without it goes on trusting a lost phone and passes on the announcement that phone brings, and every other server then trusts the phone again. The harm would need a server still on that release more than a year after devices arrive.

### Nodes that a server can't read

Asked by #Q12, which lets a server remove an unread node, one let in by an admission from a later version. The rule behind all of these is that **a server never signs, in its own name, for what it couldn't judge.** Newer servers can judge it, and do so for themselves.

- **Removing an unread signer signs for nothing that it did,** whether it is retired or revoked. The server went by none of it. Otherwise whoever held a stolen phone of a later type could sign admissions of every server and removals of every device, and an operator who revoked the phone with the default choices would remove them all for good.
- **Why it still matters which of the two it is:** newer servers that trust the signer take over from it if it is retired, and the older server then goes by what they sign.
- **The unread nodes that drop out with it are still shown.** Where it is being revoked, the review also says that what it did isn't settled there, and that a server on a later version can settle it.
- **Taking over from any signer leaves out removals of nodes whose type the server doesn't know.** A phone could otherwise remove nodes that it has no right to, leave, and have every older server sign the removals with a server's authority. A stolen server could do the same to servers of a later type, and each older server would find, once upgraded, that it had cut them off with no operator asked.
- **An operator who revokes a signer is still shown those removals,** and decides on each.
- **A device signer's admission of a node doesn't count where a host signer has admitted that node as a type the server doesn't know.** Another host signer's does, so that a later version can admit a node in an old form as well as a new one.

What this costs: a lost phone that only the unread signer had removed is trusted again at newer servers once an older one revokes that signer, and nobody is told. Servers of one version already have the same gap where the one revoking hadn't yet heard of a removal. The newer servers can read all of it, so the version that adds a node type can have them show their operators each removal that has stopped counting. Nothing in the first release has to change for that.

### Common workflows

Félix asked for the design to be checked against what people do every week, and not only against ideal cryptographic properties. Each of these was walked through the specs.

| what happens | how it is handled |
| --- | --- |
| a central server's public address changes | servers can be found by DNS name |
| a server is prepared in an office and connected days later | a ticket can last up to 30 days |
| forty people are enrolled on one day | the next in-person code shows by itself, and each person is still confirmed |
| one laptop is needed in test and in production | a device can be in several meshes |
| a server is rebuilt or replaced | the new one joins as a new node, and an operator repoints links and access lists to it |
| someone replaces their phone | the new one is a new node with its own invite, and the old one is removed, or its trust ends after a year |
| a server and the phones that joined it are to be part of a larger mesh | any two of their servers join, as they would if neither had anyone else |
| someone leaves, and their phone has to be found in the list | it is listed by its model, unless they gave it a description |

Félix settled the last four on 26 December 2026:

- **No node takes another's place.** Nothing hands over an identity, links or access, and there is no recovery key in a backup. Replacing a failing server while it is still up is far more common than replacing a dead one, and the same steps do both: set up the new node beside the old, repoint, then have the old one leave, or remove it as retired.
- **One model for joining and merging.** Any node with the mesh software is a mesh of one, whether server or phone. Since the [redesign](#the-redesign), joining and merging are the same operation, however many nodes either side has.
- **No notes on whose device is whose,** to keep it simple for now. It could come later.
- **No assumption that a site has an IT department.** The specs speak of signers, members, hosts, devices and operators.

If every host signer of a mesh is lost, the nodes that are left go on trusting each other. Where Canopy takes part, the replacement server is enrolled in Canopy, which admits it to the same mesh, and no device has to join again. Without Canopy, nobody is left who can admit a server, so the replacement starts a mesh of its own and each device joins that one with a new invite. A second host signer avoids this.

A phone that was away while a server was replaced knows only the old one's addresses. It tries them without expecting a particular node, and so finds the new server where that has taken over the address or DNS name.

### Connections on demand

Félix raised on 26 December 2026 that Canopy won't want a process for each mesh. All its connections should arrive in one place and be spread out from there, while it still looks like an ordinary node. Phones shouldn't hold a connection to it when they have no use for one, and a busy server might want to let some go too.

**What had to change now.** Nothing said when a node may let a connection go, and #L11 planned to keep one open to every trusted peer, devices included. Meshes in use would have made that hard to change, since an older node would take a closed connection for a failure and connect again at once.

- **Devices connect when they have a use for it,** and about once a day besides. Hosts keep a path to each other and don't go looking for devices.
- **Either end can close a connection that isn't in use,** and says so, which is different from refusing and from stopping. Two hosts keep their last path to each other, because one behind address translation can be reached only over a connection it opened.
- **A node that is stopping, or moving load, says that instead,** and the peer connects again at once. Canopy uses this to deploy and to move connections between processes. Without it, a peer notices only when the old connection times out, which is 30 seconds in grove.
- **Connecting again has to be cheap.** The wire formats have each end list every trust statement it holds, at 16 bytes each, and send every announcement it holds, at about 3.5 KB each. With 20 servers and 1,000 devices, that is up to 320 KB and 3.5 MB to a phone each time it connects. #L11 settles how the two ends compare what they hold.

- **A first packet shows which secret it is under,** to a node that holds the secret and nobody else. Its connection ID carries 4 bytes worked out from the secret and the random bytes before them, whether or not the opener has a given node in mind, and the node tag gives up 4 of its 12 bytes for them. One port serves every mesh, so rubbish has to be cheap to drop. A node tag alone can't do that, since a packet with no given node in mind looks the same as rubbish and has to be decrypted under every secret. #L12 measured that at 6.3 ms a packet for 300 meshes, so 1.5 Mbit/s of rubbish would keep a core busy, against about 20 µs with the mark, most of which is the cost of receiving a packet at all. #L12 made the change.

**What needs no change to the wire formats:**

- **Several processes as one node.** Each has an address of its own, and the node's DNS name leads to all of them. A host already tries every address a name leads to at once and keeps the first that answers. A site has to let its hosts reach all of them. Hosts try at most 8 addresses for a name, IPv4 and IPv6 together, so one name covers 8 processes with one address each, or 4 with both. A node can announce up to 8 names, so more processes would need a second name, shared by every mesh as the first is.
- **A home for each mesh.** The processes share the meshes out by hash, with no leader, as Félix asked on 31 December 2026. A mesh's home answers at once, and the others answer only an opener that is still trying about 3 seconds later. All of a mesh's peers are then normally at one process, so relaying between them stays inside it. After a failover, two peers can be at different processes, and aren't relayed to each other until both are back at the home. A work card of its own lifts that, by having grove hand relayed packets to the program, which carries them between its processes. Until it is built, a site that can reach only some of Canopy's addresses can go without relaying.
- **State shared through storage.** The processes share the node's identity, its counter and its lists. A save worked out from out-of-date state is refused and worked out again, so no counter or announcement number is used twice, and whichever process gets there first does the periodic work.
- **Searching for services from the mesh's home.** A search (#M12) asks over the connections its own process holds, and names a host it has no connection with, and cannot open one to, as one it could not ask. Hosts behind address translation are only reached over the connections they opened. Canopy would therefore run a search, and anything else that uses a peer's service, from the process that the mesh's hosts are connected to.
- **Connection IDs that say which process issued them.** Only the node that issued a connection ID reads it, so a process can put an encrypted mark of its own in those it issues, and a packet that reaches the wrong process is passed to the right one. This is for processes that share an address, as in a drain on a Seedling or behind a load balancer.

**Each process has a mesh key of its own,** which it signs under the counter they share, so no private mesh key goes into shared storage. Peers refuse only a lower counter, so they accept both. #L12 put this in MIDN and MWIR:

- A process that starts, or whose mesh key is due for replacement, raises the counter as now. The other processes of the node then sign new keys under the new counter without raising it.
- A process that a peer hands a higher counter looks in the shared state first. If the shared counter is at least as high, it signs under that one. Only if the shared counter is lower was the node overtaken, and then it raises the counter as now.
- Two machines cloned from one another don't share storage, so they still overtake each other and are still noticed.

**The newest counters say which connection to use.** A server that is killed closes nothing, and its peers hold its old connection for up to 30 seconds. #P12 has two nodes with several connections begin everything on the one with the highest counters, ahead of a direct path, and has a request with no answer yet made again there. A process that takes a node over starts it, which raises the counter, so the same goes for a failover and for the new process of a drain. A lower counter never closes a connection, since the other processes' connections are still good.

**A process being replaced has to be able to ask its peers for a second connection.** A host behind address translation opens its own connections, and opens another to a host only once it has no direct one. So it would stay with the old process until that stops, and lose the app connections and relayed paths it had there. #Q12's review of the wire formats proposed a new kind of stream for it, to go in the first release. It goes in the card for joining through Canopy instead, since the release with that card is the one every host needs to join Canopy's node by itself. A host still on an earlier release refuses the stream, and is cut off when the old process stops, as it would be today.

The same DNS name serves every mesh. A name for each would let whoever watches DNS lookups tell meshes apart.

#L12 built all of this in grove, and a Seedling is a port with one node on it. Whether Canopy starts with one process or several is for its own card, since other nodes can't tell.

What a program with many nodes has to know:

- **A `Port` owns the socket,** and nodes are added to it and closed while the others run. Nothing passes between them.
- **The program writes its own storage,** through grove's `State`. Where processes share it, it numbers its revisions, refuses a save worked out from an older one, and says what is new since one. The mesh process's own store does none of that: it opens `mesh.db` for itself alone and never refuses a save.
- **Each process is told when another has saved,** by the program calling `Node::look_again`. Otherwise a node looks only once an hour, when a save is refused or when a peer refuses its counter, and goes on trusting whoever another process has removed.
- **Storage is synchronous.** A node waits on it with its lock held, except when it reads statements to send, so a mesh's home does better near the database. What a node holds is worked out apart from saving it, so async storage could come later.
- **Every process announces the same things,** which are every address or name of the node. Two that each announced their own would go on replacing each other's announcement.
- **The program sets each node's limits.** The defaults suit a Seedling with the peers of one mesh: 4,096 streams and 256 MiB waiting on each connection, and no limit on connections.
- **Processes that share an address** need a maker of connection IDs, given to the port as it opens, and pass each other's packets on. Those with an address each don't.

Measured by #L12 on 31 December 2026, with 300 nodes on one port, each in a mesh of its own:

| | measured |
| --- | --- |
| memory, each node with one connection | 136 MiB in all |
| processor time, idle with those open | 9 to 17 ms a second in all |
| a rubbish first packet | 17 to 26 µs |
| state in memory, for a mesh of 20 hosts | 34 KiB |
| state in memory, for a mesh of 20 hosts and 1,000 devices | 2 MiB |

### Learning a public address

- Peers tell each other the address they see, which `noq` has as QUIC's address discovery extension (`send_observed_address_reports` and `receive_observed_address_reports`, both off by default). Turning it on for host nodes is the membership card's.
- A Canopy node is a peer that every enrolled host reaches, so it tells them their addresses the same way.
- An operator can also add addresses to a ticket, which is the only way for the first host of a mesh that isn't enrolled.
- Learned addresses are marked in the announcement, so that they don't raise `mesh_port_blocked`. A facility's router answers at its public address while forwarding nothing, and two such facilities would otherwise hold a fault about each other for good.

### Public STUN servers and relays

Félix asked on 26 December 2026 whether we can use public ones, or have to host our own beside Canopy. The Canopy node is both.

- **Finding a public address:** peers tell each other the address they see, the Canopy node included. A public STUN server would come with no promise of service, and a third party would learn which hosts ask.
- **Relaying:** a relay here is a node of the mesh, so a public relay can't be one. The Canopy node relays for every mesh it takes part in, and without Canopy, any host the others can reach does.
- **Deployments entirely on LANs:** Félix says there are several. They have no public address and need none, since their hosts reach each other at private ones. Everything has to work there with no internet: joining by ticket, finding peers and relaying.

### The beacon's format

Beacons belong to the membership card, not to connections: they find a peer whose address isn't known, and two nodes that already have each other's addresses never send one. #F11 leaves room for them by the QUIC bit without defining them, and these constrain whoever writes it:

- A beacon carries its own encryption and authentication, under a key derived from the stealth secret, which goes in the wire formats spec's table of what a stealth secret derives. Nothing else provides it, since the secret otherwise covers only the packets that open a connection, and a beacon is sent outside any connection. #F11 tells a beacon from QUIC by the QUIC bit being clear.
- Joining a multicast group of the mesh's own would give the mesh away, because a host announces its group memberships to the local network. The IPv6 all-nodes address and IPv4 broadcast need no announcement.
- Sending beacons and their answers from and to port 6374 puts them under the firewall rule that card already adds for UDP 6374.
- A beacon carries no identity, which MCON now requires. It is the one thing sent under the stealth secret alone, so anything in it can be gathered by listening on a local network, which no other part of the design allows and no node could notice. #F11 found this while writing the threat model.

## Checking the design with models

Félix asked on 26 December 2026 to pause and find out whether modelling tools can check the mesh's distributed design before more of it is built. They can. A first model of the trust rules found them broken, and Félix asked to use the chance to revise the design in general. The redesign below is the result. He agreed it the same day, and it is in the specs.

### What was wrong

The rules said who is trusted by which distrust entries apply, and which entries apply by who is trusted. Nothing made that circle settle.

| case | what the rules gave |
| --- | --- |
| a server let in only by P distrusted P | no answer |
| three phones each distrusted the next | no answer |
| four phones each distrusted the next | two answers, so nodes holding the same statements could disagree |
| Q removed phone S, then stolen phone P, and whoever held P's key distrusted Q | S was trusted again |

### The redesign

A node signs one kind of statement about membership. It admits nodes, removes nodes, or does both, and counts for as long as its signer is trusted. It replaces approvals, distrust entries, confirmations, departures and the statements that split and merged meshes. The Mesh trust spec (MTRU) has the rules.

- **Trust is worked out in three steps:** servers, then device signers, then device members. Nobody can remove what they could not admit, so no step depends on itself, and there is always exactly one answer.
- **A merge is a join.** One server on each side admits the other, and everyone else follows. There is no table of which mesh wins, no stragglers and no mesh ID. Addresses are a fixed `/64` and the node ID.
- **A removed signer is either retired or revoked.** Every server takes over from a retired one, so nobody it let in notices. With 1,000 devices and 20 servers, there would be about 3 MB of statements in place of about 68 MB, since servers no longer approve everyone they meet.
- **A phone keeps its own list of servers, and follows one of them for removals.** It adds any server that one on its list lets in, so a replacement works at once.
- **Two environments can't be joined.** This was Félix's idea, for the ticket used on the wrong server. Canopy's node gives its environment in what it signs, so both sides can tell with no internet, including a server that isn't enrolled itself. It names the environment and not only the Canopy node, so that replacing Canopy's node doesn't make one environment look like two. Nobody can override it. Where neither side has a Canopy node, the console shows what is on the other side before going ahead.
- **The four node types stay.** Dropping one would not have made any rule simpler.

What it costs, both agreed: someone with only a signer's phone can't remove another signer's phone, and two meshes that were joined by mistake, with no Canopy to stop it, are slow to take apart.

### What the models checked

They are in `crates/grove/models`, run by `just models` and by the Specs workflow on every pull request, and found no fault in the final rules:

| model | what holds | size |
| --- | --- | --- |
| `checks.als` | whoever holds a removed signer's key changes nothing | 6 nodes, 5 or 6 statements |
| `checks.als` | a stolen phone can't affect servers or signers, and a stolen server can't cut servers off from each other | the same |
| `checks.als` | retiring a signer changes nobody else's trust, on any server | the same |
| `checks.als` | servers holding the same statements, and having removed the same servers, agree. Two meshes that join become one | the same |
| `Spreading.tla` | the same in any order of arrival, with nobody lost by accident and nobody removed coming back, including after a snapshot is restored | 2 or 3 servers and 2 or 3 devices, 3 or 4 statements |
| `Secret.tla` | nobody is stranded by the stealth secret while meshes merge, nodes join and operators rotate it | 3 or 4 nodes, 1 or 2 rotations |
| `Phone.tla` | a phone trusts every server that the one it follows does, however late the news, and a stolen server cuts it off only if the phone follows that one | 3 or 4 servers, 2 or 3 steps |

They changed the design along the way:

- A signer's work has to be taken over whole. Taking over only what would otherwise stop being trusted loses people.
- A server that signs that it is leaving must not take down the servers it let in, so theirs is taken over too.
- A server restored from a snapshot has to take over again when its own forgotten removal comes back to it.
- A phone has to keep a list of servers. If it only followed one server's word, it would trust nobody once that server left.
- A phone must not start to follow a server that another one has removed.
- Nodes have to compare secrets, and not only their numbers, since two operators who rotate at once make two secrets with one number. The announcements in the wire formats already carry both.

Breaking a rule on purpose makes the matching check fail. `Secret-number-only.cfg` and `Phone-careless.cfg` are kept as examples of that.

**A departure made a stolen signer's removals permanent (#Q12, 1 January 2027).** Every server takes over from a signer that leaves, and copied its removals along with its admissions. So whoever held a stolen phone could remove everyone and then leave, and revoking the phone later brought nobody back. The models missed it because none of them revokes a signer after it has left.

Félix proposed the fix the same day, and the models bear it out: **what a server signs when it takes over from a signer says on whose word it stands.** Revoking that signer then cancels the copies as well, on every server that goes by the revocation. A signer leaving or being retired cancels nothing. A card before the first release builds it, since servers sign copies by themselves and unmarked ones could never be told apart later. It replaces an earlier plan, in which a departed signer's removals were left uncopied and its key could go on removing devices.

- **A copy names signers, and not the statement it was copied from.** What gets revoked is a signer, and a node may not hold the original, which would leave it unable to tell whose word the copy stood on.
- **A copy of a copy names everyone in the chain.** Naming only the first signer, as first suggested, leaves a hole: a thief signs something as a copy from somebody else and then leaves, and it outlasts the revocation.
- **A copy can do no more than each signer it names could.** One that stands on a phone says nothing of servers or other signers. No copy removes a server, since that is for each server's own operator.
- **What two signers each did is copied for each,** so that revoking one leaves the other's word standing. A server leaves out only what it has already said plainly, or on the word of some of the same signers and nobody else.
- **The review has to offer signers that have already left or been retired.** A stolen server can let in a phone that acts and then leaves. Revoking the server alone leaves that phone's work standing.
- **Each node judges a copy by what it knows now of the node it is about,** and not by what was known when it was signed, the server that signed it included. #Q12 found that a stolen server can admit a server of a later version as a device, remove it and leave, and that an older server then takes over the removal. Judged this way, newer servers disregard the copy, and so does the older one once it is upgraded. No rule for guessing at the type while taking over is needed.
- **A named signer whose type a node doesn't know doesn't limit the copy or cancel it.** The copy then goes as far as the signer that made it could, and revoking the named one still cancels it. #Q12 lets a server of a later type be unread at older servers. When one is replaced, newer servers take over from it, and the older ones have to go by those copies or they would never come to trust the nodes it let in. A thief gains nothing by naming signers that nobody knows, since a copy never goes further than whoever signed it, and falls when they are revoked.
- **What an operator keeps or removes while revoking is their own decision,** and isn't marked.

`.workhorse/working-docs/r10/prototypes/departures/` has the attack on today's rules, and in `marked/` the changed rules with everything the current models check:

| model | what holds | size |
| --- | --- | --- |
| `checks.als` | once signers are revoked, nothing they signed changes anything, nor does any copy standing on their word, however deep, whoever made it, and whether they left before or after | 5 nodes, 5 statements |
| `checks.als` | the key of a signer that has left or been retired changes nothing, and neither event changes who else is trusted | 5 nodes, 5 or 6 statements |
| `checks.als` | the earlier checks on reach, agreement and joining | 5 nodes, 4 or 5 statements |
| `Spreading.tla` | the same with statements arriving in any order, and after a snapshot is restored. Every device that an honest server let in, and nobody honest removed, is trusted again once the thief is revoked | 2 or 3 servers, 1 to 3 devices, 3 or 4 statements |

Two attacks in `holes.als` and two TLC runs, `Spreading-unmarked` and `Spreading-puppet-kept`, leave a part of this out and are meant to fail, and do. `Spreading-stolen-server` passes but took over seven minutes with three workers on a busy machine, so it needs making smaller before it runs on every pull request.

**When each statement was first held (Félix, 1 January 2027).** The second half of the proposal has servers vouch for what they have already seen, so that an operator revoking a signer can tell last year's admissions from last night's. It guides the operator and never decides who is trusted, so clocks can't make servers disagree, and there was nothing in it to model.

- **Each server records when it first held each statement,** and the review shows it. That is a column in `mesh.db`, and comes with the marked copies.
- **Servers share signed records of those times,** on a card of its own. Félix chose on 1 January 2027 to have that in the first release too. It matters to a server that joined later or was rebuilt, which has only seen old statements arrive all at once.
- **Records are signed sparingly.** At one a day from each of 20 servers they could come to about 25 MB a year. A server has nothing to add where two others have already vouched for the same statements, which brings the most down to about 4 MB, however many servers there are.

**The secret goes with the server that rotated it (#Q12).** A node takes a new stealth secret only from a host signer it trusts, so a site that was offline refuses it once the server that signed it has left or been removed. It stays on the former secret, which every signer then goes on accepting. The same card has any host signer sign the current secret again once it no longer trusts the one that did. Until then, rotating again puts it right, and the console names the nodes that are behind. `Secret.tla` leaves out who signs a secret, so it doesn't show this.

Not modelled: the year limit and dormancy, which each node judges alone, the check for two environments, and a signer giving a node the wrong type. Nor are two things that #Q12 added. Nodes that a server can't read are not in the models, which have every node know every type. And the models sign everything a server has to say at once, while grove now splits it over several statements, of at most 64 nodes each. A review of #Q12 found a fault in the order of those: a server that had only the first of them trusted a removed device again. The trust spec (MTRU) now gives the order, under Taking over.

### Which tool for what

| part of the design | tool | why |
| --- | --- | --- |
| which statements count, and who is trusted | Alloy | it tries every small set of statements, a thief's included, and draws the one that breaks a rule |
| joining, rotating the stealth secret, passing statements on, restored snapshots | TLA+ with its checker, TLC | these are about order, lost messages and crashes, which it tries in every combination |
| grove's trust list against the model | property tests in Rust | a model says nothing about the code, so both are given the same small sets of statements and have to agree |
| the handshake and invites with a PIN | Tamarin, later | it reasons about an attacker on the network. TLS 1.3 does most of this work for hosts, so it can wait for phones |

None of this proves the design for a mesh of any size. Alloy and TLC try everything up to a small limit, such as five nodes and four entries. Most design faults show up at that size, but not all have to. A proof for any size would need a proof assistant, and is worth thinking about only for the one rule of which entries apply, once it is simple.

### Keeping them

A spec change to any modelled rule changes its model in the same commit. They are in `crates/grove/models/`, outside the crate's package, and run on every pull request.

## Open questions

- [ ] Where are the hard-coded IPs? The Tamanu server config holds none. Takeover can't help devices on a LAN, whose traffic never reaches Seedling
- [ ] What fallback do users' devices need on networks we don't control?
- [x] Which web address do invite links use, and who runs the page? `https://canopy.bes.au/mesh/join`, run by Canopy, which also hosts the app. The app has the address built in, so it can't change after the first release
- [ ] How does a phone get the app on a LAN with no internet, where it can't load the page?
- [x] Should the mesh use BBR3 everywhere, or only on links that lose packets? Everywhere, and at both layers, since BBR3 on the hops alone gained nothing. `noq` builds each path's controller from the connection's configuration, so a link cannot be switched once its loss is known, and the choice has to be made before the first packet. What it costs on a clean network is far less than what Cubic costs on one that loses packets
- [ ] Why did one nested transfer stall completely in testing?
- [ ] What happens on a link too small for nested QUIC, such as Tailscale over IPv6?

## Trade-offs

- **A separate mesh process, and not part of the daemon.** It is one more thing to supervise, and versions have to be matched, but a Seedling upgrade doesn't cut off a sync, and splitting it out later would be harder.
- **QUIC over QUIC, and not packet forwarding.** Forwarding is faster, but needs a separate plain UDP path. Nesting adds one extra layer however many hops there are. A faster path could follow.
- **The mesh key statement rides in the TLS certificate,** rather than in an exchange after the handshake where the caller proves itself first. It costs a round trip less on the links that can least afford one. The price is that a node shows its node ID and identity key to anyone holding the stealth secret who connects to it, for good rather than until its mesh key is replaced. The secret is on every phone, so this is a question of when, not if, and rotation is the only thing that takes it back.
- **Two keys, and not one.** A single key would have to rotate, which means proving that a new key follows from an old one. TLS never signs with the identity key, which frees its algorithm from what TLS libraries support: the certificate carries only the mesh key and the identity key's signature over it.
- **No separate host ID.** A stable ID apart from the key would let a new key inherit old rules without anyone confirming it.
- **No founding record.** It gave trust a starting point, which each node can take from itself and the signer that admitted it.
- **Servers take over from a retired signer, in place of approving whoever they meet.** Replacing a phone still cuts nobody off, and a stolen phone's admissions stop counting unless someone keeps them. The price is that whoever removes a signer has to say whether it was retired or stolen.
- **Only a host signer can remove a device signer.** It is what lets every set of statements have one answer. Someone with only a signer's phone needs a server's console to remove another signer's phone.
- **No splitting a mesh.** It is rare, and removing the other side's servers does it by hand.
- **No mesh ID.** Environments are told apart by what Canopy's node says, and nodes by their own IDs.
- **No operator action for algorithms or old secrets.** Each node uses the strongest algorithm it shares with its peer, and drops old secrets once every node heard from in the last 30 days has the new one. A mesh-wide setting would let one server shut out all the others.
- **A node's type is fixed.** Promoting a member to a signer in place may come later. Until then it joins again with a new identity.
- **One mesh for each host.** Being in several would touch joining, leaving, Canopy, services and the console, with no need for it yet.
- **No operator signatures anywhere in the mesh.** Other nodes could check them only where servers share operators, which can't be assumed.
- **Any signer can remove a device member, and not only host signers.** A stolen administrator's phone could remove other people's devices until it is itself removed. What it did can be undone, no server or signer would be affected, and whoever is at the site can act without waiting for anyone.
- **No administrator nodes, and no two-signer removal.** A control is worth adding only if the compromise needed to get past it doesn't already grant the same power.
- **Two lists, and not one signed member list.** A single list needs a leader or a way to agree, and neither works in a partition.
- **No names chosen by whoever admits a node.** They go stale when a facility becomes central, and someone has to maintain them.
- **No gossiped hostname rules.** Explicit links between hosts do the job.
- **No attestations to start with.** Only a host can admit a host, and the launcher also checks the server's certificate, which covers most of the same risk.
- **No bulk invites,** because they admit people nobody has confirmed.
