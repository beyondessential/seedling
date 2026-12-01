# Report the host to Canopy: test cases

Ticked cases are covered by automated tests on the branch. The unticked ones need a real host, or a Canopy instance, to run by hand.

## Host checks

- [x] A check that runs past its time limit is `broken` for that tick, as a single result with a `reason` (verifies spec: HOST)
- [x] On the next tick, a check still running from an earlier tick is not started again and is `broken`, with a reason saying its earlier run has not finished; once it finishes, it runs on the following tick (verifies spec: HOST)
- [x] Each tick's checks and facts replace the previous tick's whole; before the first tick `/server/host` has no time the checks last ran, and no checks or facts (verifies spec: HOST, STS)
- [x] btrfs reads Seedling's volume records after listing the subvolumes, and counts a subvolume as recorded only when its host path matches exactly, including a subvolume under a `@` root (verifies spec: HOST)
- [x] Held volumes and site volumes count as recorded subvolumes (verifies spec: HOST)
- [x] With the volume records unreadable, a btrfs instance has no `unrecorded_subvolumes`, has an `error`, and is at least `warning`; one that is already `failed` stays `failed` (verifies spec: HOST)
- [x] Mounts under podman's storage roots are left out of `inodes` and `filesystems`, and nearby host paths are kept; with the storage roots unknown, `inodes` is `broken` and `filesystems` is left out (verifies spec: HOST, LINUX)
- [ ] On a host with a BTRFS root and running apps, `seedling-ctl host` shows one btrfs instance per filesystem, keyed by its shortest mount point, with an unrecorded count matching the subvolumes Seedling did not make (verifies spec: HOST)
- [ ] On a host with an NFS mount and a snap (squashfs) mount, neither appears among the `inodes` instances (verifies spec: HOST, LINUX)
- [ ] On a host without the `btrfs` tool but with a BTRFS filesystem mounted, `btrfs` is `broken` with a reason (verifies spec: HOST)
- [ ] With `tailscaled` enabled only for this boot (`systemctl enable --runtime`), `tailscale_config` is `failed` (verifies spec: HOST)

## Host facts

- [x] An undetermined `ipv4`, `ipv6`, `osTimezone` or `nat64` is left out, never sent as `false` or `UTC` (verifies spec: HOST)
- [x] A fact lookup past its time limit is left out of that tick (verifies spec: HOST)
- [x] A public address is kept across a failed lookup, cleared when its family has no egress, and not looked up while the host is not enrolled (verifies spec: HOST)
- [x] Local addresses leave out loopback, link-local, tailnet, container and pod-network addresses (verifies spec: HOST)
- [x] The public address lookup tries the next service when one refuses or answers with the wrong family (verifies spec: HOST)
- [ ] On an enrolled host, `wanIpv4` and `wanIpv6` match the host's public addresses, and are looked up no more than once an hour (verifies spec: HOST)
- [ ] On an EC2 instance with instance metadata tags enabled, `instanceTags` holds the instance's tags (verifies spec: HOST)

## Reports

- [x] Each tick sends the Seedling report and a host report with `source: "alertd"` carrying that tick's checks and facts (verifies spec: CNR)
- [x] One report failing to build or send does not stop the other, and each outcome is recorded under its own kind (verifies spec: CNR)
- [x] `canopy_report_failed` is filed and cleared separately for the subjects `seedling` and `host` (verifies spec: FLT, CNR)
- [x] While not enrolled, or with the registration unreadable, nothing is sent, yet the host checks still run (verifies spec: CNR, HOST)
- [x] The certificate step does not wait on the host checks (verifies spec: CNR)
- [x] Every single-result check carries exactly `check`, `result` and `detail` (verifies spec: CNR)
- [x] Both report outcomes survive a restart, a half-recorded host outcome reads as unreadable, and deregistration discards both (verifies spec: CNR, CNPY)
- [ ] On an enrolled host, Canopy shows the machine with the host checks and facts under bestool's source, graded by the operator's existing check policies (verifies spec: CNR)

## Operator interface, CLI and console

- [x] `/server/host` returns the latest checks and facts with the report's own member names, without running a check (verifies spec: STS)
- [x] The Canopy status gives the latest outcome of each kind of report (verifies spec: CNPM)
- [x] `seedling-ctl host` shows when the checks last ran, each check's result, each instance's key and result, and the facts, with an undetermined fact shown as absent (verifies spec: CLI)
- [x] The console's host page shows the Checks and Facts tables and when the checks last ran (verifies spec: UI)
- [x] The console's Canopy page shows the latest Seedling and host report outcomes (verifies spec: UI)
- [ ] On a real host, the console's host page matches the host page mockup and stays readable with many filesystems (verifies spec: UI)
