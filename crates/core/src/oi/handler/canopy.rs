//! Operator-interface methods for the host's Canopy enrolment.
//!
//! An operator enrols the host with a ticket, unenrols it, moves its
//! registration to another host by exporting and importing it, and observes
//! its Canopy state. Every Canopy request the runtime makes goes out over its
//! own link; nothing here relays a request on an operator's behalf.

use std::sync::Arc;

use secrecy::SecretString;
use seedling_protocol::{
    canopy::{
        Application, EnrolParams, EnrolledResult, ExportResult, ImportParams, RegistrationState,
        StatusResult,
    },
    error::{ErrorCode, OiError},
    events::CanopyEnrolledVia,
};
use serde_json::to_value;

use super::{HandlerResult, RequestCtx, definition::block_on};
use crate::{
    oi::state::OiState,
    runtime::canopy::{
        link::{CanopyError, Standing},
        store,
    },
};

// spec: CNPM#enrolling
// spec: CNPM#importing
// spec: CNPM#unenrolling
// spec: CNPM#exporting
/// The error a Canopy operation is refused with.
fn refusal(error: CanopyError) -> OiError {
    let code = match &error {
        CanopyError::Invalid(_) => ErrorCode::RequirementsInvalid,
        CanopyError::Refused(_) => ErrorCode::CanopyRefused,
        CanopyError::Unreachable(_) => ErrorCode::CanopyUnreachable,
        CanopyError::NotEnrolled => ErrorCode::NotEnrolled,
        CanopyError::Internal(_) => ErrorCode::Internal,
    };
    OiError::new(code, error.to_string())
}

fn result<T: serde::Serialize>(value: T) -> HandlerResult {
    to_value(value).map_err(|e| OiError::internal(format!("cannot encode the result: {e}")))
}

// spec: CNPM#enrolling
pub(crate) fn enrol(state: &Arc<OiState>, params: EnrolParams, ctx: &RequestCtx) -> HandlerResult {
    let passphrase = SecretString::new(params.passphrase.into());
    let server_id = block_on(state.canopy.enrol(&params.ticket, passphrase)).map_err(refusal)?;
    tracing::info!(%server_id, "the host is enrolled in Canopy");
    ctx.events
        .canopy_enrolled(&server_id, CanopyEnrolledVia::Enrol);
    result(EnrolledResult { server_id })
}

// spec: CNPM#importing
pub(crate) fn import(
    state: &Arc<OiState>,
    params: ImportParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let passphrase = SecretString::new(params.passphrase.into());
    let server_id = block_on(state.canopy.import(params.export, passphrase)).map_err(refusal)?;
    tracing::info!(%server_id, "a Canopy registration was imported");
    ctx.events
        .canopy_enrolled(&server_id, CanopyEnrolledVia::Import);
    result(EnrolledResult { server_id })
}

// spec: CNPM#unenrolling
pub(crate) fn unenrol(state: &Arc<OiState>, ctx: &RequestCtx) -> HandlerResult {
    let discarded = block_on(state.canopy.unenrol()).map_err(refusal)?;
    match discarded {
        Some(server_id) => {
            tracing::info!(%server_id, "the host is unenrolled from Canopy");
            ctx.events.canopy_unenrolled(&server_id);
        }
        // The server identifier is read on its own so that even a registration
        // that cannot be read is named, so nothing was stored to discard: the
        // runtime held a registration the database no longer had. The host is
        // not enrolled either way, which is what was asked for.
        None => tracing::warn!("unenrolled from Canopy, but no registration was stored to discard"),
    }
    Ok(serde_json::json!({}))
}

// spec: CNPM#exporting
pub(crate) fn export(state: &Arc<OiState>, ctx: &RequestCtx) -> HandlerResult {
    let (server_id, export) = block_on(state.canopy.export()).map_err(refusal)?;
    tracing::info!(%server_id, "the Canopy registration was exported");
    ctx.events.canopy_exported(&server_id);
    result(ExportResult {
        export: export.export,
        passphrase: export.passphrase,
    })
}

// spec: CNPM#status
// spec: CNPM#refusals
pub(crate) fn status(state: &Arc<OiState>) -> HandlerResult {
    let standing = state.canopy.standing();
    let applications = state
        .db
        .call(store::list_apps)
        .map_err(|e| OiError::internal(format!("cannot read the apps relying on Canopy: {e}")))?
        .into_iter()
        .map(|a| Application {
            app: a.app,
            canopy_type: a.canopy_type,
        })
        .collect();
    let status = match standing {
        Standing::NotEnrolled | Standing::Unreadable(_) => StatusResult {
            state: if matches!(standing, Standing::Unreadable(_)) {
                RegistrationState::Unreadable
            } else {
                RegistrationState::NotEnrolled
            },
            server_id: None,
            device_id: None,
            api_url: None,
            enrolled_at: None,
            last_contact: None,
            last_report: None,
            applications,
        },
        Standing::Enrolled(active) => {
            let registration = active.registration();
            StatusResult {
                state: RegistrationState::Enrolled,
                server_id: Some(registration.server_id.clone()),
                device_id: Some(registration.device_id.clone()),
                api_url: Some(registration.api_url.clone()),
                enrolled_at: Some(active.registered_at()),
                last_contact: active.last_contact(),
                last_report: active.last_reports().seedling,
                applications,
            }
        }
    };
    result(status)
}

#[cfg(test)]
mod tests;
