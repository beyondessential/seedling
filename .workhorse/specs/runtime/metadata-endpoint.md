---
id: META
---

# Metadata endpoint

Applies to the HTTP service the [runtime](../overview.md#runtime) serves to pods at the [metadata endpoint](infrastructure.md#metadata-endpoint), how it tells which app is calling, and the Canopy identity tokens it obtains for apps.

## Borrowed terms

| term | meaning |
| --- | --- |
| identity token, audience | a token Canopy signs naming a machine or one of its applications, and the relying party it is for, per Canopy's [identity tokens](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/identity-tokens.md) (IDT) |
| problem details | the HTTP error body of [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) |
| `Forwarded` | the HTTP header of [RFC 7239](https://www.rfc-editor.org/rfc/rfc7239) by which a proxy discloses the request it forwards, and `X-Forwarded-For` its older, unstandardised form |

## Callers

The runtime MUST serve HTTP/1.1 at the metadata endpoint.
The runtime MUST attribute each connection to the pod instance, or [shell session](../interface/shells.md#shell-session), whose [pod network](infrastructure.md#pod-network) the connection arrives on.
The runtime MUST refuse a connection whose source address lies outside the prefix of the pod network it arrives on.
A connection from a shell session's container is attributed to the session's [job](../language/job.md), and so to the job's app.

> [!NOTE]
> The calling app is known from where the request comes from, so a container holds no credential of its own to present, and none that could leak.

## Request guard

The runtime MUST refuse a request that does not carry the header `Metadata-Flavor` with exactly the value `Seedling`, matched with its case, or that carries a `Forwarded` or `X-Forwarded-For` header, as [refusals](#refusals) gives.

> [!NOTE]
> A workload that can be made to fetch a URL of an attacker's choosing cannot set a header on that fetch, and a proxy forwarding a request on another's behalf marks it as forwarded, so neither can obtain what the endpoint serves.

## Identity tokens

A pod asks for an identity token with `GET /identity-token?audience=<audience>`, where `<audience>` is the audience of the relying party the token is for.
The runtime MUST match the audience with its leading and trailing whitespace removed.

For each request it does not refuse, the runtime MUST request a new identity token from Canopy over its [connection](canopy.md#connection), naming the audience, the app's [Canopy application type](../language/app.md#canopy-type), and the app's name as the application's key.
The runtime MUST NOT reuse a token it obtained for an earlier request.
The runtime MUST bound how long it waits for Canopy to answer.
The runtime MUST limit, for each app, the rate at which it requests identity tokens from Canopy.
Only requests the runtime forwards to Canopy MUST count towards an app's rate.

The runtime MUST answer a token Canopy issues with status 200, the token alone as a `text/plain` body, and `Cache-Control: no-store`.

> [!NOTE]
> The token carries its own expiry, and a caller asks again each time it needs one, so the bare token is all a caller has use for, and a shell script can take it without parsing.

> [!NOTE]
> Canopy grants each application the relying parties it may obtain tokens for, and records every token it issues.
> A pod's [declared audiences](../language/pod.md#identity-tokens) can only narrow that.

> [!NOTE]
> Canopy limits the rate of token requests from each device, and the host is one device, so an app asking too often would otherwise use up the limit for every app on the host.
> A pod retrying a request the runtime refuses itself costs Canopy nothing, so it holds back no other app.

## Refusals

The runtime MUST check a request against these conditions in order, and MUST refuse it for the first that holds, with the status beside it and a problem details body whose `type` is the problem type beside it:

| order | condition | status | problem type |
| --- | --- | --- | --- |
| 1 | the request lacks `Metadata-Flavor: Seedling` | 403 | `/errors/metadata-flavor-missing` |
| 2 | the request carries `Forwarded` or `X-Forwarded-For` | 403 | `/errors/forwarded` |
| 3 | `audience` is absent, or empty once leading and trailing whitespace is removed | 400 | `/errors/audience-missing` |
| 4 | the calling pod does not [declare identity tokens](../language/pod.md#identity-tokens) | 403 | `/errors/identity-tokens-not-declared` |
| 5 | the calling pod declares audiences, and not this one | 403 | `/errors/audience-not-declared` |
| 6 | the calling app is not [relying on Canopy](canopy-reporting.md#relying-on-canopy) | 403 | `/errors/not-relying-on-canopy` |
| 7 | the host is not [enrolled](canopy.md#enrolled) | 503 | `/errors/canopy-not-enrolled` |
| 8 | the calling app asks faster than the runtime accepts | 429 | `/errors/rate-limited` |
| 9 | Canopy does not answer, within the bound the runtime sets or at all | 504 | `/errors/canopy-unreachable` |

Where Canopy refuses the token, the runtime MUST answer with Canopy's status and problem details as Canopy gave them.
A refusal as rate-limited SHOULD carry a `Retry-After` header.
Each refusal the runtime makes itself MUST carry, in its problem details, a `detail` saying what the caller can do about it.

> [!NOTE]
> A pod declaring no identity tokens is refused before its app's Canopy standing is considered, so a pod with no business asking learns nothing about the app's enrolment or grants.
