# Test cases: named migrations for the mesh database

## Applying migrations (verifies spec: MPRC)

- [x] A new mesh database records every migration by name, with a time and the version, and a second open applies nothing
- [x] A migration that fails leaves the database as it was, and the error names it
- [x] The rules shared with the runtime's database hold as before: order of name, all or none, refusing an unknown migration, and carrying on in a development build (verifies spec: INFRA)

## A state this version cannot use (verifies spec: MPRC, MSHM)

- [x] A database with a later version's migration is unusable, and the problem names the migration, the version that applied it and the one running
- [x] A migration that fails on a full disk leaves the state unusable, and one that fails on a corrupt database leaves it unreadable
- [x] With an unusable state the mesh process answers, keeps its port closed, refuses other requests and refuses discard, and leaves every file as it was
- [x] Once the database can be used again, the same node comes back without a restart
- [x] With `mesh.db` moved aside, the state is unreadable, and discarding begins a new node

## The daemon and console (verifies spec: FLT, MSHM, UI)

- [x] `mesh_state_unusable` is filed with no subject and does not mention discarding
- [x] It takes the place of a fault for an unreadable `mesh.db`, leaves one for a key file held, and both clear once the node runs
- [x] Every method but status and replacing the process is refused while the state is unusable, discard with `requirements_invalid`
- [x] The Mesh page gives the reason in place of everything else, with no Discard

## Order of merging

- [ ] The CI check fails on two mesh migrations whose order matters, and names the one to rename. The comparison itself has unit tests; that the script reads the mesh directory was only tried by hand
