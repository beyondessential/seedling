# The host's tailnet left out of the mesh

The runtime tells the mesh process which interfaces the mesh doesn't use: those made for containers, and the one holding the host's tailnet addresses. The mesh process then announces, learns, beacons and dials nothing by them, except to an address an operator gave. The behaviour is in Mesh process control (MPRC), Mesh connections (MCON), Mesh wire formats, the mesh operator interface (MSHM) and the Linux platform (LINUX).

## Order with the other cards

- **F12 is on this branch**, so every step can start. It gave the runtime a rule that this card's reading of the tailnet has to live with: `survey` in `runtime/mesh.rs` tells the mesh process nothing while part of what it tells can't be read. Tailscale not answering isn't such a failure, since the stored addresses stand in. Failing to read the stored addresses is.
- **G12 brings several paths to one connection, and relays.** Until then a connection has one path, so this card can't move one off an excluded interface without closing it. It opens a second connection by a proper route and lets the older one go (step 4). Putting an unasked excluded path last in Path choice, and moving a connection between paths, are G12's, using the check built in step 4.

## Decisions

- **The mesh process is told networks, not interface names.** `Told.own_networks` already says that whichever interface has an address in one of them is the runtime's own. It becomes `excluded_networks`, holding the container networks and each tailnet address as a network of one. The mesh process can't tell which is which. No mesh process has been released, so the member is renamed without raising the revision past F12's.
- **The last tailnet addresses are kept in the daemon's database**, in a table of their own that is no part of the configuration snapshot: a restored host has its own tailnet addresses.
- **Three answers from Tailscale, kept apart.** Addresses replace what is stored. A definite "none" (stopped, or logged out) clears it. A failed request, an answer that can't be read, or a daemon still starting (`NoState`, `Starting`) leaves it alone.
- **The route is asked of the kernel at the moment of trying**, by a route lookup for the exact address. That follows policy routing, which is where Tailscale puts its routes, so it covers a LAN subnet reached through a subnet router. Matching against the routing table ourselves would miss it.
- **An address whose route can't be looked up is tried, with a warning in the log.** Leaving it out could cut a host off from its whole mesh over a failed query. If the address does go by an excluded interface, the check on the open connection finds it. An address with no route at all is tried and fails as it does now.
- **Given addresses are compared by IP address alone**, without the port, since the operator chose the route and a peer behind address translation can answer from another port.
- **Containers' interfaces coming and going don't count as a change of network.** They do so with every pod, so the excluded interfaces are handed to the node apart from the local networks (`Node::exclude`), and only a change to the latter sends beacons and starts the search again.
- **A given name covers every address it has led to since it was given.** The resolver gives nothing both for a name that leads nowhere and for a failed look-up, so a connection whose peer has a given name nobody could look up yet isn't called excluded for its first 5 minutes.
- **An address just given is tried at once**, rather than when the back-off for its peer next runs out.
- **Loopback is not an excluded interface.** It is left out of announcements as it is now, but a route by it is not a tailnet, and the tests run over it.
- **Nothing in the web console.** Its marks are for a card on R10.

## Design

**What `crates/linux` gives.** `mesh_networks` returns the addresses the host can be reached at, as now, and beside them the excluded interfaces: their indexes, and every address they hold. An interface is excluded when it holds an address in the networks told, when it is a port of such a bridge, or when it is the NAT64 translator's or the mesh link device (`sdl-mesh`). Those two stay recognised by their reserved names, as `select` does now, since neither holds an address in the networks told.

**What `crates/grove` is given.** Grove is also for devices, so it has no knowledge of netlink. `Config` gains a `Routes` trait beside `Resolver`, answering which interface the host would send to an address by, and the excluded interfaces, which `Node::exclude` replaces. `crates/mesh` supplies the Linux one, and tests supply a table.

**Where a place came from.** `places_of` puts reached, announced, learned and given places in one list today. Each gets a mark saying whether an operator gave it. Where one place is there twice, given wins. An address looked up from a name takes the name's mark. `race` then checks each address that isn't given, just before it tries it. Every dial goes through `race`, so the search, a connection made on demand, an answer to a beacon and a ticket all get the rule in one place.

**Excluded connections.** A connection with a host is excluded when its remote address goes by an excluded interface, and that address is neither given nor found from a given name. It is worked out when the connection opens, when the excluded interfaces or the host's networks change, and when the given addresses change, then held on the connection. A name given for the peer is looked up at that point. If the look-up fails, the last answer stands, and a connection not yet judged is not called excluded until the look-up has worked.

**Searching while connected.** A host whose only connections with a peer are excluded goes on seeking it, with the same back-off as for one it can't reach. When a proper connection opens, `needless` closes the excluded one after `BOTH_FOR`, once no app's connection is on it. New app connections go to the proper one meanwhile, so `needless` and `connection_to` in `node/services.rs`, which picks the connection for an app's traffic, both put excluded ones last.

**The blocked port.** `mesh_port_blocked` is raised for hosts that don't answer on the mesh port. An excluded connection hides exactly that, so `unanswered` counts a host connected only by excluded connections. An address left out stops counting as silent, since it was not tried.

## Steps

Each section leaves the workspace building and its tests passing.

### 1. The excluded interfaces and the route, in `crates/linux`

- [x] `mesh_networks.rs`: `select` and `read` return the held addresses and an `Excluded` with interface indexes and all their addresses, deprecated and temporary ones included
- [x] Count as excluded the ports of an excluded bridge, the translator's link and the mesh link device, and leave loopback out of it
- [x] Add the route lookup through rtnetlink's `route().get(…)` with the exact destination: an interface index, no route, or an error, as three separate answers. A link-local address goes by the interface in its scope
- [x] Change `interfaces_made_for_containers_are_left_out`, which expects `100.64.0.9` to be kept: it is kept while nothing names it, and left out once the told networks hold it. Test a carrier's `100.64.0.0/10` address on an uplink beside a tailnet one
- [x] Test the lookup's reading of route messages, and the real lookup for a loopback address

### 2. The host's tailnet addresses, in the runtime

- [x] `just migration tailnet-addresses`: a table for the addresses last reported, with no backup triggers
- [x] `runtime/tailscale/addresses.rs`: read and replace them. An unreadable row is an error, never an empty list
- [x] `runtime/tailscale.rs`: read `TailscaleIPs` from the status the provider already polls, sort the poll into the three answers above, and store on a definite one. Do this before the discovered ingress is parsed, which gives up when the host has no ID or DNS name
- [x] Test each answer, a failed poll after a good one, and a new provider over the same database

### 3. Leaving excluded interfaces out, in `crates/grove`

- [x] `node.rs`: the `Routes` trait, and the excluded interfaces in `Config`, with `Node::exclude`. Add a table of routes to the tests
- [x] `address.rs`, `node/finding.rs`: mark places as given or not, with given winning, and carry the mark through `lookup.rs`
- [x] `node/dial.rs`: have `race` leave out what goes by an excluded interface, record what it left out for each host, and end the silence of an address left out
- [x] `node/finding.rs`: try again at once when the excluded interfaces change
- [x] Learning: disregard an address report on a connection that runs over an excluded interface, given or not, and never learn an address that an excluded interface holds
- [x] Announcing: drop addresses held by excluded interfaces from announcements and tickets, learned ones already kept included. Announce again when the excluded interfaces change
- [x] `node/admission.rs`: `JoinError::NoAnswer` carries the addresses left out apart from those tried
- [x] Beacons take their interfaces from the held addresses, so check that none is sent or answered on an excluded one
- [x] Test in `node/tests/finding.rs`: an announced address left out, the same address given and tried, a name announced and the same name given, a failed lookup tried, and an interface becoming excluded while running. In `joining.rs`: a ticket whose only address is left out

### 4. Excluded connections, in `crates/grove`

- [x] One check for whether an address of a peer is excluded and unasked, for this card and G12 to call
- [x] Hold the answer for each connection, worked out at the three moments above, and `stir` when it changes. Only with hosts, never devices
- [x] `look`: seek a host connected only by excluded connections
- [x] `needless`, and `connection_to` in `node/services.rs`: excluded ones last
- [x] `unanswered`: count hosts connected only by excluded connections
- [x] `node/view.rs`: whether the connection is excluded and to which address, and whether addresses are left out, the latter only where the host has no direct connection
- [x] Test: excluded on becoming so, cleared when the address or its name is given, still open throughout, replaced when a proper route appears, and not replaced while it carries an app's connection

### 5. The mesh process

- [x] `runtime/mesh/control.rs`: `excluded_networks` in `Told`, and `Conditions.excluded` with the node and the address
- [x] `crates/mesh/src/networks.rs`: `Held` carries the excluded interfaces, and `follow` reports a change in either part
- [x] `process.rs`: rename the watch, supply the Linux routes, and keep waiting at start until the held addresses were read against the list told
- [x] `process/answers.rs`: `route_excluded` and `addresses_left_out` in the node listing. The refusal of a host's own address, and of a ticket with nowhere to go, say that the mesh doesn't use that interface
- [x] `process/refusals.rs`: a join that reached nobody names the addresses left out apart, and says another route is needed
- [x] `process/watching.rs`: `excluded` among the conditions
- [x] Give the `two_processes` test an excluded network, and check that the address isn't announced and the fault's condition is told

### 6. The runtime, protocol and CLI

- [x] `runtime/mesh.rs`: `survey` adds the stored tailnet addresses to the container networks, and `Around.own_networks` is renamed to say they are only the containers'. If the stored addresses can't be read, it tells nothing and fails as it does for the settings, so that the mesh process goes on by what it was last told
- [x] `runtime/mesh/faults.rs`: `mesh_connection_excluded`, a condition keyed on the peer, whose message names the address, then the port to check, then giving the address
- [x] `protocol/src/mesh.rs`: the two members of `Node`, false where a mesh process doesn't send them
- [x] `runtime/mesh/stub.rs`: a node of each kind, for the CLI and for R10's console card
- [x] `ctl/src/mesh/show.rs`: mark both in `mesh nodes`, and print `seedling-ctl mesh addresses <node> <address>` for a node left out
- [x] Test the fault being raised and cleared, `tell` with and without stored addresses, and the listing's output

### 7. Guides and checks

- [x] `docs/deploying.md`, the mesh section: the tailnet isn't used by itself, how to give a peer its tailnet address, that joining needs another route, and what `mesh_connection_excluded` means
- [x] `docs/networking.md`, the mesh process: which interfaces are left out, how the tailnet's is found, and that the kernel's route decides for a peer
- [x] `docs/skill/debugging-runtime.md`: the new fault in the mesh table, and `tailscale status --json` and `ip route get` for checking a left-out address
- [x] Cite the specs at each statement that serves them, and run clippy, fmt and the scripts in `etc/ci`

## Checked by hand

The rigs' guests aren't on a tailnet, so two servers on a real one need a manual test case: an ordinary tailnet address, a LAN address reached through a subnet router, and `tailscaled` stopped and the host restarted.
