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

`/infra/status` takes no parameters and returns an object with these members.

| member | type | meaning |
| --- | --- | --- |
| `proxy` | string or null | `"running"` if at least one instance of the host's [reverse proxy](../runtime/proxy.md) is running, otherwise `"stopped"` |
| `resolver` | string or null | `"running"` if at least one instance of the host's [resolver](../runtime/resolver.md) is running, otherwise `"stopped"` |
| `nat64` | string or null | `"inactive"` if [NAT64](../runtime/nat64.md#active-nat64) is not active, otherwise `"running"` if the translator is [set up](../runtime/nat64.md#set-up-translator), otherwise `"stopped"` |

A member whose state the server cannot determine MUST be `null`, and MUST NOT be reported as `"stopped"`.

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

`/server/web-listeners` takes `addresses`, an array of the socket addresses the [web interface](../overview.md#web-interface)'s HTTP listener binds, each as a string, and returns `{}`.
The server MUST hold the addresses for as long as the connection that carried them stays open, replacing any it carried before, and MUST drop them when it closes.
The server MUST refuse the method from a client whose actor `kind` is not `web`, and MUST refuse an `addresses` member holding a value that is not a socket address.

> [!NOTE]
> The runtime finds the [console address](../runtime/host.md#console-address) from these, so a web interface that stops, or loses its connection, stops being linked to.

