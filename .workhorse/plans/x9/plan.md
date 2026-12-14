# Tune Postgres clusters

X9 builds PGCL's Settings section (resource parts, computed settings, overrides, applying settings), the Postgres budget methods, `awaiting_restart` with what awaits, the connection shortfall checks and `postgres_connections_unsustainable`, and the upgrade's override check. The BSL `connections(min, max)` is Y9's; mapping admission and per-database connection limits are the mapping card's. X9 supplies the capacity figure both use.

## Sequencing

X9 and Y9 build in parallel. Y9 merges into R9 first; X9 then updates from R9 and wires the declared connection bounds into the connection count, capacity checks and listing. Until then the connection inputs come through one seam (the bounds of the databases mapped to a cluster), stubbed to none, so everything else builds and tests without Y9. No database is mapped until the mapping card lands either, so the seam's real values arrive in two steps.

## Design notes

### Algorithm

- Seedling's own module, starting from `bestool-postgres`'s `pgtune` formulas. Headroom is taken once from the host (bestool's 4 GiB / half on small hosts, and its CPU reservation) to give the default Postgres budget; each cluster's part is the budget times its weight share. The per-cluster computation then works from the part directly, with no further headroom. bestool's `compute()` takes `HostResources` and applies headroom itself, so it is not called as is.
- Inputs: memory part, processor part (floor, at least 1), major, connection count, lz4 WAL support read from the running server (false until known; `wal_compression` reloads).
- Connection count: sum of mapped databases' `max`, plus the runtime's own and `superuser_reserved_connections` for shells, capped at capacity. An override of `max_connections` replaces it as the input, so `work_mem` follows.
- Capacity: connections the part can serve after `shared_buffers` at a floor of memory per connection (backend overhead plus a minimum `work_mem`). Keep it one function the mapping card calls too.

### Resource control

- Each cluster's resource-control group: `memory.low` at its part (protection), `memory.high` at its part (reclaim, no kill). No `memory.max` beyond the platform's; the host OOM order from PRIO still applies. No CPU quota; CPU part only sizes workers, and `cpu.weight` stays from app priority.
- `memory.high` never drops below the running `shared_buffers` plus overhead until the cluster restarts; `memory.low` may drop at once.
- Limits change live through the group; no restart.
- `/dev/shm` sized for parallel query from the computed settings (S9 left it at podman's default).

### Settings file

- `allow_alter_system = off`. The runtime writes its own configuration file and reloads (`pg_reload_conf()`); restart-context settings show in `pg_settings.pending_restart`, which with the pending extension images makes `awaiting_restart`.
- Overrides are validated against the running cluster (unknown name, refused value) before they are recorded.
- Upgrade: after pulling the target base image, check overrides against it (for example its `postgres --describe-config`) before stopping anything.

### Shortfall

- Weight changes, cluster creation and budget changes are checked against every cluster's capacity versus the sum of its mapped databases' `min`, refused naming the clusters left short.
- Host resource changes are read at each iteration; a shortfall files `postgres_connections_unsustainable` (condition, against the cluster key, empty subject) through `sync_faults`, cleared when the cluster can sustain the sum or is deleted.

## Checklist

- [ ] Tuning module with tests against bestool's figures for single-cluster hosts
- [ ] Postgres budget record, `/postgres/budget/get` and `/postgres/budget/set`, event, CLI, docs
- [ ] Resource-control group limits for clusters, live updates, the running-memory floor
- [ ] Settings file, reload, `allow_alter_system`, refused list in one place with its test
- [ ] Overrides method with validation against the running cluster
- [ ] `awaiting_restart` and `awaiting_restart_known` in the listing and the settings answer
- [ ] Connection count and capacity, listing's `connections`, shortfall checks and fault
- [ ] Upgrade override check
- [ ] Console: budget, connections, what awaits a restart
- [ ] After Y9 merges: update from R9, read declared bounds (default min 1, max 20) through the seam
