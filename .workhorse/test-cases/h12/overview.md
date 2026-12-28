# Test cases: the host's tailnet left out of the mesh

## Finding the interfaces (verifies spec: LINUX, MPRC)

- [x] An interface with an address in a network told is excluded with all its addresses, and so are the ports of such a bridge, the translator's link and the mesh link device. Loopback is not
- [x] The tailnet's interface is excluded by the addresses told, while an uplink with a carrier's `100.64.0.0/10` address is kept
- [x] A route lookup gives an interface, no route or an error, as three answers
- [x] The last tailnet addresses stand through a failed poll, an unreadable answer and a new process, and are replaced or cleared by a definite answer
- [x] The mesh process is told the container networks and the tailnet addresses in one list, and nothing at all while the stored addresses can't be read

## Trying peers (verifies spec: MCON)

- [x] An address by an excluded interface gets no packet, the peer is listed as left out, and giving the address has it tried
- [x] A peer's LAN address that is routed by an excluded interface is left out too
- [x] A DNS name that leads there is left out when announced, and tried when given
- [x] An address whose route can't be looked up is tried, and judged once the lookup works
- [x] A ticket whose only address is left out reaches nobody and says which was not tried

## Announcing and learning (verifies spec: MWIR, MCON)

- [x] An address stops being announced when its interface becomes excluded, comes back after, and never goes into a ticket
- [x] Nothing is learned over an excluded interface, even at an address that was given
- [x] A mesh process with an excluded network doesn't announce its address there

## Excluded connections (verifies spec: MPRC, FLT)

- [x] A connection becomes excluded while it is open, stays open, and stops being excluded once its address is given, with any port
- [x] A given name keeps a connection from being called excluded, for a while where the name can't be looked up yet
- [x] A connection by another interface takes over, and the excluded one closes
- [x] An excluded connection that carries an app's connection stays open, and new ones go by the other
- [x] An excluded connection doesn't hide a blocked port, and an address left out doesn't count as silent
- [x] `mesh_connection_excluded` is raised for the peer with its address, and cleared

## Requests and the CLI (verifies spec: MSHM, CLI)

- [x] The host's own excluded address is refused for a ticket and for a peer, saying that the mesh doesn't use its interface, and a peer's address there is taken
- [x] An invite with nowhere to go says that an address can be given or a name announced
- [x] A join that reached nobody names the addresses left out apart from those tried
- [x] `mesh nodes` marks both kinds of node, and prints the command that keeps the addresses given before
