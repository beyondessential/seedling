# V9: volume ownership

Scenarios showing a definition can make a volume's declared files readable by a container's user.
Cases needing a real host run on the dev VM (`docs/dev-vm.md`).

## Definition

- [x] `owner(10001)` gives 10001:10001, `owner(10001, 20)` gives 10001:20, and a volume without `owner` is 0:0 (verifies spec: VOL)
- [x] An ID below 0 or above 65535, for the user or the group, throws naming the range (verifies spec: VOL)
- [x] Calling `owner` on a static volume inside an action throws (verifies spec: VOL)
- [x] The app summary shows the volume's owner, and the web UI shows a non-root owner beside the volume (verifies spec: APPS)

## Creation

- [x] A named volume comes up with its root, each declared file and each directory created for one owned by the volume's owner (verifies spec: ACTU)
- [x] A named volume with no declared writes still has its root owned by the owner (verifies spec: ACTU)
- [x] An anonymous tmpfs volume and an anonymous container-runtime volume come up owned the same way (verifies spec: ACTU)
- [x] A directory already standing on the way to a declared path keeps its owner (verifies spec: VOL)
- [x] A non-tmpfs volume whose owner changes in the definition keeps the owner it was created with (verifies spec: ACTU)
- [ ] An anonymous container-runtime volume with no declared writes keeps its owner after a container running as another user first mounts it (verifies spec: ACTU)

## Tmpfs changes

- [x] Changing only the owner of a named tmpfs volume makes it not in line, and the next pass re-owns its root, the directories the runtime made and the files it still owns (verifies spec: ACTU)
- [x] A declared file the app changed keeps its owner through that pass (verifies spec: ACTU)
- [x] Adopting a directory with no record gives the declared files it records the owner (verifies spec: ACTU)

## `rt.write`

- [x] `rt.write` into an owned named or anonymous volume gives the file the volume's owner, and into an external volume 0:0 (verifies spec: RT)
- [x] `rt.write` over an existing file gives it the volume's owner (verifies spec: RT)

## On a host

- [ ] A container running as uid 10001 reads a `0640` declared file from a read-only tmpfs volume declared `.owner(10001)`, and cannot read it without the owner
- [ ] Changing that volume's owner in the definition re-owns the file without restarting the container
- [ ] The same holds on a host running containers in user namespaces of their own (K9)
