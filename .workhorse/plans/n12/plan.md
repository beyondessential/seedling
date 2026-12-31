# How a host picks the addresses it dials for a peer

Notes kept while the specs were drafted. The build order is the card's: take the
judging of open connections out first, then the limits, then the console.

## What the Mesh page's mark says

R10 settled on 31 December 2026 that the mark names no network: "its addresses
lead over a network the mesh doesn't use by itself", with the button "Add
address…". The dialog's text is "This server tries these for Facility C
whatever route they take", and the heading over the addresses left out is "Left
out, as the mesh doesn't use their network by itself". Both mockups on R10's
branch read this way, with their layout and controls unchanged.

The reason is that the mesh process treats every excluded interface alike, the
containers' included, so the node list has no member saying which one an address
leads by, and an operator reads it from the addresses themselves.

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
