//! The check reports of each app's pods, as stored.

use jiff::Timestamp;
use rusqlite::params;

use super::ReportedCheck;
use crate::{
    defs::resource::ResourceKind,
    runtime::{db::Db, metadata::callers::PodKey},
};

/// A pod's latest accepted report.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredReport {
    pub pod: PodKey,
    /// When the runtime accepted the report.
    pub accepted_at: Timestamp,
    /// The seconds the report holds its checks for, from when it was accepted.
    pub valid_for: u32,
    /// The checks the runtime kept from the report.
    pub checks: Vec<ReportedCheck>,
}

/// Why a stored row cannot be read, as the error a read fails with.
fn unreadable(column: usize, why: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        column,
        rusqlite::types::Type::Text,
        why.to_string().into(),
    )
}

// spec: META#report-lifetime
/// Record `report` as the latest of its pod, replacing the pod's earlier one.
pub fn record(db: &Db, app: &str, report: &StoredReport) -> rusqlite::Result<()> {
    let checks = serde_json::to_string(&report.checks)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    db.conn.execute(
        "INSERT INTO check_reports \
             (app, pod_type, pod_name, anonymous, accepted_at, valid_for, checks) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT(app, pod_type, pod_name, anonymous) DO UPDATE SET \
             accepted_at = excluded.accepted_at, \
             valid_for = excluded.valid_for, \
             checks = excluded.checks",
        params![
            app,
            report.pod.kind.type_name(),
            report.pod.name,
            report.pod.anonymous,
            report.accepted_at.to_string(),
            report.valid_for,
            checks,
        ],
    )?;
    Ok(())
}

/// The latest report of each pod of `app`, or of every app's pods, with the
/// app each belongs to.
///
/// A row that cannot be read fails the read, rather than going missing, since
/// a pod's report that is absent reads as the pod reporting nothing.
pub fn list_reports(db: &Db, app: Option<&str>) -> rusqlite::Result<Vec<StoredReport>> {
    Ok(list_all(db, app)?
        .into_iter()
        .map(|(_, report)| report)
        .collect())
}

/// [`list_reports`], each with the app it belongs to.
pub fn list_all(db: &Db, app: Option<&str>) -> rusqlite::Result<Vec<(String, StoredReport)>> {
    let mut stmt = db.conn.prepare(
        "SELECT app, pod_type, pod_name, anonymous, accepted_at, valid_for, checks \
         FROM check_reports WHERE ?1 IS NULL OR app = ?1 \
         ORDER BY app, pod_type, pod_name, anonymous",
    )?;
    stmt.query_map([app], |row| {
        let kind: String = row.get(1)?;
        let kind = ResourceKind::from_type_name(&kind)
            .ok_or_else(|| unreadable(1, format!("{kind:?} is not a resource type")))?;
        let accepted: String = row.get(4)?;
        let checks: String = row.get(6)?;
        Ok((
            row.get(0)?,
            StoredReport {
                pod: PodKey {
                    kind,
                    name: row.get(2)?,
                    anonymous: row.get(3)?,
                },
                accepted_at: accepted
                    .parse()
                    .map_err(|e| unreadable(4, format!("{accepted:?} is not a time: {e}")))?,
                valid_for: row.get(5)?,
                checks: serde_json::from_str(&checks)
                    .map_err(|e| unreadable(6, format!("the checks are not readable: {e}")))?,
            },
        ))
    })?
    .collect()
}

/// Discard every report of `app`, as when it is no longer installed or is
/// deregistered.
pub fn delete_app(db: &Db, app: &str) -> rusqlite::Result<()> {
    db.conn
        .execute("DELETE FROM check_reports WHERE app = ?1", [app])?;
    Ok(())
}

/// Discard the report of `pod` of `app`.
pub fn delete_report(db: &Db, app: &str, pod: &PodKey) -> rusqlite::Result<()> {
    db.conn.execute(
        "DELETE FROM check_reports \
         WHERE app = ?1 AND pod_type = ?2 AND pod_name = ?3 AND anonymous = ?4",
        params![app, pod.kind.type_name(), pod.name, pod.anonymous],
    )?;
    Ok(())
}
