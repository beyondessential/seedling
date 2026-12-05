# Serve identity tokens to app containers

The runtime serves an HTTP endpoint at `<host prefix>:fffe::2` (`localmeta`) to pods, guarded by sessions, works out the calling pod from the source address, and mints a Canopy identity token for pods declaring `pod.canopy_oidc`. Specs: META (new), INFRA (metadata endpoint addressing, pod traffic to the host), POD (identity tokens).

## Tech notes

- **Listener shape.** The runtime holds `<host prefix>:fffe::2` on a host interface and binds its HTTP listener to `[fffe::2]:80` directly. A static rule in the isolation table accepts TCP port 80 to that address from pod bridges, and drops traffic to it arriving on any other interface. This needs no translation-table rule, keeps the caller's source address intact, and depends on the host prefix alone, like the resolver's forwarding exception. Reachability is open to every pod. The per-pod opt-in is enforced in the handler, after the caller is attributed by source address, so the listener shape has no bearing on it.
- **Endpoint readiness gates starts.** Mirrors the isolation gate: `System::ensure_metadata_endpoint` holds the address and binds the listener, with the same `RetryGate` back-off as `system/isolation.rs`. `iterate` reasserts it each tick beside `reassert_isolation`, files or clears `metadata_endpoint_failed` (subject none, `_system`), and skips workload actuation while it is down. Shell sessions (`oi/shells/session.rs`, `volume_session.rs`) refuse to start on it as they do on `ensure_isolation`.
- **Across a runtime restart**, the listening socket lives in systemd's file descriptor store. After binding, the daemon sends it with `FDSTORE=1` and `FDNAME=metadata` (libsystemd is already a package dependency). On start, it takes the `metadata` socket from `LISTEN_FDS`/`LISTEN_FDNAMES` when that socket is still bound to the current endpoint address at port 80, and otherwise binds afresh and replaces the stored one (`FDSTOREREMOVE=1`). Connections made during the restart complete into the backlog and are answered once the daemon is back. The address stays on its interface across the restart, as kernel state. Needs `NotifyAccess=main`, `FileDescriptorStoreMax=` and `FileDescriptorStorePreserve=yes` on the unit; the last needs systemd 254, and the package is built for Ubuntu 24.04 (255) and up. Preserve keeps the store across the `systemctl try-restart` the package runs on upgrade, not only across crash restarts. The hop limit set on the socket carries over with it.
- **Caller attribution.** The pod-source rule (INFRA#pod-network-sources) already guarantees that a source address in a pod network's prefix arrived on that network's bridge. So the peer address alone maps to a pod network, and from there to a pod instance or shell session. A caller table maps each pod network prefix to the caller's app and where its declaration comes from. It's rebuilt each reconcile iteration from the desired state, the running instances and the live shell sessions. Lookups return found, unknown or undetermined (undetermined until the first build, or when a build fails), so a failed build never reads as an unknown caller.
- **Sessions.** Stateless: a session token is an HMAC, under a key generated at each runtime start and held only in memory, over the pod network prefix and the expiry, with both carried in the token. Verification recomputes it for the prefix the connection arrives from, so no session table exists and a restart invalidates every token, as META allows. Compare MACs in constant time.
- **Hop limit.** Set `IPV6_UNICAST_HOPS` to 1 on the listening socket (`socket2`), which accepted sockets and the SYN-ACK inherit. Test it by reading the option back from an accepted socket.
- **Governing declaration.** Static pods read `canopy_oidc` from the app's current definition. Jobs started in an action closure, and shell sessions' jobs, carry the declaration from their own evaluation, recorded with the job.
- **Canopy call.** `bes-canopy-api`'s `IdentityTokenArgs` through the `CanopyLink` session, with Canopy's status and problem body passed through as they came. Where the typed client hides the error body, build the request raw over the session instead. `CanopyLink::standing()` covers the unreadable-registration and not-enrolled refusals. A session cancelled by deregistration answers as not enrolled.
- **Application key.** Canopy card X7 adds the key member. Until a `bes-canopy-api` release carries it, the request sends the type alone, and Canopy refuses an ambiguous type with its own 404. Internal crates skip the publish-age wait.
- **Rate limit.** `governor`, keyed by app name, checked only at the point a request would go to Canopy. The quota is a constant in code, loose enough that no well-behaved app meets it.
- **Hosts entry.** Adding `localmeta` to every container's hosts changes every container's spec hash, so every workload restarts once on upgrade. That's acceptable while Seedling is unshipped.
- **No new faults for refusals.** A refusal reaches its caller. Canopy being unreachable, or the host not enrolled, is already faulted by CNPY. Runtime-side lookup failures are logged at warn, per request.

## BSL

- [x] `crates/core/src/defs/pod.rs`: add `canopy_oidc: Option<CanopyOidc>` to `PodDef` (`Any`, or `Audiences(BTreeSet<String>)` held trimmed). Register `canopy_oidc()` and `canopy_oidc(audiences)`, converting with `defs::take`. Throw on a non-array, an empty array, a non-string element, or one that is empty once trimmed. A repeat call replaces the earlier declaration. Cite POD#identity-tokens.
- [x] In an action closure, throw when the app's definition declares no Canopy type (`is_in_action_closure` plus the app's `canopy_type`).
- [x] `crates/core/src/defs.rs` `finish_evaluation`: add a check that fails with the pod's name where a pod declares `canopy_oidc` and the app has no `canopy_type`.
- [x] Carry the declaration from `PodDef` into what the runtime records for a pod instance. That covers dynamic jobs and the job a shell session attaches to, so the caller table can read it.
- [x] Tests: both call forms, each throw, replacement, the `finish_evaluation` failure, the action-closure throw.

## Addressing and packet rules

- [x] `crates/core/src/system/translate/proxy.rs`: add `node_metadata_addr(prefix)` (`fffe::2`) beside `node_mount_addr`, with a test that it differs from the mount endpoint, the resolver address and every service and pod prefix.
- [x] `crates/core/src/system/translate/container.rs`: inject `localmeta` into every workload container's hosts, keeping `localmount` conditional on mounts. Do the same for shell session containers.
- [x] `crates/linux`: hold the metadata address on a host interface, ensured on each tick, with the failure reported for the reconciler to file.
- [x] `crates/linux/src/data_plane/isolation.rs`: in `to_host_rules`, accept TCP to the metadata address on port 80 from pod bridges, ahead of the blanket drop, and drop traffic to the address arriving on any other interface. Cite INFRA#pod-traffic-to-the-host and INFRA#metadata-endpoint-addressing.
- [x] `crates/linux/src/data_plane/tests.rs`: rule rendering for the new isolation rules.

## Endpoint

- [x] `crates/core/src/runtime/metadata.rs`: bind the listener once the address is held. Serve HTTP/1.1 with axum and expose the peer address to handlers.
- [x] Readiness gate: `ensure_metadata_endpoint` with `RetryGate` back-off, reasserted in `iterate`, holding workload actuation and shell session starts while down. File `metadata_endpoint_failed`, naming the failure and saying no workloads or shell sessions will start, and clear it once served. Cite INFRA#metadata-endpoint-addressing and FLT#host-faults.
- [x] Keep the listener across runtime restarts through the file descriptor store (see tech notes). Check the `sd-notify` crate covers sending fds and reading `LISTEN_FDNAMES` before writing it by hand.
- [x] `services/seedling.service`: `NotifyAccess=main`, `FileDescriptorStoreMax=`, `FileDescriptorStorePreserve=yes`.
- [x] `crates/core/src/runtime/metadata/callers.rs`: the caller table and its three-way lookup, rebuilt from the reconcile iteration's state and the shell session records.
- [x] Request pipeline for META#requests: the `Forwarded`/`X-Forwarded-For` refusal, 404 for an unknown path, 405 with `Allow`, the session check (401 with `WWW-Authenticate: Metadata-Token`, skipped for `PUT /session`), then caller undetermined (503) and unknown (403).
- [x] `crates/core/src/runtime/metadata/sessions.rs`: `PUT /session` with the `Metadata-Token-TTL` check (400 outside 1 to 21600 whole seconds), minting and verifying tokens per the tech note. Cite META#sessions.
- [x] Hop limit 1 on the listener. Cite META#callers.
- [x] `crates/core/src/runtime/metadata/identity_tokens.rs`: `GET /identity-token`, running META#identity-token-refusals in order and applying META#governing-declaration. Answer success as `text/plain` with `Cache-Control: no-store`.
- [x] Canopy call with a bounded wait (504 when exceeded), unreadable registration (503), not enrolled (503), cancellation by deregistration (not enrolled), and Canopy refusals passed through verbatim.
- [x] Per-app `governor` limiter, consulted only for requests about to go to Canopy. Answer 429 with `Retry-After`.
- [x] Problem-details bodies for every refusal the runtime makes itself, each with a `detail` telling the caller what to do.
- [x] Tests: a stored socket for the current address is reused, and one for another address is replaced; session minting, a token refused from another pod network, after expiry, with a key from another boot, and when malformed; the TTL bounds; the listener's hop limit; no workload or shell session starts while the endpoint can't be served, and the fault files and clears; each row of both refusal tables, with a fake `Upstream`; Canopy passthrough; success headers; the governing declaration across a definition change; caller lookup returning found, unknown and undetermined; rate limiting not counting locally refused requests.

## Canopy key

- [x] Bump `bestool-canopy` to a release carrying X7's key member (0.8.3, `bes-canopy-api` 3.1.2) and send the app name as the key.

## Docs

- [x] `docs/networking.md`: the metadata endpoint, its address and hostname, the isolation exception, the hop limit, and `metadata_endpoint_failed`.
- [x] `docs/threat-model.md`: caller attribution by source, sessions and the hop limit as the SSRF and relay guard, per-pod declaration and audience lists.
- [x] `docs/bsl-scripting.md`: `pod.canopy_oidc`, with the two-request shell example for fetching a token.

## Finish

- [x] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`.
