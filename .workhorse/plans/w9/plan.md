# Pull the Postgres image catalog

W9 gives a host its catalog of Postgres images. It fetches CloudNativePG's published catalog daily, keeps the last good copy, and lays operator entries over it. New clusters take their major version and base image from that catalog. A cluster reports when it is behind the catalog, its base image can be changed, and its images are held to the registry allowlist. W9 builds on S9's clusters: their record, built-in definition, image probe, cluster lock and restart.

Specs: PGCL (runtime/postgres/clusters.md) sections Clusters (default major), Images, Fetching the catalog, and the catalog half of Extensions; PGM (interface/postgres.md) for Host catalog, the defaults in Creating a cluster, `base_image` in Changing a cluster, `behind`/`behind_known` in Listing clusters, and `registry_not_allowed` in Requests; `postgres_catalog_fetch_failed` in FLT's host faults and the cluster case of `disallowed_registry`; `PostgresCatalogChanged` and the `base_image` restart cause in EVT; `postgres catalog` in CLI.

## Left to other cards

- **Mapping card:** running a cluster with extension images (image mounts, the awaiting-restart report for a missing extension) and resolving a declared extension to a catalog entry by its control files. W9 stores and lists extension entries and checks their registries, but no cluster runs one yet, so `extensions` stays `[]`.
- **Upgrade card:** the catalog default for an upgrade's target image, and the allowlist check on upgrade. Both reuse W9's lookup and check.
- **Backup card:** catalog entries in the configuration backup.
- **Console card:** the catalog in the Postgres view.

## Design notes

### Storage

- Migration v95 adds two tables. `postgres_catalog_fetched` holds the published catalog as last fetched, and `postgres_catalog_operator` the operator's entries: kind, major, name, image, and an extension's library directories and environment as JSON. Both are keyed `(kind, major, name)`, with `name` set to `''` for a base image so the key is never NULL. A one-row `postgres_catalog_state` holds `fetched_at`.
- The host catalog is computed when read: the fetched entries, with the operator's entries laid over them by key. `replaces` is the fetched image under the same key, so it goes back to `null` by itself if a later fetch drops that entry. Nothing stores the combined catalog, so the two sources cannot drift apart.
- A successful fetch replaces every fetched row and `fetched_at` in one transaction. A failed fetch writes nothing.
- The same migration adds a nullable `version` column to `postgres_clusters`. The probe already reads the full version, so creation and a base image change record it. Rows S9 made before this have no version and report `behind_known: false` until their base image changes.
- The configuration backup's change triggers for the operator's entries come with the backup card, which reads them: the backup tests hold the triggered tables to the tables a snapshot reads.

### The published catalog

- The source is `image-catalogs-extensions/catalog-minimal-trixie.yaml` in CloudNativePG's `artifacts` repository, as one URL constant. Its shape is a `ClusterImageCatalog` with `spec.images[]`. Each item has `major` and `image`, and from major 18 on an `extensions[]` list. Each extension has `name` and `image.reference`, and optionally `ld_library_path` and `env` (postgis has both).
- Parse it with `saphyr`, which seedling-core already depends on, into typed structs. These checks fail the fetch, and so count as fetch failures: a `kind` other than `ClusterImageCatalog`, an empty `images` list, a major listed twice, an extension name outside the extension name rules, or an image that is not a full reference. A published file that empties the catalog is treated as a broken publication, never as a real result.
- Fetch with the workspace `reqwest`, with a request timeout and a size cap on the response body.
- Keep `ld_library_path` (as `library_dirs`) and `env` with each fetched extension entry, so the mapping card can mount extension images with them. An operator's entry takes those it is given, or, given neither, copies the fetched entry's it replaces at the time it is added, as PGCL's Extensions section has it since R9's follow-up.

### The fetch loop

- `runtime/postgres/catalog/fetch.rs`: the daemon spawns one task at startup. It runs a fetch at once if `fetched_at` is missing or more than a day old. Otherwise it waits out the rest of the day.
- After a failure it waits `min(1 min × 2^(n−1), 1 h)` before the next try, where n counts consecutive failures. After a success it waits a day. Back-off source: that formula. Classification: every failure is treated as transient (network, HTTP status, parse, validation, database write), and none ends the loop. Exit path: the task ends only at daemon shutdown.
- `RetryGate` is the wrong fit here. Its staleness reset clears the failure count once a gap reaches the cap, so the wait would cycle from 1 h back to 1 min instead of staying at the cap. The loop keeps its own counter.
- At 5 consecutive failures, converge `postgres_catalog_fetch_failed` against `_system` with `sync_faults` and `FaultScope::AppKind`, as `tailscale_unreachable` does. The fault carries the last error. A success clears it the same way. It is a condition fault, so a restart that resets the counter leaves the stored fault in place until a fetch succeeds.
- The source sits behind a small trait (HTTP in production, canned results in tests) so the loop can be tested under `tokio::time::pause`.

### Catalog methods

- `/postgres/catalog/list` reads both tables and `fetched_at`, sorted by `major`, then `kind`, then `name` (base before extension, as `kind` sorts).
- `/postgres/catalog/add` validates `library_dirs` and `env` (refused for a base image; relative paths with no `..`; variable names of ASCII letters, digits and `_` not starting with a digit), `kind`, `major` (no lower bound beyond a positive integer: the catalog lists majors that clusters refuse, and creation enforces the minimum), `name` (required for `extension`, absent for `base`, under the extension name rules), and `image`. It checks the image's registry against the allowlist and answers `registry_not_allowed` naming the registry, then upserts with `ON CONFLICT DO UPDATE`. `/remove` deletes the operator's row, and answers `not_found` where there is none.
- Both emit `PostgresCatalogChanged`, so the audit entry follows from the event. Neither touches a running cluster.
- The extension name rule moves into `seedling_protocol::names` as one validator. The BSL card's `db.extension` then uses the same one.

### Defaults at creation

- `/postgres/clusters/create` without `major` takes the highest major in the host catalog that has a base image. Without `base_image` it takes the catalog's image for the chosen major. Where the catalog has none, it answers `requirements_invalid` before pulling anything. That replaces S9's "base_image is required" message.
- The allowlist check runs on the chosen image, named or defaulted, before the pull, and refuses with `registry_not_allowed`.
- The probe's existing checks still run on a defaulted image: the major must be at least 18 and must match. So a catalog whose latest major is below 18 refuses creation without `major`, with the probe's reason.

### Changing a base image

- `/postgres/clusters/update` takes `base_image` as a three-way value: left out (unchanged), `null` (the catalog's current image for the cluster's major) or a string. Deserialise it as `Option<Option<String>>` with a `deserialize_with` helper, since serde's default folds `null` into "left out".
- Order: resolve the image, check the allowlist, pull, probe, and refuse a different or undetermined major. All of this runs outside the cluster lock, as create does. Then take the lock and check the record has not changed since it was read. In one transaction, record the image, version, uid and gid, re-render the built-in definition and commit its generation. Then roll out and wait for the new postmaster, as `restart_cluster` does, and emit `PostgresClusterRestarted` with cause `base_image` as well as `PostgresClusterUpdated`.
- Where the new image's uid or gid differs from the recorded one, give the data volume and socket directory to the new user before the rollout. `give_to` only changes the directory itself, not its contents, so a uid change needs a recursive hand-over. Add `VolumeStorage::give_tree_to`, and refuse the change if that fails, leaving the record as it was.
- Setting the image the cluster already runs records nothing and restarts nothing.

### Behind

- The catalog's version for a major is read from its image tag. CloudNativePG tags begin with the full PostgreSQL version (`18.7-202612070809-minimal-trixie`). A tag that does not start with `<major>.<minor>` gives no version, and a digest-only reference has no tag at all.
- `behind` is the catalog version where it is later than the cluster's recorded `version`, compared numerically by major and minor. `behind_known` is `false` where either version is missing or unparseable, or where the catalog has no base image for the major. A failed catalog read answers `internal`, since the listing must not guess.
- Reading the version from the tag is a guess about how the version is written, not an identity match. It never decides anything destructive, and it gives "cannot tell" when unsure, as the spec allows.

### Registry allowlist for clusters

- A cluster's images are its base image and, once the mapping card lands, its extension images. One function in `runtime/postgres/` collects their registries and calls `sync_used_registries` against the cluster key. Callers: creation, a base image change, `/registries/add` and `/remove` (`re_evaluate_all_apps` walks operator apps only, so clusters get a pass of their own), and daemon startup.
- **No pull.** `ensure_image_available` gets a check for cluster entries. Before spawning a pull, the pod actuator asks whether the image's registry is allowed for that app. For a cluster key it reads the allowlist. A disallowed registry, or an allowlist that cannot be read, gives `ImageUnavailable` without starting a pull. An image already on the host never reaches the pull, so a running cluster keeps running. Operator apps keep CTR's pull-regardless rule.
- **Pins:** image usage tracking and pin reconciliation read definitions through the registry. Check they use the `_all` iterators, so a cluster's base image counts as in use and a pin on it applies. Pin reconciliation pulls through the same `ensure_image_available`, so the no-pull check covers it.

## Steps

### Storage and catalog model

- [ ] Migration v95: `postgres_catalog_fetched`, `postgres_catalog_operator`, `postgres_catalog_state`, `postgres_clusters.version`, backup-config triggers; spec citation on the `const`.
- [ ] `runtime/postgres/catalog.rs`: entry types, the computed host catalog (overlay with `replaces`), `latest_major`, `base_image_for(major)`, the operator upsert and remove, and the fetched-set replace; unit tests for overlay, replace-and-revert, ordering and the empty catalog.
- [ ] Extension name validator in `seedling_protocol::names`, with tests.

### Fetching

- [ ] `runtime/postgres/catalog/published.rs`: `saphyr` parse and validation into entries, keeping `ld_library_path`/`env`; tests against a captured copy of the published file, and against each rejection (wrong kind, empty, duplicate major, bad name, bad reference).
- [ ] `runtime/postgres/catalog/fetch.rs`: source trait, HTTP source (timeout, size cap), loop with the daily schedule, back-off and fault convergence; paused-time tests: back-off sequence capped at an hour, fault at the fifth failure and not the fourth, cleared by a success, a failed fetch leaves stored entries and `fetched_at` untouched, startup waits out a recent fetch.
- [ ] Spawn the loop from `crates/daemon/src/main.rs` beside the other runtime tasks.

### Clusters

- [ ] Create: catalog defaults for `major` and `base_image`, the no-image refusal, allowlist check before pull, and `version` recorded; replace `a_cluster_needs_a_base_image_while_the_catalog_lists_none` with tests for the defaults, the refusal and `registry_not_allowed`.
- [ ] `VolumeStorage::give_tree_to` on the linux and stub storage.
- [ ] Update: three-way `base_image`, pull and probe outside the lock, record and generation under it, ownership hand-over on a uid/gid change, rollout and restart wait, both events; tests for the catalog default, a major mismatch, an unchanged image, a disallowed registry, and a record left as it was on each failure.
- [ ] List: `behind`/`behind_known` from the catalog and the recorded version; tag-version parser with tests (CloudNativePG tags, digest-only, `latest`, missing version, equal and later versions).
- [ ] Cluster registry faults: the collecting function, calls at create, update, allowlist change and startup; tests that the fault is held and cleared against the cluster key and names the registry.
- [ ] No-pull check for cluster keys in `ensure_image_available`'s caller; tests that a disallowed or unreadable allowlist starts no pull for a cluster and still starts one for an app, and that a present image still starts.
- [ ] Check that pins and image usage tracking count cluster images; a test that a cluster's base image is in use.

### Interface

- [ ] OI handlers `/postgres/catalog/list`, `/add`, `/remove` in `oi/handler/postgres/catalog.rs`, routed in `oi/handler.rs`; handler tests for each PGM answer, including the untouched-state-on-error rule.
- [ ] `PostgresCatalogChanged` event in `protocol/src/events.rs` and its emitter.
- [ ] CLI: `postgres catalog list|add|remove`; `postgres clusters create` with `--major` and `--base-image` optional; `postgres clusters update --base-image <image>` and `--catalog-image` (sends `null`).

### Finish

- [ ] `docs/`: the operator guide's cluster section gains the catalog, defaults, the base image change and the allowlist.
- [ ] On a dev host: let the loop fetch, create a cluster with no image, add an operator entry and see `behind`, change the base image, remove `ghcr.io` from the allowlist and see the fault while the cluster keeps running.
- [ ] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`.
