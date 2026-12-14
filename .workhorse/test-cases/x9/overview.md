# Tune Postgres clusters

## Budget and parts

- [x] The default Postgres budget holds back headroom once for the host, not once per cluster (verifies spec: PGCL#resource-parts)
- [x] An operator's budget is taken as no more than the host holds (verifies spec: PGCL#resource-parts)
- [x] Weights split the budget, and a new cluster takes from the others' parts (verifies spec: PGCL#resource-parts)
- [x] The budget defaults until set, takes what is set, returns to the default when cleared, and announces each change with only the members named (verifies spec: PGM#setting-the-budget)
- [x] A budget greater than the host, or of zero, is refused (verifies spec: PGM#setting-the-budget)
- [x] A cluster's memory reservation is carried on its app slice alone, and written as `MemoryLow` and `MemoryHigh` (verifies spec: PGCL#resource-parts)
- [ ] On a host, a weight change moves a running cluster's slice limits without a restart (verifies spec: PGCL#applying-settings)
- [ ] On a host, when a cluster's part shrinks below its running shared buffers, the reclaim threshold stays at the shared buffers until it restarts (verifies spec: PGCL#resource-parts)

## Computed settings and connections

- [x] One cluster with the whole budget runs bestool's values for that budget (verifies spec: PGCL#computed-settings)
- [x] The connection count is the declared maximum within capacity, with the connections the runtime keeps, and always above the superuser reservation (verifies spec: PGCL#computed-settings)
- [x] The listing gives each cluster's connection capacity, count and minimum (verifies spec: PGM#listing-clusters)
- [x] A change that takes a cluster below its connection minimums is refused, and one that helps a cluster already short is not (verifies spec: PGCL#resource-parts)
- [ ] A `max_connections` override below the databases' minimums is refused (verifies spec: PGCL#overrides; needs mapped databases)
- [ ] A host that shrinks below a cluster's minimums files `postgres_connections_unsustainable`, cleared once it can sustain them (verifies spec: FLT#app-faults; needs mapped databases)

## Overrides and applying settings

- [x] An override replaces the computed value in the cluster's configuration file, with quotes and backslashes kept inside the string (verifies spec: PGCL#overrides)
- [x] A setting name or value that could break its line is refused (verifies spec: PGM#overriding-settings)
- [x] Every managed setting is refused, whatever its case (verifies spec: PGCL#overrides)
- [x] A setting both set and unset is refused (verifies spec: PGM#overriding-settings)
- [x] An override is set only on a running cluster, and removed in any state, with the change announced (verifies spec: PGCL#overrides)
- [x] A `max_connections` override is the count the cluster runs, and bounds what it can sustain (verifies spec: PGCL#overrides)
- [x] The configuration directory is bound read-only into the cluster (verifies spec: PGCL#settings)
- [x] A starting cluster reports nothing awaiting a restart, as known (verifies spec: PGM#listing-clusters)
- [ ] On a host, an override PostgreSQL refuses (`work_mem=banana`) is rejected with its message (verifies spec: PGCL#overrides)
- [ ] On a host, a reloadable override (`work_mem`) takes effect without a restart, and a restart-only one (`shared_buffers`) shows under `awaiting_restart` until the cluster restarts (verifies spec: PGCL#applying-settings)
- [ ] On a host, `ALTER SYSTEM` in a superuser shell is refused (verifies spec: PGCL#overrides)
- [ ] A major upgrade is rejected while an override does not suit the target version (verifies spec: PGCL#major-upgrades; built with the upgrade card)
