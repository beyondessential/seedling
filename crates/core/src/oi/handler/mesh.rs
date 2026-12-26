//! The mesh management methods.
//!
//! The mesh process answers for the mesh. These hand each request to it, or to
//! the runtime where the runtime keeps what is asked about.

use std::sync::Arc;

use seedling_protocol::{actor::Actor, error::OiError};
use serde_json::Value;

use super::HandlerResult;
use crate::oi::state::OiState;

// spec: MSHM
pub(super) async fn answer(
    state: &OiState,
    method: &str,
    params: Value,
    actor: &Arc<Actor>,
) -> HandlerResult {
    let mesh = &state.mesh;
    match method {
        "/mesh/status" => mesh.status().await,
        "/mesh/describe" => mesh.describe(params, actor).await,
        "/mesh/names" => mesh.announce(params, actor).await,
        "/mesh/nodes/addresses" => mesh.set_addresses(params, actor).await,
        "/mesh/process/replace" => mesh.replace(actor).await,
        // spec: MSHM#refusals
        "/mesh/nodes/list"
        | "/mesh/invites/issue"
        | "/mesh/invites/list"
        | "/mesh/invites/cancel"
        | "/mesh/join"
        | "/mesh/distrust/review"
        | "/mesh/distrust/add"
        | "/mesh/statements/list"
        | "/mesh/statements/confirm"
        | "/mesh/statements/dismiss"
        | "/mesh/leave"
        | "/mesh/secret/rotate"
        | "/mesh/secret/end-former"
        | "/mesh/identities/add"
        | "/mesh/identities/make-primary"
        | "/mesh/identities/give-up"
        | "/mesh/discard" => mesh.ask(method, params, Some(actor)).await,
        other => Err(OiError::not_found(format!("unknown method: {other}"))),
    }
}

#[cfg(test)]
mod tests;
