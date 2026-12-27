# Plan: services linked between Seedlings over the mesh

R10's specs hold most of the behaviour, chiefly in Mesh services (MSVC). This card adds what they left open: the operator's methods in Mesh management (MSHM), the formats under Service traffic in Mesh wire formats (MWIR), what the runtime tells the mesh process (MPRC), faults, events, commands and the console's views.

## Decisions from drafting the specs

- **The connection log has a file of its own,** `connections.db`. In `mesh.db`, a damaged log would take the node off its mesh, and leaving or discarding would empty the record that security teams rely on.
- **The connection log goes into `seedling-logs`,** and the host keeps 7 days of what a successful backup holds. Without a backup it keeps 90 days, up to 1 GiB (Félix). The mark of what is backed up lives with the entries, in the mesh process, which is the one that prunes.
- **A run goes on without a connection log it cannot read,** since failing would hold back the journal logs until they aged out. Leaving `connections/` out says it was not read; an empty one says there was nothing.
- **Exports of older entries are pulled from the backups** where backups run, so the console and CLI say nothing of what the host has pruned (Félix).
- **Traffic goes on, with a fault, while the log cannot be written** (Félix).
- **`seedling-logs` stays at format 1,** since an added directory does not stop an earlier version reading the rest.
- **Taking access away closes open connections.** A database connection can stay open for weeks.
- **A refusal doesn't say whether the service exists.** The linking host gets a fault that names both possibilities. While it holds the fault, it asks the peer for its services every 5 minutes, so the fault also clears when no app is trying.
- **A link is refused by the peer over the mesh, and blocked by the firewall on the host,** which need different fixes. The firewall check therefore uses an address that the mesh process answers by itself, and needs no peer.
- **Asking one named peer what it offers is in this card,** for the console's endpoint dialog and for that fault. Searching the whole mesh by name, tag or protocol is the discovery card's, which adds to the same query rather than defining a second. R10 agreed, on three conditions, which the specs now carry: the asking node filters the answer, since a peer of an older version ignores narrowing it does not know and answers wider than asked; such a peer counts as having answered, and is not reported as one that could not be asked; and clearing the refused-link fault holds whatever the query comes to carry.
- **An abandoned block begins a new Zstandard frame.** The encoder has already taken in what it tried, and the other end never sees it, so a continued frame would decode wrongly.
- **The export guards against formulas,** since a description is another node's text and partners will open the file in a spreadsheet.

## Left to other cards

- Built-in services, and turning them on and off
- Searching for services across the mesh
- Paths through relays, and moving connections between them

## How containers' traffic reaches the mesh process

The daemon makes a persistent TUN device, `sdl-mesh`, owned by the user the mesh process runs as, and routes the mesh prefix to it. The mesh process attaches to it and runs a TCP stack in user space, with `smoltcp`.

- **An ordinary listening socket cannot do this,** since the kernel completes a handshake before the program hears of it, and the client must not be connected until the far end has answered. The mesh process keeps the client's SYN, and gives it to `smoltcp` only once the far end has accepted.
- **The process most exposed to the network gains no privilege.** Attaching to a persistent device takes none, where transparent sockets or holding packets in a queue would take `CAP_NET_ADMIN`. NAT64 already has a device of this kind, `sdl-nat64`.
- **The phone apps can use the same stack,** since the VPN interfaces of Android and iOS hand over packets as a TUN device does.
- **It also gives an app service the client's mesh address as its source,** by connecting from that address over the same device.

A prototype with `smoltcp` 0.14.0, in a network namespace and with an empty capability bounding set, showed all four parts: a handshake held for 1.5 s and then completed, a refusal reaching the client as "connection refused", a connection from another node's address reaching a listener in the kernel, and 6.8 Gbit/s into the process and 4.2 out of it on one thread, with an MTU of 1500 and 64 KiB buffers. Compression and QUIC come on top of that and have not been measured.

What follows from it:

- **Links are forwarded traffic, not incoming traffic,** as far as a host firewall is concerned. ufw needs a `route` rule. The BES image sets ufw's forward policy to accept (checked on `ubuntu-26.04-bes-cloud` 20261210), so nothing is blocked there without the rule. ufw's own default is to drop. ufw takes and lists `ufw route allow in on sdp-+ to fd6d:6573:6800::/64`.
- **Services outside the host are reached with ordinary sockets.** They see the host's own address whatever the family, path MTU works, and no source translation is needed. Only app services go through the device.
- **App services are addressed by their service address,** with service translation extended to what arrives on `sdl-mesh`. The daemon then has nothing to tell the mesh process when pods come and go.
- **`smoltcp` doesn't handle IPv6 fragments,** and a UDP packet over 1,452 bytes crosses the device in fragments, so the mesh process puts them together and splits them itself. UDP doesn't need `smoltcp`'s sockets.
- **Podman masquerades what leaves a pod network.** Links are exempted as the proxy's traffic is, by translating the source to itself first, so `sdl-mesh` needs no address.
- **A route that is missing must not leak.** Without the device, a translated packet would follow the default route, so the isolation table drops packets for the mesh prefix that leave by any other interface.

## Other decisions from planning

- **Access, queries and the wire format are grove's,** since phone apps will offer and use services too. The device, targets, the log and the control interface are the mesh process's.
- **A peer may have 4,096 connections open at once,** as QUIC's limit on streams. The default of 100 would stop a busy app, and a DNS service costs one UDP connection per query for 2 minutes. Each stream may have 1 MiB waiting and each mesh connection 256 MiB, which is what a peer whose target has stalled can make a host hold.
- **A mesh connection that carries services isn't surplus.** Grove closes the older of two connections between the same hosts after 30 seconds, which would cut every app connection on it. It has to wait until nothing is on it, with new connections going to the newer one.
- **A request that a mesh connection drops before it is answered** is made again on the next one, within the client's 20 seconds.
- **The control interface goes to revision 2.** A mesh process of revision 1 ignores exposed services in what it is told, so the daemon would report a service as exposed that isn't. The daemon replaces such a process by itself. No release has had revision 1.
- **`connections.db` has migrations of its own,** in the form of the other two databases', with `just connections-migration`.
- **The daemon is told by its reconciler when a target changes,** since app definitions, exports and endpoints all change without an operator touching the exposed service.
- **Dependencies:** `smoltcp` (0BSD) and `zstd` (BSD-3-Clause, wraps the reference C library, which builds for grove's phone and Windows targets as `aws-lc-rs` does). `smoltcp` is used directly, with one socket set per connection, so that a packet is only ever looked up by its ends.

## Documents to change with the build

- [x] `docs/threat-model.md`: services in the mesh sections, which now say they are not covered
- [x] `docs/deploying.md`: the new firewall rule, exposing and linking a service, and repointing links and access when a server is replaced
- [x] The guide to linking Tamanu says to pick its plain HTTP port, since HTTPS cannot be compressed
- [x] `docs/deploying.md` and `docs/runtime-overview.md`: `seedling-logs` holds the connection log, how long the host keeps it, and how to read older entries from the backup
- [x] `docs/networking.md`: links, delivery to exposed services, and the filter on mesh addresses

## Checklist

Each section leaves clippy, fmt, the tests it touches and both spec checks passing, and is committed as it goes. Grove comes first, as its simulated network tests most of the behaviour without a host. The data plane only needs the daemon, so it can go beside the mesh process.

### Before starting

- [ ] Run **Update** on the card for R10's later changes, then read `docs/failure-modes.md` and get clippy, fmt and the spec checks clean
- [x] Draft `.workhorse/test-cases/f12/overview.md` for what tests cover, and add manual test cases to the card for what needs two hosts, a partner's firewall or a real Tamanu

### Grove: the wire format

- [x] `crates/grove/src/service.rs`: requests, answers, result codes, service datagrams, large UDP packets and queries, encoded and decoded with `cbor.rs` under MWIR's limits. An unknown result reads as 3, a name that breaks the rules as null, and extra array items are ignored
- [x] The rules for an exposed service (name, port, protocol, at most 16 tags, access, compression) as one type there, for a node's own services and for what a peer offers
- [x] `crates/grove/src/service/compression.rs`: blocks of at most 65,536 bytes with `zstd`, a 1 MiB window and no dictionary, flushed at every block. A block that doesn't shrink goes as it is and the next compressed one begins a new frame. Back off after several in a row, and try again later in the connection
- [x] The decoder there: refuse a larger window, a dictionary, an unknown kind or a bad length, and decompress only as fast as the reader takes it
- [x] Known-answer tests for each format, and property tests that any mix of blocks comes back as it was sent
- [x] Add the new decoders to `crates/grove/src/fuzzing.rs` and `fuzz/fuzz_targets/decode.rs`

### Grove: carrying connections

- [x] `transport.rs`: the stream and window limits above, and datagrams on. Check that statements still pass while 200 service streams are stalled
- [x] `node/streams.rs`: kinds 6 to 9, on trusted connections only, with 6, 7 and 9 on streams of both directions beside admission
- [x] `node/services.rs`: `Node::offer` takes the exposed services whole, as `announce` does, and an `Event` hands each allowed request to the program with a way to answer it. Grove answers 1 by itself, alike for no such service and no access, and applies the rule on device nodes
- [x] `Node::connect_service(node, port, protocol)`: opens the stream on the newest connection to that node, tries again on the next where one is lost before the answer, and resets where the caller gives up
- [x] TCP: copy each direction by itself, with finish and reset carried separately, compression as agreed, and bytes counted before compression
- [x] UDP: numbers by stream ID, a datagram where it fits, kind 8 where it doesn't, and closing after 2 quiet minutes. Holding the first packet, and waiting a second between tries after a refusal, are for the mesh process
- [x] Echo requests answered in datagrams, with the checksum over both mesh addresses. Other ICMPv6 types dropped
- [x] Close a peer's connections when it loses access, when the service goes, and when the node stops trusting it. `offer` returns how many each service had
- [x] Queries: answer with what the asking node can use, ask with a time limit, and filter the answer by what was asked however widely the peer answered
- [x] `finding.rs`: `needless` leaves out connections that carry services, and looks again once the last has closed
- [x] Tests in `node/tests/services.rs` on the simulated network: held handshake, each result, half-close, reset both ways, 20 s and 10 s limits, loss of access mid-stream, two hosts that connected at the same moment, a lost mesh connection, and an older peer that ignores narrowing

### The device and packet rules

- [x] `crates/linux/src/mesh_link.rs`: make `sdl-mesh` persistent, owned by the daemon's user, MTU 1500, up, with the route for the mesh prefix. The route goes by `rtnetlink`, as in `tayga.rs`, and the device by the kernel's TUN interface, which `rtnetlink` can't make. Leave a right one alone, so that a daemon restart cuts nothing. Attaching to it goes there too, for the mesh process
- [x] Have the daemon ensure it at start, after the isolation rules are in, and in each reconciliation with the other routes, so that `routes_failed` covers a device or route that cannot be made
- [x] `isolation.rs`, a chain in prerouting and one in output that run after connection tracking and before translation: drop packets to or from the mesh prefix, except those of established connections, from a pod bridge to the link endpoint, and from `sdl-mesh` with a mesh source
- [x] `isolation.rs`, forwarding and input: drop packets for the mesh prefix that leave by anything but `sdl-mesh`; from `sdl-mesh`, accept only replies and connections that service translation rewrote; let none in to the host but replies
- [x] `isolation.rs`: translate the source of links to itself, beside `proxy_source_rules`
- [x] `nft.rs`: `service_dnat_prerouting_stmts` also covers `sdl-mesh`
- [x] Tests in `data_plane/tests.rs` for each rule and its order, and a run in a network namespace where a forged mesh source, a pod dialling a mesh address, and the host dialling one are all dropped
- [x] `mesh_unit.rs`: `LimitNOFILE` for one socket per connection to a service outside the host. Check that the unit's confinement still lets it open `/dev/net/tun`, with no added capability
- [x] `host_addresses.rs` and `mesh_networks.rs`: leave `sdl-mesh` out of the host's addresses and of the networks for beacons

### The mesh process: traffic

- [x] `crates/mesh/src/link.rs`: attach to the device, and keep trying where it isn't there yet, as after a reboot before the daemon has started. Run `smoltcp` on a thread of its own, so that bulk traffic doesn't hold up beacons and statements
- [x] `link/tcp.rs`: hold the SYN of a connection to a link's node and port, ask with `connect_service`, then complete it or reset it. Reset at once for an address or port that is no link
- [x] `link/udp.rs`: packets by client address and port, with IPv6 fragments put together within a bounded amount of memory and time, and split on the way out
- [x] The link endpoint, `fd6d:6573:6800::1` port 7895, which accepts and closes at once
- [x] `crates/mesh/src/targets.rs`: connect to an app service from the client's mesh address over the device, and to a service outside the host with an ordinary socket, round-robin over its addresses. 10 seconds to answer, and refused told from unreachable
- [x] `process.rs`: take `Told`'s new members, hand the services to grove, and keep going by them while the daemon is away. Unknown access or protocol is an error and never an open service
- [x] `process/watching.rs`: conditions for links a peer refuses, the device or stack not working, and the connection log. While a link is refused, ask the peer every 5 minutes
- [x] Tests in `tests/two_processes.rs` in network namespaces, with a real device at each end: TCP, UDP small and large, a refusal, a daemon that restarts mid-connection, and a mesh process that restarts

### The mesh process: connection log

- [x] `crates/mesh/build.rs` and `justfile`: collect a second directory of migrations, `src/connections/migrations`, with a recipe `connections-migration`. `check-migration-order.sh` covers it
- [x] `crates/mesh/src/connections.rs` with its first migration: entries with an ID that is never used again, a log ID so that marks can't cross to another log, indexes for the listing's conditions, and discards that wait to be reported
- [x] Write on a thread of its own: a row as a connection opens, its end and volume when it closes, `lost` for whatever is open at start, and refusals of one node, service and reason counted together within a minute
- [x] While the file can't be read or written: carry on, keep open connections and those that closed meanwhile in memory within a limit, try every 5 minutes, and catch up. A damaged file stays where it is
- [x] Discarding by age (90 days, or 7 where marked) and by size (1 GiB, in MSVC's order), with the file's size going down after it
- [x] Control requests to list with conditions, read the unmarked ended entries by page, and mark them
- [x] Tests with a clock that is given, for each rule on keeping, marking across two logs, a full disk and a damaged file

### The daemon

- [x] `just migration mesh-services`: a table of exposed services with access and tags, `node_id` on `site_service_endpoints`, marks waiting for the mesh process, triggers that refuse deleting a site service that is a target, and `change_seq` triggers for the configuration backup
- [x] `crates/protocol/src/mesh.rs`: the types for the methods below. `events/mesh.rs`: `MeshServiceExposed`, `MeshServiceChanged`, `MeshServiceUnexposed`
- [x] `crates/core/src/runtime/mesh/services.rs`: store the services, check them (names, reserved names, ports, whole node IDs), and tell whether a target is missing, which an unreadable definition doesn't decide
- [x] Work out where each goes: an app service's service address, or a site service's A records and literals and, with IPv6 egress, its AAAA ones, from the existing resolver
- [x] `mesh/control.rs`: `Told` gains the services and links, `Conditions` the new conditions, `REVISION` goes to 2. While the services can't be read, `tell` sends nothing and `mesh_services_unreadable` is held
- [x] `oi/handler/mesh.rs`: list, expose, change, unexpose and offered, and the connection list. A change is answered once the mesh process goes by it. `Mesh::set` only logs a failure to tell it, so these need their own path, which answers with an error that says the change is stored and not yet in force
- [x] `oi/handler/services.rs`: a mesh name as `remote_host` looks its node up, is recorded with the whole node ID, and is refused as the services interface spec lists. `delete_unmapped` also refuses for an exposed service, in the same transaction
- [x] `site_services/resolve.rs`: a new host kind for mesh names, routed to the recorded node's mesh address and never looked up in DNS, and unroutable where the node isn't trusted
- [x] `mesh/faults.rs` and `reconcile/faults.rs`: the four new kinds, filed and cleared as FLT has them, and `logs_culled` from the reported discards
- [x] Have the reconciler tell the mesh process when a target's address or a link changes
- [x] `system/endpoint_checks.rs`: a fourth endpoint, used by pods that mount a service with a link while the mesh process can be reached. Whether it is listening is asked of the mesh process, since the host's own packets to the mesh prefix are dropped
- [x] `backups/config.rs`: exposed services with their access, and `node_id` on endpoints
- [x] `backups/logs.rs`, `staging.rs`, `run.rs`: write `connections/<date>.jsonl` by page, leave it out where the log can't be read, save the marks before the run is recorded as successful, and hand them over when the mesh process can take them. Sweep what an interrupted run left

### The command line

- [x] `crates/ctl/src/mesh.rs`: `mesh services list|expose|change|unexpose|offered` and `mesh connections list|export`, with the options and `--yes` rules of the client spec
- [x] The CSV export pages through everything, quotes by RFC 4180 and guards descriptions against formulas. Its fixture is shared with the console's
- [x] Links in `services` listings show the node's description and mesh name
- [x] Tests in `crates/ctl/src/mesh/tests.rs`

### The console

- [x] `lib/types.ts`, `lib/events.ts`, `lib/navigation.ts`: the new types, the three events with a kind on the Events page, and `/mesh/connections`
- [x] The exposed services panel on `routes/Mesh.tsx`, from its mockup, with confirmation before access is taken away
- [x] `components/mesh/ExposeDialog.tsx`, from its mockup, for exposing and changing
- [x] `routes/MeshConnections.tsx`, from its mockup: search, paging, export and the state where the log can't be read. It opens while the rest of the Mesh page can't
- [x] The endpoint dialog in `routes/Services.tsx`, from its mockup: choose a node and one of its services, or give the port where it doesn't answer. Show links by description and mesh name
- [x] Unit tests beside each, and `e2e/tests/mesh.spec.ts` for exposing, linking and searching

### Package and documents

- [x] `etc/ci/build-deb.sh`: the two `route` rules. `add_firewall_rule`, its removal and the pattern that reads ufw's list all assume `ufw allow`, so each rule carries its own form
- [x] `etc/ci/check-deb-firewall.sh`: install, upgrade, an operator's `route deny` left alone, and removal
- [x] `docs/deploying.md` also says that a host whose firewall drops forwarded traffic needs both rules
- [x] `docs/skill/debugging-runtime.md`: where to look when a link doesn't work, from the fault to the device to the log
- [x] Run `crates/licences-gen` for the new dependencies, and check that CI still builds grove for Android, iOS and Windows
- [x] The documents listed under [Documents to change with the build](#documents-to-change-with-the-build)

### On real hosts

- [x] Two VMs of the pinned BES image with the built package: expose Postgres and an HTTP app on one, link both from the other, and check the source address, refusal, throughput, compression and a UDP service
- [x] With ufw's forward policy set to drop, check that the rules let both directions through, and that denying one files `runtime_endpoint_unreachable` for `mesh`
- [x] Restart and upgrade the daemon during a transfer, and check that it goes on
- [x] Reboot both, and check that links work again without anyone doing anything

These ran on two VMs of the pinned image, with a debug build and the demo apps, and an echo and a bulk source in place of Postgres. 109 MB of JSON crossed the mesh as 10 MB, and 100 MB of random bytes as 105 MB. A site service with several ports on one server had its route refused by the kernel, which is fixed. Throughput on a release build, a partner's firewall and a real Tamanu are manual test cases on the card.
