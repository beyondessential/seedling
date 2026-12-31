# Plan: search the mesh for services

A node already asks one named peer what it offers. This card narrows that query on the wire, adds a search that puts it to every host node at once and then to the devices where asked to, and gives operators the search through the Operator Interface, the CLI and the console. The behaviour is in Mesh services (MSVC, Discovery), Mesh wire formats (MWIR, Service queries), Mesh connections (MCON, Open connections), Mesh management (MSHM, Finding services), the client spec and the console spec (UI, Finding services). The app launcher and the diagnostics collector are other cards, which would call Grove's search or the operator method.

## Decisions

- **The search lives in Grove, not in the mesh process,** so that a phone app gets it too. It is one stream of answers whose futures it owns, with nothing spawned for them. Dropping it ends the search.
- **What a query asks for is held as it came.** A name that breaks the name rules, or a protocol number nobody knows, is well formed on the wire and matches nothing, so it gets an empty answer. Only an entry of the wrong type resets the stream.
- **The asking node filters again** with the same matching function that the answering node uses, so there is one definition of a match.
- **"Could not be asked" is a value of its own** in what the search yields, never an empty list, so that no caller can take silence for absence.
- **The control interface's revision stays at 3.** A mesh process that does not know the new method refuses it, which harms nothing else.
- **The console searches once and narrows what it holds.** It asks again on Refresh and when devices are included or left out. Sending a search for every change to a filter would wake phones each time. The CLI and other clients narrow on the wire.

### Found while planning

- **A host never dials a device that it has a use for,** unless their last connection was closed for being out of use. `connection_to` takes any other node to be sought already, but `find_hosts` looks only for host nodes. After one failed attempt `note_unreached` puts every device in that state. MCON allows a host to open a connection to a device that it has a use for, so this is a defect that a search with devices would hit at once. The fix is in this card, and links to a device's service gain from it.
- **One peer could make every search fail.** An answer on the wire can be 1 MiB, which grows many times over once each service carries its node's summary, and the control socket and the Operator Interface both stop at 4 MiB. The mesh process therefore fills the result from the nodes that offer the least, and names in `not_asked` any whose services no longer fit. MSHM needs a sentence for this, which is the first step below.

## Spec

- [x] In `.workhorse/specs/interface/mesh.md`, Finding services, say that a node whose services are too many for the answer to hold is named in `not_asked`, and that the nodes offering the fewest are included first

## Narrowing the query (`crates/grove`)

- [x] In `src/service.rs`, add a public `Wanted` (name, tags, protocol, empty by default) with one matching function that serves both `Exposed` and `Offered`
- [x] Have `encode_query` write `Wanted` as the map of MWIR (1 name, 2 tags, 3 protocol number), leaving out what isn't given, so that an empty one is still `a0`
- [x] Replace `is_query` with `decode_query`, which ignores keys it doesn't know and gives nothing for a query that isn't deterministic or has a known entry of another type
- [x] In `src/node/services.rs`, have `answer_query` leave out what doesn't match, after the access check
- [x] Have `query` take a `Wanted`, and filter what comes back before returning it. `services_of` passes an empty one, so its callers don't change
- [x] In `src/fuzzing.rs`, put `decode_query` in place of `is_query`, and check that what it reads is the same once written and read again
- [x] Test in `src/service.rs` the exact bytes of a query with each entry and with all of them, an unknown key, each known key with a wrong type, and a name and a protocol number that match nothing
- [x] Test in `src/node/tests/services.rs` that a peer narrows its answer, that it never reveals a matching service the asker can't use, and that a peer which ignores the narrowing is filtered by the asker

## Connections (`crates/grove`)

- [x] Hold a `Carrying` for as long as a query is unanswered, in `query` for the asker and in `answer_query` for the peer, which has to take `&Arc<Self>` for it
- [x] Test that a connection is in use at both ends until the query on it is answered. That one in use stays open beside a better one is tested already
- [x] In `connection_to`, count a node as sought only where it is a host node, so that a device is dialled whatever its last contact was, and again after `REDIAL` where that fails
- [x] Test that a host opens a connection to a device it has never been the opener with, and to one that failed to answer the first time

## The search (`crates/grove`)

- [x] Give `connection_to` a way to be told not to wait for a host node that has no path and is already sought, which `connect_service` and `services_of` don't use
- [x] Add `src/node/searching.rs` with `Node::search(wanted, devices)`, whose `next()` yields a node with either its services or that it could not be asked, and ends with nothing
- [x] Ask every host node of `book.other_hosts()` at the same time through `FuturesUnordered`, each with 10 seconds from when the hosts began to be asked, dialling included
- [x] Once every host node has been yielded, and only where devices are included and this node is a host, take the trusted device nodes, yield each dormant one as not asked without trying it, and ask the rest at the same time with 10 seconds of their own
- [x] Say in the search whether it includes devices, which is never so for a device's own
- [x] Test each of these with paused time in `src/node/tests/searching.rs`:
  - [x] answers come as they arrive, a slow host not holding up a quick one
  - [x] a host with no path is yielded at once, and one that is connected but silent after 10 seconds
  - [x] a host whose connection was closed for being out of use is dialled
  - [x] no device is asked before the last host is done, nor at all when not included
  - [x] a dormant device sees no packet
  - [x] nothing more is asked once the search is dropped
  - [x] a device's search asks its hosts and no device
  - [x] a host's other identities are not asked, and a peer whose answer is too long counts as not asked

## The operator method

- [x] In `crates/protocol/src/mesh/services.rs`, add `FindParams`, `FoundService` (a node summary and what `OfferedService` has) and `FindResult`
- [x] In `crates/core/src/reserved.rs`, take the test for a reserved exposed-service name out of `check_exposed_service_name` into a function that both it and the mesh process use
- [x] In `crates/mesh/src/process/answers.rs`, answer `/mesh/services/find`:
  - [x] refuse with `requirements_invalid` a name or tag that breaks the name rules, and more than `MAX_TAGS` tags
  - [x] run the search to its end, leaving out services with reserved names
  - [x] keep the result within a budget safely under `REQUEST_LIMIT`, taking the nodes that offer the fewest services first and naming the others in `not_asked`
  - [x] order `services` by node ID, then name, then port and protocol, and `not_asked` by node ID
- [x] Share the conversion of a service with `offered()`, rather than writing it twice
- [x] Test in `crates/mesh/src/process/tests/services.rs` a find with each filter, reserved names left out, each refusal, a node that is away named in `not_asked` with the request still succeeding, and a node with far too many services not costing the others theirs
- [x] Add the method to those passed on in `crates/core/src/oi/handler/mesh.rs`, and to the list in its `tests.rs`
- [x] Answer it in `crates/core/src/runtime/mesh/stub.rs` from `offers`, with nodes that have no route and dormant devices in `not_asked`, so that the console's end-to-end tests have something to find

## The CLI (`crates/ctl`)

- [x] In `src/mesh/services.rs`, add `mesh services find` with `--name`, a repeatable `--tag`, `--protocol` and `--devices`
- [x] Print what was found by node, in the node's own words and escaped with `one_line`, then every node that could not be asked with dormant ones marked, then that devices were not asked where `--devices` isn't given
- [x] Where nothing is found and some nodes could not be asked, say that none of the nodes that answered offers one
- [x] Test the output in `src/mesh/services/tests.rs` for something found, nothing found with everyone asked, nothing found with some not asked, and control characters in a description or tag

## The console (`crates/web/frontend`)

- [x] Add the types of the result to `src/lib/types.ts`
- [x] Add `src/routes/FindServices.tsx` to the two mockups, on the layout of `MeshConnections.tsx` and with `components/mesh/nodes.tsx` for names, asking through `useOiQuery` with only `devices` as its parameter
- [x] Narrow by name, tags and protocol in the page, matching whole names as the search does and offering the names and tags that were found
- [x] Show the nodes that could not be asked above the table whatever the filters are, by name when there are few, and as a count that opens to a list with mesh names when there are many
- [x] Give the empty table two wordings, the one that says no node has such a service only where every node was asked
- [x] Show that a search is running, since one with devices can take 20 seconds, and keep the last results on screen meanwhile
- [x] Add the route `mesh/services` to `src/App.tsx`, and a link beside `ConnectionLogButton` that is left out while the host is alone in its mesh
- [x] Test in `src/routes/FindServices.test.tsx` the filters, devices being asked for only once ticked, both empty wordings, the alert with a few and with many nodes, and dormant ones marked. Test the link in the Mesh page's tests
- [x] In `e2e/tests/mesh.spec.ts`, go from the Mesh page to the view and find a service
- [x] Compare the page with the mockups at 1360 and 500 pixels wide

## Documentation

- [x] In `docs/deploying.md`, "Using a service on another server", give the Find services page and `mesh services find` for when the operator doesn't know which server has a service
- [x] In `docs/skill/debugging-runtime.md`, add the command to the table, and say in "A link that does not work" that a node listed as not asked has not said that it lacks the service
- [x] In `docs/threat-model.md`, by the entry on refusals, say that a search tells every node it asks what is being looked for, that a node can claim any name or tag so finding one proves nothing of who runs it, and that a peer's oversized or false answer costs only its own entries

## Checks

- [x] Read `docs/failure-modes.md`, and run clippy, `cargo fmt --check` and the two spec checks before the first change
- [x] Put a `// spec:` citation at each statement that implements a requirement
- [x] Run the tests of `grove`, `seedling-mesh`, `seedling-ctl` and the mesh handler in `seedling-core` that touch this, one crate at a time, and the console's tests for the changed files with `tsc -b`. CI runs the rest
- [x] Finish with clippy, `cargo fmt`, `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh`
