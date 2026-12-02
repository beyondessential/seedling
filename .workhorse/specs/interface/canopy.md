---
id: CNPM
---

# Canopy management

Applies to the [Operator Interface](../overview.md#operator-interface) methods by which an operator enrols the [host](../overview.md#host) in [Canopy](../overview.md#canopy), moves its registration between hosts, and observes its Canopy state.

## Enrolling

`/canopy/enrol` [enrols](../runtime/canopy.md#enrolment) the host.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `ticket` | string | yes | the [enrolment ticket](../runtime/canopy.md#enrolment-ticket), as Canopy gives it in base64 |
| `passphrase` | string | yes | the ticket's passphrase |

The result is `{ "server_id": <string> }`, the server identifier the host enrolled as.
On success, the server MUST emit a `CanopyEnrolled` [event](events.md#server-events).

The server MUST refuse a ticket or passphrase the runtime refuses before contacting Canopy with `requirements_invalid`, whose `message` says which check failed.
It MUST refuse an enrolment Canopy refuses with `canopy_refused`, whose `message` carries Canopy's reason, and likewise an enrolment Canopy accepts with an answer the runtime cannot read, whose `message` says what was wrong with it.
It MUST refuse an enrolment for which Canopy could not be reached, or whose exchange ran out of time, with `canopy_unreachable`.

## Refusals

The server MUST decide each refusal this spec names when the runtime carries the change out, not when the request arrives.
While the runtime [cannot read the registration](../runtime/canopy.md#unreadable-registration), the server MUST answer `/canopy/export` with `internal`, and MUST carry out `/canopy/enrol`, `/canopy/import` and `/canopy/unenrol`.

## Unenrolling

`/canopy/unenrol` takes no parameters and [unenrols](../runtime/canopy.md#unenrolment) the host.
The result is `{}`.
On success, the server MUST emit a `CanopyUnenrolled` event.
The server MUST refuse the request with `not_enrolled` while the host is not enrolled.

## Exporting

`/canopy/export` takes no parameters and [exports](../runtime/canopy.md#export) the host's registration.
The result is `{ "export": <string>, "passphrase": <string> }`.
On success, the server MUST emit a `CanopyExported` event.
The server MUST refuse the request with `not_enrolled` while the host is not enrolled.

## Importing

`/canopy/import` [imports](../runtime/canopy.md#import) a registration.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `export` | string | yes | the export, as `/canopy/export` gives it |
| `passphrase` | string | yes | the passphrase given with it |

The result is `{ "server_id": <string> }`, the server identifier of the imported registration.
On success, the server MUST emit a `CanopyEnrolled` event.
The server MUST refuse an export the runtime refuses with `requirements_invalid`, whose `message` says which check failed.

## Status

`/canopy/status` takes no parameters and returns the host's Canopy state.

| member | type | meaning |
| --- | --- | --- |
| `state` | string | `enrolled` while the host is [enrolled](../runtime/canopy.md#enrolled), `unreadable` while the runtime [cannot read the registration](../runtime/canopy.md#unreadable-registration), and `not_enrolled` otherwise |
| `server_id` | string or null | the registration's server identifier, `null` unless enrolled |
| `device_id` | string or null | the registration's device identifier, `null` unless enrolled |
| `api_url` | string or null | the address of Canopy's API the registration names, `null` unless enrolled |
| `enrolled_at` | string or null | when the registration was [made](../runtime/canopy.md#new-registration), `null` unless enrolled |
| `last_contact` | string or null | when the runtime last made [contact](../runtime/canopy.md#contact) with Canopy under the registration, `null` unless enrolled or when it has made none |
| `last_reports` | object or null | the [outcomes](../runtime/canopy-reporting.md#report-outcome) of the latest status reports under the registration, `null` unless enrolled |
| `applications` | array | one object per app [relying on Canopy](../runtime/canopy-reporting.md#relying-on-canopy), ordered by app name |

Timestamps are [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) strings.
The result MUST NOT carry the device key.

`last_reports` carries `seedling`, the outcome of the latest Seedling report, and `host`, that of the latest host report, each `null` when none has been attempted.
An outcome carries `at`, when the report was attempted, and `ok`, a boolean saying whether it succeeded.
When `ok` is `false`, it MUST also carry `error`, a string describing the failure.

An `applications` entry carries `app`, the app's name, and `type`, its Canopy application type.
