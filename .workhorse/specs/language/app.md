---
id: APP
---

# The app global

Applies to the `app` variable, through which a [script](overview.md#script) declares an [app](../overview.md#app)'s [resources](overview.md#resource) and describes the app.

## Terminology

### Static context

Evaluation of a script outside every [action closure](action.md#action-closure) and every [validator](parameter.md#validators).

### Action context

Evaluation of a script inside an action closure, such as an action's closure or a [gate's body](gate.md#body).

### Validator context

Evaluation of a script inside a parameter's validator.

### Static resource

A resource declared in the static context.

### Dynamic resource

A resource created in the action context.

### Anonymous resource

A resource created without a name.

## The app variable

The runtime MUST make the global variable `app`, of type `App`, available throughout a script, at the top level and within every closure.
BSL MUST NOT offer a script any way to construct an `App`.

## Named resources

In the static context, a method of `app` that takes a resource's name, such as `app.deployment(name)`, MUST declare the named resource of that method's [resource type](overview.md#resource-type) and return a handle to it.
Calls that give the same resource type and name MUST return handles to the same resource.
A resource of one type MAY share its name with a resource of another type.

In the action context, the same method MUST return a reference to the static resource of that resource type and name, and MUST NOT declare a resource.
It MUST throw if no static resource of that resource type and name exists.
`app.external_volume` is the exception: in the action context it returns a dynamic external volume where no static one of that name exists, as [external volumes](volume.md#external-volumes) specifies.

## Static resource immutability

In the action context, calling a builder method of any resource type on a static resource MUST throw, whether the script obtained the handle within the closure or captured it from the static context.

In the action context, `http` and `ingress` on a static Service MUST throw.
The proxy setting methods `compress`, `balance`, `rate_limit`, `headers` and `redirect` MUST throw in the action context when called on an `HttpService` or `HttpServiceRoute` that views a static Service.
`service.port`, `httpService.port` and `httpService.route` MUST behave in the action context as they do in the static context.

## Validator immutability

In the [validator context](#validator-context), every method of `app` that declares a resource MUST throw, whether or not it is given a name.
Calling a builder method on any resource MUST throw, whether the script obtained the handle within the validator or captured it from the static context.
Calling any other method that changes the app, its parameters' schemas or its actions MUST throw.

## Anonymous resources

A script MAY create an anonymous resource only in the action context, by calling `app.deployment()`, `app.job()`, `app.service()` or `app.volume()` with no arguments.
Calling any of these with no arguments in the static context MUST throw.
An anonymous resource remains open to its builder methods for the rest of the lifecycle operation or [shell session](../interface/shells.md#shell-session) that created it.

## Dynamic resource lifetime

A dynamic resource MUST exist only for the lifecycle operation or shell session that created it.
The runtime MUST clean up every dynamic resource when that lifecycle operation or shell session ends.

## App description

`app.description(text: string)` MUST set a free-form, human-readable description of the app, and MUST return `app`.
An app MUST have no description until a script sets one.
Calling `app.description` again MUST replace the previous description.
`app.description` MUST throw when called in the action context.

The runtime MUST report the app's description to operators alongside its name.
The description MUST NOT affect how the runtime treats the app.

## Canopy type

`app.canopy_type(type: string)` MUST declare the Canopy application type of the app, such as `tamanu-central`, and MUST return `app`.
Calling `app.canopy_type` again MUST replace the previous type.
A definition that never calls it declares no Canopy type.
How the runtime reports an app with a Canopy type is specified in [CNR](../runtime/canopy-reporting.md), and how it publishes the app's hostnames in [CDNS](../runtime/canopy-dns.md).

A Canopy type MUST begin with a lowercase ASCII letter, and MUST consist of one or more segments of lowercase ASCII letters and digits joined by single hyphens, as the regular expression `^[a-z][a-z0-9]*(-[a-z0-9]+)*$` gives.
A Canopy type MUST NOT be `seedling`.
`app.canopy_type` MUST throw when given a value these rules refuse.

> [!NOTE]
> Canopy refuses a whole report when one application in it has a type Canopy does not accept, so a malformed type would stop the host's report for every app on it.
> `seedling` names the runtime's own account of itself to Canopy, which no app speaks for.

`app.canopy_type` MUST throw when called in the action context.

### Resource Canopy types

Every resource type other than [`PostgresDatabase`](postgres.md#builder-methods) MUST offer a `canopy_type(type: string)` builder method, which declares that the resource belongs to the Canopy application of `type` within its app, and returns the resource.
Calling `canopy_type` again on the same resource MUST replace the earlier declaration.
A resource that never calls it belongs to the app's own Canopy application, as does a resource that declares the app's own type.
`canopy_type` MUST accept and refuse a type as `app.canopy_type` does.

`collection.canopy_type(type: string)` MUST declare `type` on each resource the [collection](collection.md) holds when it is called, as each resource's own `canopy_type` does, and MUST return the collection.

> [!NOTE]
> A collection is resolved when it is used, so a resource declared after the call is not covered by it.

Evaluation of the definition MUST fail once the definition has evaluated, with an error naming the resource, where a resource declares a Canopy type and the app declares none.
`canopy_type` MUST throw when called on a resource in the action context, and `collection.canopy_type` MUST throw when called in the action context.

How the runtime reports the applications its resources make up is specified in [CNR](../runtime/canopy-reporting.md#applications).
Identity tokens, Canopy DNS names and Canopy certificates belong to the app's own Canopy application whatever type a resource declares, as [META](../runtime/metadata-endpoint.md#identity-tokens), [CDNS](../runtime/canopy-dns.md) and [TCAN](../runtime/tls/canopy.md) specify.

> [!NOTE]
> An app that runs a part Canopy knows as software of its own, such as the database server it keeps inside itself, declares that part's type on the resources that make it up, so Canopy grades and settles that part as it does the same software anywhere else.
