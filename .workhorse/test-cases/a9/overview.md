# Migrations named by timestamp

## Applying migrations

- [ ] A new database ends up with every migration recorded, with a time and version (verifies spec: INFRA)
- [ ] Opening an up-to-date database again applies and writes nothing
- [ ] A database missing the last few migrations receives them in name order (verifies spec: INFRA)
- [ ] A database missing one that sorts before others it has received still receives it (verifies spec: INFRA)
- [ ] When the second of two outstanding migrations fails, neither its changes, the first's, nor either's record remain, and the error names it (verifies spec: INFRA)
- [ ] A failure on a database's first migrations leaves no `migrations` table behind
- [ ] A migration with Rust runs it after its SQL, in the same transaction
- [ ] Two connections opening an out-of-date database together apply each migration once
- [ ] An unreadable `migrations` table is an error, not an empty set (verifies spec: INFRA)

## Unknown migrations

- [ ] A released build refuses a database with a migration it lacks, naming the migration and both versions (verifies spec: INFRA)
- [ ] A development build warns with the same details, applies what is missing and opens (verifies spec: INFRA)

## Collecting migrations at build time

- [ ] A file whose name does not fit the pattern fails the build, naming the file
- [ ] An `.rs` with no `.sql` fails the build

## Order check

- [ ] Unrelated migrations pass when the new one sorts before one on the base branch
- [ ] Two migrations adding different columns to one table pass in either order
- [ ] A table rebuild that sorts before, and merges after, a column added to that table fails, naming the migrations
- [ ] Two orders that differ only in a `CHECK` constraint, an index or a trigger fail

## Transition release

- [ ] A database part way through the numbered migrations is finished by the old runner, converted, and given the timestamped ones
- [ ] A database at the last numbered migration is converted with its data intact
- [ ] A new database goes through both systems and ends with only the `migrations` table
- [ ] A database holding a numbered version above the build's is refused and left unchanged
- [ ] A database whose numbered migration has different content still fails the old hash check
- [ ] An empty `schema_version` with no other tables is treated as a new database
- [ ] A timestamped migration failing during the transition leaves the database still on `schema_version`, and the next open tries again
- [ ] A database built from the baseline matches one the old runner built, in schema and in rows

## Removal release

- [ ] A new database starts from the baseline
- [ ] A converted database opens with nothing to apply
- [ ] A database with `schema_version` and no `migrations` is refused, naming the transition release
