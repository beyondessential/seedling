# Serve identity tokens to app containers

The runtime serves an HTTP endpoint at `<host prefix>:fffe::2` (`localmeta`) to pods, works out the calling pod from the source address, and mints a Canopy identity token for pods declaring `pod.canopy_oidc`. Specs: META (new), INFRA (metadata endpoint addressing, pod traffic to the host), POD (identity tokens).

## Tech notes

- **Listener shape (to confirm).** The runtime holds `<host prefix>:fffe::2` on a host interface and binds its HTTP listener to `[fffe::2]:80` directly. A static rule in the isolation table accepts TCP port 80 to that address from pod bridges, and drops traffic to it arriving on any other interface. This needs no translation-table rule, keeps the caller's source address and arrival bridge intact, and depends on the host prefix alone, like the resolver's forwarding exception. The alternative is a prerouting `redirect` from pod bridges to a runtime port on the wildcard address, marked as translated so the to-host chain accepts it. That leaves a host-wide port to guard, and puts a runtime-chosen port into both tables. If the address shape is confirmed, INFRA's note saying no interface carries the address gets reworded.
- **Caller attribution.** The pod-source rule (INFRA#pod-network-sources) already guarantees that a source address in a pod network's prefix arrived on that network's bridge. So the peer address alone maps to a pod network, and from there to a pod instance or shell session. A caller table maps each pod network prefix to the caller's app and where its declaration comes from. It's rebuilt each reconcile iteration from the desired state, the running instances and the live shell sessions. Lookups return found, unknown or undetermined (undetermined until the first build, or when a build fails), so a failed build never reads as an unknown caller.
- **Governing declaration.** Static pods read `canopy_oidc` from the app's current definition. Jobs started in an action closure, and shell sessions' jobs, carry the declaration from their own evaluation, recorded with the job.
- **Canopy call.** `bes-canopy-api`'s `IdentityTokenArgs` through the `CanopyLink` session, with Canopy's status and problem body passed through as they came. Where the typed client hides the error body, build the request raw over the session instead. `CanopyLink::standing()` covers the unreadable-registration and not-enrolled refusals. A session cancelled by deregistration answers as not enrolled.
- **Application key.** Canopy card X7 adds the key member. Until a `bes-canopy-api` release carries it, the request sends the type alone, and Canopy refuses an ambiguous type with its own 404. Internal crates skip the publish-age wait.
- **Rate limit.** `governor`, keyed by app name, checked only at the point a request would go to Canopy. The quota is a constant in code, loose enough that no well-behaved app meets it.
- **Hosts entry.** Adding `localmeta` to every container's hosts changes every container's spec hash, so every workload restarts once on upgrade. That's acceptable while Seedling is unshipped.
- **No new faults for refusals.** A refusal reaches its caller. Canopy being unreachable, or the host not enrolled, is already faulted by CNPY. Runtime-side lookup failures are logged at warn, per request.

## Spec follow-ups

- [ ] Settle what happens while the endpoint can't be served (address not held, or the listener not bound). INFRA requires it to be reachable before a pod network's first container starts, which reads as holding container starts behind it, with a fault naming why.

## BSL

- [ ] `crates/core/src/defs/pod.rs`: add `canopy_oidc: Option<CanopyOidc>` to `PodDef` (`Any`, or `Audiences(BTreeSet<String>)` held trimmed). Register `canopy_oidc()` and `canopy_oidc(audiences)`, converting with `defs::take`. Throw on a non-array, an empty array, a non-string element, or one that is empty once trimmed. A repeat call replaces the earlier declaration. Cite POD#identity-tokens.
- [ ] In an action closure, throw when the app's definition declares no Canopy type (`is_in_action_closure` plus the app's `canopy_type`).
- [ ] `crates/core/src/defs.rs` `finish_evaluation`: add a check that fails with the pod's name where a pod declares `canopy_oidc` and the app has no `canopy_type`.
- [ ] Carry the declaration from `PodDef` into what the runtime records for a pod instance. That covers dynamic jobs and the job a shell session attaches to, so the caller table can read it.
- [ ] Tests: both call forms, each throw, replacement, the `finish_evaluation` failure, the action-closure throw.

## Addressing and packet rules

- [ ] `crates/core/src/system/translate/proxy.rs`: add `node_metadata_addr(prefix)` (`fffe::2`) beside `node_mount_addr`, with a test that it differs from the mount endpoint, the resolver address and every service and pod prefix.
- [ ] `crates/core/src/system/translate/container.rs`: inject `localmeta` into every workload container's hosts, keeping `localmount` conditional on mounts. Do the same for shell session containers.
- [ ] `crates/linux`: hold the metadata address on a host interface, ensured on each tick, with the failure reported for the reconciler to file.
- [ ] `crates/linux/src/data_plane/isolation.rs`: in `to_host_rules`, accept TCP to the metadata address on port 80 from pod bridges, ahead of the blanket drop, and drop traffic to the address arriving on any other interface. Cite INFRA#pod-traffic-to-the-host and INFRA#metadata-endpoint-addressing.
- [ ] `crates/linux/src/data_plane/tests.rs`: rule rendering for the new isolation rules.

## Endpoint

- [ ] `crates/core/src/runtime/metadata.rs`: bind the listener once the address is held, before the reconcile loop starts containers. Serve HTTP/1.1 with axum and expose the peer address to handlers. Retry a failed bind with doubling back-off up to a cap, per the spec follow-up above.
- [ ] `crates/core/src/runtime/metadata/callers.rs`: the caller table and its three-way lookup, rebuilt from the reconcile iteration's state and the shell session records.
- [ ] Request pipeline for META#requests: the `Metadata-Flavor` guard (exact value), the `Forwarded`/`X-Forwarded-For` refusal, 404 for an unknown path, 405 with `Allow`, then caller undetermined (503) and unknown (403).
- [ ] `crates/core/src/runtime/metadata/identity_tokens.rs`: `GET /identity-token`, running META#identity-token-refusals in order and applying META#governing-declaration. Answer success as `text/plain` with `Cache-Control: no-store`.
- [ ] Canopy call with a bounded wait (504 when exceeded), unreadable registration (503), not enrolled (503), cancellation by deregistration (not enrolled), and Canopy refusals passed through verbatim.
- [ ] Per-app `governor` limiter, consulted only for requests about to go to Canopy. Answer 429 with `Retry-After`.
- [ ] Problem-details bodies for every refusal the runtime makes itself, each with a `detail` telling the caller what to do.
- [ ] Tests: each row of both refusal tables, with a fake `Upstream`; Canopy passthrough; success headers; the governing declaration across a definition change; caller lookup returning found, unknown and undetermined; rate limiting not counting locally refused requests.

## Canopy key

- [ ] Once a `bes-canopy-api` release carries X7's key member, bump the dependency and send the app name as the key.

## Docs

- [ ] `docs/networking.md`: the metadata endpoint, its address and hostname, and the isolation exception.
- [ ] `docs/threat-model.md`: caller attribution by source, the SSRF guard, per-pod declaration and audience lists.
- [ ] `docs/bsl-scripting.md`: `pod.canopy_oidc`.

## Finish

- [ ] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`.
