# Test cases: messages that later versions can add to

Each is covered by an automated test, mostly in `crates/grove`.

## Requests, answers and queries

- [x] Each map reads the same as it is written, in the bytes the spec gives, with each optional field given and left out (verifies spec: MWIR#connection-requests, MWIR#service-queries, MWIR#paths-through-relays, MWIR#routes, MWIR#held-statements)
- [x] A field with an unknown key of 0 or more is ignored in each of them (verifies spec: MWIR#unknown-fields)
- [x] A request to connect with an unknown negative key is answered 4, whether or not the service is there, and is in the connection log (verifies spec: MWIR#unknown-fields)
- [x] A request for a path with one is answered 6, by the first node to read it (verifies spec: MWIR#unknown-fields)
- [x] An admission request with one, or with a host or an environment that can't be read, is refused with 6, and the ticket can still be used (verifies spec: MWIR#admission-request)
- [x] A service, a route or an array item that can't be read costs that one alone, other than in the arrays the spec lists (verifies spec: MWIR#unknown-items)
- [x] A connection for UDP stays open when something follows the answer on its stream (verifies spec: MWIR#udp-connections)

## Paths through relays

- [x] A request with a field and a use that the relay doesn't know reaches the far end in the same bytes, and the answer comes back in the same bytes (verifies spec: MWIR#paths-through-relays)
- [x] Changes of use, and maps sent back from the far end, pass through unchanged, and a use that isn't known counts as in use (verifies spec: MWIR#paths-through-relays)
- [x] The far end opens a path for a use it doesn't know, and keeps it open through what it makes nothing of (verifies spec: MWIR#paths-through-relays)
- [x] A relay passes on a packet whatever its first byte is (verifies spec: MWIR#relayed-packets)

## Streams

- [x] A refused stream is reset with 0, 1 or 2 by why, and the connection goes on (verifies spec: MWIR#streams)
- [x] A statement stream or a stream of routes that is refused is opened again after a wait that doubles, and isn't after code 1 (verifies spec: MWIR#streams)
- [x] A statement stream goes on in another before more signers than one may name (verifies spec: MWIR#statement-streams)
- [x] A signer's key counts for the rest of the stream when the statement beside it can't be read (verifies spec: MWIR#statement-streams)

## Statements

- [x] Two nodes that hold the same statements, some of kinds and with limits they don't know, send each other none of them (verifies spec: MWIR#held-statements)
- [x] Four connected nodes given more of an unknown kind than they keep settle on the same ones and stop sending (verifies spec: MWIR#unknown-kinds)
- [x] A statement of 1,000,000 bytes reaches a third node, along with its signer's key (verifies spec: MWIR#signed-statements)
- [x] A signer revoked in a statement that is limited, or that has a limited admission, isn't trusted (verifies spec: MWIR#membership-statements)
- [x] A node handed its own statement with a mesh key it can't use, or with a limit, raises its counter (verifies spec: MWIR#counter-refusals)
- [x] A node let in by a later version in a way that can't be read is listed as unread, is counted before a former secret goes, and can be removed (verifies spec: MTRU#unread-node)

## Versions that don't work together

- [x] Each cause of a mismatch ends the handshake with one of the three alerts, whichever end opened the connection, and another node at the address doesn't (verifies spec: MWIR#versions-that-do-not-work-together)
- [x] The node that was trying to reach the other shows it as incompatible until the other next takes a connection (verifies spec: MSHM#listing-nodes)
- [x] An admission given up over something unknown closes with code 4, and the operator is told that the versions don't work together (verifies spec: MSHM#joining)
- [x] A ticket of a later form, or that this version can't make out, says that this host has to be upgraded (verifies spec: MSHM#joining)
- [x] A beacon longer than 46 bytes is read and answered with one of 46 (verifies spec: MWIR#beacon-answers)
- [x] The fault for a blocked port names a version as a possible cause (verifies spec: MCON#blocked-port)
- [x] The web console and the CLI show unread and incompatible nodes, and the removal of an unread one (verifies spec: UI, CLI)
- [x] No decoder panics or reads back something other than what it wrote, whatever it is given (fuzzed)
