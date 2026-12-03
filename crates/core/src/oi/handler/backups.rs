//! Operator-interface methods for the runtime's own backups.
//!
//! An operator observes what the runtime has backed up through Canopy and
//! starts a run of a backup type without waiting for Canopy to ask for one.

use std::sync::Arc;

use seedling_protocol::{
    backups::{RunParams, RunResult},
    error::{ErrorCode, OiError},
};
use serde_json::to_value;

use super::{HandlerResult, RequestCtx};
use crate::{oi::state::OiState, runtime::backups::Refusal};

fn result<T: serde::Serialize>(value: T) -> HandlerResult {
    to_value(value).map_err(|e| OiError::internal(format!("cannot encode the result: {e}")))
}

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
        Err(Refusal::UnknownType(name)) => Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("type: {name:?} is not a backup type of the runtime's own"),
        )),
        Err(Refusal::NotEnrolled) => Err(OiError::new(
            ErrorCode::NotEnrolled,
            "the host is not enrolled in Canopy, which backups are taken through",
        )),
        Err(Refusal::InProgress { run_id }) => Err(OiError::new(
            ErrorCode::OperationInProgress,
            format!(
                "a backup of {} is already running, as run {run_id}",
                params.backup_type
            ),
        )),
        Err(Refusal::Unavailable(why)) => Err(OiError::internal(why)),
        // An operator's request is not held back by a back-off.
        Err(Refusal::BackingOff) => Err(OiError::internal(
            "a back-off held back a backup an operator asked for",
        )),
    }
}

#[cfg(test)]
mod tests;
