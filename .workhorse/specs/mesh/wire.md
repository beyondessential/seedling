---
id: MWIR
---

# Mesh wire formats

Applies to the bytes that [mesh nodes](overview.md#node) exchange: how keys and identifiers are written, how statements are signed, how a connection opens, how its first packets are kept from strangers, how the traffic of services is carried, how nodes [relay](relaying.md) for one another, how a host is admitted by a [ticket](joining.md#ticket), and how nodes find each other on a local network.

## Borrowed terms

| term | meaning |
| --- | --- |
| SubjectPublicKeyInfo | the DER-encoded public key structure defined in [RFC 5280](https://www.rfc-editor.org/rfc/rfc5280) section 4.1 |
| signature scheme | the 16-bit number by which TLS 1.3 names a signature algorithm, as defined in [RFC 9846](https://www.rfc-editor.org/rfc/rfc9846) and registered with IANA |
| X.509 certificate, extension | the certificate structure, and the parts it can be extended with, as defined in [RFC 5280](https://www.rfc-editor.org/rfc/rfc5280) |
| ALPN identifier | an application protocol name negotiated in the TLS handshake, as defined in [RFC 7301](https://www.rfc-editor.org/rfc/rfc7301) |
| TLS alert | the message by which one end of a TLS handshake tells the other why it aborts it, as defined in [RFC 9846](https://www.rfc-editor.org/rfc/rfc9846) |
| CBOR | the binary data format defined in [RFC 8949](https://www.rfc-editor.org/rfc/rfc8949) |
| deterministic encoding | the one encoding of a CBOR value that [RFC 8949](https://www.rfc-editor.org/rfc/rfc8949) section 4.2.1 allows |
| HKDF-SHA256 | the key derivation function defined in [RFC 5869](https://www.rfc-editor.org/rfc/rfc5869), used with SHA-256 |
| connection ID, initial packet, version negotiation packet, retry packet, stateless reset | the parts of QUIC of those names, as defined in [RFC 9000](https://www.rfc-editor.org/rfc/rfc9000) |
| AES-256-GCM | the authenticated cipher defined in [NIST SP 800-38D](https://csrc.nist.gov/pubs/sp/800/38/d/final), used with a 256-bit key, a 96-bit nonce and a 128-bit tag |
| AES-128 | the block cipher defined in [FIPS 197](https://csrc.nist.gov/pubs/fips/197/final), used with a 128-bit key on a block of 16 bytes |
| base64url | the URL-safe base64 alphabet, as defined in [RFC 4648](https://www.rfc-editor.org/rfc/rfc4648) section 5 |
| all-nodes address | the IPv6 multicast address `ff02::1`, as defined in [RFC 4291](https://www.rfc-editor.org/rfc/rfc4291) section 2.7.1 |
| address discovery | the QUIC extension by which each end of a connection reports the address it sees the other at, as defined in [draft-seemann-quic-address-discovery](https://datatracker.ietf.org/doc/draft-seemann-quic-address-discovery/), with the transport parameter `0x9f81a176` |
| QUIC datagram | an unreliable message within a QUIC connection, as defined in [RFC 9221](https://www.rfc-editor.org/rfc/rfc9221) |
| stream ID | the number that QUIC gives a stream of a connection, as defined in [RFC 9000](https://www.rfc-editor.org/rfc/rfc9000) section 2.1 |
| Zstandard frame, window size | a unit of Zstandard compressed data, and how far back in it a decoder has to remember, as defined in [RFC 8878](https://www.rfc-editor.org/rfc/rfc8878) |
| ICMPv6 message, echo request, echo reply | the messages of those names, as defined in [RFC 4443](https://www.rfc-editor.org/rfc/rfc4443) |
| protocol number | the number by which IP names the protocol a packet carries, as registered with [IANA](https://www.iana.org/assignments/protocol-numbers/protocol-numbers.xhtml) |
| multipath | the QUIC extension by which one connection uses several paths at once, as defined in [RFC 10069](https://www.rfc-editor.org/rfc/rfc10069), with the transport parameter `0x3e` |
| path status, abandoning a path | how one end of a multipath connection tells the other whether it would have a path used or kept as a backup, and that a path is over, as the same RFC defines |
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

### Statement ID

A value that names a signed statement by what it says and by its signature.

### Hop

The direct way between two nodes that have a connection open, with no [relay](relaying.md#relay) on it.

### Hop connection

A second connection between the two ends of a [hop](#hop), which carries [paths](relaying.md#path) between other nodes.

### Route

What one node tells another of a [path](relaying.md#path) it has to a third.

## Keys and identifiers

Nodes MUST write these values in these forms:

| value | form in messages | form as text |
| --- | --- | --- |
| public key of any kind | its SubjectPublicKeyInfo | none |
| [node ID](identity.md#node-id) | the 32 bytes of the SHA-256 digest of the public identity key's SubjectPublicKeyInfo | 64 lowercase hexadecimal digits |
| stealth secret | 32 bytes | none |
| [secret ID](#secret-id) | 16 bytes, [derived from the secret](#keys-derived-from-a-stealth-secret) | none |
| [statement ID](#statement-id) | the 32 bytes of the SHA-256 digest of the statement's [body](#signed-statements) followed by its signature | 64 lowercase hexadecimal digits |
| algorithm | its signature scheme | none |

An ML-DSA key MUST be encoded as [RFC 9881](https://www.rfc-editor.org/rfc/rfc9881) specifies, and a P-384 key as [RFC 5480](https://www.rfc-editor.org/rfc/rfc5480) specifies with its point uncompressed.
A node MUST refuse a public key encoded in any other way.

> [!NOTE]
> A key with two accepted encodings would have two node IDs.
> The SubjectPublicKeyInfo names the algorithm, so keys of different algorithms never share a node ID.

> [!NOTE]
> A node keeps some statements that it [cannot check](#unknown-kinds).
> If the ID left out the signature, whoever knew what a statement says could give such a node a copy with a false signature, and the node would then take the real one for one that it already holds.
> A node that can check a statement has to give it the same ID as one that cannot, or each would take what the other holds for something else.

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

## Unknown fields

This section applies to every CBOR map that a node sends or signs, one within another included.
The keys of a map MUST be integers.

A node MUST ignore a field it does not know with a key of 0 or more, and MUST act on the rest of the map.
A node MUST take a map that has a field it does not know with a negative key as one it cannot decode, other than those in this table:

| map | what the node does |
| --- | --- |
| an admission in a [membership statement](#membership-statements) | disregards that admission alone |
| a removal in one | acts on the removal all the same |
| a membership statement itself | disregards every admission in it, and acts on its removals |
| any other [signed statement](#signed-statements) | disregards it |
| a [request to connect](#connection-requests) to a service | answers with result 4 |
| a service in the answer to a [query](#service-queries) | leaves out that service alone |
| a [route](#routes) | takes the sender to have no route to the node it leads to |
| a [request for a path](#paths-through-relays) | answers with result 6 |
| a [change of use](#paths-through-relays) | leaves the use as it was |
| an [admission request](#admission-request), or a host in one | refuses with reason 6 |

A node MUST keep a signed statement that has such a field, whether in its body or in an admission or a removal, and MUST pass it on, wherever it would otherwise.
Where this table has a node answer or refuse, the node MUST do so whatever else the map has or lacks.
A field that changes what the rest of a map means, or that a node must not act without, MUST be given a negative key.

> [!NOTE]
> Statements last for years, and nodes of different versions talk to each other, so a map is read by nodes older and newer than the one that wrote it.
> A field that only adds something can be missed safely, while one that limits what the map says cannot.
> An older node cannot act on a statement so limited, and still has to carry it to newer ones.
> It acts on a removal whatever limits it, since the statement that removes a stolen signer also admits the nodes that are kept, and a limit on one of those would otherwise leave the signer trusted.
> Where there is an answer to give, it says that this is why, so that the node that asked can tell it from a failure and ask in another way.

## Unknown items

A node MUST pass over an item of an array that it cannot read or that is of a form it does not know, and MUST act on the others, other than in these arrays:

| array | what the node does |
| --- | --- |
| the removals of a [membership statement](#membership-statements) | disregards every admission in the statement as well, and acts on the other removals |
| the [routes](#routes) of a change, or the relays of one | takes the sender to have no route to the node that route leads to, where it can read which that is |
| the nodes that a change of [routes](#routes) says are gone | takes the change as one it cannot decode |
| the nodes of a [request for a path](#paths-through-relays) | takes the request as one it cannot decode |
| the hosts or the environments of an [admission request](#admission-request) | refuses with reason 6 |
| the hosts or the environments of the answer to one | gives the admission up |

An item that lacks a field it has to have, or has one of the wrong type, is one that the node cannot read.
This rule is for arrays of any number of like items.
An array that holds a fixed number of different things, such as an address and its port, is of a form the node does not know where it does not hold exactly those, except where this spec says otherwise.

> [!NOTE]
> A later form of address, or a tag with something new in it, then costs an older node that one item and not everything sent with it.
> In the arrays of the table, a missing item would have the node trust, use or join something that it should not.

## Later versions

A later version of this protocol MUST NOT change the type or the meaning of a field, nor give a number in any table of this spec another meaning, and MUST use a new key or number instead.
It MUST put each statement in the [set](#held-statements) in which this version puts it.
It MUST NOT give a field of a [removal](#membership-statements) an effect that depends on a host signer having written it.
A later version that adds an algorithm for identity keys MUST NOT rely on a node of this version going by anything signed with a key of that algorithm.
The algorithm that it adds MUST be one with which nobody who lacks the key can make a second valid signature over a statement from a first.
Where nodes of this version have to go by an admission or a removal, a signer whose key is of an algorithm in this spec MUST have signed one too.

What a node supports beyond this version of the spec, it MUST say in a new field of its [mesh key statement](#mesh-key-statements).
A node MUST take what a mesh key statement says of that as true of the connection it was presented on, and of no other.
A node MUST NOT work out what the other end supports from anything else that it sends or leaves out, other than from what the two agree in the handshake, from a field that is there to say it, and from an answer or a code that says so.
A node MAY also say in a new field of its [announcements](#announcements) what it supports, for nodes that it has no connection with, and MUST then say only what every process that runs it supports.

> [!NOTE]
> Both ends hold the other's mesh key statement before either sends anything else, and a node signs a new one each time it starts.
> Several processes can run one node, and while one takes over from another they can be of different versions.
> A mesh key statement without the field is that of a node of an earlier version.
>
> A host copies the fields of a removal that it does not know into its own, whichever signer wrote them.
> What a stolen phone wrote can so come to be signed by a host signer of an older version.
>
> A node of this version [cannot check](#unknown-kinds) what is signed with a key of a later algorithm, and only keeps it and passes it on.
> A node that only such a statement admits is neither trusted there nor an [unread node](trust.md#unread-node), and one that only such a statement removes stays trusted.
>
> A statement's [ID](#statement-id) covers its signature, so each further valid signature over one statement would make another statement to keep.
> ML-DSA has this property, and ECDSA by itself does not.

## Signed statements

A signed statement MUST be a CBOR array of two byte strings in deterministic encoding, the body and then the signature.
The body MUST itself be a CBOR map in deterministic encoding.
Arrays, maps and tags MUST NOT be nested more than 16 deep in either.
A signed statement MUST be at most 1,000,000 bytes long.
The signature MUST be made by the signer's identity key over the ASCII text `bes.grove/1 statement`, a zero byte and the body, in that order.

> [!NOTE]
> That text names the form of a signed statement, and stays the same when a revision of the protocol takes another [ALPN identifier](#connection-opening).
> Statements outlive connections, and an older node has to be able to check those of a newer one.

Every body MUST have these fields:

| key | field | type |
| --- | --- | --- |
| 1 | the kind of statement | unsigned integer |
| 3 | the node ID of the signer | byte string |

> [!NOTE]
> A statement does not say which mesh it is about.
> A node has a separate [identity](identity.md#several-identities) in each mesh, so its signer already does.

The kinds are:

| kind | statement |
| --- | --- |
| 1 | [mesh key statement](#mesh-key-statements) |
| 2 | [stealth secret statement](#stealth-secret-statements) |
| 3 | [announcement](#announcements) |
| 4 | [membership statement](#membership-statements) |
| 5 | [secret ending](#secret-endings) |

A node MUST disregard a signed statement when any of these holds:

- it is not encoded as this section requires;
- it is of a kind the node does not know;
- it lacks a field its kind requires, or has one of the wrong type or length;
- the public key it is checked with does not have the node ID the statement gives for its signer;
- the signature does not verify.

A host with [several identities](identity.md#several-identities) MUST sign its mesh key statements, its announcements and the [departure](trust.md#departure) of an identity with the key of the identity that the statement is about, and every other statement with the key of its primary identity.

A node that passes on a signed statement MUST pass on the bytes it received.
A node MUST NOT pass on a statement that it does not keep, other than a [secret ending](#secret-endings) that it has just acted on.

Where a node would sign a [membership statement](#membership-statements) or a secret ending with the same body as one of its own that it holds, it MUST go by the one that it holds, and MUST NOT sign another.
In the same way, it MUST NOT sign a [departure](trust.md#departure) of an identity where it holds one already.

> [!NOTE]
> Two signatures over one body differ, so the same thing signed twice is two statements with two [IDs](#statement-id), and every node would keep both.
> A host that was restored from an old snapshot can still have signed something before a peer gives back what it had signed then.

> [!NOTE]
> Each limit on how many statements a node keeps goes by what the statements are, and never by when they came, so nodes that are given the same ones keep the same ones.
> Otherwise a statement that one node had let go of would be new to it each time a peer sent it back, and a few nodes could go on passing the same statements round without end.

> [!NOTE]
> A statement gives only the node ID of its signer, and the public key to check it with travels [beside it](#statement-streams).

### Unknown kinds

A node MUST take each of these for a statement of a kind it does not know:

- one whose kind is not in the table above;
- one that it cannot check because the public key beside it is of an algorithm the node does not know, where the key is at most 4,096 bytes long and has the node ID that the statement gives for its signer;
- one that has a field with a negative key that the node does not know, and that lacks a field its kind requires or has one of the wrong type or length, unless it is an announcement whose number the node can read or a membership statement whose removals it can read.

A [mesh key statement](#mesh-key-statements) is never one of these.

A node MUST disregard such a statement, and MUST keep it and pass it on wherever it would a [membership statement](trust.md#membership-statement) by the same signer, within the limits below.

A statement of a kind that is not in the table above MAY have field 2, which is a CBOR map that says how to hold it:

| key | field | type |
| --- | --- | --- |
| 1 | what the statement is about, left out where its signer has only one of the kind to say | byte string |
| 2 | its number, where it takes the place of any that its signer made earlier about the same thing | array of two unsigned integers |
| 3 | 1 where a device node need not hold it | unsigned integer |

An [announcement](#announcements) MAY have the same field, and a node MUST go by only the third of these in one.
A node MUST take a field 2 that it cannot decode as left out, and an empty byte string in it likewise.
A node MUST disregard a field 2 in a statement of any other kind that is in the table above.
A kind that a later version adds MUST NOT use field 2 for anything else, and a later version MUST NOT give a field in it a negative key.

Of the statements of one such kind by one signer about the same thing that have a number, a node MUST keep only the one with the higher number, compared as those of announcements are.
A node MUST take the [number of an announcement](#announcements) that it takes for a statement of a kind it does not know as if it were in field 2.

A node MUST keep at most 1,024 statements of kinds it does not know by each signer that it would trust, or that would be an [unread node](trust.md#unread-node) to it because a signer had admitted it, if nothing were removed and it had heard from every device.
For each such unread node, it MUST also keep at most 1,024 by all the nodes together whose [membership statements](#kept-membership-statements) share a limit for it, and MUST keep a statement that is within the limit for any one of them.
It MUST keep at most 64 by all other signers together.
It MUST take a node for a device signer here wherever it does for the limits on [kept membership statements](#kept-membership-statements).
It MUST NOT keep one longer than 65,536 bytes.
It MUST NOT count a statement by one of its own identities against any of these limits.
Where there are more, it MUST keep those that come first in the order of these values, byte by byte:

| statement | value |
| --- | --- |
| one that has a number | the SHA-256 digest of the node ID of its signer, its kind in deterministic encoding, and what it is about, joined |
| any other | its statement ID |

> [!NOTE]
> Kinds are added as the mesh gains what it does not have yet, and a node of an older version lies between two newer ones often enough that dropping what it cannot read would strand them.
> The limits are there because a node cannot judge what it cannot read.
> A signer with more than 1,024 things to say can say several in one statement, or say them in new fields of a kind that every node knows.
>
> The value for a statement with a number stays the same as later ones take its place.
> If it changed each time, a statement could be let go of and an earlier one taken back.
> A statement that cannot be checked could have been made up by the trusted node that passed it on, so nobody is trusted, removed or taken for an [unread node](trust.md#unread-node) because of one.
> It is kept beside the real one, and pushes that out only where enough others that come first fill the limit, or where the two are about the same thing and it gives a number at least as high.
> A node that could check the real one would then have to get it from another peer.

### Mesh key statements

A [mesh key statement](identity.md#mesh-key-statement) MUST have these fields as well:

| key | field | type |
| --- | --- | --- |
| 4 | the [counter](identity.md#counters) | unsigned integer |
| 5 | the public mesh key | byte string |
| 6 | the algorithms the node accepts for mesh keys | array of unsigned integers |
| 7 | the algorithms the node accepts for identity keys | array of unsigned integers |

Each time a node raises its counter, it MUST raise it by an amount drawn at random from 1 to 65,536.
A node that raises its counter because a peer [handed it](#counter-refusals) a higher one MUST start from that higher one, and MUST raise it by 4,294,967,296 more.
A node with several [certificates](#node-certificates) MUST sign their statements together, all with the same counter.
Where several processes run one node, each MUST sign the statements of the certificates it holds together, under the counter the processes share.

> [!NOTE]
> Two machines cloned from one another start from the same counter.
> Raising it by one on each would leave them with equal counters, which no peer refuses, and the clone would go unnoticed.

> [!NOTE]
> A node restored from an old snapshot has peers that last heard from it at different times, so the first to refuse it need not be the one that has seen its highest counter.
> The larger raise takes it past all of them at once, and being overtaken again then means that [another machine](identity.md#shared-identities) has the same identity.

> [!NOTE]
> A peer remembers one highest counter for each node, so statements with different counters would have it refuse one certificate after seeing another.
> Where the processes of one node sign under a raised counter at different moments, a peer can refuse one that has not caught up, which recovers as [counters](identity.md#counters) sets out.

### Stealth secret statements

A statement of a new stealth secret, made on a [rotation](connections.md#rotation), MUST have these fields as well:

| key | field | type |
| --- | --- | --- |
| 4 | the number of the secret | unsigned integer |
| 5 | the secret | byte string |

The stealth secret a mesh begins with has the number 0, and has no statement unless the mesh [joins another](joining.md#stealth-secrets-of-two-meshes).

A node MUST keep at most 16 statements of a stealth secret that it has [disregarded](#unknown-fields) for a field it does not know, which are those with the highest numbers and, where numbers are equal, those whose statement IDs sort first byte by byte.

> [!NOTE]
> A node keeps these only to carry to newer nodes, and nothing replaces them as each announcement replaces the one before it.
> Without a limit, a signer could have every node of the mesh keep as many as it cared to sign.

### Announcements

A node's announcement of its [addresses](connections.md#finding-peers), and of the latest stealth secret it holds, MUST have these fields as well:

| key | field | type |
| --- | --- | --- |
| 4 | the number of the announcement | array of two unsigned integers |
| 5 | the addresses | array of addresses |
| 6 | the number of the latest stealth secret the node holds | unsigned integer |
| 7 | the secret ID of that secret | byte string |
| 8 | the node's [description](addresses.md#descriptions), where it has one | text string |
| 9 | the [learned addresses](connections.md#learned-addresses) | array of addresses |
| 10 | the [DNS names](connections.md#finding-peers) an operator gave the node to announce | array of names |

An address is an array of a byte string and an unsigned integer: the 4 bytes of an IPv4 address or the 16 bytes of an IPv6 address, and then the UDP port.
A name is an array of a text string and an unsigned integer: a DNS name of at most 253 characters, and then the UDP port.
A node MUST NOT announce a loopback address, a link-local address, an IPv4 address in 240.0.0.0/4, a [mesh address](addresses.md#mesh-address) or an address held by one of its [excluded interfaces](process.md#excluded-interfaces), in either address field.
A node MUST NOT announce more than 16 addresses in field 5.
A node with more than 16 that it may announce MUST go on announcing the same 16 for as long as it has them.
A learned address MUST NOT also be in field 5, and its port MUST be the [mesh port](connections.md#mesh-port).
Any of fields 5, 9 and 10 MAY be empty, and a node MUST act on an announcement that gives no address or name at all.
A node MUST disregard all but the first 16 addresses it can read in field 5, all but the first 8 it can read in field 9, all but the first 8 names it can read in field 10, and a name that is longer than that or that is not in the form of a DNS name.
A node MUST disregard an address that a name resolves to and that the node could not itself announce.
A node MUST NOT try to reach a peer at an address that it could not itself announce and that a peer announced or a ticket gave it.

> [!NOTE]
> A host tries every address it holds for a peer at once, so without these limits one trusted node that was broken or taken over could have every host of the mesh dial as many addresses as fit in a statement.
> A host with several network interfaces often has an IPv4 and an IPv6 address on each, which 16 leaves room for.
>
> A name that resolves to a loopback or mesh address would otherwise have a node try to reach a peer on itself.
> No network routes 240.0.0.0/4, which is reserved.
> A host that has only link-local addresses has none to give.
> A [ticket](#tickets) carries no address a node may not announce, so two hosts join over a route the mesh uses rather than over the host's tailnet, and a host whose only address is on its tailnet issues no ticket until it has another.
> An operator can still [give an address](connections.md#finding-peers) for a peer the host already knows.

A description MUST be at most 64 bytes, MUST NOT be empty, and MUST NOT hold a control character.
A node MUST take a description that breaks this rule as absent, and MUST still act on the rest of the announcement.

The first part of an announcement's number MUST be the counter of the node's newest mesh key statement, and the second MUST be higher than in any earlier announcement with the same first part.
Of two announcements, the higher is the one whose first part is higher, or whose second part is where the first parts are equal, or whose statement ID sorts first byte by byte where both are.
Where a node disregards an announcement only for a [field](#unknown-fields) that it does not know, it MUST still take it as the latest by that node, for what it keeps, compares and passes on and for when it last [heard from](trust.md#nodes-not-heard-from) the node.
It MUST then go on acting on the last announcement by that node that it could act on.

> [!NOTE]
> A node restored from an old snapshot has forgotten how far its numbers had gone.
> It is brought to a higher counter when it next connects, and its announcements then count again.

> [!NOTE]
> Learned addresses and names are each a field of their own, so that a node of a version that does not know them goes on reading the rest of the announcement, and only misses the hints.

> [!NOTE]
> Two rotations made on either side of a partition have the same number, and the secret ID tells which of the two secrets a node holds.

### Membership statements

A [membership statement](trust.md#membership-statement) MUST have fields 4 and 5 as well, and MAY have field 6:

| key | field | type |
| --- | --- | --- |
| 4 | the nodes it admits | array of admissions |
| 5 | the nodes it removes | array of removals |
| 6 | the [environment](joining.md#canopy-nodes) of the signer, where the signer is a Canopy node | byte string |

Either array MAY be empty.
An environment MUST be from 1 to 64 bytes long.

An admission is a CBOR map with these fields, of which the third is only for a node that joined by an [invite link](joining.md#admission) that another signer had issued:

| key | field | type |
| --- | --- | --- |
| 1 | the node ID of the admitted node | byte string |
| 2 | its [node type](overview.md#node-type) | unsigned integer |
| 3 | the node ID of the signer that issued the invite link | byte string |

A removal is a CBOR map with these fields, of which the third is only for a signer that another node removes:

| key | field | type |
| --- | --- | --- |
| 1 | the node ID of the removed node | byte string |
| 2 | its node type, as the node that signs the statement knows it | unsigned integer |
| 3 | 1 where the signer is [retired](trust.md#retired-and-revoked-signers), or 2 where it is revoked | unsigned integer |

Field 3 of a removal MUST NOT have any other value in any version, and a later version that has more to say of why a node is removed MUST say it in a field of its own.

The node types are:

| value | node type |
| --- | --- |
| 1 | host signer |
| 2 | host member |
| 3 | device signer |
| 4 | device member |

A membership statement MUST NOT admit or remove the same node twice, admit a node that it removes, or admit the node that signs it.
A [departure](trust.md#departure) MUST remove the node that signs it, and MUST NOT admit or remove any other.
A node MUST NOT sign a membership statement that admits and removes more than 64 nodes in all, or that is longer than 65,536 bytes.
A node MUST act on a statement that breaks one of these rules as it would on any other.

A node MUST disregard an admission of a type it does not know, and MUST still act on the rest of the statement.
A node MUST act on a removal whatever type it gives.
A node cannot read an admission where it disregards it only for its type, or for a [field](#unknown-fields) that it does not know in the admission or in the body of the statement, or only because of a removal beside it that it cannot read.
Another node is an [unread node](trust.md#unread-node) to it where it does not trust that node, where neither that node nor a signer whose removals count for it has removed that node, and where one of these has admitted it:

- a signer whose admissions count for the node, by an admission it cannot read;
- another unread node, by any admission.

Where a node cannot read an admission of another node, and that admission is its own or by a host signer that it trusts and gives a type that it knows, it MUST NOT take the other node for one of a later [step](trust.md#trusted-nodes) than that of the type, whatever any other admission says.
Where such an admission gives a type that the node does not know, the node MUST disregard every admission of the other node by a device signer other than itself, and MUST still go by those by a host signer.

A node MUST keep the latest announcement by each unread node and pass it on, and MUST act on it only to work out when a [former stealth secret](connections.md#rotation) is out of use, and to tell what it knows of that node.

Where a host removes a node because another node has, whether by [taking over](trust.md#taking-over) or as its [operator confirms](trust.md#removing-a-host-node), its removal MUST have each field of the other that the host does not know, unless those come to more than 1,024 bytes.
Where the other node has removed it more than once with different such fields, the host MUST sign a removal with each, in a statement of its own.
Where that would be more than 16 removals of the one node, the host MUST instead sign one that has none of those fields.
A node MUST take a removed signer as revoked where the removal does not say that it is retired.

Where the admissions that [count](trust.md#trusted-nodes) for a node in one step give it several types, the node MUST take it for a signer if any of them does.
It MUST do the same for an unread node where several host signers admit it, or several device signers do and no host signer does.
A node MUST go by the type in a removal only where no admission that it goes by gives the removed node a type, and none makes that node an unread node or would if no unread node had been removed.

> [!NOTE]
> The removal of a phone can reach a host before any admission of it, and the host then has only the removal to tell it from a server, whose removal its own operator would have to confirm.
>
> A node of a type that came later would otherwise have its announcements stop at every older host, and the nodes beyond would take it to have gone.
>
> A stolen device signer could otherwise admit a host that is unread to older ones as a device member, and have them go by its removal of that host.
> What a device says does not settle what a node is that a trusted host signer has admitted as one of a later type.
> Where only an unread node has admitted it, a device signer can still have it taken for a device member.
> A later version can still have a host signer admit one node in an old form and in a new one, and older nodes then go by the old form.
>
> A host that removes a node because another has takes any reason but retired for revoked, and says so in its own removal.
> A third reason would be lost there, while a field that the host does not know is carried over.
>
> A later version may have removals that are less than for good.
> An older host acts on one as on any other, and a copy without the limit would make it so for every node.
> A stolen phone could remove one node any number of times, each with another such field, and have every host sign as many copies.
>
> A node that has more to say than one statement can hold says it in several.
> It cannot tell to which others it is an unread node, and those [do not keep](#kept-membership-statements) a larger one.
> A host can be unread even to one of its own version, where a later version has admitted it.

### Secret endings

A statement that [ends former stealth secrets](connections.md#rotation) MUST have this field as well:

| key | field | type |
| --- | --- | --- |
| 4 | the [secret IDs](#secret-id) of the secrets it ends | array of byte strings |

A node MUST disregard a secret ending signed by a node that it does not trust as a host signer when the ending reaches it, and MUST NOT keep it.
A node MUST keep any other and pass it on while it holds any secret the ending names.
A node that stops accepting a secret because of an ending MUST pass that ending on, whether or not it is to keep it, and MUST NOT accept that secret again.
Of those that name no secret it holds, it MUST keep at most 256, which are those whose statement IDs sort first byte by byte.
A node MUST send secret endings on a [statement stream](#statement-streams) ahead of other kinds, as it does membership statements.

### Kept membership statements

A node MUST keep a membership statement that [passing on statements](trust.md#passing-on-statements) has it keep whether or not it trusts the signer, and MUST judge afresh which of those it keeps [count](trust.md#trusted-nodes) each time it gains one.
A node MUST keep at most 1,024 membership statements from signers that it would not trust, and that would not be [unread nodes](trust.md#unread-node) to it, even if nothing were removed and it had heard from every device, which are those whose statement IDs sort first byte by byte.
A node MUST keep at most 64 by each node that it would take only for a device member if nothing were removed and it had heard from every device, which are those that remove their own signer, and then those whose statement IDs sort first byte by byte.
In the same way, it MUST keep at most 1,024 by each node that would then be an unread node to it because a signer had admitted it.
For each such node, it MUST also keep at most 1,024 by all of these together: the nodes that it admits and no signer does, the nodes that one of those admits and no signer does, and so on.
Under either of these two limits, it MUST NOT keep a statement that admits and removes more than 64 nodes in all, counting every item of its [fields 4 and 5](#membership-statements) whether or not it can read it.
It MUST choose the statements under the second limit one at a time, each time taking the first in the same order of those whose signer is admitted by a statement that it keeps by the unread node or has already chosen.
It MUST keep a statement that it chooses for any one unread node.
It MUST work out which limit each signer is under only from the statements that it keeps.
For these limits, a node that it or a host signer would admit as a device signer if nothing were removed MUST be taken for one, and what that node admits MUST be gone by as what any other device signer admits is, whatever type any other admission gives it and whether or not that one [can be read](#membership-statements).
It MUST NOT count what such a node signs against any of them.
A node MUST NOT keep one longer than 65,536 bytes that any of these limits counts.
It MUST NOT count a statement by one of its own identities against any of them, whatever node type the statements that it keeps give it.

> [!NOTE]
> The admission that makes a signer trusted can arrive after the statements that signer has made.
> Without a limit, any node of the mesh could pass on as many statements by made-up signers as it liked.
> A device member has nothing to say in one but that it has left, and a stolen phone could otherwise fill the disk of every host.
> An admission by a stolen device can have a host take itself for a device member, and no other node may hold what that host has signed.
> A host that every other has removed can still sign that a device signer they trust is a host member, or is of some type that they cannot read.
> They would otherwise let go of what that signer has signed, or of the departure of a phone that it let in.
> A phone that such a host says is of a type they cannot read has the room of an unread node, in which its departure still comes first.
>
> An unread node can be a device of a later type, and just as easily stolen.
> It can make up any number of others and admit them, so those share one limit.
> One statement can be made to admit tens of thousands of nodes, and a node has to keep and go through each of them.
> Nothing is lost by letting go of such a statement, since no node [signs one](#membership-statements) for what it has to say.
> A node that several unread ones admit has room under the limit for each, so none of them can crowd it out.
> The statements under the shared limit are chosen one at a time because letting go of an admission takes away from the limit whatever the admitted node has said.
> One that is not kept is sent again by the next peer that holds it.

## Keys derived from a stealth secret

A node MUST derive these values from a stealth secret with HKDF-SHA256, with an empty salt, the secret as the input keying material, and this info and length:

| value | info | length in bytes |
| --- | --- | --- |
| initial connection ID | the ASCII text `grove initial`, then the connection ID the opener chose for the acceptor | 20 |
| secret ID | the ASCII text `grove secret id` | 16 |
| node tag | the ASCII text `grove node`, then a [node ID](identity.md#node-id), then 8 bytes that the opener draws at random | 8 |
| secret mark key | the ASCII text `grove secret mark` | 16 |
| beacon key | the ASCII text `grove beacon` | 32 |

The secret mark of a stealth secret, for 8 bytes that an opener draws at random, is the first 4 bytes of the block that AES-128 gives under the secret mark key when it encrypts those 8 bytes followed by 8 zero bytes.

## Packets

A mesh connection MUST use QUIC version 1.
A node MUST set the QUIC bit in every QUIC packet, and MUST NOT offer to receive packets without it.
A datagram whose first byte has the QUIC bit clear is a [beacon](#beacon-datagrams) or the answer to one.
A node MUST NOT put in a connection ID anything by which someone without the stealth secret could recognise the node or the mesh.

A node MUST drop, without answering, a packet that neither belongs to a connection it has open nor [opens one](#first-packets).

> [!NOTE]
> A mesh connection can be recognised as QUIC, and nothing in it that can be read from outside says whose it is.
> The addresses, the port, and the size and timing of datagrams are not hidden.

### First packets

A node MUST protect initial packets as [RFC 9001 section 5.2](https://www.rfc-editor.org/rfc/rfc9001#section-5.2) specifies for QUIC version 1, with the [initial connection ID](#keys-derived-from-a-stealth-secret) in place of the connection ID that the opener chose for the acceptor.
The opener MUST derive it from the stealth secret it is trying, and the acceptor MUST answer under the same one.
A connection is under the stealth secret that its initial packets are protected with, for as long as it is open.

> [!NOTE]
> QUIC encrypts its initial packets under keys that anyone can work out from the packet.
> With the stealth secret mixed in, only a node that holds the secret can read them or make one that is accepted.
> Every later packet is under keys from the TLS handshake alone, so [rotating](connections.md#rotation) the secret changes nothing for a connection that is open.

An opener MUST choose a connection ID of 20 bytes for the acceptor, made of these in order:

| bytes | content |
| --- | --- |
| 8 | drawn at random |
| 4 | the [secret mark](#keys-derived-from-a-stealth-secret) of the stealth secret it is trying, for those 8 bytes |
| 8 | the [node tag](#keys-derived-from-a-stealth-secret) for the node it means to reach and the first 8 bytes, or 8 more bytes drawn at random where it has no given node in mind |

An acceptor MUST take a packet to open a connection only when all of these hold, and MUST otherwise drop it without answering:

- it is an initial packet of QUIC version 1, in a datagram of at least 1,200 bytes;
- the connection ID it names is 20 bytes long, and holds the secret mark of a stealth secret the acceptor [accepts](connections.md#stealth-secrets);
- it authenticates under that same stealth secret.

An acceptor MUST NOT try to decrypt a packet under a stealth secret whose secret mark the connection ID does not hold.

> [!NOTE]
> A node that takes part in hundreds of meshes has that many secrets to check a packet against, and comparing marks costs far less than decrypting.
> A mark proves nothing by itself, since a wrong one matches by chance once in about 4 billion tries.
> Someone who has recorded a real first packet can put its connection ID on rubbish, and each such packet costs the acceptor one failed decryption.

An acceptor with [several identities](identity.md#several-identities) MUST answer as the one that the node tag in the connection ID is for, and as its primary identity where the tag is for none of them.

> [!NOTE]
> The identities of a host share one port, and the acceptor shows its certificate before the opener has said anything else.
> Secret marks and node tags look random to anyone who does not hold the stealth secret.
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

- the opener MUST offer the ALPN identifier of each revision of this protocol that it supports, which is `bes.grove/1` for this one, or for a [hop connection](#hop-connections) the one that marks it and no other;
- the acceptor MUST choose the newest that it supports too, MUST ignore those it does not know, and MUST abort the handshake where it supports none;
- both ends MUST present a [node certificate](#node-certificates), with no other certificate beside it;
- both ends MUST name, as the signature schemes they accept, exactly the algorithms their mesh key statement accepts for mesh keys;
- the acceptor MUST present a node certificate of the identity it [answers as](#first-packets), and the opener one of its primary identity, or of the identity to be admitted where the connection is for an [admission](#admission);
- each end MUST present the node certificate for its mesh key of the strongest algorithm that the other accepts;
- the opener MUST NOT send a server name;
- neither end MUST resume an earlier session, nor send or accept early data.

An end MUST ignore a further certificate, and a server name, that the other sends all the same.

A node MUST abandon a handshake that has not finished after 30 seconds.
A revision of this protocol that a node of the current revision cannot interoperate with MUST use a different ALPN identifier.

> [!NOTE]
> Resuming a session would let a node connect without proving again that it holds its mesh key.
>
> The ALPN identifier covers what follows the handshake.
> The [first packets](#first-packets), what is derived from a stealth secret, and [beacons](#beacon-datagrams) come before it, so another form of any of those has to be tried beside this one.

### Versions that do not work together

An end MUST abort a handshake with the TLS alert `no_application_protocol`, `handshake_failure` or `protocol_version` for these reasons, and MUST NOT use any of the three for another:

- the two have no ALPN identifier, cipher suite, key exchange or mesh key algorithm in common;
- the other end's identity key, or the mesh key in its statement, is of an algorithm the node does not know or accept;
- the other end's mesh key statement has a field with a negative key that the node does not know.

A node has met a version that does not work with its own where it aborts for one of these reasons, where it receives one of these alerts, even after its own handshake has finished, and where a connection is closed with [code 4](#closing-connections) by either end.
A node that was trying to reach a given node MUST take the two to run versions that do not work together where that is the last it met of that node at any address, and the other end has not taken a connection between the two since.
The other end has taken a connection once it has opened a [statement stream](#statement-streams) on it or, for an [admission](#admission), once it has answered the request.
The node MUST take the two to run such versions no longer once the other end has taken one.
The runtime MUST [show its operator](../interface/mesh.md#listing-nodes) while it does.
A node MUST NOT conclude anything of the kind from the refusal of a [hop connection](#hop-connections).

> [!NOTE]
> The alerts can come before the other end has shown who it is, and another node may have the peer's address by now, so one of them alone says nothing certain of the peer.

### Address reports

A host node MUST offer, in its transport parameters, both to send and to receive address discovery reports, and a device node MUST offer neither.
It MUST offer them with the transport parameter given [above](#borrowed-terms), whatever others it offers them with as well.
A node MAY send a report before its [connection checks](#connection-checks) have passed.
A host node MUST act on a report only on a connection with a node it trusts as a host node, only once the connection checks have passed, and only where the report is of a path that goes through no [relay](relaying.md#relay), does not run over an [excluded interface](process.md#excluded-interfaces), and has a route that the host can determine.
It MUST disregard every other report.

> [!NOTE]
> A report tells the other end only its own address.
> The transport parameter is that of a draft, and nodes that know no other would stop learning their addresses if it were given up when the extension is published with another.
> Acting on a report from a node that is not trusted would let it have the host announce an address of its choosing.

### Handshake checks

A node MUST abort the handshake unless all of these hold:

- the other end proves that it holds the mesh key in its node certificate;
- the identity key in the certificate is of an algorithm the node accepts;
- the statement is a valid [signed statement](#signed-statements), signed by that identity key;
- the mesh key in the statement is the certificate's public key;
- where the opener meant to reach a given node, the acceptor is that node.

> [!NOTE]
> TLS has the acceptor show its certificate first.
> A stranger who has got hold of the stealth secret can therefore learn a node's node ID by connecting to it.
> The opener checks that certificate before it shows its own, so a stranger who answers in place of a given node learns nothing of the caller.
> An opener with no given node in mind, such as one following the answer to a [beacon](connections.md#beacons) or trying the addresses of host nodes while it is [connected to none](connections.md#finding-peers), does show itself to whoever answers.

### Connection checks

Once the handshake has finished, and before it sends anything else on the connection or acts on anything it receives there, a node MUST check that all of these hold:

- the mesh key each end presented is of the strongest algorithm that both ends' statements accept;
- the other end is a node this one [trusts](trust.md#trusted-nodes), or the connection is under a stealth secret that is only for an [admission](#admission);
- the counter in the other end's statement is not lower than the highest the node has seen from it.

When only the counter fails, the node MUST send a [counter refusal](#counter-refusals) before it closes the connection, and MUST still act on a counter refusal that it receives there itself.
When only trust fails, the node MUST go on as [untrusted nodes](#untrusted-nodes) sets out.
When anything else fails, the node MUST close the connection without sending anything on it.
A node MUST close a connection it refuses with the [refusal code](#closing-connections), whatever the cause, except that it MUST use code 4 where a mesh key is not of the strongest algorithm.

> [!NOTE]
> The end that is refused can have seen its own checks pass, and learns of the refusal as the connection closes.

> [!NOTE]
> Two nodes restored from old snapshots together each refuse the other for its counter, and neither would recover if each ignored what the other sent.

### Untrusted nodes

A node whose [connection checks](#connection-checks) fail only because it does not trust the other end MUST do what this table sets out:

| what has the node not trust the other end | what it does |
| --- | --- |
| the other end has [departed](trust.md#departure) | closes the connection |
| one or more [removals](trust.md#removal) that it goes by | sends each statement that makes one on a [statement stream](#statement-streams), and closes the connection once the other end has received them, or 30 seconds after sending them |
| the other end is a [device not heard from for a year](trust.md#devices-not-heard-from-for-a-year) | closes the connection |
| none of these | asks for the other end's admissions, with a [summary](#held-statements) that says so, and waits for them |

Until it trusts the other end, a node that is waiting MUST NOT act on anything from it but membership statements and a summary that asks for its own admissions.
It MUST take its connection checks to have passed as soon as the statements it holds make it trust the other end.
It MUST close the connection when that has not happened after 30 seconds, and MAY close it at once where it is already waiting on several others.

A node that is asked for its admissions MUST send, on its statement stream and without waiting for anything more, each statement it goes by that admits it, that admits the signer of one of these, and so on.
It MUST send nothing else until the other end opens another held statements stream.
An acceptor that does not trust the opener MUST NOT send its own admissions until it does.

> [!NOTE]
> A node that has just joined meets nodes that have not heard of it, and may be the only one that can reach them.
> A stranger who has got hold of the stealth secret and connects is shown no admissions, which would name other nodes of the mesh.

### Streams

Every stream a node opens MUST begin with the kind of the stream, a CBOR unsigned integer in deterministic encoding:

| kind | direction | what follows |
| --- | --- | --- |
| 1 | unidirectional | a [counter refusal](#counter-refusals) |
| 2 | unidirectional | [statements](#statement-streams) |
| 3 | unidirectional | [retired secrets](#retired-secrets) |
| 4 | unidirectional | [held statements](#held-statements) |
| 5 | bidirectional | an [admission](#admission) |
| 6 | bidirectional | a [TCP connection](#tcp-connections) to a service |
| 7 | bidirectional | a [UDP connection](#udp-connections) to a service |
| 8 | unidirectional | one [large UDP packet](#udp-connections) |
| 9 | bidirectional | a [service query](#service-queries) |
| 10 | bidirectional | a [path through relays](#paths-through-relays) |
| 11 | unidirectional | [routes](#routes) |

A node MUST refuse a stream of a kind it does not know, and MUST NOT close the connection for it.
Where this spec has nothing more follow on a stream, a node MUST ignore anything that does, and MUST act on what came before it.

A node that refuses or resets a stream MUST do so with one of these application error codes:

| code | why |
| --- | --- |
| 0 | any other reason |
| 1 | the stream is of a kind the node does not know |
| 2 | the node cannot decode what came on it, or it lacks a field it has to have |

A node MUST take a code it does not know as 0.
A node whose stream is refused with code 1 MUST NOT open another of that kind on the same connection.
Where a [statement stream](#statement-streams) or a stream of [routes](#routes) is refused with any other code, the node MUST open another after a wait, which MUST start at no less than 1 second and double each time, up to 60 seconds.
On a new statement stream it MUST go on with the statements it has not sent on that connection, and MUST give the key of each signer again.

> [!NOTE]
> Without the codes, a node could not tell a peer that is too old for what it asked from one that failed, and would go on trying.

### Statement streams

Nodes MUST send one another signed statements, other than those in certificates and counter refusals, on statement streams.
A node MUST open one statement stream on each connection with a node it trusts, other than a [hop connection](#hop-connections) or one for an [admission](#admission), once its [connection checks](#connection-checks) there have passed, whether or not it has a statement to send.
The opener of such a connection MAY close it with the [refusal code](#closing-connections) where the other end has opened no statement stream on it after 35 seconds.
After its kind, a statement stream MUST hold any number of CBOR arrays in deterministic encoding, each of the signer's public identity key and then a signed statement.
A node MUST ignore what an array holds after those two.
The key MUST be a byte string the first time a signer appears on the stream, and null each time after.
A node MUST go by the key for the rest of the stream, whether or not it can decode the statement beside it or knows the key's algorithm.
A node MUST pass over an array whose key is longer than 4,096 bytes, and each later one by the same signer.

A node MUST NOT send a membership statement on the stream until it has the other end's third item of [held statements](#held-statements), or has itself listed no bucket, or 30 seconds have passed since it opened the stream.
Until then it MUST NOT send any other statement on the stream either.
Whenever a node has several statements to send on the stream, it MUST send membership statements ahead of every other kind.

> [!NOTE]
> A statement of another kind counts only when its signer is already trusted, and is not sent again on the same connection.

A node MAY open a further statement stream for statements it has to know the other end has received, such as a [departure](trust.md#departure), and MUST then send those alone on it and finish it.
A node MUST finish a statement stream and go on in another before more than 10,000 signers have appeared on it.

A node MUST judge each statement by itself, and MUST go on reading the stream after one it disregards.
A node MUST pass over anything on the stream that is not such an array.
A node MUST refuse the rest of a stream that is not CBOR in deterministic encoding, on which one item is longer than 1,048,576 bytes, or on which more than 10,000 signers have appeared.

> [!NOTE]
> The opening of the stream tells the other end that its connection was not refused.

> [!NOTE]
> A public identity key is about 2 KB and many statements can share a signer, so it is sent once.
> The receiver has no need to trust whoever sent the key, since only the right one has the node ID in the statement.

### Held statements

On each connection that is to have a [statement stream](#statement-streams), once its [connection checks](#connection-checks) have passed, a node MUST compare with the other the statements that each holds to pass on, so that each sends the other only what it lacks.
The statements compared are its membership statements, [stealth secret statements](#stealth-secret-statements), [secret endings](#secret-endings) by host signers that it trusts, statements of [unknown kinds](#unknown-kinds), and the latest announcement by each node that it trusts or that is an [unread node](trust.md#unread-node) to it.
A node MUST NOT pass on an announcement by any other node, unless it takes the announcement for a statement of an unknown kind.
They are taken in two sets, and the member set is made of:

- each membership statement that removes no node and admits at least one, all of them with the [node type](#membership-statements) 4 and neither end of the connection among them;
- each announcement, and each statement of a kind that is not in the [table of kinds](#signed-statements), whose field 2 says that a [device node need not hold it](#unknown-kinds), unless either end of the connection signed it.

The main set is every other.
A node MUST put a statement in its set by what the statement says, including what the node disregards, and in the main set where it cannot read what decides it.

A statement is in the bucket numbered by the first byte of its statement ID, from 0 to 255.
The hash of a bucket is the first 16 bytes of the SHA-256 digest of the statement IDs in it, in ascending order and joined, which for an empty bucket is that of no bytes.
The hashes of a set are those of its 256 buckets in order, as one byte string.

A node MUST open one stream for the comparison, and after the stream's kind MUST send these three items, each in CBOR in deterministic encoding, in this order, and nothing more:

1. a summary, which is a map with the fields below;
2. once it has the other end's summary, an array of two byte strings, for the main set and then the member set, of the numbers of the buckets, one byte each in ascending order, whose hash in the summary differs from the one this node takes over what it [would send](#what-is-sent) of that set;
3. once it has the other end's list of buckets, an array of two byte strings, for the main set and then the member set, of the first 16 bytes of the statement ID of each statement it holds in the buckets of that set that are listed, in ascending order.

The fields of a summary are:

| key | field | type |
| --- | --- | --- |
| 1 | what the node asks for, from the table below | unsigned integer |
| 2 | the hashes of its main set | byte string |
| 3 | the hashes of its member set | byte string |

| value | the node asks for |
| --- | --- |
| 0 | the other end's own admissions alone, since it [does not trust it yet](#untrusted-nodes) |
| 1 | the main set alone, since it is a device node, and need not keep the rest |
| 2 | both sets |

A summary MUST leave out the hashes of the main set where the node asks with 0, and those of the member set where it asks with 0 or 1, and MUST otherwise have both.
A node MUST ignore the items after the first two of a list of buckets or of statement IDs.
A node MUST list no bucket of the member set where either end asks with 1.
A node that asks with 0 MUST send the summary alone, and MUST open another stream for the comparison once its connection checks have passed.

#### What is sent

What a node would send the other end is its main set, and its member set as well where the other end asks with 2.
Of what it would send, a node MUST send first on its [statement stream](#statement-streams) only the statements in the buckets it listed, less those that the other end's third item names for either set.
Where the other end asks with 1, the node MUST leave out every statement of the member set for as long as the connection is open.

A node MUST read a summary of up to 65,536 bytes.
It MUST take a summary that asks with a value it does not know as one that asks with 2 where it has the hashes of both sets, and with 1 where it has those of the main set alone.
It MUST take any other summary that asks with such a value, and one that is longer, that it cannot decode or that lacks a field it has to have, as one that asks with 2 and matches no bucket.
It MUST take a list of buckets that it cannot decode as one that lists them all, and a third item that it cannot decode as one that names nothing.
It MUST refuse the rest of a stream that is longer than 16,777,216 bytes.

> [!NOTE]
> An ML-DSA signature is over 3 KB, and a mesh of many devices holds hundreds of admissions and announcements, so sending everything on each connection would take a poor link minutes.
> Two nodes that hold the same exchange at most about 8 KB each way, however large the mesh.
> Where they differ, each lists only the buckets that differ, so the cost follows the difference.
> A device need not keep the admissions of other device members, or their announcements where those say so, so the two sets are compared apart, and a device and a host that agree on the rest find nothing to list.
> Two nodes of different versions have to put each statement in the same set, or they would send it again on every connection.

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
A node that is handed a statement of kind 1 that its own identity key signed MUST act on the counter in it, whatever else the statement has or lacks.

> [!NOTE]
> The node that is refused acts on this as [counters](identity.md#counters) sets out.
> A node restored to an older version can be handed a statement it made under a newer one, about a mesh key of an algorithm it does not know.

### Closing connections

A node MUST close a connection with one of these application error codes and an empty reason:

| code | why the node closes it | what the other end does |
| --- | --- | --- |
| 1 | it refuses the other end | takes itself to have been refused |
| 2 | the connection is [out of use](connections.md#open-connections) | takes the node to be within reach, and opens no connection to it until it has a use for one |
| 3 | the node is stopping, is moving load, or has finished an [admission](#admission-grants) | connects again where it still has a use for a connection, at once after an admission and otherwise at a moment drawn at random within 5 seconds |
| 4 | it does not work with the version of the protocol that the other end runs | takes the two to run [versions that do not work together](#versions-that-do-not-work-together), and tries again as it would after failing to connect |

A node MUST close every connection with code 3 when it stops.
A node MUST ignore a reason that comes with a code.
A node MUST take any other code, and a connection that ends without a code or times out, as a connection lost.
A node MUST still act on each signed statement that had reached it on a connection when the other end closed it, whether or not it had read the statement by then.
A node that closes a connection once the other end has received something on it MUST first give the other end a second to read it, unless the other end closes the connection sooner.

> [!NOTE]
> That something has arrived does not say that the other end has read it, and the closing of a connection can take from a node what it has not read.
> A node that hears that the other end has [departed](trust.md#departure) [closes the connection](trust.md#trusted-nodes), so one that leaves seldom waits for the whole second.

> [!NOTE]
> A peer cannot otherwise tell a node that is restarting from one that has refused it.
> The random wait spreads out the nodes that a stopping node had been connected to.
> A code that a node does not know is treated as a lost connection, so that a later reason for closing costs an older node no more than an outage would.

## Service traffic

This section applies to the traffic of [mesh services](services.md) between the client's node, which opens a connection to a service, and the exposing node.
Every CBOR value in it MUST be in deterministic encoding.

### Connection requests

A client's node MUST open one stream for each connection to a service, of kind 6 for TCP and kind 7 for UDP.
After the kind, it MUST send a request, which is a CBOR map with these fields:

| key | field | type |
| --- | --- | --- |
| 1 | the service's port | unsigned integer |
| 2 | for TCP, the numbers of the [compression formats](#compressed-traffic) the client's node has, most preferred first, left out where it has none | array of unsigned integers |

The exposing node MUST answer on the same stream with a CBOR map with these fields:

| key | field | type |
| --- | --- | --- |
| 1 | a result from the table below | unsigned integer |
| 2 | the service's name, left out where the result is 1 or 4 | text string |
| 3 | for TCP, the number of the compression format that both directions use, left out where there is none | unsigned integer |

| result | meaning |
| --- | --- |
| 0 | the connection is open |
| 1 | the node exposes no service at that port and protocol that the client's node can use |
| 2 | the target refused the connection |
| 3 | the target could not be reached, or the service has no target |
| 4 | the request has a field with a negative key that the exposing node does not know |

The exposing node MUST answer 1 both where it has no such service and where the service's [access](services.md#access) leaves the client's node out or [node types](overview.md#node-types) do not allow it, and MUST NOT otherwise let the two be told apart.
It MUST answer 4 whether or not it has the service.
It MUST answer 0 to a request for a TCP connection only once the target has accepted a connection.
It MUST finish the stream after any other answer.
A client's node that stops waiting for the answer, because its client has gone away or the [time allowed](services.md#traffic) has passed, MUST reset the stream.
An exposing node whose stream is reset before it has answered MUST stop trying the target, and MUST reset a connection the target has accepted.
A client's node MUST take a result it does not know as 3, and likewise a stream that the exposing node refuses or resets before it has answered.
It MUST take a service's name that breaks the [name rules](../language/overview.md#names) as left out.
It MUST reset the stream where the answer gives a compression format that its request did not.
It MUST NOT send anything more on the stream before it has the answer.
A node MUST reset the stream where a request or an answer is one it cannot decode, lacks a field it has to have, or is longer than 65,536 bytes.

> [!NOTE]
> The exposing node knows who is asking from the connection the stream is in, so the request does not say.
> A port above 65,535 is that of a [built-in service](services.md#built-in-services), so a node that has none there answers 1 as for any other.

### TCP connections

Once a TCP connection is open, each end MUST send on the stream the bytes that its client or target sends, as they are where the answer gave no compression format, and as [compressed traffic](#compressed-traffic) otherwise.
A node MUST finish its direction of the stream once its client or target has finished sending, and MUST go on carrying the other direction.
Where the connection to its client or target is reset or lost, it MUST reset both directions of the stream.

### Compressed traffic

| format | number |
| --- | --- |
| Zstandard, [RFC 8878](https://www.rfc-editor.org/rfc/rfc8878) | 1 |

Where the service's [compression](services.md#compression) is on, the exposing node MUST choose the first format in the request that it has.

Each direction MUST then be a sequence of blocks, each a kind of one byte, a length of 3 bytes with the most significant first, and that many bytes.

| kind | the bytes are |
| --- | --- |
| 0 | traffic as it is |
| 1 | compressed traffic that begins a new Zstandard frame |
| 2 | compressed traffic that continues the frame of the last block of kind 1 or 2 |

The length MUST be from 1 to 65,536.
A node MUST be able to recover all the traffic that a block was made from once it has that block and those before it.
A frame MUST have a window size of at most 1 MiB, MUST NOT use a dictionary, and need not be ended before another begins.
A node MUST decompress traffic no faster than its client or target takes it.
A node MUST reset the stream where a block is of a kind it does not know, breaks these rules or cannot be decompressed.

> [!NOTE]
> A sender tries a block, and sends it as it is where compressing did not make it smaller.
> What it tried is then missing from the frame at the other end, so its next compressed block begins another.
> A few bytes can decompress to a great many, which costs nothing where they are only decompressed as they are read.

### UDP connections

The traffic of a UDP connection MUST be carried apart from its stream, on which nothing follows the answer.
A UDP connection's number is the stream ID of its stream.
Either end MUST close the connection by finishing its direction of the stream or resetting it, and MUST do so once the connection has been [quiet](services.md#traffic) for long enough.
The other end MUST then do the same.

A client's node MUST hold at least the first packet its client sends until it has the answer.
Where the answer is not 0, it MUST drop the packets it holds, and MUST wait at least one second before it asks again for the same address and port of a client.
A node MUST carry each packet, in either direction, on the connection that has the UDP connection's stream, in one of these:

| packet | carried in |
| --- | --- |
| one that fits | a [service datagram](#service-datagrams) of kind 1 |
| a larger one | a stream of kind 8, which holds, after its kind, the connection's number as a CBOR unsigned integer, then the packet's payload, and nothing more |

A node MUST drop a packet whose number is not that of a UDP connection open on the connection it came on.
A node MUST refuse a stream of kind 8 whose payload is longer than 65,527 bytes.

### Service datagrams

Every node MUST offer, in its transport parameters, to receive QUIC datagrams.
A QUIC datagram MUST begin with its kind, a CBOR unsigned integer:

| kind | what follows |
| --- | --- |
| 1 | a UDP connection's number, a CBOR unsigned integer, and then the payload of one packet of it |
| 2 | an ICMPv6 message, from its type to its end |
| 3 | a path's number, a CBOR unsigned integer, and then a [relayed packet](#relayed-packets) |

A node MUST drop a datagram of a kind it does not know.
The checksum of an ICMPv6 message MUST be that of a packet from the [mesh address](addresses.md#mesh-address) of the node that sends it to that of the node it is for.
A node MUST answer an echo request with an echo reply in a datagram of kind 2, and MUST drop an ICMPv6 message of a type that it does not carry.

### Service queries

A node that asks a peer which services it [offers](services.md#discovery) MUST open a stream of kind 9 for the query.
After the kind, it MUST send a CBOR map of what narrows the query, which is empty for every service, and finish its direction.
The map MAY have these entries:

| key | entry | type |
| --- | --- | --- |
| 1 | the service's name | text string |
| 2 | tags, all of which the service has | array of text strings |
| 3 | the service's protocol number | unsigned integer |

The peer MUST leave out of its answer each service that does not meet every entry it knows.
It MUST reset the stream with [code 2](#streams) where it cannot decode the query, or where an entry it knows has another type, tags that it cannot read aside.
It MUST answer with a CBOR array holding, for each service that the asking node can use, a map with these fields:

| key | field | type |
| --- | --- | --- |
| 1 | the service's name | text string |
| 2 | its port | unsigned integer |
| 3 | its protocol number | unsigned integer |
| 4 | its tags, left out where it has none | array of text strings |

The peer MUST then finish the stream.

The asking node MUST leave out of what it reports a service that lacks a name, a port or a protocol number, one with a protocol number it does not know, one whose name breaks the rules for [exposed services](services.md#exposed-services), and one that does not meet what the query asked for.
It MUST leave out of a service's tags each that breaks those rules, and all after the first 16 that do not.
It MUST take a peer that answered more widely than it asked to have answered, and MUST NOT report it as one it could not ask.
A node MUST refuse the rest of a query longer than 65,536 bytes, and of an answer longer than 1,048,576 bytes.

> [!NOTE]
> A peer that does not know how to narrow a query answers with more than was asked for, and never with less, so the asking node is the one that decides what matches.

## Relaying

This section applies to [relaying](relaying.md): how nodes learn what paths there are, how one is opened, and what is carried over it.
Every CBOR value in it MUST be in deterministic encoding.

A cost is an unsigned integer, in thousandths of the unit that [relay costs](relaying.md#relay-cost) are given in.
What a hop costs is what its [measured quality](relaying.md#measured-quality) adds.
For a node it has no connection open with, a node MUST go by what it last measured, or by a cost of 0 where it has never measured any.

### Routes

A node that relays MUST open one stream of routes on each connection with a node it trusts, other than a [hop connection](#hop-connections), once its [connection checks](#connection-checks) have passed, or when its relaying is turned on after that.
After its kind, the stream MUST hold any number of CBOR maps, each a change to what the node has said before on that stream:

| key | field | type |
| --- | --- | --- |
| 1 | the relay cost of the node itself | unsigned integer |
| 2 | the routes that are new or have changed | array of routes |
| 3 | the node IDs of the nodes it no longer has a route to | array of byte strings |

The first map MUST have field 1, and any map MAY leave out a field that has nothing to say.
A route is a CBOR map with these fields:

| key | field | type |
| --- | --- | --- |
| 1 | the node ID of the node it leads to | byte string |
| 2 | the node IDs of the relays between the sender and that node, in order from the sender, left out where the sender reaches the node directly | array of byte strings |
| 3 | what the path costs from the sender on, which is its hops and those relays, without the sender's own relay cost | unsigned integer |

To each node it has a stream of routes to, a node MUST send one route to every other node that it trusts and has a path to, including one it has no connection open with but takes to be [within reach](connections.md#open-connections).
That route MUST be the one of lowest cost among those that do not go through the receiver, and where every route does, the node MUST send none.
A node MUST send a [device node](overview.md#host-node-and-device-node) only the routes that lead to host nodes.
A node MUST send a route again when its relays change, and when its cost has changed since it was last sent by more than a tenth and by more than 100.
It MUST send word of a route it no longer has as soon as it knows, and MAY gather other changes for up to one second.
A node whose relaying is turned off MUST withdraw every route it has sent.

A node MUST disregard a route that names itself or names any node twice.
It MUST NOT use a route that leads to or through a node it does not trust, but MUST hold it, and MUST judge it again whenever [which nodes it trusts](trust.md#trusted-nodes) changes.
It MUST take a route to cost no less than the [default relay costs](relaying.md#path-choice) of the relays on it, and the sender's relay cost to be no less than the default for its kind of node.
What a path through the sender costs the receiver is the hop between them, the sender's relay cost and the route's cost together.

A node MUST forget the routes a node has sent once it has no connection with that node other than a [hop connection](#hop-connections), unless the last was closed for being [out of use](connections.md#open-connections).
It MUST keep them then until that node opens another stream of routes, which takes the place of every one before it, or until it fails to reach that node.
A node MUST refuse the rest of a stream that it cannot decode, on which one map is longer than 1,048,576 bytes, or whose routes come to more than 16,777,216 bytes together, and MUST then forget the routes it had from it.

> [!NOTE]
> A route to a node that has just joined can arrive before the admission of that node does, and would not be sent again.
> On a local network the delay is so short that it can double from one moment to the next, which changes the cost by far too little to alter which path is chosen.
> Naming the relays keeps a route from ever going round in a circle, and lets each node check the cost it is told.
> Routes are not signed statements: each is one node's own word to its neighbour, over a connection that already proves whose word it is, and a signature many times its size would have to be made each time a hop went up or down.
> A node that lies about its routes gains only traffic it cannot read, and the two ends find out that a path does not work when they try it.
> Many phones can come and go at a busy node, and a phone has no use for a route to another.

### Paths through relays

A node opens a path by opening a stream of kind 10 to the first relay on it, and each relay opens one to the node after it.
Where both nodes of a hop support [hop connections](#hop-connections), its stream MUST be on one, which the node opening the stream MUST open first where the two have none.
Otherwise, and where a hop connection is not open after 3 seconds, the stream MUST be on another connection between the two that has a direct path.
A node MUST take a request for a path on a connection of either sort.
After the kind, it MUST send a request, which is a CBOR map with these fields:

| key | field | type |
| --- | --- | --- |
| 1 | the node IDs of every node on the path, in order from the node it starts at to the node at the other end | array of byte strings |
| 2 | the use of the path, which is 1 where it is in use, and 2 where it is a [backup](relaying.md#changing-paths) | unsigned integer |

A node MUST take a use that it does not know as in use.

The receiver MUST take its own place on the path from where the request names it, and MUST send the node after it the bytes of the request that it received.
It is the node at the other end where it is the last that the request names.

The receiver MUST answer on the same stream with a CBOR map with these fields:

| key | field | type |
| --- | --- | --- |
| 1 | a result from the table below | unsigned integer |
| 2 | the node ID of the node whose result it is | byte string |

| result | meaning |
| --- | --- |
| 0 | the path is open |
| 1 | the node does not relay |
| 2 | the node cannot reach the next one |
| 3 | the node does not trust the next one, or a node at either end of the path |
| 4 | the hop to the next node cannot carry a packet of 1,200 bytes |
| 5 | the node is relaying for as many paths as it can |
| 6 | the request has a field with a negative key that the node does not know |

A relay MUST answer 0 only once the node after it has.
A relay that is given an answer MUST pass back the bytes it received, whatever is in it, and MUST take the path to be open only where it can decode the answer and the result is 0.
A node MUST finish the stream after any other answer that it sends or passes back, and a relay MUST then end its stream to the next node.
It MUST answer 2 where it cannot connect to the next node, or loses its hop to that node before the answer comes.
The node the path starts at MUST reset its stream where it has no answer after 10 seconds, and a relay MUST NOT set a limit of its own on the wait.
A node MUST answer 3 to a request that names any node twice, or that does not name it after the node the path starts at.
A node MUST reset the stream where a request is one it cannot decode or lacks a field it has to have, where the answer is so at the node that the path starts at, or where anything on the stream is not CBOR in deterministic encoding or is longer than 65,536 bytes, and MUST take a stream reset before it is answered, and a result it does not know, as 2.

A node whose request is refused or times out MUST pass over that path and ask for the next best one it knows of.
It MUST ask again for a path it has passed over only once a route it depends on has changed, after at least 30 seconds, or without a field that the answer was a result 6 to.

Once the path is open, the node it starts at MUST send a change of use on the stream each time the use of the path changes, which is a CBOR map with the new use in field 2, as in the request.
A node MUST leave the use as it was where that map has no field 2.
Each relay MUST pass on, in both directions, the bytes of every map that comes on the stream once the path is open, whatever is in it.
A relay that is at its [limit](relaying.md#relaying) MUST read no more from the stream until it has room for what it has read, and MUST NOT drop any of it for being over the limit while the path is open.
The two ends of the path MUST ignore one that they make nothing of.
Any node on the path MAY close it, by finishing or resetting its streams of the path.
A relay that sees one of its two streams end MUST end the other.
It MAY drop what it has still to pass on 3 seconds after one of the two was finished, or as soon as the connection that either is on closes.
A relay MUST close a path when its relaying is turned off, when it loses the hop on either side, and when it stops trusting the next node or a node at either end.

> [!NOTE]
> Bytes passed on as they came keep what a relay of an older version does not know, so two newer nodes can use it through that relay.
> In the direction of the node the path starts at, no map follows the answer in this version of the protocol.
> A later relay could say there that it is about to stop.
>
> With the whole path in the request, the node at the other end can show an operator each relay that it is [reached through](../interface/mesh.md#listing-nodes).
> Relays that each timed the wait would give up in order from the first, before one further along could say what was wrong.
> A relay further along takes the word of the one before it for where a path starts.
> It goes by that only to refuse a node it has removed and to show an operator [what is relayed](relaying.md#relay-activity).
> The two ends prove who they are to each other, as they do on any connection.

### Hop connections

A node MUST open a hop connection directly, and where it already has a direct path to the other node, MUST open it to the address that path goes to.
The opener MUST mark a hop connection by offering on it, as its only ALPN identifier, `bes.grove/1 hop`, and MUST NOT offer multipath on it.
A node MUST take every connection without that identifier to be an ordinary one, whether or not multipath is offered on it.

A node that supports hop connections MUST offer multipath on every ordinary connection, and one that does not support them MUST NOT offer it on any.
A node MUST open a hop connection only to a node that has offered multipath on an ordinary connection between the two that is open.
In everything else that this spec requires of the opening of a connection, a hop connection MUST be as any other.
A node MUST NOT send routes on a hop connection, or carry an app's connection to a [service](services.md) over one.
Either end MAY open streams of kind 10 on it, whichever of them opened the connection.

> [!NOTE]
> A QUIC implementation can size every datagram on a connection for the smallest of its paths, those held as a backup included.
> A path through relays carries smaller packets than a hop does, so a connection that has one can be left with no room for a packet of 1,200 bytes on its way between two other nodes.
> With one path and no other, a hop connection also cannot send a relayed packet through a further relay.
> A node behind address translation can be reached at the address of a path it is already using, so either end can open a hop connection.
> Nodes with one path to a connection and nodes with several are found in the same mesh, and each relays for the other on whichever connection both have.

### Relayed packets

A packet between the two ends of a path MUST be carried over each hop as one QUIC datagram of [kind 3](#service-datagrams) on the connection that has the path's stream, which holds, in order:

1. its kind;
2. the path's number on that hop, which is the stream ID of the path's stream there, a CBOR unsigned integer;
3. the packet, which is what the two ends would have sent each other as the payload of one UDP datagram.

A relay MUST pass on the packet unchanged.
A node MUST carry a packet over a hop alone, and never through a further relay.
A relay MUST NOT look at what is in the packet.
A node MUST drop a packet whose number is not that of a path open on the connection it came on, and one too large for the next hop.
The node at the end of the path MUST drop one whose first byte has the QUIC bit clear.
A relay MUST drop what it cannot send on in time, or within its own [limit](relaying.md#relaying), and MUST NOT tell either end that it has.

> [!NOTE]
> The two ends see a relay's limit as they see any slow network, and send no faster than it allows.
> A path that crossed another path would add a layer of encryption at each crossing, and could lead back to itself.

### Connections over several paths

A connection through relays MUST be an ordinary mesh connection, with everything this spec requires of one, whose packets travel as [relayed packets](#relayed-packets).
Where both ends of a connection offer [multipath](#hop-connections), they MUST allow each other at least 8 paths at a time.
A connection on which either does not has the one path it was opened with, and where that goes through relays, each end MUST go on trying to open a new connection to the other directly.
The rest of this section applies to such a connection only as far as one path allows.

The opener of a connection MUST choose which of its paths are in use and which are backups, and MUST give each path the status that says so.
The acceptor MUST give each path the status that the opener last gave it, and MUST send only on paths that are in use while any of them works.
The opener MUST tell each relay on a path the same.

Either end MUST abandon a path that has stopped working, unless the connection has no other.
The opener MUST then put the backup in use, or where there is none, MUST at once open the next best path it knows of and put that in use.
While a connection has no direct path, whether it lost one or never had one, the opener MUST go on trying to add one.

Only the opener of a connection can add a path to it.
Once a connection has had no direct path for 30 seconds, the acceptor MUST go on trying to open a new connection to the opener directly.

Two nodes that have several connections with each other, hop connections aside, MUST begin everything on the same one, which is the first of them by these, in order:

1. the one where the [counters](identity.md#counters) of the two mesh key statements presented on it add up to more;
2. one that has a direct path, ahead of one that has none;
3. one opened by the node whose node ID sorts first byte by byte;
4. the one opened last.

A node MUST compare the sums in full where they are longer than 64 bits.

The two nodes MUST close each of the others once it is no longer [in use](connections.md#open-connections).
A node MUST NOT take a connection to have stopped working because the counters on it are lower.

A node that waits for the answer to a [connection request](#connection-requests) or a [service query](#service-queries) MUST give up that stream and begin again on the first of its connections with the other node, once the other node has presented a higher counter on that one than on the one it waits on.

> [!NOTE]
> What was sent on a path that has died is sent again only once the path is abandoned, so making it a backup is not enough.
> Two ends that chose separately could each keep a path that the other had given up.
> A node that is killed or loses power closes nothing, and its peers hold its old connections until they time out.
> It raises its counter as it starts again, so what is begun with it goes on a connection it has opened since.
> That comes ahead of a direct path, since the node may be back within reach only through relays while its old direct connection is still open.
> Each end sees both counters, and both sums are the same at either end.
> A lower counter is no sign that a connection is dead: a node raises its counter when it replaces its mesh key too, and one process of a node raises it for them all.
> Two hosts that lose their direct path together can each open a connection through relays at the same moment, and both then have to keep the same one.
> A host behind address translation opens its own connections, so the connections it can move back to a direct path are usually the ones it already has.

## Tickets

A [ticket](joining.md#ticket) MUST be the ASCII text `seedling-ticket-1.` followed by a CBOR map in deterministic encoding, written in base64url without padding.
The map MUST have these fields:

| key | field | type |
| --- | --- | --- |
| 1 | the node ID of the signer where the ticket is redeemed | byte string |
| 2 | the addresses of that signer, as [invites](joining.md#invites) sets out | array of addresses, as in an [announcement](#announcements) |
| 3 | the token | byte string |
| 4 | the stealth secret made for the invite | byte string |
| 5 | the [DNS names](connections.md#finding-peers) of that signer | array of names, as in an [announcement](#announcements) |

The token MUST be 32 bytes drawn from a cryptographically secure random number generator.
A ticket MUST carry at least one address or name, and MUST NOT carry an address or a name that a node may not [announce](#announcements).
A node reading a ticket MUST ignore white space anywhere in it.
It MUST refuse a ticket that begins with any other text or that it cannot decode.

> [!NOTE]
> A terminal or a mail program can wrap a ticket over several lines.

## Admission

A host [redeems a ticket](joining.md#admission) by opening a connection to the node the ticket names, under the ticket's stealth secret, and opening one [stream](#streams) of the admission kind on it.
On a connection under an invite's stealth secret, the two ends MUST NOT open any other stream but a [counter refusal](#counter-refusals).

Everything on an admission stream after its kind MUST be in deterministic encoding.
An end MUST refuse a map there that it cannot decode or that is longer than 1,048,576 bytes.
An end MUST give an admission up when 30 seconds pass with nothing arriving that it waits for.
An end that gives an admission up, or that refuses what it receives, MUST change nothing about its own mesh.
It MUST close the connection with [code 4](#closing-connections) where that is because of a field or an item it does not know, and it has no answer to give that says so.
It MUST use code 4 as well where it refuses a [grant](#admission-grants) for having no statement of the secret that it can go by, and the grant has a stealth secret statement by a host signer it trusts that it cannot check because the signer's key is of an algorithm it does not know.

### Admission request

The opener MUST send a CBOR map with these fields:

| key | field | type |
| --- | --- | --- |
| 1 | the token | byte string |
| 2 | the host nodes the opener [trusts](trust.md#trusted-nodes), its host's own [identities](identity.md#several-identities) left out | array of hosts |
| 3 | the number of device nodes it trusts | unsigned integer |
| 4 | the [environments](joining.md#canopy-nodes) of the Canopy nodes it trusts | array of byte strings |

A host is a CBOR map with the node ID of a host node, as a byte string with the key 1, and its [description](addresses.md#descriptions) where it has one, as a text string with the key 2.

The acceptor MUST answer with a CBOR map, whose first field, with the key 1, is an unsigned integer: 1 where it accepts the invite, and 2 where it refuses.
Where it accepts, the answer MUST have these fields as well:

| key | field | type |
| --- | --- | --- |
| 2 | the host nodes the acceptor trusts, its host's own identities left out | array of hosts |
| 3 | the number of device nodes it trusts | unsigned integer |
| 4 | the environments of the Canopy nodes it trusts | array of byte strings |
| 5 | the [node type](#membership-statements) with which it is to admit the opener | unsigned integer |

Where it refuses, the answer MUST also have the key 6, an unsigned integer that says why:

| value | meaning |
| --- | --- |
| 1 | the token is not that of an invite the acceptor can redeem for this node |
| 2 | the two meshes are of different environments |
| 3 | the acceptor holds a [removal](joining.md#admission) of the opener by a node it trusts, or the opener has [departed](trust.md#departed-node) |
| 4 | another node of the mesh has the opener's [mesh address](addresses.md#mesh-addresses) |
| 5 | the acceptor is itself joining another host, or is leaving its mesh |
| 6 | the request, or a host in it, has a field with a negative key, or an item, that the acceptor does not know |
| 7 | the acceptor can admit the opener only once the opener runs a later version |

An end MUST take a value it does not know, in this table or as the first field, as a refusal with no reason given.
It MUST take an answer that accepts with a node type it does not know as a refusal for the reason 7.

Two meshes are of different environments where each end gives at least one, and the two do not give the same ones.
An end trusts no other node, for what follows, where it gives no host node and no device node.

An opener that is to refuse the admission, or that has to ask its operator to [confirm it](joining.md#joining-two-hosts), MUST close the connection when it has the answer.
Once its operator has confirmed, it MUST present the token again on a new connection, and MUST ask them again where the answer then has a host node that they were not shown.

> [!NOTE]
> An operator can take longer to decide than a connection stays open, and nothing has been signed by then.

### Admission grants

An opener that goes on MUST send its own grant, and the acceptor MUST then send its own.
Neither end MUST act on the other's until it has the whole of it.
A grant MUST be a CBOR map with these fields, followed by signed statements in the form of a [statement stream](#statement-streams), and then the end of the stream:

| key | field | type |
| --- | --- | --- |
| 1 | the number of a stealth secret | unsigned integer |
| 2 | that secret | byte string |

The opener's grant MUST give the current stealth secret of its mesh, or have neither field where the opener gave no node in its request.
The acceptor's grant MUST give the stealth secret that [both are to have](joining.md#stealth-secrets-of-two-meshes).

The statements in each grant MUST be:

- in the acceptor's, first the membership statement by which it admits the opener;
- every other membership statement that the receiving node is to [keep](trust.md#passing-on-statements);
- where both ends trust other nodes, a [statement](#stealth-secret-statements) of the secret in its grant by a host signer that the sender trusts, which is the sender itself where it is one.

The acceptor MUST have saved its admission of the opener, and the secret both are to have, before it sends its grant.
The opener MUST refuse a grant that does not start with an admission of it signed by the acceptor, or whose secret is not the one that both are to have.
The opener MUST sign its own admission of the acceptor once it has the acceptor's grant, and MUST have saved both before it acts on either.
Where an end already goes by an admission of the other that it has itself signed, it MUST use that one and not sign another.

Both ends MUST then close the connection with the [code to connect again](#closing-connections), and each MUST connect to the other under the stealth secret that both now have.

> [!NOTE]
> The connection under the mesh's own secret is what [uses the invite up](joining.md#invites), so an admission cut off at any point can be tried again.
> The opener's admission of the acceptor, and any statement either gained since, reach the other end over that connection.
> The acceptor has the opener's statements before it signs, since a host that trusted no other node also signs the [removals](joining.md#joining-two-hosts) that the other end has made.

## Beacon datagrams

A [beacon](connections.md#beacons), and the answer to one, MUST each be a datagram of these parts, in this order, which a node of this version MUST make 46 bytes long:

| part | length in bytes | value |
| --- | --- | --- |
| first byte | 1 | drawn at random, with the [QUIC bit](#borrowed-terms) then cleared |
| nonce | 12 | drawn at random |
| sealed part | 33 for a node of this version | the contents below, sealed with AES-256-GCM under the [beacon key](#keys-derived-from-a-stealth-secret), with that nonce and with the first byte as the associated data |

The contents are:

| part | length in bytes | value |
| --- | --- | --- |
| kind | 1 | 1 for a beacon, 2 for an answer |
| value | 16 | drawn at random for a beacon, and the beacon's own for an answer |

### Beacon sending

A node that [sends beacons](connections.md#beacons) MUST send them from the [mesh port](connections.md#mesh-port) to the mesh port, on each of its local networks, at the all-nodes address over IPv6 and at `255.255.255.255` over IPv4.
It MUST send one under each of its mesh's stealth secrets that it [accepts](connections.md#stealth-secrets), and MUST NOT send one under an invite's.
A node MUST NOT join a multicast group in order to send or receive beacons.

A node that goes on sending beacons because it cannot reach a peer it [expects to reach](connections.md#beacons) MUST wait between them.
The wait MUST start at no less than 5 seconds and double each time, up to one hour, and each MUST be shortened by an amount drawn at random up to half of it.
It MUST start again when the node's network changes.

> [!NOTE]
> A host tells its local network which multicast groups it has joined, so a group of the mesh's own would give the mesh away.
> Every host already receives what is sent to these two addresses.

### Beacon answers

A node that [answers a beacon](connections.md#beacons) MUST do so from the mesh port, to the address and port it came from, and under the stealth secret it was sealed with.
A node MUST drop, without answering, a datagram with the QUIC bit clear when any of these holds:

- it is shorter than 46 bytes or longer than 1,200, or its sealed part does not authenticate under a stealth secret of the node's mesh that it accepts;
- its kind is one the node does not know;
- it came from outside the local network it arrived on;
- it is a beacon the node sent itself;
- it is an answer whose value is not that of a beacon the node sent in the last 10 seconds.

A node MUST ignore whatever a sealed part holds after the contents it knows, and MUST NOT make its answer any longer for it.

A node that receives an answer to its beacon MUST open a connection to the address and port the answer came from, under the same stealth secret and with [no given node in mind](#first-packets), unless it already has a connection open to that address.

> [!NOTE]
> Someone who recorded a beacon can send it again on any network where nodes of the same mesh are, and see that they answer.
> That shows them no more than sending again the recorded [first packet](#unsent-packets) of a connection does.
