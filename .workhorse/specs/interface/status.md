---
id: STS
---

# Host status

Applies to the methods that report whether the [server](overview.md#server) is reachable, the overall state of its [host](../overview.md#host), and the host's facts and checks.

## Liveness

`/server/ping` takes no parameters and MUST return `{}`.
The server MUST answer it without consulting the container engine or any app's state, and it MUST NOT fail except when the transport does.

## Server status

`/server/status` takes no parameters and returns an object with these members.

| member | type | meaning |
| --- | --- | --- |
| `version` | string | the running Seedling version, a [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html) version |
| `hostname` | string | the host's name |
| `uptime_secs` | integer | the number of whole seconds since the daemon started |
| `spki_fingerprint` | string | the [fingerprint](transport.md#fingerprint) of the server's key |
| `secret_key` | string | the form the host's [secret key](../runtime/secrets.md#secret-key) is kept in: `"opted_out"` where the daemon was started with the opt-out from sealing, otherwise `"sealed"`, or `"unsealed"` where the host has no hardware key store |
| `apps_total` | integer or null | the number of registered apps |
| `apps_by_status` | object or null | for each [app status](apps.md#app-status) at least one app holds, the number of apps holding it, keyed by status |
| `active_operations` | integer or null | the number of lifecycle operations in progress; a queued operation is not in progress |
| `active_faults` | integer or null | the number of active [faults](../overview.md#fault) on the host |
| `active_shells` | integer or null | the number of open shell sessions |
| `active_forwards` | integer or null | the number of active port forwards |

The server MUST NOT perform any expensive computation to answer `/server/status`, such as consulting the container engine.
The server MUST NOT fail `/server/status` except when the transport does.
A member the server cannot determine MUST be `null`, and MUST NOT be reported as zero or as an empty object.

## Infrastructure status

`/infra/status` takes no parameters and returns an object with a member for each component of the host's infrastructure.

| member | component |
| --- | --- |
| `proxy` | the host's [reverse proxy](../runtime/proxy.md) |
| `resolver` | the host's [resolver](../runtime/resolver.md) |
| `nat64` | the [NAT64](../runtime/nat64.md) translator |
| `daemon` | the daemon |
| `web` | the [web interface](../overview.md#web-interface) |
| `mesh` | the [mesh process](../mesh/overview.md#mesh-process) |

Each component is an object with these members.

| member | type | meaning |
| --- | --- | --- |
| `state` | string or null | the component's state, as below |
| `software` | string | the name of the software the component runs: for `proxy`, `resolver` and `nat64`, as the [infrastructure software credits](../licensing.md#infrastructure-software-credits) give it, and for `daemon`, `web` and `mesh`, `"Seedling"` |
| `version` | string | the version of that software the runtime runs the component from, as the same credits give it, for `daemon` and `web`, the daemon's own version, and for `mesh`, the version installed |
| `image` | string or null | the reference of the image the runtime runs the component from, `null` for `daemon`, `web` and `mesh` |
| `instances` | array or null | the component's running instances, empty where it has none |

| `state` | meaning |
| --- | --- |
| `"running"` | an instance of the component is running, and for `nat64`, the translator is [set up](../runtime/nat64.md#set-up-translator) |
| `"upgrading"` | a [proxy upgrade](../runtime/proxy.md#proxy-upgrades) has started a replacement and not yet stopped the proxy it replaces |
| `"stopped"` | no instance of the component is running, or for `nat64`, the translator is not set up |
| `"inactive"` | for `nat64` only, NAT64 is not [active](../runtime/nat64.md#active-nat64) |
| `"disconnected"` | for `web` only, no web interface is connected to the server |

Each instance is an object with these members.

| member | type | meaning |
| --- | --- | --- |
| `name` | string or null | what tells the instance from another of its component, `null` for a component that never has two |
| `serving` | boolean or null | whether the component's traffic goes to the instance: false for a replacement proxy the runtime has not yet directed traffic to |
| `version` | string or null | the version of the software the instance runs |
| `image` | string or null | the reference of the image the instance runs, `null` for `daemon`, `web` and `mesh` |
| `started_at` | string or null | when the instance started, as an [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) timestamp |
| `replaced_libraries` | array of string or null | for `mesh`, the file names of the libraries the instance uses that have been [replaced since it started](../mesh/process.md#versions), empty where there are none, and `null` for every other component |

`web` MUST have one instance for each connected web interface, described as that web interface [reports itself](#web-interface-listeners).
Connections that carry the same report MUST be taken as one web interface's.

An instance MUST be given the version of the software the runtime recorded when it started the instance.
An instance with no version recorded that runs its component's image MUST be given the component's version.
The instance of `mesh` MUST be given the version the running mesh process [reports](../mesh/process.md#versions).

A member the server cannot determine MUST be `null`.
A state that cannot be determined MUST NOT be reported as `"stopped"`, nor instances or replaced libraries that cannot be determined as an empty array.

> [!NOTE]
> An image's tag is not read for a version, since a tag may carry more than the version.
> The version recorded with an instance is the one the runtime started it for, so an instance left running from another image during an upgrade still names its own.
> An instance with no version recorded that runs another image names none, and its `version` is then `null`.
> The mesh process [outlives an upgrade](../mesh/overview.md#mesh-process-lifetime) of the daemon, so its instance can be of an older version than its component.

## Host checks

`/server/host` takes no parameters and returns the [host facts](../runtime/host.md#host-facts) and [host checks](../runtime/host.md#host-checks) as the runtime last determined them, whether or not the host is enrolled in Canopy.

| member | type | meaning |
| --- | --- | --- |
| `checked_at` | string or null | when the latest report tick's host checks finished, which is when the last of them finished or reached its bound, as an [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) timestamp, `null` before they first have |
| `facts` | object | the host facts, as the host report carries them, empty before they are first determined |
| `checks` | array | the host checks, each as the host report carries it, empty before they first have run |

The server MUST answer from the results the runtime holds, and MUST NOT run a check to answer.

> [!NOTE]
> `facts` and `checks` keep the host report's own member names, camelCase for the facts and snake_case for the checks' detail members, rather than this interface's.
> They are the members Canopy receives, so one reading of them serves both.

## Web interface listeners

`/server/web-listeners` takes these parameters and returns `{}`.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `addresses` | array of string | yes | the socket addresses the [web interface](../overview.md#web-interface)'s HTTP listener binds |
| `version` | string | yes | the web interface's Seedling version |
| `started_at` | string | yes | when the web interface started, as an RFC 3339 timestamp |

The server MUST hold what it is given for as long as the connection that carried it stays open, replacing any that connection carried before, and MUST drop it when the connection closes.
The server MUST refuse the method from a client whose actor `kind` is not `web`, and MUST refuse an `addresses` member holding a value that is not a socket address.

> [!NOTE]
> The runtime finds the [console address](../runtime/host.md#console-address) from these, so a web interface that stops, or loses its connection, stops being linked to.

