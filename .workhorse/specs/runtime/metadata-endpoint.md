---
id: META
---

# Metadata endpoint

Applies to the HTTP service the [runtime](../overview.md#runtime) serves to pods at the [metadata endpoint](infrastructure.md#metadata-endpoint), how it tells which app is calling, and the Canopy identity tokens it obtains for apps.

## Callers

The runtime MUST serve HTTP/1.1 at the metadata endpoint.
The runtime MUST attribute each connection to the pod instance, or [shell session](../interface/shells.md#shell-session), whose [pod network](infrastructure.md#pod-network) the connection arrives on.
The runtime MUST refuse a connection whose source address lies outside the prefix of the pod network it arrives on.
A connection from a shell session's container is attributed to the session's [job](../language/job.md), and so to the job's app.

> [!NOTE]
> The calling app is known from where the request comes from, so a container holds no credential of its own to present, and none that could leak.

## Request guard

The runtime MUST refuse, with status 403, a request that does not carry the header `Metadata-Flavor` with the value `Seedling`.
The runtime MUST refuse, with status 403, a request that carries a `Forwarded` or `X-Forwarded-For` header.

> [!NOTE]
> A workload that can be made to fetch a URL of an attacker's choosing cannot set a header on that fetch, and a proxy forwarding a request on another's behalf marks it as forwarded, so neither can obtain what the endpoint serves.

## Identity tokens

A pod asks for an identity token with `GET /identity-token?audience=<audience>`, where `<audience>` is the audience of the relying party the token is for.

The runtime MUST refuse a request for an identity token from a pod that does not [declare identity tokens](../language/pod.md#identity-tokens).
The runtime MUST refuse a request for an identity token from an app that is not [relying on Canopy](canopy-reporting.md#relying-on-canopy), or while the host is not [enrolled](canopy.md#enrolled).

For each request it does not refuse, the runtime MUST request a new identity token from Canopy over its [connection](canopy.md#connection), naming the audience as given, the app's [Canopy application type](../language/app.md#canopy-type), and the app's name as the application's key.
The runtime MUST NOT reuse a token it obtained for an earlier request.

> [!NOTE]
> Canopy grants each application the relying parties it may obtain tokens for, and records every token it issues, so the runtime adds no grant of its own on top.
