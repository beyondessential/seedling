---
id: TCAN
---

# Canopy certificates

Applies to the Canopy [strategy](certificates.md#strategy), by which the [runtime](../../overview.md#runtime) obtains a [managed hostname](certificates.md#managed-hostname)'s certificate from Canopy, and to hostnames pinned to Canopy.

## Borrowed terms

| term | meaning |
| --- | --- |
| certificate signing request (CSR) | a PKCS #10 certification request, per [RFC 2986](https://www.rfc-editor.org/rfc/rfc2986) |
| problem details | the HTTP error body of [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) |
| base64 | the encoding of [RFC 4648](https://www.rfc-editor.org/rfc/rfc4648) §4 |

## Applicability and availability

Canopy applies to a hostname when the hostname is neither an [internal name](certificates.md#internal-name) nor a [tailnet name](certificates.md#tailnet-name), and either of these [declares](certificates.md#managed-hostname) it:

- an app with a [Canopy application type](../../language/app.md#canopy-type);
- a [site ingress](../site-resources.md#site-ingress).

Canopy is available for a hostname it applies to while the host is [enrolled](../canopy.md#enrolled).

Seedling holds the key and submits a CSR; Canopy proves control of the name, issues, and renews.
Requests travel over the runtime's [Canopy connection](../canopy.md#connection).

The runtime MUST NOT withhold a request on the strength of the entitlements Canopy reports for the server.

> [!NOTE]
> A request is how an operator in Canopy learns that a hostname wants a certificate and comes to authorise it.
> Waiting for the operator to set the name up first would make setting up a hostname a race over who configures it first.

## Keys

The runtime MUST generate the key pair for a Canopy certificate itself, and SHOULD generate an ECDSA key on curve P-384.
It MUST store the private key encrypted at rest with the [secret key](../secrets.md#secret-key) before the first request that uses it, and MUST send Canopy only a CSR.

The runtime MUST reuse a hostname's key for every request until Canopy reports the key condemned or its certificate revoked, or asks for the key to be [replaced](#key-replacement).

> [!NOTE]
> Asking again with the same key returns the order Canopy already holds, and opens no new one.

### Key replacement

When the runtime acts on an answer to a request made with the hostname's key that is classified key retired, or that has `key_should_be_replaced` true and is not classified revoked, the runtime MUST then generate a new key, which becomes the hostname's key, and request a certificate for it.
It MUST go on asking for the new key's certificate on every report tick until Canopy delivers or refuses, and MUST go on serving the certificate it holds until then.
When acting on the answer stored a certificate for the old key and so ended the hostname's [cycle](chains.md#cycle), the runtime MUST record the new key's order against the cycle that starts at the stored certificate's [renewal point](certificates.md#renewal-point).

> [!NOTE]
> Canopy decides which keys are too weak to keep, and spreads the replacements over a certificate's lifetime, so the threshold lives in one place.
> A key Canopy does not ask to replace is reused, so the renewals Canopy carries out with it are collected rather than discarded.
> Recording the order against that later cycle keeps it asked about without bringing forward the point at which a strategy after Canopy takes over.

## Requests

The runtime MUST make at most one request per hostname at a time, however many apps declare it.
A request is a `POST` to `/certificates/request` with a JSON body:

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the hostname |
| `csr` | string | yes | the CSR, DER, base64 |
| `application_type` | string | no | the Canopy application type |

The CSR's SAN set MUST name exactly the hostname.
A wildcard policy MUST result in a request for each concrete hostname it matches, and never in a request for the wildcard.
The request MUST carry `application_type` when the typed apps declaring the hostname share exactly one type, and MUST omit it otherwise.
A site ingress declaring the hostname MUST NOT count towards the type, whatever its attachments forward to.

> [!NOTE]
> Canopy works out which application a request without a type is for, and puts one it cannot place before an administrator, who assigns the name once.

The runtime MUST ask Canopy about certificates only on a [report tick](../canopy-reporting.md#report-schedule) whose [Seedling report](../canopy-reporting.md#seedling-report) succeeded.
The runtime SHOULD make its requests one at a time, and never alongside a [name registration](../canopy-dns.md#requests), SHOULD make no more than 8 in one tick, and SHOULD start none once 20 seconds of the tick have passed.
A tick that stops early SHOULD resume, on the next tick, after the last hostname it asked about.

## Collection

Canopy answers a first request as pending, and delivers the certificate when asked again.

While an order is open for a hostname, the runtime MUST ask again on every report tick, whichever strategy is responsible.
Once a Canopy certificate serving a hostname reaches its [renewal point](certificates.md#renewal-point), the runtime MUST ask again on every report tick until it has stored a certificate expiring later than the one it holds.
The runtime MUST NOT ask Canopy about a hostname except to open an order while Canopy is the hostname's responsible strategy, to collect as this section specifies, or to request a certificate for a new key as [revocation](#revocation) or [key replacement](#key-replacement) specifies.
The runtime MUST NOT ask Canopy, for any of these, about a hostname whose [strategy chain](chains.md#strategy-chain) does not hold `canopy`.

> [!NOTE]
> Asking from the renewal point is how the runtime collects a renewal Canopy has carried out.
> A hostname pinned to another strategy is not asked about, since a renewal collected from Canopy would be served ahead of the certificate the operator chose.

After a refusal in the current [cycle](chains.md#cycle), the runtime MUST NOT ask to collect a renewal until the next cycle.
After a refusal, a failed order or a rejected CSR, the runtime MUST NOT ask again for that hostname until the [after-failure interval](certificates.md#after-failure-interval) has passed, unless an operator retries it.

## Registration changes

On a [deregistration](../canopy.md#deregistration), the runtime MUST discard every open Canopy order, and every refusal, failed order and rejected CSR it has recorded from Canopy, together with the after-failure waits they set.
A hostname whose order is discarded MUST then follow its chain as though it had no order open, passing to the next strategy where Canopy is not available for it.
The runtime MUST keep each hostname's Canopy key, and every certificate it has stored.

> [!NOTE]
> Deregistration ends every Canopy operation under the registration it discards, and what Canopy said under one registration is no guide to what it will say under the next.

## Answers

An answer Canopy gives with a success status is a JSON object, of which the runtime reads these members.

| member | type | meaning |
| --- | --- | --- |
| `state` | string | the order's state: `pending`, `issued`, `failed` or `revoked` |
| `usable` | boolean | whether `chain` can be served |
| `revoked` | boolean | whether the certificate has been revoked |
| `key_must_be_replaced` | boolean | whether the key is condemned, so that a new key is needed before asking again |
| `key_should_be_replaced` | boolean | whether Canopy asks for the key to be replaced, while its certificate stays usable |
| `chain` | string or null | the certificate chain in PEM, once Canopy holds one |
| `last_error` | string or null | why Canopy's last attempt to issue failed, if one did |

The runtime MUST classify each answer to a request as follows.

An answer Canopy gave with a success status, by its members:

| answer | classification |
| --- | --- |
| `key_must_be_replaced` true | [revoked](#revocation) |
| `revoked` true | revoked |
| `usable` true, with a `chain` | issued |
| `state` `pending` | pending |
| `state` `failed` | order failed, with `last_error` as the reason |
| `state` `revoked` | revoked |
| anything else | unavailable |

The first row that matches an answer decides its classification.

An answer with an error status, by its status and the problem details `type` member, of the form `/errors/<cause>`:

| status | cause | classification |
| --- | --- | --- |
| 403 | `auth-insufficient-permissions`, `name-not-entitled`, `dns-name-denied` | [refusal](chains.md#refusal) |
| 409 | `conflict`, `dns-name-type-mismatch` | refusal |
| 409 | `certificate-key-compromised` | revoked |
| 409 | `certificate-key-retired` | key retired |
| 400 | `bad-request` | CSR rejected |
| any other | any other, or none | unavailable |

> [!NOTE]
> Canopy retires a key once a certificate for a newer key for the same name is issued, as happens to a host restored from an old backup.
> Canopy no longer renews the retired key's certificate but does not revoke it, so it stays servable until its replacement arrives.

A failure to make [contact](../canopy.md#contact) with Canopy, and the host not being enrolled, MUST be classified as unavailable.

The runtime MUST act on each classification:

- issued: store the certificate, as [accepting a certificate](#accepting-a-certificate) specifies;
- pending: record the order as open;
- refusal: record the refusal and its reason, and apply it to the chain as [refusal handling](chains.md#refusal-handling) specifies when Canopy is the responsible strategy;
- order failed, or CSR rejected: record the reason, and ask again no sooner than the after-failure interval;
- unavailable: record the reason, and ask again on the next report tick;
- revoked: proceed as [revocation](#revocation) specifies;
- key retired: proceed as [key replacement](#key-replacement) specifies.

None of order failed, CSR rejected, unavailable and key retired is a refusal.
If the runtime fails to put a request at all, for a cause of its own, it MUST record the reason and ask again no sooner than the after-failure interval.

> [!NOTE]
> Only a cause Canopy names in its own form counts, so an error from anything between the runtime and Canopy is retried rather than read as a refusal, which would move the hostname off Canopy for the rest of the cycle.

Before recording a reason Canopy gave, the runtime MUST replace each control character in it with a space, and MUST keep at most its first 500 characters.

## Accepting a certificate

The runtime MUST store a chain Canopy issued only if the leaf's SAN set is exactly the hostname, the leaf is inside its validity window, and the leaf's public key is the key the runtime holds for the hostname.
A chain that fails any of these checks MUST be classified as unavailable, with the failed check as the reason.

While a Canopy certificate for the hostname is active, the runtime MUST store an issued chain only if both expiries are recorded and the new one is later; otherwise the answer MUST be treated as pending.

A stored Canopy certificate has origin `canopy`.
The runtime MUST store it, and retire the certificates it [supersedes](certificates.md#supersession), in one transaction, and MUST record the end of the cycle in the same transaction.

## Revocation

The runtime learns of a revocation from an answer to a request, and from the certificates Canopy lists as held for the server in the [response to each Seedling report](../canopy-reporting.md#report-response).
That list is the response's `certificates` member, an array of objects of which the runtime reads these members.

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the hostname the certificate covers |
| `key_fingerprint` | string | the [fingerprint](../../overview.md#fingerprint) of the certified key |
| `revoked` | boolean | whether the certificate has been revoked |
| `key_must_be_replaced` | boolean | whether the certified key is condemned |

The runtime MUST match a listed certificate to a stored Canopy certificate when `name` equals the stored certificate's hostname and `key_fingerprint` equals the fingerprint of its key, each ignoring ASCII case.
A listed certificate with `revoked` or `key_must_be_replaced` true condemns the stored certificate it matches.

When a Canopy certificate is condemned, the runtime MUST stop serving it at once and MUST destroy its key, whether or not the tick has room for further requests.
If no cycle is running for the hostname, one MUST start, with the condemned certificate as the one being replaced.
If the hostname's chain has a strategy after Canopy, the hostname MUST pass at once to it and stay there until the next cycle.
A hostname whose chain is Canopy alone MUST stay with Canopy.
The runtime MUST generate a new key, and MUST request a certificate for it, on this tick if the tick has room and otherwise on a later one, and MUST go on asking for it until Canopy delivers or refuses.

## Serving and observation

A Canopy certificate MUST be served like any other runtime-managed certificate, per [serving](certificates.md#serving), and ranked against other certificates covering the hostname per [certificate selection](certificates.md#certificate-selection).

A Canopy certificate a lookup answers with MUST count as the hostname's [served certificate](certificates.md#served-certificate), so that it satisfies [`rt.warm_certs`](../../language/rt.md#certificate-warming) barriers.
An open Canopy order MUST count as an acquisition in progress for the hostname's [certificate status](certificates.md#certificate-status).

## Attempt log entries

Each Canopy order MUST be one entry in the [attempt log](certificates.md#attempt-log), opened by the request that creates it and closed when the certificate is stored, the order fails, Canopy refuses, or the order is discarded, on a [deregistration](#registration-changes) or because Canopy [left the hostname's chain](chains.md#fall-through).
An entry whose order is discarded MUST close as `failure`, with an error saying which.
Asking again about an open order MUST NOT add an entry.

## Faults

The runtime MUST hold a fault of kind `canopy_certificate_failed` against each ingress and site ingress declaring a hostname while any of these holds, unless the hostname is served a usable certificate and its responsible strategy has a fall-through point it has not reached:

- Canopy is the responsible strategy for the hostname and cannot be asked about it;
- the hostname is [pinned to Canopy](#hostnames-pinned-to-canopy) and Canopy cannot be asked about it;
- the hostname's chain includes Canopy, and the last answer Canopy gave for the hostname rejected the runtime's CSR;
- the hostname's chain includes Canopy, a cycle is running, no usable certificate serves the hostname, and a reason is recorded for the responsible strategy's last failure;
- the hostname's chain includes Canopy and at least one other strategy, and a cycle replacing a certificate has reached the last of them.

The fault MUST name the hostname and the reason.
The runtime MUST clear the fault when none of these holds, or when the ingress or site ingress no longer declares the hostname.
The runtime MUST bring these faults into line on every report tick, whether or not the Seedling report succeeded, and MUST log each fault it files.

> [!NOTE]
> A hostname excepted from the fault has a chain still working on its certificate.

## Hostnames pinned to Canopy

A hostname [pinned](chains.md#pinned-chains) to `canopy`, by a [policy](certificates.md#policies) or by a [site ingress](../site-resources.md#tls-provisioning-modes), has Canopy as the only strategy in its chain.

> [!NOTE]
> Pinning to Canopy suits a hostname whose traffic does not yet reach the host, for which an HTTP-01 challenge could not succeed.

Such a hostname follows [cycles](chains.md#cycles) and [hostnames with no certificate](chains.md#hostnames-with-no-certificate): a usable certificate is left alone until its renewal point, and a failing or refused request is retried without limit, with the fault of [faults](#faults) held while it fails.
Canopy MUST NOT be skipped for such a hostname because the host is not enrolled.

When Canopy cannot be asked about a hostname pinned to it because Canopy does not [apply](#applicability-and-availability) to it, the `canopy_certificate_failed` fault MUST say that no app with a Canopy type and no site ingress declares it.
It clears when Canopy applies to the hostname, when the hostname is no longer pinned to Canopy, or when no ingress or site ingress declares the hostname.
