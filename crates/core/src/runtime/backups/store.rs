//! What the runtime keeps of its own backups, durably.
//!
//! - **Who writes it?** A run's end ([`record_outcome`], keeping its report
//!   with [`keep_unsent`] in the same transaction), the reporting path once
//!   Canopy has taken or refused a report ([`drop_unsent`]), a successful `seedling-config` run
//!   ([`mark_config_synced`]), and a deregistration ([`discard`]). The change
//!   counter is written only by the triggers migration 88 adds, in the
//!   transaction of whatever changed configuration.
//! - **Which restart path reads it?** The scheduler task reads the change
//!   counter and each type's back-off as it runs, so a change recorded, or a
//!   back-off set, before a restart is found again; the status method reads
//!   the rest.
//! - **What does an abort leave?** A run's end is one transaction, so its
//!   outcome, its back-off, its fault and its kept report change together or
//!   not at all, before the report is sent. The
//!   counters of a type are advanced from what is stored, never from memory.
//! - **Which test severs memory between the write and the read?** The
//!   service's tests restart it over the same database and read the status and
//!   the back-off from what was stored.

use jiff::Timestamp;
use rusqlite::{OptionalExtension as _, params};
use seedling_protocol::backups::{Outcome, Trigger};

use super::{BACKUP_FAILED, backoff};
use crate::runtime::{
    canopy::seedling_app,
    db::Db,
    faults::{self, FaultKey, FaultMeta, FaultScope},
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

/// What is stored of one backup type.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeRecord {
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

/// What is stored of `backup_type`, which is nothing before its first run.
pub fn load(db: &Db, backup_type: &str) -> rusqlite::Result<TypeRecord> {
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
    let row: Option<Row> = db
        .conn
        .query_row(
            "SELECT run_id, started_at, ended_at, trigger, outcome, snapshot_id,
                    snapshot_taken_at, error, last_success_at, consecutive_failures,
                    retry_after
             FROM backup_types WHERE type = ?1",
            [backup_type],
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
    )) = row
    else {
        return Ok(TypeRecord::default());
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
                backup_type,
                "it is only partly recorded",
            ));
        }
    };
    Ok(TypeRecord {
        last_run,
        last_success: optional_timestamp("last success", last_success)?,
        consecutive_failures: u32::try_from(failures).unwrap_or(u32::MAX),
        retry_after: optional_timestamp("back-off end", retry_after)?,
    })
}

// spec: BKP#outcome
// spec: BKP#starting-a-run
/// Record that a run has ended, with the back-off that follows from it, and
/// bring the type's `backup_failed` fault into line with it, all together.
///
/// A success resets the back-off and clears the fault. A failure files the
/// fault with its error, and a failure or a skipped run lengthens the
/// back-off. A skipped run leaves the fault as it was.
pub fn record_outcome(db: &Db, backup_type: &str, ended: &Ended) -> rusqlite::Result<TypeRecord> {
    db.atomically(|db| {
        let before = load(db, backup_type)?;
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
            "INSERT INTO backup_types
                (type, run_id, started_at, ended_at, trigger, outcome, snapshot_id,
                 snapshot_taken_at, error, last_success_at, consecutive_failures, retry_after)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(type) DO UPDATE SET
                run_id = excluded.run_id,
                started_at = excluded.started_at,
                ended_at = excluded.ended_at,
                trigger = excluded.trigger,
                outcome = excluded.outcome,
                snapshot_id = excluded.snapshot_id,
                snapshot_taken_at = excluded.snapshot_taken_at,
                error = excluded.error,
                last_success_at = excluded.last_success_at,
                consecutive_failures = excluded.consecutive_failures,
                retry_after = excluded.retry_after",
            params![
                backup_type,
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
        let key = FaultKey::new(&seedling_app(), BACKUP_FAILED, backup_type);
        match ended.outcome {
            Outcome::Success => {
                faults::clear_fault_by_key(db, &key)?;
            }
            Outcome::Failure => {
                // spec: FLT#reporting-faults
                // Successive failures of one type are one fault, carrying the
                // latest.
                let error = ended.error.as_deref().unwrap_or("the run failed");
                faults::file_once(db, &key, &FaultMeta::default(), error)?;
                faults::update_description(db, &key, error)?;
            }
            Outcome::Skipped => {}
        }
        Ok(TypeRecord {
            last_run: Some(ended.clone()),
            last_success,
            consecutive_failures: failures,
            retry_after,
        })
    })
}

// spec: BKP#outcome
/// The most reports kept waiting to be sent.
pub const MAX_UNSENT: i64 = 100;

// spec: BKP#outcome
/// Keep the final report of a run until Canopy has taken it, dropping the
/// oldest kept past [`MAX_UNSENT`]. Returns the runs whose reports were
/// dropped.
pub fn keep_unsent(db: &Db, run_id: &str, report: &str) -> rusqlite::Result<Vec<String>> {
    db.conn.execute(
        "INSERT INTO backup_unsent_reports (run_id, report) VALUES (?1, ?2)
         ON CONFLICT(run_id) DO UPDATE SET report = excluded.report",
        params![run_id, report],
    )?;
    let mut stmt = db.conn.prepare(
        "DELETE FROM backup_unsent_reports WHERE seq IN (
            SELECT seq FROM backup_unsent_reports ORDER BY seq DESC LIMIT -1 OFFSET ?1
         ) RETURNING run_id",
    )?;
    stmt.query_map([MAX_UNSENT], |r| r.get(0))?.collect()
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
    db.conn.execute("DELETE FROM backup_types", [])?;
    db.conn.execute("DELETE FROM backup_unsent_reports", [])?;
    db.conn.execute(
        "UPDATE backup_config_state SET synced_registration = NULL",
        [],
    )?;
    for fault in faults::list_active_faults_in_scope(
        db,
        &FaultScope::AppKind(seedling_app(), BACKUP_FAILED.to_owned()),
    )? {
        faults::clear_fault_by_key(
            db,
            &FaultKey::new(&fault.app, fault.kind.clone(), fault.subject.clone()),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
