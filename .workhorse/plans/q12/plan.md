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

- [ ] `service.rs`: the request, its answer and each offered service. Result 4 for a negative key, whether or not the service exists. A compression format that wasn't offered resets the stream
- [ ] `relaying/wire.rs`: the route, the path request, its answer and the change of use. Result 6 for a negative key. A use that isn't known counts as in use
- [ ] `node/relaying.rs`: a relay passes on the bytes it received, in both directions once the path is open, and keeps the number of a use it doesn't know. The start of a path ignores maps that come back
- [ ] `node/held.rs`: the summary, read up to 65,536 bytes. A list of buckets or IDs may be longer than two. Hashes are used even where what is asked for isn't known
- [ ] Reject negative keys in a change of routes and a service query, and keys that aren't integers in a query
- [ ] `node/admission/wire.rs` and `node/admission.rs`: reasons 6 and 7, and an answer with an unknown node type counts as 7
- [ ] The web interface and the CLI show the connection log's `not_understood`

### Statements that can't be read

- [ ] `statement.rs`: judge each admission by itself, act on every removal, and take a limited statement that lacks required fields as of an unknown kind
- [ ] Field 2 of a statement: what it is about, its number, and whether devices need it
- [ ] `book.rs`: the limits by signer and by order, for unknown kinds, disregarded secrets, spent endings and strangers' membership statements. A statement that isn't kept isn't passed on
- [ ] Hold a statement whose key is of an unknown algorithm, with the key as bytes. Record a signer's key before reading the statement beside it (`Signers::read`)
- [ ] Keep and pass on what is signed by a node whose admission can't be read, and let an operator remove such a node
- [ ] Taking over copies the fields of an admission that the host doesn't know
- [ ] `Set::of`: the member set needs at least one admission, and takes in announcements and unknown kinds that say so
- [ ] `hear_refusal`: act on the counter alone

### Streams, connections and beacons

- [ ] Stream error codes 0, 1 and 2, with 0 alone to a node that isn't trusted
- [ ] Unknown items of arrays are passed over, with the exceptions MWIR lists
- [ ] Close code 4 and the three TLS alerts, shown as `incompatible` in the node list, the web interface and the CLI. A ticket with a higher number says that the host has to be upgraded
- [ ] Beacons of 46 to 1,200 bytes are read, and the answer stays at 46
- [ ] A relay no longer looks at the first byte of a packet, and the end of a path still does
- [ ] Ports are more than 16 bits in requests and answers. One above 65,535 is answered with 1, left out of what a peer offers, and refused as an endpoint

### Tests

- [ ] Each map with an unknown field, and with each optional field left out
- [ ] A negative key in each map of the Unknown fields table
- [ ] A path request reaching the far end with a field the relay doesn't know, and an unknown use through a relay and at the end
- [ ] Two nodes that hold the same statements send nothing, checked by counting what is sent and not by what arrives
- [ ] Four connected nodes, given more statements of an unknown kind than they keep, stop passing them on and keep the same ones, renewed statements included
- [ ] A signer revoked in a statement that also has a limited admission isn't trusted
- [ ] A node handed its own statement with a mesh key of an unknown algorithm raises its counter
- [ ] The fuzz targets in `fuzzing.rs` read the new forms

## Left to later versions

- Hop connections and multipath are specified so that nodes with and without them work together. The first release offers neither and needs nothing for them.
- An upgraded node should take up statements that it kept and can now read. The version that reads them can do that.
