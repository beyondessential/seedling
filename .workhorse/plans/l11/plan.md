# Plan: mesh membership, with Seedlings joining by ticket

R10's mesh specs hold the behaviour. This card adds what they left open: the formats in Mesh wire formats (MWIR), how the runtime directs the mesh process (MPRC), and the operator's side in Mesh management (MSHM). There's no build checklist yet.

## Notes from drafting the specs

- **Approvals are large.** An ML-DSA-65 signature is 3,309 bytes, and every signer approves every node it meets. Twenty servers and a thousand devices would hold up to about 20,000 approvals, or some 68 MB. Grove sends everything it holds on each connection today, so MWIR has each end say first what it already holds, as 16 bytes of each statement's ID.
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
- **The held statements list starts with a number, not a boolean,** so that a node can ask for the other end's approvals alone.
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
- [x] A host's address behind address translation goes only in its tickets, and is not announced. R10 answered otherwise: a host learns its addresses from peers by QUIC address discovery and from Canopy, announces them marked as learned (at most 8, dropped after 24 hours unseen), and a ticket carries every announced address with any the operator adds first. MWIR, MPRC and MSHM follow MCON's learned addresses. Asking Canopy belongs to R10's Canopy joining card, so MPRC only leaves room for the runtime to pass those addresses on. `noq` has address discovery off by default, so the mesh process turns it on for host nodes
- [x] Beacons are sent only for trusted host nodes last reached on one of the node's local networks, or for every trusted host node while connected to none, and never for devices. R10 narrowed the assumption to this, in MCON
- [x] "Join with a ticket" sits beside "New invite" once the mesh has several nodes. R10 agreed and added the button to its Mesh mockup; its dialog, and the warning on a ticket from a host that is alone, follow this card's two mockups
- [x] The primary identity signs approvals, distrust entries, confirmations and new stealth secrets, and its node type decides what the operator may ask for. R10 agreed, and its identity spec now says so; MWIR and MSHM already match. A host member with a further identity admitted as a host signer signs as one only once that identity is primary
- [x] A second distrust entry against a node the host already distrusts waits for its own confirmation. R10 answered otherwise: the host applies it without asking, unless it would bring back into force an entry by that node that the host doesn't apply. MTRU now says so, and MSHM's review shows which entries those are. The build has to work this out again when an operator's own entry is made while another's is pending, since the pending one may then need nobody
- [x] The Mesh page shows what is wrong while the mesh process is unreachable or unreadable, and offers to discard what can't be read. "New invite" shows the announced addresses and takes more. R10 agreed, and its console spec and New invite mockup now say so. This card has the mockups of the unreadable page and its confirmation; the unreachable page is the same alert with no Discard
- [x] A host in a mesh of one sends no beacons. R10 agreed, and MCON now says that it neither sends nor answers them
- [ ] A node that left while no peer was connected stays in the other hosts' lists as unreachable. Félix ruled out distrusting it, and R10 is asked whether a departure can be carried by hand or stated by another host signer
