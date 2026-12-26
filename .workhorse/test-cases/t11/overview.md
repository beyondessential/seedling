# Test cases for T11

Scenarios an automated test covers. Those a person has to run are the card's manual test cases.

## One port per service (SVC, POD)

- [x] `app.service("a", 1234)` has port 1234, in the static context and in an action
- [x] Naming the service again without a port returns it with its port, and a differing port throws, in both contexts
- [x] `service.port(80)` and `service.http(80)` throw, and say that the declaration gives the port
- [x] An external service declared without a port throws, unless an earlier call declared it
- [x] Mounting two services with one port number throws and keeps the first mount
- [x] Binding a pod to an external service throws
- [x] An ingress, a mount and an external mapping reach the service at its own port whatever their own numbers are

## Assigned ports (SVC#assigned-ports)

- [x] A service with no port is assigned one from 49152 to 65535, and two services of one app are assigned different ones
- [x] The port is the same after an update that drops the service and one that brings it back, and after the daemon restarts
- [x] A definition check and a change plan record nothing, and a plan for a registered app reads the recorded ports
- [ ] A port another evaluation recorded first makes the evaluation run again with a free one
- [x] An anonymous service is assigned the same port when its operation is resumed
- [x] Deregistering the app discards its ports

## Definitions that fail (HTTP#http-service-traffic, ING#termination)

- [x] `pod.tcp` and `pod.udp` on an HTTP service, with `http()` called before and after the binding
- [x] `Terminate.Dtls` on an HTTP service, in both orders
- [x] `Terminate.Https` on a service that is not an HTTP service, and accepted where `http()` is called later
- [x] In an action, `pod.tcp` on an HTTP service throws, and so does `http()` on an anonymous service a pod binds with `pod.tcp`
- [x] `Output.Http2` throws, naming the valid pairings

## Pools and routes (LCY#routing-pool, PRX#route-emission)

- [x] Each route has its own pool, preferring healthy backends and falling back on its own
- [x] `service_degraded` names the routes or protocols that fell back, and follows them as they change
- [x] A service is ready while any pool has a backend, or while it has no pool and declares a redirect
- [x] A request no route claims is answered 404, and one whose route has no backend 503

## The listener (PRX#http-service-serving, INFRA#service-translation)

- [ ] Every HTTP service of a served app gets a listener, whatever its ingresses, and no other service does
- [ ] A listener keeps its port across ticks and a restart, avoids the ports ingresses claim, and moves if one claims it later
- [ ] `http_service_unserved` is filed when no port is left, clears afterwards, and does not withhold the rules of the rest
- [ ] A listener answers any `Host`, over IPv6 only and HTTP/1.1 only, and takes a PROXY header from loopback alone
- [ ] A plain ingress, a `Terminate.Tls` ingress and a site `tcp` attachment on an HTTP service are handed to its listener with the client's address
- [ ] A configuration cached by the previous release still loads
- [ ] The proxy image accepts a configuration using all of this

## Forwarding fields (PRX#forwarding-fields)

- [ ] A direct request with none of the fields gets the proxy's own, with the service's port
- [ ] A direct request with any of them keeps exactly those it sent
- [ ] A client's forged fields are replaced at a plain ingress and at a `Terminate.Tls` one, whose scheme is `https`

## Traffic to the listener (INFRA)

- [ ] The service translation, a mount, a shell session's mount and an external mapping of an HTTP service all go to the listener, whether or not a pod runs
- [ ] The service's route goes by the proxy where it is an HTTP service
- [ ] Raw TCP and UDP services of the same app still go straight to their pods
- [ ] Rules naming a listener the proxy has not taken are withheld, and the previous rules stay
- [ ] A removed service's listener stays until rules without it are applied
- [ ] The proxy sees a mounting pod's own address, and a pod that does not mount the service cannot connect to its listener

## Site resources (SITE)

- [x] An `http` attachment to a service that is not an HTTP service, and a `udp` one to a service that is, are left out and raise `site_ingress_target_missing`
- [x] An attachment to a service that only redirects is served
- [x] The migration turns an `http2` attachment into `http`, keeping the older of two on one port

## Operator interface

- [ ] `/forwards/start` takes a service and a protocol, and is refused where no pod binds the service for it
- [ ] A forward ends when its service goes, stops carrying the protocol, or changes port
- [ ] The service listings and the describe output report each service's port

## Upgrades

- [x] An installed app whose stored definition no longer evaluates is held as it runs
- [x] A Postgres cluster whose stored definition no longer evaluates is given one built from its record
