---
id: CDNS
---

# Canopy DNS names

Applies to how the [runtime](../overview.md#runtime) registers the hostnames of its [apps](../overview.md#app)' ingresses with [Canopy](../overview.md#canopy), at addresses an operator sets for the [host](../overview.md#host), and withdraws them.

## Borrowed terms

| term | meaning |
| --- | --- |
| problem details | the HTTP error body of [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) |
| DNS name registration | Canopy's request by which an application sets the addresses one of its DNS names resolves to, per Canopy's [application DNS addresses](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/addresses.md) (ADR) |

## Terminology

### DNS addresses

The addresses an operator sets for the host's DNS names to resolve to.

### DNS registration

The operator's setting, on or off, for whether the runtime registers and withdraws DNS names.

### Candidate

A hostname, other than an [internal name](tls/certificates.md#internal-name), declared by an [ingress](../language/ingress.md) of an app [relying on Canopy](canopy-reporting.md#relying-on-canopy) whose [install phase](../overview.md#install-phase) is not `NotInstalled`, whatever the ingress's termination.

### Accepted registration

The runtime's record that Canopy accepted a registration of a hostname: the addresses it was registered with, the application type it was registered under, if any, and when Canopy accepted it.

## Settings

The runtime MUST store the DNS addresses and DNS registration durably, apart from the [Canopy registration](canopy.md#registration), so that they survive a [deregistration](canopy.md#deregistration).
DNS registration MUST be off until an operator turns it on.
An operator MAY set the DNS addresses, and turn DNS registration on or off, whether or not the host is [enrolled](canopy.md#enrolled).

### Addresses

The DNS addresses are a list of IPv4 and IPv6 addresses, in any mix, in the order the operator gave them.
The runtime MUST refuse a list holding an unspecified, loopback, multicast or link-local address, an IPv4 broadcast address, or the same address twice.
The runtime MUST accept any other address, whether or not the host holds it.

> [!NOTE]
> A host behind NAT holds none of the addresses it is reached at, and a site reached through a port forward or load balancer may be reached at an address other than the one the host's own traffic leaves from.
> Publishing an address grants nothing to whoever publishes it, and Canopy does not verify addresses either.

The runtime MUST refuse to turn DNS registration on while the DNS addresses are empty, and MUST refuse to empty them while DNS registration is on.

> [!NOTE]
> Canopy reads a registration naming no addresses as a withdrawal, so an empty list would withdraw every name rather than publish one.

### Turning registration off

While DNS registration is off, the runtime MUST NOT register or withdraw any DNS name.
Turning DNS registration off MUST discard every accepted registration and every refusal the runtime holds, and MUST leave every DNS name registered with Canopy as it is.

> [!NOTE]
> Turning registration off hands the names to Canopy's administrators, who can withdraw them there or keep them published, as when a host is handed to another party who still needs its names for a while.
> Discarding the accepted registrations is what keeps turning registration back on from withdrawing names that stopped being candidates while it was off.

## Registering

While the host is enrolled and DNS registration is on, the runtime MUST register each candidate with Canopy at the DNS addresses.
The runtime MUST ask about every candidate, and MUST NOT withhold a request on the strength of what Canopy has said about the server's applications or entitlements.

> [!NOTE]
> Canopy records a request for a name it cannot place as one an administrator can declare, so asking is how a name comes to be published.

The runtime MUST register a candidate when it holds no accepted registration for it, when the accepted registration's addresses differ from the DNS addresses, and when a day has passed since Canopy last accepted it.

> [!NOTE]
> The daily registration restores a name Canopy has lost, and asks for nothing Canopy does not already hold otherwise.

The runtime MUST make at most one request per hostname at a time, however many apps declare it.

### Requests

A registration is a `POST` to `/names/register` over the runtime's [Canopy connection](canopy.md#connection), with a JSON body:

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the hostname |
| `addresses` | array of string | yes | the DNS addresses, for a registration; empty, for a [withdrawal](#withdrawing) |
| `application_type` | string | no | the Canopy application type |

A registration MUST carry `application_type` when the apps relying on Canopy that declare the hostname share exactly one type, and MUST omit it otherwise.

### Schedule

The runtime MUST register and withdraw DNS names only on a [report tick](canopy-reporting.md#report-tick) whose [Seedling report](canopy-reporting.md#seedling-report) succeeded.
The runtime SHOULD make its requests one at a time, SHOULD make no more than 8 in one tick, and SHOULD start none once 20 seconds of the tick have passed.
A tick that stops early SHOULD resume, on the next tick, after the last hostname it asked about.

## Withdrawing

While the host is enrolled and DNS registration is on, the runtime MUST withdraw each hostname for which it holds an accepted registration and which is not a candidate.
A withdrawal is a request with `addresses` empty, carrying the `application_type` of the accepted registration it withdraws, if that registration had one.
When Canopy accepts a withdrawal, the runtime MUST discard the hostname's accepted registration.

A hostname that becomes a candidate again before its withdrawal is accepted MUST be registered as any candidate is, and MUST NOT be withdrawn.

> [!NOTE]
> A hostname stops being a candidate when the last app declaring it is uninstalled, drops the ingress, or drops its Canopy application type.
> Canopy ends an application's hold on a name once it withdraws the name's records, so a withdrawn name is free for another application to publish.

## Answers

An answer Canopy gives with a success status is a JSON object, of which the runtime reads these members.

| member | type | meaning |
| --- | --- | --- |
| `addresses` | array of string | the addresses Canopy will publish |
| `published` | boolean | whether the addresses Canopy has published match those registered |
| `last_error` | string or null | why Canopy's last attempt to publish failed, if one did |

The runtime MUST classify an answer with an error status by its status and the problem details `type` member, of the form `/errors/<cause>`:

| status | cause | classification |
| --- | --- | --- |
| 403 | `dns-name-denied`, `dns-name-undeclared`, `auth-insufficient-permissions`, `name-not-entitled` | refusal |
| 409 | `dns-name-type-mismatch`, `name-management-paused`, `conflict` | refusal |
| any other | any other, or none | unavailable |

A failure to make [contact](canopy.md#contact) with Canopy MUST be classified as unavailable.

The runtime MUST act on each answer:

- accepted, for a registration: record an accepted registration with the addresses and application type sent, and record `published` and `last_error`;
- accepted, for a withdrawal: discard the accepted registration;
- refusal: record the refusal and its reason, and ask again about the hostname no sooner than an hour later;
- unavailable: record the reason, and ask again on the next report tick.

A withdrawal refused as `dns-name-denied` or `dns-name-undeclared` MUST also discard the hostname's accepted registration.

> [!NOTE]
> Either refusal says the hostname is not one this host's application holds, whether an administrator released or denied it in Canopy, so there is nothing left for the host to withdraw.

A refusal MUST NOT file a fault.

> [!NOTE]
> A host whose apps declare names an operator never meant to publish through Canopy, such as names outside the domains Canopy manages, would otherwise hold a fault for as long as the apps run.
> Canopy files its own `dns-records` check against the application while it fails to publish a name it accepted.

## Failure fault

The runtime MUST record durably, for each hostname, when the requests about it began to be classified unavailable for a cause other than a failure to make contact, and MUST discard that record on the next answer classified otherwise.
While every such request about a hostname for a day has been classified unavailable for such a cause, the runtime MUST hold a [`canopy_dns_failed`](faults.md#ingress-and-service-faults) fault for the hostname, and MUST log it when it files it.
The fault MUST name the hostname and carry the latest reason.
The runtime MUST clear the fault when Canopy next accepts or refuses a request about the hostname, when DNS registration is turned off, on a deregistration, and when the hostname is neither a candidate nor holds an accepted registration.

> [!NOTE]
> A failure to make contact is the host's network, which [`canopy_unreachable`](canopy.md#unreachable-fault) covers; an error Canopy keeps giving for one name is a defect on one side or the other, which waits a day so that a passing fault in Canopy files nothing.

Before recording a reason Canopy gave, the runtime MUST replace each control character in it with a space, and MUST keep at most its first 500 characters.

## Registration changes

On a [deregistration](canopy.md#deregistration), the runtime MUST discard every accepted registration and every refusal it holds, together with the waits they set.
It MUST keep the DNS addresses and DNS registration.

> [!NOTE]
> Names registered under the discarded registration stay in Canopy, where they belong to that machine's applications.

## Address suggestions

The runtime MUST offer an operator suggestions for the DNS addresses: the host's [public addresses](host.md#public-addresses) and its [local addresses](host.md#local-addresses).
The public addresses suggested MUST be those the runtime last found, and the runtime MUST look them up afresh, whether or not the host is enrolled, when it has found none for a family in which the host has egress.
The runtime MUST NOT set the DNS addresses from a suggestion unless an operator chooses it.

## Address mismatch

The runtime MUST report a DNS address as mismatched when the host has a public address in the DNS address's family, the DNS address is not that public address, and the DNS address is not one of the host's local addresses.
A mismatch MUST NOT file a fault, and MUST NOT change what the runtime registers.

> [!NOTE]
> A mismatch is most often a site whose public address has changed under it, which is for the operator to confirm before the names move.
> A host publishing its local addresses for a site's own network shows no mismatch.
