# Test cases: hidden, encrypted connections between two mesh nodes

Every scenario runs against the protocol crate, with an in-memory network and a stand-in for the trust list unless it says otherwise.
Filing faults, keeping state on disk and the real trust list belong to later cards.

## Hiding

- [x] A sender without the stealth secret gets no answer to ordinary QUIC, an unknown version, a short connection ID, random bytes, a wrong secret, or a packet sent again after its connection has ended (verifies spec: MCON)
- [x] A recorded first packet gets no answer with any one of its bits flipped (verifies spec: MWIR)
- [x] Packets recorded from two connections in the same mesh share nothing that two ordinary QUIC connections would not (verifies spec: MCON)
- [x] The first packets can't be read without the stealth secret (verifies spec: MCON)
- [x] No node ID or mesh ID appears outside encryption (verifies spec: MWIR)
- [x] The values derived from a stealth secret match those worked out by another implementation (verifies spec: MWIR)

## Opening a connection

- [x] Two nodes that trust each other connect, with X25519MLKEM768, the protocol's identifier and no server name (verifies spec: MCON)
- [x] A handshake is broken off when it has no post-quantum key exchange, no matching identifier, or no certificate (verifies spec: MCON)
- [x] A handshake that does not finish is given up after 30 seconds (verifies spec: MWIR)
- [x] A node that holds the secret and is not trusted is refused by either end (verifies spec: MWIR)
- [x] A node is refused while it can't be told who is trusted, and connections already open are kept (verifies spec: MWIR)
- [x] A connection is closed when its node stops being trusted, and others are kept (verifies spec: MTRU)
- [x] A caller that wants one node refuses another that answers in its place (verifies spec: MWIR)
- [x] A node of another mesh is refused (verifies spec: MWIR)
- [x] A node that has not joined a mesh connects under an invite's secret, and answers nobody (verifies spec: MCON)
- [x] A host answers as each of its identities, and calls as its primary one (verifies spec: MIDN)
- [x] Two nodes that share a stronger algorithm use it, and refuse a connection that offers only a weaker one (verifies spec: MIDN)
- [x] Two nodes connect and rotate their secret over UDP on the loopback address (verifies spec: MWIR)

## Mesh keys and counters

- [x] Mesh keys are replaced at each start, and within 45 days without anyone asking, and a peer connects afterwards (verifies spec: MIDN)
- [x] A node whose peer has replaced its mesh keys several times while it was away returns by itself (verifies spec: MIDN)
- [x] A node restored from an old snapshot reconnects, whichever end opens the connection, and reports no shared identity (verifies spec: MIDN)
- [x] Two nodes restored together from old snapshots reconnect (verifies spec: MIDN)
- [x] Two machines cloned with the same identity each report that it is shared (verifies spec: MIDN)
- [x] A claim about a counter that is not signed by the node's own key is disregarded (verifies spec: MIDN)

## Changing the stealth secret

- [x] A rotation reaches every node, and the former secret stops being accepted by itself once all of them hold the new one (verifies spec: MCON)
- [x] A former secret is kept while a node is away (verifies spec: MCON)
- [x] A node that missed a rotation returns under the former secret, and is given the new one (verifies spec: MCON)
- [x] Two rotations made on either side of a partition settle on the same secret everywhere (verifies spec: MCON)
- [x] A secret signed by anyone but a host signer is disregarded (verifies spec: MCON)
- [x] A transfer carries on through a rotation and the retiring of the secret its connection opened under (verifies spec: MWIR)
- [x] A list of retired secrets counts only when a signer sends it to a member (verifies spec: MWIR)

## What nodes send each other

- [x] A statement altered anywhere is disregarded (verifies spec: MWIR)
- [x] One bad statement on a stream does not stop the rest (verifies spec: MWIR)
- [x] A stream of an unknown kind is refused, and the connection goes on (verifies spec: MWIR)
- [x] A field that is not known is ignored or limits the statement, by its sign (verifies spec: MWIR)
- [x] Addresses reach nodes that are not connected to the one they are for (verifies spec: MCON)
- [x] Nothing that another node sends makes a decoder panic, as fuzzing finds it (verifies spec: MWIR)

## Keeping keys

- [x] State that can't be read is an error, and never taken as empty
- [x] A key that is missing or can't be unsealed is reported, and none is made in its place (verifies spec: MIDN)
- [x] An identity key keeps its bytes when it is sealed, unsealed and moved from one form to the other (verifies spec: MIDN)
