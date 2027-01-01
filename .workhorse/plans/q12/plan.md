# Mesh messages as maps, and room for later versions

What grove has to do for the mesh specs as this card leaves them. All of it has to be in R10's first release, because nodes of that release can't be changed afterwards. The specs come first and are drafted: Mesh wire formats (MWIR), with smaller changes to Mesh trust, Mesh services and Mesh management.

Nothing has shipped, so no old form has to be read and no migration has to convert one.

## Where changing the encoding isn't enough

- `MAX_SUMMARY` in `node/streams.rs` is 8,200 bytes, and a summary as a map is 8,203. Left as it is, everything is sent again on each connection, and nothing fails to show it.
- `relay_path` in `node/relaying.rs` encodes the request, the answer and each change of use again from what it decoded. It has to pass on the bytes it received.
- A field with a negative key has to be told apart from a map that can't be decoded, since three of these requests answer it with a result of their own. `Fields::is_limited` finds one.
- `Change::decode` and `Query::decode` are maps already and don't look for negative keys. The query also accepts keys that aren't integers.
- What to keep of statements that can't be read must not depend on when they came. `over_limits` in `book.rs` sorts by that today.

## Checklist

### Messages as maps

- [x] `service.rs`: the request, its answer and each offered service. Result 4 for a negative key, whether or not the service exists. A compression format that wasn't offered resets the stream
- [x] `relaying/wire.rs`: the route, the path request, its answer and the change of use. Result 6 for a negative key. A use that isn't known counts as in use
- [x] `node/relaying.rs`: a relay passes on the bytes it received, in both directions once the path is open, and keeps the number of a use it doesn't know. The start of a path ignores maps that come back
- [x] `node/held.rs`: the summary, read up to 65,536 bytes. A list of buckets or IDs may be longer than two. Hashes are used even where what is asked for isn't known
- [x] Reject negative keys in a change of routes and a service query, and keys that aren't integers in a query
- [x] `node/admission/wire.rs` and `node/admission.rs`: reasons 6 and 7, and an answer with an unknown node type counts as 7
- [x] The web interface and the CLI show the connection log's `not_understood`

### Statements that can't be read

- [x] `statement.rs`: judge each admission by itself, act on every removal, and take a limited statement that lacks required fields as of an unknown kind
- [x] Field 2 of a statement: what it is about, its number, and whether devices need it
- [x] `book.rs`: the limits by order, for unknown kinds, disregarded secrets, spent endings and strangers' membership statements, all with one class of signer. The one for spent endings also applies when a secret is retired. A statement that isn't kept isn't passed on, apart from an ending just acted on
- [x] A statement is at most 1,000,000 bytes, checked on reading. `taking_over` and a revocation sign several where one isn't enough, saved together, with the removal last
- [x] Hold a statement whose key is of an unknown algorithm, with the key as bytes and the number of an announcement as its number. `Signed` is only made by checking a signature today, and the store keeps announcements in a table of their own
- [x] Record a signer's key before reading the statement beside it (`Signers::read`), and pass over keys longer than 4,096 bytes
- [x] An announcement with a negative key counts as the latest and as heard from, if it doesn't already
- [x] Unread nodes: `View` gives them with their type number and who admitted them. Keep their latest announcement, count them before a former secret goes out of use (`outdated`, `nodes_behind`), count them as dormant (`now_dormant`), list them as `unread`, show them before their signer is removed, and let an operator remove one. `reason` is optional where the type isn't known
- [x] Limits on the membership statements of a device member and of an unread node, and on the length of those that a limit counts. `vouched_for` gives only trusted nodes to `over_limits` today, and the class takes in unread ones
- [x] In `held` and `passing_between`, announcements only by trusted and unread nodes, and secret endings only by trusted host signers
- [x] Of two announcements with the same number, keep the one whose ID sorts first. `hold_announcements` keeps the first to come today
- [x] A removal keeps the type number it was given, which today becomes 4 for one that isn't known, and is carried over unless it is a host's
- [x] A removal keeps the fields the host doesn't know, up to 1,024 bytes, when a host takes over or an operator confirms. Several removals of one node with different such fields are each copied, up to 16. `taking_over` compares by node alone today
- [x] `Set::of`: the member set needs at least one admission, and takes in announcements and unknown kinds that say so
- [x] `hear_refusal`: act on the counter alone

### Streams, connections and beacons

- [x] Stream error codes 0, 1 and 2. After code 1 a node opens no more of that kind there. `send_statements` opens another stream after any other refusal, where today it ends for as long as the connection is open
- [x] A UDP connection stays open when something follows the answer on its stream (`UdpTraffic::receive`)
- [x] Unknown items of arrays are passed over, with the exceptions MWIR lists
- [x] The TLS alerts. rustls sends `access_denied` where `present` gives no certificate and for every refusal in `take`. For an acceptor `present` can give the node's first certificate, but an opener then sends an empty one, so it checks in `take` which algorithms the other end accepts. `take` can return an error other than `InvalidCertificate`, for which rustls sends `handshake_failure`. An alert can also end a connection that has already opened, which `End::of` takes for a lost one
- [x] Close code 4, also for a mesh key that isn't of the strongest algorithm, and for an admission given up over something unknown
- [x] Go on in another statement stream before 10,000 signers have appeared on one
- [x] The mark behind `incompatible` clears when the other end's statement stream comes, and not when a connection opens
- [x] `incompatible` and `unread` in the node list, the web interface and the CLI. `/mesh/join` says that the versions don't work together, or that this host has to be upgraded
- [x] The text of `mesh_port_blocked` names a version as a cause
- [x] Beacons of 46 to 1,200 bytes are read, and the answer stays at 46
- [x] A relay no longer looks at the first byte of a packet, and the end of a path still does
- [x] Ports are more than 16 bits in requests and answers. One above 65,535 is answered with 1, left out of what a peer offers and of a search, and refused as an endpoint. The connection log records it: `TurnedAway`, `Subject` and `LoggedConnection` hold 16 bits, and the column needs no migration

### Tests

- [x] Each map with an unknown field, and with each optional field left out
- [x] A negative key in each map of the Unknown fields table
- [x] A path request reaching the far end with a field the relay doesn't know, and an unknown use through a relay and at the end
- [x] Two nodes that hold the same statements send nothing, checked by counting what is sent and not by what arrives
- [x] Four connected nodes, given more statements of an unknown kind than they keep, stop passing them on and keep the same ones, renewed statements included
- [x] A statement near the limit in length still reaches a third node, with its signer's key beside it
- [x] Each cause of a mismatch gives its alert, and another node at the address doesn't
- [x] A signer revoked in a statement that also has a limited admission isn't trusted
- [x] A node handed its own statement with a mesh key of an unknown algorithm raises its counter
- [x] The fuzz targets in `fuzzing.rs` read the new forms

## Left to later versions

- Hop connections and multipath are specified so that nodes with and without them work together. The first release offers neither and needs nothing for them.
- The specs give a hop connection no statement stream. Whether it needs one, and whether one alone counts as a path kept open, is for the backup paths card (PC-34).
- An upgraded node should take up statements that it kept and can now read. The version that reads them can do that. Announcements and secrets that were kept as unknown statements are in the store's `statement` table, and that version has to move them to their own.
