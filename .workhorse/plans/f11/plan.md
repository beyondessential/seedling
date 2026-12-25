# Plan: hidden, encrypted connections between two mesh nodes

The behaviour is in R10's mesh specs, and the formats are in this card's own spec, Mesh wire formats (MWIR). R10's plan has the order of work, the cryptography choices and the prototypes.

## Notes from drafting the spec

- **`noq` answers strangers in a third way** that R10's plan doesn't list. A short-header packet with a connection ID it once issued gets a stateless reset after the connection has ended (`Endpoint::handle` in `noq-proto` 1.7.0), so a recorded packet sent again would be answered. A connection ID generator whose `validate` always fails turns this off. The same reset is sent for initial packets when the endpoint has no server config, so give every endpoint one.
- **`grease_quic_bit` is on by default** in `EndpointConfig` and has to be turned off, since beacons are told from QUIC by that bit.
- **One `noq` endpoint serves every stealth secret.** See [the shape of the transport](#the-shape-of-the-transport).
- `aws-lc-rs` makes ML-DSA keys from a 32-byte seed (`PqdsaKeyPair::from_seed`). The seed is what to keep and seal, since it is small enough for a TPM.
- **Grove keeps no keys itself.** R10 rules out storage layout in grove, so it takes an identity's 32-byte seed from the program around it and hands state back through a trait. What seals the seed is Seedling's existing key file code in `crates/core/src/runtime/secrets/key_file.rs`, over the TPM code in `crates/linux`. That code is tied to the secret key today, so this card makes it work for any 32-byte key.
- The provider in `seedling-protocol` lists X25519 and others beside X25519MLKEM768. Grove takes that provider and narrows its groups to the one.
- **Measure the handshake.** By estimate, the acceptor's certificate brings its first reply to about the three times what it has received that QUIC allows before the opener's address is proven. Going over costs a round trip.

## The shape of the transport

R10's prototype shows the main part working on `noq` 1.7.0: the stealth secret mixed into the keys of the first packets, through public interfaces, with a wrong secret getting no answer. The rest is worked out from `noq`'s source and not yet run, so it is the first thing built after the crates exist.

- **No disguise over datagrams.** An earlier draft of MWIR ran every datagram through AES keyed by the stealth secret. Félix questioned it and it is gone: it hid only that the traffic is QUIC, when the addresses, port and timing already show that two hosts are talking. Masking the version number was needed only while the prototype used a private one, and the mesh uses version 1. After the first packets a connection doesn't depend on the stealth secret at all.
- **`noq`'s replies to strangers all go through one sender**, which the endpoint asks the socket for as it is made, before any connection has one. Our socket gives it one that discards everything, so version negotiation, retries, stateless resets and early closes can't be sent, whatever `noq` decides. The cost is that an opener whose very first packet is refused times out and isn't told.
- **That also covers a recorded first packet that has been altered.** `noq` answers a bad address token before it has authenticated the packet, and the token's length is readable and can be changed by anyone.
- **Which secret a first packet is under** has to be known before `noq` handles it, because `initial_keys` is told only the connection ID. The socket wrapper tries the accepted secrets on each packet that would open a connection, and leaves the answer in a bounded map by connection ID. `noq` keeps its own first packet decoder private, so the wrapper needs a small one, and that is fuzzed. Everything else passes through untouched.
- **The certificate to answer with** is chosen through `accept_with`, by the secret and the node tag.
- **Never call `noq`'s `rebind`** with a new wrapper that would hand its first sender out as the discarding one. Swap the socket underneath instead.
- Multipath stays off until relaying needs it, which also keeps clear of the two `noq` panics R10's plan lists.

## Compression

Félix raised it, and R10 settled that it is decided and built with services, with nothing for this card. Keys, signatures and hashes don't compress, so the handshake and the statements gain nothing.

Where a later card adds it, what a node supports is said as a stream opens, and never in the mesh key statement: a mesh key lasts up to 45 days and its statement is the node's trust document, while what a build supports changes with an upgrade. Keeping the two apart is what leaves these formats untouched.

## Crates

- **`minicbor` for CBOR.** It was last released in October 2026, against January 2024 for `ciborium`, and maps with integer keys and byte strings borrowed from the input are what it is built around. `ciborium` goes through `serde`, which suits neither. Checked on 25 December 2026, with no RustSec page for either. `minicbor` is under the Blue Oak licence, which is permissive but unusual.
- **Neither crate checks that its input is in deterministic encoding.** Grove has to: each number in its shortest form, map keys in order with none repeated, and nothing after the end. This needs fuzzing, as do the certificate and the first packet decoder.
- **Names.** The provider's crate is `seedling-tls`, which is free on crates.io. Grove is `crates/grove`, and stays unpublished for now: the name `grove` is taken there, so publishing needs another one, which can wait for the phones and laptops card.
- **`rcgen` makes the certificates and `x509-parser` reads them.** Both are in the lock file already.
- **A second mesh key algorithm that only tests have**, ECDSA P-256, to show that two nodes pick the stronger one.
- **The crypto provider moves out of `seedling-protocol`** into a small crate of its own, which that crate and grove both use, so that a phone app doesn't pull in the operator interface's client. `seedling-protocol` is published, so the new crate has to be too. It goes on exporting the same functions, so nothing else that uses them changes. This is the first step of the build.

## Checklist

Each section leaves the workspace passing `cargo clippy`, `cargo fmt`, the tests and the two spec checks, and is committed as it goes. Code cites MWIR, MIDN and MCON by section.

### Before starting

- [x] Take in R10's latest specs, with Update on the card
- [x] Run the checks on the branch as it stands, and fix anything already failing

### Crates and CI

- [x] Make `crates/tls` (`seedling-tls`, published) from `crates/protocol/src/tls.rs`, with `seedling_protocol::tls` re-exporting it so that no caller changes
- [x] Give it a version in `[workspace.dependencies]`, which publishing requires, and have `release-pr.yml` raise that along with the workspace's
- [x] Publish it ahead of `seedling-protocol` in `release.yml`
- [x] Make `crates/grove` (unpublished), with `noq` on default features off and without `platform-verifier`
- [x] Add grove to the macOS and Windows clippy job in `rust.yml`, and run its tests there too
- [x] Build grove for `aarch64-linux-android` and `aarch64-apple-ios` in CI, since running in phone apps is what decides that it is a separate crate

### Proving the transport

- [x] An in-memory network for tests, as an `AsyncUdpSocket`, that can record, replay, alter, drop and delay datagrams, with time under the test's control
- [x] Derive the initial connection ID, secret ID and node tag from a stealth secret, with fixed test vectors worked out by another tool
- [x] A connection ID generator whose `validate` always fails
- [x] The socket wrapper: the discarding sender, and finding the secret of a first packet
- [x] The session wrapper that mixes the stealth secret into the first keys
- [x] Endpoint settings: QUIC version 1 only, `grease_quic_bit` off, no retry or address tokens, multipath off
- [x] Show that two nodes connect with throwaway certificates and that one endpoint serves two secrets at once. If either fails, stop and rethink the shape before going on
- [x] Show that a stranger gets no answer: ordinary QUIC, an unknown version, a short connection ID, random bytes, a wrong secret, a replay after the connection has ended, and a recorded first packet with each bit flipped in turn
- [x] Show that recordings of two connections in one mesh share nothing that two ordinary QUIC connections would not, and that `bes.grove/1` can't be read from either without the secret

### Keys and statements

- [x] Types for node ID, mesh ID, stealth secret and secret ID, with secrets wiped from memory and kept out of `Debug` output
- [x] Public keys checked against the one encoding allowed for each algorithm
- [x] Identity keys on ML-DSA-65, made from a seed, with an empty signing context
- [x] The algorithm table with its order of strength, with a second algorithm, ECDSA P-256, that only tests have
- [x] CBOR reading that refuses anything not in deterministic encoding, and writing that produces it
- [x] Signed statements: common fields, unknown fields by sign, original bytes kept for passing on, and "not valid", "not understood" and "valid" as separate results
- [x] Mesh key, stealth secret and announcement statements

### Connections between two nodes

- [x] Node certificates, made and read, with the enterprise number in one constant
- [x] TLS settings for both ends: X25519MLKEM768 only, the ALPN identifier, exact signature schemes, no server name, and no resumption, tickets or early data
- [x] Certificate choice by identity, mesh and algorithm, with the opener's node tag deciding the identity
- [x] Handshake checks inside the TLS verifiers, and the 30 second limit
- [x] Connection checks, kept in one function that every new connection passes through before anything else can use it
- [x] A trait by which the surrounding program says whether a node is trusted, and as what type. Its answers include "can't tell", which refuses the connection
- [x] Streams that begin with their kind, with unknown kinds refused and `read_to_end`'s fault in `noq` 1.7.0 worked around
- [x] Counter refusals, sent and acted on
- [x] Measure the handshake: bytes each way, and whether the acceptor's first reply fits within three times what it has received. Record the figures here

### The node

- [x] A trait for lasting state: own counter and announcement number, highest counter seen from each peer, stealth secrets with their statements, retired secret IDs, and the newest announcement from each node. A number is stored before anything signed with it is sent, and a failed read is an error and never an empty answer
- [x] An in-memory version of it for tests, which can be snapshotted and restored
- [x] New mesh keys at each start and at a random 7 to 45 days, with every statement of a set signed under one counter
- [x] Opening a connection to a peer at every address given at once, under the current secret and then each former one
- [x] Recovery from a counter refusal, and reporting an identity as shared when it is overtaken a second time
- [x] Several identities on one endpoint, with one primary
- [x] A node that accepts no stealth secret, which can open connections and answers nobody, as MJN requires of a device that has not joined. It names a mesh of its own in its statements

### Changing the stealth secret

- [x] Statement streams: each end sends what it holds on connecting and passes on what is new, one bad statement does not stop the rest, and size limits hold
- [x] Rotation: sign the new secret, spread it, and settle two with the same number by comparing bytes. Only a host signer's is accepted
- [x] Announcements, with the addresses given by the surrounding program
- [x] Show that a transfer carries on through a rotation and the retiring of the secret its connection began under
- [x] A signer retiring a former secret once every node it trusts holds a later one, telling its members, and saying which nodes it still waits for

### Keeping keys in Seedling

- [x] Split `Cipher::load_or_create` so that its handling of sealed and unsealed files works for any 32-byte key, with the secret key's behaviour and tests unchanged
- [x] Have it report a missing or unreadable key without making another, since a node must not replace its identity by itself
- [x] Test that a grove identity seed survives sealing, unsealing and a change of form

### Finishing

- [x] A fuzz crate for grove covering statements, certificates, streams and the first packet decoder, and run by `fuzz.yml` beside the existing one
- [x] An example program that connects two machines and rotates their secret, for trying it on a real network
- [x] Bring `docs/threat-model.md` and MWIR in line with whatever the build changed
- [x] Check every section of MWIR for a citation in the code

## How it was built

- **One door for every secret.** A single `noq` endpoint serves every accepted secret. The socket under it works out which secret a first packet is under, and notes it by connection ID for `noq` to be given the keys when it asks.
- **The wait for acceptance.** Each end always opens a statement stream to a node it trusts, even with nothing to send. The opener's `connect` waits for that stream, since TLS alone doesn't show it that the acceptor's checks passed. MWIR now requires the stream.
- **Recovery takes a leap.** A node handed a higher counter of its own goes past it by 2^32 more, and not just by one more ordinary step, so that a node restored from an old snapshot doesn't meet its own past again at the next peer. How often it was overtaken is counted in memory, for one run at a time. A machine restored twice is therefore not reported as shared, while two clones keep overtaking each other and are.
- **Refusing a counter takes patience.** The refusing end waits for up to a second after its refusal has arrived before it closes the connection, since closing takes away what the other end has yet to read.
- **Former secrets are tried a little later.** The current secret gets a head start of 2 seconds over each former one, so a former one is used only where it is needed.
- **State is saved before it is acted on.** A change that can't be saved changes nothing in memory either.

The handshake was measured on the in-memory network with a round trip of 100 ms:

| | |
| --- | --- |
| Opener's first flight | 2,400 bytes, in two datagrams |
| Acceptor's first reply | 7,919 bytes, 719 more than the 7,200 it can send before the opener's address is proven |
| From `connect` to being accepted | 340 ms |
| In all, statements included | about 17 KB from the opener and 15 KB from the acceptor |

The 719 bytes cost one round trip each time two nodes connect. Connections are long-lived, so nothing was done about it. A third datagram in the opener's first flight would be enough to avoid it.

`rustls` moved to 0.23.49, at Félix's request, though the mesh doesn't need it. It ranks key exchange groups by a preference of its own, with P-384 ahead of X25519, and no longer goes by the client's order. The operator interface and the WebTransport endpoint now support X25519MLKEM768 and X25519 only, and use the first with any client that lists it.

The checks that phone apps can carry grove are builds only. CI builds and links the example for Android and iOS, and runs the tests on Linux, macOS and Windows.

## What this card leaves to membership

R10's test cases list twelve under Identity and connections. This card automates them at the level of grove, against a stand-in for the trust list. In these places the rest is membership's, because the mesh process and its connection to the runtime are built there:

- filing the faults for a shared or unreadable identity, and for a blocked port. Grove reports the first, and the last needs the runtime's view of a host's network
- keeping the state on disk. Whatever does so has to protect stealth secrets as well as the identity key, and sealing one more 32-byte key and encrypting them under it is enough. That key can't be made from the identity's seed, which may only sign
- making and loading the identity key. `KeyFiles` in `seedling-core` keeps any 32-byte key under the secret key's rules, and its `load` reports a missing or unreadable one without making another. Which directory it goes in, and changing its form along with the secret key's, come with the mesh process
- the order of a statement stream. Trust lists have to go ahead of everything else on it, because a statement by a signer that is not trusted yet is disregarded, and isn't sent again on that connection
- finding addresses to try, beacons included
- the real trust list, in place of the stand-in
- the beacon's own encryption and authentication, which MCON now requires of it. Its key goes in MWIR's table of what a stealth secret derives, beside the ones this card adds, since nothing else derives keys

## For a person to do

- **Before the first release that has `seedling-tls`:** publish it once by hand and name this repository as its trusted publisher on crates.io. The release workflow can't publish a crate that doesn't exist yet, and `seedling-protocol` can't be published without it.

## The threat model

`docs/threat-model.md` had nothing on the mesh, and R10 asked that this card start that section, since the wire format is what decides what an onlooker and a secret-holder each see. It now has T10 (what the mesh defends against), N11 (what a stranger holding the stealth secret can still do) and a mitigations section on identity and connections. Each says that trust, relaying and services are not covered yet, for the later cards to fill in.

## Settled elsewhere

Nothing is open on this card. MCON now matches MWIR on the stealth secret reaching only the packets that open a connection. What follows is decided or decided elsewhere, and bears on the build.

R10 has settled the node tag in a caller's first packet, and set a rule beside it that holds for everything added later, beacons included: what a node sends outside encryption must not let someone holding a stealth secret learn a node ID they do not already hold. Naming the wanted identity in the clear under the stealth secret would break that, which is why the tag is derived rather than carried.

Not this card's, but it bears on the build: the certificate extension uses 32473, which RFC 5612 sets aside for examples, because BES has no private enterprise number that could be found in IANA's list on 25 December 2026. Félix expects the real one in the week of 28 December 2026, and R10 has planned the card that swaps it in, next after this one. Keep the number in one constant. Nodes with different numbers can't connect, so there is no migration and the swap lands before any mesh is in use.

Settled by R10: beacons belong to the membership card, and this card only leaves room for them, by the QUIC bit; what a leaked stealth secret shows is acceptable, including the permanent recognition the certificate brings, and MCON's notes now say so.

The threat model's entry on a leaked secret now rests on two things, which R10 asked be made sure of and later cards have to keep true: a recorded handshake gives up no identity, and nothing outside the encryption carries a node ID or mesh ID, so the exposure takes an active connection. MCON now requires the same of beacons.

## Trade-offs

- **The mesh key statement goes in a certificate, and not in an exchange after TLS.** Félix chose this. A connection that is open is then proven, with no stage in between for code to get wrong, and there is less protocol of our own. In exchange, someone holding the stealth secret can learn a node's ID and mesh ID by connecting to it.
- **CBOR, and not JSON.** Statements are mostly keys and signatures, which JSON would have to carry as text.
- **SHA-256 for node IDs,** as for operator key fingerprints. Félix chose it over BLAKE3, whose speed doesn't matter for hashing one key, and which would be one more dependency to build for phones. Taking over a node ID means finding a second key with the same digest, which stays out of reach of a quantum computer.
