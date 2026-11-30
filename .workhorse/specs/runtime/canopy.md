---
id: CNPY
---

# Canopy enrolment

Applies to how the [runtime](../overview.md#runtime) enrols its [host](../overview.md#host) in Canopy, the registration it holds while enrolled, and the connection over which it makes every Canopy request.

## Terminology

### Canopy

The external fleet service a host reports its status to and obtains certificates from.

### Server record

The record in Canopy that stands for one machine, created by an operator in Canopy before the machine enrols.

### Enrolment ticket

The encrypted ticket Canopy issues for a [server record](#server-record), which an operator receives together with a passphrase that decrypts it.

### Registration

What the runtime holds while the host is enrolled: the server identifier, the device identifier, the device key, and the address of Canopy's API.

### Enrolled

The host is enrolled while the runtime holds a [registration](#registration).

### Contact

Canopy answering a request from the runtime with an HTTP response, whatever its status.

## Registration storage

The runtime MUST store the registration durably in its database.
It MUST protect the device key at rest with authenticated encryption under the [secret key](secrets.md#secret-key).

The runtime MUST change the registration only by [enrolment](#enrolment), [import](#import) or [unenrolment](#unenrolment).
It MUST carry these out one at a time, in the order they are asked for.
It MUST record when the host was last enrolled or imported a registration.

## Enrolment

An operator enrols the host by giving the runtime an enrolment ticket and its passphrase.

The runtime MUST refuse an enrolment, without contacting Canopy, when the passphrase does not decrypt the ticket, when the ticket is not one it can read, or when the API address the ticket names is not an `https` URL.

The runtime MUST generate a fresh device key for each enrolment.
It MUST claim the ticket's server record through Canopy's enrolment exchange, proving that it holds the device key.
When Canopy accepts the claim, the runtime MUST store the resulting registration, replacing any it held.
When Canopy refuses the claim, or cannot be reached, the runtime MUST keep the registration it held, if any, unchanged.

> [!NOTE]
> Canopy replaces the server record's device with the one that enrolled, so the host that held the record before stops being accepted by Canopy.

## Unenrolment

An operator unenrols the host.
The runtime MUST discard the registration, device key included, and MUST NOT contact Canopy to do so.

> [!NOTE]
> Canopy keeps the server record and its device after the host unenrols, until an operator archives it in Canopy or enrols another host as it.

## Export

An operator MAY export the host's registration, to [import](#import) it on another host.
The runtime MUST encrypt the registration under a passphrase it generates for that export alone, with at least 128 bits of randomness, and MUST give the operator both.
Exporting MUST leave the host enrolled.

The export is the registration as a JSON object, encrypted with the [age](https://age-encryption.org/v1) scrypt recipient under the passphrase, and encoded in base64.

| member | type | meaning |
| --- | --- | --- |
| `v` | string | `registration-1` |
| `server_id` | string | the server identifier |
| `device_id` | string | the device identifier |
| `device_key` | string | the device key, as a PEM-encoded PKCS #8 private key |
| `api_url` | string | the address of Canopy's API |

> [!NOTE]
> This is the format bestool exports and imports, so a registration moves between a bestool host and a Seedling host in either direction.
> Both hosts are the same server to Canopy until one of them is unenrolled.

## Import

An operator MAY import a registration exported from another host, giving the export and its passphrase.
The runtime MUST refuse an import that the passphrase does not decrypt, that is not in the [export](#export) format, that lacks any member, or whose API address is not an `https` URL.
Otherwise the runtime MUST store it as the registration, replacing any it held, without contacting Canopy.

## Connection

While the host is enrolled, the runtime MUST make every Canopy request itself, authenticated with the registration's device key, to the registration's API address.
The runtime MAY reach Canopy through Canopy's tailnet instead, when the host is on it.

While the host is not enrolled, the runtime MUST NOT contact Canopy, and every Canopy request it would make MUST fail at once.

A request already sent when the registration changes or is discarded MUST be left to finish under the registration it was sent with.

> [!NOTE]
> A request in flight has already reached Canopy, so cancelling it would abandon its response without undoing its effect.

## Not enrolled

While the host is not enrolled, the runtime MUST hold a [`canopy_not_enrolled`](faults.md#app-faults) fault against each app [relying on Canopy](canopy-reporting.md#relying-on-canopy), and MUST log each such fault when it files it.

## Unreachable

The runtime MUST record durably when it last made [contact](#contact) with Canopy, and MUST keep that record accurate to within one [report tick](canopy-reporting.md#report-tick) when it stops without warning.

While the host is enrolled and Canopy has not been contacted for 15 minutes, the runtime MUST hold a [`canopy_unreachable`](faults.md#reporting-faults) fault, and MUST log it when it files it.
The 15 minutes MUST run from the latest of the last contact, the moment the runtime started, and the moment the host was last enrolled or imported a registration.
The fault MUST say when Canopy was last contacted, or that it has not been since the host was enrolled, and that the host's network is the place to look.
A restart MUST NOT clear the fault.

> [!NOTE]
> A host is expected to go offline for a time and keep working, so a short outage files nothing, and the fault touches no app.
