# Back up journal logs through Canopy

Scenarios that show journal logs are staged, carried in `seedling-logs` snapshots, bounded on the host, and visible to an operator.

## Snapshot layout

- [x] A `seedling-logs` snapshot holds `FORMAT` (`seedling-logs 1`), the audit log and its rotations under `audit/`, and nothing else of the audit log's directory (verifies spec: BKP#log-contents, BKP#audit-log-files)
- [x] Staged journal entries appear under `journal/apps/<app>/<date>.export` and `journal/infra/<component>/<date>.export`, split by UTC day (verifies spec: BKP#journal-log-files)
- [x] Export files keep every field, writing values with newlines or binary length-prefixed, and read back entry by entry (verifies spec: LINUX#logs)

## Staging

- [x] A restart resumes after the last committed entry; bytes, files and segments written but not committed are dropped (verifies spec: BKP#journal-log-files)
- [x] The first start follows from the oldest entry the journal holds (verifies spec: BKP#journal-log-files)
- [x] A journal that no longer holds the resume point resumes from its oldest entry and files `logs_culled` naming the gap (verifies spec: BKP#journal-log-files, FLT#reporting-faults)
- [x] A staging failure holds `log_staging_failed` and the status error until an attempt succeeds, retrying from the committed cursor (verifies spec: BKP#journal-log-files, FLT#reporting-faults)
- [x] The staging directory and its files are readable by their owner only (verifies spec: BKP#journal-log-files)
- [ ] On a real host, entries from an app's containers, its breadcrumbs, the proxy, the resolver, the daemon and the web interface all reach staging, and a breadcrumb lands under its app, not `infra/daemon` (verifies spec: ACTU#container-logs)
- [x] An entry naming an app is the app's whatever `SEEDLING_INFRA` it carries; values naming no app or component are not staged (verifies spec: ACTU#container-logs)

## Runs and retention

- [x] A failed run leaves its entries staged and the next snapshot carries them, joined to what came after; a successful run removes what it held (verifies spec: BKP#staging-retention)
- [x] A removal while a run is in progress leaves what the run snapshots whole (verifies spec: BKP#staging-retention)
- [x] Entries past 3 days are removed while not enrolled, and past 30 days while enrolled or while the registration cannot be read, trimming the boundary day entry by entry; no fault is filed (verifies spec: BKP#staging-retention)
- [x] Under 10% free, the oldest days go first down to the 7-day floor, and `logs_culled` states what was lost (verifies spec: BKP#staging-retention)
- [x] Removal for pressure stops once the filesystem is relieved (verifies spec: BKP#staging-retention)

## Operator surfaces

- [x] `/backups/status` carries `staging` for `seedling-logs`, with the oldest unsent entry, the bytes staged and the error, and `null` for `seedling-config` (verifies spec: BKPM#status)
- [x] The console marks `seedling-logs` "1 day out of date" or "N days out of date" once the oldest unsent entry is a day old, and shows nothing under a day (verifies spec: UI#backups)
- [x] `/logs/stream` takes `daemon` and `web` as infrastructure components and refuses others (verifies spec: LOG#log-stream-request)
- [x] An infrastructure stream leaves out app-owned entries without shortening its tail (verifies spec: LOG#entry-selection)
- [x] The console's infrastructure log view streams the daemon's logs under its label (verifies spec: LOG#log-stream-request)
- [ ] `seedling-ctl infra logs daemon` and `seedling-ctl infra logs web` stream the packaged units' logs on a Debian host (verifies spec: DEB#contents, LOG#log-stream-request)
