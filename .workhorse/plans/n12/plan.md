# How a host picks the addresses it dials for a peer

Notes kept while the specs were drafted. The build order is the card's: take the
judging of open connections out first, then the limits, then the console.

## What the Mesh page's mark says

Félix decided on 31 December 2026 that the mark, and everything else an operator
reads, names the network. This takes the place of R10's earlier wording, "a
network the mesh doesn't use by itself", which covered every case and told the
operator nothing. R10's mockups still have it.

There are only two such networks, so there is no third wording:

| network | mark | heading in the dialog |
| --- | --- | --- |
| Tailscale | not tried over Tailscale | Not tried, as they go over Tailscale |
| the server's own containers | address clashes with this server's containers | Not tried, as they lead to this server's own containers |

The dialog has no Add beside an address of the second kind, since giving it would
reach a container and never the peer.

The runtime tells the mesh process the container networks and the tailnet
addresses apart, and each entry of `addresses_left_out` has the `network` it leads
over.

## What the guides add

The guides change with the code, and carry the two things the spec leaves out as
too particular for it:

- the tailnet is the usual case behind the mark;
- an address that leads into the host's own container networks will not reach
  the peer, so choosing one of those achieves nothing.

They also lose what they say of the `mesh_connection_excluded` fault, and of
giving the address on both servers. One is enough, since the other host accepts
the connection.

## Citations to settle with the code

Eighteen `spec: MPRC#excluded-connection` citations in Grove and the mesh crate,
tests included, name the heading that part 1 removes. They mark the judging
itself, so they go with it rather than being re-pointed. `check-spec-citations`
fails until then.

## How the harder parts are to be done

**Learning an address without the judging.** `learn_from` in `node/finding.rs`
would ask `leads_by` for the connection's remote address as each report arrives,
and take the report in only on `Clear`. On `Excluded` or `Untold` it would drop
what that connection had said before, since the peer no longer sees the host
there. Nothing asks again until the peer sends another report, so a host whose
excluded interfaces change goes on with what it had.

**Connecting again after a refused counter.** `reconnect` in `node/dial.rs` tries
the one address the last connection ran to. Today the memory of where a given
name has led makes that address count as given. Without it, a peer given only by
a name that leads over the tailnet would be left out there, and wait for the
ordinary search. `reconnect` would try the names given for the node beside the
address, so that they are looked up afresh and count as given. Redeeming a ticket
from a node that was given a name has the same need, so both go through `leads_to`.

**Keeping to the same 16.** The choice belongs in `announceable_own`, after the
excluded addresses are taken out, so that those use up none of the 16. Where more
than 16 are left, it would keep those in the node's last announcement first and
fill up in the order the kernel lists them. The book keeps that announcement, so
the choice also survives a restart.

**Which addresses left out can be offered.** The node list has to leave off any
that `/mesh/nodes/addresses` would refuse. It would put each through the check
that method uses, so that the two cannot come apart.

**What the dialog sends.** It would hold its own copy of the given list from when
it opened, change only that, and send the whole of it with whatever is still
typed in the field when the operator saves. After a refusal everything stays as
it was entered.

## Checklist

### Before starting

- [x] Run `cargo clippy`, `cargo fmt --check` and both spec scripts. The only
  failure to expect is `check-spec-citations`, on the citations above

### 1. The rule is only about dialling

Grove:

- [x] `node/finding.rs`: have `learn_from` ask for the route of each report as
  above, and have `learn` stop filtering by `way_now`
- [x] `node/dial.rs`: have `reconnect` try the given names as well, and have
  `race` use `look_up` for every name
- [x] `node/finding.rs`: use `directly_connected` in place of
  `connected_as_wanted`, in `look` and in `unanswered`, and take `is_excluded`
  out of the order in `first_with` and `needless`
- [x] `node/excluding.rs`: take out `Destination`, `LookedUp`, `Way`, `Found`,
  `excluded_connections`, `way_now`, `is_all_told`, `is_excluded`,
  `connected_as_wanted`, `is_name_given`, `names_given`, `look_up_given`,
  `follow_routes`, `tell_ways`, `way_of`, `way_to` and the three constants.
  `exclude` and the announcing functions stay, `is_given` goes by addresses
  alone, and `leads_to` takes the place of `lead_to`
- [x] `node.rs` and `node/connection.rs`: take out `ways`, `looked_up`,
  `rerouted` and the task that ran `follow_routes`. `given_anew` and `left_out`
  stay, since the search uses both
- [x] `node/view.rs`: take out `Peer::excluded_at`

Mesh process, protocol, runtime and CLI:

- [x] `crates/mesh/src/process/watching.rs` and
  `crates/core/src/runtime/mesh/control.rs`: take out the `excluded` condition
  and `ExcludedConnection`. `REVISION` stays at 3, since each end ignores members
  it doesn't know
- [x] `crates/core/src/runtime/mesh/faults.rs`: take out `CONNECTION_EXCLUDED`
  and its sync
- [x] `crates/protocol/src/mesh.rs`, `crates/mesh/src/process/answers.rs` and
  `crates/ctl/src/mesh/show.rs`: take out `route_excluded` and its line in
  `mesh nodes`
- [x] `crates/core/src/runtime/mesh/stub.rs`: make the clinic an ordinary direct
  peer, with no condition raised for it

Tests:

- [x] `node/tests/excluding.rs`: remove those that test only the judging, which
  are the two on a connection coming to be excluded or not, the one that gives
  way, and those from `a_name_whose_answers_rotate_…` to the end of the file.
  Take the `excluded_at` assertions out of the rest
- [x] There, add: a connection over the tailnet stays open and in use with no
  further dial once the tailnet is excluded, whichever end opened it; it keeps a
  peer from counting as blocked, in place of
  `an_excluded_connection_does_not_hide_a_blocked_port`; and a peer given by a
  name that leads over the tailnet is reached again after a refused counter
- [x] There, change `nothing_is_learned_over_an_excluded_interface` so that a
  later report over a clear route is learned, and add a case for a route that
  cannot be told
- [x] Remove `a_relayed_connection_is_judged_by_the_hop_it_leaves_on` in
  `node/tests/relaying.rs` and `an_excluded_connection_carries_only_…` in
  `node/tests/services.rs`
- [x] `crates/mesh/tests/two_processes.rs`: once the tailnet is excluded, the
  connection stays `direct`, no address there is announced, and this host's own
  tailnet address is still refused for the peer
- [x] Change the tests for the fault and the mark in
  `crates/core/src/runtime/mesh/tests.rs`, `crates/ctl/src/mesh/tests.rs` and
  `crates/protocol/src/mesh.rs`
- [x] See `check-spec-citations` pass

### 2. The limits

- [x] `crates/grove/src/address.rs`: add `MAX_OWN` at 16 and `MAX_LED_TO` at 8
  beside `MAX_LEARNED` and `MAX_NAMES`
- [x] `node/excluding.rs`: have `announceable_own` keep to the same 16 as above.
  Tickets take their addresses from it too
- [x] `statement.rs`: cut field 5 to its first 16 on reading, as field 9 is cut
- [x] `node/lookup.rs`: have `look_up` keep the first 8 distinct addresses, after
  leaving out those the node could not itself announce
- [x] Tests: 17 addresses in a statement are read as the first 16; a node with 20
  announces 16, and the same ones after the kernel lists them in another order,
  after a restart, and with one gone, which one of the others replaces; excluded
  addresses use up none of the 16; a name with 12 answers is dialled at 8,
  whether given or announced, and answers it could not announce are not counted

### 3. The addresses left out, in the node list and the CLI

- [x] `node/view.rs`: make `Peer::left_out` the addresses, empty for a device and
  for a host with a direct connection
- [x] `crates/mesh/src/forms.rs` and `process/answers.rs`: name the text as it was
  entered in every refusal of an address or name, the one for this host's own
  excluded address included
- [x] `crates/protocol/src/mesh.rs` and `process/answers.rs`: make
  `addresses_left_out` a list of objects, each an `address` in the form
  `addresses` has and its `network`, less those that check would refuse
- [x] `crates/core/src/runtime/mesh/stub.rs`: give Warehouse two addresses left
  out, and take off whichever have since been given
- [x] `crates/ctl/src/mesh/show.rs`: list the addresses under the network they
  lead over, and show the command with those already given kept in it
- [x] Tests: in Grove, the list for a host left out, for one reached through
  relays and for one connected directly; in the mesh process, a link-local
  address left off and each refusal naming its text; in the CLI, the addresses
  and the command

### 4. The console

Built to R10's mockups Mesh tailnet marks and Mesh peer addresses. The table of
nodes not heard from in 30 days has no Addresses button drawn, and takes the one
the host table has, since the spec has the control there too.

- [x] `lib/types.ts`: add `addresses_left_out` to `MeshNode`
- [x] Move the address field of `InviteDialog.tsx`, with its `Legend`, its
  fieldset style and the splitting of what is typed, into
  `components/mesh/addresses.tsx`, and use it from there in the New ticket dialog
- [x] `components/mesh/AddressesDialog.tsx`: on `ActionDialog` with `write`, the
  given list with a control to take each away, the field, and the list left out
  with an Add button for each, which moves it to the given list. A refusal shows
  in the dialog
- [x] `components/mesh/NodeTables.tsx`: the Addresses… button beside Remove on
  every host node, dormant ones included, and none on a device
- [x] There, the mark with its Add address… button under the route, and under
  when a dormant node was last heard from. Both open the dialog
- [x] `routes/Mesh.tsx`: hold the node whose dialog is open, and refresh once it
  is saved
- [x] `routes/Mesh.test.tsx`: the whole list is sent when one is added, taken away
  or chosen from those left out; a name and an address with a port are both
  taken; a refusal shows its reason and keeps what was entered; a dormant host
  has the button and a device has none; nothing can be saved in `read`; a node
  with nothing left out has no mark
- [x] `e2e/tests/mesh.spec.ts`: against the stub, open Warehouse's mark, choose
  an address left out, save, and see the mark go once none is left
- [x] Look at both screens beside the mockups, on a narrow window as well

### 5. Guides and last checks

- [x] `docs/deploying.md`, under Tailscale: take out the fault and doing the same
  on the peer, and add the console's control and the two points above
- [x] `docs/networking.md`, under Interfaces the mesh does not use: say that an
  open connection is used whichever way it leads, and give the two limits where
  it says how a peer is tried
- [x] `docs/skill/debugging-runtime.md`: take out the fault's row, and have the
  row for an unreachable peer with no fault name the addresses `mesh nodes` lists
- [x] Search the repository for `excluded connection`, `route_excluded` and
  `mesh_connection_excluded`, and see that nothing is left
- [x] `cargo clippy`, `cargo fmt`, both spec scripts, the console's type
  check, and the tests of what changed in Grove, the mesh crate, core, the
  protocol, the CLI and the console
