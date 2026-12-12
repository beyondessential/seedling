# Changed declared writes reach an existing tmpfs volume

Scenarios for keeping a named tmpfs volume in line with the app's current declared writes. The unticked one needs a running host.

## Updating the volume

- [x] Change a parameter a tmpfs volume's declared write is built from; the file in the volume takes the new contents and the record names the new writes (verifies spec: ACTU#bringing-a-directory-in-line)
- [x] Change that parameter for an installed app whose deployment is started; the reconciler's volumes phase brings the file in line, a file the app wrote in the volume stays, and the deployment's instance and spec hash are unchanged, so nothing calls for a restart (verifies spec: ACTU#tmpfs-declared-write-changes)
- [ ] On a running host, change that parameter while the workload runs; its container is not restarted and reads the new file the next time it opens it (verifies spec: ACTU#ordering-and-workloads)
- [x] Edit a declared file from inside the container, then change the parameter; the edited file keeps the app's contents and a `volume_write_withheld` breadcrumb names the volume and path without contents (verifies spec: ACTU#bringing-a-directory-in-line)
- [x] Delete a declared file from inside the container, then change the parameter; the file stays deleted
- [x] Drop a declared write the app never touched; the file is deleted, and an empty directory the runtime made for it goes too
- [x] Drop a declared write the app edited; the file stays, and declaring the path again does not take it back
- [x] Replace a declared file with a symlink or a directory; later passes leave it as it is
- [x] Stop a pass between writing a file and recording it; the next pass records it and later changes still reach it (verifies spec: ACTU#applied-write-record)
- [x] Rotate the app's seed where a declared write is derived from it; the volume takes the new contents with no new generation (verifies spec: ACTU#tmpfs-declared-write-changes)
- [x] Change a non-tmpfs volume's declared write; its storage is left as it is (verifies spec: ACTU#volume-creation-and-seeding)

## The record

- [x] A created volume's record holds digests, never the declared contents (verifies spec: ACTU#applied-write-record)
- [x] Remove a directory's record; the next pass adopts it: an app file and an app-edited declared path stay, a missing declared path is written, and a later change reaches the paths it adopted as the runtime's (verifies spec: ACTU#applied-write-record)
- [x] Corrupt a directory's record; the directory is left as it is, the pass fails with the record named, and a start that mounts it waits
- [x] Recreate a volume after its directory went; the new record carries nothing over from the old one
- [x] Declare one write beneath another declared file; creating the volume fails and leaves no directory or record

## Waiting and faults

- [x] A start that mounts a named tmpfs volume not in line waits, and goes ahead once it is in line (verifies spec: ACTU#ordering-and-workloads)
- [x] A gate keyed on the changed parameter is not initiated until the volume is in line, then finds the new file (verifies spec: GRUN#initiating-runs)
- [x] A failed pass files `volume_update_failed`, which clears when a pass completes or the volume is removed (verifies spec: FLT#volume-faults)
- [x] Consecutive failed passes wait 30 seconds, doubling to a ten-minute cap; a change to the writes makes the next pass due at once (verifies spec: ACTU#failed-passes)
