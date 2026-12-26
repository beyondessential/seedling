# Plan: mesh membership, with Seedlings joining by ticket

R10's mesh specs hold the behaviour. This card adds what they left open: the formats in Mesh wire formats (MWIR), how the runtime directs the mesh process (MPRC), and the operator's side in Mesh management (MSHM). The notes come first, then how it's to be built and the checklist.

## Paused while R10 checks the trust rules

R10's Steer of 26 December (2cd77848) stops the build here until it sends another. A model of MTRU's rules showed that which entries apply doesn't always have one answer, so that rule is expected to change, and perhaps what an entry lists. The checklist is done up to and including the operator interface, and nothing after it is begun.

- **R10 has since replaced the design** (e12c5e76f on its branch, not taken in here). Nodes sign one kind of statement about membership, judged in three steps, in place of approvals, distrust entries, confirmations and departures. A removed signer is either retired or revoked, joining and merging are one operation, and the mesh ID goes. That overtakes its answer about signers made up with a removed signer's key (bb65648ef), which asked for a rule where entries list one another and for a limit on what such signers can store, so neither is to be built.
- **A host that joins goes by the other host's removals without asking,** where it trusted no other node before, and shows them to its operator. R10 answered so in 334aafd7e, and its new Joining spec keeps the behaviour in the new terms. Built here today is the opposite, where the new host's operator is asked about each one. The removals have to be taken up before the host first connects under the mesh's own secret, or it would meet a removed server as trusted.
- **What is built follows the older design.** Its trust list is `crates/grove/src/trust/list.rs`, a pure function of the statements held and the operator's decisions, which is the shape R10 asks for.
- **What would change once the Steer comes:** grove's trust list, review, trust statements, admission and mesh ID; the Mesh wire formats, Mesh process control and Mesh management specs that this card owns; and the mesh process, reports, faults, events and methods that carry those. Connections, the comparison of held statements, tickets' text, finding peers, beacons, the unit and the port reservation look mostly unaffected. The plan needs going over against R10's specs before any of it is built.

## Notes from drafting the specs

- **Dormancy came back as the answer to departures nobody heard.** R10 settled it for quiet nodes in general, which brought with it the weekly announcement, ages measured in the node's own running time, ending former secrets by hand, and keeping a distrusted signer's approvals. This card builds all of those; signing the year-long entry against a forgotten device is the phones and laptops card's, and this card only has to read one.
- **A server that replaced another is found at the old one's addresses.** R10's Steer of 26 December has a node with no host in reach also try every address and name it holds for host nodes, distrusted and departed ones included, with no given node in mind, so those nodes' addresses are kept rather than dropped. The same Steer leaves dormant roots out of the confirmations a device waits for.
- **Canopy's node is an ordinary one.** R10's next Steer made it a full node that takes connections and admits hosts by ticket, so nothing here is special to it: no exchange over Canopy's API, no node that takes no connections, and no asking Canopy for the host's address. What it asks of this card is that a ticket can be redeemed without an operator's request.
- **Connections are opened when needed.** R10's Steer on open connections has hosts keep a path to every host that isn't dormant and never go looking for devices, which connect when they have a use and close after 5 minutes out of use. Two new close codes go with it, and connecting again has to cost by what differs rather than by the size of the mesh, which held statements now does by buckets.
- **Ages are the node's own running time,** never its clock, so they are kept on disk and added to across restarts. A host whose clock jumped a year ahead would otherwise distrust every device at once.
- **An approval is kept by its statement ID,** as entries that stay in force already are, so whoever holds a removed signer's key cannot sign a new approval that counts as one kept.
- **Approvals are large.** An ML-DSA-65 signature is 3,309 bytes, and every signer approves every node it meets. Twenty servers and a thousand devices would hold up to about 20,000 approvals, or some 68 MB. Grove sends everything it holds on each connection today, so MWIR has the two ends compare hashes of 256 buckets of what they hold, announcements included, and list statement IDs only in the buckets that differ.
- **Statements are named by the hash of their body.** An entry against a signer lists which of its entries stay in force. Naming those by the node each is against would let whoever holds the stolen key make a new one later that counts as listed.
- **Kept, not dropped.** Grove disregards a statement from a signer it doesn't trust yet. Trust statements have to be kept and judged again, since the approval that makes the signer trusted can arrive later. A limit covers those from signers nothing vouches for.
- **Descriptions travel in announcements,** as a new field that older nodes ignore.
- **A recorded beacon can be replayed** at another site of the same mesh and be answered. A recorded first packet already can, so this adds nothing new to what a stranger learns. It belongs in the threat model with the rest.
- **Beacons back off,** since a host on the same local network that has gone for good without announcing it would otherwise have its neighbours broadcasting for ever. R10 asked to keep this beside its narrower rule on which peers a node expects to reach.
- **Losing the mesh state must not look like a first start.** A node that began again with empty lists would trust whoever had been distrusted. The runtime records that a mesh was begun, so a missing file is told from a new host.
- **The daemon can be away while things happen,** such as a ticket being redeemed during an upgrade, so the mesh process keeps its reports until the runtime has recorded them.

## Replacing the mesh process

Félix wants upgrades to replace the mesh process by themselves without dropping connections, with Replace as the forcing override. That is a drain: the new process takes the port and every new connection, and the old one finishes its own up to a time limit. It is a work card of its own on R10, after this one, and a second card researches moving live connections so that none is dropped at all.

This card reserves nothing for it. Connection IDs need no change, since only the issuing node reads its own and a successor can pass on whatever it doesn't recognise. What the drain needs from the old process is to give up the port, and Félix chose to leave that to the drain card, so the one upgrade from this card's mesh process replaces it outright. Until then, the specs here describe Replace as the only way, with its warning that connections can drop.

## From the fresh review of the specs

- **Grove closes on an untrusted peer today,** on both sides (`node/connection.rs`, the trust check after the counter's algorithm check). MWIR's Untrusted nodes has it wait for approvals instead, or hand over the distrust entry, so the connection needs a state before "trusted" in which only approvals are read. Without it, a host that has just joined can't connect to anyone its admitter hasn't told.
- **The held statements summary starts with a number, not a boolean,** so that a node can ask for the other end's approvals alone.
- **The threat model** should say that an acceptor shows a stranger with the stealth secret no approvals, and that an opener following a beacon's answer can be asked for its own, which name signers of the mesh.
- **A review is asked for again with each choice the operator makes,** so what each choice does is worked out in one place and not in each client.
- **Leaving with nobody listening** goes ahead. Félix chose that over refusing or trying again later; the result says who heard it. Nobody is told to distrust the node that left: distrust is for a node to be wary of, and would cut off whoever it had let in.

## Not covered by the drafts

- What a review shows is tied to the change by a value the operator's client passes back. The build has to decide what goes into it: at least the nodes let in, what would become of each, and the entries.
- The threat model and the deployment guide change with the build, as the card lists.
- Relaying, services, devices, splits and Canopy's invites have rows in R10's console spec and mockups that this card doesn't build.

## Assumptions waiting on R10

Each is a question on R10, and cheap to change here if the answer differs.

- [x] A host may open a connection as an identity that isn't primary, only to have it admitted. R10 agreed, and its identity spec now says so; MWIR's Connection opening makes the matching exception
- [x] `mesh_identity_unreadable` also covers the state key and state file, with the file's name as the subject. R10 agreed, and its faults and identity specs now say so
- [x] The mesh process is installed as `/usr/bin/seedling-mesh`, and a package upgrade leaves its unit running. R10 agreed, and its Debian spec now says so
- [x] The runtime replaces a mesh process it cannot direct without asking, and DEB's reason for leaving the unit alone on upgrade is qualified to match. R10 agreed and changed DEB; MESH already leaves room, and MPRC holds the detail
- [x] A host's address behind address translation goes only in its tickets, and is not announced. R10 answered otherwise: a host learns its addresses from peers by QUIC address discovery, announces them marked as learned (at most 8, dropped after 24 hours unseen), and a ticket carries every announced address with any the operator adds first. MWIR, MPRC and MSHM follow MCON's learned addresses. R10 later dropped asking Canopy, since its node tells a host the address as any peer does. `noq` has address discovery off by default, so the mesh process turns it on for host nodes
- [x] Beacons are sent only for trusted host nodes last reached on one of the node's local networks, or for every trusted host node while connected to none, and never for devices. R10 narrowed the assumption to this, in MCON
- [x] "Join with a ticket" sits beside "New invite" once the mesh has several nodes. R10 agreed and added the button to its Mesh mockup; its dialog, and the warning on a ticket from a host that is alone, follow this card's two mockups
- [x] The primary identity signs approvals, distrust entries, confirmations and new stealth secrets, and its node type decides what the operator may ask for. R10 agreed, and its identity spec now says so; MWIR and MSHM already match. A host member with a further identity admitted as a host signer signs as one only once that identity is primary
- [x] A second distrust entry against a node the host already distrusts waits for its own confirmation. R10 answered otherwise: the host applies it without asking, unless it would bring back into force an entry by that node that the host doesn't apply. MTRU now says so, and MSHM's review shows which entries those are. The build has to work this out again when an operator's own entry is made while another's is pending, since the pending one may then need nobody
- [x] The Mesh page shows what is wrong while the mesh process is unreachable or unreadable, and offers to discard what can't be read. "New invite" shows the announced addresses and takes more. R10 agreed, and its console spec and New invite mockup now say so. This card has the mockups of the unreadable page and its confirmation; the unreachable page is the same alert with no Discard
- [x] A host in a mesh of one sends no beacons. R10 agreed, and MCON now says that it neither sends nor answers them
- [x] A node that left while no peer was connected stays in the other hosts' lists as unreachable. R10 answered that nothing clears it away: whatever handles this has to work for phones, which go quiet far more often, so it is settled for quiet nodes in general. A trusted node unheard for 30 days is dormant, stays trusted, and no longer holds a former stealth secret open. A host that left unheard simply goes dormant

## How it's to be built

- **Three layers.** `crates/grove` gets everything a phone app would need too: statements, trust, tickets, admission, beacons and finding peers. A new crate, `crates/mesh`, builds the `seedling-mesh` binary around it, with what is a host's own: files, SQLite, network interfaces and the control socket. `seedling-core` directs it, and `seedling-linux` runs its unit.
- **Trust is worked out without I/O.** One value holds the statements, and pure functions answer who is trusted, why, and what a change would do. A review and the change it leads to run the same function, so they can't disagree.
- **A change of mesh makes a new node on the same socket.** `Node` fixes its mesh when it starts, and every connection has to close at a change of mesh anyway. The socket underneath is kept, so the port is never let go. Never `noq`'s `rebind`, which F11's plan rules out.
- **Identities change on a running node.** Adding one, or making another primary, must not drop connections, so they move out of what a node fixes at its start.
- **The control types live in `seedling-core`,** which both ends depend on. They aren't in `seedling-protocol`, since that crate is published and this interface isn't for others. The binary is therefore built for Linux only, as the daemon is.
- **A review's value is a hash** over the choices made and everything the review shows. Asking for the change recomputes it, which is what refuses a review that has gone stale.
- **The unit file is written only when its text changes,** and writing it never restarts the running process.
- **The year-long entry is read but never signed here.** Its announcement number has a negative key, so a node that doesn't know the field disregards the entry rather than applying it for good. Reading it correctly, disregarded while a later announcement is held, is what this card owes.
- **A statement of a kind this version doesn't know is kept and passed on,** up to 64 at a time, rather than dropped. R10 expects more kinds (taking a rebuilt server over from the old one may bring one), and an older node sits between two newer ones often enough that dropping what it can't read would strand them.
- **A DNS name is a hint like any other,** looked up afresh at each try, so nothing caches it and a name that resolves to a loopback or mesh address is ignored. This is what lets a central server change its public address without every facility being told.
- **Redeeming a ticket doesn't need an operator's request.** Joining is a runtime function that the operator interface calls, with the actor optional, so the automatic joining card can redeem Canopy's tickets with the runtime as the one asking.
- **Close codes:** 1 is a refusal, 2 closes a connection out of use, and 3 asks the other end to connect again now, which a stopping node, a node moving load and the end of an admission all use. Any other code counts as a lost connection, so a later reason costs an older node no more than an outage. Grove closes with 1 when it stops today, which looks to a peer like a refusal.
- **Held statements are compared in two sets.** The approvals of members other than the two ends are hashed apart from everything else, since a member keeps none of them. Comparing them as one would have every bucket differ between a phone and a server, and the server list all 20,000 approvals each time the phone connected.
- **An announcement with no addresses is valid,** since a host with only link-local addresses has none to give.
- **Two dependencies need no choosing:** `rusqlite` and `rtnetlink` are already in the tree, and grove already has `aws-lc-rs` for AES-GCM and HKDF.

- **What a node has to tell is saved with the change it tells of,** as `Change::Happened`, in one transaction. The mesh process stores these as its reports, so neither is ever there without the other.
- **Whoever asked for a change is an opaque value to grove,** which hands it back with what the change led to. The runtime puts the operator in it, and gets them back in the report.
- **An admission that ends in a change of mesh saves the new mesh whole,** and from then on the old `Node` refuses to save anything. The program starts another from the same state, on hearing `Event::Moved`.
- **Only one admission can change a host's mesh at a time.** A host that has redeemed a ticket answers its own tickets with "changing mesh" until that's done, or two hosts redeeming each other's at once would swap meshes. The node that a host is waiting on may start over, since its first try can still look alive.
- **A host's further identities count as nodes in the table of joining,** as MWIR's wording has it, so a host with two of its own in a mesh of one has to give one up before it can join another mesh. Nothing is lost without being asked for.

- **One set of types serves both interfaces.** The runtime hands each request for the mesh on to the mesh process as it came, with the operator who made it, and hands back the answer or refusal unchanged. A description, the names a host announces and a peer's addresses are kept by the runtime, so for those the mesh process only checks what was given and writes it out in full, and the runtime then keeps it and tells it.
- **Conditions are told as they stand, and happenings once each.** The runtime asks for both by one long request, which waits up to 20 seconds for something it hasn't seen, so nothing has to poll. Reports are numbered within a series that is made with the database, or a runtime that had recorded number 57 would drop the first 57 of a node begun afresh.
- **A key file is written down as one to discard before it's made,** and taken off that list in the transaction that puts the identity in use. Giving an identity up puts it back on. Whatever is on the list goes at the next start, so no crash leaves a key behind.
- **An operator's request to leave is written down first too,** with who made it. A process killed part way through leaving finishes once it has met a peer to tell, or after 30 seconds.
- **The port can be opened late and closed again** under a running node, since a host in a mesh of one must not listen. Closing takes the socket away from everything that has sent through it, or it would stay bound.

These parts of the specs on this branch are left to other cards:

| part | card |
| --- | --- |
| dropping forged packets for mesh addresses in nftables | Services linked between Seedlings |
| Canopy's node, the tickets it gives and redeeming them with no operator, and the `mesh` member of the status push | Automatic mesh joining |
| links, PINs, QR codes and device types in the console | Phones and laptops |
| trust after a move, and stragglers | Splitting and merging |
| draining | Mesh process drained onto a newer version |
| a device connecting when it has a use, closing after 5 minutes out of use, and connecting daily | Phones and laptops |
| many nodes sharing one port | Many mesh nodes sharing one port in grove |
| signing a year-long entry against a forgotten device, and its event | Phones and laptops |

## Checklist

Each section leaves the workspace passing clippy, fmt, the tests and both spec checks, and is committed as it goes.
Grove comes first, since everything else stands on it and its simulated network tests most of the behaviour without a host.

### Before starting

- [x] Run **Update** on the card, for R10's later changes to its specs. Then check that the four links to MCON's learned addresses resolve
- [x] Read `docs/failure-modes.md`, and get clippy, fmt, the tests, `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh` clean before changing code
- [ ] Draft `.workhorse/test-cases/l11/overview.md` from the scenarios in R10's list that this card can automate: Identity and connections, Joining, Trust and Console, leaving out links, devices' apps, Canopy and relaying

### Grove: statements

- [x] `statement.rs`: kinds 4 to 7 (approval, distrust entry, departure, confirmation), with their fields checked as MWIR has them
- [x] A `StatementId` type, the hash of the body, with its text form and the 16-byte prefix used in held statements
- [x] Announcement keys 8 (description), 9 (learned addresses) and 10 (DNS names), written by `announce()` in `node.rs` and ignored by older readers, and an announcement with no address or name at all accepted
- [x] A statement of an unknown kind kept and passed on, 64 at a time, oldest out first, and never acted on
- [x] Mesh addresses and mesh names (proquints) computed from a node ID and mesh ID, with test vectors worked out by another tool, as F11 did for the secret's
- [x] The description's limits and permitted characters, checked where one is set and where one arrives
- [x] Extend `fuzzing.rs` and the `decode` target to the new kinds, held statements, tickets and admissions

### Grove: the trust list

- [x] New `trust/list.rs`: a store of trust statements by ID that keeps them whether or not the signer is trusted, with the limit of 1,024 from signers nothing vouches for, oldest out first
- [x] Trust worked out from the roots down, so that two nodes approving only each other aren't trusted: a host's rule that only a host approves a host, a signer's type fixed by its approval, and departures that keep the listed approvals counting
- [x] Dormancy: how long since each node was heard from, counted in the node's own running time and kept on disk across restarts, with a node dormant at 30 days and out of it as soon as a later announcement arrives
- [x] An approval kept by a distrust entry counts as though its signer were trusted, and counts only where every entry the node applies against that signer lists it
- [x] A year-long entry against a device read correctly: disregarded while a later announcement is held, judged afresh when one arrives, and never signed here
- [x] A device applying an entry against a host node on the confirmation of a trust root that is neither that node nor dormant, or of any other trusted host where no such root is left. Dormancy is given to the trust functions as an input, so they stay free of clocks and I/O
- [x] Distrust entries: which signers may make which, those against devices applied at once, and those against host nodes `pending`, `applied`, `dismissed`, `against_self` or `disregarded`
- [x] Entries by a distrusted signer, with only those listed staying in force, and two signers that distrust each other both distrusted
- [x] A second entry against a node already distrusted, applied without asking unless it brings something back into force. Work this out again whenever an operator's own entry lands while another is pending
- [x] The signer of an applied entry becoming a trust root where the host's own admitter is the one distrusted
- [x] The review: what a node let in, its entries, and the outcome under given choices to undo, keep, approve or also distrust. Applying the choices gives one batch of statements, all made or none
- [x] The trust list held by the node itself, in place of the `Trust` trait and the tests' `Roster`. State that can't be read stops the node from starting, so a running one can always tell
- [x] Property tests: the result doesn't depend on the order statements arrive in, and nothing a distrusted key signs later changes it
- [x] `state.rs`: `Change` and `Saved` gain trust statements, dismissals, confirmations given, remembered addresses (distrusted and departed host nodes' included), invites and learned addresses, saved before they are acted on

### Grove: spreading the lists

- [x] `node/connection.rs`: a state between the handshake and "trusted" in place of today's silent close on `NotTrusted`. It hands over the entry against a distrusted node, closes on a departed one, and otherwise waits up to 30 seconds for approvals, with a limit on how many wait at once
- [x] An acceptor that doesn't trust the opener sends no approvals of its own. Test with a stranger who holds the stealth secret
- [x] `node/streams.rs`: the held statements stream (kind 4): the summary with 256 bucket hashes for the main and member sets, the buckets that differ, then the IDs in those buckets, with the 16 MiB limit and undecodable items read as MWIR says. Announcements, stealth secret statements, secret endings and unknown kinds go in the comparison with the trust statements
- [x] Bucket hashes worked out once for each connection as it opens. Keeping them up to date all along would cost more code than it saves at these sizes
- [x] `passing_since` holds everything back until the comparison is done or 30 seconds pass, sends only what the other end lacks, and sends trust statements and secret endings ahead of every other kind
- [x] Tests that two nodes holding the same statements send each other nothing but the summaries, and that a phone-sized member and a signer with thousands of member approvals list no buckets once agreed
- [x] Close codes 1, 2 and 3 in `node/connection.rs`. A node stopping closes with 3, as does the end of an admission, and anything else counts as lost. Nothing that arrives after closing a connection as out of use is acted on. Every code is understood, though no host closes a connection with another host as out of use in this card
- [x] A signer approves each node it trusts and connects with, where it may admit that type and hasn't yet, naming who admitted it. A host confirms each entry against a host node that it applies
- [x] Judge the kept statements again on each arrival, and close connections to nodes that stop being trusted. `trust_changed` does the closing today
- [x] A departing node announces itself, waits up to 30 seconds, and reports which peers received it
- [x] A fresh announcement when what it says changes, and weekly while connected to a peer, which is how nodes that never meet know each other is still there
- [x] A former secret held open only by nodes that aren't dormant, and the statement that ends former secrets by secret ID, passed on as the lists are and acted on once a later secret is held
- [x] Test that a host just admitted by A reaches C, which has never heard of it, with A switched off

### Grove: tickets and admission

- [x] New `ticket.rs`: the text form, DNS names beside addresses, white space ignored, unknown fields by their sign, and `Debug` output that shows no secret
- [x] Invites held as state with their token, secret, type, expiry from 1 to 30 days and who holds them, each secret accepted only while its invite lasts. A used, cancelled or expired one goes unanswered
- [x] New `node/admission.rs`: the admission stream (kind 5), refusing every other stream on a connection under an invite's secret, and giving up after 30 seconds of silence
- [x] The joining table of MJN, one test a row, with each of MWIR's six refusals
- [x] The grant: approval first, then the line of roots, the rest of the lists and the current secret. The joiner saves all of it at once before leaving its mesh
- [x] The invite is used up by the first connection under the mesh's own secret, so an admission cut off at each step finishes when tried again. Test by severing at every message
- [x] Changing mesh on a running node: a new `Node` over the kept socket, with a mesh of one begun the same way on leaving
- [x] Identities that can be added, reordered and given up on a running node, with a ticket opened as an identity that isn't yet primary

### Grove: finding peers

- [x] Turn on `noq`'s address reports for host nodes only, in `transport.rs`, and act on them only from trusted hosts on a direct connection
- [x] Learned addresses: the mesh port in place of the reported one, at most 8, dropped after 24 hours unseen, marked in the announcement
- [x] A loop that keeps a path to every trusted host node that isn't dormant, and never seeks out a device node, trying remembered, announced, learned, configured and beacon addresses at once, with DNS names looked up afresh at each try and what they resolve to checked as an announced address is. It backs off from seconds to a cap, never gives up, and starts again when the network changes
- [x] While trying to reach host nodes and connected to none, every address and name held for a host node, distrusted and departed ones included, tried with no given node in mind as often as dormant hosts are, and whoever answers judged as any other node. Test with a host replaced by a new node at the old one's address, and with the distrusted old node still answering there
- [x] New `beacon.rs`: the 46 bytes sealed under the beacon key, with test vectors, and decoding added to the fuzz target
- [x] `HiddenSocket` hands datagrams with the QUIC bit clear to the beacon code, with the interface and address they arrived on from `RecvMeta`, and never to `noq`
- [x] When beacons are sent: at the start, on a network change, and while a host last met on a local network, or every host, is out of reach, dormant hosts left out. Waits of 5 seconds doubling to an hour, shortened at random. None in a mesh of one. A device expects to reach a peer only while it is trying to connect, which grove takes as an input for the phones card
- [x] What is answered: only the same local network, never the node's own, and answers only to a beacon sent in the last 10 seconds
- [x] A network change that calls `handle_network_change`, announces the new addresses, and drops only connections that no longer work
- [x] Extend `testing.rs` with local networks, broadcast and address translation, and `examples/two_machines.rs` to join by ticket

### The mesh process

- [x] New `crates/mesh`, with the binary `seedling-mesh`, `--data-dir`, `--port` for tests and `--version`. Its unit file has the journal mark its entries with `SEEDLING_INFRA=mesh`
- [x] The mesh directory, closed to other users, and its keys through `KeyFiles` and the `Tpm` provider, with their form changed when the runtime says the secret key's has
- [x] `mesh.db` with its own table of migrations, one transaction for each change, and stealth secrets, the statements that hold them and tokens encrypted under the state key
- [x] Missing or unreadable files: listen nowhere, name the file over the control socket, and begin a mesh of one only when the runtime has said that none was begun
- [x] The control interface in `seedling-core`: types, a revision number, and the framing of control requests over a Unix socket whose peer has to be the same user
- [x] What the runtime last told it, kept and gone by while the daemon is away
- [x] Reports kept in `mesh.db` until taken, in order, with taking one twice harmless
- [x] The UDP socket on port 6374, and a watch on addresses and interfaces through `rtnetlink`, leaving out loopback, link-local and mesh addresses and the runtime's own interfaces
- [x] The blocked port check: an announced address that is neither learned nor found from a name, belonging to a node that isn't dormant, that answers a ping or a TCP connection, and whose mesh port hasn't answered the host's own attempts for 15 minutes. A peer with no connection open because none is in use doesn't count as failing
- [x] Dormant hosts still tried at least hourly, since two servers cut off from each other are each dormant to the other
- [x] Tests with two processes, each in a network namespace of its own since a loopback address can't go in a ticket: join, restart each, change networks, and kill one at eight moments of leaving

### The runtime's side

- [x] `ProcessManager` in `system.rs` gains enabling and restarting a unit, and writing one says whether that changed it. Disabling is left out, since only the package's removal would do it
- [x] The unit file for `seedling-mesh.service`: in `seedling-infra.slice`, shed last, restarted always with no limit on how often, sandboxed so that it writes only to its own directory, and not bound to the daemon's unit
- [x] New `crates/core/src/runtime/mesh.rs` and its modules: a supervising loop that writes and starts the unit, connects, checks the revision, tells the mesh process everything, and takes reports. It backs off from 1 to 60 seconds with `Backoff`, catches panics and never exits
- [x] A migration for the record that a mesh of one was begun, the host's description, the DNS names it announces, and each peer's further addresses
- [x] Add the description, the announced names and the further addresses to the `seedling-config` snapshot, and test that nothing secret goes in
- [x] A mesh process of a revision the daemon can't direct is replaced without asking, and any other left alone. Test with a fake of an older revision and of a newer one
- [x] Recording a report and taking it: the event and the number of the report written in one transaction, then the event published and the report taken. Test a crash between the two
- [x] The six faults, each with its subject and when it clears, and each logged as well. While the mesh process is out of reach, only `mesh_unavailable` changes
- [x] Port 6374 reserved on UDP and TCP in the proxy's claims (`system/caddy/config.rs`), holding `ingress_conflict` against an ingress that wants it
- [x] With `--stub-backends`, no mesh process is started, and the methods answer from a fake

### Operator interface

- [x] `ErrorCode` gains `mesh_unavailable`, `mesh_refused` and `mesh_unreachable`, and `OiEvent` the eighteen mesh events
- [x] New `crates/protocol/src/mesh.rs` with the types of MSHM, tickets kept out of `Debug`
- [x] New `oi/handler/mesh.rs`: status, the lists with `idle` told apart from `none`, describe, the announced names, peers' addresses, and the invites with their 1 to 30 days
- [x] Join, review, distrust, confirm, dismiss, leave, rotate, ending the former secrets, the identity methods, discard and replace. These wait on the mesh process, so they go with the async methods in `oi/server.rs`
- [x] Joining as a runtime function that the handler calls, with the actor optional, so that a ticket can be redeemed with no operator's request, its `MeshJoined` then carrying no actor as an event the runtime causes on its own
- [x] Every refusal in MSHM, tested in the mesh crate where each is made and in core where it is passed on, and one that no ticket reaches the audit log, an event, a log line or an error
- [x] `/infra/status` with the mesh component, its running and installed versions, and `infra: "mesh"` in the logs methods

### Command line

- [ ] New `crates/ctl/src/mesh.rs` with every command in the client spec's Mesh section, `mesh names` and `mesh invite --days` among them
- [ ] `mesh join` reading a ticket from standard input, and `mesh invite` writing the ticket alone to standard output
- [ ] `mesh distrust` and `mesh statements confirm` show the whole review, and change something only with `--yes`. `--keep-all` keeps every approval the review allows
- [ ] `mesh end-former-secrets` reports every node not known to hold the current secret before it asks
- [ ] `infra status` and `infra logs` know the mesh

### Console

- [ ] The route, the navigation entry under Network, and the events that refresh the page, in `App.tsx`, `lib/navigation.ts`, `lib/events.ts` and `lib/types.ts`
- [ ] New `routes/Mesh.tsx`: the host's own node and identities, host nodes, a node with no connection in use shown with when it was last connected and not as out of reach, dormant nodes with when each was last heard from, the stealth secret row, invites, and requests awaiting an operator above everything else, following R10's mockups. Relaying, services and device parts are left out
- [ ] The page in a mesh of one, and in place of everything else when the mesh is unreachable or unreadable, with Discard
- [ ] The dialogs: New invite with its addresses and how many days the ticket lasts, up to 30, the ticket to copy, Join with a ticket with the warning for a host alone, distrust with its review and choices including Keep all, confirm and dismiss, leave, give up an identity, rotate, end the former secrets with the nodes that would need a new invite, describe, the announced names, and peers' addresses
- [ ] The review asked for again at each choice, and once more with a word of explanation when it has gone stale
- [ ] Leaving and giving up say who heard, and never suggest distrusting
- [ ] Actions the host's node type doesn't allow aren't shown, and each has its safety mode from UI's table
- [ ] The mesh on the Infrastructure page, outdated and with Replace, and in the infrastructure logs
- [ ] Tests beside each, and a check in a browser against the mockups

### Packaging and CI

- [ ] `etc/ci/build-deb.sh`: install `/usr/bin/seedling-mesh`, a ufw rule for `6374/udp` on every interface, no restart of the unit on upgrade, and stopping, disabling and removing it on removal
- [ ] `etc/ci/check-deb-firewall.sh`: the new rule, an operator's deny left alone, and removal of only our own rule
- [ ] The binary in `release.yml`'s two Linux targets, `dast.yml`, `frontend.yml`, `docs/dev-vm.md`, the VM rigs and the licence notices
- [ ] Two VMs from the rig: join by ticket over the ufw rule, upgrade the package with a connection open and see that it stays, replace, block the port and see the fault, restore a snapshot, and remove the package

### Documents and finishing

- [ ] `docs/deploying.md`: the port, that the rule opens it to the network, forwarding it at a central site, and joining two hosts by ticket
- [ ] `docs/threat-model.md`: the open port, trust and membership, replayed beacons, what an opener following a beacon's answer can be asked for, tickets as secrets, and that lost state isn't taken for a first start
- [ ] `docs/networking.md` and `docs/skill/debugging-runtime.md`: the mesh process, its unit, its files and its logs
- [ ] Manual test cases on the card for what needs real hosts: two sites with address translation between them, and restoring or cloning a sealed host with a TPM
- [ ] Check that MWIR, MPRC, MSHM, MTRU and MJN are each cited in the code, section by section, apart from what other cards build
- [ ] The final run of clippy, fmt, every test and both spec checks
