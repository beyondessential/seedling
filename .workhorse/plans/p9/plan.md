# P9: PROXY_SOURCE_SUBNETS and the proxy's forwarding fields

Give scripts the proxy network's IPv6 /64 as the host constant `PROXY_SOURCE_SUBNETS`, make sure pods actually see that address as the proxy's source, and have the proxy set a defined set of forwarding fields on every proxied request.

## Notes

- The container network backend (netavark) masquerades traffic leaving a bridge network's subnet, and the proxy network is created without opting out, so pods currently see the proxy as their own gateway. Keeping the proxy's source on traffic to pods (INFRA forwarding policy) is the first thing to build, and to confirm on a live host: from a pod, the peer of a proxied connection lies in the proxy network's /64.
- Netavark's masquerade sits in its own NAT postrouting chain at priority 100. Netfilter binds a connection's source NAT at the first NAT chain that performs one and skips the rest, so an identity SNAT (`snat ip6 to ip6 saddr`) in a NAT postrouting chain at a lower priority keeps the source and stops netavark's masquerade from applying. `nft -c` accepts the rule. It belongs in the isolation table, which is already kept in force whenever a pod container runs.
- Caddy (2.11.9 in the pinned image) sets `X-Forwarded-For`, `-Proto` and `-Host` inside `reverse_proxy`, after every handler ahead of it, overwriting any value a client sent. It then applies `reverse_proxy`'s own `headers.request` operations. So for an app's request operations to prevail, as PRX requires, they move from the `headers` handler at the head of the chain into `reverse_proxy`'s `headers.request`. Response operations stay where they are, since they must reach responses the proxy produces itself.
- `X-Forwarded-Host` from Caddy is the request's `Host`, which Go fills from `:authority` on HTTP/2 and HTTP/3, so it already matches the spec.
- `Forwarded`, `X-Forwarded-Port` and the removal of `X-Real-IP` are new header operations in a `headers` handler ahead of `reverse_proxy` (so app operations still override them). `X-Forwarded-Port` is `{http.request.local.port}`: ingress redirection keeps the port, so the proxy's local port is the ingress port. `Forwarded`'s `for` needs brackets for IPv6 only. Either use a `subroute` with a `remote_ip` `::/0` matcher choosing between two `headers` handlers, or use a `map` from `{http.request.remote.host}`. Quote every parameter value, which RFC 7239 allows for tokens too.
- Every proxy configuration is rendered fresh from the runtime's own form, so a configuration persisted by an earlier version gains the forwarding fields when applied. That adds behaviour without removing any. Check this against PRX#proxy-upgrades ("reproducing the serving behaviour that version configured") and against the cached-config tests before relying on it.
- A new host constant adds a key to every app's breaker inputs (`runtime/breakers.rs`, which hashes `{value:?}`). Give the new `HostConstant` variant a Debug form that is its canonical text, so the input is stable.

## Checklist

### Proxy source kept on traffic to pods

- [x] `crates/linux/src/data_plane/isolation.rs`: add a NAT postrouting chain at `PRIO_SRCNAT - 1` with one rule matching `iifname` the proxy bridge and `oifname` a pod bridge, doing `snat ip6 to ip6 saddr`. Cite `INFRA#forwarding-policy`
- [x] Isolation tests: the chain exists at a priority below netavark's srcnat and matches only proxy-to-pod traffic
- [ ] On a live host: from a pod, the peer of a proxied connection lies in the proxy /64, both for a bound prefix and for a fallback route through the service address

### Host constant

- [x] `crates/core/src/sysconst.rs`: a `HostConstant` variant for a list of subnets, `SystemFacts.proxy_source_subnets`, pushed in `host_constants()`. The `Default` is `fd5e:0:0:ff00::/64`
- [x] `crates/core/src/defs/ip.rs`: a constructor for `IpSubnet` from a network; `crates/core/src/defs.rs` converts the new variant into an `IpSubnet` dynamic
- [x] `crates/daemon/src/main.rs`: set it from `caddy::proxy_network_prefix(&node_prefix)`
- [x] `crates/core/src/tests/constants.rs`: a script reads it as an `IpSubnet` whose text is the /64, and `contains` works on it

### Definition checks

- [x] `crates/ctl/src/definition/check.rs`: `--const PROXY_SOURCE_SUBNETS=…` as subnets separated by commas, each parsed by the `ip-subnet` parser's rules. Refuse host bits with the usual error. Default as above
- [x] Check tests: the default, an override of several subnets, host bits refused, a malformed value refused

### Forwarding fields

- [x] `crates/core/src/system/caddy/config.rs`: move a route's request header operations into `reverse_proxy`'s `headers.request`, keeping response operations in the leading `headers` handler
- [x] Add the forwarding handler (`Forwarded`, `X-Forwarded-Port`, delete `X-Real-IP`) on every proxied route, binding and fallback alike, ahead of `reverse_proxy` and after the rate limiter. Leave redirect routes and layer-4 and DTLS forwarding alone. Cite `PRX#forwarding-fields`
- [x] If the IPv6 branch uses a module not already declared, add it to the proxy image's declared components (`caddy/image.rs`): it uses `map`, already declared, and the emitted configuration passes the proxy image's own validation
- [x] Run the pinned proxy image locally with these handlers: a backend receives the fields as specified over IPv4 and IPv6, client-forged values are overwritten or dropped, and an app's operation still applies
- [x] `crates/core/src/system/caddy/tests.rs`: fields emitted on both kinds of proxied route; none on redirect routes; `X-Real-IP` deleted; an app's `replace` of `X-Forwarded-For` lands in `reverse_proxy`'s operations; an IPv6 client's `for` is bracketed and an IPv4 one is not
- [x] Cached-config tests: an old persisted configuration still deserialises and renders, now with the forwarding fields

### Docs and finish

- [x] `docs/bsl-scripting.md`: the constants table and the `--const` defaults paragraph
- [x] `docs/networking.md`: the proxy-to-pod source address, and the forwarding fields under HTTP ingress
- [x] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`
