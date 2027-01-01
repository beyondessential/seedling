# Seedling Threat Model

This document describes what seedling tries to defend against, what it does
not, and the mechanisms it currently uses. It is descriptive, not normative:
the authoritative requirements live under `.workhorse/specs/`. Where a mitigation is
mentioned, the relevant spec rule is cross-referenced.

## Audience

- Operators evaluating whether seedling fits their deployment model.
- Reviewers assessing whether a change preserves the boundaries described
  here.
- Future contributors deciding which class of threat a new feature belongs
  to.

## Trust model

Seedling sits between three principals on a single Linux host:

1. **The host.** The Linux kernel, systemd, podman, and any other daemon root
   could compromise. Seedling trusts the host completely; if it is
   compromised, seedling's protections do not apply.
2. **The seedling daemon (`seedling`).** Runs as root. Owns the OI listener,
   the database, the secret key, and is the only process that issues
   `podman` commands. Trusted by operators to execute their declared
   intent and nothing more.
3. **Operators.** Humans (or service accounts) that authenticate to the OI.
   Their authority over seedling is total: see "What we do not defend
   against" below.

Below these, two further principals exist but are not trusted:

4. **App definition authors.** Whoever wrote the BSL script (`*.seed.rhai`)
   the operator registered. May be the operator themselves, a vendor, a
   contractor, or a peer. The script is sandboxed by the rhai engine and
   only sees the builder methods seedling exposes — see
   [LIM#limits](../.workhorse/specs/runtime/engine-limits.md#limits).
5. **Workloads.** Containers that seedling starts on the host. Always
   untrusted, even when the script was written by the operator.

## What we defend against

The following classes of threat are in scope. Seedling's mitigations target
them, and a regression here is a security bug.

### T1. Unauthenticated access to the OI

Anyone who can reach the OI listener on the network must not be able to
issue commands without authenticating. Both the daemon's QUIC listener and
the web frontend's HTTP listener enforce authentication on every request.

### T2. Eavesdropping or tampering on OI transports

A network attacker between an operator and the daemon must not be able to
read or modify OI traffic. That includes an attacker who records traffic now
to decrypt it once they have a quantum computer: connections between ends
that support it use a hybrid post-quantum key exchange
([TRN#key-exchange](../.workhorse/specs/interface/transport.md#key-exchange)).

### T3. Workloads escaping containment via a seedling bug

Workloads run as untrusted code. They must not be able to acquire
capabilities, mounts, host network access, or device access that the BSL
script did not explicitly request from seedling. Examples in scope:

- A workload coercing seedling into adding a host bind mount that the BSL
  did not declare.
- A workload tricking seedling into running a follow-up container with
  attacker-controlled args because of how a parameter is interpolated.
- A workload exfiltrating another app's secrets through a seedling-mediated
  pathway (action params, environment, logs the daemon serves).

### T4. Cross-workload influence not mediated by an operator

Two workloads on the same host that share no declared volume, service, or
external mapping must not be able to influence each other through seedling.
The operator can deliberately wire two apps together; that is consent.
Without that consent, seedling must not provide a back-channel.

### T5. Untrusted app definitions affecting the host

A BSL script must not be able to escape its sandbox to read or write the
host filesystem, fork host processes, or open arbitrary sockets. Its only
side effects are the builder calls seedling exposes.

This boundary is partial: a script *can* request a container with a host
bind mount (`app.external_volume(...)`) or with privileged capabilities
(`container.cap_add(...)`). Those requests appear on the operator's
generation diff and must be explicitly applied by an operator who trusts
the script. The boundary is between "the script alone can do harm" (out of
scope) and "the script can do harm without the operator seeing it" (in
scope).

### T6. Disclosure of secret parameters at rest or through the OI

Parameter values marked secret must be encrypted at rest, must be omitted
from operator-facing describe responses, and must remain encrypted in the
generation history. The runtime decrypts them only to pass them to the
container the script targets — see [SEC#storage](../.workhorse/specs/runtime/secrets.md#storage),
[SEC#generation-history](../.workhorse/specs/runtime/secrets.md#generation-history), and [SEC#redaction](../.workhorse/specs/runtime/secrets.md#redaction).

### T7. Accidental destruction of operator data

Not strictly a security threat in the confidentiality/integrity sense, but
treated as one: deleting a managed volume routes through the held-volume
mechanism so a fat-fingered command does not vapourise data —
[ACTU#held-volumes](../.workhorse/specs/runtime/actuation.md#held-volumes). The same applies to
generation history retention: rolling back to an older generation is a
first-class operation, not a forensic exercise.

### T8. Privileged-action discoverability

Every OI request must be attributable to an actor and recorded in the
audit log so a post-incident review can answer "who did this and when".
See [AUD#storage](../.workhorse/specs/runtime/audit-log.md#storage) and
[WIRE#actor-attribution](../.workhorse/specs/interface/wire.md#actor-attribution).

### T9. Disclosure of TLS key material

The runtime stores three classes of TLS key material on behalf of the
operator: ACME account keys, DNS-provider credentials, and the private
keys for runtime-managed certificates (manual uploads, CSR-derived
certs, and certs the runtime obtained itself via ACME). All three must
be encrypted at rest, omitted from any operator-facing list/describe
response, and reachable to the proxy only through the cert-serving
endpoint defined in
[TLS#serving](../.workhorse/specs/runtime/tls/certificates.md#serving). In particular:

- Private keys must never appear in the proxy's persistent
  configuration or its restart-replay cache.
- DNS-provider credentials must not be passed to the proxy as
  environment variables, file mounts, or anywhere the proxy could log
  them; the runtime drives ACME-DNS itself precisely so credentials
  never leave the daemon.
- The cert-serving endpoint must restrict access by binding to a
  bridge address, dropping packets that reach it from anywhere but the
  proxy's network and the host itself, and requiring a per-installation
  token.

### T10. Discovery, eavesdropping and tampering on the mesh

Two kinds of attacker are in scope on the [mesh](../.workhorse/specs/mesh/overview.md).

A **stranger on the network**, such as someone scanning a site's address
range or recording its traffic, must not be able to find a node by probing for
it, nor learn from a recording which mesh or node it belongs to. A node
answers nothing that is not protected under a stealth secret it accepts,
including a packet naming a QUIC version it does not know and a malformed one
([MCON#hiding](../.workhorse/specs/mesh/connections.md#hiding),
[MWIR#unsent-packets](../.workhorse/specs/mesh/wire.md#unsent-packets)). The first packets
of a connection, which QUIC otherwise lets anyone read, are under keys that
need the stealth secret as well
([MWIR#first-packets](../.workhorse/specs/mesh/wire.md#first-packets)).

That two hosts are talking is not hidden, nor is the port, that the traffic is
QUIC, or the size and timing of datagrams. The port is fixed and published, so
someone recording the network can work out that the traffic is a mesh's
([MWIR#packets](../.workhorse/specs/mesh/wire.md#packets)). Someone who recorded the
first packet of a connection can also send it again and be answered, which
shows that the node is still there; a later packet sent again after its
connection has ended gets no answer.

A node may accept a great many stealth secrets, so what a stranger sends must
not cost it a decryption for each. The connection ID of a first packet carries
a short mark made from the secret, which is cheap to check and looks random to
anyone without it, and only a packet with the mark of a secret the node accepts
is decrypted ([MWIR#first-packets](../.workhorse/specs/mesh/wire.md#first-packets)).
Someone who recorded a first packet can put its connection ID on
rubbish, and each such packet then costs the node one decryption, however many
secrets it accepts.

A **network attacker between two nodes** must not be able to read or change
what they send, now or once they have a quantum computer. Both ends prove a
post-quantum identity key, exchange keys with X25519MLKEM768 or refuse the
connection, and carry nothing of the application outside that encryption
([MCON#transport-security](../.workhorse/specs/mesh/connections.md#transport-security),
[MIDN#identity-keys](../.workhorse/specs/mesh/identity.md#identity-keys),
[MESH#confidentiality](../.workhorse/specs/mesh/overview.md#confidentiality)). An address is
only a hint, and reaching one is never evidence of which node answered
([MCON#finding-peers](../.workhorse/specs/mesh/connections.md#finding-peers)).

The port is open to the network on every interface, since other nodes connect
from there, so the code that reads what arrives at it is the first thing an
attacker meets. Everything before a packet is known to be under an accepted
stealth secret is therefore kept small, and is fuzzed.

A **node that has been taken over**, such as a stolen phone or a compromised
server, holds a key that others trust. What it can do depends on its
[node type](../.workhorse/specs/mesh/overview.md#node-types), and is described
under [mesh trust](#mesh-trust-and-membership). What it can reach is described under
[services over the mesh](#services-over-the-mesh).

A **relay** is any node that carries traffic between two others that cannot
reach each other directly, and every node relays unless its relaying has been
turned off ([MRLY#relaying](../.workhorse/specs/mesh/relaying.md#relaying)). The two ends'
connection is an ordinary mesh connection, carried as QUIC inside the QUIC
between each two neighbours on the way, so a relay can read neither what it
carries nor which service it is for
([MESH#confidentiality](../.workhorse/specs/mesh/overview.md#confidentiality),
[MWIR#relayed-packets](../.workhorse/specs/mesh/wire.md#relayed-packets)). It
does learn which two nodes are talking, how much and when. It can drop or delay
what it carries, which the two ends see as a poor network, and a packet it
alters is discarded at the far end.

Routes, which tell a node's neighbours which others it can reach, are each
node's own word and are not signed, so a node can claim a route it does not
have ([MWIR#routes](../.workhorse/specs/mesh/wire.md#routes)). A lying node
gains only traffic it still cannot read, which it can drop, or use to watch who
talks to whom and how much. That is a denial of service and a position for
traffic analysis, not a disclosure. A route names its relays, so
it cannot lead round in a circle, and a node counts each relay's cost as no
lower than the default for its kind of node, so a claim of an impossibly low
cost attracts no more traffic than flawless links through that node would
([MRLY#path-choice](../.workhorse/specs/mesh/relaying.md#path-choice)).

## What we do not defend against

These threats are explicitly out of scope. A request to "harden against X"
where X is one of the following is a request to expand the threat model,
not a bug.

### N1. An authenticated operator compromising the host

Authenticated OI access is equivalent to root on the host. An operator
can:

- Create a bind site volume pointing at any absolute host path
  (`/etc`, `/root`, `/`) and open a volume shell over it.
- Register an app whose BSL declares a container with `cap_add("SYS_ADMIN")`
  and a bind mount of `/`, then install it.
- Open a normal app shell into any installed container and run arbitrary
  commands as the workload's user.
- Use `seedling-ctl` to push a script with a malicious action.

Operator authorisation is the trust boundary. Seedling provides
*audit-after-the-fact* (every action attributable to an actor in the audit
log) but not *prevention*. There is no privilege separation among
operators; an operator who has authenticated has full access.

The web UI's safety modes (read / write / dangerous, with elevation
timeouts) are an *ergonomic* tool to reduce accidents — not a security
boundary. A determined operator can switch modes at will.

### N2. Container escape via a kernel, podman, or runc bug

If a workload exploits a CVE in the underlying container runtime to escape
into the host, seedling cannot detect or prevent it. Mitigations like
`--cap-drop=ALL`, `--security-opt no-new-privileges` and an AppArmor profile
raise the bar but do not eliminate the kernel attack surface. Patch the host.

### N3. Compromise of the host kernel, systemd, or other daemons

Seedling trusts the host. A rootkit, a malicious systemd unit installed
out-of-band, or a compromised package manager can subvert seedling at
will, including by reading the secret key or having the TPM unseal it.

### N4. Supply-chain compromise of container images

The registry allowlist ([CTR#registry-allowlist](../.workhorse/specs/language/container.md#registry-allowlist))
restricts *which registries* a script may pull from, not *what* those
registries serve. Seedling does not verify image signatures, does not pin
content digests by default beyond what the script asks for, and does not
sandbox the contents of a pulled image beyond the standard container
hardening. Compromise at the registry, the image-publishing toolchain, or
the upstream base image is out of scope.

### N5. Physical access

Disk encryption and hardware security are the operator's responsibility.
Where the host has a TPM 2.0, Seedling seals its secret key to it
([SEC#sealing](../.workhorse/specs/runtime/secrets.md#sealing)), so on a host that has never
held the key unsealed, a copy of the disk, or of the data directory, opens
nothing on another machine. Sealing a key that was kept unsealed only deletes
the plain key file: its bytes can survive in unallocated space or in an
earlier filesystem snapshot, so a disk taken from such a host may still
yield the key. The seal is not bound
to boot state: anyone holding the machine itself can boot it into another
system and have the TPM unseal the key, so a stolen host yields every secret
parameter ever stored. Without a TPM, or with `--without-tpm`, the key file
is protected only by the host filesystem's permissions
([SEC#secret-key](../.workhorse/specs/runtime/secrets.md#secret-key)), and anyone with raw read
access to the disk can read every secret parameter ever stored.

### N6. Side channels

Spectre, Meltdown, RowHammer, timing attacks against TLS, and similar
hardware/microarchitectural attacks are out of scope. Seedling does not
attempt to make workloads constant-time or to enforce cache partitioning.

### N7. Denial of service against the OI by an authorised operator

The OI has a global stream-concurrency limit
([WIRE#stream-limit](../.workhorse/specs/interface/wire.md#stream-limit)) to protect against
*accidental* overload, but an authorised operator who deliberately tries to
DoS the daemon will succeed. There is no per-key rate limiting today.

### N8. Network security of forwarded service ports

Port forwards (`/forwards/start`) tunnel TCP/UDP from the operator to a
named service inside the workload network. Seedling forwards bytes. It is
the workload's responsibility to authenticate or encrypt that traffic if
it needs to.

### N9. ACME-CA and DNS-provider availability or honesty

Once the operator binds a hostname to a public CA (Let's Encrypt by
default) or a DNS provider (Route 53), seedling depends on those third
parties for issuance and renewal. If the CA mis-issues a certificate
for a hostname operators control, or if the DNS provider serves a TXT
record for an attacker, seedling has no independent path to detect
that. This is a property of the public ACME / DNS ecosystem, not of
seedling. Mitigations: prefer DNS-01 (which requires control of the
zone) over HTTP-01 where possible, monitor CT logs out-of-band, and
rotate DNS-provider credentials promptly if compromise is suspected.

### N9b. Outbound network reach from the daemon

The daemon makes outbound HTTPS requests to the configured ACME
directory and to the DNS-provider API endpoints (Route 53 today). A
firewall blocking those endpoints will stall ACME-DNS issuance and
renewal; the runtime files faults but cannot work around the lack of
egress. Operators are responsible for permitting the necessary egress
or supplying an alternative directory via
[TLSM#operator-driven-issuance](../.workhorse/specs/interface/tls.md#operator-driven-issuance).

The daemon also reaches out for two of the host's facts
([HOST#host-facts](../.workhorse/specs/runtime/host.md#host-facts)). While
the host is enrolled in Canopy, it looks up the host's public address in
each address family once an hour, from a service outside the host
([HOST#public-addresses](../.workhorse/specs/runtime/host.md#public-addresses)).
It asks, over HTTPS and in turn
until one answers, `ipv4.icanhazip.com`, `api4.ipify.org` and
`ifconfig.me` for the IPv4 address, and `ipv6.icanhazip.com`,
`api6.ipify.org` and `ifconfig.me` for the IPv6 address, the services
`bestool`'s alertd asks. Each request is made over the family it asks
about, and each service sees the host's public address in that family.
On every report tick, enrolled or not, it asks the cloud provider's
instance metadata service for the tags of the instance the host runs as.
Both lookups are bounded in time. A blocked or failed one leaves the
instance tags out of what the host reports, or keeps reporting the public
address last found.

### N10. A rogue BSL author running code on the host directly

The script engine sandbox is only meaningful while it holds. If the
operator runs `bash` on the script file before registering it, all bets
are off. The threat is "the registered BSL alone can compromise the host";
it is not "the file the operator received from a third party is safe to
open".

### N11. A stranger who holds the stealth secret

The stealth secret keeps a node from answering strangers, and is not a
credential. Every node of a mesh holds it, a clinician's phone as much as a
server, so it is expected to leak in time, and rotation is what answers a leak
([MCON#stealth-secrets](../.workhorse/specs/mesh/connections.md#stealth-secrets),
[MCON#rotation](../.workhorse/specs/mesh/connections.md#rotation)). Someone who holds it,
and is not a node of the mesh, can:

- tell which mesh a connection belongs to from its first packets, whose
  connection ID carries a mark made from the secret, and read what they hold,
  which names neither a node nor the mesh;
- learn a node's node ID, and see its mesh key and public
  identity key, by connecting to it, because the node that is called shows its
  certificate first ([MWIR#handshake-checks](../.workhorse/specs/mesh/wire.md#handshake-checks));
- learn the same of a node on their local network that is looking for peers,
  by answering its beacon and letting it connect. A node calling a particular
  peer checks who answered before it shows its own certificate, so answering
  in that peer's place gives them nothing;
- recognise that node from then on, at whatever address it is found, since
  its node ID never changes.

They cannot read or change traffic, be trusted by any node, or get anything
further out of a node, which sends nothing more to one it does not trust
([MWIR#connection-checks](../.workhorse/specs/mesh/wire.md#connection-checks)). A node ID is
a hash, which does not say whose it is. Having the node
that is called wait for the caller to prove itself would hide it, at the
cost of a round trip and a protocol of our own between the handshake and the
first use of a connection, against someone who already holds the secret.

Recording the network gives them no node's identity. A node's certificate
travels under keys drawn from the key exchange, which a recording cannot
reproduce, and nothing outside that encryption carries a node ID.
Learning one therefore takes an active connection: they have to call a node,
or have one follow their answer to its beacon. The first packet of a
connection does carry a tag made from the node ID it is meant for, because the
identities of a host share a port. A tag does not give up a node ID, but
someone who holds the secret and already knows a node ID can test a recording
for connections opened to that node
([MWIR#first-packets](../.workhorse/specs/mesh/wire.md#first-packets)). Beyond that, a
recording tells a holder of the secret only which connections are the mesh's.

Apart from the first packets of a connection, the one thing sent under the
stealth secret alone is a
[beacon](../.workhorse/specs/mesh/connections.md#beacons) on a local network. A beacon
that named its node would let a holder of the secret gather node IDs by
listening, without connecting to anyone, so neither a beacon nor its answer
carries anything that identifies the node or the mesh.

Someone who records a beacon can send it again, and a node that accepts its secret
answers. They learn that a node is there, and nothing else. A holder of the secret
can answer a beacon with an address of their choosing, and the node then opens a
connection to it. It checks who answered as it would anywhere else, and goes no
further with a node it does not trust, so what the answer gets out of it is one
handshake ([MWIR#beacon-datagrams](../.workhorse/specs/mesh/wire.md#beacon-datagrams)).

Nor is the size or timing of mesh traffic hidden. An onlooker who knows the
mesh is there can tell a busy node from an idle one, and when a transfer
starts and stops.

## Mitigations in place

### Authentication and transport

- **mTLS with raw public keys (RFC 7250).** Every OI client connection
  presents a SPKI; the daemon's authorised-key table gates connections at
  the TLS layer. [TRN#client-authentication](../.workhorse/specs/interface/transport.md#client-authentication).
- **Bootstrap via `authorized_keys` file.** New keys can be added by an
  operator with write access to `$data_dir/authorized_keys` without
  needing a prior authenticated connection.
- **TLS fingerprint probe.** The CLI presents a single-use ephemeral key
  on first contact to capture the server's SPKI fingerprint, which the
  user confirms before any real authentication
  ([TRN#fingerprint-probe](../.workhorse/specs/interface/transport.md#fingerprint-probe)). This avoids
  TOFU on the cert chain.
- **Web auth.** Argon2id-hashed password, optional Tailscale identity
  headers (only when the operator has explicitly enabled trust), and an
  explicit dev bypass that is rejected at startup if the bind address is
  not loopback ([WEB#password-login](../.workhorse/specs/web/serving.md#password-login),
  [WEB#tailscale-identity](../.workhorse/specs/web/serving.md#tailscale-identity), [WEB#development-bypass](../.workhorse/specs/web/serving.md#development-bypass)).
- **WebTransport handshake tokens.** Short-lived single-use tokens bridge
  `POST /connect` and the WebTransport handshake; they cannot be replayed
  ([WEB#session-establishment](../.workhorse/specs/web/serving.md#session-establishment)).
- **Pinned WebTransport certs with rotation.** 14-day max validity,
  rotation with a 24-hour overlap window, fingerprints surfaced in
  `/connect` responses for `serverCertificateHashes`
  ([WEB#webtransport-certificate](../.workhorse/specs/web/serving.md#webtransport-certificate), [WEB#webtransport-certificate](../.workhorse/specs/web/serving.md#webtransport-certificate)).

### Container hardening

Every container seedling launches gets a hardened argv by default — see
`crates/core/src/system/translate/container.rs` and the matching tests:

- A user namespace of its own (`--uidmap`/`--gidmap 0:<base>:65536`) for every
  workload, shell session, proxy and resolver container, on a block of host
  IDs no other container or host account holds
  ([ACTU#user-namespaces](../.workhorse/specs/runtime/actuation.md#user-namespaces)).
  Container root is an unprivileged host user owning nothing on the host, so a
  breakout through the runtime lands with no host privilege, and one pod's
  escape cannot reach another pod's processes or files. Volumes are mounted
  ID-mapped with `nosuid,nodev`
  ([ACTU#volume-mounts](../.workhorse/specs/runtime/actuation.md#volume-mounts)).
  The NAT64 translator, which works a device in the host's network
  namespace, is the one container outside a user namespace.
- `--cap-drop=ALL` then opt-in `--cap-add` per BSL declaration
  ([CTR#privileges](../.workhorse/specs/language/container.md#privileges)).
  A granted capability acts only within the container's namespaces;
  capabilities that only ever act on the host as a whole are refused.
- `--security-opt no-new-privileges`.
- On hosts with AppArmor enabled, a profile of Seedling's own on every
  container, infrastructure included
  ([ACTU#container-confinement](../.workhorse/specs/runtime/actuation.md#container-confinement)).
  It denies all that Podman's default profile denies, except signals and
  tracing between processes under the profile itself when a second profile is
  stacked on them. As with Podman's default, containers share one profile, so
  it does not keep one container's processes from another's; their PID and
  user namespaces do. Where the profile is not loaded, containers get Podman's
  default and a fault is filed. No container is started unconfined.
- `--read-only` rootfs by default; opt-in writable rootfs via BSL.
- `--pids-limit` (default 1024, configurable) and `nofile=65536:65536`.
- `--cap-add=NET_BIND_SERVICE` is granted only to the network-edge
  containers seedling itself runs (Caddy, the resolver), not to workloads.
- `--log-driver=none` so container output flows through systemd once,
  preventing the journald double-write pathway from being exploited as a
  log-injection sink.

### BSL sandbox

The rhai engine is configured with `engine.limits` (and the
`engine.limits.*` sub-rules) to bound expression cost, recursion depth,
operations per evaluation, and string/array/map sizes. There is
no host filesystem, network, or process API exposed to BSL — only the
builders enumerated in the [language specs](../.workhorse/specs/language/).

### Image provenance gates

- **Registry allowlist** at install time. Default `docker.io` and
  `ghcr.io`; operator-configurable. A registered app whose script
  references an image outside the allowlist receives a
  `disallowed_registry` fault and is not installed
  ([CTR#registry-allowlist](../.workhorse/specs/language/container.md#registry-allowlist)).
- **Image pin tracking** records which apps depend on which images so the
  garbage collector does not delete an image still in use, and so a
  per-app probe can surface the digests actually in flight
  ([IMG#pins](../.workhorse/specs/runtime/images.md#pins)).

### Network isolation

- Each pod runs on its own podman network with a deterministic
  `seedling-{display}` name and a per-pod IPv6 prefix derived from the
  pod's identity
  ([INFRA#pod-networks](../.workhorse/specs/runtime/infrastructure.md#pod-networks)). Cross-pod traffic
  goes through declared services or external service mappings, never via
  shared bridges.
- The packet filter enforces that separation, independent of the
  rules that change with each app: a pod can only send from its own
  prefix, traffic between pod networks is dropped unless a mount
  translation admitted it, and pod traffic to the host's own addresses,
  NAT64-translated traffic included, is dropped other than replies,
  mounts, neighbour discovery and the metadata endpoint. A destination rewritten by other
  software on the host, such as a container engine publishing a port,
  admits nothing
  ([INFRA#pod-network-sources](../.workhorse/specs/runtime/infrastructure.md#pod-network-sources),
  [INFRA#forwarding-policy](../.workhorse/specs/runtime/infrastructure.md#forwarding-policy),
  [INFRA#pod-traffic-to-the-host](../.workhorse/specs/runtime/infrastructure.md#pod-traffic-to-the-host)).
  The rules are installed before any workload starts and are left in
  place when the daemon stops.
- A central NAT64 + DNS resolver presents IPv4 hosts to IPv6-only pods,
  with curated A/AAAA records under the seedling-managed zones; pods do
  not see the host's `/etc/resolv.conf`
  ([DNS#resolver-lifecycle](../.workhorse/specs/runtime/resolver.md#resolver-lifecycle),
  [NAT64#mode](../.workhorse/specs/runtime/nat64.md#mode)).

### Mesh identity and connections

This covers how a node proves which node it is and how two nodes that
already trust each other connect. How it comes to trust one is under
[mesh trust](#mesh-trust-and-membership), and what a node can then use is under
[services over the mesh](#services-over-the-mesh), and what a node that carries
traffic for others can do is under [relaying](#relaying).

- **Two keys, not one.** A long-lived post-quantum identity key (ML-DSA-65)
  signs short-lived mesh keys, and never takes part in TLS itself. A node ID
  is the SHA-256 of the public identity key, so no node can claim to be
  another, and a node given a new key is a new node
  ([MIDN#identity-keys](../.workhorse/specs/mesh/identity.md#identity-keys),
  [MWIR#keys-and-identifiers](../.workhorse/specs/mesh/wire.md#keys-and-identifiers)).
- **Sealed where there is a TPM.** The identity key is sealed to the host's
  hardware key store on the same terms as the secret key, so a copied disk
  joins nothing elsewhere ([MIDN#identity-keys](../.workhorse/specs/mesh/identity.md#identity-keys),
  [SEC#sealing](../.workhorse/specs/runtime/secrets.md#sealing)). The limits in N5 apply here
  too: a stolen host still unseals its own identity.
- **Mesh keys rotate on their own**, each time a node starts and every 7 to
  45 days, with no operator involved. Old statements are ordered by a
  counter rather than a clock, so two machines never have to agree on the
  time, and a node restored from a snapshot recovers by signing a higher one
  ([MIDN#mesh-keys](../.workhorse/specs/mesh/identity.md#mesh-keys),
  [MIDN#counters](../.workhorse/specs/mesh/identity.md#counters)).
- **A cloned machine is noticed.** Counters are raised by a random amount,
  so two machines sharing an identity overtake each other and both file a
  fault, rather than sitting at the same counter unnoticed. Seedling does
  not choose which of them keeps the identity
  ([MIDN#shared-identities](../.workhorse/specs/mesh/identity.md#shared-identities),
  [MWIR#mesh-key-statements](../.workhorse/specs/mesh/wire.md#mesh-key-statements)).
- **The strongest algorithm both ends accept**, chosen per connection from
  what each says it accepts, with no mesh-wide setting an operator can get
  wrong and no one node able to make the others refuse each other
  ([MIDN#algorithm-changes](../.workhorse/specs/mesh/identity.md#algorithm-changes),
  [MWIR#algorithms](../.workhorse/specs/mesh/wire.md#algorithms)).
- **No certificate authority.** A node's certificate is signed by its own
  mesh key and is only an envelope for the statement that its identity key
  signed. Nothing else in it is relied on
  ([MWIR#node-certificates](../.workhorse/specs/mesh/wire.md#node-certificates)).
- **Identity is proven within the handshake.** Each end checks the other's
  statement before the handshake can finish, so no connection is open to a
  node that has not proven which one it is. Whether it is trusted is checked
  before anything else is sent or acted on
  ([MWIR#handshake-checks](../.workhorse/specs/mesh/wire.md#handshake-checks),
  [MWIR#connection-checks](../.workhorse/specs/mesh/wire.md#connection-checks)).
- **Statements stand on their own signature**, whoever passed them on and
  however old they are, so nothing in the mesh needs a node to be reachable
  or a clock to be right ([MWIR#signed-statements](../.workhorse/specs/mesh/wire.md#signed-statements)).
- **Nothing is answered unprompted.** A node sends no version negotiation,
  no retry and no stateless reset, each of which would answer someone who
  has proven nothing ([MWIR#unsent-packets](../.workhorse/specs/mesh/wire.md#unsent-packets)).
- **Meshes that share a port are kept apart.** A Seedling runs one node, but
  another program built on the same mesh library can run nodes of many meshes
  on one port. The secret and the node ID that a connection is opened with
  decide which node takes it, and what arrives through relays can only reach the
  node whose relays they are. Each node has limits of its own on connections,
  handshakes, streams and waiting packets, so someone who holds the secret of
  one mesh cannot use up what another mesh needs. The nodes still share a
  process, its processor time and memory, and the network link. The port's
  address is the same for all of them, so someone watching the network can tell
  that the sites connecting to it use the same service, but not which mesh each
  is in.
- **Several processes can run one node**, over storage they share, which then
  holds the mesh's stealth secrets and has to be kept as securely as an identity
  key. Each has its own mesh key, which never leaves it. A process that is only
  standing by for a node answers nothing. Someone who holds the secret, or has
  recorded a first packet and sends it again, can have the node started there,
  where it runs beside the first and does no harm. A Seedling does none of this.
- **One port, reserved.** UDP 6374 is held against any app's ingress
  claiming it, and TCP 6374 is reserved with nothing listening
  ([MCON#port-reservation](../.workhorse/specs/mesh/connections.md#port-reservation),
  [PRX#shared-ports](../.workhorse/specs/runtime/proxy.md#shared-ports)).

### Mesh trust and membership

Every node works out for itself which others it trusts, from statements that
others have signed. There is no server that decides, and no vote.

- **Joining takes a ticket.** A ticket works once, lasts a day by default and 30 at
  most, and can be cancelled. It is a secret: whoever redeems it first joins. It
  names the node it leads to, so redeeming one never reaches an impostor, and its
  issuer keeps only what it needs to recognise it
  ([MJN#invites](../.workhorse/specs/mesh/joining.md#invites),
  [MWIR#tickets](../.workhorse/specs/mesh/wire.md#tickets)). The runtime shows a
  ticket once, never lists it, and never writes it to a log.
- **Two servers joining trust each other's servers.** An operator is shown the
  servers that come with the other one, and nothing changes until they agree
  ([MJN#joining-two-hosts](../.workhorse/specs/mesh/joining.md#joining-two-hosts)).
- **A node type is given on joining and never changes.** Only a signer can let
  others in, only a host can let in a host, and what a host member signs counts for
  that host alone ([MESH#node-types](../.workhorse/specs/mesh/overview.md#node-types),
  [MTRU#trusted-nodes](../.workhorse/specs/mesh/trust.md#trusted-nodes)).
- **A stolen phone** that is a signer can let in further devices, and remove device
  members, until a host signer removes it. It can do nothing to another signer, or to
  a server other than one of a later type as set out below. The operator who removes it as lost or stolen is shown every node
  it let in and every node it removed, other than those this server knows to be
  servers, and chooses what of that stays. Where it let in more nodes than an answer
  has room for, the ones left out are counted and go with it. The operator is also shown
  each node that was let in by a newer version and would no longer count as one of the
  mesh here. This server has no way to keep those, so they stay only where another
  server lets them in again. What the phone did that no one here had heard of stops
  counting.
  Where a server that this one trusts has let a node in as a type that this server does
  not know, the phone calling it a device changes nothing here. This server goes by the
  phone's removal of such a node while it trusts the phone, but signs it again as its own
  only where the operator who revokes the phone leaves it standing. Newer servers could
  otherwise be made to go by a removal that they refuse from a phone. That does not cover
  a node that only a server of a later type has let in, which this server cannot read. The
  phone can let that one in as a device and remove it, and this server signs the removal
  again when the phone leaves or is replaced. A node that this server
  has yet to hear was let in can still be passed off as a phone until it hears, and
  whatever it has signed again in the phone's place by then stands
  ([MTRU#revoking-a-signer](../.workhorse/specs/mesh/trust.md#revoking-a-signer),
  [MTRU#retired-and-revoked-signers](../.workhorse/specs/mesh/trust.md#retired-and-revoked-signers),
  [MTRU#taking-over](../.workhorse/specs/mesh/trust.md#taking-over),
  [MSHM#long-lists](../.workhorse/specs/interface/mesh.md#long-lists),
  [MWIR#membership-statements](../.workhorse/specs/mesh/wire.md#membership-statements)).
- **A stolen device of a type that this server cannot read**, because a newer version
  let it in, was never trusted here and can use nothing on this server. The server
  goes by nothing that the device signs about other nodes, and only carries it to the
  servers that can read it. It lists the device as let in by a newer version, and an
  operator can remove it from here without upgrading first. Whether it is removed as
  lost or stolen or as replaced, it takes no other node with it, and this server signs
  again nothing of what it said of others. Every other server
  goes by the removal as well. Until then the device can go on sending statements, its
  own and those of nodes it has made up. The server keeps only so many of them, and
  none that is very long or names more than 64 nodes. It drops the rest before it works
  anything out from them, so sending them over and over does not hold it up. Made-up
  nodes come last in what an operator is shown, after every real server and whatever
  one let in. Only as many are listed as fit in an answer, with how many more there are,
  so the device can still be seen and removed however many it makes up
  ([MSHM#long-lists](../.workhorse/specs/interface/mesh.md#long-lists),
  [MTRU#removing-a-node](../.workhorse/specs/mesh/trust.md#removing-a-node),
  [MTRU#retired-and-revoked-signers](../.workhorse/specs/mesh/trust.md#retired-and-revoked-signers),
  [MWIR#kept-membership-statements](../.workhorse/specs/mesh/wire.md#kept-membership-statements)).
- **A compromised server** can let in any node, remove any device, and stop
  trusting any server. It cannot cut two other servers off from each other, since
  each server goes on trusting a host until its own operator confirms its removal
  ([MTRU#removing-a-host-node](../.workhorse/specs/mesh/trust.md#removing-a-host-node)).
  An older server goes by its removal of a server of a type that came later, as it
  can't tell that it is one. When the compromised server leaves or is replaced, the older
  one does not sign that removal again as its own where it does not know the type of the
  server removed, and an operator who revokes it chooses. The compromised server can get round that by first letting the other in
  as a device. The older one then signs the removal, goes on refusing that server once it
  is upgraded, and has newer ones ask their operators whether to remove it too
  ([MTRU#taking-over](../.workhorse/specs/mesh/trust.md#taking-over)).
  Removing it takes an operator at every other server, and what it lets in counts
  at each until then.
- **A removal cannot be held back by a relay**, only delayed. Every server passes on
  each statement about who belongs to the mesh that it keeps, and a statement stands
  on its signature whoever brought it. A node that is being refused is sent the
  removal that it is refused for. A server keeps all that a signer it trusts has said
  of who belongs. Of what other nodes say it keeps a limited amount, so that none of
  them can fill its disk, and it does not pass on what it does not keep. A server writes its
  removals so that they fit those limits, even at servers of an older version that
  cannot read how it was let in
  ([MWIR#kept-membership-statements](../.workhorse/specs/mesh/wire.md#kept-membership-statements)).
  A node that is cut off from everyone who has heard of a removal goes on trusting the
  node that was removed until it next meets one of them.
- **Lost state is not a first start.** A node that finds its keys or state missing,
  where the runtime has a record of them, stays out of the mesh and says so. It
  begins again only when an operator asks, so losing a file never quietly brings
  back a node with no memory of what was removed
  ([MPRC#unreadable-state](../.workhorse/specs/mesh/process.md#unreadable-state)).
- **A control interface for one user.** The mesh process takes requests over a
  socket in its own directory, and refuses a process of any user but its own
  ([MPRC#direction](../.workhorse/specs/mesh/process.md#direction)). An operator's
  request reaches it with who asked, and each change it makes is in the event
  history, those made while the daemon was away included.

### Services over the mesh

Being in a mesh gives a node no access to what runs on the others. An operator exposes
each service, and says who can use it.

- **Access is by node ID.** The server that exposes a service checks the node that
  proved its key on the connection, against a list that starts out empty. A mesh name
  or description is another node's own word for itself, and access given by name is
  recorded as the whole node ID
  ([MSVC#access](../.workhorse/specs/mesh/services.md#access)).
- **A refusal says nothing about what is there.** A node that asks for a service it
  cannot use is told what it would be told of one that does not exist, and a list of
  services holds only those it can use
  ([MSVC#discovery](../.workhorse/specs/mesh/services.md#discovery)).
- **A search tells every node it asks what is being looked for.** An operator who gives a
  name, tag or protocol to `mesh services find` sends it to every server of the mesh, and
  to every device too where they include them. The console sends none of these, and
  narrows the list itself.
- **Finding a service proves nothing about it.** A node can give its services any name or
  tag it likes, so one that is tagged as a Tamanu server is only claiming to be one. The
  console and the CLI show each with the node that offers it
  ([MSVC#exposed-services](../.workhorse/specs/mesh/services.md#exposed-services)).
- **A node cannot spoil a search for the others.** One that is silent, answers nonsense or
  offers far too many services is named as not asked, and what the others offer is still
  shown ([MSHM#finding-services](../.workhorse/specs/interface/mesh.md#finding-services)).
- **Taking access away ends connections at once**, as does a server ceasing to trust the
  node. A connection can stay open for weeks, so one left to finish could outlast the
  decision ([MSVC#access](../.workhorse/specs/mesh/services.md#access)).
- **A stolen phone** reaches only the services that let every node in, or that name it,
  and never a service of another device.
- **A server cannot pass a peer's service on.** A site service that is a link cannot be
  exposed, as the server at the far end would see the wrong node using it
  ([MSVC#exposed-services](../.workhorse/specs/mesh/services.md#exposed-services)).
- **A container reaches the mesh only through a mapping that an operator made.** The
  packet filter drops everything else that a container sends to a mesh address, and
  every packet from the network that claims to be from one. This holds on a server that
  is in no mesh too ([INFRA#mesh-addresses](../.workhorse/specs/runtime/infrastructure.md#mesh-addresses)).
- **An app can trust the source address of a connection** that arrives over the mesh as
  far as which server it is from, and no further: any app on that server which is mapped
  to the link connects from the same address.
- **What a peer sends goes to the target as it is.** Seedling does not inspect it, so a
  service that is exposed is open to whatever a compromised peer that can use it would
  send. The target needs the authentication it would need on any network.
- **The process that is most exposed gains no privilege.** The mesh process carries the
  traffic with no privilege over the network: the daemon makes the device and writes the
  rules, and the rules hold what it sends through that device to app services. What a peer
  says as it opens a connection to a service, and the compressed traffic it sends, are
  fuzzed with the rest of what arrives from the network. It also reads the packets of
  the containers that use a link, and a flaw there would let a container attack it from
  inside the host.
- **The connection log holds no contents**, and never leaves the server but by its
  backup and by an operator's export. It does say which servers talked, when and how
  much. A peer that keeps trying a service it is refused cannot push other connections
  out of the log, as refusals are counted together and discarded first
  ([MSVC#connection-log](../.workhorse/specs/mesh/services.md#connection-log)). An export
  is written so that a spreadsheet does not run a node's description as a formula
  ([MSHM#connection-log-export](../.workhorse/specs/interface/mesh.md#connection-log-export)).
- **Compression can give away a little.** The size of compressed traffic says something
  of what is in it, and someone who can place their own text beside a secret, and can
  see the sizes, can work the secret out. Each connection is compressed by itself, which
  limits this to those who share one. An operator can turn compression off for a service
  where that matters
  ([MSVC#compression](../.workhorse/specs/mesh/services.md#compression)).

### Relaying

A node that cannot reach a peer directly reaches it through other nodes of the mesh,
which carry its traffic without being able to read it.

- **Relays read nothing.** Two nodes' connection through relays is an ordinary mesh
  connection, with the same keys and checks as a direct one, and each of its packets
  crosses each hop whole, inside the connection between those two neighbours. A relay
  passes the packet on unchanged and sees neither its contents nor which service it is
  for ([MESH#confidentiality](../.workhorse/specs/mesh/overview.md#confidentiality),
  [MWIR#relayed-packets](../.workhorse/specs/mesh/wire.md#relayed-packets)).
- **One pair cannot starve another.** An operator can limit how fast the host relays,
  which counts only what it passes on for others. At its limit the host shares the rate
  evenly between the pairs that have something to send through it, and gives what one
  leaves unused to the others, so one large transfer cannot hold back another pair's
  sync ([MRLY#relaying](../.workhorse/specs/mesh/relaying.md#relaying)). A host has no
  limit until an operator sets one.
- **Relaying can be turned off.** A host whose relaying is off withdraws every route it
  has sent and closes every path through it
  ([MWIR#routes](../.workhorse/specs/mesh/wire.md#routes),
  [MWIR#paths-through-relays](../.workhorse/specs/mesh/wire.md#paths-through-relays)).
  The operator is shown first whom it is relaying for, since a pair with no other path
  is cut off from each other
  ([MSHM#setting-how-the-host-relays](../.workhorse/specs/interface/mesh.md#setting-how-the-host-relays)).
- **An operator sees what is relayed.** The host shows each pair of nodes it is relaying
  for, with the rate now and the amount over the last 24 hours, and its total rate
  ([MRLY#relay-activity](../.workhorse/specs/mesh/relaying.md#relay-activity),
  [MSHM#listing-what-is-relayed](../.workhorse/specs/interface/mesh.md#listing-what-is-relayed)).
- **A relayed address is no address.** The address of a path through relays is never
  remembered, announced, or reported as one that others see the host at, and a host acts
  on a peer's report of its address only for a path through no relay. A relay therefore
  cannot have a host announce an address of the relay's choosing
  ([MWIR#address-reports](../.workhorse/specs/mesh/wire.md#address-reports)).
- **Paths only between trusted nodes.** A node on a path refuses it where it does not
  trust either end or the next node, and closes it once it stops trusting any of them. A
  route through a node it does not trust is held unused
  ([MWIR#paths-through-relays](../.workhorse/specs/mesh/wire.md#paths-through-relays),
  [MWIR#routes](../.workhorse/specs/mesh/wire.md#routes)).
- **A lie about routes is bounded.** A route names every relay on it, and one that names
  a node twice, or the node it is sent to, is disregarded, so no route leads round in a
  circle. A relay's cost is counted as no lower than the default for its kind of node
  ([MRLY#path-choice](../.workhorse/specs/mesh/relaying.md#path-choice)). Routes and
  requests for a path have limits on their size, and their decoding is fuzzed with the
  rest of what arrives from the network.

### Metadata endpoint and identity tokens

A pod obtains Canopy identity tokens for its app from the runtime's
metadata endpoint (`localmeta`), so it holds no credential of its own to
present, and none that could leak
([META](../.workhorse/specs/runtime/metadata-endpoint.md)).

- **Caller attribution by source.** The runtime attributes each
  connection to the pod instance or shell session whose pod network it
  arrives on, from its source address alone. The pod sources rule drops
  a packet whose source lies outside its bridge's prefix, so a pod cannot
  claim another's network. A caller the runtime cannot attribute, as
  while its records cannot be read, is refused as undetermined, never
  answered as some other caller
  ([META#callers](../.workhorse/specs/runtime/metadata-endpoint.md#callers),
  [INFRA#pod-network-sources](../.workhorse/specs/runtime/infrastructure.md#pod-network-sources)).
- **Only pod bridges reach it.** The isolation table drops traffic to
  the endpoint's address arriving on any other interface, the host's own
  loopback included
  ([INFRA#metadata-endpoint-addressing](../.workhorse/specs/runtime/infrastructure.md#metadata-endpoint-addressing)).
- **Sessions against SSRF.** Every request but the one for a session
  needs a session token, obtained with a `PUT` and presented in a header,
  and valid only for the pod network that obtained it. A workload that
  can be made to fetch an attacker's URL cannot make that `PUT`. A request
  carrying `Forwarded` or `X-Forwarded-For` is refused, so a proxy relaying
  for someone else gets nothing. Session tokens are MACs under a key held
  only in memory, so a restart ends every session
  ([META#requests](../.workhorse/specs/runtime/metadata-endpoint.md#requests),
  [META#sessions](../.workhorse/specs/runtime/metadata-endpoint.md#sessions)).
- **Hop limit against relays.** The endpoint sends every packet with a
  hop limit of 1, so a container forwarding others' traffic, such as a
  VPN or NAT gateway, cannot complete a connection for them and lend
  them its pod's identity
  ([META#callers](../.workhorse/specs/runtime/metadata-endpoint.md#callers)).
- **Connections bounded per pod.** The endpoint holds only so many
  connections open from each pod network, closing any beyond them at
  once, and closes a connection left idle, so a pod cannot pin the
  runtime's descriptors and memory, or take the endpoint from other pods
  ([META#callers](../.workhorse/specs/runtime/metadata-endpoint.md#callers)).
- **Per-pod declaration.** Only a pod that declares `pod.canopy_oidc`
  obtains tokens, and a pod that lists audiences obtains them for those
  alone. A pod of the current definition is held to what that definition
  declares now, so narrowing or withdrawing a declaration takes effect
  without a restart; an action's job and a shell session's job keep the
  declaration of the evaluation that started them. Canopy's own grants to
  the app still apply, so a list can only narrow them. A pod declaring
  nothing is refused before the app's Canopy standing is considered
  ([META#governing-declaration](../.workhorse/specs/runtime/metadata-endpoint.md#governing-declaration),
  [POD#identity-tokens](../.workhorse/specs/language/pod.md#identity-tokens)).
- **Per-app rate limit.** Requests the runtime forwards to Canopy are
  limited per app, so one app asking too often cannot use up the host's
  device-wide Canopy limit for the others
  ([META#identity-tokens](../.workhorse/specs/runtime/metadata-endpoint.md#identity-tokens)).

### Volume safety

- **Held volumes** for accidental deletion of managed site volumes and
  app volumes whose name was removed from the script
  ([ACTU#held-volumes](../.workhorse/specs/runtime/actuation.md#held-volumes)).
- **Read-only volume shells** when the web UI is in read mode, so
  inspection cannot mutate
  ([UI#shells](../.workhorse/specs/web/console.md#shells)).
- **Snapshot site volumes are inherently RO at the filesystem level**
  (BTRFS) and the runtime checks that property when serving them
  ([SITE#site-volume-snapshots](../.workhorse/specs/runtime/site-resources.md#site-volume-snapshots)).
- **Bind site volumes require an absolute host path** — there is no
  string interpolation that could resolve to one
  ([SITE#site-volumes](../.workhorse/specs/runtime/site-resources.md#site-volumes)). The operator-as-root
  assumption (N1) accepts that they can still point this anywhere.

### Secret parameter handling

- **Encryption at rest** under a runtime-managed secret key, sealed to the
  host's TPM where it has one, and otherwise in a key file with the same
  permissions as the database
  ([SEC#secret-key](../.workhorse/specs/runtime/secrets.md#secret-key), [SEC#storage](../.workhorse/specs/runtime/secrets.md#storage)).
- **Redaction wherever the runtime reports a value.** A secret parameter's
  value, a secret action or shell param's value, and a derived value are
  sensitive. Any describe field, parameter value, history entry or event
  value that contains one reads as withheld, and each occurrence is masked
  in breadcrumbs, fault descriptions, error messages and the daemon's log
  lines. A secret's earlier values stay sensitive after it changes. Output
  from workloads and shell sessions is passed through as it is
  ([SEC#redaction](../.workhorse/specs/runtime/secrets.md#redaction)).
- **Every OI response and event is checked as a whole** before it is sent,
  and any string other than an identifier that holds a sensitive value is
  masked, so a member no narrower rule names cannot leak one. Names, ids,
  kinds, states and times are never withheld, and a retrieved definition is
  returned as the operator wrote it
  ([SEC#responses-and-events](../.workhorse/specs/runtime/secrets.md#responses-and-events)).
- **The action log seals sub-action params** that are secret or hold a
  sensitive value
  ([HIST#action-calls](../.workhorse/specs/runtime/history.md#action-calls)).
- **Automatic migration** when a parameter transitions from non-secret to
  secret, so the historical plaintext does not linger
  ([SEC#migration](../.workhorse/specs/runtime/secrets.md#migration)).

### Seeds and derived values

- **App and operation seeds are encrypted under the same key** as secret
  parameters, and are never given to a script, an operator, a log or an
  event ([SEC#seeds](../.workhorse/specs/runtime/secrets.md#seeds)). The key
  file and the database together disclose every value an app derives, past
  and future, so they carry the same weight as every secret parameter.
- **Seeds are never exported.** An app moved to another host is registered
  there with a fresh seed, rather than carrying a secret that discloses more
  than any one parameter does
  ([SEC#app-seeds](../.workhorse/specs/runtime/secrets.md#app-seeds)).
- **Rotation is the recovery for a disclosed seed**, at the cost of every
  derived value; it needs the console's dangerous mode or an explicit `--yes`
  ([SEC#app-seed-rotation](../.workhorse/specs/runtime/secrets.md#app-seed-rotation)).
- **Derived values are redacted like secret parameters**, including those an
  operation's closures derive
  ([SEC#matching](../.workhorse/specs/runtime/secrets.md#matching)).

### TLS certificate handling

The runtime owns the full lifecycle of operator-managed certificates
to keep key material out of the proxy's reach until the moment of a
TLS handshake.

- **Encryption at rest** for ACME account keys, DNS-provider
  credentials, manual private keys, and CSR-flow private keys, all
  under the same secret key used for secret parameters
  ([TLS#acme-accounts-and-settings](../.workhorse/specs/runtime/tls/certificates.md#acme-accounts-and-settings),
  [TLS#dns-providers](../.workhorse/specs/runtime/tls/certificates.md#dns-providers), [TLS#certificate-selection](../.workhorse/specs/runtime/tls/certificates.md#certificate-selection),
  [TLS#certificate-signing-requests](../.workhorse/specs/runtime/tls/certificates.md#certificate-signing-requests)).
- **Daemon-driven ACME-DNS** so DNS-provider credentials never
  reach the proxy or its persistent configuration. The runtime runs
  the ACME client itself, publishes the DNS-01 TXT record via the
  `DnsProvider` trait, and only then hands the resulting certificate
  to the proxy via the cert-serving endpoint
  ([TLS#acme-dns-01-issuance](../.workhorse/specs/runtime/tls/certificates.md#acme-dns-01-issuance)).
- **No private keys in the proxy config** — the rendered Caddy JSON
  references the cert-serving endpoint URL and never contains cert
  bytes or keys, so the blue/green replay cache is safe to keep
  in plaintext ([TLS#serving](../.workhorse/specs/runtime/tls/certificates.md#serving)).
- **Cert-serving endpoint scope.** The endpoint binds to the
  seedling-proxy bridge gateway address, a ULA in `fd00::/8`. The kernel
  accepts traffic for it on any interface, so the isolation table drops
  what does not come from the proxy's network or the host itself, and the
  endpoint does not listen until that table is installed
  ([INFRA#access-to-runtime-endpoints](../.workhorse/specs/runtime/infrastructure.md#access-to-runtime-endpoints)).
  It requires a per-installation token in the URL path. The token is stored as a 0600-permission file
  alongside the database secret key. Defence-in-depth against a
  non-root host process attempting to enumerate hostnames and harvest
  private keys.
- **Redaction in the OI.** The `tls.cert.list`, `tls.policy.list`, and
  `tls.dns-provider.list` responses describe certificates and
  providers without exposing private key material, account keys, or
  provider credentials ([TLSM#certificates](../.workhorse/specs/interface/tls.md#certificates),
  [TLSM#policies](../.workhorse/specs/interface/tls.md#policies), [TLSM#dns-providers](../.workhorse/specs/interface/tls.md#dns-providers)). The CSR-flow
  contract additionally requires that a server-generated private key
  never leaves the host
  ([TLS#certificate-signing-requests](../.workhorse/specs/runtime/tls/certificates.md#certificate-signing-requests)).
- **Autonomous renewal** of ACME-DNS certificates by a background
  task, before expiry, so a stalled operator does not turn into a
  served-cert outage. Manual and CSR-derived certs are flagged via
  the `cert_expiring_soon` fault ([TLS#expiring-certificates](../.workhorse/specs/runtime/tls/certificates.md#expiring-certificates)).

### Audit and observability

- **Audit log** records every OI request, the actor, and the resulting
  effect, separately from the autonomous operations log
  ([AUD#storage](../.workhorse/specs/runtime/audit-log.md#storage)).
- **Wire-level actor binding** ensures the audit log can resolve the
  human (or system account) behind every action
  ([WIRE#actor-attribution](../.workhorse/specs/interface/wire.md#actor-attribution)).
- **Generation history** retains both old and new values for every param
  change, enabling rollback and forensic diffing — secret values stay
  encrypted ([SEC#generation-history](../.workhorse/specs/runtime/secrets.md#generation-history)).
- **Fault surface** turns persistent error conditions
  (`disallowed_registry`, `script_error`, `health_check_failed`,
  `operation_failed`, `operation_cancelled`, etc.) into operator-visible
  state, not just log noise ([FLT#fault-records](../.workhorse/specs/runtime/faults.md#fault-records)).

### UI ergonomics that reduce blast radius

These are not security boundaries but they reduce the chance of an
operator confusing themselves into a destructive action:

- **Three-tier safety mode** in the web UI (read / write / dangerous) with
  a 10-minute elevation timeout. Read mode disables every write-tier
  control by default; volume shells are still available but auto-RO.
- **Confirmation dialogs** for destructive volume actions, distinguishing
  "moves to held" from "permanently deletes"
  ([UI#volumes](../.workhorse/specs/web/console.md#volumes)).
- **Plan-then-apply** for parameter changes
  ([PRM#change-planning](../.workhorse/specs/interface/params.md#change-planning)) so an operator can preview
  what an update will trigger before committing.

## Reviewing changes against this model

When reviewing a feature, walk it against the boundaries:

1. Does it expose a new way for a workload to influence seedling's
   behaviour beyond what the BSL declared? (T3)
2. Does it bridge two apps that are not deliberately wired together by
   the operator? (T4)
3. Does it persist new operator-facing data that should be redacted in
   the OI surface? (T6, T9)
4. Does it short-circuit the audit log? (T8)
5. Does it create a destructive action without a confirmation path or a
   recoverable hold? (T7)
6. Does it move TLS key material into a place the proxy or its config
   cache can read? (T9)
7. Does it put anything outside the mesh's encryption that identifies a
   node, a mesh, or mesh traffic as such? (T10)
8. Does it give a node something on another that no operator there chose to
   expose to it, or let a container reach the mesh without a mapping? (T4, T10)

If a change relaxes a boundary on purpose (e.g. exposing a new capability
to BSL), call it out and update this document so the new posture is the
recorded one.
