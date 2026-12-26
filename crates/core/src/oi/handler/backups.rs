//! Operator-interface methods for the host's backups.
//!
//! An operator observes what the runtime has backed up through Canopy, of its
//! own state and of apps' volumes, and starts a run without waiting for Canopy
//! to ask for one.

use std::sync::Arc;

use seedling_protocol::{
    backups::{RunParams, RunResult},
    error::{ErrorCode, OiError},
};

use super::{HandlerResult, RequestCtx, result};
use crate::{oi::state::OiState, runtime::backups::OperatorRefusal};

// spec: BKPM#status
pub(crate) fn status(state: &Arc<OiState>) -> HandlerResult {
    let status = state
        .backups
        .status()
        .map_err(|e| OiError::internal(format!("cannot read the backups: {e}")))?;
    result(status)
}

// spec: BKPM#running-a-backup
pub(crate) fn run(state: &Arc<OiState>, params: RunParams, ctx: &RequestCtx) -> HandlerResult {
    if let Some(app) = &params.app
        && state.registry.read().get(app.as_str()).is_none()
    {
        return Err(OiError::not_found(format!("app not found: {app}")));
    }
    let started = state.backups.run_now(
        &params.backup_type,
        params.app.as_ref(),
        Some(Arc::clone(&ctx.events.actor)),
    );
    let what = match &params.app {
        Some(app) => format!("{} of app {app}", params.backup_type),
        None => params.backup_type.clone(),
    };
    match started {
        Ok(run_id) => result(RunResult { run_id }),
        Err(OperatorRefusal::UnknownType(name)) => Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!(
                "type: {name:?} is not a backup type of the runtime's own; an app's backup is run by naming its app too"
            ),
        )),
        Err(OperatorRefusal::NotAnAppBackup) => Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("type: there is no backup {what}, or the app is not installed"),
        )),
        Err(OperatorRefusal::NotEnrolled) => Err(OiError::new(
            ErrorCode::NotEnrolled,
            "the host is not enrolled in Canopy, which backups are taken through",
        )),
        Err(OperatorRefusal::InProgress { run_id }) => Err(OiError::new(
            ErrorCode::OperationInProgress,
            format!("a backup of {what} is already running, as run {run_id}"),
        )),
        Err(OperatorRefusal::Unavailable(why)) => Err(OiError::internal(why)),
    }
}

#[cfg(test)]
mod tests;
