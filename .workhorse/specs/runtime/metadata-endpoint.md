---
id: META
---

# Metadata endpoint

Applies to the HTTP service the [runtime](../overview.md#runtime) serves to pods at the [metadata endpoint](infrastructure.md#metadata-endpoint), how it tells which app is calling, the sessions a caller holds with it, and the Canopy identity tokens it obtains for apps.

## Borrowed terms

| term | meaning |
| --- | --- |
| identity token, audience | a token Canopy signs naming a machine or one of its applications, and the relying party it is for, per Canopy's [identity tokens](https://github.com/beyondessential/canopy/blob/main/.workhorse/specs/public-server/identity-tokens.md) (IDT) |
| problem details | the HTTP error body of [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) |
| hop limit | the count in an IPv6 packet's header of how many more times it may be forwarded, per [RFC 8200](https://www.rfc-editor.org/rfc/rfc8200) |
| `Forwarded` | the HTTP header of [RFC 7239](https://www.rfc-editor.org/rfc/rfc7239) by which a proxy discloses the request it forwards, and `X-Forwarded-For` its older, unstandardised form |

## Callers

The runtime MUST serve HTTP/1.1 at the metadata endpoint.
The runtime MUST attribute each connection to the pod instance, or [shell session](../interface/shells.md#shell-session), whose [pod network](infrastructure.md#pod-network) the connection arrives on.
The runtime MUST refuse a connection whose source address lies outside the prefix of the pod network it arrives on.
A connection from a shell session's container is attributed to the session's [job](../language/job.md), and so to the job's app.
A connection from a [volume shell](../interface/shells.md#volume-shells)'s container is attributed to the session alone, which belongs to no app and declares no identity tokens.

The runtime MUST send every packet it sends from the metadata endpoint with a hop limit of 1, so that it reaches the containers of the pod network and no further.

The runtime MUST bound how many connections it holds open from each pod network, and MUST close a connection beyond that bound as soon as it accepts it.
The runtime MUST close a connection over which nothing has been sent either way for longer than any request the endpoint serves takes to answer.

> [!NOTE]
> The calling app is known from where the request comes from, so a container holds no credential of its own to present, and none that could leak.

> [!NOTE]
> A container that forwards others' traffic, as a VPN or a NAT gateway does, would otherwise lend them its pod's identity, since their connections arrive from its address.
> Packets that cannot be forwarded beyond it keep those connections from being established.

> [!NOTE]
> The runtime that answers the endpoint also runs every workload on the host, so a pod holding connections open would otherwise take what the whole host relies on.
> A bound for each pod network keeps one pod from taking the endpoint from the others.

## Requests

The runtime MUST check every request against these conditions in order, before any condition of the path it names, and MUST refuse it for the first that holds, as [refusals](#refusals) describes:

| order | condition | status | problem type |
| --- | --- | --- | --- |
| 1 | the request carries a `Forwarded` or `X-Forwarded-For` header | 403 | `/errors/forwarded` |
| 2 | the endpoint serves no such path | 404 | `/errors/not-found` |
| 3 | the path is served under another method | 405 | `/errors/method-not-allowed` |
| 4 | the request is not for a [session](#sessions), and does not carry a `Metadata-Token` header naming a session token that is valid for the pod network the connection arrives on | 401 | `/errors/session-required` |
| 5 | the runtime cannot determine which pod instance or shell session the connection belongs to | 503 | `/errors/caller-undetermined` |
| 6 | the connection belongs to neither a pod instance of a registered app nor a live shell session | 403 | `/errors/caller-unknown` |

A refusal as method not allowed MUST carry an `Allow` header naming the methods the path is served under.
A refusal for want of a session MUST carry a `WWW-Authenticate` header with the challenge `Metadata-Token`.

> [!NOTE]
> A workload that can be made to fetch a URL of an attacker's choosing, even with headers of the attacker's choosing, cannot make the `PUT` a session needs, and a proxy forwarding a request on another's behalf marks it as forwarded, so neither can obtain what the endpoint serves.

> [!NOTE]
> A failure to look the caller up is not taken for a caller the runtime does not know, so a transient fault in the runtime is reported as one rather than as a refusal the caller cannot act on.

## Sessions

A caller obtains a session token with `PUT /session`, carrying the header `Metadata-Token-TTL` with the number of seconds the token is to last.
The runtime MUST refuse a request for a session token whose `Metadata-Token-TTL` is absent, is not a whole number, or lies outside 1 to 21600, with status 400 and the problem type `/errors/session-ttl-invalid`, as [refusals](#refusals) describes.
The runtime MUST check this after the conditions every request is checked against.

The runtime MUST answer a request it does not refuse with status 200, a new session token alone as a `text/plain` body, and `Cache-Control: no-store`.
A session token MUST be valid only for the pod network the connection that obtained it arrived on, and only until the number of seconds it was asked to last has passed.
A session token MAY stop being valid sooner, when the runtime restarts.

> [!NOTE]
> A caller refused for want of a session obtains a new session token and asks again, so a token the runtime no longer honours costs the caller one request.
> A caller may hold one session token for many requests, until it is refused.

## Identity tokens

A pod asks for an identity token with `GET /identity-token?audience=<audience>`, where `<audience>` is the audience of the relying party the token is for.
The runtime MUST match the audience with its leading and trailing whitespace removed.

For each request it does not [refuse](#identity-token-refusals), the runtime MUST request a new identity token from Canopy over its [connection](canopy.md#connection), naming the audience, the app's [Canopy application type](../language/app.md#canopy-type), and the app's name as the application's key.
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

### Governing declaration

The runtime MUST check a request from an instance of a pod the app's current definition declares against that pod's [declaration](../language/pod.md#identity-tokens) in the current definition, whichever definition the instance was started under, from the moment the definition becomes current, unless the instance is one of the jobs below.
An instance of a pod the current definition does not declare MUST be treated as declaring no identity tokens.
The runtime MUST check a request from a job an action closure or a [gate check](gates.md#checks) creates, or from a shell session's job, against the declaration the evaluation that created the job gave, for as long as the job runs, whether or not the current definition declares a job of that name.

> [!NOTE]
> A narrowed or withdrawn declaration then takes effect without restarting anything.
> During a rolling update, an instance from the earlier definition is held to the new declaration, and may be refused an audience it still uses.

### Identity token refusals

The runtime MUST check a request for an identity token against these conditions in order, after those every request is checked against, and MUST refuse it for the first that holds, as [refusals](#refusals) describes:

| order | condition | status | problem type |
| --- | --- | --- | --- |
| 1 | `audience` is absent, or empty once leading and trailing whitespace is removed | 400 | `/errors/audience-missing` |
| 2 | the calling pod does not [declare identity tokens](../language/pod.md#identity-tokens) | 403 | `/errors/identity-tokens-not-declared` |
| 3 | the calling pod declares audiences, and not this one | 403 | `/errors/audience-not-declared` |
| 4 | the calling app is not [relying on Canopy](canopy-reporting.md#relying-on-canopy) | 403 | `/errors/not-relying-on-canopy` |
| 5 | the runtime cannot read its [registration](canopy.md#unreadable-registration) | 503 | `/errors/canopy-registration-unreadable` |
| 6 | the host is not [enrolled](canopy.md#enrolled) | 503 | `/errors/canopy-not-enrolled` |
| 7 | the calling app asks faster than the runtime accepts | 429 | `/errors/rate-limited` |
| 8 | Canopy does not answer, within the bound the runtime sets or at all | 504 | `/errors/canopy-unreachable` |
| 9 | Canopy answers with a token the runtime cannot read, or refuses with a body that is not problem details | 502 | `/errors/canopy-answer-unreadable` |

The runtime MUST refuse as not enrolled a request whose Canopy request a [deregistration](canopy.md#deregistration) cancels.
Where Canopy refuses the token, the runtime MUST answer with Canopy's status and problem details as Canopy gave them.

> [!NOTE]
> A pod declaring no identity tokens is refused before its app's Canopy standing is considered, so a pod with no business asking learns nothing about the app's enrolment or grants.

## Refusals

The runtime MUST answer each refusal it makes itself with the status its condition gives, and a problem details body whose `type` is the problem type its condition gives and whose `detail` says what the caller can do about it.
A refusal as rate-limited SHOULD carry a `Retry-After` header.
