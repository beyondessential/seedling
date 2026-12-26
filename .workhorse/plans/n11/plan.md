# Size Postgres clusters' shared memory

Builds the shared memory criteria in PGCL's settings and the `shared_memory` member of PGM's `awaiting_restart`.

## Decisions

- The limit is the memory part less the computed `shared_buffers`, so three quarters of the part. An estimate from `work_mem` and parallel workers was turned down: it bounds nothing, and it would change with the connection count.
- A changed limit waits for a restart. Remounting live works, but reaches into Podman's storage layout, and the kernel refuses a shrink below what is in use.
- No operator control beyond the budget and weight. Apps' containers keep the container runtime's default, with no BSL method.

## Design notes

- **Keep the size out of the container's spec hash.** `spec_hash` covers the whole container spec, and a changed hash replaces the container, so a new cluster would restart every other one. The size is compared on its own instead.
- **Compare against the running container, not a stored value.** A cluster that crashes is relaunched by its unit with its original arguments, so it comes back at the old size and still awaits a restart. The container's inspected size gives the answer. Where it cannot be read, `awaiting_restart_known` is `false`.
- **Never pass zero.** Podman takes a size of `0` as unlimited.
- `pending_restart` in `runtime/postgres/probe.rs` reads settings over the socket; the shared memory check is a separate source feeding `awaiting_restart` in `oi/handler/postgres/tuning.rs`.
- Clusters already running when this ships are at Podman's 64 MB default, so they report awaiting a restart until restarted.
- The CLI, the console's cluster view and `docs/deploying.md` show or describe the new member.

## Measurements

Rootless Podman 6.2.1, `postgres:17`, two tables of 3 million rows, 4 workers per gather:

- With `shared_buffers` at 1 GB and the server idle, `/dev/shm` held about 1 MB, so shared buffers do not use it.
- One parallel hash join at `work_mem` 64 MB failed at the 64 MB default with "could not resize shared memory segment", and peaked at 284 MB with room to spare.
- Not tried: rootful Podman, and PostgreSQL 18, the lowest major a cluster runs.
