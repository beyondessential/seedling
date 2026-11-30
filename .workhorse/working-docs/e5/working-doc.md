---
status: draft
---

# Integrate Canopy

Broad strokes of how Seedling adopts Canopy for its identity, status reporting, TLS certificates, backups, DNS records and workload identity tokens, before splitting into focused implementation cards.

## Starting point

What each side has today, as read from Seedling main, Canopy main and bestool main.

- **Seedling reaches Canopy through the relay.** A connected client (bestool) offers to carry requests under its own identity ([RLY](../../specs/interface/canopy-relay.md)). Seedling core already depends on `bestool-canopy` for the typed client and wire types, with a transport of its own that sends each request over the relay.
- **Landed from this card's breakdown, all over the relay:** apps declare a Canopy application type and are reported as applications keyed by app name, with health graded from the app's status and a fault when no offer has been live for a while ([CNR](../../specs/runtime/canopy-reporting.md), H5); Canopy certificates with a Canopy-only policy ([TCAN](../../specs/runtime/tls/canopy.md), J5); the backup-app framework is gone (G5).
- **bestool's Canopy library crates.** `bestool-canopy` holds enrolment (an operator-issued ticket and passphrase, claiming a pre-created server record), a machine-bound encrypted registration store with export and import, a transport that picks Canopy's tailscale or mTLS auth path and renews the device certificate, and helpers for entitlements, certificates and backup targets. `bestool-kopia` drives the kopia CLI, including a loopback re-signing proxy that refreshes short-lived credentials. `bestool-alertd` is the health daemon: it reports as the `alertd` source, with host checks (disk, btrfs, certificates, trust roots) alongside Tamanu-specific ones.
- **Canopy identities belong to the box.** One identity per machine. Which application a request concerns comes from the request body (name, `application_type`), never the credential.
- **Certificates (Canopy CRT).** `POST /certificates/request` with a CSR for exactly one name. The device holds the key; Canopy renews and the device collects.
- **DNS names (Canopy ADR).** `POST /names/register` with a name and addresses; an empty list withdraws. Authorised per application by `may_manage_dns`. Canopy does not verify the addresses.
- **Backups (Canopy BAK).** Per machine and type, with no record of which source registered a type. The device declares capabilities, fetches the target and short-lived STS credentials, and reports progress and outcome. Canopy owns schedules, retention and maintenance. `backup_now` on the status response is hard-coded to the `alertd` source.
- **Identity tokens (Canopy A5).** `POST /identity-tokens` with an audience and optional `application_type`, returning a short-lived JWT. Grants per relying party, per machine or per application.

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

- Canopy certificates stay as [TCAN](../../specs/runtime/tls/canopy.md) specifies, requested over Seedling's own connection.

### Backups

- Seedling performs backups of its apps' data itself, with kopia, against the target and credentials Canopy hands out.
- An app declares its backups in BSL: each names a Canopy backup type, the volumes it covers, and optionally closures that quiesce and resume the app around the snapshot.
- Seedling registers those types to Canopy as its own capabilities, and Canopy sends their `backup_now`, and their credentials, to Seedling.
- A `backup_now` that arrives while the app is in a lifecycle operation waits for the operation to finish, then runs. If it is still waiting at a deadline, Seedling reports the run to Canopy as failed.
- Restores are operator-run on the host (ctl, OI, web) for a backup type and snapshot, within the restore window an operator opens in Canopy. Seedling stops the app, swaps the data in, and keeps the previous data aside.

### Seedling's own backups

- Seedling backs up two types of its own, which no app declares:
  - **Configuration:** what the operator asked for and would find annoying to recreate. App definitions with their provenance, parameter values including secrets, each app's [seed](../../specs/runtime/secrets.md#app-seeds), operator settings, and certificates an operator supplied. Backed up whenever it changes.
  - **Investigation material:** logs and the audit log. Backed up frequently.
- Runtime state is not backed up: instance and container identities, network state, operations and their journal, observations, and certificates the runtime obtained itself. A rebuilt host derives it again from configuration.
- Secret values and app seeds travel in the configuration backup decrypted, protected by the repository's own encryption. The host's secret key never leaves the host; a restoring host encrypts the values under its own key.
- The Canopy registration is not backed up.

### Recovering a host

- An operator recovers a lost host by installing a blank OS and Seedling, enrolling it in Canopy as the same server, restoring a configuration snapshot, then restoring each app's workload backups, then starting the apps.
- Restoring configuration registers its apps without installing or starting them, so no app runs on empty volumes before its data arrives.
- Restoring configuration registers each app with its backed-up seed rather than a fresh one, so values derived from the seed, such as generated database passwords, match what the restored volumes hold. With the secret key sealed to the TPM, this is the only way back from a hardware failure: moving the disk to new hardware no longer works.
- The operator picks the configuration snapshot from the time of the workload snapshots being restored, so each app's definition and parameters match its data.

### DNS names

- The operator sets the host's public address or addresses once. Registration is off until the operator turns it on.
- With registration on, every ingress hostname that Canopy allows the app to publish (`may_manage_dns`) is registered with those addresses.
- A "detect public IP" helper suggests an address for the operator to confirm. It never sets one on its own.

### Identity tokens

- Seedling serves a token endpoint at a fixed IPv6 address that is the same in every app container, in the manner of a cloud metadata service, with a fixed hostname for it injected into every container. It identifies the calling app by where the request comes from and mints a fresh token per call, as that app's Canopy application.
- Seedling passes any audience through. Canopy's per-application grant is the only gate.

## Implementation options

- **Reuse bestool's crates.** `bestool-canopy`'s transport replaces Seedling's relay transport under the same typed client, so the existing reporting and certificate code changes transport and little else. Enrolment and the export format come from the same crate. Its transport takes the device key and API address as values, so the registration can live in Seedling's database rather than bestool's file, and the crate's passphrase functions work on the registration itself. Backups run kopia through `bestool-kopia`, re-signing proxy included.
- **Token endpoint address.** The node-wide mount endpoint (`<host prefix>:fffe::1`, `localmount`) already shows the pattern: an address no interface holds, intercepted by nftables prerouting and gated on the caller's pod prefix and bridge interface. A sibling address in the `fffe` subnet, translated to a runtime listener, gives the same per-pod source identity: pod to pod instance to app. Y7 also opens a second shape: a listener on each permitted pod's gateway address, bound to that pod's bridge.
- **Enrolment card first.** Seedling's own identity and connection, with reporting and certificates moved onto it. After that the strands (backups, DNS names, identity tokens) are independent and can run in parallel.

## Trade-offs

- **Own identity rather than the relay.** A greenfield host has no bestool to borrow an identity from. Reusing bestool's library crates keeps one implementation of enrolment, auth paths and the wire format across the fleet, rather than a second one in Seedling.
- **Registration in Seedling's database rather than bestool's file.** One store and one key for everything secret Seedling holds, rather than a second file with its own encryption keyed from the machine ID. That binding is weak by bestool's own account, and the secret key beside the database already protects the rest of the host's secrets.
- **Type declared in BSL.** Definitions are moving to the app repos, so the app's own repo states what it is to Canopy. Using the app name would tie Seedling naming to Canopy's type slugs. Operator configuration would repeat the same fact on every host.
- **Seedling runs kopia.** Seedling owns the app data and how to make it consistent, and the operation-scoped volume bindings give a backup run a path without inventing a name. An in-process uploader would diverge from the repository format the rest of the fleet uses.
- **BSL-declared backups.** An app knows which volumes belong together and what has to happen for them to be consistent. Implicit per-app or per-volume backups would either over-collect or leave consistency to chance.
- **Operator-set addresses.** Seedling cannot reliably learn a public address behind NAT. Per-site-ingress addresses would add configuration that no deployment has asked for yet.
- **Audiences gated by Canopy only.** Grants are already per application and per relying party in Canopy, and a second list in the definition would have to be kept in step with them.
- **Backups wait for a lifecycle operation.** An upgrade is the moment a fresh backup matters most, and skipping would push it to the next schedule tick. Running alongside would snapshot data mid-migration.
- **Operator-run restores.** This matches how bestool restores work today. Restores queued from Canopy would need a new delivery path, and nothing has asked for that yet.
- **Token endpoint on the app network.** A file mounted into the container needs Seedling to know the audiences in advance and to keep it refreshed. A token minted by a BSL call goes stale once it expires.

## Explicitly rejected

- **Keeping the relay as a fallback.** It only serves a host that also runs bestool's daemon, which conflicts with Seedling.
- **Finding apps the way the daemon does.** The daemon discovers Tamanu installs on the host; Seedling apps declare their Canopy type in BSL, so there is nothing to discover.
- **Held captures.** Seedling's volume snapshots already cover keeping a copy of data aside.
- **A kopia passthrough command.**
- **Backing up Seedling's whole state to restore a host from.** Most of the state describes a running host: restored onto a blank one, every restart path would reconcile against records of containers, units and networks that do not exist. Restoring configuration and reconciling from it is how Seedling brings a host up anyway.

## Follow-on work

Each has an entry in the card's breakdown.

- Tamanu-specific health (the daemon's sync, FHIR, reporting and Postgres tuning checks) for Tamanu running on Seedling, settled on a Tamanu integration card.
- bestool's CLI acting on a Seedling host through Seedling's operator interface, or Seedling exposing some of the daemon's API to it.

## Open questions

- [x] How does Seedling reach Canopy for these calls? With its own enrolment and connection, reusing bestool's crates. (Earlier answer, the relay, superseded by the greenfield direction.)
- [x] How does a Seedling app map to a Canopy application? Type declared in BSL, keyed by app name.
- [x] Which component performs a backup of a Seedling app's data, and with what? Seedling, with kopia.
- [x] How is the Canopy certificate path chosen for a hostname? Automatic, as TCAN specifies.
- [x] Which addresses does Seedling register for a hostname, and when? Operator-set per host, when the operator enables it and Canopy allows it.
- [x] How does a workload ask Seedling for an identity token? An endpoint on the app network.
- [x] Which audiences may an app request tokens for? Anything Canopy grants.
- [x] Does the token endpoint get a hostname injected into containers, like `localmount`? Yes.
- [x] How does an app declare its checks in BSL? It doesn't; app health comes from its status.
- [x] What happens to the relay and offers? Removed.
- [x] Which of bestool's other functions Seedling takes on? Host facts, host-level checks, and registration export and import.
- [x] How the conflict with bestool's daemon is enforced? In Seedling's deb and its systemd units, on the packaging card; Seedling itself does not look for the daemon.
- [x] What Canopy needs for backups now that Seedling is the only source on the host? Canopy Q5 as it stands: per-type owning source, with operator reassignment for converting an existing bestool host.
- [x] Who backs up Seedling's own state directory, which bestool covered? Seedling, as two types of its own: configuration, and investigation material. Runtime state is not backed up.
- [x] Where Seedling keeps its registration? In its database, the device key under the secret key, as for its other secrets. It is not backed up.
- [x] What fault a host relying on Canopy gets when it is not enrolled or cannot reach Canopy, in place of the missing-offer fault? Not enrolled: a fault on each relying app at once. Unreachable: one host fault after 15 minutes, touching no app status and left out of `health/faults`.
- [x] Can an operator re-issue enrolment for an existing Canopy server record, so a recovered host keeps its application grants? Yes: Canopy mints a fresh ticket for any machine that is not archived, and enrolling a new box replaces the machine's device and deactivates the old keys. Applications and their grants belong to the machine, so they carry over.
