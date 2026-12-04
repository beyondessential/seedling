# Back up Seedling's own state: test cases

Most cases run against a fake Canopy that records requests and can be told to refuse them, with the kopia run itself faked. The section at the end needs an enrolled host, a real Canopy group with a ready backup configuration, and its bucket.

## Registration

- [x] After an enrolment, and after an import, the runtime posts `seedling-config` and `seedling-logs` to `/backup-capabilities` (verifies spec: BKP)
- [x] Restarting an enrolled host registers both types again; restarting a host that is not enrolled sends nothing (verifies spec: BKP)
- [x] A registration Canopy refuses, or that cannot reach Canopy, is retried until one is accepted (verifies spec: BKP)

## Starting runs

- [x] A host report response listing `seedling-logs` in `backup_now` starts one run of it; a type in the list that is not one of the two is ignored (verifies spec: BKP, CNR)
- [x] With a run of `seedling-logs` in progress, the next report listing it again starts no second run, and a run of `seedling-config` can run alongside it (verifies spec: BKP)
- [x] After one failed run, `backup_now` for the same type starts nothing for a minute, then starts a run; after a second consecutive failure it waits two minutes, and the wait stops growing at an hour (verifies spec: BKP)
- [x] A back-off survives a restart, and a successful run resets it to nothing (verifies spec: BKP)
- [x] A back-off on one type does not hold back the other (verifies spec: BKP)
- [x] An operator's run starts at once while a back-off is in force for the type (verifies spec: BKP, BKPM)

## Configuration changes

- [x] Setting a parameter, with no further change, starts a `seedling-config` run once 5 minutes have passed, and not before (verifies spec: BKP)
- [x] Several changes a minute apart start one run, 5 minutes after the last of them (verifies spec: BKP)
- [x] A change made while a `seedling-config` run is uploading starts exactly one more run once that run ends and the change has settled (verifies spec: BKP)
- [x] A change recorded before the daemon stops starts a run after it comes back, without any further change (verifies spec: BKP)
- [ ] A change made while Canopy is unreachable stays pending, shown as `change_pending`, and runs once Canopy answers again (verifies spec: BKP, BKPM)
- [x] A freshly enrolled host with no configuration changes starts a `seedling-config` run once the settle period has passed, and so does a host that imports a registration (verifies spec: BKP)
- [x] A change to runtime state only, such as an instance restarting or a fault being filed, starts no run (verifies spec: BKP)

## Configuration snapshot

- [x] A snapshot has `FORMAT` holding `seedling-config 1`, and one `apps/<app>/` folder per registered app whose `definition/` matches the registered bundle file for file (verifies spec: BKP)
- [x] `apps/<app>/seed` is the app's 32-byte seed as raw bytes, and matches the seed the runtime derives values from (verifies spec: BKP, SEC)
- [x] A secret parameter's value appears in plain form in the snapshot, and nothing in the snapshot is encrypted under the host's secret key, nor is the key itself there (verifies spec: BKP, SEC)
- [x] An app's provenance, priority, deployment scale, stopped resources, action schedules and pinned images are each in the snapshot (verifies spec: BKP)
- [x] Templates, site volumes, site services and site ingresses with their attachments, external mappings, TLS policies, DNS providers with their credentials, ACME settings, the registry allowlist, authorised and revoked keys, the crash-loop settings and the Canopy DNS settings are each in the snapshot under `host/` (verifies spec: BKP)
- [x] An operator-supplied certificate and its key, and a pending CSR's key, are in the snapshot as PEM (verifies spec: BKP)
- [x] The snapshot holds no Canopy registration, generation history, gate hold, ACME account, runtime-managed certificate, instance, operation, observation or fault (verifies spec: BKP)
- [ ] With a parameter set while the snapshot is being read, the snapshot holds either the value before or the value after for every part, never a mix, and its snapshot moment is the moment of the read (verifies spec: BKP)
- [x] With one app's secret value made undecryptable, the run fails naming that app's parameter, nothing is uploaded, and `backup_failed` names it (verifies spec: BKP, FLT)
- [x] With an app's seed unreadable, the run fails naming the seed rather than leaving the file out (verifies spec: BKP)
- [x] Staged snapshot content is readable by its owner only while a run is going, is gone once the run ends, whether it succeeded or failed, and left-over staging from a killed daemon is removed when it starts again (verifies spec: BKP)

## Log snapshot

- [x] A `seedling-logs` snapshot holds the live audit log and the files a rotation made of it (`audit.log.1.gz`, `audit.log-20261203`), and not other files beside them such as `unrelated.log` or `audit.logger` (verifies spec: BKP, AUD)
- [x] With the live audit log absent between a rotation and the next entry, the run stages the rotated files and succeeds; with its directory missing, the run fails naming it (verifies spec: BKP)
- [x] A rotated file that cannot be hard-linked is copied with its modification time kept (verifies spec: BKP)
- [ ] With `--audit-log` set to a path in another directory, the snapshot holds that log's files and is filed under the same source as before (verifies spec: BKP, AUD)

## Running a backup

- [ ] Each run fetches `/backup-target` afresh and sends its own new run identifier with every credentials, progress and report request (verifies spec: BKP)
- [ ] The repository passphrase is not found in the database, on disk, or in the runtime's logs after a run ends (verifies spec: BKP)
- [ ] With Canopy issuing credentials that expire in a few minutes, a run longer than that fetches fresh credentials and completes (verifies spec: BKP)
- [x] With the device belonging to no live machine, the machine in no group, or its group's backup configuration not ready, a run ends skipped: no credentials are fetched, nothing is reported to Canopy, `backup_failed` is neither filed nor cleared, and the status shows `skipped` with Canopy's reason (verifies spec: BKP, BKPM)
- [x] A skipped run backs off like a failure, and a skipped `seedling-config` run leaves `change_pending` set (verifies spec: BKP, BKPM)
- [ ] A 503 `backup-rotation-in-progress` on the target or credentials is retried with growing waits and the run then completes; refused for an hour, the run fails (verifies spec: BKP)
- [ ] Every snapshot is filed as user `canopy` on host `<server_id>`, under a source path that is the same on every run of its type, and carries `canopy-type`, `canopy-run` and `canopy-device` (verifies spec: BKP)
- [ ] Progress reports arrive no more than once every 10 seconds, and a run whose progress reports are refused with 429 or fail to send still completes and reports (verifies spec: BKP)
- [ ] With kopia missing from the host, the run fails with a failure naming it, and `backup_failed` is filed (verifies spec: BKP, FLT)

## Outcome and fault

- [x] A successful run reports once, with `snapshot_id`, `snapshot_taken_at` and `bytes_uploaded`; a failed run reports once, with its error (verifies spec: BKP)
- [x] A report that cannot be sent is kept across a restart and sent once Canopy answers, under its original run identifier (verifies spec: BKP)
- [x] A report Canopy answers with a refusal such as 4xx is not kept, while one it answers with a 5xx is (verifies spec: BKP)
- [x] Past 100 reports waiting to be sent, keeping another drops the oldest and logs it; kept reports go out oldest first, a page at a time (verifies spec: BKP)
- [x] The backup metrics count each type's runs by outcome and the bytes successful runs uploaded, and read how long ago the type last succeeded and how long its latest run took; a type with no success or no ended run has no sample of that figure (verifies spec: MTR)
- [x] Unenrolling during a run cancels the run, sends no report for it, discards any unsent report, and announces the run as ended with outcome `cancelled` (verifies spec: BKP, BKPM, CNPY)
- [x] A failed run files `backup_failed` against `seedling` with the type as subject and the latest failure, and logs it; the next successful run of that type clears it, and a failure of the other type does not touch it (verifies spec: BKP, FLT)
- [x] Unenrolling clears every `backup_failed` fault (verifies spec: BKP, FLT)
- [x] The latest outcome and last success of each type survive a restart (verifies spec: BKP)

## Operator interface and CLI

- [x] `/backups/status` lists both types, ordered by type, with `running`, `last_run`, `last_success`, `retry_after` and `change_pending` as BKPM gives them; `change_pending` is `null` for `seedling-logs` (verifies spec: BKPM)
- [x] While a run is uploading, `running.progress` shows `bytes_uploaded` advancing against `bytes_estimated`, each `null` until measured (verifies spec: BKPM)
- [x] `/backups/run` returns a run identifier before the run ends, and emits `BackupStarted` (verifies spec: BKPM, EVT)
- [x] `/backups/run` with an unknown type is refused with `requirements_invalid`, while not enrolled with `not_enrolled`, and with a run of the type in progress with `operation_in_progress` naming that run (verifies spec: BKPM, WIRE)
- [x] Every run, whatever started it, emits `BackupStarted` with its trigger and `BackupEnded` with its outcome, and both are written to the audit log (verifies spec: BKPM, EVT, AUD)
- [ ] `seedling-ctl backups status` shows the status, and `seedling-ctl backups run seedling-config` starts a run and prints its identifier (verifies spec: CLI)

## Console

- [x] `/backups` is reached from the navigation and shows each type's latest run, its outcome with the snapshot identifier or error, and when a back-off ends (verifies spec: UI)
- [x] A run started from the CLI appears on the open Backups view, its progress advances, and its result shows once it ends, without a reload (verifies spec: UI)
- [x] "Back up now" needs the `write` safety mode, is offered for neither type while not enrolled, and is not offered for a type whose run is in progress (verifies spec: UI)
- [x] While not enrolled, the view says so and links to the Canopy view (verifies spec: UI)
- [x] A failed status read shows the error, not an empty list (verifies spec: UI)

## Against a real Canopy

- [ ] Enrolling a host into a group with a ready backup configuration shows both types on the machine in Canopy, enabled where the fleet defaults enable them
- [ ] With `seedling-logs` on an interval schedule in Canopy, the host runs it when due, and Canopy shows the run with its progress, snapshot moment and outcome (verifies spec: BKP, CNR)
- [ ] Changing a parameter makes a `seedling-config` run about 5 minutes later, which Canopy shows as a run of that type (verifies spec: BKP)
- [ ] Queuing a one-off `seedling-logs` backup in Canopy for a machine whose type is disabled makes the host run it, and the queued request clears (verifies spec: BKP)
- [ ] "Back up now" for a type that is disabled and not queued in Canopy fails the run, with an error saying Canopy refused the credentials (verifies spec: BKPM)
- [ ] Restoring a `seedling-config` snapshot with kopia by hand, using the group's passphrase, gives a tree a person can read: an app's parameters, seed and definition are where the layout says (verifies spec: BKP)
- [ ] On a host with a `kopia` account, both types snapshot successfully: kopia reads the root-only staging folder and `/var/log/seedling` (verifies spec: BKP)
- [ ] Canopy's repository inspection sees the host's snapshots under its machine and each type, raising neither report-gap nor snapshot-recency after successful runs
