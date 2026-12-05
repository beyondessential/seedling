//! Operator-interface methods for the runtime's own backups.
//!
//! An operator observes what the runtime has backed up through Canopy and
//! starts a run of a backup type without waiting for Canopy to ask for one.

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
    let started = state
        .backups
        .run_now(&params.backup_type, Some(Arc::clone(&ctx.events.actor)));
    match started {
        Ok(run_id) => result(RunResult { run_id }),
        Err(OperatorRefusal::UnknownType(name)) => Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("type: {name:?} is not a backup type of the runtime's own"),
        )),
        Err(OperatorRefusal::NotEnrolled) => Err(OiError::new(
            ErrorCode::NotEnrolled,
            "the host is not enrolled in Canopy, which backups are taken through",
        )),
        Err(OperatorRefusal::InProgress { run_id }) => Err(OiError::new(
            ErrorCode::OperationInProgress,
            format!(
                "a backup of {} is already running, as run {run_id}",
                params.backup_type
            ),
        )),
        Err(OperatorRefusal::Unavailable(why)) => Err(OiError::internal(why)),
    }
}

#[cfg(test)]
mod tests;
