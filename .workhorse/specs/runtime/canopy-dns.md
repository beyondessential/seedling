---
id: CDNS
---

# Canopy DNS names

Applies to how the [runtime](../overview.md#runtime) publishes the hostnames of its [apps](../overview.md#app)' ingresses and of its [site ingresses](../overview.md#site-ingress) through [Canopy](../overview.md#canopy), at addresses an operator sets for the [host](../overview.md#host), and withdraws them.

## Borrowed terms

| term | meaning |
| --- | --- |
| problem details | the HTTP error body of [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) |
| name registration | Canopy's request by which an application sets the addresses one of its DNS names resolves to, per Canopy's [application DNS addresses](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/addresses.md) (ADR); naming no addresses withdraws the name |

## Terminology

### DNS addresses

The addresses an operator sets for the host's DNS names to resolve to.

### DNS publishing

The operator's setting, on or off, for whether the runtime publishes its candidates through Canopy.

### Candidate

A hostname, other than an [internal name](tls/certificates.md#internal-name) or a [tailnet name](tls/certificates.md#tailnet-name), that either of these makes a candidate:

- an [ingress](../language/ingress.md) declaring it, whatever the ingress's termination, of an app [relying on Canopy](canopy-reporting.md#relying-on-canopy) whose [install phase](../overview.md#install-phase) is not `NotInstalled`;
- a [site ingress](site-resources.md#site-ingresses) with that hostname and at least one [attachment](site-resources.md#attachments), whatever its attachments' protocols and targets and whatever its [TLS provisioning mode](site-resources.md#tls-provisioning-modes).

### Accepted name

A hostname for which Canopy has accepted a name registration naming addresses that no [withdrawal](#withdrawing) or [refusal](#answers) has since ended, recorded with the addresses and the time of the latest such registration Canopy accepted, and with the application type of the latest that carried one, if any did.

## Settings

The runtime MUST store the DNS addresses and DNS publishing durably, with when an operator last changed either, apart from the [Canopy registration](canopy.md#registration), so that they survive a [deregistration](canopy.md#deregistration).
DNS publishing MUST be off until an operator turns it on.
An operator MAY set the DNS addresses, and turn DNS publishing on or off, whether or not the host is [enrolled](canopy.md#enrolled).

### Addresses

The DNS addresses are a list of IPv4 and IPv6 addresses, in any mix, in the order the operator gave them.
The runtime MUST store each address in its canonical text form, an IPv4-mapped IPv6 address as the IPv4 address it maps, and MUST compare addresses by value.
The runtime MUST refuse a list holding an unspecified, loopback, multicast or link-local address, the IPv4 broadcast address `255.255.255.255`, or the same address twice.
The runtime MUST accept any other address, whether or not the host holds it.

> [!NOTE]
> A host behind NAT holds none of the addresses it is reached at, and a site reached through a port forward or load balancer may be reached at an address other than the one the host's own traffic leaves from.
> Publishing an address grants nothing to whoever publishes it, and Canopy does not verify addresses either.

The runtime MUST refuse to turn DNS publishing on while the DNS addresses are empty, and MUST refuse to empty them while DNS publishing is on.

> [!NOTE]
> Canopy reads a name registration naming no addresses as a withdrawal, so an empty list would withdraw every name rather than publish one.

## Publishing

While the host is enrolled and DNS publishing is on, the runtime MUST register each candidate with Canopy at the DNS addresses.
The runtime MUST ask about every candidate, and MUST NOT withhold a request on the strength of what Canopy reports about the server's applications or entitlements other than in its answers to name registrations.

> [!NOTE]
> Canopy records a request for a name it cannot place as one an administrator can declare, so asking is how a name comes to be published.

The runtime MUST register a candidate when it is not an accepted name, when its accepted addresses differ, as a set, from the DNS addresses, when a day has passed since Canopy last accepted it, and, while Canopy last answered that it has not yet published the addresses, when an hour has passed since that answer.

> [!NOTE]
> Registering a name again at the addresses Canopy already holds changes nothing in Canopy, and its answer is how the host learns whether the name has since been published.
> The daily registration restores a name Canopy has lost.

The runtime MUST make at most one request per hostname at a time, however many apps and site ingresses declare it.

## Withdrawing

While the host is enrolled, the runtime MUST withdraw each accepted name that is not a candidate, and, while DNS publishing is off, every accepted name.
A withdrawal is a name registration naming no addresses, carrying the application type recorded for the accepted name, if one is.
When Canopy accepts a withdrawal, the hostname MUST stop being an accepted name.

A hostname that becomes a candidate again while DNS publishing is on, before its withdrawal is accepted, MUST be registered as any candidate is, and MUST NOT be withdrawn.

When a registration of a candidate would carry an application type, and a different one is recorded for its accepted name, the runtime MUST withdraw the hostname under the accepted name's type, and MUST register it under the new type only once that withdrawal is accepted.
When the registration would carry none, or none is recorded for the accepted name, the runtime MUST NOT withdraw the hostname on that account, and its next registration carries the type, or none, that [requests](#requests) gives it.

> [!NOTE]
> Canopy refuses a name registered under one application to another, so the host releases the name from the application that holds it before claiming it for the next.
> A registration without a type goes to whichever application holds the name, so a hostname that passes between an app's ingress and a site ingress stays published throughout.
> Such a registration leaves the name with the application that held it, so the type recorded earlier still says which application that is.

While the runtime cannot tell whether a hostname is a candidate, because the definition or install phase of an app that may declare it, or the site ingresses, cannot be read, it MUST neither register nor withdraw the hostname.
While it cannot read the DNS settings or its [records](#records), it MUST make no name registration, and MUST log the failure.

> [!NOTE]
> The candidates are worked out afresh from every app and site ingress, so one that cannot be read would otherwise look like one that declares nothing, and its names would be withdrawn.

> [!NOTE]
> A hostname stops being a candidate once no app or site ingress makes it one: the apps declaring it are uninstalled, drop the ingress or drop their Canopy application type, and the site ingresses with it are deleted or lose their last attachment.
> Turning DNS publishing off is how an operator unpublishes the host's names without an administrator in Canopy.
> Canopy ends an application's hold on a name once it withdraws the name's records, so a withdrawn name is free for another application to publish, and publishing it again needs the application to still hold its DNS records grant.

## Requests

A name registration is a `POST` to `/names/register` over the runtime's [Canopy connection](canopy.md#connection), with a JSON body:

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the hostname |
| `addresses` | array of string | yes | the DNS addresses, to publish; empty, to [withdraw](#withdrawing) |
| `application_type` | string | no | the Canopy application type |

A registration publishing a candidate MUST carry `application_type` when the apps that make the hostname a candidate share exactly one type, and MUST omit it otherwise.
A site ingress that makes the hostname a candidate MUST NOT count towards the type, whatever its attachments forward to.

> [!NOTE]
> A site ingress can forward to apps of several types or to none, and a type taken from its targets would change as attachments come and go.
> Canopy works out which application a registration without a type is for, and puts one it cannot place before an administrator, who assigns the name once.
> On a host that reports no applications there is none to assign it to, so Canopy goes on refusing the name.

### Schedule

The runtime MUST make name registrations only on a [report tick](canopy-reporting.md#report-tick) whose [Seedling report](canopy-reporting.md#seedling-report) succeeded.
The runtime SHOULD make its name registrations one at a time and never alongside a [certificate request](tls/canopy.md#requests), SHOULD make them after the tick's certificate requests, SHOULD make no more than 8 in one tick, and SHOULD start none once 20 seconds of the tick have passed, counting the time its certificate requests took.
A tick that stops early SHOULD resume, on the next tick, after the last hostname it asked about.

## Answers

An answer Canopy gives with a success status is a JSON object, of which the runtime reads only `published`, a boolean saying whether the addresses Canopy has published match those registered.
The runtime MUST classify a success answer it cannot read, or that lacks `published`, as unavailable.

The runtime MUST classify an answer with an error status by its status and the problem details `type` member, of the form `/errors/<cause>`:

| status | cause | classification |
| --- | --- | --- |
| 403 | `dns-name-denied`, `dns-name-undeclared`, `auth-insufficient-permissions`, `name-not-entitled` | refusal |
| 409 | `dns-name-type-mismatch`, `name-management-paused`, `conflict` | refusal |
| any other | any other, or none | unavailable |

A failure to make [contact](canopy.md#contact) with Canopy MUST be classified as unavailable.

The runtime MUST act on each answer:

- accepted, for a candidate: record the hostname as an accepted name, with the addresses sent and the application type sent, or the type already recorded for it where none was sent, and record `published`;
- accepted, for a withdrawal: the hostname stops being an accepted name;
- refusal: record the refusal and its reason, and register the hostname again no sooner than an hour later, or withdraw it again no sooner than an hour later after a refused withdrawal;
- unavailable: record the reason, and ask again on the next report tick.

A wait set by a refused registration MUST NOT hold back a withdrawal of the hostname.
The runtime MUST clear every wait when an operator changes the DNS settings, and MUST clear a hostname's wait when an operator [retries](../interface/canopy.md#retrying-a-dns-name) it.

> [!NOTE]
> An administrator who grants a name in Canopy should not have to wait out the host's back-off before it is published.

A registration or withdrawal refused as `dns-name-denied` or `dns-name-undeclared` MUST also end the hostname being an accepted name.

> [!NOTE]
> Either refusal says the hostname is not one this host's application holds, whether an administrator released or denied it in Canopy, so there is nothing left for the host to withdraw, and nothing to show as accepted.

A withdrawal refused for any cause other than `auth-insufficient-permissions` or `name-management-paused` MUST also end the hostname being an accepted name.

> [!NOTE]
> The other refusals of a withdrawal, such as the name lying outside every domain Canopy manages, do not pass with time, while an administrator can restore the application's permissions or resume name management.

A refusal MUST NOT file a fault.

> [!NOTE]
> A host whose apps and site ingresses declare names an operator never meant to publish through Canopy, such as names outside the domains Canopy manages, would otherwise hold a fault for as long as the apps run.
> Canopy files its own `dns-records` check against the application while it fails to publish a name it accepted.

Before recording a reason Canopy gave, the runtime MUST replace each control character in it with a space, and MUST keep at most its first 500 characters.

## Records

The runtime MUST record durably each accepted name, each refusal with the wait it sets, and the latest request about each hostname with its outcome.
Before it sends a name registration naming addresses, the runtime MUST record durably that it is sending it.
A hostname about which the runtime sent a name registration naming addresses, and read no answer to it, MUST count as an accepted name for [withdrawing](#withdrawing), and wherever an operator is told which names are accepted, until Canopy answers a later request about the hostname.

> [!NOTE]
> Canopy may have committed a registration whose answer never reached the host, so a name whose fate is unknown is withdrawn as if it were published.
> Withdrawing a name Canopy does not hold for the application declares it there for an administrator to see, which is less harm than public records nobody will remove.

## Failure fault

The runtime MUST record durably, for each hostname, when the requests about it began to be classified unavailable for a cause other than a failure to make contact, and MUST discard that record on the next answer classified otherwise.
Once a request about a hostname is classified unavailable for such a cause a day or more after that record began, the runtime MUST hold a [`canopy_dns_failed`](faults.md#ingress-and-service-faults) fault for the hostname until it clears, and MUST log it when it files it.
The fault MUST name the hostname and carry the latest reason.
The runtime MUST clear the fault when Canopy next accepts or refuses a request about the hostname, on a deregistration, and when the runtime has no request left to make about the hostname.

> [!NOTE]
> A failure to make contact is the host's network, which [`canopy_unreachable`](canopy.md#unreachable-fault) covers; an error Canopy keeps giving for one name is a defect on one side or the other, which waits a day so that a passing fault in Canopy files nothing.

## Registration changes

On a [deregistration](canopy.md#deregistration), the runtime MUST discard every accepted name, every refusal and every failure it has recorded, together with the waits they set, and MUST NOT withdraw any name.
It MUST keep the DNS addresses and DNS publishing.
While the runtime [cannot read the registration](canopy.md#unreadable-registration), it MUST keep every accepted name, refusal and failure it has recorded.

> [!NOTE]
> Names published under the discarded registration stay in Canopy, where they belong to that machine's applications, and an administrator there decides what becomes of them, as when a host is handed to another party who still needs its names for a while.
> Enrolling again therefore never withdraws a name: with nothing recorded as accepted, the runtime only registers its candidates.

## Address suggestions

The runtime MUST offer an operator suggestions for the DNS addresses: the host's [public addresses](host.md#public-addresses) and its [local addresses](host.md#local-addresses).
The public addresses suggested MUST be those the runtime last found, and the runtime MUST look them up afresh, whether or not the host is enrolled, and wait for that lookup within its bound before suggesting, when it has found none for a family in which the host has egress or the address it last found is more than an hour old.
The runtime MUST NOT set the DNS addresses from a suggestion unless an operator chooses it.

## Address mismatch

The runtime MUST report a DNS address as mismatched when the host has a public address in the DNS address's family, the DNS address is not that public address, and the DNS address is not one of the host's local addresses.
A mismatch MUST NOT file a fault, and MUST NOT change what the runtime publishes.

> [!NOTE]
> A mismatch is most often a site whose public address has changed under it, which is for the operator to confirm before the names move.
> A host publishing its local addresses for a site's own network shows no mismatch.
