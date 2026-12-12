use std::collections::BTreeMap;

use seedling_protocol::names::{AppName, ParamName};

use super::AppEntry;
use crate::runtime::db::Db;

/// Read only the plaintext `params` table. Prefer `load_all_params_for_app`
/// in any reload path — secret params live in a separate table and this
/// function silently ignores them.
// spec: PRM#parameter-storage
pub fn load_params_for_app(
    db: &Db,
    app_name: &AppName,
) -> rusqlite::Result<BTreeMap<String, String>> {
    let mut stmt = db
        .conn
        .prepare("SELECT param_name, value FROM params WHERE app_name = ?1 ORDER BY param_name")?;
    let rows: Vec<(String, String)> = stmt
        .query_map([app_name], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows.into_iter().collect())
}

// spec: PRM#parameter-storage
// spec: PRM#parameter-changes
pub fn upsert_param(
    db: &Db,
    app_name: &AppName,
    param_name: &ParamName,
    value: &str,
) -> rusqlite::Result<()> {
    db.conn.execute(
        // spec: INFRA#database
        "INSERT INTO params (app_name, param_name, value) VALUES (?1, ?2, ?3) \
         ON CONFLICT(app_name, param_name) DO UPDATE SET value = excluded.value",
        rusqlite::params![app_name, param_name, value],
    )?;
    Ok(())
}

pub fn delete_app_params(db: &Db, app_name: &AppName) -> rusqlite::Result<()> {
    db.conn
        .execute("DELETE FROM params WHERE app_name = ?1", [app_name])?;
    Ok(())
}

// spec: PRM#parameter-changes
pub fn delete_one_param(
    db: &Db,
    app_name: &AppName,
    param_name: &ParamName,
) -> rusqlite::Result<()> {
    db.conn.execute(
        "DELETE FROM params WHERE app_name = ?1 AND param_name = ?2",
        rusqlite::params![app_name, param_name],
    )?;
    Ok(())
}

/// Bring the app's `script_error` fault in line with its evaluation: filed
/// with `script_error`'s message where the evaluation failed, replacing one
/// filed for another message, and cleared where it succeeded.
///
/// An evaluation that ran out of time, or that its breaker kept from running,
/// neither files nor clears it. One that awaits a parameter of an app in
/// `phase` `NotInstalled` clears it.
// spec: FLT#app-faults
pub fn sync_script_error_fault(
    db: &Db,
    app_name: &AppName,
    script_error: Option<&super::ScriptError>,
    phase: &super::AppPhase,
) {
    use crate::runtime::faults;
    let script_error = match script_error {
        // spec: PARAM#awaiting-a-parameter
        Some(super::ScriptError::Awaiting { .. }) if *phase == super::AppPhase::NotInstalled => {
            None
        }
        Some(
            super::ScriptError::Failed { message: msg, .. }
            | super::ScriptError::Awaiting { message: msg, .. },
        ) => Some(msg.as_str()),
        Some(super::ScriptError::Runaway(_) | super::ScriptError::BreakerUnreadable(_)) => return,
        None => None,
    };
    let existing: Vec<_> = faults::list_active_faults(db, Some(app_name))
        .unwrap_or_default()
        .into_iter()
        .filter(|f| f.kind == "script_error")
        .collect();
    match script_error {
        Some(msg) => {
            if existing.iter().any(|f| f.description == msg) {
                return;
            }
            for f in &existing {
                if let Err(e) = faults::clear_fault(db, &f.id, app_name) {
                    tracing::warn!(app = %app_name, fault_id = %f.id, "failed to clear stale script-error fault: {e}");
                }
            }
            if let Err(e) = faults::file_fault(db, app_name, None, None, None, "script_error", msg)
            {
                tracing::warn!(app = %app_name, "failed to file script-error fault: {e}");
            }
        }
        None => {
            for f in &existing {
                if let Err(e) = faults::clear_fault(db, &f.id, app_name) {
                    tracing::warn!(app = %app_name, fault_id = %f.id, "failed to clear script-error fault: {e}");
                }
            }
        }
    }
}
