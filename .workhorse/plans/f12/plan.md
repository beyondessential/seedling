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

## To settle when planning the build

- [ ] How the mesh process takes containers' connections. A TCP connection must not complete before the far end answers, which an ordinary listening socket cannot do. The answer decides whether ufw sees the traffic as incoming or as forwarded, and so the form of the package's rule
- [ ] Whether the BES image's ufw blocks forwarded traffic, tested in the VM rig
- [ ] How many connections a peer may have open at once

## Documents to change with the build

- [ ] `docs/threat-model.md`: services in the mesh sections, which now say they are not covered
- [ ] `docs/deploying.md`: the new firewall rule, exposing and linking a service, and repointing links and access when a server is replaced
- [ ] The guide to linking Tamanu says to pick its plain HTTP port, since HTTPS cannot be compressed
- [ ] `docs/deploying.md` and `docs/runtime-overview.md`: `seedling-logs` holds the connection log, how long the host keeps it, and how to read older entries from the backup
- [ ] `docs/networking.md`: links, delivery to exposed services, and the filter on mesh addresses
