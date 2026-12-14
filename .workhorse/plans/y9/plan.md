# Declare Postgres databases in BSL

Y9 gives scripts `app.postgres` and `pod.mount(db)`. An app can declare its Postgres databases, their roles, extensions, connection bounds, ports and minimum majors, and hand connection details to its workloads. Names and passwords are proposed at evaluation and recorded when the runtime adopts that evaluation. Passwords are sensitive values. App descriptions show databases and their mounts. Nothing reaches a cluster: no mapping exists yet, so every pod that mounts a database is withheld as unmapped.

Specs: PGDB (language/postgres.md) whole; PGDA (runtime/postgres/databases.md) Allocation, and the recording half of Declarations; `postgres_database` in CONST's `ResourceType`, WIRE's resource type names and APP's `def` and `postgres_mounts`; the password in SEC's sensitive values and matching; `postgres_database_unavailable` in FLT, unmapped case only.

## Left to other cards

- **Mapping card:** mappings, readiness, refusing a mapping whose connection minimum does not fit, the database's connection limit, the not-ready case of `postgres_database_unavailable`, `postgres_database_not_ready`, the mount translation to a cluster, the minimum-major check, and `/postgres/databases/list`.
- **Hold card:** keeping recorded names with held databases, and discarding records on deregistration other than those a held database keeps. Y9 discards an app's records on deregistration, since nothing can be held yet.
- **Backup card:** recorded names and passwords in the configuration backup.

## Decisions

### Recording on every adopted evaluation

- An evaluation's proposals are recorded in the same commit that makes its resource graph the app's current one, whether or not that commit is a generation. This covers update and parameter-change generations, and also re-evaluations that commit no generation: a host constant being determined, seed rotation, and a registry allowlist change. Otherwise a database first declared under, say, `if HAS_SNAPSHOTS` would never be recorded, and its password would change on every evaluation.
- `/apps/plan` and `definitions check` discard their proposals.
- A request whose proposal was taken meanwhile is rejected with `requirements_invalid`, as PGDA says. A background re-evaluation whose proposal was taken meanwhile proposes again and re-evaluates, so it does not leave the app on a stale graph.
- R9 wrote this into PGDA's Allocation section (01bdd269).

### Clashes within one evaluation

- A name proposed earlier in the same evaluation counts as taken. In app `shop`, the owner role of `db_reporting` and the additional role `reporting` of `db` both build to `shop_db_reporting`, and without this rule the commit would reject the change. Also in PGDA's Allocation section.

### Connection bounds

- `db.connections(min, max)` comes from X9's tuning design, with defaults of 1 and 20. Y9 specifies it in PGDB and in APP's `postgres_database` def, and records the bounds with the declarations. The tuning and the mapping card consume them: the mapping card refuses a mapping whose minimum does not fit, and sets the database's connection limit from the maximum. Y9 enforces neither.
- R9's specs are edited on Y9's branch where Y9 needs them, since Y9 lands on R9's branch.

### Placeholders for definition checks

- `definitions check` has no host and no app name. Its placeholder names are built the way allocation builds them, from a fixed stand-in app name. Its placeholder password is a fixed string with the allocation's length and character set. Every run gives the same values, so validators behave the same on every run.

### Proposed passwords are sensitive

- A proposed password is recorded as a derived value of the evaluation that proposes it. Anything built from that evaluation, such as a plan or a rejected update's error, masks the password even though it is never recorded.

### Withholding pods now

- Y9 withholds each instance of a pod that mounts a Postgres database and holds `postgres_database_unavailable` for it, naming the database as unmapped. With no mappings, "unmapped" is a definite answer. The mapping card adds the mapped and not-ready cases rather than building the withholding itself.

## Where it stands

The BSL surface and the record store are built, with their tests. What a script declares, and the names and passwords it hands its workloads, work end to end against an allocation installed for the evaluation.

What is left is the runtime wiring: installing each app's allocation from its records when the daemon evaluates a definition, and recording an evaluation's proposals in the commit that adopts it. Until that is done, an evaluation inside the daemon that meets `app.postgres` throws "no Postgres name allocation is available to this evaluation", which is deliberate: a name invented there would be written into a workload's configuration as though a cluster held it.

## Steps

- [x] `ResourceType.PostgresDatabase`, and `postgres_database` as a wire resource type name
- [x] Spec connection bounds in PGDB, APP and PGDA's declarations
- [x] `app.postgres(name)` in static and action contexts; builder methods `min_major`, `extension`, `connections`, `port`, `description`, with their throws and immutability in the action context
- [x] `db.owner()`, `db.role(name)`, and the connection details table, with `role.url()` percent-encoding
- [x] Allocation records keyed `(app, database, role)`, with unique indexes on the recorded database and role names, and passwords protected at rest like stored secret parameters (migration v97)
- [x] Proposals during evaluation: building, sanitising and shortening names, suffixes against recorded and same-evaluation names, reserved names refused, passwords from a CSPRNG in URI-safe characters
- [ ] Installing the app's allocation for each runtime evaluation, and recording its proposals in the commit that adopts it: generations, background re-evaluations, the taken-meanwhile rejection and the re-proposal
- [x] Placeholder values for `definitions check`
- [ ] Passwords as sensitive values: proposed ones are recorded as derived values of their evaluation; recorded ones still to join the app's sensitive values in matching
- [x] `pod.mount(db)`, its port-clash throw, and `postgres_mounts` in pod descriptions
- [x] `postgres_database` in app descriptions, and in `/apps/plan` diffs (the resource summary; the OI's own rendering still to check)
- [ ] Withholding pods that mount a Postgres database, with `postgres_database_unavailable` (unmapped)
- [ ] Discarding records on deregistration
- [ ] CLI rendering of the new description members
- [ ] Docs in `docs/` for definition authors
