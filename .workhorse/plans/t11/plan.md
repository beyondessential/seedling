# Routing by path on an HTTP service's own port

Every TCP connection to a service port viewed as HTTP goes through the host's existing proxy, which picks the route.
The proxy gets one listener per HTTP service port, and the translation rules send the port's traffic there instead of to the pods.
Ports with no HTTP view keep going straight to pods.

## Decisions

These were settled with Felix.

1. **Always through the proxy.** An HTTP service port is served by the proxy for every way in and any number of routes, with all of the service's proxy settings (compression, balancing, rate limits, header operations).
   There is no direct path for a service with a single route.
2. **Forwarding fields sent by a mounting pod are kept.** See [Forwarding fields](#forwarding-fields).
3. **An ingress on an HTTP service delivers to the service's HTTP port.** This is the rule, whatever the ingress's own port number, and not a fallback for when the numbers differ.
4. **`pod.tcp` on an HTTP service port fails the definition.** There is no exception, including for a service no pod binds a route of.
5. **A `Terminate.Https` ingress on a service with no HTTP view fails the definition.** It would hand HTTP to something that is not HTTP.
6. **`Output.Http2` is removed.** Pods and services have no cleartext HTTP/2 support for it to hand traffic to. It can come back with that support.

## The listener

- One listener for each (app, service, HTTP port), in the same proxy process as the ingresses. It has no host matcher, so it routes by path under any `Host`.
- Its routes come from the code that already builds an HTTPS ingress's routes, so both kinds of way in are the same by construction. All HTTP views of a service serve all of its routes.
- It listens on IPv6 only. The forwarding policy does not cover the proxy's IPv4 address, so a listener there would be reachable without a mount.
- It accepts HTTP/1.1 only, and passes HTTP/1.1 to the pods, in line with decision 6. Cleartext HTTP/2 to an HTTP service port, such as gRPC over a mount, works today because the connection is raw, and would stop. Such a service uses `service.port()` with `pod.tcp`.
- Raw non-HTTP traffic, TLS included, stops working on a port viewed as HTTP. A service whose pods terminate TLS themselves uses `service.port(443)` with `pod.tcp`.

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

The first three share one substitution. `collect_service_backends` in `reconcile/rules.rs` gives the TCP backends of an HTTP port as the listener rather than the pods, and the service translation, mounts, shell mounts and external mappings all read from there.
UDP on the same port number stays raw.

The service's own /128 route goes via the proxy for a service with an HTTP view.
The host's traffic otherwise fails at a blackhole route before translation when a service has no pods, and a redirect or a 503 could never be answered.

### Ingresses

- The HTTP port is the lowest-numbered one where a service has several. They all serve the same routes, so it makes no difference to the client.
- An app's ingress and a site `tcp` attachment follow the same rule. Site attachments currently take the first port a pod binds.
- **Raw TCP ports of a service that also has an HTTP view cannot be reached by an ingress.** An ingress on 5432 of a service with `http(80)` and a raw 5432 reaches the raw port today, and would reach the HTTP port. The definition would put the raw port on a service of its own. This follows from decision 3, and goes in the docs.
- DTLS ingresses and `udp` attachments carry UDP, so the rule does not affect them.
- Ingresses on services with no HTTP view keep today's behaviour, which is out of scope. An app's `Terminate.Tls`, `Terminate.Dtls` or plain ingress there does deliver to the service port with the ingress's own number, so a TLS ingress on 443 goes to service port 443. Changing that needs a way for a script to name the service port, and is filed as separate work.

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
- **The fallback route is removed.** It served services whose pods bind no route, which means pods bound with `pod.tcp`, or a service with no HTTP view. Decisions 4 and 5 rule out both. An HTTP service whose pods bind nothing answers its redirects, and 404 for the rest.

## Failing `pod.tcp` on an HTTP port

- Checked when the whole definition has been evaluated, so the order of `service.http(80)` and `pod.tcp(8080, service.port(80))` does not matter. The error names the pod, the service and the port. Conflicting ingresses are already handled this way.
- An action's pods are checked as they are declared, against the static definition.
- It covers `pod.tcp(80, service)` as well, which is the same binding.
- `pod.udp` on that port number, and `pod.tcp` on the service's other ports, are still allowed.
- A service becomes HTTP on port 80 by calling `http()` alone, even if nothing uses the view.
- An installed app whose definition does this stops evaluating after the daemon is upgraded, so it needs a release note. In the repository only the fallback section of `demos/http-tour` does it. That section would be removed or rebuilt around `pod.http`.

## Failing an HTTPS ingress on a non-HTTP service

- Checked when the whole definition has been evaluated, so a script may call `service.http()` after declaring the ingress. ING already checks this way that an ingress with a redirect terminates HTTPS. The consequence is that a script cannot catch the error with `try`.
- The error names the ingress and the service, and says to call `http()` on the service.
- `Terminate.Tls` with `Output.Tcp` on an HTTP service is still allowed, since HTTP is carried over TCP.
- Many tests in `crates/core` declare such an ingress on a bare `app.service("web")`, and need `.http()` added. No demo does. Installed definitions that do it stop evaluating after an upgrade, so this goes in the same release note.

A site ingress's `http` attachment to a service with no HTTP view is the same mistake, made by an operator.
It cannot fail the definition, and an attachment is accepted even where its target does not exist yet.
So it is accepted, not served, and raises `site_ingress_target_missing` until the service has an HTTP view.
Today it is served through the fallback route.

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
- When a listener is removed, the rules go first or the old listener stays for one more tick.
- **Long-lived connections.** Reloading the proxy closes open WebSockets on its routes, even for an unrelated change. Mounts did not pass through the proxy before, so installing any app would cut connections between pods. Proxied routes set a stream close delay to prevent it. HTTPS ingresses gain the same.

### Cost accepted

HTTP mounts now depend on the proxy. If it crashes they fail until it is restarted, and replacing it in an upgrade may cut requests in flight.
While the proxy refuses its configuration, pod changes do not reach mounts either.

## Specs to change

| spec | change |
| --- | --- |
| SVC "Routing" | HTTP ports go by route for every way in; round-robin is for other ports. The note on external services says mounts have no HTTP proxy in the path |
| HTTP "Declaration", "Routes" | what viewing a port as HTTP means; remove the fallback route and the settings it takes |
| POD "Port bindings" | `pod.tcp` on an HTTP port fails the definition |
| ING "Declaration", "Termination" | delivery to the HTTP port; an HTTPS ingress on a service with no HTTP view fails the definition; remove `Output.Http2` |
| PRX | scope, route emission without the fallback route, 404 for unclaimed requests, balancing note, rate-limit attribution, forwarding fields, connections surviving a configuration change |
| INFRA "Mount endpoint addressing", "Service translation" | HTTP ports translate to the proxy; source address of pod to proxy traffic |
| LCY "Routing pool" | pool per route |
| SITE "Attachments" | which service port a `tcp` attachment reaches; `http` attachments need a service with an HTTP view; remove `http2` |
| `interface/apps.md`, `interface/site-ingresses.md` | remove `http2` |
| FLT | listener ports exhausted; `service_degraded` per route; `site_ingress_target_missing` where the service has no HTTP view |

Docs: `docs/networking.md`, `docs/bsl-scripting.md`, `docs/threat-model.md`.

## Tests

- A service with `/` and `/api` bound by different pods, and a raw TCP and a raw UDP port, reached from the host, a mount, a shell mount, an external mapping, a plain ingress, a TLS ingress and an HTTPS ingress. The raw ports are reached by all but the ingresses.
- A pod that does not mount the service cannot reach the listener, at the proxy's IPv6 or IPv4 address.
- Two mounting pods have separate rate-limit budgets, and changing `X-Forwarded-For` does not avoid one.
- Forwarding fields for each row of the ways in, including a client forging them through a plain ingress.
- A WebSocket on a mount survives an unrelated app's install.
- `pod.tcp` on an HTTP port in both declaration orders, and from an action.
- An HTTPS ingress on a service with no HTTP view fails, and passes with `http()` called before or after it. A site `http` attachment to such a service raises its fault, which clears once the service gains the view.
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
