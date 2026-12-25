# Plan: hidden, encrypted connections between two mesh nodes

The behaviour is in R10's mesh specs, and the formats are in this card's own spec, Mesh wire formats (MWIR). R10's plan has the order of work, the cryptography choices and the prototypes.

## Notes from drafting the spec

- **`noq` answers strangers in a third way** that R10's plan doesn't list. A short-header packet with a connection ID it once issued gets a stateless reset after the connection has ended (`Endpoint::handle` in `noq-proto` 1.7.0), so a recorded packet sent again would be answered. A connection ID generator whose `validate` always fails turns this off. The same reset is sent for initial packets when the endpoint has no server config, so give every endpoint one.
- **`grease_quic_bit` is on by default** in `EndpointConfig` and has to be turned off, since the filter tells beacons from QUIC by that bit.
- **One `noq` endpoint for each accepted stealth secret**, all behind the filter on one socket, is the simplest fit: `noq` takes one crypto config per endpoint, and has no way to say which secret a packet came under. Not tried yet.
- **The filter adds no bytes to a datagram.** R10's measurements leave about 5 bytes to spare on a link with an MTU of 1,280. It has to work through each segment where `noq` hands over several datagrams at once.
- `aws-lc-rs` has AES-256-CTR with a caller's counter block (`cipher::EncryptingKey::ctr`), and makes ML-DSA keys from a 32-byte seed (`PqdsaKeyPair::from_seed`). The seed is what to keep and seal, since it is small enough for a TPM.
- The TPM code is in `crates/linux`, behind the `KeyStore` trait in `seedling-core`, which grove can't depend on. Grove needs a trait of its own for keeping keys, which that code then serves.
- The provider in `seedling-protocol` lists X25519 and others beside X25519MLKEM768. Grove takes that provider and narrows its groups to the one.

- **Measure the handshake.** By estimate, the acceptor's certificate brings its first reply to about the three times what it has received that QUIC allows before the opener's address is proven. Going over costs a round trip.

## The threat model

`docs/threat-model.md` had nothing on the mesh, and R10 asked that this card start that section, since the wire format is what decides what an onlooker and a secret-holder each see. It now has T10 (what the mesh defends against), N11 (what a stranger holding the stealth secret can still do) and a mitigations section on identity and connections. Each says that trust, relaying and services are not covered yet, for the later cards to fill in.

## Open questions

- [ ] Which CBOR crate? `ciborium` and `minicbor` are the candidates, and the encoding has to be deterministic
- [ ] Does grove depend on `seedling-protocol` for the provider? That crate also brings in the operator interface's client, which a phone app has no use for

Not this card's, but it bears on the build: the certificate extension uses 32473, which RFC 5612 sets aside for examples, because BES has no private enterprise number that could be found in IANA's list on 25 December 2026. Félix expects the real one in the week of 28 December 2026, and R10 has planned the card that swaps it in, next after this one. Keep the number in one constant. Nodes with different numbers can't connect, so there is no migration and the swap lands before any mesh is in use.

Settled by R10: beacons belong to the membership card, and this card only leaves room for them in the datagram format; what a leaked stealth secret shows is acceptable, including the permanent recognition the certificate brings, and MCON's notes now say so.

The threat model's entry on a leaked secret now rests on two things, which R10 asked be made sure of and later cards have to keep true: a recorded handshake gives up no identity, and nothing outside the encryption carries a node ID or mesh ID, so the exposure takes an active connection. The beacon format is where that could be lost.

## Trade-offs

- **The mesh key statement goes in a certificate, and not in an exchange after TLS.** Félix chose this. A connection that is open is then proven, with no stage in between for code to get wrong, and there is less protocol of our own. In exchange, someone holding the stealth secret can learn a node's ID and mesh ID by connecting to it.
- **CBOR, and not JSON.** Statements are mostly keys and signatures, which JSON would have to carry as text.
- **SHA-256 for node IDs,** as for operator key fingerprints. Taking over a node ID means finding a second key with the same digest, which stays out of reach of a quantum computer.
