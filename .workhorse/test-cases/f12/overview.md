# Test cases: services linked between Seedlings over the mesh

Scenarios for what this card builds, for the tests that cover them.
What needs two real hosts, a partner's network or a real Tamanu is a manual test case on the card.

## Traffic

- [x] An app reaches a service outside a peer through a link, and gets nowhere without one (verifies spec: MSVC)
- [x] A client is connected only once the target has accepted, and is refused at once where it refuses (verifies spec: MSVC)
- [x] A connection whose target is out of reach, or whose client gives up, ends at both nodes (verifies spec: MSVC)
- [x] Each direction of a TCP connection ends by itself, and a reset at one end is a reset at the other (verifies spec: MSVC)
- [x] An app's service sees the mesh address of the node that connected (verifies spec: MSVC)
- [x] UDP packets go both ways, those too large for one datagram included, and the connection closes after 2 quiet minutes (verifies spec: MSVC)
- [x] An echo request to a node's mesh address is answered, and no other ICMP is (verifies spec: MSVC)
- [x] Targets that have stalled hold up no other connection (verifies spec: MWIR)
- [x] A connection goes on through a change of mesh keys, and one that carries a service is not closed for being a second to the same host (verifies spec: MCON)
- [x] A request that a lost mesh connection carried is made again over the next (verifies spec: MSVC)
- [x] Traffic to an app's service goes to its pods in turn (verifies spec: MSVC)

## Compression

- [x] Traffic that shrinks is sent compressed and arrives unchanged, and a service with compression off sends it as it is (verifies spec: MSVC)
- [x] Traffic that does not shrink goes as it is, and is soon given up on (verifies spec: MSVC)
- [x] Each part that is sent can be read without waiting for more (verifies spec: MSVC)
- [x] A few bytes that would expand to a great many are let out bit by bit, and a block that breaks the rules is refused (verifies spec: MWIR)
- [x] The log counts a compressed connection's bytes as the app sent them (verifies spec: MSVC)

## Access

- [x] A node is refused in the same words whether there is no such service or it may not use it (verifies spec: MSVC)
- [x] A node is told only of the services it can use (verifies spec: MSVC)
- [x] A device never uses another device's service, whatever its access says (verifies spec: MSVC, MESH)
- [x] Losing access, the service being taken away, and the node no longer being trusted each close its connections at once, and leave those of others (verifies spec: MSVC)
- [x] A new service is exposed to nobody until that is said (verifies spec: MSVC)
- [x] A host that leaves its mesh exposes nothing (verifies spec: MSVC)

## Exposing and linking

- [x] A service shares neither its name nor its port with another, and is refused without a target (verifies spec: MSVC, MSHM)
- [x] A site service with a link cannot be exposed, and an exposed one takes no link and cannot be deleted (verifies spec: MSVC, SITE)
- [x] An exposed service whose target goes missing is kept, refuses connections, and holds a fault until the target is back (verifies spec: MSVC, FLT)
- [x] A link that the peer refuses holds a fault, which clears once the peer accepts a connection or offers the service when asked (verifies spec: MSVC, FLT)
- [x] A site service with several ports on one server is one hop of the route to it (verifies spec: SITE)
- [x] A link goes to the node recorded with it and only while that is trusted, whatever its name comes to mean (verifies spec: SITE)
- [x] The mesh process goes on by what it was last told while the services cannot be read (verifies spec: MPRC, FLT)

## The packet filter

- [x] The kernel passes packets to or from mesh addresses only for a link, an exposed service or the mesh link endpoint, whether they come from a pod, the host or the network (verifies spec: INFRA)
- [x] The mesh link endpoint accepts a connection and closes it without a word (verifies spec: INFRA)
- [x] Three failed checks of the mesh link endpoint hold a fault that says whether the mesh process is listening (verifies spec: INFRA, FLT)
- [x] The package adds both rules for forwarded traffic to ufw, leaves an operator's deny alone, and removes only its own (verifies spec: DEB)

## The connection log

- [x] A connection is in the log from when it opens, and has its end and volume once it closes (verifies spec: MSVC)
- [x] Connections open when the mesh process was killed are lost, with no time of closing (verifies spec: MSVC)
- [x] Refusals alike within a minute share an entry (verifies spec: MSVC)
- [x] An entry is kept for 90 days, or for 7 once a backup holds it (verifies spec: MSVC)
- [x] Entries go for want of space in the order they are to: backed up, then refused, then the others, the oldest first (verifies spec: MSVC)
- [x] What happens while the log cannot be written is written once it can be, and traffic goes on (verifies spec: MSVC)
- [x] A damaged log is left as it is, and a new one begins once it is moved away (verifies spec: MPRC)
- [x] Entries are marked as backed up only once a snapshot that holds them has succeeded (verifies spec: BKP)
- [x] A listing meets every condition it is given, and can be read while the node cannot run (verifies spec: MSHM)
- [x] An export holds every entry that is asked for, as CSV that no spreadsheet runs (verifies spec: MSHM)

## The console and the command line

- [x] A service is exposed, linked to from a peer and searched for in the log, from the console (verifies spec: UI)
- [x] A target that is missing and a list that could not be read are each shown as such (verifies spec: UI)
- [x] Taking a service away asks first, on the console and the command line (verifies spec: UI, CLI)
- [x] A link is shown by its node, and by its mesh name where the mesh cannot be read (verifies spec: UI)
