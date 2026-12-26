# Size Postgres clusters' shared memory

## The limit

- [x] A cluster's limit is its memory part less the `shared_buffers` computed for that part (verifies spec: PGCL#shared-memory)
- [x] An override of `shared_buffers` leaves the limit as it was (verifies spec: PGCL#shared-memory)
- [x] The smallest budget an operator can set gives a limit above zero, which Podman would read as no limit

## Starting a cluster

- [x] The reconciler starts a cluster's container with its limit (verifies spec: PGCL#shared-memory)
- [x] An app's container is started with no shared memory size of its own
- [x] Changing a cluster's limit leaves its container's spec hash, and so the running container, as it was (verifies spec: PGCL#applying-settings)

## Awaiting a restart

- [x] A running cluster whose container has its limit has nothing waiting (verifies spec: PGM#listing-clusters)
- [x] A running cluster whose container has another limit is listed with `shared_memory` true (verifies spec: PGCL#applying-settings)
- [x] A limit that cannot be read makes `awaiting_restart_known` false, not nothing waiting (verifies spec: PGM#listing-clusters)
- [x] The console shows a cluster awaiting a restart for its shared memory alone (verifies spec: UI#postgres)
