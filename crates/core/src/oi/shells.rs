mod handler;
mod registry;
mod session;
#[cfg(test)]
mod tests;
mod volume_session;

pub(crate) use handler::{list_shells, resize_shell, stop_shell};
#[cfg(test)]
pub(crate) use registry::StopSignal;
pub use registry::{SessionCaller, ShellRecord, ShellRegistry, ShellSession};
pub(crate) use session::open_shell_session;
pub(crate) use volume_session::open_volume_shell_session;

/// The /64 for a session's own pod network, allocated and recorded.
// spec: INFRA#pod-networks
pub(super) fn allocate_session_prefix(
    state: &crate::oi::state::OiState,
    net_name: &str,
    kind: crate::defs::resource::ResourceKind,
) -> Result<ipnet::Ipv6Net, String> {
    let node_prefix = state.node_prefix;
    let name = net_name.to_owned();
    state
        .db
        .call(move |db| {
            crate::runtime::pod_networks::allocated_prefix(db, &node_prefix, &name, kind)
        })
        .map_err(|e| e.to_string())
}

/// The first ID of the range the session's container maps onto, allocated,
/// recorded and published now if the session has none. Refused while a user
/// namespace facility is missing or cannot be established.
// spec: ACTU#user-namespaces
pub(super) async fn ensure_session_range(
    state: &crate::oi::state::OiState,
    session_id: &seedling_protocol::names::SessionId,
) -> Result<u32, String> {
    // spec: ACTU#user-namespace-facilities
    // spec: SHL#session-startup
    // spec: SHL#volume-shells
    if let Some(why) = state
        .driver
        .user_namespace_facilities(&state.db)
        .await
        .withheld()
    {
        return Err(why);
    }
    let users = std::sync::Arc::clone(&state.driver.users);
    let holder = crate::runtime::id_ranges::Holder::shell(session_id.to_string());
    state
        .db
        .call(move |db| crate::runtime::id_ranges::ensure(db, &*users, &holder))
        .map(|range| range.base)
        .map_err(|e| format!("cannot allocate the session's ID range: {e}"))
}

/// Release the session's range once its container, named `container_name`, is
/// established gone; a container that may remain keeps the range held.
// spec: ACTU#user-namespaces
pub(super) async fn release_session_range(
    state: &crate::oi::state::OiState,
    session_id: &seedling_protocol::names::SessionId,
    container_name: &str,
) {
    match state.container_runtime.inspect(container_name).await {
        Ok(None) => {}
        Ok(Some(_)) => {
            tracing::warn!(%session_id, container = container_name, "the session's container remains, so its ID range stays held");
            return;
        }
        Err(e) => {
            tracing::warn!(%session_id, container = container_name, "cannot tell whether the session's container remains, so its ID range stays held: {e}");
            return;
        }
    }
    let users = std::sync::Arc::clone(&state.driver.users);
    let holder = crate::runtime::id_ranges::Holder::shell(session_id.to_string());
    if let Err(e) = state
        .db
        .call(move |db| crate::runtime::id_ranges::release(db, &*users, &holder))
    {
        tracing::warn!(%session_id, "cannot release the session's ID range: {e}");
    }
}

/// Remove a session's pod network and its mount translations, and free its
/// prefix.
// spec: INFRA#pod-networks
// spec: INFRA#mount-endpoint-addressing
pub(super) async fn remove_session_network(state: &crate::oi::state::OiState, net_name: &str) {
    state
        .driver
        .session_mounts
        .remove_session_network(
            &*state.container_runtime,
            &*state.driver.data_plane,
            &state.db,
            net_name,
        )
        .await;
}
pub use volume_session::{VOLUME_SHELL_IMAGE, build_volume_shell_image};
