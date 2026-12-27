---
id: PRM
---

# Parameter management

Applies to how an app's parameter values are stored, the methods that change and preview changes to them, and the validation that guards every change.

## Terminology

### Proposed values

The parameter values an app would hold if a request changing them were accepted.

### Unknown parameter

A parameter with a stored value whose name the app's current definition does not declare.

## Parameter storage

The runtime MUST store parameter values durably, keyed by app name and parameter name.
A parameter value is a non-empty string.
The runtime MUST store a value supplied as a boolean or an integer as its [canonical form](../language/action.md#kind-parsers).
A parameter with no stored value is unset.
Setting a parameter to an empty string MUST unset it, as `null` does.

> [!NOTE]
> An empty value means the same as no value everywhere a parameter is read, so a form saved with a field left blank falls back to the parameter's default rather than overriding it with nothing.

Every evaluation of an app's definition MUST be given the app's stored parameter values.

The runtime MUST store the value of a parameter whose effective [secret flag](../language/parameter.md#secret-parameters) is true in [protected storage](../runtime/secrets.md#storage), whether [`/apps/params/set`](#parameter-changes) or [`/apps/update`](apps.md#update) writes it.
The events a change causes withhold parameter values as [SEC](../runtime/secrets.md#generation-history) specifies.

A client MAY set a value for an unknown parameter.
The runtime MUST store it, and it takes effect once the app's definition declares the parameter.

## Validation

The server MUST validate a definition update and a parameter change before it persists any part of the change.

Validation [checks the kind](../language/parameter.md#kind-checks) of every parameter that is set in the proposed values.
A value supplied as a boolean for a parameter whose kind is not `boolean`, or as an integer for one whose kind is neither `integer` nor `quantity`, MUST fail validation, as MUST one supplied so for an unknown parameter.
If every kind accepts its value, validation then runs the [validator](../language/parameter.md#validators) of each such parameter against the proposed values.
Unless the app is `NotInstalled`, validation MUST also reject each [required](../language/parameter.md#required-parameters) parameter that would have no [value](../language/parameter.md#value), with the reason that it is required.
Unless the app is `NotInstalled`, an evaluation of the proposed values that [awaits a parameter](../language/parameter.md#awaiting-a-parameter) MUST fail validation, rejecting the awaited parameter with the reason that it is required.
Validation makes these required checks whether or not every kind and validator accepts.
The kinds, required flags and validators are those the proposed definition declares when evaluated with the proposed values.
For a parameter change whose proposed values fail to evaluate, the kinds, required flags and validators are those of the app's most recent successful evaluation.
Where there is no such evaluation and the proposed evaluation [awaits a parameter](../language/parameter.md#awaiting-a-parameter), they are those of its [provisional declarations](../language/parameter.md#provisional-declarations).
Otherwise, no kind or required flag is checked and no validator runs.

If any kind check, required check or validator rejects, the server MUST refuse the request with `validation_failed`, with a `message` naming each rejecting parameter and its reason, and MUST persist nothing.

Registering an app and reloading a stored app check no kinds or required flags and run no validators.

> [!NOTE]
> A newly registered app has no set parameters, and a stored combination was validated when it was written.

## Parameter changes

`/apps/params/set` changes the stored values of one or more of an app's parameters, as one change.

| parameter | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | yes | the app's name |
| `params` | object | yes | one member per parameter to change, named for the parameter, whose value is a non-empty string, a boolean or a [JSON integer](actions.md#action-parameters) to set, or `null` or an empty string to unset |

The result is `{ "generation": <integer> }`, the app's current [generation](../overview.md#generation) once the request completes.

The server MUST refuse the request with `requirements_invalid` if `params` has no members, names a parameter more than once, has a member whose name breaks the [naming rules](../language/overview.md#names), or has a member whose value is not a string, a boolean, a JSON integer or `null`.
It MUST refuse it with `not_found` if the app is not registered.
It MUST refuse it with `internal` if the app has an [unreadable record](apps.md#unreadable-records), the parameters it declares and whether each is [secret](../language/parameter.md#secret-parameters) being unknown then, and the `message` MUST say what could not be read.
It MUST refuse it with `operation_in_progress` if another change to the app is being applied.

A member that gives a parameter's stored value, or `null` or an empty string for a parameter with no stored value, changes nothing.
If no member of `params` changes anything, the request is a no-op: the server MUST change nothing and MUST return the app's current generation.

Otherwise the server MUST validate the proposed values before it persists anything.
It MUST then store every value the request sets, remove every value it unsets, and bump the app's generation once, with a `param_change` [history entry](apps.md#generation-history), as one durable change.
Once the change is durable, it MUST emit a `ParamsChanged` [event](events.md#app-events).

The server MUST then evaluate the app's definition with its new values.
If the evaluation fails, other than by [awaiting a parameter](../language/parameter.md#awaiting-a-parameter) while the app is `NotInstalled`, the server MUST file a [`script_error`](../runtime/faults.md#app-faults) fault against the app, or an [`evaluation_runaway`](../runtime/faults.md#app-faults) fault where the evaluation fails at the [evaluation time limit](../runtime/engine-limits.md#measuring-evaluation-time), and the request still succeeds.

A change that moves the key of one of the app's [gates](../language/gate.md) leaves it unsatisfied, and the runtime runs it as [gate runs](../runtime/gates.md) specify.

> [!NOTE]
> Parameters that belong together, such as a host and the port served on it, move in one generation, so no generation holds one without the other and each validator sees them together.

## Change planning

`/apps/plan` evaluates a hypothetical change to an app and reports how it would differ from the app's current state.
It MUST NOT change any stored definition, parameter value or other state.

| parameter | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | yes | the app's name |
| `proposed_script` | string | no | a definition to evaluate in place of the current one, as `script` in [definition sources](definitions.md#definition-sources) |
| `proposed_bundle` | object | no | as `bundle` in definition sources |
| `proposed_reference` | string | no | as `reference` in definition sources |
| `proposed_params` | object | no | parameter changes to evaluate, in the form of `params` in [parameter changes](#parameter-changes) |
| `discover_images` | boolean | no, default `false` | also report the images the evaluated definition's handlers might pull |

A request MUST carry at most one of `proposed_script`, `proposed_bundle` and `proposed_reference`, and the server MUST refuse one that carries more with `requirements_invalid`.
Without a proposed definition, the server MUST evaluate the app's current one.
Where the app's definition is an [unreadable record](apps.md#unreadable-records) and the request gives no proposed definition, the server MUST evaluate nothing and MUST report what could not be read in `errors`.
A parameter that `proposed_params` has no member for keeps its stored value.
A `proposed_params` with no members is the same as none.

The server MUST refuse the request with `not_found` if the app is not registered.
The server MUST refuse a proposed definition that cannot be fetched, breaks the bundle rules, or does not support the running Seedling version, with the error [`/apps/update`](apps.md#update) would give, before evaluating anything.
The server MUST NOT refuse the request because the evaluated definition, proposed or current, fails to parse or evaluate.

The result has these members.

| member | type | meaning |
| --- | --- | --- |
| `diff` | array | one entry per resource added, removed or modified |
| `gates_would_run` | array of strings | where the app is installed, in ascending order, the names of the gates the evaluated definition declares that would be [unsatisfied](../runtime/gates.md#gate-state) under it and the proposed values |
| `errors` | array of strings | the parse or evaluation errors, if the evaluated definition fails to parse or evaluate |
| `awaiting_param` | string or null | the parameter the evaluated definition [awaits](../language/parameter.md#awaiting-a-parameter), or `null` where it awaits none |
| `rejections` | array | one `{ "name": <string>, "reason": <string> }` for each parameter whose kind check, required check or validator rejects the proposed values, or whose validator is stopped at the [evaluation time limit](../runtime/engine-limits.md#measuring-evaluation-time), with a `reason` saying so |
| `images` | object or null | present only when `discover_images` is `true`: the `per_handler` and `all_images` members [image discovery](images.md#image-discovery) reports in lenient mode for the evaluated definition under the proposed values, or `null` where its handlers could not be probed |

If the evaluated definition fails to parse or evaluate, the result MUST carry `errors` and no other member.
An evaluation that [awaits a parameter](../language/parameter.md#awaiting-a-parameter) does not count as failing to evaluate for this purpose.
Its result MUST carry `awaiting_param` naming the parameter, an empty `diff`, and, where the request proposes a change, in `rejections` what [validation](#validation) of the proposed values would reject.
Otherwise `errors` MUST be empty.
If the request carries neither a proposed definition nor `proposed_params`, `diff` and `rejections` MUST be empty.

> [!NOTE]
> Reporting the images with the plan lets a client check them against the definition it plans, without a second request resolving it again, which for a reference would fetch it from the registry a second time.

Each `diff` entry has these members.

| member | type | meaning |
| --- | --- | --- |
| `resource_type` | string | the resource's [type name](wire.md#resource-type-names) |
| `resource_name` | string | the resource's name |
| `change` | string | `"added"`, `"removed"` or `"modified"` |
| `fields` | array of strings | for a `modified` entry, in ascending order, the members of the resource's [`def`](apps.md#resources) whose values differ |

A resource present in both definitions MUST appear in `diff` only if a member of its `def` differs.

The server MUST NOT run any gate, gate check or action closure to answer the request.
