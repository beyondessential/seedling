# X10: test cases

Scenarios an automated test covers. Those marked with a script run in CI against a real ufw or a real network namespace.

## Package firewall rules (DEB#host-firewall, DEB#removal)

All in `etc/ci/check-deb-firewall.sh`.

- [x] A first install adds the three rules and does not enable ufw
- [x] An upgrade adds back a missing rule and repeats none
- [x] An operator's rule for the same traffic, a deny included, survives install, upgrade and removal unchanged
- [x] Removal deletes the package's rules and no others
- [x] A ufw that fails to list, add or delete rules gives a warning and does not fail the install or removal
- [x] Rules that cannot be listed are not added to
- [x] Install and removal work with no ufw on the host

## Access to the endpoints (INFRA#access-to-runtime-endpoints)

- [x] Packets to the certificate endpoint and DNS relay are dropped from any interface but their own network's bridge and loopback, ahead of every accept
- [x] Nothing the rules guard listens until their first install succeeds, and a later failure does not hold it back
- [x] The certificate endpoint refuses a request with the wrong secret (TLS#serving)

## Checks (INFRA#runtime-endpoint-checks)

- [x] An endpoint is checked while a container that connects to it runs, and not otherwise
- [x] The DNS relay is not checked with `--dns-upstreams`, nor the metadata endpoint while it is not served
- [x] Sockets are made in the container's network, and the runtime stays in its own
- [x] A container that restarts during a check, or whose process has ended, is not connected from
- [x] A container that cannot be connected from is passed over for the next
- [x] The DNS check fails when either protocol does
- [x] The DNS relay answers a datagram too short for a query without its upstream, and forwards a longer one
- [x] An endpoint that never answers fails within a bounded time
- [x] Nothing is sent over the TCP connection

## Fault (FLT#host-faults)

- [x] Filed at the third failure in a row, not the second, and only once
- [x] Cleared by one success, which also restarts the count
- [x] A check that cannot be carried out, a failed listing or a check that hangs changes neither the count nor the fault
- [x] Cleared when the endpoint goes out of use
- [x] A fault left by an earlier run is cleared by the first success, and not by a failure
- [x] One endpoint's success leaves another's fault
- [x] The text names the endpoint, containers, interface, address, port, protocol, effect and cause, and follows a cause that changes
