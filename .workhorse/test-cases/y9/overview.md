# Declare Postgres databases in BSL

The scenarios that verify Y9. A ticked case has an automated test; nothing here is verified by hand, since the whole card is BSL and runtime behaviour with no UI.

## Declaration

- [x] `app.postgres("orders")` declares a Postgres database, which the app's resources hold under its name (verifies spec: PGDB#declaration)
- [x] Declaring the same name twice gives one database, carrying both calls' settings (verifies spec: PGDB#declaration)
- [ ] `app.postgres` outside the static context returns the static database, and throws where none was declared (verifies spec: PGDB#declaration)
- [ ] Every builder method throws inside an action closure (verifies spec: PGDB#builder-methods)
- [ ] A name that breaks the name rules throws (verifies spec: PGDB#declaration)

## Builder methods

- [x] `min_major` takes 18 or more, throws below it, and a second call replaces the first (verifies spec: PGDB#builder-methods)
- [x] A database that never calls `min_major` requires 18 (verifies spec: PGDB#builder-methods)
- [x] `extension` declares each extension once, and throws on a name outside the rules (verifies spec: PGDB#builder-methods)
- [x] `connections` takes a minimum and a maximum, and a second call replaces the bounds (verifies spec: PGDB#builder-methods)
- [x] `connections` throws where the minimum is above the maximum, or either is below 1 (verifies spec: PGDB#builder-methods)
- [x] A database that never calls `connections` takes 1 and 20 (verifies spec: PGDB#builder-methods)
- [x] `port` defaults to 5432 and follows the port rules (verifies spec: PGDB#builder-methods)
- [ ] A `PostgresDatabase` offers no `canopy_type` (verifies spec: PGDB#builder-methods)
- [ ] The runtime holds a database's roles to its connection maximum (verifies spec: PGDB#builder-methods)

## Roles

- [x] `role(name)` declares an additional role once per name (verifies spec: PGDB#roles)
- [ ] `owner()` returns the owner role, which no declaration names (verifies spec: PGDB#roles)
- [ ] In an action closure, `role(name)` returns a declared role and throws for one the static context never declared (verifies spec: PGDB#roles)

## Connection details

- [x] `host()` is `localmount` and `port()` is the database's port (verifies spec: PGDB#connection-details)
- [x] `url()` names the owner role, the mount host, the port and the recorded database name (verifies spec: PGDB#connection-details)
- [ ] `role.url()` percent-encodes each component the connection URI syntax requires encoded (verifies spec: PGDB#connection-details)
- [ ] Every method gives the same value in the static, validator and action contexts of every evaluation once the names are recorded (verifies spec: PGDB#connection-details)
- [x] An evaluation with no host gives placeholder values of the same form, the same on every run (verifies spec: PGDB#connection-details)
- [ ] An evaluation with no allocation installed throws rather than inventing names (verifies spec: PGDB#connection-details)

## Allocation

- [x] A name is built from the app, database and role names, lowercased, with other characters replaced and shortened to the identifier limit (verifies spec: PGDA#allocation)
- [x] A suffixed name still fits the identifier limit (verifies spec: PGDA#allocation)
- [x] A name another record holds is suffixed, held databases' names included (verifies spec: PGDA#allocation)
- [x] A name proposed earlier in the same evaluation is taken (verifies spec: PGDA#allocation)
- [x] Every role of one database shares its database name, with its own role name and password (verifies spec: PGDA#allocation)
- [x] A recorded allocation is given back unchanged, and proposes nothing (verifies spec: PGDA#allocation)
- [x] A password holds 128 bits from a CSPRNG in characters that need no encoding in a connection URI (verifies spec: PGDA#allocation)
- [x] A reserved Postgres database or role name is never allocated (verifies spec: IDN#reserved-names)
- [x] Recording refuses a database or role name another record holds (verifies spec: PGDA#allocation)
- [ ] Proposals are recorded by the commit that makes the evaluation's resource graph the app's current one, generation or not (verifies spec: PGDA#allocation)
- [ ] A plan and a definition check discard their proposals (verifies spec: PGDA#allocation)
- [ ] A request whose proposed name was taken meanwhile is rejected with `requirements_invalid`, leaving the generation as it was (verifies spec: PGDA#allocation)
- [ ] An evaluation the runtime made of its own accord whose proposed name was taken meanwhile is evaluated again with fresh proposals (verifies spec: PGDA#allocation)
- [ ] Records outlive a definition that stops declaring the database or role (verifies spec: PGDA#allocation)
- [x] Deregistration discards an app's records (verifies spec: PGDA#allocation)

## Mounting

- [ ] `pod.mount(db)` records the mount, and the pod's description lists it as `database:port` (verifies spec: PGDB#mounting)
- [ ] Mounting a database at a port the pod already mounts throws, leaving the earlier mount as it was (verifies spec: PGDB#mounting)
- [ ] Mounting a service at a port a mounted database holds throws, and the reverse (verifies spec: PGDB#mounting)
- [ ] An instance of a pod that mounts an unmapped database is withheld, under `postgres_database_unavailable` naming it unmapped (verifies spec: PGDB#mounting)

## Descriptions and secrets

- [ ] An app's description reports a `postgres_database` with its minimum major, connections, port, extensions, roles and description (verifies spec: APPS#resources)
- [ ] A plan's diff reports a Postgres database added, removed or modified, naming the members that differ (verifies spec: PRM#change-planning)
- [ ] A role's password is withheld wherever a sensitive value is, in responses, events and descriptions (verifies spec: SEC#redaction)
- [ ] A recorded password matches as one of its app's sensitive values, whether or not the definition still declares the role (verifies spec: SEC#matching)
- [ ] A proposed password is withheld from anything built from the evaluation that proposed it (verifies spec: SEC#matching)
