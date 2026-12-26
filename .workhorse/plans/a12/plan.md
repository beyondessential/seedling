# Named migrations for the mesh database

The behaviour is in Mesh process control (MPRC), under Mesh state migrations. It takes the rules in Host infrastructure (INFRA) as they are, so the two databases cannot come to differ by accident.

## Decisions

- **Discard is refused while `mesh.db` is intact.** That is when it holds a migration this version lacks, or a migration failed. A record of migrations that cannot be read is damage, and can be discarded. Félix chose this over allowing discard with the fix named. It needs a new `state` in `/mesh/status`, which is R10's interface, so it waits on a Question there.
- **Going back to an earlier version is explained in `docs/deploying.md` only.** The later mesh process goes on running until it is replaced or the host restarts, and the earlier one may then refuse the database. Neither the Replace confirmation nor a check before replacing changes.
- **`just mesh-migration <name>`** creates one for the mesh, and `just migration <name>` stays the runtime's.
- **The order check covers both databases.** A base branch with no mesh migrations yet has to pass, as this card's own does.
- **The test pinning hashes of the mesh migrations goes.** The runtime keeps none.

## Notes for the build

- The numbered transition and the baseline are the runtime's alone. What is shared is reading what was received, the unknown-migration rule, applying in one transaction, collecting the files at build, and the order check.
- The mesh process looks again at a database it could not open, with increasing delays, so a migration that failed for want of disk space is tried again without anyone asking.
- Migrations run before the state key is loaded, so one can change tables but cannot read or encrypt again what is sealed.
- A development `mesh.db` from before this card fails on the first migration, since its tables are there already. That counts as a failed migration, so discard is refused: move `mesh.db` aside first, and then `seedling-ctl mesh discard --yes`. `docs/dev-vm.md` should say so for resetting a mesh database in general.
- `AGENTS.md` describes how to add a migration, and has to name both databases.
