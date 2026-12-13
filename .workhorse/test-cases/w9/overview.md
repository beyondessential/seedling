# Pull the Postgres image catalog: test cases

## Fetching

- [x] The published CloudNativePG catalog parses into a base image per major and extension images from 18 on, postgis keeping its library directory and environment (verifies spec: PGCL)
- [x] A document that is not a catalog, lists no image, lists a major twice, or holds a bad name, reference, library directory or variable name is refused whole (verifies spec: PGCL)
- [x] After a failure the next fetch waits a minute, doubling to an hour and staying there (verifies spec: PGCL)
- [x] `postgres_catalog_fetch_failed` is held from the fifth failure in a row, not the fourth, until a fetch succeeds (verifies spec: PGCL, FLT)
- [x] A failed fetch leaves the stored catalog and its fetch time as they were (verifies spec: PGCL)
- [x] A success waits a day before the next fetch, and a daemon started soon after a fetch waits out the day (verifies spec: PGCL)
- [ ] On a host with network access, the daemon fetches the live catalog at start and `postgres catalog list` shows it with `fetched_at` (verifies spec: PGCL)

## Catalog methods

- [x] Before any fetch the catalog lists nothing and `fetched_at` is null (verifies spec: PGM)
- [x] An added base or extension entry is listed as the operator's, with its library directories and environment, and announced with `PostgresCatalogChanged` (verifies spec: PGM, EVT)
- [x] An extension entry added with neither library directories nor environment takes the fetched entry's; given either, it holds what it was given (verifies spec: PGCL, PGM)
- [x] Entries are listed by major, then kind, then name (verifies spec: PGM)
- [x] An operator's entry whose fetched entry a later fetch drops replaces nothing (verifies spec: PGM)
- [x] A bad kind, major, name, image, library directory or variable name, or library directories on a base image, is `requirements_invalid`; a registry off the allowlist is `registry_not_allowed` naming it; nothing is recorded or announced (verifies spec: PGM)
- [x] Removing an operator's entry brings back the fetched one and is announced without an image; removing none is `not_found` (verifies spec: PGM, EVT)

## Clusters

- [x] Created with no major or image, a cluster takes the catalog's latest major and its image (verifies spec: PGCL, PGM)
- [x] Created with a major, a cluster takes the catalog's image for it; a major the catalog has no image for is refused (verifies spec: PGM)
- [x] A base image from a registry off the allowlist is refused naming the registry, and no cluster is recorded (verifies spec: PGCL, PGM)
- [x] A cluster on an older minor than the catalog's image is listed as behind with the catalog's version; with no catalog it is listed as unknown (verifies spec: PGCL, PGM)
- [x] Updating with a `null` base image moves the cluster to the catalog's image: a new definition, a restart recorded, and `PostgresClusterUpdated` naming the image (verifies spec: PGCL, PGM)
- [x] A base image of another major, off the allowlist, with no catalog image for `null`, or the one already run, changes nothing (verifies spec: PGCL, PGM)
- [ ] On a real host, a base image change restarts the cluster on the new image, and `PostgresClusterRestarted` with cause `base_image` follows (verifies spec: PGCL, EVT)
- [ ] On a real host, a base image running PostgreSQL as another user (CloudNativePG's to the official `postgres` image) leaves the data owned by the new user, and the cluster starts (verifies spec: PGCL)
- [x] Removing a cluster image's registry from the allowlist holds `disallowed_registry` against the cluster's key, naming the registry; adding it back clears it (verifies spec: PGCL, FLT)
- [x] A cluster pulls nothing from a registry off the allowlist, runs on with an image already on the host, and an app still pulls from it (verifies spec: PGCL, CTR)
