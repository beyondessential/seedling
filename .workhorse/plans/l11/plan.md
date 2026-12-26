# Plan: mesh membership, with Seedlings joining by ticket

R10's mesh specs hold the behaviour. This card adds what they left open: the formats in Mesh wire formats (MWIR), how the runtime directs the mesh process (MPRC), and the operator's side in Mesh management (MSHM). The notes come first, then how it's to be built and the checklist.

## Rebuilt to R10's new trust rules

R10's Steer of 26 December (cc1e0233) had trust and joining rebuilt to its new Mesh trust and Joining specs, over what this card had already built. Nothing had shipped, so the old formats and stored state were replaced outright.

- **One membership statement** takes the place of approvals, distrust entries, confirmations and departures, and there is no mesh ID, trust root or list of what a removed signer's entries keep.
- **Trust is a pure function of the statements held,** in three steps: hosts, device signers, device members. A host that stops trusting a signer because it was retired or left first signs a statement that takes over what it did.
- **An operator confirms another host's removal by making the same one themselves,** so review and removal are one pair of methods for both. A dismissal is the only decision that is kept on its own.
- **Joining adds the other host's statements to what is held.** Nothing restarts, and only leaving needs a new node. Both ends connect afresh under the mesh's own secret afterwards, so two connections can be open for a moment.
- **R10 has answered both Questions,** and what is built holds to the answers. A year's silence stops a device being trusted by coming off the result of the three steps, which belongs to the phones and laptops card. A join asks for confirmation only where the redeeming host has other hosts and the other side has a host it doesn't already trust.

## Notes from drafting the specs

- **Dormancy came back as the answer to departures nobody heard.** R10 settled it for quiet nodes in general, which brought with it the weekly announcement, ages measured in the node's own running time, ending former secrets by hand, and taking over what a removed signer did. This card builds all of those. No longer trusting a device that hasn't been heard from for a year is the phones and laptops card's.
- **A server that replaced another is found at the old one's addresses.** R10's Steer of 26 December has a node with no host in reach also try every address and name it holds for host nodes, removed and departed ones included, with no given node in mind, so those nodes' addresses are kept rather than dropped.
- **Canopy's node is an ordinary one.** R10's next Steer made it a full node that takes connections and admits hosts by ticket, so nothing here is special to it: no exchange over Canopy's API, no node that takes no connections, and no asking Canopy for the host's address. What it asks of this card is that a ticket can be redeemed without an operator's request.
- **Connections are opened when needed.** R10's Steer on open connections has hosts keep a path to every host that isn't dormant and never go looking for devices, which connect when they have a use and close after 5 minutes out of use. Two new close codes go with it, and connecting again has to cost by what differs rather than by the size of the mesh, which held statements now does by buckets.
- **Ages are the node's own running time,** never its clock, so they are kept on disk and added to across restarts. A host whose clock jumped a year ahead would otherwise stop trusting every device at once.
- **Held statements are compared before any are sent.** An ML-DSA-65 signature is 3,309 bytes and a mesh can hold thousands of statements, so MWIR has the two ends compare hashes of 256 buckets of what they hold, announcements included, and list statement IDs only in the buckets that differ.
- **Kept, not dropped.** Grove disregards a statement from a signer it doesn't trust yet. Trust statements have to be kept and judged again, since the admission that makes the signer trusted can arrive later. A limit covers those from signers nothing vouches for.
- **Descriptions travel in announcements,** as a new field that older nodes ignore.
- **A recorded beacon can be replayed** at another site of the same mesh and be answered. A recorded first packet already can, so this adds nothing new to what a stranger learns. It belongs in the threat model with the rest.
- **Beacons back off,** since a host on the same local network that has gone for good without announcing it would otherwise have its neighbours broadcasting for ever. R10 asked to keep this beside its narrower rule on which peers a node expects to reach.
- **Losing the mesh state must not look like a first start.** A node that began again with empty lists would trust whoever had been removed. The runtime records that a mesh was begun, so a missing file is told from a new host.
- **The daemon can be away while things happen,** such as a ticket being redeemed during an upgrade, so the mesh process keeps its reports until the runtime has recorded them.

## Replacing the mesh process

Félix wants upgrades to replace the mesh process by themselves without dropping connections, with Replace as the forcing override. That is a drain: the new process takes the port and every new connection, and the old one finishes its own up to a time limit. It is a work card of its own on R10, after this one, and a second card researches moving live connections so that none is dropped at all.

This card reserves nothing for it. Connection IDs need no change, since only the issuing node reads its own and a successor can pass on whatever it doesn't recognise. What the drain needs from the old process is to give up the port, and Félix chose to leave that to the drain card, so the one upgrade from this card's mesh process replaces it outright. Until then, the specs here describe Replace as the only way, with its warning that connections can drop.

## The Mesh page beyond the mockups

The console spec asks for more than R10's mockups show, so the page has these besides: "Leave" beside "This host", rows for DNS names, the environment and further identities, and "Undo all" beside "Keep all" when a signer is lost. Relaying, services, device types and when a device's trust ends are left to the cards that build them. Addresses to try a peer at are set only from the command line, since the console spec doesn't list them.

## From the fresh review of the specs

- **A connection has a state before "trusted",** in which only membership statements are read, as MWIR's Untrusted nodes has it. Without it, a host that has just joined couldn't connect to anyone its admitter hasn't told.
- **The threat model** should say that an acceptor shows a stranger with the stealth secret no membership statements, and that an opener following a beacon's answer can be asked for its own, which name signers of the mesh.
- **A review is asked for again with each choice the operator makes,** so what each choice does is worked out in one place and not in each client.
- **Leaving with nobody listening** goes ahead. Félix chose that over refusing or trying again later; the result says who heard it. Nobody is told to remove the node that left: the other hosts take over from it by themselves.

## Not covered by the drafts

- What a review shows is tied to the change by a value the operator's client passes back. The build has to decide what goes into it: at least the nodes let in, whether each is kept, and the devices whose removals can be undone.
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
- [x] The primary identity signs membership statements and new stealth secrets, and its node type decides what the operator may ask for. R10 agreed, and its identity spec now says so; MWIR and MSHM already match. A host member with a further identity admitted as a host signer signs as one only once that identity is primary
- [x] The Mesh page shows what is wrong while the mesh process is unreachable or unreadable, and offers to discard what can't be read. "New invite" shows the announced addresses and takes more. R10 agreed, and its console spec and New invite mockup now say so. This card has the mockups of the unreadable page and its confirmation; the unreachable page is the same alert with no Discard
- [x] A host in a mesh of one sends no beacons. R10 agreed, and MCON now says that it neither sends nor answers them
- [x] A node that left while no peer was connected stays in the other hosts' lists as unreachable. R10 answered that nothing clears it away: whatever handles this has to work for phones, which go quiet far more often, so it is settled for quiet nodes in general. A trusted node unheard for 30 days is dormant, stays trusted, and no longer holds a former stealth secret open. A host that left unheard simply goes dormant

## How it's to be built

- **Three layers.** `crates/grove` gets everything a phone app would need too: statements, trust, tickets, admission, beacons and finding peers. A new crate, `crates/mesh`, builds the `seedling-mesh` binary around it, with what is a host's own: files, SQLite, network interfaces and the control socket. `seedling-core` directs it, and `seedling-linux` runs its unit.
- **Trust is worked out without I/O.** One value holds the statements, and pure functions answer who is trusted, why, and what a change would do. A review and the change it leads to run the same function, so they can't disagree.
- **Leaving makes a new node on the same socket.** Every connection has to close when a host leaves its mesh anyway. Joining goes on with the node there is, since it only adds statements to those held. The socket underneath is kept, so the port is never let go. Never `noq`'s `rebind`, which F11's plan rules out.
- **Identities change on a running node.** Adding one, or making another primary, must not drop connections, so they move out of what a node fixes at its start.
- **The control types live in `seedling-core`,** which both ends depend on. They aren't in `seedling-protocol`, since that crate is published and this interface isn't for others. The binary is therefore built for Linux only, as the daemon is.
- **A review's value is a hash** over the choices made and everything the review shows. Asking for the change recomputes it, which is what refuses a review that has gone stale.
- **The unit file is written only when its text changes,** and writing it never restarts the running process.
- **A statement of a kind this version doesn't know is kept and passed on,** up to 64 at a time, rather than dropped. R10 expects more kinds, and an older node sits between two newer ones often enough that dropping what it can't read would strand them.
- **A DNS name is a hint like any other,** looked up afresh at each try, so nothing caches it and a name that resolves to a loopback or mesh address is ignored. This is what lets a central server change its public address without every facility being told.
- **Redeeming a ticket doesn't need an operator's request.** Joining is a runtime function that the operator interface calls, with the actor optional, so the automatic joining card can redeem Canopy's tickets with the runtime as the one asking.
- **Close codes:** 1 is a refusal, 2 closes a connection out of use, and 3 asks the other end to connect again now, which a stopping node, a node moving load and the end of an admission all use. Any other code counts as a lost connection, so a later reason costs an older node no more than an outage. Grove closes with 1 when it stops today, which looks to a peer like a refusal.
- **An announcement with no addresses is valid,** since a host with only link-local addresses has none to give.
- **Two dependencies need no choosing:** `rusqlite` and `rtnetlink` are already in the tree, and grove already has `aws-lc-rs` for AES-GCM and HKDF.

- **What a node has to tell is saved with the change it tells of,** as `Change::Happened`, in one transaction. The mesh process stores these as its reports, so neither is ever there without the other.
- **Whoever asked for a change is an opaque value to grove,** which hands it back with what the change led to. The runtime puts the operator in it, and gets them back in the report.
- **A host takes part in one admission at a time,** since what each end is to do rests on whom both trust. The node that a host is waiting on may start over, since its first try can still look alive.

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
| draining | Mesh process drained onto a newer version |
| a device connecting when it has a use, closing after 5 minutes out of use, and connecting daily | Phones and laptops |
| many nodes sharing one port | Many mesh nodes sharing one port in grove |
| no longer trusting a device that hasn't been heard from for a year, and its event | Phones and laptops |
| `mesh_environments_mixed` and `mesh_port_blocked` where Canopy says which mesh the host belongs in, or Canopy's API is what answers | Automatic mesh joining |

## Checklist

Each section leaves the workspace passing clippy, fmt, the tests and both spec checks, and is committed as it goes.
Grove comes first, since everything else stands on it and its simulated network tests most of the behaviour without a host.

### Before starting

- [x] Run **Update** on the card, for R10's later changes to its specs. Then check that the four links to MCON's learned addresses resolve
- [x] Read `docs/failure-modes.md`, and get clippy, fmt, the tests, `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh` clean before changing code
- [x] Draft `.workhorse/test-cases/l11/overview.md` from the scenarios in R10's list that this card can automate: Identity and connections, Joining, Trust and Console, leaving out links, devices' apps, Canopy and relaying

### Grove: statements

- [x] `statement.rs`: kinds 4 to 7 (approval, distrust entry, departure, confirmation), with their fields checked as MWIR has them
- [x] A `StatementId` type, the hash of the body, with its text form and the 16-byte prefix used in held statements
- [x] Announcement keys 8 (description), 9 (learned addresses) and 10 (DNS names), written by `announce()` in `node.rs` and ignored by older readers, and an announcement with no address or name at all accepted
- [x] A statement of an unknown kind kept and passed on, 64 at a time, oldest out first, and never acted on
- [x] Mesh addresses and mesh names (proquints) computed from a node ID and mesh ID, with test vectors worked out by another tool, as F11 did for the secret's
- [x] The description's limits and permitted characters, checked where one is set and where one arrives
- [x] Extend `fuzzing.rs` and the `decode` target to the new kinds, held statements, tickets and admissions

### Grove: the trust list

- [x] `trust/list.rs`: a store of membership statements by ID that keeps them whether or not the signer is trusted, with a limit on those from signers nothing vouches for, oldest out first
- [x] `seen_by`: the three steps, departures, who admitted each node, who removed each, what awaits an operator and which environments the Canopy nodes give
- [x] Taking over from a signer that is retired or has left, before going by the statement that says so
- [x] Dormancy: how long since each node was heard from, counted in the node's own running time and kept on disk across restarts, with a node dormant at 30 days and out of it as soon as a later announcement arrives
- [x] `trust/review.rs`: what revoking a signer would end, and what it removed, with choices to keep and undo. Applying them gives one statement
- [x] A change of primary identity has the new one admit and remove what the old one had, first
- [x] Property tests against a model of the rules: the result doesn't depend on the order statements arrive in, and nothing a removed key signs later changes it
- [x] `state.rs`: `Change` and `Saved` with membership statements, dismissals, remembered addresses (those of removed and departed hosts included), invites and learned addresses, saved before they are acted on

### Grove: spreading the lists

- [x] `node/connection.rs`: a state between the handshake and "trusted", which hands over the removal of a removed node, closes on a departed one, and otherwise waits up to 30 seconds for the statements that would make the peer trusted, with a limit on how many wait at once
- [x] An acceptor that doesn't trust the opener sends no statements of its own. Tested with a stranger who holds the stealth secret
- [x] `node/streams.rs`: the held statements stream: the summary with 256 bucket hashes, the buckets that differ, then the IDs in those buckets, with the 16 MiB limit and undecodable items read as MWIR says
- [x] Everything held back until the comparison is done or 30 seconds pass, only what the other end lacks sent, and membership statements and secret endings ahead of every other kind
- [x] Close codes 1, 2 and 3, any other counting as a lost connection
- [x] Each statement judged as it arrives, and connections closed to nodes that stop being trusted
- [x] A departing node announces itself, waits up to 30 seconds, and reports which peers received it
- [x] A fresh announcement when what it says changes, and weekly while connected to a peer
- [x] A former secret held open only by nodes that aren't dormant, and the statement that ends former secrets by secret ID
- [x] Test that a host just admitted by A reaches C, which has never heard of it, with A switched off

### Grove: tickets and admission

- [x] `ticket.rs`: the text form, DNS names beside addresses, white space ignored, unknown fields by their sign, and `Debug` output that shows no secret
- [x] Invites held as state with their token, secret, type, expiry from 1 to 30 days and who holds them, each secret accepted only while its invite lasts. All of them cancelled when the primary identity changes
- [x] `node/admission.rs`: both ends' lists of whom they trust, environments compared, the operator asked where both have other hosts, and each admitting the other
- [x] Which end's stealth secret goes on, and how the other end's hosts come to have it
- [x] A host on its own that joins removes the hosts the other had removed, before it first connects under the mesh's own secret
- [x] The invite is used up by the first connection under the mesh's own secret, so an admission cut off at each step finishes when tried again. Tested by severing at every message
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
- [x] The faults this card files, each with its subject and when it clears, and each logged as well. While the mesh process is out of reach, only `mesh_unavailable` changes
- [x] Port 6374 reserved on UDP and TCP in the proxy's claims (`system/caddy/config.rs`), holding `ingress_conflict` against an ingress that wants it
- [x] With `--stub-backends`, no mesh process is started, and the methods answer from a fake

### Operator interface

- [x] `ErrorCode` gains `mesh_unavailable`, `mesh_refused` and `mesh_unreachable`, and `OiEvent` the mesh events
- [x] New `crates/protocol/src/mesh.rs` with the types of MSHM, tickets kept out of `Debug`
- [x] New `oi/handler/mesh.rs`: status, the lists with `idle` told apart from `none`, describe, the announced names, peers' addresses, and the invites with their 1 to 30 days
- [x] Join, review, remove, list, dismiss, leave, rotate, ending the former secrets, the identity methods, discard and replace. These wait on the mesh process, so they go with the async methods in `oi/server.rs`
- [x] Joining as a runtime function that the handler calls, with the actor optional, so that a ticket can be redeemed with no operator's request, its `MeshJoined` then carrying no actor as an event the runtime causes on its own
- [x] Every refusal in MSHM, tested in the mesh crate where each is made and in core where it is passed on, and one that no ticket reaches the audit log, an event, a log line or an error
- [x] `/infra/status` with the mesh component, its running and installed versions, and `infra: "mesh"` in the logs methods

### Command line

- [x] New `crates/ctl/src/mesh.rs` with every command in the client spec's Mesh section, `mesh names` and `mesh invite --days` among them
- [x] `mesh join` reading a ticket from standard input, and `mesh invite` writing the ticket alone to standard output
- [x] `mesh remove` shows the whole review, and changes something only with `--yes`. It takes whether a signer is retired or revoked, and what to keep and undo, with one way to keep everything
- [x] `mesh end-former-secrets` reports every node not known to hold the current secret before it asks
- [x] `infra status` and `infra logs` know the mesh

### Console

- [x] The route, the navigation entry under Network, and the events that refresh the page, in `App.tsx`, `lib/navigation.ts`, `lib/events.ts` and `lib/types.ts`
- [x] New `routes/Mesh.tsx`: the host's own node and identities, host nodes, a node with no connection in use shown with when it was last connected and not as out of reach, dormant nodes with when each was last heard from, the stealth secret row, invites, and requests awaiting an operator above everything else, following R10's mockups. Relaying, services and device parts are left out
- [x] The page in a mesh of one, and in place of everything else when the mesh is unreachable or unreadable, with Discard
- [x] The dialogs: New invite with its addresses and how many days the ticket lasts, up to 30, the ticket to copy, Join with a ticket with the warning for a host alone, remove with its review, retired or revoked, and choices including Keep all, confirm and dismiss, joining confirmed where both hosts trust others, the hosts removed by joining shown, leave, give up an identity, rotate, end the former secrets with the nodes that would need a new invite, describe, the announced names, and peers' addresses
- [x] The review asked for again at each choice, and once more with a word of explanation when it has gone stale
- [x] Leaving and giving up say who heard, and never suggest removing
- [x] Actions the host's node type doesn't allow aren't shown, and each has its safety mode from UI's table
- [x] The mesh on the Infrastructure page, outdated and with Replace, and in the infrastructure logs
- [x] Tests beside each, and a check in a browser against the mockups

### Packaging and CI

- [x] `etc/ci/build-deb.sh`: install `/usr/bin/seedling-mesh`, a ufw rule for `6374/udp` on every interface, no restart of the unit on upgrade, and stopping, disabling and removing it on removal
- [x] `etc/ci/check-deb-firewall.sh`: the new rule, an operator's deny left alone, and removal of only our own rule
- [x] The binary in `release.yml`'s two Linux targets, `docs/dev-vm.md` and the VM rigs. The licence listing reads the release matrix, and the stacks in `dast.yml`, `frontend.yml` and the app rig stub the mesh process, so none of them needs a change
- [x] A VM from the rig, with a second node in a network namespace: join by ticket over the ufw rule, upgrade the package with a connection open and see that it stays, replace, block the port and see the fault, restore a snapshot, and remove the package
- [x] `needrestart` left the mesh process out of what it restarts after an upgrade, which the VM showed it doing (`etc/needrestart/seedling.conf`)
- [x] Libraries replaced beneath the mesh process shown where a newer version is: `replaced_libraries` in `/infra/status`, the CLI and the Infrastructure page

### Documents and finishing

- [x] `docs/deploying.md`: the port, that the rule opens it to the network, forwarding it at a central site, and joining two hosts by ticket
- [x] `docs/threat-model.md`: the open port, trust and membership, replayed beacons, what an opener following a beacon's answer can be asked for, tickets as secrets, and that lost state isn't taken for a first start
- [x] `docs/networking.md` and `docs/skill/debugging-runtime.md`: the mesh process, its unit, its files and its logs
- [x] Manual test cases on the card for what needs real hosts: two sites with address translation between them, and restoring or cloning a sealed host with a TPM
- [x] Check that MWIR, MPRC, MSHM, MTRU and MJN are each cited in the code, section by section, apart from what other cards build
- [x] The final run of clippy, fmt, the tests of what changed and both spec checks, with the full suites left to CI

## Refactor ledger

The refactor loop's record. Behaviour does not change in any of it; a bug found is filed, not fixed here.

### Round 1 baseline (base 8281754b, the tracker's branch)

| measure | lines |
| --- | --- |
| product code (.rs, .ts, .tsx, tests aside) | +20,088 / -1,694 |
| tests | +6,604 / -302 |
| everything the branch changed | +29,072 / -2,051 |

65 files of code added. The largest added or grown: grove's admission (997), book (974/-549), the mesh process's answers (950) and store (791), the daemon's mesh (688) and its stub (666), grove's statement (611/-76), the mesh process itself (588), the protocol's mesh forms (528), grove's node (522/-355) and trust list (520).

### Round 1 triage

Four surveys ran with fresh eyes: altitude, duplication, reuse, and structure with dead weight.
Together they returned about 130 candidates, with heavy overlap.
All four put the same entry first.
Their reports are in `.workhorse/plans/l11/refactor-loop/`.

The work is grouped into five packages by area, run in turn because several share files.
Estimates are net product lines unless tests are named.

#### Package 1: the events seam and the daemon's view of the process

| entry | decision | lines | why |
| --- | --- | --- | --- |
| Fold `control::Happened` into `events::mesh::MeshChange`, deleting `change()` | Do | 110 | All four surveys ranked this first. The two enums carry identical payloads and a 60-line field-by-field converter sits between them, which exists only because the process side and the event side were built apart. `Report.what` becomes an `Option<MeshChange>` whose unknown tag reads as `None`, keeping MPRC#versions. The control wire's tag spelling changes, which is free while `REVISION` is 1. |
| `Reached` and `Running` collapse into `Result<Hello, String>` | Do | 12 | `Reached` is that `Result` renamed, and `Running` copies part of `Hello` field for field. |
| The dead re-describe loop in `runtime/mesh/faults.rs:56-58` | Do | 5 | `sync_faults` already re-describes a fault whose text changed, through `file_keyed`, so the loop does nothing. |
| `enum Never {}` becomes `std::convert::Infallible` | Do | 1 | The standard library's name for it. |
| JSON column helpers in `runtime/mesh/store.rs` move to `runtime::db` | Do | 10 | Third copy of the pair `postgres/catalog.rs` and `postgres/declarations.rs` already hold. |
| Derive `Default` for `protocol::infra::Instance` | Do | 8 | Three sites build an empty one field by field. |
| Shrink the handler refusal table that repeats the process's own | Do | 20 tests | `oi/handler/mesh/tests.rs:107-148` checks six refusals against the stub, where the real rules are already checked against a real node in `mesh/src/process/tests.rs:235-318`. The handler can only show that codes pass through, which two cases carry. |

#### Package 2: grove

| entry | decision | lines | why |
| --- | --- | --- | --- |
| Derive `Debug` for `Change`, `Invite` and `Saved` | Do | 65 | Redaction already happens at the leaves: `StealthSecret`, `Token`, `IdentityKey` and `Statement` each hide their own bytes. `saved_state_shows_no_secret` goes on guarding it. |
| `Change::happened(what, &Asker)` for the 14 hand-built literals | Do | 35 | Every site records a happening beside the change it explains. |
| Grove's test fixtures gather in `testing.rs` | Do | 35 tests | `identity`, `id`, `admission` and the one-admission `Membership` are written out in four test modules and change together. |
| One handshake helper for the seven call sites | Do | 15 | AGENTS.md names several call sites implementing one wire contract as the bug itself. |
| End invites one way, not two | Do | 18 | `use_up` and `drop_expired` do the same job, and `cancelling` rebuilds what `end_invite` builds. |
| Work out dormancy when asked, rather than caching a set | Leave | 15 | A node would turn dormant on crossing 30 days instead of at the hourly look, and that look is also what tells the rest of the node. That is a change of behaviour, small as it is. |
| `Book::other_hosts()` for the four sites that filter and map it | Do | 8 | |
| Small merges: wire-number tables, the CBOR array prologue, `took_in`, `Admission::new`, `open_uni` with its kind, `encode_byte_list`, `identities_change`, `mesh_of_one_after`, the counter-recovery loop, the two `select!` arms in `call_out`, the refusal closure in `establish`, former-secret ids, live connections | Do | 95 | Each is the same job written two to five times. |
| Dead weight: `Node::connect` and `local_addr` (test-only), the `Events` pass-through, `Node`'s second `inner`, `note_apart`'s `was_open`, `hold_invite`'s `issued`, `Book::plan`, `Book::hear`, `Position.me`, `Inner.revision`, `Book::first_held`'s visibility | Do | 50 | Nothing reads them, or they only pass a value on. |
| Tidy-ups: `?` in place of a match that converts, annotations that restate inference, `judge_request` returning the node type instead of overwriting the invite's, the doubled `changed()` after `judged()`, `encode_number` inlined, the two `impl Ticket` blocks merged | Do | 15 | |
| The two comments in `streams.rs` that still say "approvals", and `peer_type()`'s `unwrap_or(DEVICE_MEMBER)` | Do | 0 | The comments describe the old trust model. The fallback turns "not trusted yet" into a definite type, which the repository's first failure-mode rule forbids; its own comment says it cannot happen, so it becomes an `expect`. Filed as a bug and fixed apart from the refactors. |
| Move the generic CBOR field reader out of `statement.rs` into `fields.rs` | Do | 6 | 250 lines with a different job from statements, used by `ticket.rs` and `admission/wire.rs` too. |
| Hold each identity's key in a map keyed by node | Leave | 20 | Medium risk in the one place the order is subtle: after `leave()` the book's primary is the new identity before its key is in, and `redeem_for`'s key may only go in at `join`. Twenty lines does not buy that. |
| One pass for the three in `Statements::view` | Leave | 15 | The three differ in whether the signer set grows, which is the core of the MTRU trust computation. The surveys that proposed it marked it high risk themselves. |
| Split `admission.rs`, `book.rs` and gather identity management into `node/identities.rs` | Leave | 0 | Pure moves of about 2,000 lines across the card's core files. A reviewer reading the card's first pull request would have to re-read them for no change in behaviour or size. Revisit once the card has landed. |
| Keep `Saved.happened` in `MemoryState` only | Leave | 4 | About twelve test sites read `snapshot().happened`; four lines does not pay for rewriting them. |

#### Package 3: the mesh process, its files, and the protocol forms

| entry | decision | lines | why |
| --- | --- | --- | --- |
| Shared `OiError` constructors and one params/answer pair | Do | 30 | Copied into four files, and two copies differ. See the bug below. |
| A redacting `TicketText` newtype for the three hand-written `Debug` impls | Do | 15 | `no_ticket_shows_in_debug_output` pins it. |
| Delete `NodeType::is_host`, `is_signer` and `RemovalState::as_str` | Do | 17 | No callers anywhere, frontend and fuzz included. |
| `NodeSummary::called()` for "description (mesh name)" | Do | 10 | The MADR#descriptions rule written three times. |
| `Store::execute` and `to_json`/`from_json(what)` | Do | 25 | Six single-statement writes and five garbling maps. |
| `files::Found` becomes `Result<Option<..>>` | Do | 15 | A three-variant enum whose only caller turns the first arm straight back into `Err`. |
| `impl Display for Fault`, and one `State::problem()` | Do | 15 | The same text formatted in five places. |
| `told` as one `watch::Sender`, dropping the `own_networks` copy | Do | 10 | Two fields kept in step by hand. |
| Tidy-ups: `of_files` and `of_state` that only call `internal`, four `async` fns that await nothing, `discard_key` inlined, `sweep` merged, the closure alias, annotations that restate inference, `Process.blocked` as a `Mutex` | Do | 15 | |
| One owner-only directory helper, and the private-file helpers made public | Do | 18 | A fourth copy of `create_owner_only_dir`, plus `remove_if_present` and `exists` rewritten. |
| The control response envelope moves to `protocol::error` | Do | 20 | Built with `json!` at three sites. |
| Narrow `pub mod` to what `main.rs` uses, so `dead_code` can see inside | Do | 2 | Nothing in `forms`, `libraries`, `probe` or `store` can be flagged while they are public. |
| Mesh directory and socket name as constants beside `control::REVISION` | Do | 0 | A wire contract written in two crates. |
| Split `answers.rs` (950 lines): refusal mapping to `process/refusals.rs`, the form helpers to `forms.rs` | Do | 0 | The error mapping is 160 lines with a different job, and `forms.rs` already holds every other grove-to-protocol conversion. |
| One keyed table for everything grove saves | Leave | 180 | The largest single candidate, and the one left undone. Eleven typed tables become one `held(kind, key, value)` of sealed CBOR. Against it: the typed tables enforce per-kind constraints in SQL (one contact per node, statement ids unique, ordering by `number`), and they keep a crash-recovery store readable with `sqlite3` when a deployment goes wrong, which is the area `docs/failure-modes.md` singles out. Collapsing them moves those errors from the schema to decode time. Revisit if a later round comes in short. |
| Trim the stub mesh process to lifecycle and a demo mesh | Leave | 120 (+80 tests) | The altitude survey proposed it; the duplication and structure surveys each independently judged the stub a deliberate fake that is not dead weight. It backs the dev daemon, the handler tests and the e2e run, and trimming it would cost the console's remove dialog its explorability. Package 1 takes the part worth having, which is the handler tests that assert the stub's own rules. |
| `StatusResult` as an enum | Leave | 30 | High risk, and MSHM#status describes the members as nullable, so the spec would have to change with it. Out of bounds for a round that changes no behaviour. |

#### Package 4: the CLI

| entry | decision | lines | why |
| --- | --- | --- | --- |
| `send` and `status` helpers, and `request` taking `impl Serialize` | Do | 30 | `params()` is called twelve times and the request-then-`Ok(())` arm is written nine times. |
| `entry()` and the host line in `show.rs` | Do | 14 | The same line format written twice in `review`, and twice in `joined`. |
| `needs_yes` folds into `main::refuse` | Do | 9 | A third copy; postgres has the better wording. |
| One `written()` test helper for the crate | Do | 15 tests | An exact copy of `events/tests.rs`, with near copies in five more modules. |
| `UNDETERMINED`, the time format and `one_line` move to a neutral module | Do | 6 | Defined twice and written inline in three more places. |
| Type the replace answer as `ReplaceResult` | Leave | 3 | An answer that cannot be read would become an error where it now shows the version as undetermined, which is a change of behaviour. |

#### Package 5: the console

| entry | decision | lines | why |
| --- | --- | --- | --- |
| `TableSection` shared, with an optional action | Do | 35 | `Results` in `RemoveDialog` is a copy of it, and the heading-with-action row appears again in `HostPanel`. |
| `RemoveDialog` uses `ActionDialog` with a `maxWidth` prop | Do | 25 | It rebuilds the shell: dialog, title, Cancel, dangerous submit, error alert. |
| One `Toggle` for the four `ChoiceButton` branches | Do | 20 | Two pairs flipping one node id in or out of a list. |
| One `NodeRow` for the active and dormant rows | Do | 15 | |
| One `TextDialog` for HostPanel's three single-field dialogs | Do | 20 | Same dialog over one text field, differing only in data. |
| `useDialogAction` for open, run, close and refresh | Do | 20 | Written by hand at four places on this branch. |
| `MeshStatus` as a union with a running variant | Do | 6 | Removes null checks on fields the server always sends while running. A type-only change, so `tsc` finds every gap. |
| `useJoin` owns the join dialog's open state | Do | 10 | |
| Narrow the mesh-only props on the infrastructure rows | Do | 8 | Every component row takes `note`, `outdated` and `onReplace`, which only mesh uses. |
| Small shared pieces: `Mono`, `secondary`, `splitList`, `listOf` on plain strings, `TicketField` exported, a `NoticeDialog`, the relative-time span, `Panel` | Do | 45 | |
| Console test helpers: `confirms`, `sent`, `closed`, an `invite()` builder | Do | 30 tests | |
| A shared polling hook | Leave | 3 | Three lines on this branch, and `Infrastructure.test.tsx` and `Backups.test.tsx` drive the existing timers with fakes. |

#### Not refactors: where this branch is ahead of the codebase

The reuse survey found several places where the branch's version is better than the one already in the repository: `CopyField`, `formatUntil`, the CLI escaping every string it prints from the server, `shown()` giving write errors context, and the mesh store refusing a database a later version wrote.
Conforming the new code down to the older pattern would be a regression, so none of these is in scope.
Spreading the better version to the older callers is separate work and is recorded as needing a card.

### Round 1 result

| package | product | tests | report and review |
| --- | --- | --- | --- |
| 1, the events seam | -143 | +3 | `p1-report.md`, `p1-review.md`: nothing above a nit |
| 2, grove | -284 | +13 | `p2-report.md`, `p2-review.md`: nothing above a nit |
| 3, the mesh process | -139 | +21 | `p3-report.md`, `p3-review.md`: nothing above a nit |
| 4, the CLI | -13 | +4 | `p4-report.md`, `p45-review.md` |
| 5, the console | -97 | -10 | `p5-report.md`, `p45-review.md` |

Over the branch, against the base, product code went from +19,963 / -1,681 to +19,685 / -1,999, and tests from +6,729 / -315 to +6,737 / -351.
That is 596 lines of product code and 28 of tests fewer, counted the same way before and after.

The estimates came to more, for three reasons that the next round's briefs should carry.
The surveys counted the lines that go and not the ones that come: a shared helper costs its signature, its doc and its imports.
Golden vectors and guard tests took back what the shared fixtures saved.
Several shared pieces of the console turned out to differ in looks or words, and were left apart.

Bugs found on the way, each fixed in its own commit: the mesh process took a request without the params its method defines (740cdaacf), a peer not trusted yet read as a device member (f06c27100), and a ticket stayed after its dialog was cancelled (c95c3fdbe).
Two older ones are recorded as needing a card.

### Round 2 triage

Three fresh surveys: `r2-altitude.md`, `r2-duplication.md`, `r2-structure.md`.
They found the code within about 5% of a from-scratch size, and what is worth doing comes to under 1% of it, so the survey is clean and the loop ends with the one small package below.

| entry | decision | lines | why |
| --- | --- | --- | --- |
| One pass for devices in `Statements::view`, run for signers and then members | Do | 15 | The two passes differ only by the step. The first round left the merge of all three, which is another matter. A model on 20,000 random cases covers it. |
| `encode_passed` taking bytes, used by `decode_passed`, by certificates and by two tests | Do | 28, 21 tests | The same head was written by hand in three places. |
| One reader of rows in the mesh store | Do | 20 | The same steps written five ways. |
| `SecretId` made by the `id!` macro | Done and reverted | 0 | The macro gives a form as text, and the wire formats spec gives a secret ID none. |
| The defaults of an invite given once | Do | 10 | |
| `request` in the daemon's mesh runtime folded into its one caller | Do | 8 | |
| `Statement::sign` through `sign_body` | Do | 7 | |
| `Set` with its own numbers in place of `index`; the mesh port check as a comparison | Do | 10 | |
| Test fixtures: `latest()`, `Signed::by`, the shared `identity`, one stand-in key store | Do | 35 tests | |
| A test of what the console's shared dialog hook does with a refusal; five misleading comments or names | Do | 0 | From the review of package 5 and the structure survey. |
| One `settle` for what follows a change in grove | Leave | 45 | It orders locks, closes connections and hands on departures at 31 call sites, and the departure of a device's only admitter has no test. The fault it would have cured is fixed by one line. |
| One keyed table for what grove saves | Leave | 200 | As in round 1. |
| A simpler review token | Leave | 28 | Its value would change. |
| One `refuse` in the operator interface server, one systemd manager helper, the ingress conflict keys, one read of the kernel's addresses | Leave | 43 | Mostly code older than this card, which only passes through it. |

Bugs, fixed apart: a secret that was ended stayed if the node stopped just then, and three retry loops of the mesh process went back to quick retries after each longest wait. Two older loops with the second fault are recorded as needing a card.

### Result

| measure | before the loop | after round 1 | at the end |
| --- | --- | --- | --- |
| product code, net of what the branch removed | 18,282 | 17,685 | 17,623 |
| tests, the same way | 6,414 | 6,408 | 6,413 |

The run on the card ended with the client's restart, before round 1 could be reported, so its rounds are recorded here alone.
