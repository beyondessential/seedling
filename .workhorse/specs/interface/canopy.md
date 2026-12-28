---
id: CNPM
---

# Canopy management

Applies to the [Operator Interface](../overview.md#operator-interface) methods by which an operator enrols the [host](../overview.md#host) in [Canopy](../overview.md#canopy), moves its registration between hosts, observes its Canopy state, and sets how it [publishes DNS names](../runtime/canopy-dns.md) through Canopy.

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
| `applications` | array | one object per [Canopy application](../runtime/canopy-reporting.md#canopy-applications-of-an-app) of each app [relying on Canopy](../runtime/canopy-reporting.md#relying-on-canopy), ordered by app name and then as [app listing](apps.md#listing) orders an app's applications |

Timestamps are [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) strings.
The result MUST NOT carry the device key.

`last_reports` carries `seedling`, the outcome of the latest Seedling report, and `host`, that of the latest host report, each `null` when none has been attempted, and `sources`, an object holding the outcome of the latest [source report](../runtime/canopy-reporting.md#source-reports) for each source one is due for, keyed by source.
An outcome carries `at`, when the report was attempted, and `ok`, a boolean saying whether it succeeded.
When `ok` is `false`, it MUST also carry `error`, a string describing the failure.

An `applications` entry carries `app`, the app's name, `type`, the application's type, and `key`, the application's [key](../runtime/canopy-reporting.md#applications).

## DNS names

The methods below manage how the runtime [publishes DNS names](../runtime/canopy-dns.md) through Canopy.
They work whether or not the host is enrolled, and while the runtime [cannot read the registration](../runtime/canopy.md#unreadable-registration).

### DNS status

`/canopy/dns/status` takes no parameters and returns the host's DNS name state.

| member | type | meaning |
| --- | --- | --- |
| `enabled` | boolean | whether [DNS publishing](../runtime/canopy-dns.md#dns-publishing) is on |
| `addresses` | array | the [DNS addresses](../runtime/canopy-dns.md#dns-addresses), in order, as objects with `address`, a string, and `mismatched`, a boolean saying whether the runtime reports it as [mismatched](../runtime/canopy-dns.md#address-mismatch) |
| `updated_at` | string or null | when the DNS addresses or DNS publishing were last changed, `null` when they never have been |
| `names` | array | one object per hostname that is a [candidate](../runtime/canopy-dns.md#candidate) or an [accepted name](../runtime/canopy-dns.md#accepted-name), ordered by hostname |

A `names` entry carries:

| member | type | meaning |
| --- | --- | --- |
| `hostname` | string | the hostname |
| `apps` | array of string | the apps that make it a [candidate](../runtime/canopy-dns.md#candidate), ordered by name, empty when none does |
| `site_ingresses` | array of string | the site ingresses that make it a candidate, ordered by name, empty when none does |
| `state` | string | the hostname's state, from the table below |
| `held` | boolean | whether the hostname is an [accepted name](../runtime/canopy-dns.md#accepted-name) or [counts as one](../runtime/canopy-dns.md#records) |
| `accepted` | object or null | the accepted name's record: `addresses`, `application_type` (string or null), `at`, and `published` as Canopy last answered; `null` when the hostname is not an accepted name |
| `last_attempt` | object or null | the latest request about the hostname: `at`, `withdrawal` (boolean), `outcome` (`accepted`, `refused` or `unavailable`), and `reason` (string or null) for a refusal or unavailable; `null` when none has been made |
| `next_attempt` | string or null | when the [wait](../runtime/canopy-dns.md#answers) holding back the runtime's next request about the hostname ends, `null` while no wait holds it back |

The result MUST give each hostname as its `state` the first of these that applies:

| `state` | applies when |
| --- | --- |
| `off` | the host is not enrolled and the runtime can read the registration, or DNS publishing is off and the hostname is not an accepted name |
| `withdrawing` | the hostname is to be [withdrawn](../runtime/canopy-dns.md#withdrawing) and its withdrawal has not been accepted |
| `refused` | Canopy refused the latest registration of the hostname |
| `unavailable` | the latest registration of the hostname could not be answered |
| `pending` | the hostname is not an accepted name, or the addresses it would be registered with differ, as a set, from those it was accepted at |
| `publishing` | Canopy last answered that it has not yet published the hostname's addresses |
| `published` | Canopy last answered that it has published the hostname's addresses |

### Changing DNS settings

`/canopy/dns/set` changes the members it is given and leaves the others unchanged.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `addresses` | array of string | no | the new DNS addresses |
| `enabled` | boolean | no | whether DNS publishing is to be on |

The server MUST refuse with `requirements_invalid`, changing nothing, a request whose `addresses` holds a string that is not an IPv4 or IPv6 address or that the runtime [refuses](../runtime/canopy-dns.md#addresses), or that would leave DNS publishing on with no DNS addresses, and its `message` MUST name each offending address or say that publishing needs an address.
The server MUST apply both members together, so that a request may set the addresses and turn publishing on at once.
The result is the [DNS status](#dns-status).
When the request changes the DNS addresses or DNS publishing, the server MUST emit a `CanopyDnsChanged` [event](events.md#server-events); a request that leaves both as they were MUST NOT move `updated_at` or emit an event.

### Retrying a DNS name

`/canopy/dns/retry` takes a `hostname` and clears the runtime's [wait](../runtime/canopy-dns.md#answers) after a refusal of a request about it, so that the runtime asks about it on the next [report tick](../runtime/canopy-reporting.md#report-tick).

The server MUST refuse with `not_found` a hostname that is neither a [candidate](../runtime/canopy-dns.md#candidate) nor an [accepted name](../runtime/canopy-dns.md#accepted-name).
The result is the [DNS status](#dns-status).

### DNS address suggestions

`/canopy/dns/suggest` takes no parameters and returns the runtime's [address suggestions](../runtime/canopy-dns.md#address-suggestions).

| member | type | meaning |
| --- | --- | --- |
| `public` | array of string | the host's public addresses, IPv4 before IPv6, empty when none is known |
| `local` | array of string | the host's local addresses |

The server MUST NOT change the DNS addresses in answering.
