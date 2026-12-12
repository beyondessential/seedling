# P9: PROXY_SOURCE_SUBNET and the forwarding fields

## Host constant

- [x] A script reads `PROXY_SOURCE_SUBNET` as an IPv6 `IpSubnet` whose text is CIDR and whose `contains` works (verifies spec: CONST)
- [x] On a host, the constant is the proxy network's /64 within the host prefix (verifies spec: PRX#proxy-addresses)
- [x] `definitions check` defaults it to `fd5e:0:0:ff00::/64`, takes a value with `--const`, and refuses an IPv4 subnet, host bits set or text that is no subnet (verifies spec: CLI#check-host-constants)

## Proxy source on traffic to pods

- [x] The isolation table translates proxy-to-pod traffic's source to itself, in a chain ahead of the container network backend's masquerade (verifies spec: INFRA#forwarding-policy)
- [ ] On a running host, a pod behind an HTTP ingress sees the peer of a proxied connection inside `PROXY_SOURCE_SUBNET`, both for a prefix a pod binds and for a fallback route through the service address (verifies spec: INFRA#forwarding-policy, PRX#proxy-addresses)

## Forwarding fields

- [x] Every proxied route sets `Forwarded` and `X-Forwarded-Port` and deletes `X-Real-IP`, ahead of the proxy, which sets `X-Forwarded-For`, `-Proto` and `-Host` itself (verifies spec: PRX#forwarding-fields)
- [x] `Forwarded`'s `for` brackets an IPv6 client and not an IPv4 one (verifies spec: PRX#forwarding-fields)
- [x] An app's request operation on a forwarding field prevails (verifies spec: PRX#forwarding-fields, PRX#header-operations)
- [x] A route with no upstreams, and a redirect route, carry no forwarding fields
- [x] A configuration persisted before the forwarding fields renders with them
- [x] Against the pinned proxy image, a backend receives the fields as specified over IPv4 and IPv6, with client-forged values overwritten or dropped (run by hand; not automated)
