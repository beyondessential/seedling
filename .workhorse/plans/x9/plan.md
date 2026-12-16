# Tune Postgres clusters

X9 builds PGCL's Settings section (resource parts, computed settings, overrides, applying settings), the Postgres budget methods, `awaiting_restart` with what awaits, the connection shortfall checks and `postgres_connections_unsustainable`, and the upgrade's override check. The BSL `connections(min, max)` is Y9's; mapping admission and per-database connection limits are the mapping card's. X9 supplies the capacity figure both use.

## Sequencing

X9 and Y9 build in parallel. Y9 merges into R9 first; X9 then updates from R9 and wires the declared connection bounds into the connection count, capacity checks and listing. Until then the connection inputs come through one seam (the bounds of the databases mapped to a cluster), stubbed to none, so everything else builds and tests without Y9. No database is mapped until the mapping card lands either, so the seam's real values arrive in two steps.

## Design notes

### Algorithm

- Seedling's own module, starting from `bestool-postgres`'s `pgtune` formulas. Headroom is taken once from the host (bestool's 4 GiB / half on small hosts, and its CPU reservation) to give the default Postgres budget; each cluster's part is the budget times its weight share. The per-cluster computation then works from the part directly, with no further headroom. bestool's `compute()` takes `HostResources` and applies headroom itself, so it is not called as is.
- Inputs: memory part, processor part (floor, at least 1), major, connection count. `wal_compression` is `on` rather than `lz4`, and `io_method` stays at its default, so a base image built without lz4, or a container without io_uring, still starts.
- Connection count: sum of mapped databases' `max`, plus the runtime's own and `superuser_reserved_connections` for shells, capped at capacity. An override of `max_connections` replaces it as the input, so `work_mem` follows.
- Capacity: connections the part can serve after `shared_buffers` at 16 MiB a connection, less the five the runtime keeps (three superuser-reserved, two more so `max_connections` stays above the reservation). `tuning::capacity`/`tuner::Tuned::sustainable` is the one figure the mapping card's admission uses too.

### Resource control

- Each cluster's resource-control group: `memory.low` at its part (protection), `memory.high` at its part (reclaim, no kill). No `memory.max` beyond the platform's; the host OOM order from PRIO still applies. No CPU quota; CPU part only sizes workers, and `cpu.weight` stays from app priority.
- `memory.high` never drops below the running `shared_buffers` plus overhead until the cluster restarts; `memory.low` may drop at once.
- Limits change live through the group; no restart.
- `/dev/shm` sized for parallel query from the computed settings (S9 left it at podman's default).

### Settings file

- The managed settings, `allow_alter_system = off` among them, are fixed with `-c` on the server's command line, which beats any file. Everything else is in `/run/seedling/postgres-conf/<name>/postgresql.conf` (daemon-owned, mounted read-only at `/run/seedling`, given as `config_file`), rewritten whole and reloaded with `pg_reload_conf()`. Pending restarts are read from `pg_file_settings` (`NOT applied`, 'setting could not be applied'), which reads the file itself, so the answer does not race the reload.
- Overrides are validated by the cluster's own base image in a throwaway container (`postgres -c config_file=/dev/null -D /tmp -C <name> -c <name>=<value>…`, as the cluster's uid), only while the cluster is running.
- Upgrade: the same check against the target base image, after pulling it and before stopping anything. Built with the upgrade card, which owns the upgrade method.

### Shortfall

- Weight changes, cluster creation and budget changes are checked against every cluster's capacity versus the sum of its mapped databases' `min`, refused naming the clusters left short.
- Host resource changes are read at each iteration; a shortfall files `postgres_connections_unsustainable` (condition, against the cluster key, empty subject) through `sync_faults`, cleared when the cluster can sustain the sum or is deleted.

## Checklist

- [x] Tuning module with tests against bestool's figures for single-cluster hosts
- [x] Postgres budget record, `/postgres/budget/get` and `/postgres/budget/set`, event, CLI, docs
- [x] Resource-control group limits for clusters, live updates, the running-memory floor
- [x] Settings file, reload, `allow_alter_system`, refused list in one place with its test
- [x] Overrides method with validation against the running cluster
- [x] `awaiting_restart` and `awaiting_restart_known` in the listing and the settings answer
- [x] Connection count and capacity, listing's `connections`, shortfall checks and fault
- [ ] Upgrade override check (with the upgrade card; filed on R9)
- [ ] Console: budget, connections, what awaits a restart (with the console card; no Postgres view exists yet)
- [ ] `/dev/shm` sized for parallel query (needs a container-spec option; filed on R9 for a card of its own)
- [x] After Y9 merges: update from R9
- [ ] Read mapped databases' declared bounds through the seam (with the mapping card; filed on R9)
