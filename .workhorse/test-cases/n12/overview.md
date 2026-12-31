# Test cases: the addresses a host dials for a peer

## The rule is only about dialling

- [x] A connection over an interface that comes to be excluded stays open, is shown as direct and has the host look for no other path (verifies spec: MPRC)
- [x] So does one that the other host opened by such an interface
- [x] A direct connection over an excluded interface keeps the peer from counting as a blocked port (verifies spec: MCON)
- [x] A peer given only by a DNS name that leads over the tailnet is connected to again after a refused counter
- [x] A ticket's address is tried where a name given for its issuer leads there
- [x] No address is learned over an excluded interface or a route that cannot be told, and a later report over a clear route is learned (verifies spec: MCON, MWIR)
- [x] Two mesh processes go on using their connection once one of them excludes the network it runs over (verifies spec: MPRC)

## The limits

- [x] An announcement of 17 or of 200 addresses is read as its first 16 (verifies spec: MWIR)
- [x] A node with 20 addresses announces 16, none of them excluded, and the same ones in another order and after a restart
- [x] Only an address that is gone is replaced
- [x] A name with more answers than 8 is tried at 8, given or not, and answers that no node could announce are not counted (verifies spec: MCON)

## The addresses left out

- [x] A host out of direct reach has the addresses it is not tried at, and has none once connected or given them (verifies spec: MSHM)
- [x] One that the server would refuse is left off
- [x] A refusal names the address or name as it was entered (verifies spec: MSHM)
- [x] `mesh nodes` lists the addresses, with the command that keeps those already given (verifies spec: CLI)

## The console

- [x] The whole list is sent when one is added, taken away or chosen from those left out (verifies spec: UI)
- [x] An address or a name is taken with a port or without
- [x] A refusal shows its reason and keeps what was entered
- [x] A dormant host has the control and a device has none
- [x] Nothing can be set in `read`
- [x] The mark is on a host with addresses left out alone, and goes once none is left
- [x] The mark and the dialog name Tailscale or the server's own containers, and an address of the containers' has no Add (verifies spec: UI)
