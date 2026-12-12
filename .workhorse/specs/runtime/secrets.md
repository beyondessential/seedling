---
id: SEC
---

# Secret storage

Applies to how the [runtime](../overview.md#runtime) protects secret values at rest, holds the seeds that [derived random values](../language/random.md) come from, and withholds sensitive values from operators.

## Terminology

### Secret parameter

A parameter whose effective [`secret` flag](../language/parameter.md#secret-parameters) is `true` in the app's current [resource graph](../overview.md#resource-graph).

### App seed

The secret from which [derivation helpers](../language/random.md#derivation-helper) called in the static or validator context of an [app](../overview.md#app)'s definition derive their values, held for as long as the app is registered.

### Operation seed

The secret from which derivation helpers called in the action closures of one [lifecycle operation](operations.md#operation) or one [shell session](../interface/shells.md#shell-session) derive their values.

### Derived value

A value returned by a derivation helper, from either seed.

### Withheld value

A secret parameter's value, a derived value, or a helper result the runtime withholds as a derived value, as [redaction](#redaction) specifies.

### Hardware key store

A facility of the [host](../overview.md#host) that seals data so that only that facility can unseal it, without disclosing the key it seals under.

### Sensitive value

A non-empty value that is the stored or default value of a secret parameter, a value the [generation history](#generation-history) records for a parameter that is secret now or records protected, the value of an action or shell param whose [`secret`](../language/action.md#param-schemas) is `true`, whether supplied or defaulted, a derived value, including a helper result the runtime withholds as one, or the password of a [Postgres database](../language/postgres.md#connection-details)'s role.

## Secret key

The runtime MUST keep a secret key for protecting secret values at rest, in a key file in its [data directory](actuation.md#data-directory), beside the database.
The key file MUST carry the same [file permissions](infrastructure.md#file-permissions) as the database.
Each platform MUST offer an opt-out from sealing, which the daemon is started with.
Where the host has a hardware key store and the daemon was started without the opt-out from sealing, the runtime MUST keep the key [sealed](#sealing), in the file `seedling.db.key.sealed`.
Otherwise, the runtime MUST keep the key unsealed, in the file `seedling.db.key`.
If neither key file exists when the runtime starts and the database holds no value protected under the secret key, the runtime MUST create one holding a freshly generated key.
If neither key file exists while the database holds a value protected under the secret key, the runtime MUST NOT start, and MUST report an error naming the missing key files.

> [!NOTE]
> A fresh key cannot decrypt the values already stored, so creating one would leave every protected value unreadable without saying so.

### Sealing

A sealed key MUST be usable only through the hardware key store that sealed it.
The seal MUST NOT depend on the host's boot state, such as its firmware, bootloader or kernel.
The runtime MUST unseal the key without input from an operator.

When it starts without the opt-out from sealing, the runtime MUST determine whether the host has a hardware key store.
If this cannot be determined, the runtime MUST exit with an error that names the opt-out.
If the host has one and the runtime cannot seal a key with it, the runtime MUST exit with an error that names the opt-out.
If the runtime cannot unseal the sealed key, it MUST NOT start, and MUST report an error naming the sealed key file and why it could not be unsealed.

> [!NOTE]
> A sealed key file copied off the host, alone or with the whole disk, opens nothing elsewhere.
> The seal guards against a copied disk, not a stolen host: the hardware key store unseals for whatever runs on the machine that holds it.
> Binding the seal to boot state would let firmware, bootloader and kernel updates lock the key out, and would only add protection on hosts with a workable secure boot setup, which not every target has.

> [!NOTE]
> Losing the hardware key store, by a hardware failure or by resetting it, loses the secret key and every value protected under it.
> A host is recovered from its configuration backups, which carry secret values under the backup repository's own encryption rather than under the host's key.

### Changing form

When the runtime starts and finds the key in the other form from the one [the rules above](#secret-key) call for, it MUST change it to that form: sealing a key read from `seedling.db.key`, or unsealing a key read from `seedling.db.key.sealed`.
The runtime MUST write the key durably in its new form before removing the file holding the old one.

If both key files exist when the runtime starts, the runtime MUST read both, and if they hold the same key, MUST remove the file holding the form not called for.
If they hold different keys, or either cannot be read, the runtime MUST NOT start, and MUST report an error naming both files.

> [!NOTE]
> Both files exist only after a change of form was interrupted, and then both hold the same key.
> To move a sealed host's disk to new hardware on purpose, an operator starts the daemon once with the opt-out from sealing on the old hardware, which leaves the key unsealed.

## Storage

The runtime MUST store the values of secret parameters apart from the values of other parameters.
It MUST protect them at rest with authenticated encryption under the secret key.

A script reading a parameter's [value](../language/parameter.md#values) MUST receive the value in plain form whether or not the parameter is secret.

## Seeds

A seed MUST be 32 bytes drawn from a cryptographically secure random number generator.
The runtime MUST protect a persisted seed at rest as it protects [stored secret parameters](#storage).
The runtime MUST NOT give a seed to a script, return it to a caller of the [Operator Interface](../overview.md#operator-interface), write it to its logs, or emit it in an [event](../interface/events.md).

### App seeds

The runtime MUST create an app's seed when it registers the app, and MUST persist it durably in the same commit as the registration.
Every registered app MUST have exactly one app seed.
The runtime MUST discard the app seed when it [deregisters](app-teardown.md#deregistration) the app.

If the runtime cannot read an app's seed, every evaluation of the app's definition that calls a derivation helper in the static or validator context MUST fail.
The runtime MUST NOT create a replacement seed for an app that has one it cannot read.

> [!NOTE]
> An app registered again under the same name is a different app, with a different seed, and an app moved to another host is registered there afresh.
> Values derived from the old seed and written into volumes or external stores no longer match what the definition derives.
> Restoring a host from its database and secret key keeps every app's seed, on other hardware only once the key has been [unsealed](#changing-form).

### App seed rotation

An operator MAY replace an app's seed with a fresh one, as [seed rotation](../interface/app-control.md#seed-rotation) specifies.
The runtime MUST persist the new seed durably, discarding the old one, before it evaluates the app's definition again.
After a rotation, the runtime MUST evaluate the app's definition against the new seed and apply the resulting resource graph, without changing the app's [generation](../overview.md#generation).

> [!NOTE]
> Every value derived from the app seed changes, so every workload whose configuration holds one restarts as a [stale instance](update-strategies.md#stale-instances).
> Data stores keep whatever values were written into them.

### Operation seeds

The runtime MUST create a lifecycle operation's seed when it first persists the operation, and MUST persist it with the operation's parameters, as [persistence](operations.md#persistence) specifies.
Every pass and every [replay](suspension.md#replay) of the operation, including those after a restart, MUST derive from the same seed.
An [invoked action](../language/action.md#action-invocation) runs within its caller's operation, and MUST derive from that operation's seed.
The runtime MUST discard the seed when it clears the persisted operation.

The runtime MUST create a shell session's seed when the session opens, and MUST discard it when the session ends.
The runtime MUST NOT persist a shell session's seed.

## Generation history

An entry in the [generation history](generation.md#history-entries) recording a previous or new value of a parameter MUST protect each value under the secret key according to how that value was held:

- the value being replaced MUST be protected if it was read from secret storage;
- the value replacing it MUST be protected if it is written to secret storage.

The event announcing the change MUST withhold a value under the same rule.

> [!NOTE]
> A definition that drops a parameter's `secret` flag in the same update that changes its value still protects the value it replaced.

The runtime MUST decrypt protected history values when it reconstructs a past generation.

## Redaction

The runtime MUST NOT return a sensitive value to a caller of the [Operator Interface](../overview.md#operator-interface), write one to its logs, or emit one in an [event](../interface/events.md).
It MUST withhold a value that contains a sensitive value wherever it would withhold the sensitive value itself.
It MUST NOT return a value recorded in the generation history if the parameter is secret now, or if the value was protected when it was recorded.

A Blob derived value MUST be withheld in each text encoding of it that BSL offers a script.

The runtime MUST withhold the result of a helper that [digests and encodings](../language/encoding.md), [quoting](../language/quoting.md) or [structured formats](../language/structured-formats.md) specify as a derived value when any of its arguments contains a withheld value.
When such a result is an array or a map, the runtime MUST withhold each string within it, map keys included, as a derived value.
An argument contains a withheld value when the string, the bytes of the Blob, or any string or Blob within the array or map, map keys included, includes that value in any form in which the runtime withholds it.
No argument contains a withheld value that is empty.
A [`File`](../language/bundle.md#bundle-files) or [`Directory`](../language/bundle.md#bundle-files) argument contains no withheld value.
Each result or string withheld this way MUST count toward the derived values [limit](engine-limits.md#limits).

> [!NOTE]
> An encoding can be reversed outright, and a digest or HMAC of a short secret can be recovered by guessing, so neither result is safer to show than the value it was computed from.

> [!NOTE]
> No minimum length applies, so a short secret value withholds more results than it needs to, which an operator can see, rather than fewer, which an operator could not.
> A bundle's files come from the definition, not from secret storage or a seed.

Redaction applies to what the runtime records and reports itself, such as definition summaries, parameter values, history, events, breadcrumbs, fault descriptions, error messages and its own log lines.
The runtime MUST relay the output of a workload container or a shell session unchanged.

> [!NOTE]
> A workload's output is the app's own, and the runtime cannot tell a value the app chose to print from one it leaked.
> Masking it would also corrupt output that happens to contain a short sensitive value, such as a binary stream or a terminal session.

### Matching

The runtime MUST match a value against the sensitive values of the app it concerns: the stored and default values of its secret parameters, every value its generation history records for a parameter that is secret now or records protected, the default values of the secret params of its actions and shells, the derived values the evaluation of its current definition returned, and the recorded passwords of every role of its [Postgres databases](postgres/databases.md#allocation), whether or not its definition still declares them.
It MUST also match a value a lifecycle operation or a shell session records against that operation's or session's sensitive values: the values of its own secret params and of the secret params of every action it has invoked, and the derived values its action closures returned.
A helper result computed in an action closure is withheld as a derived value when an argument contains one of the operation's or session's sensitive values.
It MUST match a value it reports from an earlier record, such as a generation history entry, against the sensitive values current when it builds the response or event reporting it.

> [!NOTE]
> A secret's earlier values stay sensitive after it changes, since anything that recorded or quoted one before the change still holds it.

> [!NOTE]
> A short sensitive value, such as a one-character weak password, withholds every value that contains it.
> This fails safe, and a longer secret is the operator's remedy.

### Withheld values

A response or event withholding a structured value MUST say so with a machine-readable marker, so that a client can tell an unset value from a withheld one, as describing an app's [parameters](../interface/apps.md#parameters) and [redacted values](../interface/apps.md#redacted-values), and the [generation history](../interface/apps.md#generation-history) define.

In free text, such as a log line, a breadcrumb, a fault description or an error message, the runtime MUST replace each stretch of the text that an occurrence of a sensitive value covers with `<redacted>`, and keep the rest as it is.

> [!NOTE]
> Masking each occurrence rather than the whole text keeps a command or message readable enough to debug from, and leaks no more than withholding it entirely.

### Responses and events

The runtime MUST check each response the [Operator Interface](../overview.md#operator-interface) returns, and each [event](../interface/events.md) it emits, as a whole before sending it.
Each string in it that contains a sensitive value of the app it concerns MUST be masked as free text is, unless the string is an identifier.
Each number in it that contains a sensitive value, other than an identifier, MUST be replaced by its text masked as free text is.
A response concerns the app its request names, and an event the app it names.
Within either, an object that names an app concerns that app.

An identifier is a member that names or identifies something rather than describing it: a name, an id, a kind or type, a state or status, a code, or a time.

A definition or template retrieved through [definition retrieval](../interface/apps.md#definition-retrieval) or [template inspection](../interface/templates.md#inspection) is returned as stored.

> [!NOTE]
> The check catches a sensitive value in a member no rule above names, so that a new member cannot leak one by being left out of them.
> A name is how a client refers to what the runtime reports, so masking one would break the reference while protecting only what a script chose to put there.
> A definition is the operator's own text, and returning it altered would corrupt the next update made from it.

## Migration

When a parameter becomes secret, the runtime MUST move its stored value from non-secret storage to secret storage without operator action.
When a parameter stops being secret, the runtime MUST move its stored value from secret storage to non-secret storage without operator action.
The runtime MUST make either move after every evaluation of the app's definition it applies, whatever caused the evaluation.

The runtime MUST write the value to its new storage before removing it from the old.
A generation history entry recorded while the parameter was secret MUST stay protected, and MUST stay [withheld](#redaction) from callers, after the parameter stops being secret.
