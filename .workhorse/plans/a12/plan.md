# Named migrations for the mesh database

The behaviour is in Mesh process control (MPRC), under Mesh state migrations. It takes the rules in Host infrastructure (INFRA) as they are, so the two databases cannot come to differ by accident.

## Decisions

- **Discard is refused while `mesh.db` is intact.** That is when it holds a migration this version lacks, or a migration failed. A record of migrations that cannot be read is damage, and can be discarded. Félix chose this over allowing discard with the fix named. R10 agreed to the state `unusable` in `/mesh/status`, and asked for a fault of its own, `mesh_state_unusable`, since `mesh_identity_unreadable` says that something is damaged. This card makes those spec changes on its own branch.
- **Going back to an earlier version is explained in `docs/deploying.md` only.** The later mesh process goes on running until it is replaced or the host restarts, and the earlier one may then refuse the database. Neither the Replace confirmation nor a check before replacing changes.
- **`just mesh-migration <name>`** creates one for the mesh, and `just migration <name>` stays the runtime's.
- **The order check covers both databases.** A base branch with no mesh migrations yet has to pass, as this card's own does.
- **The test pinning hashes of the mesh migrations goes.** The runtime keeps none.

## Notes for the build

- The numbered transition and the baseline are the runtime's alone. What is shared is reading what was received, the unknown-migration rule, applying in one transaction, collecting the files at build, and the order check.
- The mesh process looks again at a database it could not open, with increasing delays, so a migration that failed for want of disk space is tried again without anyone asking.
- Migrations run before the state key is loaded, so one can change tables but cannot read or encrypt again what is sealed.
- A development `mesh.db` from before this card fails on the first migration, since its tables are there already. That counts as a failed migration, so discard is refused: move `mesh.db` aside first, and then `seedling-ctl mesh discard --yes`. `docs/dev-vm.md` should say so for resetting a mesh database in general.
- `StoreError::TooNew` goes, since a database from a later version is now one holding a migration this version lacks.
- The runtime holds at most one of the two faults for `mesh.db`: whichever state the mesh process tells it of, the other's fault clears.
- `/mesh/discard` answers `requirements_invalid` while the state is unusable, as it does in every state but `unreadable`.
- `docs/skill/debugging-runtime.md` lists the mesh faults, and gains the new one.
- `AGENTS.md` describes how to add a migration, and has to name both databases.
