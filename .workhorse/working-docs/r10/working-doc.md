---
status: complete
---

# Mesh and relays

Seedlings in one deployment form a private, encrypted mesh, so that a site cut off from central or the internet can still get through by way of a peer that has a route. This doc holds everything settled so far, the reasoning behind it, and what is still open. It came out of a long design discussion in December 2026, which began from bestool W5.

Items marked **(proposed)** were suggested and not objected to, but Félix hasn't explicitly agreed to them. Everything else has been agreed or was decided by Félix.

## Background

- **Why.** Networks at our sites partition in odd ways. The case where facility A can't reach central, but can reach facility B, which can, has happened in Samoa.
- **Why Seedling and not bestool.** Seedling already controls container networking. Every managed deployment should be running Seedling by the end of 2027, with Windows servers phased out by then. bestool joining the mesh is useful only if it's cheap.
- **Why not Tailscale.** It can't add nodes, revoke access or follow nodes that change address without reaching its control plane. It is easy to detect on a LAN, needs to be the active VPN app on a phone, and has no post-quantum key exchange.
- **Grove.** An earlier attempt is on the `grove-as-gossip` branch (PR #34, closed unmerged on 30 July 2026). This takes its mesh and none of its application parts. Grove had one leader signing the member list, and rejected payloads more than five minutes old, which would have stopped offline nodes catching up.
- **The original card.** Its lines on Canopy-issued certificates and on never carrying patient data no longer hold.

## Behaviour

### Scope

- There is one mesh per deployment, and meshes don't cross between deployments.
- Every standalone Seedling has a randomly generated mesh ID, so it is a mesh of one. This was Félix's suggestion, replacing a founding record whose hash was the mesh ID. Joining two Seedlings is then a merge, and the smaller side takes the bigger side's mesh ID.
- How that would work in detail **(proposed)**:
  - A ticket only moves a mesh of one. If both sides have several nodes, the ticket is refused and the operator has to merge them explicitly.
  - Between two single nodes, the ticket issuer's mesh ID is kept.
  - The two nodes involved settle the ID and record it in the signed statement. No other node works out sizes, since they can disagree in a partition.
  - Each node's trust starts from itself and the signer that admitted it.
  - A node that leaves goes back to a new mesh of one.
  - A lone Seedling keeps the mesh port closed until it issues or redeems a ticket.
- The mesh carries patient data, because it carries application traffic. Diagnostic data must never contain patient data. These are separate rules.
- Tamanu's UUIDs, which appear in its URLs, aren't sensitive. Identifiers usable more widely, such as a national health number, are. If the mesh ever handles HTTP itself, it records paths but not query strings **(proposed)**.
- The mesh must work for deployments that don't use Canopy.
- The same design serves two servers and dozens of servers with thousands of users.
- Tamanu doesn't know about the mesh. On a user's device, the mobile app, browser shell or a small agent does.

### Identity

- Each node has two keys. A long-lived **identity key**, post-quantum from the start, signs short-lived **mesh keys** that secure connections. The identity key is never used in TLS.
- The node ID is the hash of the identity key. Identity keys don't rotate. A new key is a new node, and rules pointing at the old one stop working until someone updates them. No node can claim to be another.
- One machine can run several identities at once, in the same mesh or different ones, so that a new identity can be set up before the old one is shut down. In each mesh one of them is marked primary, and all outgoing connections use it. An operator switches it once the new one is ready.
- Mesh keys rotate automatically every 7 to 45 days, jittered across nodes, with enough overlap that a node cut off for a long time isn't locked out.
- Old mesh keys are rejected by a counter and not a clock. A node restored from a snapshot is told the latest counter its peers have seen, and signs a higher one.
- Two machines could share an identity only if one was cloned without a TPM, with sealing turned off, or along with a virtual TPM. Otherwise the clone can't unseal its keys, and Seedling already refuses to start in that case. A restored node's counter jumps once, while clones keep overtaking each other. When that happens, both machines file a fault, and the operator gives one of them a new identity. Seedling doesn't choose which.
- One mesh can hold several key algorithms at once. An upgrade happens in two steps: every node learns to accept the new one, then nodes start using it. Each mesh has a minimum setting, so that old algorithms can be turned off.
- The certificate in the handshake only carries the mesh key and the identity key's signature. There is no certificate authority.

### Roles

There are two separate properties, both set by a node's approval and never by the node itself.

| | **Signer**: can admit other nodes | **Member**: can't admit other nodes |
|---|---|---|
| **Host node**: a server | **Host signer**, such as a Tamanu central or facility server | **Host member**, such as a reporting server that shouldn't admit anyone |
| **Device node**: something a person uses | **Device signer**, such as the phone of a facility's local IT | **Device member**, such as a clinician's phone or laptop |

What each type can do:

| | Host signer | Host member | Device signer | Device member |
|---|---|---|---|---|
| Use services on a host node | Yes | Yes | Yes | Yes |
| Use services on a device node | Yes | Yes | No | No |
| Relay for others | Yes | Yes | Yes | Yes |
| Admit a device member | Yes | No | Yes | No |
| Admit a device signer | Yes | No | No | No |
| Admit a host node | Yes | No | No | No |
| Distrust a device node | Yes | No | Yes | No |
| Distrust a host node | Yes, and each server's operator confirms | No | No | No |
| Sign a split or a merge | Yes, and each server's operator confirms | No | No | No |

Félix asked that whichever spec defines these terms has the first table, with its examples, so that the four types are clear at a glance. It belongs with the definitions, and the second table goes with the rules on trust.

- A node that can admit others is a **signer**, and one that can't is a **member**. By default every Tamanu server is a signer, facilities included.
- These are two separate dimensions, so there are four types of node: host signer, host member, device signer and device member. "Host node" is used in full because "host" already means the machine a Seedling daemon runs on.
- Whether a node is a signer is part of its approval. Only a host signer can admit a signer of either kind, so that a stolen administrator's phone can let in only members.
- A device can't connect to another device's services. Every other combination is allowed. This is fixed for every mesh.
- That rule covers services only. Devices still relay, gossip and admit people in person.
- Only a host can approve another host. Canopy can also bring hosts in.
- There are no administrator nodes and no control plane.
- Operators sign nothing in the mesh. They are known only on their own server, where they ask for things and confirm them, and every signature is made by a node with its own identity key.

### Trust

- New nodes get no implied trust.
- The **trust list** holds approvals signed by signers. Each signer a node visits adds its own approval.
- The **distrust list** holds node IDs of either role, and overrides any number of approvals.
- A node is trusted if it isn't on the distrust list, and at least one approval of it comes from a signer that is itself trusted, or that has retired. Checking only that the signer isn't distrusted would leave a gap: a stolen phone could admit a second signer, and nodes admitted by that one would stay trusted after the phone was removed.
- A distrust entry is signed by the node that adds it, with its own identity key.
  - **Against a device node:** any signer can add one, host or device, and every node applies it as soon as it hears. The common case is local IT removing a stolen phone from their own phone, without involving the Tamanu sysadmin.
  - **Against a host node:** only a host signer can add one. It is passed on, but each server applies it only once its own operator confirms, so that one compromised server can't cut the others off. Until then, that server still trusts the node and whatever it approved.
  - Device nodes have no operator to ask, so for an entry against a host node they follow the host nodes that their approvals lead back to **(proposed)**.
  - An entry stays in force if the signer that added it is later distrusted, because otherwise a stolen phone would come back when the phone that removed it was itself removed. A device removed wrongly joins again with a new identity **(proposed)**.
  - On a server, entries can be added from the console as well as the CLI.
- Every node holds and passes on the distrust list. Members can't add to either list.
- A retired signer's approvals still count. A distrusted signer's don't.
- Signers hold the full trust list. Members always keep the signers and the distrust list, and can forget other peers, since each node can present its own approvals.
- When a signer is distrusted, whoever removes it sees a list of the nodes that only it had approved, so that the good ones can be approved again.
- A node can announce its own departure.

### Joining

There are no bulk invites.

- **In person:** a signer, which can be a phone, admits one device at a time with a confirmation. This works with no server and no internet.
- **By link:** any signer can issue one, for whatever it could admit in person, so a device signer's link admits only a device member. Seedling and the apps produce the link and never send it. The person sends it themselves, by email or however they like. It carries a token, optionally with a PIN sent separately, and is redeemed at a signer that is reachable online. Opening the link must not use it up.
- **Servers without Canopy:** an operator copies a ticket from one Seedling to another.
- **Servers with Canopy:** Canopy tells a host which node IDs belong to the deployment, and the host admits them with an ordinary signed approval. Canopy names the mesh that they join, so that several new Seedlings don't pair off into separate meshes.
- Canopy is fully trusted in the threat model. A deployment that doesn't want that doesn't connect to it, so there is no setting. Canopy doesn't merge meshes by itself, to avoid accidents.
- Invites are single use, and each names the one signer where it is redeemed, since two signers that can't reach each other couldn't tell whether one had been used **(proposed)**.
- Server tickets expire after a day and links after a week, by the clock of the signer that redeems them **(proposed)**.
- Invites carry their own stealth secret, so that a leaked one doesn't reveal the mesh. The mesh's secret is sent only after admission **(proposed)**.
- A device signer's link names a server for redemption if it can reach one that is a host signer, because a phone is often off or asleep when the link is opened. Otherwise it names the phone itself, and the app says that the phone has to be on **(proposed)**.
- A server holding a link for a device signer cancels it if that signer is distrusted before it is used **(proposed)**.

### Splitting and merging

- Either is an intentional trust event, made with a statement that assigns every node. Only a host signer can sign one, and each other server moves only once its own operator confirms. Device nodes follow the host nodes that their approvals lead back to.
- A split creates a new mesh ID and stealth secret. Node IDs stay the same, and addresses change.
- Moved nodes keep answering unmoved ones only to hand them the statement, until each has moved or an operator writes it off. Nodes that were offline during a split must not be stranded.
- A merge needs a signature from a host signer on each side.

### Finding peers

- A node tries every address it has at once: remembered ones, signed announcements gossiped by peers, answers from the local network, and configured ones. Canopy is an optional extra **(proposed)**.
- A node always listens for disguised beacons on the local network, but sends them only when it needs to, such as at startup, after a network change or when peers are missing. A regular broadcast would make the mesh easy to spot **(proposed)**.
- Addresses are only hints. The node ID is always proven.
- This has to work with DNS and DHCP down, using link-local networking.

### Staying hidden

- A node ignores anyone who doesn't know the mesh's stealth secret, and no identifiers appear on the wire.
- There is one stealth secret per mesh, generated along with the mesh ID. It is a key shared by every node, and it is mixed into the keys for the first packets of a connection. It also masks the QUIC version number differently in each packet, since any fixed value would let someone watching the network recognise the mesh.
- It isn't used to authenticate anyone or to protect traffic. Identity keys and the key exchange do that, so a leaked secret reveals only that the mesh is there.
- A node needs a secret before it can connect at all, so every way of joining hands one over **(proposed)**:
  - A ticket, link or in-person code carries a temporary secret made for that invite, along with the signer's node ID and addresses. The signer answers it only until the invite is used or expires.
  - With Canopy, the host makes the same kind of invite for each node it is told about, and Canopy passes it on.
  - Once admitted, the node is sent the mesh's own secret over the encrypted connection, and stores it as carefully as its keys.
- A node that loses the secret joins again with a new invite.
- The secret is permanent, and changes only when an operator rotates it or when a mesh is split or merged. A schedule would lock out the long-disconnected sites the mesh exists for, and wouldn't remove anyone, since old secrets have to keep being answered while any node might still hold one **(proposed)**.
- After a rotation, nodes keep answering the old secret until an operator stops them. The console lists the nodes not yet on the new one, so that the operator can see when nothing is left to strand **(proposed)**.
- A node removed from the mesh keeps the secret, so it can still tell that the mesh is there until the secret is rotated. It can't connect, because the distrust list is what removes it. Rotation is for a secret that has leaked.
- The secret hides the mesh and grants no trust.
- The aim is to give nothing away to strangers. Partners are told about the mesh openly, through the existing port and address requirements.

### Relaying and paths

- Relaying nests QUIC inside QUIC, over several hops if needed. It never opens a separate plain UDP path. A relay can't read what it carries.
- Every node relays by default, phones included, and it can be switched off.
- Each node has a relay cost, summed along a path to choose between paths. Direct is 0, a server is 1 and a phone is 100.
- Each node has a rate limit it enforces itself, and the lowest on a path sets the speed.
- Phones relay over Wi-Fi and Bluetooth by default, and over mobile data only if that is turned on.
- A direct path's cost rises slowly with measured delay and loss, so that a bad direct link can lose to a good relay.
- Paths close to the cheapest and similar in delay share the traffic, except that phone paths are never shared. When only one path carries traffic, the next best is kept open as a backup. Others aren't opened.

### Carrying traffic

- TCP travels as QUIC streams, and UDP as QUIC datagrams. A UDP packet too big for a datagram goes on a short-lived stream.
- ICMP is handled for at least some types. IP encapsulation has a frame type reserved and stays unbuilt until something needs it.
- An app's TCP connection completes only once the far end has answered, so that a server that is down looks down.
- The receiving app sees the originating node's mesh address as the source.
- Restarting the mesh may drop open TCP connections. The mesh runs as its own process from the start, so that Seedling upgrades rarely restart it. A Seedling and a mesh process of different versions have to keep working together.
- The mesh process keeps its own keys, lists and other state, and works without asking Seedling anything. Seedling tells it which services to expose and link, and reads its status, over one local interface **(proposed)**.

### Addresses and names

- A mesh address is a fixed prefix shared by all meshes, then the mesh ID, then the node ID, so that one CIDR rule on a node, or in an app's settings, can match any mesh. The sizes are 40, 24 and 64 bits, with the prefix `fd6d:6573:6800::/40` ("mesh" in ASCII).
- Mesh addresses are only seen inside a node. On the network, mesh traffic is UDP between the machines' ordinary addresses, so a partner's firewall never sees a mesh address or needs a rule for one.
- Seedling drops packets that claim a mesh address and didn't arrive through the mesh.
- Each node has a name computed from its node ID, such as `dahof-gatah-jijok-livam.mesh.internal`. There is nothing to register, claim or go stale.
- A node also sets its own description, such as "Tamanu central". People see it in tools and logs, and it is never used to connect. Devices default to their model, so that people's names aren't spread around **(proposed)**.
- Traffic to a mesh name always takes the mesh.

### Services

- Any node can expose services. Each has a port, protocols, self-reported names and tags. Names are claims, and not global names.
- Nothing is exposed unless someone chose to, apart from Seedling's own services below. The exposing node learns who is connecting, even through relays, and does its own filtering.
- Services aren't gossiped. A node can be asked directly, or found with a discovery query, or listed in an optional directory.
- A query lists only what the asker may use, says which nodes it couldn't reach, and goes to servers before phones and laptops.

There are three uses:

| Use | How it finds the service | What makes it safe |
|---|---|---|
| A facility's Tamanu reaching central | It doesn't search. An operator links it | A fixed node ID |
| A member's app launcher listing Tamanu servers | It searches, and considers only hosts | The server's HTTPS certificate |
| A collector fetching diagnostics | It searches for diagnostics endpoints | Each node allows only the collector |

- **Linking Seedlings** uses what already exists. An operator adds a mesh peer's service as an endpoint of a site service, and maps an app's external service to it.
- **Apps** reach the mesh only through services that an operator has linked. A container can't connect to a mesh address directly, even if it knows one.
- **Seedling itself** has more access, and uses some services between host nodes with no operator linking them. Passing on Canopy calls is the first. Copying diagnostic journals would be the next, and moved to #bestool/V5 on 1 January 2027.
- Limits on Seedling's own services **(proposed)**:
  - The mesh carries them like any other service, with the same connection logs. What differs is that Seedling exposes and uses them automatically.
  - Only host nodes can use them, so a phone can't pose as a server to Canopy.
  - Their names are reserved, so that an app can't pose as one.
  - Passing on Canopy calls reaches Canopy and nothing else, so it isn't a way out to the internet.
  - An operator can turn each one off on their own server.
- A support person reaches a user's device through a host, and not directly.

### Networks and firewalls

- The mesh uses UDP port 6374, which spells MESH on a phone keypad. IANA lists it as unassigned.
- TCP port 6374 is reserved for a fallback protocol, for a site where UDP can't be used. Nothing listens on it until one exists. Seedling keeps both from being claimed by an app.
- Both are added to the list of ports partners already allow between Tamanu servers, and between users and servers, so that turning on a fallback later doesn't need a second firewall change **(asking for TCP from the start is proposed)**. Partners are also given the servers' ordinary addresses to allow over the internet.
- The mesh connection can't be inspected in transit, whether by a firewall's certificate or by handing over session keys.
- Each Seedling host keeps connection logs: which node, which service, when and how much, and never contents. These are part of the first version.
- If a partner insists on inspecting contents, a host at their site can end the mesh connection and pass the traffic through their firewall. This is a rare exception, requested in writing, and costs end-to-end privacy.
- When a peer's address responds and the mesh port doesn't, Seedling says that a firewall may be blocking it **(proposed)**.

### Follow-ups the core must not rule out

- Taking over hostnames, and then IP addresses, for apps that can't be changed. This would be a local, operator-set rule saying that a destination is a given peer. IP takeover is a nice-to-have for sites with hard-coded IPs. Links should therefore point at a node and port, and never assume that the destination was a name.
- Softening planned restarts, by starting a new process while the old one finishes its connections. Connection IDs should be chosen so that packets can be sorted between the two.
- A fallback over TCP port 6374 for sites where UDP can't be used. It couldn't be as well hidden, because a TCP port shows that it is open before the caller has proven anything. A users' network that allows only web traffic would still need something on port 443.
- Removing a node through Canopy.
- Running the mesh on a server that doesn't have Seedling. The separate process makes this possible, and supporting it properly, with its own installing, upgrading and way to manage it, is a separate question.

## Implementation options

### Transport library

Replace `quinn` with `noq`, a maintained fork of it with multipath. About 20 files under `crates/` mention `quinn`, and it would stay as a dependency of `wtransport` and `reqwest`. The swap hasn't been tried. iroh itself is out, because it can't yet do post-quantum identities.

### Cryptography

The first card moved Seedling from `ring` to `aws-lc-rs`. Checked on 25 December 2026:

| Library | ML-DSA | State |
|---|---|---|
| `aws-lc-rs` 1.20.0 | Yes, stable | By far the most used of these with ML-DSA, and the default in `rustls`. C and assembly, so phone builds take more work |
| `ml-dsa` 0.1.3 (RustCrypto) | Yes | Pure Rust. Its README says it has never been audited |
| `libcrux-ml-dsa` 0.0.13 | Yes | Partly formally verified. Four advisories in 2026, all fixed |
| `fips204` 0.5.2 | Yes | Pure Rust. Two advisories in December 2026, both fixed |
| `ring` 0.17.14 | No | Seedling's provider until #S10 |

- **Landed in #S10 on 25 December 2026.** All of Seedling's TLS uses `aws-lc-rs`, and `ring` is out of the build on every release platform. The crypto provider is built in one place in the protocol crate, naming its key exchange groups rather than taking the provider's defaults, whose order a build feature decides. The mesh uses that same provider rather than making its own, so that one place sets the algorithms.
- #S10 also put the key exchange rules in the operator interface's transport spec: both ends support X25519MLKEM768 and X25519, a client that has the first lists it ahead of everything else, and the server takes the first group the client lists that it supports. The mesh follows the same rules, except that it requires X25519MLKEM768 on both ends, since every node is ours and there are no older clients to carry.
- `noq`'s other route to ML-KEM, its `ring-ml-kem` feature, uses the `ml-kem` crate, whose README also says it has never been audited.
- Identity keys: ML-DSA-65. The alternative was SLH-DSA-128s, and LMS and XMSS were ruled out.
- Mesh keys: P-384 to start, and ML-DSA later. ML-DSA-65 on both sides already works in `noq` through `rustls` raw public keys, but the handshake was about 11 KB one way and 9 KB the other, which matters on poor links.
- Key exchange: X25519MLKEM768.
- The identity key is sealed by the TPM where there is one, as Seedling already does for its secret key.
- Worth watching: Graviola, a `rustls` provider that builds without a C compiler. It has ML-KEM and no ML-DSA yet. ISRG funds `rustls`, and no ISRG ML-DSA library was found.

### Stealth in `noq`

Tested on 1.7.0. It lets us supply our own keys for the first packets through public interfaces, with no fork. A client with the wrong secret got no answer. Two gaps need a filter in front of `noq`, which hasn't been built:

- It answers a packet with an unknown QUIC version by listing the versions it accepts, which gives ours away.
- It answers a packet with our version and a connection ID that is too short.

Our version number is also readable on the wire, so the filter should disguise it.

### Nested QUIC

Tested on 25 December 2026 with a throwaway program, using real `noq` 1.7.0 connections over a simulated network in one process. **Nested QUIC is workable, and the design stands.** It needs BBR3 on poor links, and the mesh has to manage paths itself.

Each link had its own connection between neighbours, and the end-to-end connection travelled as datagrams inside those. "Plain" is one ordinary QUIC connection routed over the same links. Speeds are the median of three 8-second runs, in Mbit/s.

| Network, per link | Links | Plain, Cubic | Nested, Cubic | Plain, BBR3 | Nested, BBR3 |
|---|---|---|---|---|---|
| 20 Mbit/s, 10 ms, no loss | 1 | 19.2 | 18.6 | 18.7 | 17.5 |
| | 2 | 19.2 | 18.6 | 18.5 | 14.3 |
| | 4 | 19.2 | 18.5 | 17.8 | 15.7 |
| 20 Mbit/s, 10 ms, 1% loss | 1 | 5.9 | 5.3 | 16.1 | 15.0 |
| | 2 | 2.1 | 2.0 | 12.4 | 11.0 |
| | 4 | 0.6 | 0.6 | 9.3 | 4.0 |
| 2 Mbit/s, 50 ms, 2% loss | 1 | 0.9 | 0.8 | 1.7 | 1.3 |
| | 2 | 0.3 | 0.3 | 1.2 | 1.0 |
| | 4 | 0.2 | 0.2 | 1.1 | 0.8 |

- **Nesting costs little on a clean network.** With Cubic it is about 3% slower, at one link or four.
- **Loss matters far more than nesting.** Cubic, the default, collapses on lossy links with or without nesting. BBR3 at both layers was between about 2 and 7 times faster than nested Cubic there. BBR3 for the hops with Cubic inside gained nothing.
- **BBR3 costs some speed when nested,** between 7% and 22% on a clean network, and more than half over four links with 1% loss. The spread between runs was wide with loss, so treat those figures as rough.
- **Acknowledgements don't pile up.** Nesting raised return packets on each link by up to about 2.5 times, and usually by about 2. They didn't multiply with each hop.
- **Packet size.** Each link must carry at least 1,247 bytes of UDP payload, with 9 bytes allowed for a mesh header. That is an MTU of 1,275 over IPv4 or 1,295 over IPv6. A link with an MTU of 1,280, such as one over Tailscale or WireGuard, just fits over IPv4 and doesn't over IPv6. Near the limit, `noq`'s MTU discovery has to be set to search in smaller steps than its default.
- **The queue for each hop** made no clear difference between 32 KB and 1 MB.

**Moving a live connection.** With a relay open as a backup path, the direct link was cut during a transfer and later restored.

| How the dead path is dropped | Longest pause |
|---|---|
| The mesh closes it after 400 ms of silence | 0.9 s |
| The mesh closes it after 1 s of silence | 1.5 s |
| `noq` closes it, with a path idle timeout of 3 s | 3.5 s |
| Never dropped during the outage (idle timeout of 30 s) | No recovery until the direct link returned |

The connection survived, and moved back to the direct path with no noticeable pause. Relaying needs these rules:

- `noq` keeps preferring a path marked available after it goes dead. Marking it as a backup isn't enough, because data already sent on it isn't resent until the path is closed. The mesh must probe paths and close dead ones.
- `noq` doesn't copy a path's status to the other end, so each end has to apply the same choice. In an early run without this, the relay path was dropped as well and the connection failed.
- Once a direct path is closed, the mesh has to try opening it again.

**Not covered.** The tests ran in one process, with no real network, real devices, CPU limits or competing traffic. Sharing traffic across several paths wasn't tested properly. An early run that shared a direct link and a relay reached 32 Mbit/s over two 20 Mbit/s routes, which is promising. One of the 162 speed runs moved no data at all (four links, no loss, Cubic, 1 MB queue). It didn't happen again in 40 reruns and wasn't explained, so watch for it.

### Prototypes

The test programs are in `prototypes/` beside this doc. They are throwaway code, kept as a reference for the connection and relaying cards. Each is its own crate, outside Seedling's workspace.

- `nested`: run with `cargo run --release -- <mode>`. `smoke` is a quick comparison, `fail` cuts and restores the direct link, `mtufine` finds the smallest link that works, `stall big` and `stall small` repeat the run that stalled, and `matrix` is the full speed comparison, which takes several minutes.
- `stealth`: run with `cargo run`. It connects with ML-DSA keys and a stealth secret, and then probes the endpoint as a scanner would.

This folder is emptied when R10 merges, so copy out anything worth keeping before then.

### Protocol crate

The protocol goes in a standalone crate, because it has to run without Seedling in phone apps and on users' computers, Windows included.

### Firewalls

From search summaries only, since the vendors' pages couldn't be opened:

- FortiGate passes traffic it can't identify by default (FortiOS 7.2.0 and 7.4.1), and admins can change that to block. It has inspected QUIC by default since 7.4.2, and it's unclear whether that applies beyond port 443.
- Palo Alto's advice is to block unidentified UDP.
- WatchGuard's default wasn't found.

Stealth traffic has no pattern to match, so the way to allow it is a rule by port and address, with application control and SSL inspection off for that rule.

## Order of work

Félix put joining through Canopy ahead of relays, and expects parts of both to land together. The rest of the order was proposed and not objected to. The work cards on R10 follow it.

1. Move from `ring` to `aws-lc-rs`, with post-quantum key exchange **(landed, #S10)**
2. Swap `quinn` for `noq`
3. Encrypted, hidden connections between two nodes, with key rotation, and testing them on a FortiGate
4. The two lists, and joining by ticket
5. Linking services between Seedlings, with connection logs
6. Joining through Canopy
7. Relays and several paths
8. Canopy calls over the mesh
9. Service discovery, and then users' devices
10. Follow-ups: splitting and merging, then taking over hostnames and IP addresses

The first two would land on `main` by themselves, since nothing in them is specific to the mesh. Félix decided that everything after them merges into R10's branch and lands through R10's own pull requests. R10's branch needs updating from `main` once `noq` has landed, before the third step starts.

Work in other repositories, such as Canopy and the Tamanu apps, can't merge into R10's branch and would land in its own repository.

## Open questions

- [ ] How does a stock FortiGate treat stealth QUIC and plain QUIC, on default settings and with unknown traffic blocked?
- [ ] Where are the hard-coded IPs? The Tamanu server config holds none. Takeover can't help devices on a LAN, whose traffic never reaches Seedling
- [ ] What fallback do users' devices need on networks we don't control?
- [ ] How much work is the `noq` swap?
- [ ] Should the mesh use BBR3 everywhere, or only on links that lose packets?
- [ ] Why did one nested transfer stall completely in testing?
- [ ] What happens on a link too small for nested QUIC, such as Tailscale over IPv6?
- [ ] How does Canopy mark a call relayed through a peer, so that the topology isn't misread? (canopy A9)

## Trade-offs

- **A separate mesh process, and not part of the daemon.** It is one more thing to supervise, and versions have to be matched, but a Seedling upgrade doesn't cut off a sync, and splitting it out later would be harder.
- **QUIC over QUIC, and not packet forwarding.** Forwarding is faster, but needs a separate plain UDP path and started at one hop. Nesting adds one extra layer however many hops there are. A faster path could follow.
- **Two keys, and not one.** A single key would have to rotate, which means proving that a new key follows from an old one. Keeping the identity key out of TLS also frees its algorithm from what TLS libraries support.
- **No separate host ID.** A stable ID apart from the key would let a new key inherit old rules without anyone confirming it.
- **No founding record.** It gave trust a starting point, which each node can take from itself and the signer that admitted it.
- **No operator signatures anywhere in the mesh.** Other nodes could check them only where servers share operators, which can't be assumed.
- **Any signer can remove a device, and not only host signers.** A stolen administrator's phone could remove other devices until it is itself removed. They would have to join again, but no server would be affected, and local IT can act without waiting for anyone.
- **No administrator nodes, and no two-signer removal.** A control is worth adding only if the compromise needed to get past it doesn't already grant the same power.
- **Two lists, and not one signed member list.** A single list needs a leader or a way to agree, and neither works in a partition.
- **No names chosen by whoever approves a node.** They go stale when a facility becomes central, and someone has to maintain them.
- **No gossiped hostname rules.** Explicit links between Seedlings do the job.
- **No attestations to start with.** Only a host can approve a host, and the launcher also checks the server's certificate, which covers most of the same risk.
- **No bulk invites,** because they admit people nobody has confirmed.

## Testing notes

- A facility cut off from central keeps syncing through another facility.
- A node offline for months returns after its peers have rotated their mesh keys and the stealth secret.
- A node restored from an old snapshot rejoins.
- A link works once, and only at the signer it names.
- A device signer's link can't admit a signer or a host node.
- A distrusted signer's approvals stop counting everywhere, including those made by signers that only it had admitted. A retired signer's still count.
- A compromised server can't cut the other servers off with distrust entries.
- A device signer with no server in reach distrusts a stolen phone, and the entry spreads once it next meets a peer.
- A device signer's entry against a host node is ignored everywhere.
- A device can't connect to another device's service, directly or through a relay.
- An app can't reach a mesh address without a link, and can't reach one of Seedling's own services at all.
- A device can't use one of Seedling's own services.
- A transfer over the mesh carries on through an upgrade of Seedling.
- A live transfer moves to a relay within about a second of the direct link failing, and back again when it returns.
- Nested transfers run for hours over lossy links without stalling.
- Someone recording the network can't match two connections to the same mesh by any fixed bytes in them.
- A used or expired invite's secret gets no answer.
- A scanner without the stealth secret gets no answer to any packet, including an unknown version and a short connection ID.
- Two machines cloned without a TPM each file a fault, and it clears once one has a new identity. A restored machine files none.
- A discovery query during a partition says that some nodes couldn't be asked.
