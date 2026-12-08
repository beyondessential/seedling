# Back up journal logs through Canopy

The runtime follows the system journal for every entry carrying `SEEDLING_APP` or `SEEDLING_INFRA`, stages each into per-source, per-day files in the journal export format, and ships what is staged in `seedling-logs` snapshots beside the audit log, removing it once a run succeeds. Staging is bounded by age, by enrolment standing and by disk pressure. The daemon and web interface tag their own entries so they are staged and streamable as infrastructure logs.

## Notes

- The daemon and web interface gain `SEEDLING_INFRA` (`daemon`, `web`) on their journal entries through the packaged units' journal extra fields, which also covers what they print to standard output. The same change widens `/logs/stream`'s `infra` to `daemon` and `web`, so `seedling-ctl` and the web console's log viewer accept them too, and the docs in `docs/` follow.
- The existing `seedling-logs` run's source moves under `audit/` in a staged tree beside `FORMAT` and `journal/`; the audit log tests citing `BKP#log-contents` move to `BKP#audit-log-files`.
- Journal staging is a long-lived follower, separate from backup runs, with its position recorded durably in step with the staged files so a crash between the two neither duplicates nor drops an entry.
- `seedling-ctl backups status` prints the `seedling-logs` staging state (oldest unsent entry, size, staging error); `docs/deploying.md`'s backups section covers the journal logs, the staging limits and the Canopy retention caveat (keep every snapshot within the window).
- **Selecting entries.** Journal matches take `FIELD=value` only, with no "field present" or negation, so the reader walks the system journal and keeps entries carrying either field in process. The first start reads the whole journal once; after that it follows. The same in-process check drops app-owned entries (breadcrumbs carry the daemon's `SEEDLING_INFRA` from its unit) from `infra` log streams.
- **Segments.** The stager appends to an open segment (`journal-staging/open/{infra/<c>,apps/<app>}/<date>.export` in the data directory, outside `backup-staging` so the config sweep never touches it). A `seedling-logs` run asks the stager to seal: under its lock it closes the open segment at an entry boundary, renames it to `sealed/<n>/` and opens a fresh one. The run concatenates every sealed segment, oldest first, into its stage directory's `journal/`, so what it uploads is fixed at that moment and later removals cannot change it. A success deletes the sealed segments up to `n`; a failure or cancellation leaves them for the next run.
- **Crash recovery.** A state file in the staging directory (`state.json`, written durably by rename) holds the cursor of the last staged entry, the open segment, and every segment's files with their committed lengths, written after the appended bytes and their directories are synced. Only the stager writes it, so it lives beside the files it describes rather than in the database. On start the stager truncates open files to their recorded lengths, deletes files and sealed directories the table does not name, and resumes after the cursor. A test severs in-memory state between the append and the commit and checks there is neither a duplicate nor a gap.
- **Trimming.** Age and pressure removals take whole day files where the whole day is past the cutoff, and trim the one boundary file per source entry by entry with the export reader, so nothing past the limit is kept and nothing inside it is lost.

## Existing seedling-logs run

- [x] `crates/core/src/runtime/backups/logs.rs`: stage the audit log into `<dest>/audit/` and write `<dest>/FORMAT` as `seedling-logs 1`; move the audit citations to `BKP#audit-log-files`, keeping `BKP#log-contents` on the layout
- [x] `crates/core/src/runtime/backups/logs/tests.rs`: expect the audit files under `audit/` and the `FORMAT` file
- [x] `crates/core/src/runtime/backups.rs`: `OwnType::Logs` and the module docs describe the audit log and the journal logs

## Daemon and web interface journal fields

- [x] `services/seedling.service` and `services/seedling-web.service`: `LogExtraFields=SEEDLING_INFRA=daemon` and `LogExtraFields=SEEDLING_INFRA=web` (DEB#contents)
- [x] `crates/core/src/system/journal.rs`: `InfraComponent::{Daemon, Web}` with their field values; a shared `owner(fields)` giving app before infrastructure (ACTU#container-logs)
- [x] `crates/core/src/oi/logs.rs`: accept `daemon` and `web`; reject others as before
- [x] `crates/linux/src/journal.rs`: map the new components; leave entries carrying `SEEDLING_APP` out of `infra` streams (LOG#entry-selection)
- [x] `crates/ctl`: `seedling-ctl infra logs <proxy|resolver|daemon|web>`, keeping `proxy logs` and `dns logs`
- [x] `crates/web/frontend/src/routes/InfraLogs.tsx`: labels for `daemon` and `web`, and links to them wherever the proxy and resolver logs are reached
- [x] Tests: OI parse of the new components; the infra filter drops an entry carrying both fields

## Journal export reading

- [x] Export format writer and reader in core (winnow for the reader), covering text fields, binary fields with length prefixes and entry boundaries, with round-trip tests including values holding newlines
- [x] `crates/core/src/system/journal.rs`: a `JournalSource` method that follows Seedling's entries after an optional cursor and yields each with its cursor, recorded time, owner and export bytes, or a gap naming the times either side when the cursor is no longer held; `system/stub.rs` implements it from a scripted list
- [x] `crates/linux/src/journal.rs`: the follower thread: seek to the cursor or report the gap and start from the head, keep entries carrying either field, serialise every field with `__CURSOR`, `__REALTIME_TIMESTAMP`, `__MONOTONIC_TIMESTAMP` and `_BOOT_ID`, then wait for new entries (LINUX#logs)

## Staging

- [x] `crates/core/src/runtime/backups/journal.rs`: the stager task: owner-only directories, appends by owner and UTC day of the recorded time, sync then commit, recovery on start (BKP#journal-log-files)
- [x] Staging failures: log, hold `log_staging_failed` through `file_once`, clear on the next successful attempt, retry through a `RetryGate` from one second to one minute; constant in `runtime/faults.rs` (FLT#reporting-faults)
- [x] Gaps: log and file `logs_culled` with the times either side
- [x] Retention pass every minute: 3 days while `Standing::NotEnrolled`, 30 days while enrolled or unreadable, from the `CanopyLink` standing (BKP#staging-retention)
- [x] Platform free-space probe for the staging directory's filesystem (statvfs in `crates/linux`, scripted in the stub); under 10% free, remove oldest first down to the 7-day floor, rechecking after each removal; log unsent removals and file `logs_culled` with the range for pressure removals
- [x] `crates/core/src/runtime/backups/staging.rs`: the `OwnType::Logs` arm seals, writes `FORMAT`, `audit/` and `journal/`, and takes the seal moment as the snapshot moment
- [x] `crates/core/src/runtime/backups/run.rs`: on a recorded success of `seedling-logs`, release the sealed segments that run held
- [x] `crates/daemon/src/main.rs`: start the stager whether or not the host is enrolled, and hand `Backups` its handle
- [x] Tests: resume after restart with no duplicate or gap; gap files `logs_culled`; each age limit by standing; pressure floor; seal, success release and failure keep; a removal during a run leaves its snapshot whole

## Status and surfaces

- [x] `crates/protocol/src/backups.rs`: `TypeStatus.staging` with `oldest_entry`, `bytes` and `error`, `null` for `seedling-config`; `Backups::status` fills it from the stager (BKPM#status)
- [x] `crates/ctl/src/backups.rs`: the staging state is printed with the rest of the status it prints whole
- [x] `crates/web/frontend/src/lib/types.ts` and `routes/Backups.tsx`: the "1 day out of date" / "N days out of date" badge, nothing under a day (UI#backups); `Backups.test.tsx` covers none, singular, plural and `null`
- [x] Docs: `docs/deploying.md` backups section, `docs/runtime-overview.md`'s `seedling-logs` line, and `docs/skill/debugging-runtime.md`'s infrastructure logs commands
