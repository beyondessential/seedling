# Test cases: mesh membership, with Seedlings joining by ticket

Scenarios for what this card builds, taken from R10's list for the whole mesh and added to while building.
Links, PINs, devices' own behaviour, Canopy's node, relaying and services belong to other cards.
What needs a real host, site or TPM is a manual test case on the card.

## Identity and connections

- [x] A former stealth secret stops being accepted once only dormant nodes lack the new one (verifies spec: MCON)
- [x] Ending a former secret stops every node that holds a later one accepting it, and a node that missed the new one returns with a ticket as the same node (verifies spec: MCON)
- [x] A node connected to a peer announces itself afresh at least every 7 days (verifies spec: MCON)
- [x] A node restored from an old snapshot rejoins, and tells of no shared identity (verifies spec: MIDN)
- [x] Two machines cloned with the same identity each tell of it, for a day after they last saw the other (verifies spec: MIDN)
- [x] A host says which of the addresses others announce have not answered, for how long, and stops once one does (verifies spec: MCON)
- [x] A port is called blocked only where the machine at the address answers something else (verifies spec: MCON)
- [x] A server that announces a DNS name and then changes address is found again by one that knew only the old address (verifies spec: MCON)
- [x] A peer known by both a name and an address is reached at the address while the name finds nothing (verifies spec: MCON)
- [x] A learned address that nobody has seen for 24 hours is no longer announced (verifies spec: MCON)
- [x] A host behind address translation announces the address a peer sees it at, and a peer that cannot call it back knows so (verifies spec: MCON)
- [x] Hosts on a local network find each other by beacon, and a stranger's beacon gets no answer (verifies spec: MCON, MWIR)
- [x] A host keeps one connection to each other host, and never goes looking for a device (verifies spec: MCON)
- [x] A connection closed for being out of use is not opened again until it is needed, and the peer does not show as out of reach (verifies spec: MCON, UI)
- [x] A node that is stopping says so, and its peers connect again without waiting for a time-out (verifies spec: MCON)
- [x] Two nodes that hold the same statements send each other only summaries (verifies spec: MWIR)
- [x] A change of the host's addresses keeps the connections that still work (verifies spec: MPRC)
- [x] A server that replaces another is found at the old one's address, and one that was removed is refused there (verifies spec: MCON)

## Joining

- [x] A ticket admits one node while it lasts, and gets no answer once it is used, cancelled or expired (verifies spec: MJN)
- [x] A ticket lasts from 1 to 30 days, as its operator chooses (verifies spec: MJN)
- [x] A ticket carries every address its host announces, and any its operator adds (verifies spec: MJN)
- [x] Two meshes of several hosts become one when a host of each joins by ticket, whichever side issued it (verifies spec: MJN, MTRU)
- [x] Two hosts whose meshes are of different environments refuse to join (verifies spec: MJN)
- [x] A host whose mesh comes to have Canopy nodes of two environments says so, naming both (verifies spec: MJN, FLT)
- [x] Joining waits for the redeeming operator to agree where each side has other hosts, and does not for a lone host (verifies spec: MJN)
- [x] A join cut off at any point finishes when the node tries again (verifies spec: MJN)
- [x] A lone host that joins removes the servers its admitting host had removed (verifies spec: MJN)
- [x] A host that leaves is in a mesh of one under a new identity, and says who heard that it left (verifies spec: MJN, MSHM)
- [x] A departure cut off by the process being killed is seen through when it starts again (verifies spec: MSHM)

## Trust

- [x] For random small sets of statements, grove trusts the same nodes as the model does, in whatever order they arrive (verifies spec: MTRU)
- [x] A retired phone's holder cuts nobody off, and statements made with its key afterwards count for nothing (verifies spec: MTRU)
- [x] Every host takes over from a retired signer, or one that has left (verifies spec: MTRU)
- [x] When a signer is revoked, only what the operator kept counts, and a signer they did not keep is revoked with it (verifies spec: MTRU)
- [x] The review lists every node a revoked signer let in, however deep, and later marks any this host first hears of afterwards (verifies spec: MTRU, UI)
- [x] Undoing a removal by a revoked signer has the device trusted again without joining again (verifies spec: MTRU)
- [x] A device signer's removal of another device signer or of a server is ignored, whatever type it gives them (verifies spec: MTRU, MESH)
- [x] Two nodes that only admit each other are not trusted (verifies spec: MTRU)
- [x] A removal applies at once where it was made, and closes the removed node's connections (verifies spec: MTRU)
- [x] A removal of a host node waits on every other host for its own operator (verifies spec: MTRU)
- [x] A server that leaves takes down no server or device it had let in (verifies spec: MTRU)
- [x] A server restored from a snapshot takes over again once its own statements come back to it (verifies spec: MTRU)
- [x] A host that changes its primary identity trusts the same nodes as before (verifies spec: MIDN)
- [x] A node unheard for 30 days of this one's running time goes dormant and is still trusted, whatever the clock says (verifies spec: MTRU)
- [x] A dormant host is still tried every hour (verifies spec: MTRU)

## The mesh process and the daemon

- [x] The mesh goes on while the daemon is away, and each thing that happened is recorded once, whichever of the two dies in between (verifies spec: MPRC)
- [x] A host with a mesh on record that has lost its keys or state is not begun again until an operator discards it (verifies spec: MPRC)
- [x] The identity key and the state key change form along with the secret key (verifies spec: MIDN)
- [x] A mesh process that the daemon can direct is left running however old it is, and one that it cannot is replaced (verifies spec: MESH)
- [x] While the mesh process cannot be reached, the faults it holds stay and one more says so (verifies spec: FLT)
- [x] Installing or upgrading the package adds a ufw rule for UDP 6374 on every interface, leaves an operator's deny of the same traffic alone, and removing the package deletes only its own rule (verifies spec: DEB)

## Console and command line

- [x] Dropping the old stealth secret first names the nodes that would need a new invite, and needs dangerous mode (verifies spec: UI)
- [x] A host member's Mesh page offers no invites and no new secret (verifies spec: UI)
- [x] A removal awaiting this server's operator shows above everything else, and starts from what the first operator chose (verifies spec: UI, MTRU)
- [x] A ticket is shown once, and never listed (verifies spec: UI, MSHM)
- [x] A removal reviewed before the mesh changed is not made, and the operator looks again (verifies spec: MSHM)
- [x] The mesh commands change something only when told to, and say in words what would become of each node (verifies spec: CLI)
- [x] A description from another node cannot drive the terminal (verifies spec: CLI)
- [ ] A library replaced on the host beneath the mesh process is named wherever a newer version is shown, with the same offer to replace, and one that cannot be told is shown as unknown (verifies spec: STS, CLI, UI, MPRC)
