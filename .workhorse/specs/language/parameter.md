---
id: PARAM
---

# Parameters

Applies to parameters: named string values that an [operator](../overview.md#operator) sets for an [app](../overview.md#app), and that its [script](overview.md#script) declares, reads and validates.

## Terminology

### Parameter

A named string value that an operator may store for an app, declared by the app's script.

### Stored value

The value an operator has stored for a parameter, where there is one.
A stored value is never empty, as [parameter storage](../interface/params.md#parameter-storage) specifies.

### Value

A parameter has a value when it has a stored value or a declared default.

## Declaration

`app.param(name: string)` MUST return a `Param` for the parameter `name`.
It MUST throw if `name` breaks the [name rules](overview.md#names).
Calls with the same name MUST return a `Param` for the same parameter.

## Values

`param.is_set()` MUST return `true` if the parameter has a stored value, and `false` otherwise.

`param.value()` MUST return the parameter's stored value.
If the parameter has no stored value and a default is declared, `param.value()` MUST return the default.
If the parameter has neither, `param.value()` MUST throw.

`param.is_set()` MUST return `false` while a default is in effect, so that a script can tell an operator's value from a default.

`param.parsed()` MUST return the [parser result](action.md#param-kinds) of the parameter's kind, as declared at the time of the call, for the value `param.value()` returns.
`param.parsed()` MUST throw where `param.value()` throws.
`param.parsed()` MUST throw the parser's error where the kind rejects the value.

> [!NOTE]
> A stored value passed its kind's check when it was written, but a kind whose arguments the script derives from something that has since changed can reject it.

## Schema

A script MAY attach schema metadata to a `Param` through the builder methods below.
The metadata governs how operator interfaces present and check the parameter.
Calling a schema method again MUST replace the value it set before.
A schema method MUST throw when called in the [action context](app.md#action-context).

| method | sets | default |
| --- | --- | --- |
| `kind(kind: string \| map)` | how the parameter is presented and checked, as a [kind](action.md#kind-arguments) | `"text"` |
| `required(required: bool)` | whether the parameter needs a value | `false` |
| `default_value(value: string \| bool \| int \| Duration)` | the value [`value()`](#values) returns when none is stored | none |
| `description(description: string)` | a human-readable description | none |
| `secret(secret: bool)` | whether the value is [secret](#secret-parameters) | implied by `kind` |

`default_value("")` MUST declare no default, and MUST remove any default declared before.
Once `param.value()` or `param.parsed()` has been called for a parameter in an evaluation, `default_value` MUST throw when it would change that parameter's default in the same evaluation, whether or not the parameter has a stored value.

> [!NOTE]
> A default declared after a read would leave the read with an answer the default contradicts, such as an image tag built from one default version before the definition declared another.
> Throwing whatever is stored lets an author testing with values set see the mistake, rather than an operator who later unsets the parameter.

`default_value` given a boolean, an integer or a `Duration` MUST declare its [canonical form](action.md#kind-parsers) as the default.

`kind` MUST accept every valid [kind](action.md#kind-arguments) other than `volume`, with the meaning [param kinds](action.md#param-kinds) give it.
`kind` MUST throw when given the `volume` kind, which only action and shell [params](action.md#param-schemas) accept, or anything that is not a valid kind.

## Required parameters

A parameter whose `required` flag is `true` needs a value before its app is installed, and for as long as it stays installed, as [install](../interface/actions.md#install) and [parameter validation](../interface/params.md#validation) specify.

### Awaiting a parameter

An evaluation awaits a parameter when it fails because `param.value()` or `param.parsed()` threw for a parameter that had no value and was declared required at the time of the call.
An app's latest evaluation is the latest evaluation of its current definition with its stored parameter values, and not one with proposed values.
An evaluation that awaits a parameter fails to evaluate, whatever the app's install phase.
An evaluation of a `NotInstalled` app's definition that awaits a parameter MUST NOT file a [`script_error`](../runtime/faults.md#app-faults) fault, and MUST clear one active against the app.
When an app moves to `NotInstalled` and its latest evaluation awaits a parameter, the runtime MUST clear its `script_error` fault.
The runtime reports the app as awaiting the parameter, as [status derivation](../interface/apps.md#status-derivation) specifies.

### Provisional declarations

The provisional declarations of an evaluation that awaits a parameter are the parameters, with their schema, that it declared before it stopped.
Where an app's current definition has no successful evaluation, the provisional declarations of its latest evaluation stand in for a successful evaluation's parameters in the [parameters](../interface/apps.md#parameters) and unknown parameters [`/apps/show`](../interface/apps.md#description) reports and in the required check of [install](../interface/actions.md#install).
[Parameter validation](../interface/params.md#validation) uses the provisional declarations of the evaluation of the proposed values where it specifies.
The runtime MUST NOT apply provisional declarations in any other way.
In particular, a parameter that provisional declarations leave undeclared or declare differently MUST keep the storage its secret flag last gave it, as [migration](../runtime/secrets.md#migration) specifies.

> [!NOTE]
> Without provisional declarations a newly registered app would report no parameters until an operator set the one it waits for, which nothing would tell them to do.
> Once the definition has evaluated successfully, that evaluation stays in force while a later one awaits a parameter, so unsetting a required parameter does not hide the parameters declared after it.

> [!NOTE]
> A newly registered app has no stored values, so a definition that builds its resources from a required parameter cannot finish evaluating until an operator sets it.
> Nothing acts on a `NotInstalled` app's resource graph, and install refuses while a required parameter has no value, so the read needs no guard.
> A parameter declared after the read stays out of the app's schema until the evaluation gets past it, which is why a definition is best written to declare its parameters before reading any.

> [!NOTE]
> Validation normally keeps a required parameter of an installed app valued, so an installed app awaits one mainly where something outside a parameter change or update, such as a newly determined host constant, makes the definition read a parameter it did not before.
> The app keeps the resource graph of its last successful evaluation, and the fault tells the operator why.

## Secret parameters

A parameter is secret when its `secret` flag is `true`.
A parameter whose kind is `"password"` or `"weak-password"` MUST be secret unless the script sets `secret(false)`.
A script MAY call `secret` before or after `kind`, and an explicit `secret` call MUST take precedence over the kind in either direction.
A parameter whose kind is `boolean` or `choice` MUST NOT be secret.
Once a script's evaluation has run to completion, the runtime MUST fail the evaluation if such a parameter is secret, naming the parameter.

> [!NOTE]
> Every value such a parameter can take is one the definition lists, so withholding it hides nothing, and masking it wherever it appears would mask the listed values themselves and show by elimination which one is set.

The runtime MUST protect a secret parameter's value as [secret storage](../runtime/secrets.md#storage) and [redaction](../runtime/secrets.md#redaction) specify.

## Kind checks

The runtime MUST check a parameter's proposed value with its kind's [parser](action.md#kind-parsers), and MUST reject a value the parser rejects, with the parser's error as the reason.
The runtime MUST check a value only while its parameter would be set.
The runtime MUST NOT run any [validator](#validators) while any parameter that would be set has a value its kind rejects.

> [!NOTE]
> Validators then always see every set parameter as its kind's parser result, so none mistakes a rejected value for an unset one.

Once a script's evaluation has run to completion, the runtime MUST check each declared default against its parameter's kind, and MUST fail the evaluation if the kind rejects one, naming the parameter and giving the parser's error.
The runtime MUST likewise fail the evaluation where a default was given as a boolean and the kind is not `boolean`, as an integer and the kind is neither `integer` nor `quantity`, or as a `Duration` and the kind is not `duration`.

> [!NOTE]
> `kind` and `default_value` may be called in either order, so the pair can be checked only once the script has finished declaring them.

When the runtime checks kinds, and which request a rejection refuses, is specified in [parameter validation](../interface/params.md#validation).

## Validators

`param.validate(fn: closure)` MUST attach `fn` as the parameter's validator, and MUST return the `Param`.
`validate` MUST throw when called in the action context.
Calling `validate` a second time for the same parameter MUST throw.

The runtime MUST call a validator with two arguments: the [parser result](action.md#param-kinds) of the parameter's proposed value, and an object map from the name of each declared parameter that would be set to the parser result of its proposed value.
A validator that returns accepts the value.
A validator that raises a script error rejects the value, whether the script threw deliberately or not.
A validator stopped at the [evaluation time limit](../runtime/engine-limits.md#measuring-evaluation-time) neither accepts nor rejects the value, and the request that ran it fails with `evaluation_runaway`, as [error codes](../interface/wire.md#error-codes) specify.
Where the script threw a value, that value MUST be the reason reported for the rejection.

The runtime MUST run a validator only while its parameter would be set.
A parameter that would be unset passes, and its `required` flag governs whether it needs a value, as [required parameters](#required-parameters) specify.

The runtime MUST NOT give a validator a runtime handle.
A validator runs in the [validator context](app.md#validator-context), where every call that changes the app throws, as [validator immutability](app.md#validator-immutability) specifies.

> [!NOTE]
> A validator only judges a proposed value, so a validator that could change the app would make the definition depend on which values were checked.

When the runtime runs validators, and which request a rejection refuses, is specified in [parameter validation](../interface/params.md#validation).
