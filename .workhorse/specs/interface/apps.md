---
id: APPS
---

# App management

Applies to the methods by which operators register, inspect, update, uninstall and remove [apps](../overview.md#app), and retrieve their definitions and history.

## Borrowed terms

| term | meaning |
| --- | --- |
| timestamp | a date and time in the `date-time` format of [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) section 5.6, in UTC |

## Terminology

### App status

The single summary state the server reports for a registered app.

## Registration

`/apps/create` registers an app.
Its parameters are `app`, the app's name, and the members of a [definition source](definitions.md#definition-sources).

The server MUST refuse the request with `requirements_invalid` if `app` breaks the [naming rules](../language/overview.md#names), is a [reserved name](../runtime/identity.md#reserved-names), or names an app already registered.
The server MUST refuse a definition that cannot be fetched, breaks the bundle rules, or does not support the running Seedling version, with the error [definitions](definitions.md) gives for it.

Otherwise the server MUST register the app in the `NotInstalled` [install phase](../overview.md#install-phase), with the [generation](../overview.md#generation) 1, recorded with a `register` [history entry](#generation-history), and MUST emit an `AppRegistered` [event](events.md#app-events).
The result is `{ "generation": 1 }`.

The server MUST register an app whose definition fails to parse or evaluate.
Unless the evaluation [awaits a parameter](../language/parameter.md#awaiting-a-parameter), the server MUST file a [`script_error`](../runtime/faults.md#app-faults) fault against it, or an [`evaluation_runaway`](../runtime/faults.md#app-faults) fault where the evaluation fails at the [evaluation time limit](../runtime/engine-limits.md#measuring-evaluation-time).

A registration that fails for any reason MUST leave nothing observable behind.
The app MUST NOT appear in listings, MUST NOT reappear after the daemon restarts, and a later registration under the same name MUST NOT be refused as a duplicate.

## Persistence

The runtime MUST store every registered app, with each of its definitions and their [definition provenance](definitions.md#provenance-reporting), durably, and MUST load them again when the daemon starts.
If a stored definition fails to evaluate when it is loaded, other than by awaiting a parameter while the app is `NotInstalled`, the runtime MUST file a `script_error` fault against the app, or an [`evaluation_runaway`](../runtime/faults.md#app-faults) fault where the evaluation fails at the [evaluation time limit](../runtime/engine-limits.md#measuring-evaluation-time).

### Unreadable records

An app has an unreadable record when a record it needs in order to be evaluated cannot be read as it is loaded: its definition, the [provenance](definitions.md#provenance-reporting) of that definition, its stored [parameter values](params.md#parameter-storage), its [seed](../runtime/secrets.md#app-seeds), or the [ports assigned](../language/service.md#assigned-ports) to its services.
It also has one when what its definition is allotted cannot be read or recorded as it is loaded.

The runtime MUST keep such an app registered, and MUST report it as failing to evaluate, with what could not be read as the failure.
The runtime MUST NOT evaluate its definition, and MUST NOT evaluate anything in place of a definition it could not read.
What such an app declares is unknown: the runtime MUST NOT report, or act on, an app with an unreadable record as declaring nothing.
The server MUST refuse with `internal` a request that names a resource of such an app for the runtime to act on, rather than answering that the app does not declare it.
A [plan](params.md#change-planning) for such an app MUST report no difference between resources, and MUST report as an error that nothing was compared.
The runtime MUST try to read the records again when it next loads the app, and MUST take an app whose records it then reads as it takes any other.

> [!NOTE]
> Leaving the app out of the registry instead would make it read as deleted everywhere the runtime compares what is declared against what is running.

## Generations

Every registered app has a current generation.
The runtime MUST bump it on each successful `/apps/update`, and on each [parameter change](params.md#parameter-changes) that is not a no-op.
The runtime MUST keep each generation's definition and parameter changes durably for as long as the app is registered, as [generation history](../runtime/generation.md#history-entries) specifies.

## Update

`/apps/update` replaces an app's definition, and MAY change parameters in the same step.

| parameter | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | yes | the app's name |
| `script`, `bundle`, `reference`, `origin` | | | the new definition, as [definition sources](definitions.md#definition-sources) specifies |
| `params` | object | no | parameter changes, in the form of `params` in [parameter changes](params.md#parameter-changes) |

The result is `{ "generation": <integer> }`, as for a [parameter change](params.md#parameter-changes).

The server MUST refuse the request with `requirements_invalid` if it carries a `params` that a [parameter change](params.md#parameter-changes) would refuse with `requirements_invalid`.
It MUST refuse it with `not_found` if the app is not registered.
It MUST refuse it with `operation_in_progress` if another change to the app is being applied.

The server MUST evaluate the new definition with the [proposed values](params.md#proposed-values), then validate those values against it.
A new definition whose evaluation [awaits a parameter](../language/parameter.md#awaiting-a-parameter) does not count as failing to evaluate for this request: for an app that is `NotInstalled`, validation uses its [provisional declarations](../language/parameter.md#provisional-declarations), and for any other app, validation rejects the awaited parameter, as [parameter validation](params.md#validation) specifies.
A member of `params` that gives a parameter's stored value, or `null` or an empty string for a parameter with no stored value, changes nothing.

If the definition cannot be fetched, breaks the bundle rules, does not support the running Seedling version, fails to parse or evaluate, or fails validation, the server MUST refuse the request with the matching error and MUST leave everything observable as it was.
It MUST store no bundle and no parameter value, MUST NOT bump the generation, MUST NOT file or clear any fault, and the app MUST keep running its existing [resource graph](../overview.md#resource-graph).
Every piece of state derived from the definition MUST stay as it was, so that a refused update cannot be told apart from one never submitted.

> [!NOTE]
> State derived from the definition includes held volume data, clamped scaling decisions, port forwards to the app's services, and action schedules.

On success the server MUST record the new definition and the parameter changes together in a single generation bump, with a `script_update` history entry.
It MUST then emit an `AppUpdated` [event](events.md#app-events).

An update that moves the key of one of the app's [gates](../language/gate.md) leaves it unsatisfied, and the runtime runs it as [gate runs](../runtime/gates.md) specify.

## Uninstall

`/apps/uninstall` tears down every resource of an installed app, as [ACI](actions.md#uninstall) specifies.

## Removal

`/apps/remove` takes an `app` parameter and removes a registered app that is not installed.

The server MUST refuse the request with `not_found` if the app is not registered.
It MUST refuse it with `operation_in_progress` if a lifecycle operation is running or queued for the app, a change to it is being applied, a [shell session](shells.md#shell-session) on it is open or its [dynamic resources](../runtime/operations.md#shell-sessions) are still being torn down, or a [check](../runtime/gates.md#checks) of one of its gates is running or its Job is still being torn down.
It MUST refuse it with `requirements_invalid` if the app is installed or uninstalling, with a `message` saying which.

On success the server MUST discard the app's state as [deregistration](../runtime/app-teardown.md#deregistration) requires, MUST remove the app, and MUST emit an `AppDeregistered` event.
The result is `{}`.

## Listing

`/apps/list` takes no parameters and returns an array with one object per registered app.

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the app's name |
| `status` | string | the app's [app status](#status-derivation) |
| `action_name` | string | present only when `status` is `operating` and the running operation is not a gate run: the name of the action it runs |
| `gate` | string | present only when `status` is `operating` and the running operation is a [gate run](../runtime/gates.md): the gate's name |
| `fault_count` | integer | the number of active faults filed against the app |
| `priority` | string | the app's [app priority](app-control.md#app-priority) |
| `has_stopped_resources` | boolean | whether any of the app's resources is [stopped](app-control.md#resource-stop) |
| `description` | string or null | the [app description](../language/app.md#app-description) its definition declares |
| `canopy_applications` | array | the app's [Canopy applications](../runtime/canopy-reporting.md#canopy-applications-of-an-app), the one of the app's own type first and the rest in ascending order of type, each an object with `type`, its type, and `status`, its [application status](../runtime/canopy-reporting.md#application-health); empty where the app does not rely on Canopy |

If the server cannot read the state any member reports, it MUST refuse the request with `internal`.

## Status derivation

An app's status is the first of these that applies:

1. `uninstalling`: the app is being torn down after an uninstall.
2. `operating`: the lifecycle operation running on the host is one of the app's; a queued operation does not count.
3. `awaiting_params`: the app is not installed, and its [latest evaluation](../language/parameter.md#awaiting-a-parameter) [awaits a parameter](../language/parameter.md#awaiting-a-parameter).
4. `not_installed`: the app is not installed.
5. `faulted`: at least one active [withholding fault](../runtime/faults.md#withholding-faults) is filed against the app.
6. `installing`: the app is installed and not yet [set up](../runtime/gates.md#set-up).
7. `degraded`: at least one active fault is filed against the app, or at least one of the app's resources is not at its desired [lifecycle state](../overview.md#lifecycle-state).
8. `running`: none of the above.

A resource's desired lifecycle state is `Ready`, except that a [stopped](app-control.md#resource-stop) resource, a resource a gate [holds](../runtime/reconciliation.md#gate-holds), and a deployment whose effective scale is zero, are desired at `Unscheduled`.
The Job of a gate's [check](../language/gate.md#check) is always at its desired state.

A resource desired at `Ready` is at its desired state when at least one of its instances is `Ready` and none is `Pending`, `Scheduled` or `Running`.
A resource desired at `Unscheduled` is at its desired state when none of its instances is `Pending`, `Scheduled`, `Running` or `Ready`.
A job is at its desired state when none of its instances is `Pending`, `Scheduled` or `Running`, none has run and failed, and at least one is `Ready` or has run and succeeded, success being judged as [ensured termination](../language/rt.md#termination) judges it.
An instance that is `Terminating`, `Terminated` or `Unscheduled` otherwise counts neither for nor against its resource.
A resource kind without a lifecycle state, such as an external service, is always at its desired state.

If the server cannot read the faults, stops, gate holds, setup record, scaling decisions or observations an app's status rests on, it MUST NOT report a status for the app.

## Description

`/apps/show` takes an `app` parameter and describes that app.
The server MUST refuse it with `not_found` if the app is not registered.

| member | type | meaning |
| --- | --- | --- |
| `status` | string | the app's [app status](#status-derivation) |
| `generation` | integer | the app's current generation |
| `definition` | object | the [definition provenance](definitions.md#provenance-reporting) of the current definition, or `{ "kind": "unreadable", "error": <string> }` where the app's definition is an [unreadable record](#unreadable-records), `error` saying what could not be read |
| `description` | string or null | the app description its definition declares |
| `canopy_type` | string or null | the [Canopy application type](../language/app.md#canopy-type) its definition declares |
| `canopy_applications` | array | as in [listing](#listing) |
| `priority` | string | the app's [app priority](app-control.md#app-priority) |
| `faults` | array | the [fault records](faults.md#fault-records) of the app's active faults that concern no resource, such as a script error |
| `resources` | array | the app's declared [resources](#resources) |
| `dynamic_resources` | array | the [dynamic resources](#dynamic-resources) its lifecycle operations and shell sessions created |
| `stopped_resources` | array | the app's stopped resources, as [resource stop](app-control.md#resource-stop) specifies |
| `params` | array | the app's declared [parameters](#parameters) |
| `awaiting_param` | string or null | while `status` is `awaiting_params`, the name of the parameter the evaluation awaits, and `null` otherwise |
| `unknown_params` | array | its [unknown parameters](params.md#unknown-parameter) |
| `actions` | array | its [actions](#actions) |
| `gates` | array | its [gates](#gates) |
| `backups` | array | its declared [app backups](../language/backup.md), each `{ "type": <string>, "volumes": [<string>, ...], "external_volumes": [<string>, ...] }`, the backup type and the names of the volumes and external volumes it covers, ordered by type |
| `current_operation` | object | present only while an operation runs for the app, as [current operation](#current-operation) specifies |

If the server cannot read the state a member reports, it MUST refuse the request with `internal`, rather than report the member empty, absent or `null`, except where a member's description gives it a value for that case.
Where the app has an [unreadable record](#unreadable-records), what it declares is unknown, and the server MUST report every member drawn from its declarations, `params` and `unknown_params` among them, as empty or `null`, the `definition` member saying what could not be read.

### Resources

Each entry of `resources` has these members.

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the resource's name |
| `type` | string | the resource's [type name](wire.md#resource-type-names) |
| `def` | object | the resource's declared configuration, below |
| `instances` | array | the resource's instances, below |
| `faults` | array | the fault records of the active faults concerning the resource |
| `canopy_type` | string or null | the [Canopy type](../language/app.md#resource-canopy-types) the resource declares, or `null` where it belongs to the app's own Canopy application |
| `stopped` | boolean | whether the resource is stopped |
| `held_by` | array of strings | in ascending order, the names of the gates whose [holds](../runtime/reconciliation.md#gate-holds) keep the resource stopped |
| `waiting_on` | array | for a Deployment or Job, what its starts wait on, as below |
| `scale` | object | for a deployment only, as [scaling](app-control.md#scaling) specifies |
| `priority` | string | for a deployment only, as [app priority](app-control.md#app-priority) specifies |
| `export` | object | for an exported volume only: `{ "exported": true }`, with a `description` member where the export declares one |

`waiting_on` lists each [target](../language/gate.md#start-order) the resource's starts wait on that is not ready, as `{ "kind": "gate" | "deployment" | "job", "name": <string> }`.
It also lists each satisfied gate the resource is ordered directly after whose [check](../runtime/gates.md#checks) must pass before the resource starts, as `{ "kind": "check", "name": <the gate's name> }`.
A satisfied gate is never listed with the kind `gate`.

The server MUST report `instances` empty for an app whose status is `not_installed` or `awaiting_params`.

Each instance has these members.

| member | type | meaning |
| --- | --- | --- |
| `id` | string | the instance's identity, in hexadecimal |
| `display_name` | string | the instance's name, for a person to read |
| `lifecycle` | string | its lifecycle state: `Pending`, `Scheduled`, `Running`, `Ready`, `Terminating`, `Terminated` or `Unscheduled` |
| `transition_time` | string or null | the timestamp at which it entered that state |
| `restarts` | object or null | a summary of its [restart history](faults.md#restart-records), or `null` where it has none or has no container |
| `health` | string or null | its health check state: `starting`, `passing` or `failing`, as below |

`restarts` has the members `recent`, the number of recovery restarts within the current [rate window](faults.md#crash-loop-settings); `window_secs`, that window's length in seconds; `total`, the number of retained restart records; and `last_at`, `last_exit_code` and `last_exit_kind`, describing the most recent record.

`health` reports the state of the [health check](../language/deployment.md#health-checks) of a Deployment instance whose Deployment declares one.
It is `failing` once the check has failed `retries` consecutive times outside its `start_period`, until the check next passes.
Otherwise it is `passing` once a check has passed since the instance's container started, and `starting` before then.
`health` MUST be `null` for an instance of any other resource, for an instance with no running container, and for an instance whose health check has not been observed since its container started.
Whenever an instance's `health` changes, the runtime MUST emit an `InstanceHealthChanged` [event](events.md#fault-and-resource-events).

`def` has a `kind` member, and the other members its kind gives.

| kind | members |
| --- | --- |
| `service` | `port` (integer, the [service port](../language/service.md#service-ports), given or assigned), `http` (boolean), `exported` (boolean), `export_description` (string or null), `description` (string or null), and the [proxy settings](#proxy-settings) `balance` and `routes` |
| `ingress` | `service` (string), `hostname` (string), `port` (integer), `tls` (boolean), `dtls` (boolean), `http_terminate` (`"http1"` or null), `redirect` (`{ "port": <integer>, "code": <integer> }` or null), `description` (string or null) |
| `deployment` | `container`, `pod`, `scale` (`{ "low": <integer>, "high": <integer> }`), `on_update` (`"rolling"` or `"replace"`), `on_terminate` (`"recreate"`), `priority` (string), `description` (string or null) |
| `job` | `container`, `pod`, `deadline` (seconds, or null), `description` (string or null) |
| `volume` | `readonly` (boolean), `tmpfs` (boolean), `owner` (`{ "uid": <integer>, "gid": <integer> }`, the volume's [owner](../language/volume.md#ownership)), `writes` (object of path to contents, or to `null` for a [redacted](#redacted-values) write), `exported` (boolean), `export_description` (string or null), `description` (string or null) |
| `external_volume` | `description` (string or null) |
| `external_service` | `port` (integer), `description` (string or null) |
| `postgres_database` | `min_major` (integer), `connections` (`{ "min": <integer>, "max": <integer> }`, the [connection bounds](../language/postgres.md#builder-methods) it takes, declared or default), `port` (integer), `extensions` (array of strings), `roles` (array of strings, the additional roles' declared names), `description` (string or null) |

A `container` object has these members.

| member | type | meaning |
| --- | --- | --- |
| `image` | string or null | the image reference |
| `command`, `args` | array or null | the entrypoint and its arguments, each a string, or `null` where [redacted](#redacted-values) |
| `env` | object | each environment variable's name and value, or `null` for a [redacted](#redacted-values) value |
| `volume_mounts` | object | for each mount path, `{ "kind": "volume", "name": <string or null> }` or `{ "kind": "external_volume", "name": <string> }` |
| `on_exit` | string | `"default"`, `"restart"`, `"terminate"` or `"restart_on_failure"` |
| `memory` | integer or null | the memory limit, in bytes |
| `cpus` | number or null | the CPU limit |
| `extra_caps` | array of strings | added capabilities |
| `writable_rootfs` | boolean | whether the root filesystem is writable |
| `pids_limit` | integer or null | the process limit |
| `workdir`, `user` | string or null | the working directory and user |
| `healthcheck` | object or null | `kind` (`"command"`), `cmd` (array, each element a string or `null` where [redacted](#redacted-values)), `interval_secs`, `timeout_secs`, `retries`, `start_period_secs`, and `on_failure` (`"replace"` or `"monitor"`) |
| `stop_signal` | string or null | the stop signal |
| `stop_timeout_secs` | integer or null | the stop timeout |

`on_exit` MUST be `"default"` when the definition sets no [exit strategy](../language/container.md#exit-strategy) for the container.

A `pod` object has the members `service_mounts`, each `"<service>:<port>"`; `postgres_mounts`, each `"<database>:<port>"`; `http_bindings`, each `"<pod port> -> <service> <prefix>"`; and `tcp_bindings` and `udp_bindings`, each `"<pod port> -> <service>"`.
Each is an array of strings in ascending order.

### Redacted values

The server MUST report as `null` each string in `def` that contains a [sensitive value](../runtime/secrets.md#sensitive-value), whatever type the tables above give it.
This covers an environment variable's value, a declared file write's contents, and each element of a container's `command`, `args` and health check `cmd`, as well as every other string member.
A declared file write whose bytes contain a sensitive value MUST be reported as `null`, whether or not its contents are reported as text.
A member's name that contains a sensitive value, such as a declared file write's path, MUST be reported with each occurrence masked as [withheld values](../runtime/secrets.md#withheld-values) specifies for free text.
The server MUST likewise report as `null` each description and each parameter's `default_value` that `/apps/list` or `/apps/show` reports anywhere else, including in `dynamic_resources`, `params` and `actions`, where it contains a sensitive value.
The server MUST match them against the app's sensitive values as [matching](../runtime/secrets.md#matching) specifies.

### Proxy settings

A service's `balance` and `routes` report the proxy settings in force on it, after the [resolution](../language/http-service.md#resolution) of route-level settings against service-level ones.
The server MUST report every setting resolved, so that a setting the app declared at neither level is reported at its default rather than as `null` or absent.

`balance` reports the service-wide balancing policy, which governs every backend pool the service is served through.
It is an object with members `policy` (string), `try_duration` and `interval`, both in seconds.

`routes` is `null` for a service without HTTP.
Otherwise it holds one entry per HTTP route the service is served through, in ascending order of prefix, each reporting the settings that route resolved to.
A service that declares no route MUST report one route with the prefix `/`, so that `routes` is never empty for an HTTP service.

| member | type | meaning |
| --- | --- | --- |
| `prefix` | string | the route's path prefix |
| `served` | boolean | whether the proxy is told to serve the route |
| `compress` | object or null | `null` when compression is off for the route; otherwise `encodings` (array of strings), `minimum_length` (integer) and `content_types` (array of strings) |
| `balance` | object | as the service's `balance` |
| `rate_limit` | object or null | `null` when the route is not rate limited; otherwise `max_events` (integer), `window` (seconds) and `shared` (boolean) |
| `headers` | object | `request` and `response`, each with `replace` and `add` (objects of header name to array of values) and `remove` (array of header names) |
| `redirect` | object or null | `null` for a route proxied to a pod; otherwise `to` (string) and `code` (integer), describing a [route redirect](../language/http-service.md#route-redirects) |

A route is `served` when a pod binds its prefix, or when it is a redirect.

`shared` MUST be true when the rate limit was declared on the service, so that the route counts against a budget common to every route inheriting it.

The server MUST report every header value as an array, whichever form the app declared it in.
A direction with no operations MUST report its three members empty, not `null`.
Header operations resolve per header name, so a route reports the operations in force on it whether the route or the service declared them.

A redirect's `to` is the target as the app declared it, with the parts of the request that carry over still written as tokens.
A redirect route MUST report `compress` and `rate_limit` as `null` and its request header operations empty.
Its response header operations MUST NOT include `Location`, which the redirect sets itself.
Its `balance` is the service's.

> [!NOTE]
> A declared prefix that no pod binds reports its settings without carrying them.
> Requests under it are answered by whichever served prefix matches, under that route's settings, or with status 404 where none does, so a rate limit on an unserved route is not in force.

### Dynamic resources

A dynamic resource is one a lifecycle operation's action closure or a [shell session](shells.md#shell-session)'s closure created, rather than one the definition declares.
The server MUST report dynamic resources only for an app whose status is neither `not_installed` nor `awaiting_params`.

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the resource's name, or its instance's display name where it is anonymous |
| `type` | string | as for a declared resource |
| `anonymous` | boolean | whether the closure created it without a name |
| `operation_id` | string or null | the operation that created it, or `null` where a shell session did |
| `session_id` | string or null | the `session_id` of the shell session that created it, or `null` where an operation did |
| `description` | string or null | the [description](../language/overview.md#descriptions) the closure gave it |
| `instances` | array | its single instance, with the members of a declared resource's instance except `restarts` |
| `faults` | array | the fault records of the active faults concerning its instance |

### Parameters

Each entry of `params` has these members.

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the parameter's name |
| `kind` | string | the name of its [kind](../language/action.md#param-kinds) |
| `range` | object or null | for an `integer` or `quantity` kind given a `range`, `{ "min": <integer or null>, "max": <integer or null> }`, its least and greatest accepted values or `null` as the rule below gives; for a `duration` kind given a `min` or a `max`, `{ "min": <string or null>, "max": <string or null> }`, each bound in its [text form](../language/duration.md#text-of-a-duration) or `null` where the kind gives none; and `null` otherwise |
| `options` | array of strings or null | for a `choice` kind, its options in the order the script declared them, and `null` otherwise |
| `family` | integer or null | for an `ip-address`, `ip-subnet` or `ip-range` kind given a `family`, `4` or `6`, and `null` otherwise |
| `precision` | string or null | for a `duration` kind given a `precision`, its designator, and `null` otherwise |
| `required` | boolean | whether the parameter is required |
| `description` | string or null | its description |
| `default_value` | string or null | its default value, or `null` where it is secret |
| `secret` | boolean | its effective [secret flag](../language/parameter.md#secret-parameters) |
| `is_set` | boolean | whether it has a stored value |
| `value` | string or null | its stored value, or `null` where it is unset, secret or withheld |

In an `integer` or `quantity` kind's `range`, `min` MUST be `null` where the range starts at the smallest signed 64-bit integer, and `max` MUST be `null` where it ends at the largest, whether that end is inclusive or exclusive.

> [!NOTE]
> Many JSON clients hold numbers as double-precision floats, which represent integers exactly only up to 2^53 in magnitude, so a bound beyond that may be read imprecisely.

When a parameter's effective secret flag is true, its `value` and `default_value` MUST be `null` whether or not either is set.
A parameter's `value` MUST also be `null` where it contains a [sensitive value](../runtime/secrets.md#sensitive-value) of the app, matched as [matching](../runtime/secrets.md#matching) specifies.
A client MUST use `is_set` to tell an unset parameter from a withheld one.

Each entry of `unknown_params` has the members `name` and `value`.
`value` MUST be `null` for a value held in secret storage, and for one that contains a sensitive value of the app.
An unknown parameter's value has no effect until the definition declares the parameter.

### Actions

Each entry of `actions` has these members.

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the action's name |
| `description` | string or null | its description |
| `kind` | string | `action` or `shell` |
| `params` | object | for each parameter its schema declares, `{ "kind", "range", "options", "family", "precision", "required", "description", "default_value", "secret" }` as in `params` above |
| `schedules` | array | one `{ "cronexpr", "last_fired_at", "next_fire_at" }` for each [schedule](../language/action.md#scheduled-actions) attached to the action |

Shells have no schedules.

`last_fired_at` is the timestamp at which the runtime last fired the schedule, or `null` if it has never fired.
`next_fire_at` is the timestamp at which the schedule is next due, computed from `last_fired_at` or, where that is `null`, from the current time.
`next_fire_at` MUST be `null` only when the schedule's expression cannot be evaluated.

### Gates

Each entry of `gates` has these members, in the order the script declared the gates.

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the gate's name |
| `state` | string | `satisfied`, `unsatisfied`, `running`, `paused` or `undetermined`, as below |
| `last_success_generation` | integer or null | the generation of the gate's [last success](../language/gate.md#last-success), or `null` where it has none |
| `holds_exclusive` | boolean | whether the gate [holds](../runtime/reconciliation.md#gate-holds) its exclusive selection stopped |
| `next_run_at` | string or null | for an unsatisfied gate whose last run failed, when the runtime next [runs it](../runtime/gates.md#retries); `null` otherwise |
| `after` | array | its [targets](../language/gate.md#start-order), each `{ "kind": "gate" \| "deployment" \| "job", "name": <string> }` |

A gate is `running` while a run of it is in progress, and `paused` while it is [paused](../runtime/gates.md#pauses).
Otherwise its `state` is the [gate state](../runtime/gates.md#gate-state) the runtime last determined.

### Current operation

`current_operation` MUST be present when the app's status is `operating`, and absent otherwise.
An app being uninstalled has no operation to report.

| member | type | meaning |
| --- | --- | --- |
| `action_name` | string | for an operation other than a gate run, the name of the action it runs |
| `gate` | string | for a gate run, the gate's name |
| `barrier` | object or null | the barrier the operation is waiting on, or `null` while its closure runs |
| `generation` | integer | the operation's [operation generation](../runtime/operations.md#operation-generation) |

`barrier` MUST describe the earliest unsatisfied barrier recorded in the operation's action log.
It MUST be `null` while the closure runs between barriers.

| member | type | meaning |
| --- | --- | --- |
| `resources` | array of strings | the display names of the resources the barrier awaits |
| `required_state` | string | the lifecycle state it awaits, such as `Ready` or `Terminated` |
| `deadline_secs` | integer or null | its deadline in seconds, or `null` for a barrier [without one](../language/rt.md#barriers) |
| `elapsed_secs` | integer | the seconds since the barrier first suspended the operation |

`elapsed_secs` MUST be measured from the time the barrier record holds, so that it counts across daemon restarts.

## Definition retrieval

`/apps/script` returns an app's script.

| parameter | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | yes | the app's name |
| `generation` | integer | no | the generation whose script to return; the current generation when absent |

The result has the members `script`, the app's script [formed](../language/bundle.md#script-formation) from that generation's definition; `files`, the bundle paths of its script files in order; and `generation`.
The server MUST refuse the request with `not_found` if the app is not registered or has no such generation, and with `bundle_invalid` if the definition's script files break the bundle rules.

`/apps/bundle` takes the same parameters and returns an app's whole definition bundle.
The result has the members `generation`; `provenance`, the definition provenance; and `bundle`, in the form of a pushed `bundle` [definition source](definitions.md#definition-sources).
Every generation's bundle MUST remain retrievable for as long as the app is registered.

## Generation history

`/apps/generations` lists entries of an app's generation history, newest first.

| parameter | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | yes | the app's name |
| `limit` | integer | no | the most entries to return: 50 when absent, and clamped to the range 1 to 200 |
| `before` | integer | no | return only entries whose generation is less than this |

The server MUST refuse the request with `not_found` if the app is not registered.

| member | type | meaning |
| --- | --- | --- |
| `generation` | integer | the generation |
| `timestamp` | string | the timestamp of the change |
| `kind` | string | `register`, `script_update` or `param_change` |
| `definition` | object | present for `register` and `script_update`: the definition provenance of the definition the generation installed |
| `params` | array | present for `param_change`, and for a `script_update` that changed parameters: one entry per parameter whose stored value the change moved, in ascending order of name |
| `script_changed` | boolean | true for `register` and `script_update`, false otherwise |

Each entry of `params` has these members.

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the parameter's name |
| `previous_value` | string or null | present when `redacted` is not: the value before the change, or `null` where the parameter was unset |
| `new_value` | string or null | present when `redacted` is not: the value after the change, or `null` where the change unset it |
| `redacted` | boolean | present, and true, when the values are withheld |

The server MUST withhold both values of an entry whose parameter is secret under the current definition, or either of whose values was [protected](../runtime/secrets.md#storage) when the change was recorded or contains a [sensitive value](../runtime/secrets.md#sensitive-value) of the app.
While the app has an [unreadable record](#unreadable-records), which parameters are secret under the current definition is unknown, and the server MUST withhold both values of every entry.

## Reported checks

`/apps/checks` takes an `app` parameter and describes the checks the app's pods [report](../runtime/metadata-endpoint.md#check-reports).
The server MUST refuse it with `not_found` if the app is not registered.

| member | type | meaning |
| --- | --- | --- |
| `applications` | array | the app's Canopy applications, ordered as in [listing](#listing), each as below |
| `reporters` | array | each pod whose declaration in the current definition [declares check reports](../language/pod.md#check-reports), and each other pod whose report the runtime still holds, as below |

Each entry of `applications` has these members.

| member | type | meaning |
| --- | --- | --- |
| `type` | string | the application's type |
| `key` | string | the application's [key](../runtime/canopy-reporting.md#applications) |
| `status` | string | the application's [status](../runtime/canopy-reporting.md#application-health) |
| `checks` | array | the reported checks the runtime sends in the application, ordered by source and then by name, each as below |

Each reported check has these members.

| member | type | meaning |
| --- | --- | --- |
| `source` | string | the check source it is reported under |
| `check` | string | its bare name |
| `result` | string | present for a check with a single result: its result, `broken` where its report has expired |
| `instances` | object | present for a check graded across instances whose report has not expired: its instances as reported |
| `detail` | object | its detail as reported, or as the runtime sends it where its report has expired |
| `pod` | object | the [reporter](#reporters) whose report holds it, as its `type` and `name` |
| `reported_at` | string | the [timestamp](#borrowed-terms) at which the runtime accepted that report |
| `expired` | boolean | whether that report has [expired](../runtime/metadata-endpoint.md#report-lifetime) |

### Reporters

Each entry of `reporters` has these members.

| member | type | meaning |
| --- | --- | --- |
| `type` | string | the pod's resource [type name](wire.md#resource-type-names) |
| `name` | string | the pod's name, or its instance's [display name](../runtime/identity.md#display-name) where it is an anonymous job |
| `anonymous` | boolean | whether the pod is an anonymous job |
| `declared` | boolean | whether the pod [declares check reports](../runtime/metadata-endpoint.md#governing-declaration) under the declaration that governs it |
| `reported_at` | string or null | the timestamp at which the runtime accepted the pod's report, or `null` where it holds none |
| `expires_at` | string or null | the timestamp at which that report expires, or `null` where it holds none |

If the server cannot read the state any member reports, it MUST refuse the request with `internal`.
