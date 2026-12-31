# Test cases: mesh and relays

Scenarios for the whole mesh, for the child cards to automate as they build the parts each one needs.
Scenarios that need a real firewall, site or phone are manual test cases on R10.

## Identity and connections

#F11 covers the protocol side of these in grove, and #L11 the runtime's side.

- [x] A node whose peers have rotated their mesh keys several times while it was away reconnects to them with no operator involved (verifies spec: MIDN)
- [x] A node that missed a stealth secret rotation returns under the former secret, and is given the new one (verifies spec: MCON)
- [x] A former stealth secret stops being accepted by itself once every trusted node holds the new one, and not while one is still away (verifies spec: MCON)
- [x] Two rotations made on either side of a partition settle on the same secret everywhere once it heals (verifies spec: MCON)
- [x] A former stealth secret stops being accepted once only dormant nodes lack the new one (verifies spec: MCON)
- [x] Ending a former secret stops every node that holds a later one accepting it, and a node that missed the new one returns with an invite as the same node (verifies spec: MCON)
- [x] A node connected to a peer announces itself afresh at least every 7 days (verifies spec: MCON)
- [x] A node restored from an old snapshot rejoins, and files no fault (verifies spec: MIDN)
- [ ] Two machines cloned with the same identity each file a fault, which clears once one of them has a new identity (verifies spec: MIDN)
- [x] A sender without the stealth secret gets no answer to any packet, including one with an unknown QUIC version and one with a short connection ID (verifies spec: MCON)
- [x] Packets recorded from two connections in the same mesh share nothing that two ordinary QUIC connections would not (verifies spec: MCON)
- [x] Two nodes that share a stronger algorithm use it, and refuse a connection that offers only a weaker one (verifies spec: MIDN)
- [x] A peer that claims a higher counter without a statement signed by the node's own key is disregarded (verifies spec: MIDN)
- [x] A connection offering no post-quantum key exchange is refused (verifies spec: MCON)
- [ ] A peer whose address answers while its mesh port does not gives a fault naming the port to allow (verifies spec: MCON)
- [x] A central server that announces a DNS name and then changes address is found again by facilities that knew only the old one (verifies spec: MCON)
- [x] With DNS down, a peer known by both a name and an address is reached at the address (verifies spec: MCON)
- [ ] A learned address that answers while its mesh port does not gives no fault (verifies spec: MCON)
- [ ] Hosts on a private network with no internet, DNS or Canopy join by ticket, find each other again after a restart, and relay for one another (verifies spec: MESH)
- [ ] A host behind address translation announces the address a peer sees it at, and a host that joined through another reaches it there (verifies spec: MCON)
- [x] A learned address that nothing has seen for 24 hours is no longer announced (verifies spec: MCON)
- [x] A ticket carries every address its host announces, and any its operator adds (verifies spec: MJN)
- [x] Installing or upgrading the package adds a ufw rule for UDP 6374 on every interface, leaves an operator's deny of the same traffic alone, and removing the package deletes only its own rule (verifies spec: DEB)

## Joining

- [ ] A link admits one node, once, and only at the signer it names (verifies spec: MJN)
- [ ] Every link comes with a PIN of its own, which isn't in the link, and joining without it is refused (verifies spec: MJN)
- [ ] A link is cancelled after too many wrong PINs, and the right one no longer works (verifies spec: MJN)
- [ ] The invite page makes no request that holds any part of the invite (verifies spec: MJN)
- [ ] Fetching a link's URL does not use it up (verifies spec: MJN)
- [ ] The secret of a used, cancelled or expired invite gets no answer (verifies spec: MJN)
- [ ] A device signer's link can admit neither a signer nor a host node, including when a host signer redeems it (verifies spec: MJN)
- [ ] Removing a device signer cancels the links that host signers hold for it (verifies spec: MJN)
- [ ] Two meshes of several hosts and devices each become one when a host of each joins by ticket, whichever side issued it, and nobody else does anything (verifies spec: MJN, MTRU)
- [ ] Two hosts whose meshes are of different environments refuse to join, including where neither host is enrolled itself and there is no internet (verifies spec: MJN)
- [ ] Two meshes that have the same environment's Canopy node, or where only one has any, join (verifies spec: MJN)
- [ ] A host whose mesh comes to have two environments' Canopy nodes files a fault naming both, and does not redeem a ticket from Canopy for the second (verifies spec: MJN, FLT)
- [ ] Joining two meshes that each have other hosts waits for the redeeming operator to confirm, showing only the hosts it does not already trust (verifies spec: MJN)
- [ ] A lone host's joining asks nothing, and nor does a host redeeming a ticket from its own mesh, or from a host whose mesh is only itself (verifies spec: MJN)
- [ ] A host that was away while two meshes joined still finds its peers under the former secret, and takes the current one (verifies spec: MJN, MCON)
- [ ] Two operators who rotate at once leave every node holding the same secret, and no node drops a former one that another still depends on (verifies spec: MCON)
- [x] A join cut off after the admission was signed finishes when the node tries again (verifies spec: MJN)
- [x] A host that leaves its mesh is back in a mesh of one under a new identity, and its departure means nothing in another mesh (verifies spec: MJN)
- [ ] A host in a mesh of one joins the Canopy node's mesh with no operator (verifies spec: MJN)
- [ ] A host that already has a mesh of several nodes brings all of it into the Canopy node's (verifies spec: MJN)
- [ ] A ticket from Canopy is refused to any node ID but the one its host reported (verifies spec: MJN)
- [ ] A host that joined through Canopy is a host signer, and can issue a ticket for another while Canopy cannot be reached (verifies spec: MJN)
- [ ] Two nodes on separate networks with no way in reach each other through the Canopy node, and a server nearby is chosen before it (verifies spec: MJN, MRLY)
- [ ] An invite link is redeemed at the Canopy node from another network, and at the issuing host where the Canopy node cannot be reached (verifies spec: MJN)
- [ ] An enrolled host that reaches Canopy's API but not its node holds a blocked port fault before it has ever joined, and one that is not enrolled holds none about a Canopy node in its mesh (verifies spec: MCON)
- [ ] Canopy relays nothing between two meshes it takes part in (verifies spec: MJN)
- [ ] After every host signer of a mesh is lost, a new host enrolled in Canopy joins that mesh, and a device from before trusts it without joining again (verifies spec: MJN)
- [ ] The Canopy node refuses a node that a host it trusts has removed, confirmed or not (verifies spec: MJN)
- [ ] The Canopy node leaves a mesh once every host in it has departed, and stays in one whose hosts are only unreachable (verifies spec: MJN)
- [ ] An enrolled host away for a rotation gets the new secret through a ticket from Canopy with no operator (verifies spec: MJN)
- [ ] A device connected to no host reaches a new server at a former one's address and trusts it through its admission (verifies spec: MCON)

- [x] A ticket made to last 30 days is redeemed after a week, and one made with no choice is refused after a day (verifies spec: MJN)
- [ ] Several people are enrolled in person one after another, each confirmed, with no code admitting two (verifies spec: MJN)
- [ ] A device in two meshes uses services in both, and neither mesh's nodes learn of the other (verifies spec: MIDN)

## Trust

- [x] For random small sets of statements, grove trusts the same nodes as the model does, in whatever order they arrive (verifies spec: MTRU)
- [x] A retired phone's holder cuts nobody off, and statements made with its key afterwards count for nothing (verifies spec: MTRU)
- [ ] Every host takes over from a retired signer, or one that has left, including what the host removing it had not heard of (verifies spec: MTRU)
- [ ] Taking over leaves out what the signer had no right to do, and nodes that are not trusted (verifies spec: MTRU)
- [ ] A phone that a retired signer had removed stays removed (verifies spec: MTRU)
- [x] When a signer is revoked, only what the operator kept counts, and a signer they did not keep is revoked with it (verifies spec: MTRU)
- [ ] The review lists every node a revoked signer let in, however deep, and one that joined by its invite link, and later marks any it first hears of afterwards (verifies spec: MTRU, UI)
- [x] Undoing a removal by a revoked signer has the device trusted again without joining again (verifies spec: MTRU)
- [x] A device signer's removal of another device signer or of a server is ignored by every node, whatever type it gives them (verifies spec: MTRU, MESH)
- [x] Two nodes that only admit each other are not trusted (verifies spec: MTRU)
- [ ] A phone admitted by another phone reaches a server it has never met (verifies spec: MTRU)
- [ ] A device signer with no server in reach removes a device member, shows that no server knows of it yet, and the removal spreads once it next meets one (verifies spec: MTRU)
- [x] A removal of a device applies at once, and closes its open connections (verifies spec: MTRU)
- [x] A removal of a host node waits on each host for an operator, so one compromised server cannot cut the others off (verifies spec: MTRU)
- [ ] A lone host that joins removes the servers its admitting host had removed, and asks about those that host had not (verifies spec: MJN)
- [x] A server that leaves takes down no server or device it had let in (verifies spec: MTRU)
- [ ] A server restored from a snapshot trusts nobody it had removed once a peer has told it so, and loses nobody else (verifies spec: MTRU)
- [x] A host that changes its primary identity trusts the same nodes as before (verifies spec: MIDN)
- [ ] A phone trusts a replacement server that any of its servers admits, while the server it follows is gone (verifies spec: MTRU)
- [ ] A phone whose followed server leaves, or goes dormant, follows another that no other server has removed, and loses no server by it (verifies spec: MTRU)
- [ ] A node unheard for 30 days goes dormant and is still trusted, and stops being dormant when a peer passes on a later announcement by it (verifies spec: MTRU)
- [ ] Two servers cut off from each other for more than 30 days reconnect by themselves (verifies spec: MTRU)
- [ ] A device unheard for 365 days is refused when it connects by itself, and trusted again once a peer passes on a later announcement by it. A host never is (verifies spec: MTRU)
- [ ] Moving a host's clock a year ahead makes no node dormant and stops trusting no device (verifies spec: MTRU)

## Services

- [ ] An app reaches a service on another host through a site service, with nothing in the app naming the mesh (verifies spec: MSVC)
- [ ] A container cannot reach a mesh address without a link, and a built-in service can be neither linked nor reached from a container (verifies spec: MSVC)
- [ ] A Canopy node finds and uses a host's built-in services and those open to every host node, and is neither told of nor let into one whose access leaves it out (verifies spec: MSVC, MJN)
- [ ] A device cannot use a built-in service, nor another device's service, directly or through a relay (verifies spec: MSVC)
- [ ] A site service with a link among its endpoints can't be exposed, and an exposed one can't be given a link (verifies spec: MSVC)
- [ ] A client is refused at once when the service at the far end is down (verifies spec: MSVC)
- [ ] The service sees the mesh address of the node that connected, including through a relay (verifies spec: MSVC)
- [ ] A UDP packet too large for one datagram still arrives (verifies spec: MSVC)
- [ ] Compressible traffic to an exposed service crosses the mesh compressed in both directions, and arrives unchanged (verifies spec: MSVC)
- [ ] Traffic that doesn't shrink stops being compressed, and a service with compression off is never compressed (verifies spec: MSVC)
- [ ] A small message on a compressed connection arrives at once, without waiting for more to follow it (verifies spec: MSVC)
- [ ] The connection log counts a compressed connection's bytes as the app sent them (verifies spec: MSVC)
- [ ] A service search during a partition names the nodes that could not be asked (verifies spec: MSVC)
- [ ] The connection log records accepted and refused connections, and nothing of their contents (verifies spec: MSVC)
- [ ] A transfer over the mesh carries on through an upgrade of the daemon (verifies spec: MESH)

## Connections on demand

- [ ] A device with nothing to send closes its connection after 5 minutes, and opens one again as soon as an app uses a service (verifies spec: MCON)
- [x] Hosts do not go on trying to reach devices that are not connected (verifies spec: MCON)
- [x] A connection closed for being out of use is not opened again until it is needed, files no fault, and does not show the peer as out of reach (verifies spec: MCON, UI)
- [ ] A host does not close its last path to another host, and a host behind address translation stays reachable through a relay that has let other connections go (verifies spec: MCON)
- [x] A node that is stopping says so, and its peers connect again without waiting for a time-out (verifies spec: MCON)
- [ ] An app connection begun just as the other end closes an idle connection is begun again on a new one (verifies spec: MCON)
- [ ] Two nodes that already hold the same statements send about as much on connecting in a mesh of 1,000 nodes as in one of ten (verifies spec: MCON)

## Relaying

- [x] A host with no route to another reaches it through one peer, and through several (verifies spec: MRLY)
- [x] A relay cannot read or change what it carries (verifies spec: MRLY)
- [ ] A relay reports each pair of nodes it carries traffic between, with the rate and amount, and a path held only as a backup shows as one (verifies spec: MRLY)
- [ ] A path through servers is used ahead of one through a device, and a device on mobile data does not relay unless its holder allows it (verifies spec: MRLY)
- [ ] A live transfer moves to a relay within about a second of the direct path failing, and moves back when it returns (verifies spec: MRLY)
- [ ] Nested transfers run for hours over lossy links without stalling (verifies spec: MRLY)
- [ ] A host with no route to Canopy stays live in it by reaching the Canopy node through a peer, and the peer cannot read the calls (verifies spec: CNPY)
- [ ] A journal reaches Canopy through a peer after the host it is from has gone for good (verifies spec: MSVC)

## Console

- [ ] The QR code shown for an invite link holds that same link, without the PIN (verifies spec: UI)
- [x] The Mesh page lists a pair of nodes once this host starts relaying for them, and drops it once the path closes (verifies spec: UI)
- [ ] Ending a former secret first lists the nodes that would need a new invite, and needs dangerous mode (verifies spec: UI)
- [ ] A host member's Mesh page offers no invites, and removes nodes for that host alone (verifies spec: UI)
- [ ] A request awaiting confirmation shows above everything else, and confirming or dismissing it needs dangerous mode (verifies spec: UI)
