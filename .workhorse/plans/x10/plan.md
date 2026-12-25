# X10: Seedling's containers and the host firewall

The BES image's firewall drops the connections Seedling's own containers make to the daemon.
The package adds ufw rules for them, the daemon's own packet rules limit who can connect, and the daemon files a fault when a container cannot get through.

Specs: DEB#host-firewall, INFRA#runtime-endpoints, INFRA#access-to-runtime-endpoints, INFRA#runtime-endpoint-checks, FLT#host-faults, LINUX#network-interfaces, LINUX#packet-filter, TLS#serving, DNS#upstreams.

## Decisions

- The Debian package adds ufw rules. linux-images stays as it is, and the daemon does not edit ufw.
- Three rules: proxy, resolver and metadata endpoint. The metadata endpoint passes today only because the BES image opens port 80 to everyone.
- The daemon checks each path from the container's side and files a fault. It never holds workloads back for it.
- A site service on the host itself stays the operator's to open.

## Notes on ufw

Checked with ufw 0.36.2 in an Ubuntu 26.04 container.

- `ufw allow` replaces an operator's `deny` for the same traffic ("Rule updated"), and rewrites the comment on an operator's own identical `allow`. Look at the existing rules before adding.
- `ufw show added` lists the stored rules as the commands that made them, comment included, while ufw is inactive too. That is what to match against: `ufw allow in on sdl-proxy to any port 7892 proto tcp comment '...'`.
- Adding while ufw is inactive stores the rule and does not enable ufw.
- `sdp-+` is accepted as an interface, and is stored as an iptables prefix match.
- A comment with an apostrophe is refused as invalid syntax.
- Deleting a rule that does not exist exits 0.
- ufw works without `NET_ADMIN` for adding and listing rules while inactive, with warnings on stderr, so the scripts can be tested in a plain container.
- `ufw reset` drops the rules. `dpkg-reconfigure seedling` runs the postinst again with `configure`, which restores them, there and where ufw is installed after Seedling. It also restarts the daemon, as an upgrade does.
- With `IPV6=no` in `/etc/default/ufw`, ufw accepts IPv6 on loopback only. All three endpoints are IPv6, so no rule helps there.

## Notes on the checks

- The checks run in a task of their own rather than in the reconciler, so they cannot delay an iteration. `runtime/tailscale.rs` has the shape: poll, count consecutive failures, converge the fault with `sync_faults`.
- Every 20 seconds, so three failures show in about a minute. The spec asks for at least one check a minute.
- `ContainerRuntime::list` filtered by network finds the running proxy and resolver, and by `INSTANCE_LABEL` a running workload container. `ContainerState::pid` then leads to `/proc/<pid>/ns/net`.
- Entering a network namespace changes the calling thread, so it happens on a thread made for it, never on a tokio worker. Only creating the socket has to happen there: a socket stays in the namespace it was made in, and connects from any thread.
- A process ID can be reused between the inspect and the open. Inspect again once the namespace file is open, and treat a changed ID as a check that could not be carried out.
- A dropped UDP query and an upstream that does not answer look the same to the client. The DNS relay therefore answers a datagram shorter than a DNS header (12 bytes) itself, by sending it back. No DNS query is that short, and the reply is no larger than what was sent.
- "Whether the runtime is listening" comes from the same probe made from the host's own network, which the access rules and ufw both let through over loopback. The metadata endpoint is the exception: it drops the host's own connections by design, so its check relies on the daemon knowing that it serves it.
- Outcomes are a three-way enum: reachable, unreachable with a reason, undetermined with a reason. Undetermined leaves both the count and the fault alone. An endpoint is "not in use" only when a listing that succeeded shows no running container for it.

## Steps

### Before starting

- [x] Merge `origin/main`, then run `cargo fmt`, `cargo clippy` and the `etc/ci/` checks to start clean.
- [x] See whether D11 has landed. It changes `build-deb.sh`, `system.rs`, `reconcile.rs`, `stub.rs`, the DEB, LINUX and FLT specs, `deploying.md`, `dev-vm.md` and both `RIG.md` files. It landed after the build, and was merged in from `main`. The fault store then updated an active fault's description by itself, so the checks no longer do.

### Package rules

- [x] `etc/ci/build-deb.sh`, postinst on `configure`: where `ufw` is on the path, add each of the three rules unless `ufw show added` already lists a rule for the same traffic, whatever its action. Do it before any unit starts or restarts. Comments begin `Seedling: `. A failure warns, names the rule and carries on.
- [x] `etc/ci/build-deb.sh`, postrm on `remove`: delete the rules whose comment begins `Seedling: `, and no others, with the same warning on failure. In postrm rather than prerm, so a removal that is aborted keeps them.
- [x] `etc/ci/check-deb-firewall.sh`, run from `rust.yml`: take the two scripts out of a package built by `build-deb.sh` with stand-in binaries, and run them against the real ufw with a stub `systemctl` and `seedling-ctl`. Cover a first install, a second run adding nothing, an operator's deny kept, an operator's identical allow kept with its comment through install and removal, a removal leaving other rules, ufw absent, and ufw failing without failing the script. It installs with the real dpkg rather than running the scripts on their own. It runs in a throwaway Ubuntu container and never against the machine's own ufw.

### Access rules

- [x] Name the certificate endpoint's port as a constant beside `proxy_bridge_gateway` in `crates/core/src/system.rs`, in place of the literal 7892 in `crates/daemon/src/main.rs`. Do the same for the DNS relay's port 53.
- [x] `crates/linux/src/data_plane/isolation.rs`, `to_host_rules`: first in the chain, drop TCP 7892 to the proxy network's gateway from any interface but `sdl-proxy` and `lo`, and TCP and UDP 53 to the resolver network's gateway from any but `sdl-resolver` and `lo`. They go ahead of the accept for translated connections, so a mount cannot reach the endpoints either.
- [x] `crates/linux/src/data_plane/tests.rs`: extend the `to_host` test with the new rules and their order, and the isolation table's batch test if its rule count changes.
- [x] Neither endpoint listens until the isolation rules have been installed once in the run (`Isolation::first_installed`). Found while building: the DNS relay started before the install, and the certificate endpoint started even where the install had failed.
- [x] Extend the `packet_filter_failed` / `isolation` citation to `INFRA#access-to-runtime-endpoints` where the reconciler files it.
- [x] Certificate secret: already enforced in `runtime/tls/serve.rs`. Check that a wrong secret is refused before the hostname is looked at, and cite `TLS#serving` at that check and at the token's creation.

### Endpoint checks and the fault

- [x] `crates/core/src/system/resolver/forwarder.rs`: send back a UDP datagram shorter than a DNS header. Test that it is answered with no upstream there, and that a real query still goes to the upstream.
- [x] A trait in `crates/core/src/system.rs`, `ContainerNetworks`, that makes TCP and UDP sockets in the network of a process. It is handed to the checks rather than added to `Platform` and `System`, as nothing else uses it. The tests have their own stand-ins, so `stub.rs` is unchanged.
- [x] Its Linux implementation in a new `crates/linux/src/container_network.rs`, using rustix's `thread` feature for the namespace change. Test it against a throwaway network namespace, ignored unless root as in `idmap_probe.rs`, and add it to the privileged test step in `rust.yml`.
- [x] `crates/core/src/system/endpoint_checks.rs`: which endpoints are in use, the probe with its time limit, the three-way outcome and the count of consecutive failures. The metadata check connects and closes without sending anything.
- [x] Give `MetadataEndpoint` a way to say whether it is served, if it has none, since its check runs only while it is.
- [x] File and clear `runtime_endpoint_unreachable` against `_system` with the subjects `certificates`, `dns` and `metadata`, each on its own. The text names the endpoint, containers, interface, address, port and protocol, what stops working, and whether the daemon is listening, with the firewall as the likely cause where it is. Refresh the text of an active fault when the cause changes.
- [x] Spawn the task in `crates/daemon/src/main.rs` after the driver is set up, and not under `--stub-backends`. Pass it whether `--dns-upstreams` was given.
- [x] Tests in `endpoint_checks`: filed at the third failure and not the second; cleared by one success; an undetermined check changes neither count nor fault; cleared when the endpoint goes out of use, but not when the listing fails; a fault from an earlier run cleared by the first success; one endpoint's success leaves another's fault; DNS fails when only one protocol does; no DNS check with `--dns-upstreams`; no metadata check while the endpoint is not served.

### Docs and rig

- [x] `docs/deploying.md`: a section on the host firewall with the three rules, what to add for another firewall, `dpkg-reconfigure seedling` after a ufw reset or a later ufw install, `IPV6=no`, how to keep a path blocked, and opening the port of a site service on the host. Say what the fault looks like.
- [x] `docs/networking.md`: the access rules under "Pod traffic to the host", the short-datagram answer under "Host DNS forwarder", and the checks and fault.
- [x] `docs/threat-model.md`: the certificate endpoint's scope is now enforced by a packet rule, and the DNS relay's too.
- [x] `docs/skill/debugging-runtime.md`: the fault, and `[UFW BLOCK]` in the kernel log as its usual companion.
- [x] `.workhorse/rigs/shared/vm/guest-seed`: remove the two `ufw allow` lines for `sdl-proxy` and `sdl-resolver`. Drop the firewall from the list of things the seed makes up for in both `RIG.md` files and `docs/dev-vm.md`. Leave `ip_nonlocal_bind`, which is Y10's.

### Finish

- [x] `cargo fmt`, `cargo clippy`, the tests for the crates changed, and the `etc/ci/` checks, spec style and citations included.
- [x] Lease `vm-x86_64` and confirm: `ufw status` lists the package's three rules; a demo app answers over HTTPS; a container resolves an outside name; a pod reaches `localmeta`. Then delete each rule in turn and see its fault filed, and cleared once `dpkg-reconfigure seedling` puts the rule back.
- [x] On the same VM, confirm that ports 7892 and 53 on the gateways are closed to another machine with ufw disabled. A network namespace joined to the VM by a veth pair can stand in for one.

## What the VM showed

Run on `vm-x86_64` at d3ae09ba, with the seed's own two rules gone.

- The package's three rules are there after the install, HTTPS answers, a container resolves an outside name and reaches `localmeta`. The metadata path held with the image's open port 80 deleted.
- With each rule deleted in turn, its fault was filed 49 to 59 seconds later, saying that the daemon was listening. `dpkg-reconfigure seedling` restored the rules, and the faults had cleared 23 seconds after it started.
- With ufw disabled, TCP 7892 and both protocols of port 53 were closed to a network joined by a veth pair, where a control port on the same address was open. From the host itself they answered.
- While the certificate path is blocked, a hostname the proxy already holds a certificate for still answers, and any other hangs. The fault, docs and spec notes had said that no app answers, and were corrected.

## Overlap

- Y10 (the certificate endpoint is bound once at startup) shows up as this fault, with the text saying that the daemon is not listening. Y10 keeps the bind fix, and its workaround in `guest-seed` stays until then.
- E11 adds a wider harness for the maintainer scripts. `check-deb-firewall.sh` covers the firewall alone and could be folded into it.
