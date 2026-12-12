# P9: PROXY_SOURCE_SUBNET and the proxy's forwarding fields

## Notes

- The container network backend (netavark) masquerades traffic leaving a bridge network's subnet, and the proxy network is created without opting out, so pods currently see the proxy as their own gateway. Keeping the proxy's source on traffic to pods (INFRA forwarding policy) is the first thing to build, and to confirm on a live host: from a pod, the peer of a proxied connection lies in the proxy network's /64.
- Caddy already overwrites `X-Forwarded-For`, `-Proto` and `-Host` from untrusted clients. `Forwarded`, `X-Forwarded-Port` and removing `X-Real-IP` need explicit request header operations ahead of the app's own.

## Checklist

- [ ] Stop the source of proxy-network traffic to pod networks being translated
- [ ] Host constant `PROXY_SOURCE_SUBNET` (IpSubnet) from the host prefix
- [ ] `definitions check`: default `fd5e:0:0:ff00::/64`, `--const` parses a subnet and refuses IPv4
- [ ] Forwarding fields (including `X-Forwarded-Port`) on proxied routes, set before the app's request header operations
- [ ] Update docs/bsl-scripting.md (constants table, `--const` defaults) and docs/networking.md (HTTP ingress, proxy-to-pod source)
