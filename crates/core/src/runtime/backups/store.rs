//! What the runtime keeps of its backups, durably.
//!
//! - **Who writes it?** A run's start, which makes its source's row where
//!   there is none ([`claim`]), a run's end ([`record_outcome`], keeping its report
//!   with [`keep_unsent`] in the same transaction), the reporting path once
//!   Canopy has taken or refused a report ([`drop_unsent`]), a successful `seedling-config` run
//!   ([`mark_config_synced`]), the deregistration of an app
//!   ([`declared::delete_app`]), and one of the host ([`discard`]). The change
//!   counter is written only by the triggers migration 88 adds, in the
//!   transaction of whatever changed configuration.
//! - **Which restart path reads it?** The scheduler task reads the change
//!   counter and each source's back-off as it runs, so a change recorded, or a
//!   back-off set, before a restart is found again; the status method reads
//!   the rest.
//! - **What does an abort leave?** A run's end is one transaction, so its
//!   outcome, its back-off, its fault and its kept report change together or
//!   not at all, before the report is sent. The
//!   counters of a source are advanced from what is stored, never from memory.
//!   A row whose run never ended says no more than having no row does.
//! - **Which test severs memory between the write and the read?** The
//!   service's tests restart it over the same database and read the status and
//!   the back-off from what was stored.

use std::collections::BTreeSet;

use jiff::Timestamp;
use rusqlite::{OptionalExtension as _, params};
use seedling_protocol::backups::{LastRun, Outcome, Trigger};

use super::{BACKUP_FAILED, BackupSource, backoff, declared};
use crate::{
    defs::backup::BackupDef,
    runtime::{
        canopy::seedling_app,
        db::Db,
        faults::{self, FaultKey, FaultMeta, FaultScope},
    },
};

/// A run that has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub run_id: String,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
    pub trigger: Trigger,
    pub outcome: Outcome,
    pub snapshot_id: Option<String>,
    pub snapshot_taken_at: Option<Timestamp>,
    pub error: Option<String>,
}

impl From<Ended> for LastRun {
    fn from(run: Ended) -> Self {
        Self {
            run_id: run.run_id,
            started_at: run.started_at,
            ended_at: run.ended_at,
            trigger: run.trigger,
            outcome: run.outcome,
            snapshot_id: run.snapshot_id,
            snapshot_taken_at: run.snapshot_taken_at,
            error: run.error,
        }
    }
}

/// What is stored of one backup source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceRecord {
    pub last_run: Option<Ended>,
    pub last_success: Option<Timestamp>,
    pub consecutive_failures: u32,
    pub retry_after: Option<Timestamp>,
}

fn invalid(what: &str, text: &str, e: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        format!("the stored {what} {text:?} cannot be read: {e}").into(),
    )
}

fn timestamp(what: &str, text: &str) -> rusqlite::Result<Timestamp> {
    text.parse().map_err(|e| invalid(what, text, e))
}

fn optional_timestamp(what: &str, text: Option<String>) -> rusqlite::Result<Option<Timestamp>> {
    text.map(|t| timestamp(what, &t)).transpose()
}

/// What is stored of `source`, which is nothing before its first run.
pub fn load(db: &Db, source: &BackupSource) -> rusqlite::Result<SourceRecord> {
    Ok(find(db, source)?
        .map(|(_, record)| record)
        .unwrap_or_default())
}

/// The row of `source` and what it holds.
fn find(db: &Db, source: &BackupSource) -> rusqlite::Result<Option<(i64, SourceRecord)>> {
    let row: Option<i64> = db
        .conn
        .query_row(
            "SELECT id FROM backup_sources WHERE type = ?1 AND instance = ?2",
            params![source.backup_type(), source.instance().unwrap_or_default()],
            |r| r.get(0),
        )
        .optional()?;
    let Some(row) = row else { return Ok(None) };
    Ok(read(db, row)?.map(|record| (row, record)))
}

/// A run's hold on its source: where it records its outcome, and what it is
/// to back up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    /// The row the outcome is recorded in, for as long as the row is there.
    pub row: i64,
    pub record: SourceRecord,
    /// For an app backup, the volumes it covers.
    pub covers: Option<BackupDef>,
}

// spec: BKP#starting-a-run
// spec: BKP#runs-outliving-their-app-backup
/// Take the row of `source` for a run about to start, making it where there is
/// none, or `None` where `source` is not one of the host's.
pub fn claim(db: &Db, source: &BackupSource) -> rusqlite::Result<Option<Claim>> {
    db.atomically(|db| {
        let covers = match source {
            BackupSource::Own(_) => None,
            BackupSource::App { app, backup_type } => match declared::get(db, app, backup_type)? {
                Some(covers) => Some(covers),
                None => return Ok(None),
            },
        };
        db.conn.execute(
            "INSERT INTO backup_sources (type, instance) VALUES (?1, ?2)
             ON CONFLICT(type, instance) DO NOTHING",
            params![source.backup_type(), source.instance().unwrap_or_default()],
        )?;
        let (row, record) = find(db, source)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        Ok(Some(Claim {
            row,
            record,
            covers,
        }))
    })
}

// spec: BKP#starting-a-run
/// Whether the source a run claimed is still held: whether, for an app backup,
/// the app has not been deregistered since. An app registered under the name
/// afterwards has a row of its own, as a row's id is never given out again.
pub fn is_held(db: &Db, claim: &Claim) -> rusqlite::Result<bool> {
    db.conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM backup_sources WHERE id = ?1)",
        [claim.row],
        |r| r.get(0),
    )
}

/// What the row `row` holds, if it is there.
fn read(db: &Db, row: i64) -> rusqlite::Result<Option<SourceRecord>> {
    type Row = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        i64,
        Option<String>,
    );
    let found: Option<Row> = db
        .conn
        .query_row(
            "SELECT run_id, started_at, ended_at, trigger, outcome, snapshot_id,
                    snapshot_taken_at, error, last_success_at, consecutive_failures,
                    retry_after
             FROM backup_sources WHERE id = ?1",
            [row],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                ))
            },
        )
        .optional()?;
    let Some((
        run_id,
        started_at,
        ended_at,
        trigger,
        outcome,
        snapshot_id,
        snapshot_taken_at,
        error,
        last_success,
        failures,
        retry_after,
    )) = found
    else {
        return Ok(None);
    };
    let last_run = match (run_id, started_at, ended_at, trigger, outcome) {
        (Some(run_id), Some(started), Some(ended), Some(trigger), Some(outcome)) => Some(Ended {
            run_id,
            started_at: timestamp("run start", &started)?,
            ended_at: timestamp("run end", &ended)?,
            trigger: Trigger::parse(&trigger).ok_or_else(|| invalid("trigger", &trigger, ""))?,
            outcome: Outcome::parse(&outcome).ok_or_else(|| invalid("outcome", &outcome, ""))?,
            snapshot_id,
            snapshot_taken_at: optional_timestamp("snapshot moment", snapshot_taken_at)?,
            error,
        }),
        (None, None, None, None, None) => None,
        _ => {
            return Err(invalid(
                "latest run",
                &row.to_string(),
                "it is only partly recorded",
            ));
        }
    };
    Ok(Some(SourceRecord {
        last_run,
        last_success: optional_timestamp("last success", last_success)?,
        consecutive_failures: u32::try_from(failures).unwrap_or(u32::MAX),
        retry_after: optional_timestamp("back-off end", retry_after)?,
    }))
}

// spec: BKP#outcome
// spec: BKP#starting-a-run
/// Record in `row` that a run of `source` has ended, with the back-off that
/// follows from it, and bring the source's `backup_failed` fault into line with
/// it, all together.
///
/// A success resets the back-off and clears the fault. A failure files the
/// fault with its error, and a failure or a skipped run lengthens the
/// back-off. A skipped run leaves the fault as it was.
///
/// Returns `None`, with nothing recorded or filed, where the row is gone, as
/// it is once the source's app is deregistered. The fault is not filed for an
/// app backup that is no longer one of the host's.
pub fn record_outcome(
    db: &Db,
    row: i64,
    source: &BackupSource,
    ended: &Ended,
) -> rusqlite::Result<Option<SourceRecord>> {
    db.atomically(|db| {
        // spec: BKP#runs-outliving-their-app-backup
        let Some(before) = read(db, row)? else {
            return Ok(None);
        };
        let (failures, retry_after, last_success) = match ended.outcome {
            Outcome::Success => (0, None, Some(ended.ended_at)),
            Outcome::Failure | Outcome::Skipped => {
                let failures = before.consecutive_failures.saturating_add(1);
                (
                    failures,
                    Some(ended.ended_at + backoff(failures)),
                    before.last_success,
                )
            }
        };
        db.conn.execute(
            "UPDATE backup_sources SET
                run_id = ?2,
                started_at = ?3,
                ended_at = ?4,
                trigger = ?5,
                outcome = ?6,
                snapshot_id = ?7,
                snapshot_taken_at = ?8,
                error = ?9,
                last_success_at = ?10,
                consecutive_failures = ?11,
                retry_after = ?12
             WHERE id = ?1",
            params![
                row,
                ended.run_id,
                ended.started_at.to_string(),
                ended.ended_at.to_string(),
                ended.trigger.as_str(),
                ended.outcome.as_str(),
                ended.snapshot_id,
                ended.snapshot_taken_at.map(|t| t.to_string()),
                ended.error,
                last_success.map(|t| t.to_string()),
                failures,
                retry_after.map(|t| t.to_string()),
            ],
        )?;
        let key = source.fault_key();
        match ended.outcome {
            Outcome::Success => {
                faults::clear_fault_by_key(db, &key)?;
            }
            Outcome::Failure => {
                // spec: BKP#runs-outliving-their-app-backup
                let held = match source {
                    BackupSource::Own(_) => true,
                    BackupSource::App { app, backup_type } => {
                        declared::get(db, app, backup_type)?.is_some()
                    }
                };
                if held {
                    // spec: FLT#reporting-faults
                    // spec: FLT#app-faults
                    // Successive failures of one source are one fault,
                    // carrying the latest.
                    let error = ended.error.as_deref().unwrap_or("the run failed");
                    faults::file_once(db, &key, &FaultMeta::default(), error)?;
                    faults::update_description(db, &key, error)?;
                }
            }
            Outcome::Skipped => {}
        }
        Ok(Some(SourceRecord {
            last_run: Some(ended.clone()),
            last_success,
            consecutive_failures: failures,
            retry_after,
        }))
    })
}

// spec: BKP#failure-fault
/// Clear the failure fault of every app backup that is not one of `sources`,
/// and of nothing else. An app backup's is the only one held against an app:
/// every other source's is held against `seedling`, and is not cleared here.
pub fn clear_faults_of_gone(db: &Db, sources: &BTreeSet<BackupSource>) -> rusqlite::Result<()> {
    let own = seedling_app();
    let held: BTreeSet<FaultKey> = sources.iter().map(BackupSource::fault_key).collect();
    for fault in
        faults::list_active_faults_in_scope(db, &FaultScope::Kind(BACKUP_FAILED.to_owned()))?
    {
        let key = FaultKey::new(&fault.app, fault.kind, fault.subject);
        if key.app != own && !held.contains(&key) {
            faults::clear_fault_by_key(db, &key)?;
        }
    }
    Ok(())
}

// spec: BKP#outcome
/// The most reports of one backup source kept waiting to be sent.
pub const MAX_UNSENT: i64 = 100;

// spec: BKP#outcome
/// Keep the final report of a run until Canopy has taken it, dropping the
/// oldest kept of the same backup source past [`MAX_UNSENT`]. Returns the runs
/// whose reports were dropped.
///
/// The source is read from the reports themselves, which name it to Canopy by
/// its type and instance.
pub fn keep_unsent(db: &Db, run_id: &str, report: &str) -> rusqlite::Result<Vec<String>> {
    db.conn.execute(
        "INSERT INTO backup_unsent_reports (run_id, report) VALUES (?1, ?2)
         ON CONFLICT(run_id) DO UPDATE SET report = excluded.report",
        params![run_id, report],
    )?;
    let mut stmt = db.conn.prepare(
        // One that cannot be read is dropped when it comes to be sent, and must
        // not keep others from being kept meanwhile.
        "WITH kept AS (
            SELECT seq, run_id,
                   CASE WHEN json_valid(report) THEN json_extract(report, '$.type') END AS type,
                   CASE WHEN json_valid(report) THEN json_extract(report, '$.instance') END
                       AS instance
            FROM backup_unsent_reports
         )
         DELETE FROM backup_unsent_reports WHERE seq IN (
            SELECT kept.seq FROM kept
            JOIN kept AS this ON kept.type IS this.type AND kept.instance IS this.instance
            WHERE this.run_id = ?1
            ORDER BY kept.seq DESC LIMIT -1 OFFSET ?2
         ) RETURNING run_id",
    )?;
    stmt.query_map(params![run_id, MAX_UNSENT], |r| r.get(0))?
        .collect()
}

/// A report waiting to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsent {
    pub seq: i64,
    pub run_id: String,
    pub report: String,
}

/// Up to `limit` of the reports waiting to be sent that were made after the
/// one numbered `after`, in the order they were made.
pub fn unsent_after(db: &Db, after: i64, limit: i64) -> rusqlite::Result<Vec<Unsent>> {
    let mut stmt = db.conn.prepare(
        "SELECT seq, run_id, report FROM backup_unsent_reports
         WHERE seq > ?1 ORDER BY seq LIMIT ?2",
    )?;
    stmt.query_map(params![after, limit], |r| {
        Ok(Unsent {
            seq: r.get(0)?,
            run_id: r.get(1)?,
            report: r.get(2)?,
        })
    })?
    .collect()
}

/// Whether the report of `run_id` is still waiting to be sent.
pub fn is_unsent(db: &Db, run_id: &str) -> rusqlite::Result<bool> {
    db.conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM backup_unsent_reports WHERE run_id = ?1)",
        [run_id],
        |r| r.get(0),
    )
}

/// Forget the report of `run_id`, which Canopy has taken or refused.
pub fn drop_unsent(db: &Db, run_id: &str) -> rusqlite::Result<()> {
    db.conn.execute(
        "DELETE FROM backup_unsent_reports WHERE run_id = ?1",
        [run_id],
    )?;
    Ok(())
}

/// Where the configuration stands against the last `seedling-config` run that
/// succeeded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigState {
    /// Rises with every write to configuration.
    pub change_seq: i64,
    /// The value of `change_seq` the latest successful run read.
    pub synced_seq: i64,
    /// The registration that run was made under.
    pub synced_registration: Option<String>,
}

/// The registration the runtime holds, as far as it can tell.
#[derive(Debug, Clone, Copy)]
pub enum Held<'a> {
    Registration(&'a str),
    Nothing,
    Unreadable,
}

impl ConfigState {
    // spec: BKP#configuration-changes
    /// Whether the configuration counts as changed under the registration
    /// `registration_id`: written since a run succeeded, or never backed up
    /// under that registration.
    pub fn pending(&self, registration_id: &str) -> bool {
        self.pending_while(Held::Registration(registration_id)) == Some(true)
    }

    // spec: BKP#configuration-changes
    // spec: BKPM#status
    /// Whether the configuration counts as changed while the runtime holds
    /// `held`, or `None` when that cannot be told.
    pub fn pending_while(&self, held: Held<'_>) -> Option<bool> {
        if self.change_seq > self.synced_seq {
            return Some(true);
        }
        match held {
            Held::Registration(id) => Some(self.synced_registration.as_deref() != Some(id)),
            // Nothing has been backed up under a registration not held.
            Held::Nothing => Some(true),
            Held::Unreadable => None,
        }
    }
}

pub fn config_state(db: &Db) -> rusqlite::Result<ConfigState> {
    db.conn.query_row(
        "SELECT change_seq, synced_seq, synced_registration FROM backup_config_state",
        [],
        |r| {
            Ok(ConfigState {
                change_seq: r.get(0)?,
                synced_seq: r.get(1)?,
                synced_registration: r.get(2)?,
            })
        },
    )
}

// spec: BKP#configuration-changes
/// Record that a `seedling-config` run which read the configuration as it
/// stood at `seq`, under `registration_id`, succeeded.
pub fn mark_config_synced(db: &Db, seq: i64, registration_id: &str) -> rusqlite::Result<()> {
    db.conn.execute(
        "UPDATE backup_config_state SET synced_seq = ?1, synced_registration = ?2",
        params![seq, registration_id],
    )?;
    Ok(())
}

// spec: BKP#outcome
// spec: FLT#reporting-faults
/// Discard everything held under the registration being discarded: the latest
/// runs and back-offs, the reports waiting to be sent, and the faults, and
/// count the configuration as never backed up.
pub fn discard(db: &Db) -> rusqlite::Result<()> {
    db.conn.execute("DELETE FROM backup_sources", [])?;
    db.conn.execute("DELETE FROM backup_unsent_reports", [])?;
    db.conn.execute(
        "UPDATE backup_config_state SET synced_registration = NULL",
        [],
    )?;
    for fault in
        faults::list_active_faults_in_scope(db, &FaultScope::Kind(BACKUP_FAILED.to_owned()))?
    {
        faults::clear_fault_by_key(
            db,
            &FaultKey::new(&fault.app, fault.kind.clone(), fault.subject.clone()),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
