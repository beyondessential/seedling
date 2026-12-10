# Test cases: user-space NAT64 with Tayga

Scenarios that show NAT64 works from a user-space translator, on a host that will not load an out-of-tree kernel module.

## Translator set-up and teardown

- [x] The translator's addresses derive from the host prefix: `<host prefix>:fc00::/64`, `::64`, and `192.0.0.0/29` with `192.0.0.1` (verifies spec: NAT64#translator-addresses)
- [x] The generated configuration maps the pod and mount sources and translates private destinations under the well-known prefix (verifies spec: NAT64#translator)
- [x] Set-up creates the device, routes the NAT64 prefix, translator network and `192.0.0.0/29` through it, and starts the container (verifies spec: NAT64#translator-lifecycle)
- [x] A translator is set up only with its device up and attached, its routes in place and its container running (verifies spec: NAT64#set-up-translator)
- [x] A translator whose image or configuration is not current is replaced, and a current one is kept across a restart (verifies spec: NAT64#translator-replacement)
- [x] A translator found not set up after being set up files `nat64_setup_failed` (verifies spec: NAT64#translator-lifecycle)
- [x] A teardown after a restart removes the device the record names, with nothing held in memory (verifies spec: NAT64#translator-replacement)
- [x] A device by the translator's name that the record does not name is neither taken over nor removed (verifies spec: NAT64#translator-replacement)
- [x] The translator is torn down while NAT64 is not active, apps installed or not (verifies spec: NAT64#translator-lifecycle)
- [x] Set-up refuses over an address within, or a non-default route overlapping, `192.0.0.0/29` or `64:ff9b::/96` that is not the translator's own (verifies spec: NAT64#translator-addresses)
- [x] Clearing service routes on idle leaves the translator's routes alone
- [ ] On a real host with kernel lockdown and no Jool, installing an app sets the translator up and its workloads start

## Isolation of translated traffic

- [x] Pod traffic to the translator takes the mount source for a mount-translated connection and the pod source otherwise, and what leaves the host is masqueraded (verifies spec: INFRA#pod-traffic-to-the-host)
- [x] Translated pod traffic to the host's own IPv4 addresses, or to the proxy or resolver network, is dropped (verifies spec: INFRA#pod-traffic-to-the-host)
- [x] Traffic the translator would send straight back into itself, towards another pod, is dropped (verifies spec: INFRA#forwarding-policy)
- [x] Loopback and link-local IPv4 destinations never reach the translator (verifies spec: NAT64#translator)
- [x] The translator network is in the `host_v4_nat64` set, so pod traffic to it at an ingress port is redirected and the rest dropped (verifies spec: INFRA#pod-traffic-to-the-host)
- [ ] A pod mounting a site service whose IPv4 endpoint is one of the host's addresses reaches it through NAT64

## Reporting

- [x] `/infra/status` reports the translator as `inactive`, `running` or `stopped`, and `null` when it cannot be inspected (verifies spec: STS#infrastructure-status)
- [x] The translator's logs can be streamed as the `nat64` infrastructure component (verifies spec: LOG#log-stream-request)
- [x] The console's infrastructure panel and log view show the translator
- [x] The translator's TUN device is not among the host's local addresses (verifies spec: HOST#local-addresses)

## End to end

Checked by hand in throwaway user and network namespaces with the pinned Tayga binary, a pod and a WAN namespace, and the generated isolation table:

- [x] A pod reaches an IPv4-only host through `64:ff9b::/96`, its traffic leaving masqueraded
- [x] A pod cannot reach the host's own IPv4 address, cloud metadata at `169.254.169.254`, loopback, the translator network or the translator's address
- [ ] On a real host: restart the daemon and the translator is kept; uninstall the last app and nothing of it remains (`ip link`, `ip route`, `ip -6 route`, `podman ps -a`); restart with `--nat64 disabled` and it is torn down
