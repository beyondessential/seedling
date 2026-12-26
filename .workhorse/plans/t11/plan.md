# One port per service, and routing by path on HTTP services

A service has one port, given or assigned, and either is an HTTP service or is not.
Every TCP connection to an HTTP service goes through the host's existing proxy, which picks the route.
The proxy gets one listener per HTTP service, and the translation rules send the service's traffic there instead of to the pods.
Other services keep going straight to pods.

## Decisions

These were settled with Felix.

1. **Always through the proxy.** An HTTP service is served by the proxy for every way in and any number of routes, with all of the service's proxy settings (compression, balancing, rate limits, header operations).
   There is no direct path for a service with a single route.
2. **Forwarding fields sent by a mounting pod are kept.** See [Forwarding fields](#forwarding-fields).
3. **An ingress delivers to its service.** The ingress's port number has no bearing on the service's.
4. **`pod.tcp` on an HTTP service fails the definition,** with no exception. `pod.udp` and a `Terminate.Dtls` ingress fail for the same reason.
5. **A `Terminate.Https` ingress on a service that is not HTTP fails the definition.** It would hand HTTP to something that is not HTTP.
6. **`Output.Http2` is removed.** Pods and services have no cleartext HTTP/2 support for it to hand traffic to. It can come back with that support.
7. **A service has one port.** `app.service("foo", 1234)` gives it, and `app.service("foo")` has one assigned. `.http()` takes no port. Software with two ports has two services.
8. **Site services keep several ports for now.** Card W11 revises them.

## One port per service

A pod reaches everything it mounts at `localmount`, so several ports on one service were never visible to it as one thing.
Several ports made every consumer match numbers, and an ingress matched its own.

| was | is |
| --- | --- |
| `app.service("db")` with `svc.port(5432)` | `app.service("db", 5432)` |
| `svc.http(80)` | `app.service("web", 80).http()`, or no port |
| `pod.tcp(8080, svc.port(80))` | `pod.tcp(8080, svc)` |
| `pod.mount(svc.port(80))` | `pod.mount(svc)` |
| `app.external_service("db")` with `ext.port(5432)` | `app.external_service("db", 5432)` |

`svc.port()` now returns the number, as `db.port()` does for a Postgres database. The `ServicePort` type goes.

- **`pod.tcp(8080, svc)` changes meaning without failing.** It meant port 8080 of the service, and now means the service's port. A definition that also names the port elsewhere fails on that, so the release note should say to change both.
- **Assigned ports are recorded, not derived.** The number goes into environment variables, so it has to stay the same, and two assigned ports in one app must differ or a pod mounting both would fail on some hosts only. This needs a table keyed by app and service, written before the definition takes effect, and removed when the app is deregistered. An evaluation that is only a check does not write to it, but one for a registered app, such as a change plan, reads it, so that a plan does not show ports changing. The recorded ports are also an input to the evaluation breaker.
- **They come from 49152 to 65535.** A script can still give a service a number in that range that another has been assigned. That only matters to a pod mounting both, where the mount already throws and names the clash.
- **An external service has to give its port.** Site services are still matched by number, so an assigned port would never match one. Card W11 removes the reason.
- **An app's service mapped to an external service needs no matching number.** The rule keys on the external service's port and translates to the backend or listener of the target.
- A service carries TCP and UDP on its one port unless it is HTTP, for software such as a DNS server.
- Operator port forwards stop taking a port. The CLI's argument, the web UI's lists and the describe output change with it.
- The runtime's own Postgres definition, every demo and most test definitions need rewriting.

## The listener

- One listener for each HTTP service, in the same proxy process as the ingresses. It has no host matcher, so it routes by path under any `Host`.
- Its routes come from the code that already builds an HTTPS ingress's routes, so both kinds of way in are the same by construction.
- It listens on IPv6 only. The forwarding policy does not cover the proxy's IPv4 address, so a listener there would be reachable without a mount.
- It accepts HTTP/1.1 only, and passes HTTP/1.1 to the pods, in line with decision 6. Cleartext HTTP/2 to an HTTP service over a mount works today because the connection is raw, and would stop.
- Raw non-HTTP traffic, TLS included, stops working on an HTTP service. Pods that terminate TLS themselves are bound with `pod.tcp` to a service that is not HTTP.

### Listener ports

- The runtime assigns them from 61000 to 65535, above the kernel's ephemeral range. They are not visible to scripts or operators.
- An assignment skips any port an ingress claims, and moves if an ingress later claims it.
- An assignment stays the same between ticks and across daemon restarts, carried over from the last applied proxy configuration, which is already persisted. A new table looks unnecessary. New fields there need serde defaults, since an upgraded daemon reads the older form.
- Running out of ports files a fault against the service.

### Rejected

- **A second proxy for service traffic.** Rate-limit budgets are shared across every way in, and two processes would each hold their own.
- **Giving the proxy container the service addresses.** It would need addresses and routes set inside the container's network namespace on every restart, and they would clash with the ingresses' wildcard binds.
- **One shared listener port.** Destination translation loses which service was addressed, and `Host` cannot be relied on to say.

## Ways in

| way in | path |
| --- | --- |
| host, and operator port forwards | service address, translated to the listener |
| pod or shell session mount | mount endpoint, translated to the listener |
| another app's external service mapping | as a mount |
| ingress with no `tls()`, or `Terminate.Tls`; site `tcp` attachment | layer 4 proxy, to the listener over loopback with PROXY protocol v2 |
| `Terminate.Https` ingress; site `http` attachment | its own routes, as today |

The first three share one substitution. `collect_service_backends` in `reconcile/rules.rs` gives the TCP backends of an HTTP service as the listener rather than the pods, and the service translation, mounts, shell mounts and external mappings all read from there.

The service's own /128 route goes via the proxy for an HTTP service.
The host's traffic otherwise fails at a blackhole route before translation when a service has no pods, and a redirect or a 503 could never be answered.

### Ingresses

- An ingress of any termination, and a site `tcp`, `udp` or `http` attachment, delivers to the service at its one port. The number matching goes from both, as does the search for the first port a pod binds.
- A `udp` attachment to an HTTP service, or an `http` one to a service that is not HTTP, is an operator's mistake with no definition to fail. It is accepted, not served, and raises `site_ingress_target_missing`.

Dialling the listener over loopback, rather than the service address, avoids leaving the proxy and coming back.
PROXY protocol carries the client's address, so pods behind a plain ingress on an HTTP service get correct forwarding fields.
The listener accepts a PROXY header from loopback only.

## Isolation

- A mount's translation already marks the connection, and the forwarding policy admits marked connections only. Pods that do not mount the service therefore cannot reach its listener, and the policy needs no new exception. This needs a test, because the listener shares the proxy's address with everything else it serves.
- Pod to proxy traffic is masqueraded today, so the proxy would see its own gateway as the client for every mount. All pods would share one rate-limit budget. The existing `proxy_sources` chain solves the same problem for proxy to pod traffic, and needs its counterpart for `sdp-*` to `sdl-proxy`.
- The target pod sees the proxy as the peer, not the mounting pod.

## Forwarding fields

The fields are `X-Forwarded-For`, `X-Forwarded-Proto`, `X-Forwarded-Host`, `X-Forwarded-Port`, `X-Real-IP` and `Forwarded`.

- **Through an ingress of any kind** they are replaced, as today. The client is outside the host.
- **Straight to the service, by a mount or from the host,** they are treated as one set. If the request carries any of them, the proxy passes on exactly those, unchanged, and adds none. If it carries none, the proxy writes its own, with the mounting pod as the client.

Treating them as a set keeps the proxy from mixing two hops, such as the pod's `X-Forwarded-For` beside the proxy's `X-Forwarded-Proto: http`.
Passing them on unchanged, without appending the pod's address, means a target that trusts one hop finds the same client as it does today.

Rate limits are always counted by the connection's peer, whatever the fields say, so a pod cannot escape its budget by changing them.

`X-Forwarded-Port` has to be the service port and not the listener's. For a `Terminate.Tls` ingress, `X-Forwarded-Proto` has to be `https`, though the listener sees plaintext. Both come from the port the connection arrived on, which PROXY protocol preserves, and an ingress of that kind has its port to itself.

### What keeping them allows

`docs/threat-model.md` lists workloads as "always untrusted", so the threat model is not a reason for this decision.
What supports it is that a mount is a declared connection between two workloads, and the threat model's cross-workload rule (T4) covers only those that share none.

It does give a mounting pod something new.
PRX advises a pod to trust these fields from `PROXY_SOURCE_SUBNETS` and nowhere else.
Today a mounting pod connects from its own address, so a target following that advice ignores what it sends.
Through the proxy, the target would believe it.
A mounting pod, including one of another app an operator has mapped, could then name any client address to the target.
A target must not base access on the client address if it does not trust the pods that mount it.

The PRX notes saying the proxy trusts nothing in front of it, and that a pod learns the client from the proxy alone, need rewriting to say this, as does the threat model.

## Routes, pools and unmatched requests

- **Unclaimed requests get a 404.** The proxy currently answers an empty 200 for a path no route claims. This applies to HTTPS ingresses too, since the code is shared.
- **A bound route with no running pods answers 503,** as PRX already says, and never falls to a shorter prefix.
- **Prefer healthy pods per route.** HTTP routes currently take every running pod and ignore health, while service translation prefers healthy ones. Moving service traffic onto routes would lose that, so each route's pool applies LCY's rule: the healthy pods, or all of them if none is healthy. It applies to HTTPS ingresses too. `service_degraded` is filed when any route's pool falls back.
- **The fallback route is removed.** It served services whose pods bind no route, which means pods bound with `pod.tcp`, or a service that is not HTTP. Decisions 4 and 5 rule out both. An HTTP service whose pods bind nothing answers its redirects, and 404 for the rest. One with only redirects counts as `Ready`, and site ingresses and port forwards reach it.

## Definitions that fail

An HTTP service bound with `pod.tcp` or `pod.udp`, an HTTP service with a `Terminate.Dtls` ingress, and a service that is not HTTP with a `Terminate.Https` ingress.

- Each is checked when the whole definition has been evaluated, so the order of the calls does not matter. Conflicting ingresses are already handled this way. A script therefore cannot catch the error with `try`.
- The error names the service and the pod or ingress, and says what to change.
- In an action, a pod's binding is checked as it is made, and so is `http()` on a service a pod already binds.
- `Terminate.Tls` with `Output.Tcp` on an HTTP service is allowed, since HTTP is carried over TCP.
- Calling `http()` makes a service HTTP, even if nothing uses what it returns.
- An installed app whose definition does any of this stops evaluating after an upgrade, so the release note covers these with the change to ports.

## Removing `Output.Http2`

`Output.Http2` never took effect. The ingress records it, but the proxy's configuration has nowhere to carry it, so pods are always sent HTTP/1.1.
Removing it therefore changes nothing for traffic. HTTPS clients can still use HTTP/2 and HTTP/3 to reach an ingress.

- **`http2` site attachments go too.** They promise the same thing and have the same defect. The protocols left are `tcp`, `udp` and `http`.
- **Stored attachments need a migration.** `site_ingress_attachments.protocol` may hold `http2`, which the daemon could no longer read. The migration turns those rows into `http`. The key is (site ingress, port, protocol), so where a port has both, it keeps the older row, as conflicting attachments are already decided by age.
- **Definitions that use it stop evaluating** after an upgrade, so it joins the release note. The fix is to write `Output.Http1`. The error should say which pairings are valid, and not that a function is missing for the argument types.
- `Output.Http1` keeps its name, and `http_terminate` in the operator interface keeps its shape with `"http1"` or null, so that HTTP/2 can be added back without renaming anything.
- The change also touches the CLI's help, the web UI's protocol list and types, the `protocol-tour` demo's `h2` ingress, `docs/bsl-scripting.md` and `docs/networking.md`. The last of those mentions `.http()` and `.http2()` on ingresses, which do not exist.

## Applying changes

- Proxy configuration and rules are applied concurrently today. Rules that point at a listener have to wait until the proxy holds it, so the proxy goes first.
- If the proxy refuses a configuration, rules naming listeners it does not hold are withheld and the previous rules stay, with the fault left in place. This follows the repository's rule for state applied wholesale.
- A service with no listener, because none could be allocated, is left out of the rules and files `http_service_unserved`. It does not withhold the rules of the rest.
- When a listener is removed, the rules go first or the old listener stays for one more tick.
- **Long-lived connections.** Reloading the proxy closes open WebSockets on its routes, even for an unrelated change. Mounts did not pass through the proxy before, so installing any app would cut connections between pods. Proxied routes set a stream close delay to prevent it. HTTPS ingresses gain the same.

### Cost accepted

HTTP mounts now depend on the proxy. If it crashes they fail until it is restarted, and replacing it in an upgrade may cut requests in flight.
While the proxy refuses its configuration, pod changes do not reach mounts either.

## Specs

Drafted on this branch. Points settled while writing them:

- Pools are per route for an HTTP service, and per protocol for any other. A service is `Ready` while any of its pools has a backend. A route bound only by a Job would otherwise hold the service short of `Ready`.
- The new fault for running out of listener ports is `http_service_unserved`.
- `proxy_apply_failed` is filed against services as well as ingresses, since a refused configuration now affects a service that has no ingress.
- WebSockets survive a configuration change for at least a day, which sets the stream close delay.
- `served` in the operator interface's route list no longer has a fallback case.

Changed: SVC, HTTP, POD, ING, APP, CONST, PRX, INFRA, LCY, OBS, SITE, FLT, metrics, and the operator interface specs for apps, services, site ingresses and port forwards.

Docs: `docs/networking.md`, `docs/bsl-scripting.md`, `docs/threat-model.md`.

## Tests

- An HTTP service with `/` and `/api` bound by different pods, and a second service of the same app carrying raw TCP and UDP, each reached from the host, a mount, a shell mount, an external mapping, and every kind of ingress it allows.
- An ingress, a mount and an external mapping whose port numbers all differ from the service's.
- An assigned port is the same across evaluations, a restart, and a definition that drops the service and brings it back. Two in one app differ. A definition check records nothing.
- A pod that does not mount the service cannot reach the listener, at the proxy's IPv6 or IPv4 address.
- Two mounting pods have separate rate-limit budgets, and changing `X-Forwarded-For` does not avoid one.
- Forwarding fields for each row of the ways in, including a client forging them through a plain ingress.
- A WebSocket on a mount survives an unrelated app's install.
- Each definition that fails, in both declaration orders, and from an action.
- A site `http` attachment to a service that is not HTTP, and a `udp` one to a service that is, raises its fault, which clears once the service changes.
- The migration turns an `http2` attachment into `http`, and keeps the older of two on one port.
- The emitted configuration is accepted by the proxy image, whose required modules gain the PROXY protocol listener wrapper.

## What was tested

Run with the released proxy image's own binary, in a separate network namespace, using hand-written configuration.

- Routing by path with no host matcher, over HTTP/1.1 and cleartext HTTP/2.
- Loopback dialling with PROXY protocol, from IPv4 and IPv6 clients, giving the right client and port. A PROXY header from any other address is answered 400.
- The forwarding field rules above, with the image's existing modules. A single preamble on the listener picks the values, so the routes stay the same for every way in. Placeholder syntax in a field a pod sends is passed on as text and not expanded.
- HTTP/2 preserved to the backend. Not needed now, but it shows the image can do it if support is added.
- WebSockets cut by a reload without a stream close delay, and kept with one.
- A quote in `Host` or `:authority` is refused with 400, so a client cannot add parameters to `Forwarded` on a listener that takes any host.

Not tested: anything with Podman's real pod bridges, in particular the source address counterpart to `proxy_sources` and the /128 route via the proxy. These are the first things to try when building.

## Order of work

#387 (card B11, reaching an app from its own host) changes the same rule tables, INFRA and `docs/networking.md`. This work goes after it.

Several plain ingresses sharing a port by hostname is a separate improvement and not part of this.
