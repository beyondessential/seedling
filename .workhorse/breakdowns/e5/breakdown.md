---
base: default
---

# Integrate Canopy

Seedling becomes its host's Canopy agent, enrolling itself and reusing bestool's library crates, with bestool's daemon kept off its hosts. It adopts Canopy for host reporting, certificates, backups, DNS names and workload identity tokens, and keeps metrics of its own in place of Munin, which Canopy links to. Application reporting and certificates landed over the relay; the enrolment card moves them onto Seedling's own connection and comes before every other Canopy card. After it, the strands are independent of each other except where an entry says otherwise. This card is for tracking and never merges: its working doc, `.workhorse/working-docs/e5/working-doc.md` on the `workhorse/e5` branch, holds the decisions and their reasons, and each card specs its own part.

## Report apps to Canopy as applications · H5

An app definition declares its Canopy application type in BSL, and Seedling reports each typed app to Canopy as an application whose health is the app's status, with its faults as detail. The first app to claim a type holds it; a later app declaring the same type gets a non-critical fault and no Canopy features, and takes the type over when the holder is removed. Also covers the fault filed when an app relies on Canopy and no offer has been live past a grace period. Every Canopy card here depends on this one.

## Issue certificates through Canopy · J5

For a hostname with no operator policy, Seedling requests its certificate from Canopy when an offer is live and the entitlements allow the hostname's app to have it, with HTTP-01 as the fallback. Seedling holds the key and submits a CSR; Canopy renews and Seedling collects, replacing the key when Canopy says it must. Adds a Canopy-only policy that drops the HTTP-01 fallback, for hostnames Seedling does not yet receive traffic for. Canopy certificates appear in the hostname view and satisfy warm-cert readiness like other runtime-managed certificates.

## Remove the backup-app framework · G5

Remove backup apps, backup strategies, Seedling's own backup scheduling and the `backup_failed` path across the runtime, OI, ctl and web interface, with a new migration dropping their tables. Operation-scoped volume bindings and the reserved `_volume` and `_filename` param keys stay. Independent of the Canopy work and can land at any point.

## Enrol Seedling with Canopy · E8

An operator enrols the host with the enrolment ticket and passphrase Canopy issues, through ctl, the OI or the web interface, and can unenrol it, or export its registration under a generated passphrase and import it on another host. Seedling keeps the registration in its database, the device key protected under its secret key like its other secrets; enrolment and the export format come from `bestool-canopy`. Every Canopy call moves onto Seedling's own connection through `bestool-canopy`'s transport, including the application reporting and certificate requests that used the relay. The relay, offers and the Canopy access setting are removed.

Replaces the missing-offer fault. While the host is not enrolled, each app relying on Canopy holds a fault saying so. When nothing has reached Canopy for 15 minutes, the host holds one `canopy_unreachable` fault naming when Canopy was last reached; it touches no app's status and is left out of the `health/faults` machine check. Every remaining Canopy card depends on this one.

## Seal the secret key to the TPM · F8

Where the host has a TPM, Seedling seals its secret key to it by default, so the key file beside the database is useless off that machine; the secret values, the Canopy device key and certificate keys it protects become bound to the host with it. A host without a TPM keeps the key file as it is, and an operator can turn sealing off. A host whose sealed key cannot be unsealed refuses to start and says why, as a missing key file does today. Losing the TPM loses the host's secrets, which the recovery path already covers: configuration backups carry secret values under the repository's encryption, never under the host's key. The seal binds to the TPM alone, with no boot-state PCRs: a copied disk is useless elsewhere, and firmware, bootloader and kernel updates never lock the key out. Binding to Secure Boot state waits until every target has a workable Secure Boot setup, which some hardware does not yet. Independent of the Canopy work.

## Report the host to Canopy · G8

Seedling's report carries the host facts bestool's daemon reported, the host's name and uptime. Its machine checks gain the daemon's host-level checks: disk space, inodes, memory, load, btrfs, time sync, distrusted trust roots and Tailscale.

## Record and graph metrics · J8

Seedling samples the host (CPU, memory, swap, load, filesystem use and inodes, disk I/O, network), each app's containers (CPU, memory, I/O, network) and volumes, and its ingress (requests per hostname by status class, latency) every minute, in place of Munin. Samples go in a store of Seedling's own, kept at full detail for a day and rolled up for longer as Munin keeps its data, with minimum, maximum and average per point. Metric names and kinds follow bestool's MET conventions, so they match the daemon's when metrics reach Canopy.

The operator interface answers range queries with a CLI command to match, and the console graphs the host on its host page and each app on its app page. Seedling reports where its console is reached on the tailnet with its host facts, for Canopy to link to. Follows the host report card.

## Link Canopy machines to Seedling's metrics

Canopy links a machine to where its metrics are viewed, as it links to Munin today. The machine reports the address with its host facts, from Seedling its console's address on the tailnet, and Canopy holds it as one of the machine's reported figures like the Munin flag, offering the link in the machine's detail view beside Munin's for hosts that still run Munin. A Canopy card, moved to that workspace when created; pairs with the metrics card.

## Graph Postgres clusters

For each Postgres cluster a backup declaration names, Seedling samples connections, database sizes, transactions, cache hit ratio, locks, WAL written and archiving lag, and the console graphs them on the app's page. Follows the metrics and WAL archiving cards.

## Send metrics to Canopy

Seedling sends the metrics it keeps to Canopy, from its own store, so a host that was offline sends what it kept once it reconnects. Waits on Canopy accepting metrics, which nothing in Canopy does yet. Follows the metrics card. We could then also consider pulling metrics or graphs from canopy where the local data has been deleted from disk pressure or retention.

## Back up Seedling's own state · K8

Builds the backup path every later backup card runs on, proving it against Canopy with types that need no app. Seedling registers backup types to Canopy as its own, takes their `backup_now`, fetches the target and refreshed credentials Canopy hands out, runs kopia through `bestool-kopia` and reports progress and outcome. Seedling's host report is the `alertd` source Canopy sends `backup_now` and credentials to, so this needs no Canopy change. Runs on bestool's backup run driver, which bestool card C5 lifts into a library crate.

Its own two types, which no app declares: configuration (app definitions with their provenance, parameter values including secrets, each app's seed, operator settings, and certificates an operator supplied), backed up whenever it changes; and the audit log's directory, rotated files included, backed up frequently. Secret values and app seeds travel decrypted inside the encrypted repository, so the host's secret key never leaves it. Runtime state and the Canopy registration are not backed up.

## Back up apps through Canopy · D9

An app declares its backups in BSL: each names a Canopy backup type, the volumes it covers, and optional closures that quiesce and resume the app around the snapshot. Seedling registers those types alongside its own and runs them on the state backups card's path, snapshotting the declared volumes through operation-scoped bindings. A `backup_now` arriving during a lifecycle operation waits for it to finish, up to a deadline. Follows the state backups card.

## Back up journal logs through Canopy · E9

Seedling backs up the logs it and its apps write to the host's journal, exporting each one's entries by the journal fields Seedling attaches to its units. Settles how far back each run reaches and how much it carries, and whether apps' logs share one backup type or get one each. Follows the state backups card.

## Archive Postgres WAL through Canopy

A backup declaration can mark its data as a Postgres cluster by naming the volume and path of its data directory, and Seedling then archives the cluster's WAL continuously beside its base backups, as bestool card L4 designs for bestool's hosts. The app's Postgres hands each completed segment to Seedling at the metadata endpoint that also serves identity tokens, and Seedling uploads it in barman's layout through `bestool-kopia`'s `barman` feature, answering only once it is offsite. Segments are accepted without upload while Canopy does not name the cluster, so an app ships with archiving always configured.

Seedling reports each archivable cluster on its status push, records the timeline, WAL position and segment size in each base backup's tags, and faults the app when a segment cannot be archived or conflicts with one already there. A second app on the host presenting a system identifier another already archives is not archived and holds a fault. Needs the app backups card, Canopy card M7, whose cluster list, archive naming and `archive` credentials reach the `alertd` source Seedling's host report is, and bestool card S4's `barman` feature; builds the token endpoint if the identity tokens card has not.

## Restore apps from Canopy backups

An operator restores an app's backup type from a chosen snapshot through ctl, the OI or the web interface, within the restore window opened in Canopy. Seedling stops the app, swaps the data in and keeps the previous data aside. Follows the backups card.

## Restore Postgres to a point in time

A restore of a Postgres backup declaration takes an optional target time. Seedling picks the newest base backup frozen before it, refuses a time no base backup reaches, and writes the recovery settings into the restored data directory so the cluster replays WAL fetched through the endpoint from the archive Canopy names, which may be another machine's. A restored cluster always starts a new timeline, recovering to the snapshot's own end where there is no WAL to replay, so it never archives onto the original's keys. Follows the restore and WAL archiving cards.

## Recover a host from its backups

An operator rebuilds a lost host by installing a blank OS and Seedling, enrolling it as the same Canopy machine with a fresh ticket, restoring a configuration snapshot, then each app's workload backups, then starting the apps. Restoring configuration registers its apps without installing or starting them, so no app runs on empty volumes before its data arrives, and registers each with its backed-up seed, so values derived from it match the restored data. The operator picks the configuration snapshot from the time of the workload snapshots, or the target time where Postgres apps are restored to a point in time, so each app's definition and parameters match its data. Being the same machine, the host carries on each cluster's WAL archive on the new timeline its restore starts. Follows the restore card, and the state backups card for the configuration snapshot.

## Publish DNS names through Canopy · V8

The operator sets the host's public addresses and turns registration on. Seedling then registers every ingress hostname Canopy allows the app to publish with those addresses, and withdraws names that are no longer declared. Includes a helper that detects the public IP and suggests it for the operator to confirm, across ctl, the OI and the web interface. Noting this has nothing to do with TLS, which is separate.

## Serve identity tokens to app containers · W8

Seedling serves a metadata endpoint at a fixed IPv6 address, with the hostname `localmeta` injected into every container, in the manner of a cloud metadata service. It identifies the calling app by the pod the request comes from, its address and the bridge it arrives on, and mints a fresh Canopy identity token over its own connection as that app's application, keyed by the app's name (Canopy card X7). Only a pod whose BSL declares tokens with `pod.canopy_oidc()` gets them, optionally limited to the audiences it lists, beneath Canopy's grants.

## Package Seedling as a deb · D8

Build Seedling into a deb published to our apt repository, the way bestool's release workflow builds and publishes its own: the daemon, ctl and web binaries, their systemd units, and the directories they need. The package keeps Seedling and bestool's daemon off the same host. bestool ships its daemon in the same package as its CLI, so a package-level conflict would also keep the CLI off, which the bestool CLI card wants on Seedling hosts. The conflict therefore sits in the units instead: for example, Seedling's unit declaring a systemd conflict with `bestool-alertd.service`, or a start condition that fails while that unit is enabled. Independent of the Canopy work.

## Tamanu health on Seedling · C9

Decides which of bestool's Tamanu-specific health checks (sync sessions and errors, FHIR jobs and materialisation, reporting schema and roles, Postgres tuning and checksums, migrations, Tamanu service and HTTP checks, version drift) still matter for Tamanu running on Seedling, and where they run: inside the Tamanu app and surfaced through its Seedling health, or run by Seedling against an app of the Tamanu type. Seedling knows which apps are Tamanu from their declared Canopy type, so nothing is discovered on the host. Kept out of the Canopy integration itself.

## Reach a Seedling host from bestool's CLI

bestool's CLI commands that ask its daemon (Canopy names, certificates and similar) have nothing to ask on a Seedling host, where the daemon does not run. Either Seedling exposes some or all of the daemon's API, or bestool's CLI learns to talk to Seedling's operator interface and run its commands through it. Spans bestool and Seedling, and follows the enrolment work.
