---
id: POD
---

# Pods

Applies to the BSL `Pod` interface: the builder methods and semantics every workload with its own network namespace shares.

## Borrowed terms

| term | meaning |
| --- | --- |
| identity token, audience | a token Canopy signs naming a machine or one of its applications, and the relying party it is for, per Canopy's [identity tokens](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/identity-tokens.md) (IDT) |

## Pod interface

`Pod` is an interface, and no value has the type `Pod`.
A pod has its own network namespace and holds one container.
Every type that implements `Pod` also implements [`Container`](container.md).
[Deployments](deployment.md) and [Jobs](job.md) implement `Pod`.
Every method in this spec is a [builder method](overview.md#builder-method) available on each type that implements `Pod`.

## Service mounts

`pod.mount(svc: ServicePort)` makes the [Service Port](service.md#service-ports) `svc` reachable from inside the pod.
The runtime MUST make a mounted Service Port reachable at the hostname `localmount`, on the Service Port's port number, as [pod service mounts](../runtime/infrastructure.md#mount-endpoint-addressing) specifies.
Mounting a Service Port whose port number matches a Service Port the pod already mounts MUST throw, and MUST leave the earlier mount as it was.

`pod.mount(db: PostgresDatabase)` mounts a Postgres database the same way, as [PGDB](postgres.md#mounting) specifies, and a Postgres database's port and a Service Port's port number are matched against each other.

## Identity tokens

`pod.canopy_oidc()` MUST declare that the pod may obtain Canopy identity tokens for its app, for any audience, from the [metadata endpoint](../runtime/metadata-endpoint.md#identity-tokens).
`pod.canopy_oidc(audiences: array)` MUST declare the same for only the audiences listed.
Calling `pod.canopy_oidc` again MUST replace the earlier declaration.
A pod that never calls it MUST NOT obtain identity tokens.

`pod.canopy_oidc` MUST throw when given anything other than an array, when given an empty array, or an array holding an element that is not a string or that is empty once leading and trailing whitespace is removed.
The runtime MUST hold each listed audience with its leading and trailing whitespace removed.

Evaluation of the definition MUST fail once the definition has evaluated, with an error naming the pod, where a pod declares identity tokens and the app declares no [Canopy type](app.md#canopy-type).
In the action context, `pod.canopy_oidc` MUST throw where the app's definition declares no Canopy type.

> [!NOTE]
> Canopy grants relying parties to an application as a whole, so a list narrows what one pod of the app may ask for below what the app is granted.
> A list that falls out of step with Canopy's grants only refuses more.

## Check reports

`pod.reports_checks()` MUST declare that the pod may report checks for its app to the [metadata endpoint](../runtime/metadata-endpoint.md#check-reports), and MUST return `pod`.
Calling `pod.reports_checks` again MUST leave the declaration as it is.
A pod that never calls it MUST NOT report checks.

Evaluation of the definition MUST fail once the definition has evaluated, with an error naming the pod, where a pod declares check reports and the app declares no [Canopy type](app.md#canopy-type).
In the action context, `pod.reports_checks` MUST throw where the app's definition declares no Canopy type.

> [!NOTE]
> What a pod reports reaches Canopy under its app's name, so the declaration keeps that to the pods the app's author chose, as declaring identity tokens does.
> Only checks about the app's [Canopy applications](app.md#resource-canopy-types) are kept, so an app with none would have every check set aside.

## Port bindings

A script binds a port of the pod to a service with these methods, where `port` is a [port number](overview.md#ports) inside the pod:

| method | binds `port` to | equivalent to |
| --- | --- | --- |
| `pod.http(port: number, svc: HttpServiceRoute)` | the [route](http-service.md#routes) `svc` | |
| `pod.http(port: number, svc: HttpService)` | the route `/` of `svc` | `http(port, svc.route("/"))` |
| `pod.tcp(port: number, svc: ServicePort)` | the Service Port `svc`, for TCP | |
| `pod.tcp(port: number, svc: Service)` | port `port` of `svc`, for TCP | `tcp(port, svc.port(port))` |
| `pod.udp(port: number, svc: ServicePort)` | the Service Port `svc`, for UDP | |
| `pod.udp(port: number, svc: Service)` | port `port` of `svc`, for UDP | `udp(port, svc.port(port))` |

The runtime MUST route traffic of the bound protocol arriving at the route or Service Port to `port` on the pod, and its replies back.

Binding a pod to a route declared as a redirect throws, as [redirect route constraints](http-service.md#redirect-route-constraints) specifies.
Binding a pod to a Service Port of an [external service](service.md#external-services) MUST throw.

> [!NOTE]
> The endpoint an operator maps is an external service's only target, so no pod of the app can become a backend the operator does not see.

## Start order

`pod.after(target)` orders the pod's starts after `target`, as [start order](gate.md#start-order) specifies.
