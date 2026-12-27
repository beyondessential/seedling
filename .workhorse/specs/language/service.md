---
id: SVC
---

# Services

Applies to services: network endpoints that an [app](../overview.md#app) declares, or that an [operator](../overview.md#operator) supplies to it, through which its workloads and operators reach one another.

## Terminology

### Service port

The one port at which clients connect to a service.

### External service

A service an app declares by name and whose endpoint an operator supplies.

## Declaration

A script declares a service with these methods, each returning a `Service` [builder](overview.md#builder):

| method | declares | its service port |
| --- | --- | --- |
| `app.service(name: string, port: number)` | the named service | `port` |
| `app.service(name: string)` | the named service | [assigned](#assigned-ports) |
| `app.service(port: number)` | an [anonymous](app.md#anonymous-resources) service | `port` |
| `app.service()` | an anonymous service | assigned |

`port` follows the [port rules](overview.md#ports).

## Service ports

A service MUST have exactly one service port, fixed by the first call that names the service.
A later call that names the service without a port MUST return it with the port it has.
A later call that gives a port other than the one the service has MUST throw, in the [action context](app.md#action-context) as well.

`service.port()` MUST return the number of the service port, in the static context and the action context alike.

A [pod binding](pod.md#port-bindings) attaches the service port to a pod port, whose number MAY differ.
The service port carries both TCP and UDP, unless the service is an [HTTP service](http-service.md#http-service).

> [!NOTE]
> Software that listens on several ports has a service for each.
> A pod reaches everything it mounts at one hostname, so it sees no difference.

### Assigned ports

The runtime MUST assign a service port to every service whose script gives it none.
An assigned port MUST be from 49152 to 65535.
It MUST differ from every port recorded for a service of the same app, and from every other port assigned in the same evaluation, lifecycle operation or [shell session](../interface/shells.md#shell-session).
Where no such port is left, the call that declares the service MUST throw.

The runtime MUST record the port it assigns to a named service before the definition that declares the service takes effect.
For as long as the app is registered, every later evaluation for the app MUST assign that service the recorded port wherever the script gives it none, including after a definition that gave it a port or did not declare it.
An anonymous service's assigned port MUST stay the same for the lifetime of the service, including when its lifecycle operation is resumed.
An evaluation whose definition does not take effect, such as one for [change planning](../interface/params.md#change-planning) or a [definition check](../interface/client.md#definition-checks), MUST NOT record a port, and MAY assign any free port in the range to a service that has none recorded.

> [!NOTE]
> A service that only an ingress reaches needs no port in its script.
> A script that mounts a service with an assigned port reads the number with `port()` to tell the pod where to connect, so a number that changed would restart the pod.

> [!NOTE]
> An assigned port can equal one the script gives to another service, or to a Postgres database, and a pod that mounts both throws.
> A script avoids this by giving ports below 49152.

## Routing

Traffic reaches a service through a [mount](pod.md#service-mounts), an [ingress](ingress.md#declaration), or from the host, as [host infrastructure](../runtime/infrastructure.md#service-translation) admits it.

The runtime MUST serve TCP traffic for an [HTTP service](http-service.md#http-service) through the service's routes, as [HTTP service traffic](http-service.md#http-service-traffic) specifies.
These rules apply to the traffic of every other service:

- The runtime MUST deliver the traffic to a target bound to the service for the traffic's protocol, TCP or UDP.
- If the service has no target for that protocol, the runtime MUST drop or reject the traffic.
- Where the service has several targets for that protocol, the runtime MUST distribute traffic among them round-robin.

While the app's [desired state](../runtime/reconciliation.md#desired-state) holds a service `Unscheduled`, it has no target.

## Export

`service.exported()` and `service.exported(options: map)` are builder methods that MUST mark the service as exported.
`options` MAY hold `description`, a string describing the service to operators.

Only a named static service can be exported.
`exported` MUST throw when called on an anonymous service.

The runtime MUST list each exported service to operators, with its export description where it has one.

## External services

`app.external_service(name: string, port: number)` MUST declare the named external service with the service port `port`, and return an `ExternalService` for it.
`port` follows the [port rules](overview.md#ports).
In the static context, `app.external_service(name: string)` MUST throw unless an earlier call declared the external service.
A later call that gives a port other than the one the external service has MUST throw.

An `ExternalService` MUST offer the methods `port` and `description`, with the meanings they have on a `Service`.
A script MAY [mount](pod.md#service-mounts) an external service as it does any service.
Binding a pod to an external service throws, as [port bindings](pod.md#port-bindings) specifies.

> [!NOTE]
> An external service cannot be made an [HTTP service](http-service.md), so it takes no routes, redirects or proxy settings.
> What it reaches is the operator's to choose, and the declaring app cannot tell whether it speaks HTTP.
> Where it is mapped to another app's service, that service's own routes and settings apply.

The port of an external service is the one its app connects to, and is the script's to choose.
The runtime MUST route traffic for an external service to the service an operator has mapped to it:

| mapped to | the traffic reaches |
| --- | --- |
| another app's service | that service, whatever its own port number |
| a [site service](../runtime/site-resources.md#site-services) | the site service's endpoints whose service port has the external service's port number |

An external service with no mapping has no target.
Changes to the mapping are specified in [external service mappings](../runtime/site-resources.md#external-mappings).

In the action context, `app.external_service(name)` MUST return a reference to the static external service of that name, and MUST throw if there is none, as for every [named resource](app.md#named-resources).
The reference is immutable like every static resource, so `description` MUST throw on it.
The external services an app declares are therefore exactly those its static context declares.
