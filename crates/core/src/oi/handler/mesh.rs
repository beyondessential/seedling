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
        "/mesh/relaying/set" => mesh.relay(params, actor).await,
        "/mesh/process/replace" => mesh.replace(actor).await,
        "/mesh/services/list" => mesh.services().await,
        "/mesh/services/expose" => mesh.expose(params, actor).await,
        "/mesh/services/change" => mesh.change_service(params, actor).await,
        "/mesh/services/unexpose" => mesh.unexpose(params, actor).await,
        // spec: MSHM#refusals
        "/mesh/nodes/list"
        | "/mesh/relaying/list"
        | "/mesh/invites/issue"
        | "/mesh/invites/list"
        | "/mesh/invites/cancel"
        | "/mesh/join"
        | "/mesh/removals/review"
        | "/mesh/removals/add"
        | "/mesh/removals/list"
        | "/mesh/removals/dismiss"
        | "/mesh/leave"
        | "/mesh/secret/rotate"
        | "/mesh/secret/end-former"
        | "/mesh/identities/add"
        | "/mesh/identities/make-primary"
        | "/mesh/identities/give-up"
        | "/mesh/discard"
        | "/mesh/services/offered"
        | "/mesh/services/find"
        | "/mesh/connections/list" => mesh.ask(method, params, Some(actor)).await,
        other => Err(OiError::not_found(format!("unknown method: {other}"))),
    }
}

#[cfg(test)]
mod tests;
