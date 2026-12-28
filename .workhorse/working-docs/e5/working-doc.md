---
status: draft
---

# Integrate Canopy

Broad strokes of how Seedling adopts Canopy for its identity, status reporting, TLS certificates, backups, DNS records and workload identity tokens, before splitting into focused implementation cards.

## Starting point

What each side has today, as read from Seedling main, Canopy main and bestool main.

- **Seedling reaches Canopy through the relay.** A connected client (bestool) offers to carry requests under its own identity (RLY, since removed by E8). Seedling core already depends on `bestool-canopy` for the typed client and wire types, with a transport of its own that sends each request over the relay.
- **Landed from this card's breakdown, all over the relay:** apps declare a Canopy application type and are reported as applications keyed by app name, with health graded from the app's status and a fault when no offer has been live for a while ([CNR](../../specs/runtime/canopy-reporting.md), H5); Canopy certificates with a Canopy-only policy ([TCAN](../../specs/runtime/tls/canopy.md), J5); the backup-app framework is gone (G5).
- **bestool's Canopy library crates.** `bestool-canopy` holds enrolment (an operator-issued ticket and passphrase, claiming a pre-created server record), a machine-bound encrypted registration store with export and import, a transport that picks Canopy's tailscale or mTLS auth path and renews the device certificate, and helpers for entitlements, certificates and backup targets. `bestool-kopia` drives the kopia CLI, including a loopback re-signing proxy that refreshes short-lived credentials. `bestool-alertd` is the health daemon: it reports as the `alertd` source, with host checks (disk, btrfs, certificates, trust roots) alongside Tamanu-specific ones.
- **Canopy identities belong to the box.** One identity per machine. Which application a request concerns comes from the request body (name, `application_type`), never the credential.
- **Certificates (Canopy CRT).** `POST /certificates/request` with a CSR for exactly one name. The device holds the key; Canopy renews and the device collects.
- **DNS names (Canopy ADR).** `POST /names/register` with a name and addresses; an empty list withdraws. Authorised per application by `may_manage_dns`. Canopy does not verify the addresses.
- **Backups (Canopy BAK).** Per machine and type, with no record of which source registered a type. The device declares capabilities, fetches the target and short-lived STS credentials, and reports progress and outcome. Canopy owns schedules, retention and maintenance. `backup_now` on the status response is hard-coded to the `alertd` source.
- **Postgres WAL archives (bestool L4, Canopy M7, bestool S4).** Designed and under way. A host archives each Postgres cluster's WAL continuously beside its kopia base backups, in barman's layout under a destination Canopy hands down (`barman/<machine id>/`, the cluster's system identifier as the server name), so a backup restores to any point its archive covers. Snapshot base backups need no `backup_label`: L4's spike showed point-in-time recovery from a crash-consistent snapshot holding both the data and its WAL is correct on Postgres 12 to 18. The device reports each archivable cluster on its status push, Canopy names which to archive and issues `archive` credentials, and base backups move to weekly once a cluster archives. In M7 these reach only the `alertd` source, as `backup_now` does. The barman layout code lands in `bestool-kopia` behind a `barman` feature.
- **Identity tokens (Canopy A5).** `POST /identity-tokens` with an audience and optional `application_type`, returning a short-lived JWT. Grants per relying party, per machine or per application.
- **Munin.** Hosts installed by infra run Munin and its node agent, with Caddy serving the rendered graphs on the tailnet at port 4950. Graphs come from Munin's stock host plugins, its Postgres plugins over the host's socket, a Caddy plugin, and the daemon's `/metrics` in Munin format (bestool MET). The daemon reports whether Munin's node agent is installed, and Canopy links to port 4950 on the machine's tailnet name when it is (Canopy SVC). Seedling has no metrics; its console is reached over the tailnet through `tailscale serve`.

## Behaviour

### Cross-cutting

- Seedling hosts start greenfield. bestool's daemon conflicts with Seedling: a host runs one or the other, and Seedling takes on the daemon's responsibilities on its own hosts.
- An operator enrols a Seedling host in Canopy with the enrolment ticket and passphrase Canopy issues for a pre-created server record. Seedling claims the record, and holds the device key and server identity from then on.
- Seedling keeps the registration (server identity, device key, API address) in its database, the device key protected under its [secret key](../../specs/runtime/secrets.md#secret-key) like the other secret values it holds. Where the host has a TPM, the secret key is sealed to it by default, which binds the registration to the machine along with every other secret; that has its own entry in the breakdown.
- An operator can export the host's registration under a generated passphrase and import it on another host, as bestool does, to move a host's identity to new hardware.
- Every Canopy call Seedling makes goes over its own connection, under the host's identity. The relay and offers go, and so does the Canopy access setting: unenrolling is how an operator turns Canopy off. A host that is not enrolled has no Canopy features.
- While the host is not enrolled, each app relying on Canopy holds a fault saying so, filed at once.
- A host is expected to go offline and keep working. When nothing has reached Canopy for 15 minutes, the host holds one `canopy_unreachable` fault, against no app, saying when Canopy was last reached and to check the network. It clears on the next successful contact. It leaves app statuses alone, and does not count towards the `health/faults` machine check, since Canopy only ever receives it once the outage is over.
- Canopy answering a report with an error stays `canopy_report_failed`, filed at once: that is a defect rather than a network problem.
- App types, application reporting and app health stay as [CNR](../../specs/runtime/canopy-reporting.md) specifies, sent over Seedling's own connection. Seedling finds the apps to report from their declared Canopy types; it never looks for software installed on the host outside it.
- Seedling's report carries the host facts the daemon reported: the host's name and uptime.
- Seedling's machine checks gain the daemon's host-level checks: disk space, inodes, memory, load, btrfs, time sync, distrusted trust roots and Tailscale.

### Certificates

- Canopy certificates are requested over Seedling's own connection, as [TCAN](../../specs/runtime/tls/canopy.md) specifies, within one chain of certificate strategies that app and site ingresses share, in order: tailnet, internal CA, Canopy, DNS-01, HTTP-01 ([TLSC](../../specs/runtime/tls/chains.md)). Each strategy admits the hostnames its own rule allows, and a hostname's chain is the strategies that admit it.
- Canopy applies to a hostname an app with a Canopy type declares, and to one a site ingress declares. A site ingress never counts towards the application type a certificate request carries, since it may forward to apps of several types or to none; Canopy resolves the application itself, or an administrator assigns the name.
- A policy, or a site ingress's TLS mode, pins a hostname to one strategy. Every strategy can be pinned, HTTP-01 and the internal CA included, and the Canopy-only and DNS-01 policies are pins like the others. A site ingress's mode wins over a wildcard policy, and an exact policy that disagrees with a mode an operator chose is refused.
- Adding a DNS provider creates no policy of its own. DNS-01 joins the chain after Canopy for names in the provider's zones, so on an enrolled host a new name of a site ingress, or of an app with a Canopy type, waits for Canopy even where DNS-01 could issue.
- A hostname with no certificate does not fall back from the strategy that admitted it to a later one, as J5 settled for Canopy.

### Backups

- Seedling performs backups of its apps' data itself, with kopia, against the target and credentials Canopy hands out.
- An app declares its backups in BSL ([BKD](../../specs/language/backup.md)): each names a Canopy backup type and the volumes it covers, the app's own and the external volumes it is given, though not a bind site volume, which is the operator's to back up. A run freezes those volumes as read-only snapshots and uploads from them, with the app running throughout. A host whose volume store cannot snapshot, which is the development opt-out, reads the volumes live instead and reports no snapshot moment at all. Making an app consistent for the snapshot, with closures that quiesce and resume it, is a card of its own and waits for a workload that needs it.
- A snapshot holds one directory per volume, under `volumes/<name>/` for the app's own and `external/<name>/` for what each external volume is mapped to, which is what a restore reads.
- Seedling registers each app's backup to Canopy as a backup source: the declared type with the app's name as its instance, so several apps of one type on a host are told apart. Seedling's own types are sources with no instance. An agent that registers sources with instances reads the sources to run from `backup_sources_now` rather than `backup_now`, and files each source's snapshots under a snapshot source of its own.
- Seedling's host report is Canopy's `alertd` source, which the run requests and backup credentials already go to, so this needs no change in Canopy.
- Backups are not hooked into the app's lifecycle: a run never waits for a lifecycle operation, and an upgrade, an uninstall or a deregistration never waits for a run. A run whose app backup goes away while it is in flight finishes against the volumes it started with, and its outcome reaches Canopy without faulting an app that no longer declares it.
- A failed run of an app backup faults the app itself, with the backup type as its subject, so the app shows as degraded. An app declaring a backup while the host is not enrolled holds the not-enrolled fault, which withholds nothing: the app installs, starts and runs as it would otherwise.
- A host runs one backup at a time, across every backup source: a run started while another is going waits its turn before it fetches a target or freezes anything. bestool's agent does the same. The cap on reports waiting to be sent is one per backup source rather than one for the host.
- Restores are operator-run on the host (ctl, OI, web) for a backup type and snapshot, within the restore window an operator opens in Canopy. Seedling stops the app, swaps the data in, and keeps the previous data aside.

### Postgres WAL archiving

Card R9 (working doc on the `workhorse/r9` branch) has Seedling run Postgres clusters itself, each its own Canopy application of type `postgres`, and takes over WAL archiving, point-in-time restore and cluster graphs for them. Postgres an app runs in a container of its own is an opaque workload, backed up as volumes like any other. This card's design carries over to managed clusters, with Seedling setting each cluster's archive and restore commands itself, as:

- Base backups are as the [Postgres clusters](../../specs/runtime/postgres/clusters.md#backups) spec has them: taken as bestool's `postgresql` method takes one, with tags recording the timeline, the WAL position at the backup and the cluster's WAL segment size.
- A cluster's base backup is a backup source like any other, so it waits in the host's single backup queue: a run started while a large app backup uploads begins once that ends. WAL archiving is continuous and is not a backup run, so it does not queue.
- Seedling's status push lists each cluster as M7 specifies: system identifier, base backup type, major version, archiving state, and while archiving or waiting on a restart, the timeline, how far WAL is written and the last segment archived with when.
- Seedling answers a segment only once it is uploaded, so Postgres keeps its WAL until then and its own archiver statistics stay truthful. While Canopy does not name the cluster to archive, segments are accepted without upload.
- Seedling uploads under `archive` credentials to the destination Canopy hands down, in barman's layout, and never overwrites a segment. A segment whose key already holds different content is a conflict, and the cluster holds a fault until a segment archives again; so does a segment that cannot be uploaded.
- A restore takes an optional target time. Seedling picks the newest base backup frozen before it, refuses a time no base backup reaches, replays WAL from the archive Canopy names (which may be another machine's), and starts a new timeline, recovering to the snapshot's own end where there is no WAL to replay. The restored cluster never archives onto keys the original's later WAL holds.

### Seedling's own backups

- Seedling backs up types of its own, which no app declares, as [BKP](../../specs/runtime/backups.md#own-backup-type) specifies:
  - **Configuration:** what the operator asked for and would find annoying to recreate. App definitions with their provenance, parameter values including secrets, each app's [seed](../../specs/runtime/secrets.md#app-seeds), operator settings, and certificates an operator supplied. Backed up whenever it changes.
  - **Logs:** the audit log, and the entries Seedling and its apps write to the host's journal.
  - **Database shell audit**, under bestool's type for it.
- Runtime state is not backed up: instance and container identities, network state, operations and their journal, observations, and certificates the runtime obtained itself. A rebuilt host derives it again from configuration.
- Secret values and app seeds travel in the configuration backup decrypted, protected by the repository's own encryption. The host's secret key never leaves the host; a restoring host encrypts the values under its own key.
- The Canopy registration is not backed up.

### Recovering a host

- An operator recovers a lost host by installing a blank OS and Seedling, enrolling it in Canopy as the same server, restoring a configuration snapshot, then restoring each app's workload backups, then starting the apps.
- Restoring configuration registers its apps without installing or starting them, so no app runs on empty volumes before its data arrives.
- Restoring configuration registers each app with its backed-up seed rather than a fresh one, so values derived from the seed, such as generated database passwords, match what the restored volumes hold. With the secret key sealed to the TPM, this is the only way back from a hardware failure: moving the disk to new hardware no longer works.
- The operator picks the configuration snapshot from the time of the workload snapshots being restored, or of the target time for managed Postgres clusters restored to a point in time, so each app's definition and parameters match its data.
- The recovered host enrols as the same Canopy machine, so each managed Postgres cluster's archive carries on under the same destination, on the new timeline its restore starts.

### Metrics

Seedling keeps its own metrics in place of Munin, graphs them in the console, and Canopy links to them.

- Seedling samples every minute:
  - **The host:** CPU by mode, memory, swap, load, use and inodes per filesystem, I/O per disk, traffic per network interface.
  - **Each app:** CPU, memory, I/O and network traffic of its containers, read from their resource-control groups, and the space each of its volumes uses.
  - **Ingress:** requests per hostname by status class, and response latency.
  - **Each managed Postgres cluster**, on card R9: connections, database sizes, transactions, cache hit ratio, locks, WAL written, and archiving lag where it archives.
- Metrics follow the conventions of bestool's MET: `snake_case` names carrying their unit, gauges or counters named `_total`, and labels for dimensions such as a mount point or an interface. A counter is graphed as a rate, and a decrease reads as the reset it is.
- Seedling keeps samples at full detail for a day, then rolls them up into coarser tiers for a week, a couple of months and a year and more, as Munin keeps its data. Each rolled-up point keeps the minimum, maximum and average, so a spike survives the roll-up.
- Samples are kept on the host only and are not backed up. A rebuilt host starts its graphs afresh.
- The operator interface answers a query for metrics over a time range at a resolution, with a CLI command for it. The console graphs host metrics on the host page and an app's metrics on its app page.
- Seedling reports, with its host facts, where its console is reached on the tailnet, and Canopy links a machine to its metrics there, beside the Munin link for hosts that still run Munin.
- The store doubles as the backlog for sending metrics to Canopy later: a host that was offline sends what it kept once it reconnects.
### DNS names

- The operator sets the host's public address or addresses once. Registration is off until the operator turns it on.
- With registration on, every ingress hostname that Canopy allows the app to publish (`may_manage_dns`) is registered with those addresses.
- With registration on, the hostname of every site ingress with an attachment is put to Canopy as well, whatever its attachments and TLS mode, other than internal and tailnet names. A site ingress does not count towards the application type the registration carries, as for a certificate request, so a name only a site ingress makes a candidate is registered without one.
- A published name is withdrawn for a change of application type only when both the old and the new registration carry one.
- A "detect public IP" helper suggests an address for the operator to confirm. It never sets one on its own.

### Identity tokens

- Seedling serves a metadata endpoint at a fixed IPv6 address that is the same in every app container (`<host prefix>:fffe::2`), in the manner of a cloud metadata service, with the hostname `localmeta` for it injected into every container. It identifies the calling app by where the request comes from and mints a fresh token per call, as that app's Canopy application, naming the app as the application's key so Canopy can tell apart several applications of one type on a machine (Canopy card X7).
- A pod gets tokens only when its BSL declares them with `pod.canopy_oidc()`; a shell session follows its job's declaration. The endpoint is in every pod regardless, and refuses token requests from a pod that has not declared them.
- `pod.canopy_oidc([...])` can list audiences, limiting that pod to them. Left out, the pod may ask for any audience Canopy grants its application. Canopy's grants apply either way.

## Implementation options

- **Reuse bestool's crates.** `bestool-canopy`'s transport replaces Seedling's relay transport under the same typed client, so the existing reporting and certificate code changes transport and little else. Enrolment and the export format come from the same crate. Its transport takes the device key and API address as values, so the registration can live in Seedling's database rather than bestool's file, and the crate's passphrase functions work on the registration itself. Backups run through bestool's Canopy backup run driver, which bestool card C5 lifted into a library crate so both agents share it and bestool card X6 taught to carry a source's instance, and kopia through `bestool-kopia`, re-signing proxy included.
- **Token endpoint address.** The node-wide mount endpoint (`<host prefix>:fffe::1`, `localmount`) already shows the pattern: an address no interface holds, intercepted by nftables prerouting and gated on the caller's pod prefix and bridge interface. A sibling address in the `fffe` subnet (`fffe::2`, `localmeta`), translated to a runtime listener, gives the same per-pod source identity: pod to pod instance to app. Y7 also opens a second shape: a listener on each permitted pod's gateway address, bound to that pod's bridge.
- **WAL archiving.** The barman layout, compression and the never-overwrite check come from `bestool-kopia`'s `barman` feature (bestool card S4). How a managed cluster's archive and restore commands reach Seedling is card R9's to settle.
- **Metrics store.** A database file of its own beside Seedling's, so sampling writes never contend with the runtime's and the main database stays small. Container figures come from each pod's resource-control group; volume use from btrfs quota groups where the store has quotas on, otherwise from a periodic walk at a slower interval. Ingress figures come from Seedling's own proxy. The console's charts render from the query method, so the CLI and console read the same figures.
- **Enrolment card first.** Seedling's own identity and connection, with reporting and certificates moved onto it. After that the strands (backups, DNS names, identity tokens) are independent and can run in parallel.
- **State backups first within the backup strand.** Seedling's own configuration and audit log backups build the shared path: registering types, taking `backup_now`, fetching the target and credentials, running kopia and reporting the outcome. App backups then add BSL declarations, volume bindings and lifecycle waits on top of a path already proven against Canopy.

## Trade-offs

- **Own identity rather than the relay.** A greenfield host has no bestool to borrow an identity from. Reusing bestool's library crates keeps one implementation of enrolment, auth paths and the wire format across the fleet, rather than a second one in Seedling.
- **Registration in Seedling's database rather than bestool's file.** One store and one key for everything secret Seedling holds, rather than a second file with its own encryption keyed from the machine ID. That binding is weak by bestool's own account, and the secret key beside the database already protects the rest of the host's secrets.
- **Type declared in BSL.** Definitions are moving to the app repos, so the app's own repo states what it is to Canopy. Using the app name would tie Seedling naming to Canopy's type slugs. Operator configuration would repeat the same fact on every host.
- **Seedling runs kopia.** Seedling owns the app data and how to make it consistent, and the operation-scoped volume bindings give a backup run a path without inventing a name. An in-process uploader would diverge from the repository format the rest of the fleet uses.
- **BSL-declared backups.** An app knows which volumes belong together and what has to happen for them to be consistent. Implicit per-app or per-volume backups would either over-collect or leave consistency to chance.
- **Operator-set addresses.** Seedling cannot reliably learn a public address behind NAT. Per-site-ingress addresses would add configuration that no deployment has asked for yet.
- **Per-pod declaration with an optional audience list.** Canopy grants relying parties to an application as a whole, so without a declaration every pod of an app, a sidecar or one-off job included, could mint tokens for every granted audience. Declaring tokens per pod, and optionally narrowing a pod's audiences, lets the app's author keep that to the pods that need it, beneath Canopy's grants rather than instead of them. Leaving the list optional keeps the common case to one call with nothing to keep in step with Canopy.
- **State backups before app backups.** They need no app, no BSL and no volume handling, so a bare enrolled host exercises the whole Canopy contract, and a fault in it shows as one rather than tangled with volume bindings. The cost is that the kopia path is first shaped by files Seedling owns rather than app volumes, so the app card may reshape how a run is handed its source.
- **Backups are not hooked into the app's lifecycle.** The wait for a lifecycle operation was there to hold the freeze off until an upgrade's migrations finished. With quiescing gone to a card of its own, a run only takes read-only snapshots of volumes the app keeps using, so there is nothing for the two to interfere over, and a wait would just be a way for a stuck operation to stop an app's backups.
- **Operator-run restores.** This matches how bestool restores work today. Restores queued from Canopy would need a new delivery path, and nothing has asked for that yet.
- **No direct-upload fallback.** bestool's `archive_command` uploads a segment itself when the daemon is down. A cluster's container holds no Canopy credentials, so on Seedling Postgres keeps its WAL until Seedling is back, which its archiver already does.
- **Token endpoint on the app network.** A file mounted into the container needs Seedling to know the audiences in advance and to keep it refreshed. A token minted by a BSL call goes stale once it expires. The endpoint is reachable from every pod, and the BSL declaration, not reachability, decides which pods get tokens.

- **Seedling's own metrics rather than Munin.** Seedling already knows which apps, containers, volumes and clusters exist, so per-app graphs come with no configuration and leave nothing behind when an app goes. Munin's Postgres plugins cannot reach clusters inside containers, its graphs have no labels, and serving them keeps a web server on the host that Seedling otherwise replaces. A local store is also what a later push to Canopy sends from.
## Explicitly rejected

- **Keeping the relay as a fallback.** It only serves a host that also runs bestool's daemon, which conflicts with Seedling.
- **Finding apps the way the daemon does.** The daemon discovers Tamanu installs on the host; Seedling apps declare their Canopy type in BSL, so there is nothing to discover.
- **Held captures.** Seedling's volume snapshots already cover keeping a copy of data aside.
- **A kopia passthrough command.**
- **A Postgres part on the backup declaration**, naming an app-run cluster's data directory for Seedling to archive and restore. Card R9's managed clusters replace it; R9's trade-offs give the reasons.
- **Generic closures returning a backup's tags and archive state.** Every Postgres app would reimplement the same Canopy contract in its own script, with nothing checking it.
- **Backing up Seedling's whole state to restore a host from.** Most of the state describes a running host: restored onto a blank one, every restart path would reconcile against records of containers, units and networks that do not exist. Restoring configuration and reconciling from it is how Seedling brings a host up anyway.
- **Per-source backup ownership in Canopy.** Seedling's host report is the `alertd` source and bestool's daemon never runs beside it, so a host has no second source to route backups between.
- **Integrating Munin**, including serving `/metrics` in Munin format for the node agent to scrape during the changeover.
## Follow-on work

Each has an entry in the card's breakdown.

- Tamanu-specific health (the daemon's sync, FHIR, reporting and Postgres tuning checks) for Tamanu running on Seedling, settled on a Tamanu integration card.
- bestool's CLI acting on a Seedling host through Seedling's operator interface, or Seedling exposing some of the daemon's API to it.
- Sending metrics to Canopy, from the store Seedling keeps, once Canopy accepts them.
- Quiescing an app around its backup snapshots, for a workload whose data is not crash-consistent frozen as it runs. Nothing needs it now that Postgres runs in managed clusters, so the declaration leaves room for it and the card waits for a workload that does.
- Installing and upgrading apps from Canopy: Canopy names a definition artefact or catalogue entry, Seedling fetches it by OCI reference as it does any definition, and reports each app's definition reference and digest so Canopy can offer the next release. How the request reaches Seedling, where a fresh install's parameters come from, and the catalogue's shape are that card's to settle.

## Open questions

- [x] How does Seedling reach Canopy for these calls? With its own enrolment and connection, reusing bestool's crates. (Earlier answer, the relay, superseded by the greenfield direction.)
- [x] How does a Seedling app map to a Canopy application? Type declared in BSL, keyed by app name.
- [x] Which component performs a backup of a Seedling app's data, and with what? Seedling, with kopia.
- [x] How is the Canopy certificate path chosen for a hostname? By its place in the one strategy chain app and site ingresses share, unless a policy or TLS mode pins the hostname to a strategy. (Earlier answer, automatic as TCAN specified for app ingresses alone, widened on X8.)
- [x] Which addresses does Seedling register for a hostname, and when? Operator-set per host, when the operator enables it and Canopy allows it.
- [x] How does a workload ask Seedling for an identity token? An endpoint on the app network.
- [x] Which audiences may an app request tokens for? Anything Canopy grants, narrowed per pod where its `pod.canopy_oidc()` declaration lists audiences. Only pods that declare it get tokens. (Earlier answer, Canopy's grants alone, refined on W8.)
- [x] Does the token endpoint get a hostname injected into containers, like `localmount`? Yes: `localmeta`.
- [x] How does an app declare its checks in BSL? It doesn't; app health comes from its status.
- [x] What happens to the relay and offers? Removed.
- [x] Which of bestool's other functions Seedling takes on? Host facts, host-level checks, and registration export and import.
- [x] How the conflict with bestool's daemon is enforced? In Seedling's deb and its systemd units, on the packaging card; Seedling itself does not look for the daemon.
- [x] What Canopy needs for backups now that Seedling is the only source on the host? Nothing: Seedling's host report is the `alertd` source, which Canopy sends `backup_now`, backup credentials, and M7's archive naming and `archive` credentials to. (Earlier answer, per-type source ownership on Canopy card Q5, cancelled once the host report card made Seedling the `alertd` source.)
- [x] Who backs up Seedling's own state directory, which bestool covered? Seedling, as types of its own: configuration, and logs (the audit log with Seedling's and its apps' journal logs), beside the database shell audit. Runtime state is not backed up.
- [x] Where Seedling keeps its registration? In its database, the device key under the secret key, as for its other secrets. It is not backed up.
- [x] What fault a host relying on Canopy gets when it is not enrolled or cannot reach Canopy, in place of the missing-offer fault? Not enrolled: a fault on each relying app at once. Unreachable: one host fault after 15 minutes, touching no app status and left out of `health/faults`.
- [x] Can an operator re-issue enrolment for an existing Canopy server record, so a recovered host keeps its application grants? Yes: Canopy mints a fresh ticket for any machine that is not archived, and enrolling a new box replaces the machine's device and deactivates the old keys. Applications and their grants belong to the machine, so they carry over.
- [x] Does bestool L4's WAL archiving change Seedling's backups? It adds to them: Seedling archives WAL for the Postgres clusters it manages (card R9), and restores them to a point in time. Snapshot base backups stay as they are. (Earlier answer, clusters an app runs and marks on a backup declaration, superseded by R9.)
- [x] Munin or Seedling's own metrics? Seedling's own, graphed in its console, which Canopy links to.
