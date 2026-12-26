---
id: BKPM
---

# Backup management

Applies to the [Operator Interface](../overview.md#operator-interface) methods by which an operator observes the host's [backups](../runtime/backups.md) and starts one.

## Status

`/backups/status` takes no parameters and returns `{ "types": [...], "apps": [...] }`.
`types` holds one entry per [own backup type](../runtime/backups.md#own-backup-type), ordered by type.
`apps` holds one entry per [app backup](../runtime/backups.md#app-backups), ordered by app and then by type, with the members `app`, the app's name, `type`, `running`, `last_run`, `last_success` and `retry_after`, each as for an own backup type.

| member | type | meaning |
| --- | --- | --- |
| `type` | string | the backup type |
| `running` | object or null | the run in progress, `null` when none is |
| `last_run` | object or null | the latest run to have ended, `null` when none has |
| `last_success` | string or null | when the latest successful run ended, `null` when none has |
| `retry_after` | string or null | when the [back-off](../runtime/backups.md#starting-a-run) in force for the type ends, `null` when none is |
| `change_pending` | boolean or null | for `seedling-config`, whether a [configuration change](../runtime/backups.md#configuration-changes) is waiting for a run; `null` for any other type, and while the registration cannot be read and nothing has been written since the latest successful run |
| `staging` | object or null | for `seedling-logs`, the state of the [journal log staging](../runtime/backups.md#journal-log-files); `null` for any other type |

`running` carries `run_id`, `started_at`, `trigger`, `waiting`, `waiting_for`, and `progress`.
`waiting` is a boolean, whether the run is [waiting its turn](../runtime/backups.md#starting-a-run).
`waiting_for` is the backup source whose run is being carried out meanwhile, as an object carrying its `type` and its `instance`, a string or `null`; it is `null` for a run that is not waiting, and while no run is being carried out.
`started_at` is when the run's turn came, or while it is waiting, when it began to wait.
`trigger` is `canopy`, `change` or `operator`, naming what started the run.
`progress` carries `bytes_uploaded` and `bytes_estimated`, each `null` until the run has measured it.

`last_run` carries `run_id`, `started_at`, when the run's turn came, `ended_at`, `trigger`, and `outcome`, `success`, `failure` or `skipped`.
A successful run also carries `snapshot_id`, and `snapshot_taken_at`, the [snapshot moment](../runtime/backups.md#borrowed-terms), where it has one.
A failed run also carries `error`, a string describing the failure, and a [skipped run](../runtime/backups.md#skipped-runs) carries `error`, Canopy's reason for withholding the target.

`staging` carries `oldest_entry`, the timestamp of the oldest staged entry no successful run's snapshot holds, or `null` when there is none; `bytes`, the bytes the staging directory holds; and `error`, the latest staging failure while [`log_staging_failed`](../runtime/faults.md#reporting-faults) is active, otherwise `null`.

Timestamps are [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) strings.

## Running a backup

`/backups/run` [starts a run](../runtime/backups.md#starting-a-run) of an own backup type, or of an app backup.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `type` | string | yes | the backup type to run |
| `app` | string | no | the app whose backup of `type` to run; absent for an own backup type |

The result is `{ "run_id": <string> }`, the identifier of the run started.
The server MUST answer once the run has started, without waiting for it to end.
On success, the server MUST emit a `BackupStarted` [event](events.md#server-events).

Without `app`, the server MUST refuse a `type` that is not an own backup type with `requirements_invalid`.
With `app`, the server MUST refuse the request with `not_found` where the app is not registered.
With `app`, the server MUST refuse the request with `requirements_invalid` where `type` names none of the app's app backups.
It MUST refuse the request with `not_enrolled` while the host is not [enrolled](../runtime/canopy.md#enrolled).
It MUST refuse the request with `operation_in_progress` while a run of the same backup source is in progress, naming that run.

> [!NOTE]
> Canopy refuses credentials for a type that is neither enabled for the machine nor queued in Canopy, so such a run starts and then fails, and its failure says so.

## Run events

The server MUST emit a `BackupStarted` event when any run starts, and a `BackupEnded` event when it ends, whatever started it.
`BackupEnded` carries the outcome the run recorded, or `cancelled` for a run a [deregistration](../runtime/backups.md#outcome) cancelled, which records none.
