---
id: CNPY
---

# Canopy enrolment

Applies to how the [runtime](../overview.md#runtime) enrols its [host](../overview.md#host) in Canopy, the registration it holds while enrolled, and the connection over which it makes every Canopy request.

## Borrowed terms

| term | meaning |
| --- | --- |
| machine | the record Canopy keeps for one box, which an operator creates before the box enrols, per Canopy's [machines, applications, and identities](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/servers/overview.md#machines-come-from-operators) (FLT) |
| device | a credential Canopy records against a machine and authenticates requests by, through mTLS or a tailnet identity, per Canopy's [device trust model](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/private-server/device-trust.md) (DTR) |
| age | the file encryption format of [age v1](https://age-encryption.org/v1), here always with its scrypt passphrase recipient |
| base64 | the encoding of [RFC 4648](https://www.rfc-editor.org/rfc/rfc4648) §4 |
| PKCS #8 private key | the private key encoding of [RFC 5958](https://www.rfc-editor.org/rfc/rfc5958), in the PEM form of [RFC 7468](https://www.rfc-editor.org/rfc/rfc7468) |
| SubjectPublicKeyInfo | the public key encoding of [RFC 5280](https://www.rfc-editor.org/rfc/rfc5280) §4.1.2.7, in DER |
| ECDSA P-256 | ECDSA over the P-256 curve with SHA-256, per [FIPS 186-5](https://csrc.nist.gov/pubs/fips/186-5/final) |
| ECDSA P-384 | ECDSA over the P-384 curve with SHA-384, per [FIPS 186-5](https://csrc.nist.gov/pubs/fips/186-5/final) |
| problem details | the HTTP error body of [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) |

## Terminology

### Canopy

The external fleet service a host reports its status to and obtains certificates from.

### Server record

The [machine](#borrowed-terms) in Canopy a host enrols as, identified by its server identifier.

### Enrolment ticket

The ticket Canopy issues for a [server record](#server-record): a JSON object, encrypted with age under a passphrase Canopy gives the operator beside it, and encoded in base64.

| member | type | meaning |
| --- | --- | --- |
| `v` | string | `enroll-1` |
| `api_url` | string | the address of Canopy's API |
| `server_id` | string | the server identifier, a UUID |
| `token` | string | the single-use token that authorises the claim |

### Registration

What the runtime holds while the host is enrolled: the server identifier, the device identifier, the device key, and the address of Canopy's API.

### Enrolled

The host is enrolled while the runtime holds a [registration](#registration).

### Contact

Canopy answering a request the runtime made under the registration it holds with an HTTP response, whatever its status.
The answer that completes an enrolment is the first contact under the registration it creates.

## Registration storage

The runtime MUST store the registration durably in its database.
It MUST protect the device key at rest with authenticated encryption under the [secret key](secrets.md#secret-key).

### Unreadable registration

When the runtime cannot read the registration, or cannot decrypt its device key, it MUST treat the host as neither enrolled nor not enrolled.
While it cannot, the runtime MUST make no Canopy request, MUST neither file nor clear [`canopy_not_enrolled`](faults.md#app-faults) or [`canopy_unreachable`](faults.md#reporting-faults), and MUST hold a [`canopy_registration_unreadable`](faults.md#reporting-faults) fault, logging it when it files it.
Enrolment, import and unenrolment MUST still be carried out, replacing or discarding the registration that cannot be read.

## Registration changes

The runtime MUST change the registration only by [enrolment](#enrolment), [import](#import) or [unenrolment](#unenrolment).
It MUST carry these out one at a time, in the order they are asked for, and MUST decide whether to refuse each when it carries it out, not when it is asked for.

Every change to the registration is a [deregistration](#deregistration), a [registration](#new-registration), or a deregistration followed by a registration.
Unenrolment is a deregistration.
Enrolment and import, once they succeed, are a deregistration of any registration the runtime holds followed by a registration of the new one.

The runtime MUST commit a change, together with everything it changes in the runtime's durable state, in one transaction, so that a restart finds either the state before the change or the state after it.

### Deregistration

A deregistration discards the registration, device key included, and takes effect at once.
The runtime MUST cancel every Canopy request in flight under the registration it discards, and MUST NOT act on any answer to one.
It MUST discard the time of the last [contact](#contact) and the outcomes of the latest [status reports](canopy-reporting.md#report-outcome) made under that registration.
It MUST clear the [`canopy_report_failed`](faults.md#reporting-faults) and `canopy_unreachable` faults.

### New registration

A registration stores the new registration and records when it was made.
No Canopy request under the new registration is in flight when it is stored, so a registration waits on nothing.

## Enrolment

An operator enrols the host by giving the runtime an enrolment ticket and its passphrase.

The runtime MUST ignore leading and trailing whitespace in a ticket.
It MUST refuse an enrolment, without contacting Canopy, when the passphrase does not decrypt the ticket, when the ticket is not one it can read, when its `v` is not `enroll-1`, when any member is missing or empty, when `server_id` is not a UUID, or when `api_url` is not an `https` URL.

The runtime MUST generate a fresh device key, an ECDSA P-384 key pair, for each enrolment.
It MUST claim the ticket's server record through the [enrolment exchange](#enrolment-exchange), proving that it holds the device key.
When Canopy accepts the claim, the runtime MUST deregister any registration it holds and register the new one, made of the ticket's API address, the identifiers Canopy answered with, and the device key.
When Canopy refuses the claim, or cannot be reached, the runtime MUST keep the registration it holds, if any, unchanged.
The runtime MUST give up an exchange that has not completed within 60 seconds of its first request, and treat it as Canopy not being reached.

> [!NOTE]
> Canopy replaces the server record's device with the one that enrolled, so the host that held the record before stops being accepted by Canopy.
> A runtime that stops after Canopy accepts the claim but before it registers leaves the server record bound to a key nobody holds; the operator issues a fresh ticket in Canopy and enrols again.

### Enrolment exchange

The exchange is two `POST` requests with JSON bodies, made over a [connection](#connection) to the ticket's API address that presents a certificate for the new device key.
Where the runtime reaches Canopy over its tailnet instead, it presents no certificate, sends the requests to the same paths prefixed with `/public` at Canopy's tailnet address, and adds `spki`, the device key's SubjectPublicKeyInfo in base64, to each body.

The first is a `POST` to `/servers/register/begin`.

| member | type | meaning |
| --- | --- | --- |
| `server_id` | string | the ticket's `server_id` |
| `token` | string | the ticket's `token` |

Canopy answers with `nonce`, a base64 string, and `channel_binding_required`, a boolean.
The runtime MUST treat an answer with `channel_binding_required` true as a refusal.

The runtime MUST then sign, with the device key, the bytes of the decoded nonce, followed by the 16 bytes of the server identifier, followed by the device key's SubjectPublicKeyInfo.

The second is a `POST` to `/servers/register/complete`.

| member | type | meaning |
| --- | --- | --- |
| `server_id` | string | the ticket's `server_id` |
| `nonce` | string | the `nonce` exactly as Canopy gave it |
| `signature` | string | the signature in DER, in base64, by ECDSA P-256 or ECDSA P-384 as the device key's curve requires |

Canopy accepts the claim by answering with `server_id` and `device_id`, the identifiers of the registration.
An answer with an error status is a refusal, whose reason is the title and detail of its problem details where it carries them.

## Unenrolment

An operator unenrols the host, which [deregisters](#deregistration) it.
The runtime MUST NOT contact Canopy to unenrol.

> [!NOTE]
> Canopy keeps the server record and its device after the host unenrols, until an operator archives it in Canopy or enrols another host as it.

## Export

An operator MAY export the host's registration, to [import](#import) it on another host.
The runtime MUST encrypt the registration under a passphrase it generates for that export alone, drawing at least 128 bits from a cryptographically secure random number generator, and MUST give the operator both.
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
The runtime MUST ignore leading and trailing whitespace in an export.
It MUST refuse an import that the passphrase does not decrypt, that is not in the [export](#export) format, whose `v` is not `registration-1`, that lacks any member or has one empty, whose `device_key` is neither an ECDSA P-256 nor an ECDSA P-384 private key, or whose `api_url` is not an `https` URL.
Otherwise the runtime MUST deregister any registration it holds and register the imported one, without contacting Canopy.

## Connection

Other than the enrolment exchange, the runtime MUST make every Canopy request itself, under the registration it holds, to the registration's API address.
It MUST authenticate each request as the registration's [device](#borrowed-terms), by presenting a certificate for the device key that it issues itself and replaces before it expires.
The runtime MAY instead reach Canopy over Canopy's tailnet, where the host is a node on it, authenticating by its tailnet identity, and MUST then fall back to the API address when Canopy refuses that identity.

The runtime MUST NOT send a Canopy request, the enrolment exchange included, over a connection whose server certificate does not validate for the host it connects to.

Other than the enrolment exchange, the runtime MUST NOT contact Canopy while the host is not enrolled, and every Canopy request it would make MUST fail at once.

## Canopy through the mesh

While the runtime cannot reach Canopy itself, it MUST send its Canopy requests through a [host node](../mesh/overview.md#host-node-and-device-node) of its [mesh](../overview.md#mesh) that can, where there is one.
This is a [built-in service](../mesh/services.md#built-in-services) of the mesh.
The runtime MUST NOT do so for the enrolment exchange, and MUST return to reaching Canopy itself once it can.

The [connection](#connection) MUST run from the runtime to Canopy as it would without the mesh, so that the host passing it on can neither read nor change it and Canopy authenticates the host that made the request.
A request answered this way is [contact](#contact).

A host MUST pass on its peers' connections only to the address of Canopy's API that it is itself enrolled with, and MUST refuse any other destination.
A host that is not enrolled MUST NOT pass any on.

> [!NOTE]
> A host whose own route is down therefore stays current in Canopy through an outage, and passing calls on gives no peer a way to the internet.

## Not-enrolled fault

While the host is not enrolled, the runtime MUST hold a [`canopy_not_enrolled`](faults.md#app-faults) fault against each app [relying on Canopy](canopy-reporting.md#relying-on-canopy), and MUST log each such fault when it files it.

## Unreachable fault

The runtime MUST record durably when it last made [contact](#contact) with Canopy, and MUST keep that record accurate to within one [report tick](canopy-reporting.md#report-tick) when it stops without warning.

While the host is enrolled and Canopy has not been contacted for 15 minutes, the runtime MUST hold a [`canopy_unreachable`](faults.md#reporting-faults) fault, and MUST log it when it files it.
The 15 minutes MUST run from the latest of the last contact, the moment the runtime started, and the moment of the last [registration](#new-registration).
A step in the system clock MUST NOT shorten or lengthen the time that has passed since the runtime started, since the last registration, or since a contact made since the runtime started.
The fault MUST say when Canopy was last contacted, or that it has not been since the host was enrolled, and that the host's network is the place to look.
A restart MUST NOT clear the fault.

> [!NOTE]
> A host is expected to go offline for a time and keep working, so a short outage files nothing, and the fault touches no app.
> Only a contact inherited from before the runtime started is held as a wall-clock time, being the one that has to survive a restart.
