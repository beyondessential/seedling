# Test cases: mesh and relays

Scenarios for the whole mesh, for the child cards to automate as they build the parts each one needs.
Scenarios that need a real firewall, site or phone are manual test cases on R10.

## Identity and connections

#F11 covers the protocol side of all of these in grove. The three left open need the runtime to file and clear faults, which comes with the membership card.

- [x] A node whose peers have rotated their mesh keys several times while it was away reconnects to them with no operator involved (verifies spec: MIDN)
- [x] A node that missed a stealth secret rotation returns under the former secret, and is given the new one (verifies spec: MCON)
- [x] A former stealth secret stops being accepted by itself once every trusted node holds the new one, and not while one is still away (verifies spec: MCON)
- [x] Two rotations made on either side of a partition settle on the same secret everywhere once it heals (verifies spec: MCON)
- [ ] A former stealth secret stops being accepted once only dormant nodes lack the new one (verifies spec: MCON)
- [ ] Ending a former secret stops every node that holds a later one accepting it, and a node that missed the new one returns with an invite as the same node (verifies spec: MCON)
- [ ] A node connected to a peer announces itself afresh at least every 7 days (verifies spec: MCON)
- [ ] A node restored from an old snapshot rejoins, and files no fault (verifies spec: MIDN)
- [ ] Two machines cloned with the same identity each file a fault, which clears once one of them has a new identity (verifies spec: MIDN)
- [x] A sender without the stealth secret gets no answer to any packet, including one with an unknown QUIC version and one with a short connection ID (verifies spec: MCON)
- [x] Packets recorded from two connections in the same mesh share nothing that two ordinary QUIC connections would not (verifies spec: MCON)
- [x] Two nodes that share a stronger algorithm use it, and refuse a connection that offers only a weaker one (verifies spec: MIDN)
- [x] A peer that claims a higher counter without a statement signed by the node's own key is disregarded (verifies spec: MIDN)
- [x] A connection offering no post-quantum key exchange is refused (verifies spec: MCON)
- [ ] A peer whose address answers while its mesh port does not gives a fault naming the port to allow (verifies spec: MCON)
- [ ] A central server that announces a DNS name and then changes address is found again by facilities that knew only the old one (verifies spec: MCON)
- [ ] With DNS down, a peer known by both a name and an address is reached at the address (verifies spec: MCON)
- [ ] A learned address that answers while its mesh port does not gives no fault (verifies spec: MCON)
- [ ] Hosts on a private network with no internet, DNS or Canopy join by ticket, find each other again after a restart, and relay for one another (verifies spec: MESH)
- [ ] A host behind address translation announces the address a peer sees it at, and a host that joined through another reaches it there (verifies spec: MCON)
- [ ] A learned address that nothing has seen for 24 hours is no longer announced (verifies spec: MCON)
- [ ] A ticket carries every address its host announces, and any its operator adds (verifies spec: MJN)
- [ ] Installing or upgrading the package adds a ufw rule for UDP 6374 on every interface, leaves an operator's deny of the same traffic alone, and removing the package deletes only its own rule (verifies spec: DEB)

## Joining

- [ ] A link admits one node, once, and only at the signer it names (verifies spec: MJN)
- [ ] Every link comes with a PIN of its own, which isn't in the link, and joining without it is refused (verifies spec: MJN)
- [ ] A link is cancelled after too many wrong PINs, and the right one no longer works (verifies spec: MJN)
- [ ] The invite page makes no request that holds any part of the invite (verifies spec: MJN)
- [ ] Fetching a link's URL does not use it up (verifies spec: MJN)
- [ ] The secret of a used, cancelled or expired invite gets no answer (verifies spec: MJN)
- [ ] A device signer's link can admit neither a signer nor a host node, including when a host signer redeems it (verifies spec: MJN)
- [ ] Distrusting a device signer cancels the links that host signers hold for it (verifies spec: MJN)
- [ ] Two hosts settle on the right mesh for each row of the joining table, and two meshes of several nodes are refused (verifies spec: MJN)
- [ ] A join cut off after the approval was signed finishes when the node tries again (verifies spec: MJN)
- [ ] A host that leaves its mesh is back in a mesh of one under a new identity, and its departure means nothing in another mesh (verifies spec: MJN)
- [ ] A host in a mesh of one joins the Canopy node's mesh with no operator (verifies spec: MJN)
- [ ] The Canopy node, while alone, joins the mesh of a host that already has several nodes, as a host signer (verifies spec: MJN)
- [ ] A ticket from Canopy is refused to any node ID but the one its host reported (verifies spec: MJN)
- [ ] A host that joined through Canopy is a host signer, and can issue a ticket for another while Canopy cannot be reached (verifies spec: MJN)
- [ ] Two nodes on separate networks with no way in reach each other through the Canopy node, and a server nearby is chosen before it (verifies spec: MJN, MRLY)
- [ ] An invite link is redeemed at the Canopy node from another network, and at the issuing host where the Canopy node cannot be reached (verifies spec: MJN)
- [ ] An enrolled host that reaches Canopy's API but not its node holds a blocked port fault before it has ever joined, and one that is not enrolled holds none about a Canopy node in its mesh (verifies spec: MCON)
- [ ] Canopy relays nothing between two meshes it takes part in (verifies spec: MJN)
- [ ] After every host signer of a mesh is lost, a new host enrolled in Canopy joins that mesh, and a device from before trusts it without joining again (verifies spec: MJN)
- [ ] The Canopy node refuses a node that a distrust entry it holds is against, confirmed or not (verifies spec: MJN)
- [ ] The Canopy node leaves a mesh once every host in it has departed, and stays in one whose hosts are only unreachable (verifies spec: MJN)
- [ ] An enrolled host away for a rotation gets the new secret through a ticket from Canopy with no operator (verifies spec: MJN)
- [ ] A device connected to no host reaches a new server at a former one's address and trusts it through its approvals (verifies spec: MCON)
- [ ] A device that has never joined presents a statement naming a mesh of its own, and the signer admits it regardless (verifies spec: MJN)

- [ ] A ticket made to last 30 days is redeemed after a week, and one made with no choice is refused after a day (verifies spec: MJN)
- [ ] Several people are enrolled in person one after another, each confirmed, with no code admitting two (verifies spec: MJN)
- [ ] A device in two meshes uses services in both, and neither mesh's nodes learn of the other (verifies spec: MIDN)

## Trust

- [ ] A distrusted signer's approvals stop counting, including those made by signers that only it had admitted (verifies spec: MTRU)
- [ ] A device admitted by a phone that is later distrusted keeps working with every server it has connected to (verifies spec: MTRU)
- [ ] A phone admitted by another phone reaches a server it has never met (verifies spec: MTRU)
- [ ] A node whose admitting signer is distrusted takes the signer of the entry as a trust root (verifies spec: MTRU)
- [ ] The approvals a departed signer listed still count, and any other made with its key does not (verifies spec: MTRU)
- [ ] A device signer's approval of a server as a device does not let it be distrusted as one (verifies spec: MESH)
- [ ] Two nodes that only approve each other are not trusted (verifies spec: MTRU)
- [ ] Once a signer is distrusted, only those of its distrust entries that the entry against it lists stay in force (verifies spec: MTRU)
- [ ] Two signers that distrust each other are both distrusted (verifies spec: MTRU)
- [ ] After a signer is distrusted, new signers approved with its key can remove no device, and raise no request about a host, on any node and in whatever order the statements arrive (verifies spec: MTRU)
- [ ] A device removed by a signer that a distrusted signer had let in stays removed, unless the person distrusting that signer chose otherwise in the review (verifies spec: MTRU)
- [ ] A device signer with no server in reach distrusts a device, and the entry spreads once it next meets a peer (verifies spec: MTRU)
- [ ] A distrust entry against a device applies at once, and closes its open connections (verifies spec: MTRU)
- [ ] A distrust entry against a host node waits on each host for an operator, so one compromised server cannot cut the others off (verifies spec: MTRU)
- [ ] A host that joins applies the entries against servers that its admitting signer applied, asks about those it had dismissed or not decided, and does not apply one the signer confirms after the admission (verifies spec: MTRU)
- [ ] A device signer's distrust entry against a host node is ignored by every node (verifies spec: MTRU)
- [ ] The confirmation for distrusting a signer lists every node it let in, including one that stays trusted through another signer and one that joined by its link (verifies spec: MTRU)

- [ ] A device signer distrusted with the approvals it made kept leaves everyone it let in trusted, and an approval made with its key afterwards does not count (verifies spec: MTRU)
- [ ] Where two entries against a signer keep different approvals, only those in both go on counting, and a host's operator is asked before a second entry cuts anyone off (verifies spec: MTRU)
- [ ] A device applies an entry against a server when its only other trust root is dormant and another host it trusts has applied it (verifies spec: MTRU)
- [ ] A node unheard for 30 days goes dormant and is still trusted, and stops being dormant when a peer passes on a later announcement by it (verifies spec: MTRU)
- [ ] Two servers cut off from each other for more than 30 days reconnect by themselves (verifies spec: MTRU)
- [ ] A host signer distrusts a device unheard for 365 days, keeping what it approved, and never does so to a host (verifies spec: MTRU)
- [ ] A device that only a cut-off facility has heard from is trusted again everywhere once the facility is back in reach (verifies spec: MTRU)
- [ ] Moving a host's clock a year ahead makes no node dormant and distrusts no device (verifies spec: MTRU)

## Services

- [ ] An app reaches a service on another host through a site service, with nothing in the app naming the mesh (verifies spec: MSVC)
- [ ] A container cannot reach a mesh address, or a built-in service, without a link (verifies spec: MSVC)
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
- [ ] Hosts do not go on trying to reach devices that are not connected (verifies spec: MCON)
- [ ] A connection closed for being out of use is not opened again until it is needed, files no fault, and does not show the peer as out of reach (verifies spec: MCON, UI)
- [ ] A host does not close its last path to another host, and a host behind address translation stays reachable through a relay that has let other connections go (verifies spec: MCON)
- [ ] A node that is stopping says so, and its peers connect again without waiting for a time-out (verifies spec: MCON)
- [ ] An app connection begun just as the other end closes an idle connection is begun again on a new one (verifies spec: MCON)
- [ ] Two nodes that already hold the same statements send about as much on connecting in a mesh of 1,000 nodes as in one of ten (verifies spec: MCON)

## Relaying

- [ ] A host with no route to another reaches it through one peer, and through several (verifies spec: MRLY)
- [ ] A relay cannot read or change what it carries (verifies spec: MRLY)
- [ ] A relay reports each pair of nodes it carries traffic between, with the rate and amount, and a path held only as a backup shows as one (verifies spec: MRLY)
- [ ] A path through servers is used ahead of one through a device, and a device on mobile data does not relay unless its holder allows it (verifies spec: MRLY)
- [ ] A live transfer moves to a relay within about a second of the direct path failing, and moves back when it returns (verifies spec: MRLY)
- [ ] Nested transfers run for hours over lossy links without stalling (verifies spec: MRLY)
- [ ] A host with no route to Canopy stays live in it by reaching the Canopy node through a peer, and the peer cannot read the calls (verifies spec: CNPY)
- [ ] A journal reaches Canopy through a peer after the host it is from has gone for good (verifies spec: MSVC)

## Splitting and merging

- [ ] The halves of a split mesh do not reconnect (verifies spec: MSPL)
- [ ] A node that was offline during a split or a merge is handed the statement when it returns, and moves once its operator confirms (verifies spec: MSPL)
- [ ] A merge signed by a host signer on only one side is refused (verifies spec: MSPL)
- [ ] A host whose mesh holds only itself and devices is refused by ticket into a mesh of several nodes, and merges into it with its devices still trusted (verifies spec: MJN, MSPL)

## Console

- [ ] The QR code shown for an invite link holds that same link, without the PIN (verifies spec: UI)
- [ ] The Mesh page lists a pair of nodes once this host starts relaying for them, and drops it once the path closes (verifies spec: UI)
- [ ] Ending a former secret first lists the nodes that would need a new invite, and needs dangerous mode (verifies spec: UI)
- [ ] A host member's Mesh page offers no invites and no distrusting (verifies spec: UI)
- [ ] A request awaiting confirmation shows above everything else, and confirming or dismissing it needs dangerous mode (verifies spec: UI)
