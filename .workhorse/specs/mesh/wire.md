---
id: MWIR
---

# Mesh wire formats

Applies to the bytes that [mesh nodes](overview.md#node) exchange: how keys and identifiers are written, how statements are signed, how a connection opens, and how every datagram is disguised.

## Borrowed terms

| term | meaning |
| --- | --- |
| SubjectPublicKeyInfo | the DER-encoded public key structure defined in [RFC 5280](https://www.rfc-editor.org/rfc/rfc5280) section 4.1 |
| signature scheme | the 16-bit number by which TLS 1.3 names a signature algorithm, as defined in [RFC 9846](https://www.rfc-editor.org/rfc/rfc9846) and registered with IANA |
| X.509 certificate, extension | the certificate structure, and the parts it can be extended with, as defined in [RFC 5280](https://www.rfc-editor.org/rfc/rfc5280) |
| ALPN identifier | an application protocol name negotiated in the TLS handshake, as defined in [RFC 7301](https://www.rfc-editor.org/rfc/rfc7301) |
| CBOR | the binary data format defined in [RFC 8949](https://www.rfc-editor.org/rfc/rfc8949) |
| deterministic encoding | the one encoding of a CBOR value that [RFC 8949](https://www.rfc-editor.org/rfc/rfc8949) section 4.2.1 allows |
| HKDF-SHA256 | the key derivation function defined in [RFC 5869](https://www.rfc-editor.org/rfc/rfc5869), used with SHA-256 |
| AES-256-CTR | AES with a 256-bit key in counter mode, as defined in [NIST SP 800-38A](https://csrc.nist.gov/pubs/sp/800/38/a/final), the counter being the whole 16-byte block as a big-endian number |
| connection ID, long header, short header, initial packet, version negotiation packet, retry packet, stateless reset | the parts of QUIC of those names, as defined in [RFC 9000](https://www.rfc-editor.org/rfc/rfc9000) |
| QUIC bit | the second-highest bit of a QUIC packet's first byte, as named in [RFC 9287](https://www.rfc-editor.org/rfc/rfc9287) |

## Terminology

### Signed statement

What a node says over the signature of its [identity key](identity.md#identity-key), in a form that any node can check whoever passed it on.

### Node certificate

The certificate by which a node carries its [mesh key statement](identity.md#mesh-key-statement) in the TLS handshake.

### Opener and acceptor

The opener is the node that opens a connection, and the acceptor is the node that receives it.

### Secret ID

A value that names a [stealth secret](connections.md#stealth-secret) without disclosing it.

## Keys and identifiers

Nodes MUST write these values in these forms:

| value | form in messages | form as text |
| --- | --- | --- |
| public key of any kind | its SubjectPublicKeyInfo | none |
| [node ID](identity.md#node-id) | the 32 bytes of the SHA-256 digest of the public identity key's SubjectPublicKeyInfo | 64 lowercase hexadecimal digits |
| [mesh ID](joining.md#mesh-id) | 16 bytes | 32 lowercase hexadecimal digits |
| stealth secret | 32 bytes | none |
| [secret ID](#secret-id) | 16 bytes, [derived from the secret](#keys-derived-from-a-stealth-secret) | none |
| algorithm | its signature scheme | none |

An ML-DSA key MUST be encoded as [RFC 9881](https://www.rfc-editor.org/rfc/rfc9881) specifies, and a P-384 key as [RFC 5480](https://www.rfc-editor.org/rfc/rfc5480) specifies with its point uncompressed.
A node MUST refuse a public key encoded in any other way.

> [!NOTE]
> A key with two accepted encodings would have two node IDs.
> The SubjectPublicKeyInfo names the algorithm, so keys of different algorithms never share a node ID.

## Algorithms

These are the algorithms a node can [accept](identity.md#algorithm-changes), strongest first:

| algorithm | signature scheme | used for |
| --- | --- | --- |
| ML-DSA-65 | `0x0905` | identity keys |
| ECDSA P-384 | `0x0503` | mesh keys |

A node MUST take an algorithm to be stronger than those below it in this table.
A node MUST disregard an algorithm it does not know in another node's list.
A node MUST hold a mesh key of every algorithm it says it accepts for mesh keys.

ML-DSA signatures MUST be made over the message itself, with an empty context string.

## Signed statements

A signed statement MUST be a CBOR array of two byte strings in deterministic encoding, the body and then the signature.
The body MUST itself be a CBOR map in deterministic encoding, whose keys are integers.
The signature MUST be made by the signer's identity key over the ASCII text `bes.grove/1 statement`, a zero byte and the body, in that order.

Every body MUST have these fields:

| key | field | type |
| --- | --- | --- |
| 1 | the kind of statement | unsigned integer |
| 2 | the mesh ID of the mesh the statement is about | byte string |
| 3 | the node ID of the signer | byte string |

The kinds are:

| kind | statement |
| --- | --- |
| 1 | [mesh key statement](#mesh-key-statements) |
| 2 | [stealth secret statement](#stealth-secret-statements) |
| 3 | [announcement](#announcements) |

A node MUST disregard a signed statement when any of these holds:

- it is not encoded as this section requires;
- it is of a kind the node does not know;
- it lacks a field its kind requires, or has one of the wrong type or length;
- the public key it is checked with does not have the node ID the statement gives for its signer;
- the signature does not verify.

A node that passes on a signed statement MUST pass on the bytes it received.

> [!NOTE]
> A statement gives only the node ID of its signer, and the public key to check it with travels [beside it](#statement-streams).

### Unknown fields

A node MUST accept a signed statement that has a field it does not know with a key of 0 or more, and MUST ignore the field.
A node MUST disregard a signed statement that has a field it does not know with a negative key, but MUST still keep it and pass it on wherever it would otherwise.
A field that changes what the rest of a statement means MUST be given a negative key.

> [!NOTE]
> Statements last for years and are read by nodes older and newer than the one that signed them.
> A field that only adds something can be missed safely, while one that limits a statement cannot.
> An older node cannot act on a statement so limited, and still has to carry it to newer ones.

### Mesh key statements

A [mesh key statement](identity.md#mesh-key-statement) MUST have these fields as well:

| key | field | type |
| --- | --- | --- |
| 4 | the [counter](identity.md#counters) | unsigned integer |
| 5 | the public mesh key | byte string |
| 6 | the algorithms the node accepts for mesh keys | array of unsigned integers |
| 7 | the algorithms the node accepts for identity keys | array of unsigned integers |

Each time a node raises its counter, it MUST raise it by an amount drawn at random from 1 to 65,536.
A node with several [certificates](#node-certificates) MUST sign their statements together, all with the same counter.

> [!NOTE]
> Two machines cloned from one another start from the same counter.
> Raising it by one on each would leave them with equal counters, which no peer refuses, and the clone would go unnoticed.

> [!NOTE]
> A peer remembers one highest counter for each node, so statements with different counters would have it refuse one certificate after seeing another.

### Stealth secret statements

A statement of a new stealth secret, made on a [rotation](connections.md#rotation), MUST have these fields as well:

| key | field | type |
| --- | --- | --- |
| 4 | the number of the secret | unsigned integer |
| 5 | the secret | byte string |

The stealth secret a mesh begins with has the number 0, and has no statement.

### Announcements

A node's announcement of its [addresses](connections.md#finding-peers), and of the latest stealth secret it holds, MUST have these fields as well:

| key | field | type |
| --- | --- | --- |
| 4 | the number of the announcement | array of two unsigned integers |
| 5 | the addresses | array of addresses |
| 6 | the number of the latest stealth secret the node holds | unsigned integer |
| 7 | the secret ID of that secret | byte string |

An address is an array of a byte string and an unsigned integer: the 4 bytes of an IPv4 address or the 16 bytes of an IPv6 address, and then the UDP port.
A node MUST NOT announce a loopback address, a link-local address or a [mesh address](addresses.md#mesh-address).

The first part of an announcement's number MUST be the counter of the node's newest mesh key statement, and the second MUST be higher than in any earlier announcement with the same first part.
Of two announcements, the higher is the one whose first part is higher, or whose second part is where the first parts are equal.

> [!NOTE]
> A node restored from an old snapshot has forgotten how far its numbers had gone.
> It is brought to a higher counter when it next connects, and its announcements then count again.

> [!NOTE]
> Two rotations made on either side of a partition have the same number, and the secret ID tells which of the two secrets a node holds.

## Keys derived from a stealth secret

A node MUST derive these values from a stealth secret with HKDF-SHA256, with an empty salt, the secret as the input keying material, and this info and length:

| value | info | length in bytes |
| --- | --- | --- |
| datagram key | the ASCII text `grove datagram` | 32 |
| initial connection ID | the ASCII text `grove initial`, then the connection ID the opener chose for the acceptor | 20 |
| secret ID | the ASCII text `grove secret id` | 16 |
| node tag | the ASCII text `grove node`, then a [node ID](identity.md#node-id), then 8 bytes that the opener draws at random | 12 |

## Datagram disguise

A node MUST disguise the payload of every UDP datagram that carries a mesh connection, a beacon or the answer to one.
To disguise a payload, a node MUST combine all of it but the last 16 bytes, by exclusive or, with the AES-256-CTR keystream under the datagram key of the stealth secret in use, with the last 16 bytes as the first counter block.
The last 16 bytes MUST be sent as they are.
A datagram that carries QUIC packets MUST end with the authentication tag of the last, with any padding inside the packets.
The same operation recovers the payload.

> [!NOTE]
> A QUIC packet ends in an authentication tag, which looks random and differs from one packet to the next, so the whole datagram does too.
> The disguise adds no bytes, which matters where traffic is [relayed](relaying.md) over links with little room to spare.
> It hides what the traffic is and protects nothing: the TLS connection inside does that.
> The size and timing of datagrams are not hidden.

A node MUST recover each datagram it receives under every stealth secret it [accepts](connections.md#stealth-secrets), until one gives a payload that this section allows.
A node MUST drop, without answering, a datagram that none does.

A recovered payload MUST be one of these:

- a QUIC version 1 packet with a long header, for a connection the node has open;
- a QUIC version 1 packet with a long header that [opens a connection](#first-packets);
- a QUIC packet with a short header, naming a connection ID the node issued for a connection it has open;
- a [beacon](connections.md#beacons) or the answer to one, in which the QUIC bit is clear.

A node MUST set the QUIC bit in every QUIC packet, and MUST NOT offer to receive packets without it.
Every connection ID a node issues MUST be at least 8 bytes long.

> [!NOTE]
> A node tells which secret a datagram came under by finding a connection ID of its own in it, which a very short one would match by chance.

### Choice of stealth secret

Until a handshake has finished, the opener MUST disguise its datagrams under the stealth secret it is trying, and the acceptor MUST answer under the one that recovered them.
On an open connection between two nodes of one mesh, each end MUST disguise its datagrams under the latest of the mesh's stealth secrets that it knows the other to hold, in the order [rotation](connections.md#rotation) gives them.
A node knows that another holds a secret once it has an [announcement](#announcements) from that node with the secret's ID, or a datagram from it under the secret.
When it learns that the other end of an open connection holds a later secret, a node MUST send it a datagram under that secret at once.
A node MUST go on recovering the datagrams of an open connection under a former secret until the other end has sent one under a later secret.
A connection under any other stealth secret MUST stay under it.

> [!NOTE]
> A rotation therefore interrupts nothing, and traffic already flowing stops being recognisable to whoever holds the former secret.

### First packets

A node MUST protect initial packets as [RFC 9001 section 5.2](https://www.rfc-editor.org/rfc/rfc9001#section-5.2) specifies for QUIC version 1, with the [initial connection ID](#keys-derived-from-a-stealth-secret) in place of the connection ID that the opener chose for the acceptor.

An opener that means to reach a given node MUST choose, as the connection ID for the acceptor, 8 bytes drawn at random and then the [node tag](#keys-derived-from-a-stealth-secret) for that node and those bytes.
An opener with no given node in mind MUST choose 20 bytes drawn at random.

An acceptor MUST take a packet to open a connection only when all of these hold, and MUST otherwise drop it without answering:

- it is an initial packet, in a datagram of at least 1,200 bytes;
- the connection ID it names is at least 8 bytes long;
- it is protected under the stealth secret that recovered the datagram.

An acceptor with [several identities](identity.md#several-identities) MUST answer as the one that the node tag in the connection ID is for, and as its primary identity where the tag is for none of them.

> [!NOTE]
> The identities of a host share one port, and the acceptor shows its certificate before the opener has said anything else.
> A node tag looks random to anyone who does not hold the stealth secret.
> Someone who holds it and already knows a node ID can tell which recorded connections were opened to that node, but cannot work out a node ID from a tag.

### Unsent packets

A node MUST NOT send a version negotiation packet, a retry packet or a stateless reset.

> [!NOTE]
> QUIC sends each of these to someone who has proven nothing.
> A stateless reset would answer anyone who recorded a packet and sent it again once its connection had ended.
> A node that restarts is noticed by its peers when it stops answering.

> [!NOTE]
> Someone who recorded the first packet of a connection can send it again and be answered, since the packet is a real one.
> They learn that the node is still there, which they already knew it had been.

## Node certificates

A node MUST have a node certificate for each of its mesh keys.
The statement in it MUST name the mesh the node is in.
While a node answers [stragglers](restructuring.md#stragglers) of a mesh it has left, it MUST also have certificates whose statements name that mesh, and MUST present those on a connection under that mesh's stealth secret.
It MUST be an X.509 version 3 certificate whose public key is the mesh key, signed by that mesh key, with these contents:

| part | value |
| --- | --- |
| serial number | any that X.509 allows |
| subject and issuer | the common name `mesh` |
| validity | from 1 January 1970 at 00:00:00 UTC to 31 December 9999 at 23:59:59 UTC |
| extensions | the statement extension, not marked critical, and no other |

The statement extension MUST have the object identifier `1.3.6.1.4.1.32473.1.1`.
Its value MUST be a CBOR array in deterministic encoding, of the node's public identity key as a byte string and then the [mesh key statement](#mesh-key-statements) for the certificate's mesh key.

A node that receives a node certificate MUST take from it only the public key and the statement extension, and MUST ignore everything else in it, its dates included.

> [!NOTE]
> The certificate is only the envelope that TLS has for a statement.
> What proves the node is the identity key's signature inside it, and no certificate authority or clock has a part in that.

> [!NOTE]
> The 32473 in the object identifier is the enterprise number that [RFC 5612](https://www.rfc-editor.org/rfc/rfc5612) sets aside for examples.
> It stands in for a number of BES's own, and two nodes that use different numbers cannot connect.

## Connection opening

In the TLS handshake:

- both ends MUST offer the ALPN identifier `bes.grove/1`, and MUST abort the handshake if the other does not;
- both ends MUST present a [node certificate](#node-certificates), with no other certificate beside it;
- both ends MUST name, as the signature schemes they accept, exactly the algorithms their mesh key statement accepts for mesh keys;
- the acceptor MUST present a node certificate of the identity it [answers as](#first-packets), and the opener one of its primary identity;
- each end MUST present the node certificate for its mesh key of the strongest algorithm that the other accepts;
- the opener MUST NOT send a server name;
- neither end MUST resume an earlier session, nor send or accept early data.

A node MUST abandon a handshake that has not finished after 30 seconds.
A revision of this protocol that a node of the current revision cannot interoperate with MUST use a different ALPN identifier.

> [!NOTE]
> Resuming a session would let a node connect without proving again that it holds its mesh key.

### Handshake checks

A node MUST abort the handshake unless all of these hold:

- the other end proves that it holds the mesh key in its node certificate;
- the identity key in the certificate is of an algorithm the node accepts;
- the statement is a valid [signed statement](#signed-statements), signed by that identity key;
- the mesh key in the statement is the certificate's public key;
- where the connection is under a stealth secret of a mesh the node is in or has left, the statement names that mesh;
- where the opener meant to reach a given node, the acceptor is that node.

> [!NOTE]
> TLS has the acceptor show its certificate first.
> A stranger who has got hold of the stealth secret can therefore learn a node's node ID and mesh ID by connecting to it.
> The opener checks that certificate before it shows its own, so a stranger who answers in place of a given node learns nothing of the caller.
> An opener with no given node in mind, such as one following the answer to a [beacon](connections.md#beacons), does show itself to whoever answers.

### Connection checks

Once the handshake has finished, and before it sends anything else on the connection or acts on anything it receives there, a node MUST check that all of these hold:

- the mesh key each end presented is of the strongest algorithm that both ends' statements accept;
- the other end is a node this one [trusts](trust.md#trusted-nodes), or one with which that section allows the exchange that is to follow;
- the counter in the other end's statement is not lower than the highest the node has seen from it.

When only the counter fails, the node MUST send a [counter refusal](#counter-refusals) before it closes the connection.
When anything else fails, the node MUST close the connection without sending anything on it.
A node MUST close a connection it refuses with the application error code 1 and an empty reason, whatever the cause.

> [!NOTE]
> The end that is refused can have seen its own checks pass, and learns of the refusal as the connection closes.

### Streams

Every stream a node opens MUST begin with the kind of the stream, a CBOR unsigned integer in deterministic encoding:

| kind | direction | what follows |
| --- | --- | --- |
| 1 | unidirectional | a [counter refusal](#counter-refusals) |
| 2 | unidirectional | [statements](#statement-streams) |
| 3 | unidirectional | [retired secrets](#retired-secrets) |

A node MUST refuse a stream of a kind it does not know, and MUST NOT close the connection for it.

### Statement streams

Nodes MUST send one another signed statements, other than those in certificates and counter refusals, on statement streams.
After its kind, a statement stream MUST hold any number of CBOR arrays in deterministic encoding, each of the signer's public identity key and then a signed statement.
The key MUST be a byte string the first time a signer appears on the stream, and null each time after.

A node MUST judge each statement by itself, and MUST go on reading the stream after one it disregards.
A node MUST refuse the rest of a stream that it cannot decode, or on which one array is longer than 1,048,576 bytes.

> [!NOTE]
> A public identity key is about 2 KB and many statements can share a signer, so it is sent once.
> The receiver has no need to trust whoever sent the key, since only the right one has the node ID in the statement.

### Retired secrets

A signer MUST tell a member which of the mesh's former stealth secrets it has [stopped accepting](connections.md#rotation), as soon as it connects to that member and again each time it stops accepting another.
After the stream's kind, it MUST send a CBOR array in deterministic encoding of the [secret IDs](#secret-id) of all of them, and nothing more.

A member MUST stop accepting each former secret that is listed.
A node MUST disregard a list that comes from a node it does not trust as a signer, and MUST disregard in any list the ID of the current secret or of one it does not hold.
A node MUST disregard a list longer than 65,536 bytes.

> [!NOTE]
> A member keeps no record of most other members, so it cannot work out for itself that every node has a later secret.

### Counter refusals

A counter refusal MUST be on the only stream that the refusing node opens on the connection.
After the stream's kind, it MUST hold the mesh key statement with the highest counter that the refusing node has seen from the other end, and nothing more.
The refusing node MUST close the connection once the other end has received the refusal, or 30 seconds after sending it.
A node MUST disregard a refusal longer than 65,536 bytes.

> [!NOTE]
> The node that is refused acts on this as [counters](identity.md#counters) sets out.
