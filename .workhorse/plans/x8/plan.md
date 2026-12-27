# X8: one certificate cascade for app and site ingresses

The specs hold the behaviour. These notes cover what they leave to the build.

## Decisions

- Every way of getting a certificate is a strategy in one ordered chain: `tailscale`, `internal`, `canopy`, `acme` (DNS-01), `http01`. Policies and site ingress modes only ever pin a hostname to one of them.
- A hostname with no certificate stays with the first strategy that admits it, whichever that is. Fall-through happens only on renewal. This extends the rule J5 set for Canopy to `acme`.
- A hostname whose certificate expires part way through a cycle stays with the strategy it had reached. The code goes back to the first strategy today, in the step function of `tls/chain.rs`, and has to keep the stored position instead. A stored position for the expired certificate is what shows a cycle had started. Without one, as after a long power-off, the hostname is treated as having no certificate.
- `none` is a property of the site ingress and not a strategy, because one hostname can have a plaintext ingress and a TLS ingress on different ports.
- No application type is sent for a site ingress. Canopy's `resolve()` finds the holder of the name first, so an untyped request keeps working once a name is held or assigned.

## Existing hosts

- Site ingresses stored as `acme` become `auto`. The word now means DNS-01, so leaving them would pin them to it.
- Policies stored as `acme_dns` become `acme`, keeping their provider.
- Adding the first DNS provider used to create a `*` policy. Left in place it would pin every public name to DNS-01 and keep them from Canopy and HTTP-01. The policy and the provider were written in one transaction, so a `*` policy whose `updated_at` equals its provider's `created_at` is one the runtime made and can be dropped. Any other `*` policy is the operator's and stays.
- Chain positions are stored as an index into the chain. The chain can now change length, so store the strategy's identifier.

## Build order

- [x] Canopy DNS names on a page of their own under Network, off the Canopy page
- [x] Migration for the four points above
- [x] Strategies, admission and the longer default chain in `tls/chain.rs` and `tls/state.rs`, with DNS-01 decided there rather than in `decide_acme_dns`
- [x] Position kept when a certificate expires during a cycle, with tests for a cycle under way, a host switched off throughout, and an operator retry after expiry
- [x] Zones read and remembered per DNS provider, with the `dns_provider_unreadable` fault
- [x] Managed hostnames to include site ingresses, replacing `site_ingress_tls_hostnames`, with certificate faults filed against them
- [x] Proxy configuration that takes its issuer from the hostname's chain. It is chosen today by the shape of the name alone, which is why the `internal` mode has no effect
- [x] Pins from site ingress modes, and refusal of conflicting pins from both sides
- [x] DNS name candidates to include site ingresses, and the new rule for type changes
- [x] Operator interface, CLI and console
- [x] `docs/deploying.md` (certificates from Canopy, DNS names), `docs/networking.md`, `docs/threat-model.md`
