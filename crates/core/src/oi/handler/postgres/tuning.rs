//! The Postgres methods for a cluster's settings and the host's Postgres
//! budget, and the checks that a change leaves every cluster its connections.

use std::{collections::BTreeMap, time::Duration};

use seedling_protocol::{
    error::{HandlerResult, OiError},
    names::PostgresClusterName,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{block_on, cluster_name, existing, invalid};
use crate::{
    oi::{handler::RequestCtx, state::OiState},
    runtime::postgres::{
        clusters::ClusterRecord,
        image, probe, settings,
        state::ClusterState,
        tuner::{self, Inputs, Tuned},
        tuning::{self, HostResources, OperatorBudget},
    },
};

/// How long checking overrides against the cluster's PostgreSQL may take.
const CHECK_WAIT: Duration = Duration::from_secs(60);

/// The settings the runtime manages, which no override may name.
// spec: PGCL#overrides
const MANAGED: &[&str] = &[
    "listen_addresses",
    "port",
    "unix_socket_directories",
    "data_directory",
    "config_file",
    "hba_file",
    "ident_file",
    "password_encryption",
    "archive_mode",
    "archive_command",
    "archive_library",
    "restore_command",
    "extension_control_path",
    "dynamic_library_path",
    "allow_alter_system",
    "logging_collector",
    "log_destination",
    "superuser_reserved_connections",
    "reserved_connections",
    "wal_level",
    "max_wal_senders",
];

/// Whether the runtime manages the setting `name`.
// spec: PGCL#overrides
pub(crate) fn is_managed(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("ssl") || MANAGED.contains(&name.as_str())
}

/// The host's memory and processors, or an answer saying they cannot be read.
pub(crate) fn host() -> Result<HostResources, OiError> {
    tuner::host_resources()
        .ok_or_else(|| OiError::internal("the host's memory and processors cannot be read"))
}

/// The tuning inputs as recorded now.
pub(crate) fn inputs(state: &OiState) -> Result<Inputs, OiError> {
    state
        .db
        .call(Inputs::read)
        .map_err(|e| OiError::internal(format!("reading the clusters' tuning: {e}")))
}

/// Refuse a change from `before` to `after` that leaves a cluster short of its
/// connections, naming each.
// spec: PGCL#resource-parts
pub(crate) fn refuse_shortfalls(
    host: HostResources,
    before: &Inputs,
    after: &Inputs,
) -> Result<(), OiError> {
    let tuned = tuner::tune(host, after);
    let short = tuner::shortfalls(&tuner::tune(host, before), &tuned);
    if short.is_empty() {
        return Ok(());
    }
    let named: Vec<String> = short
        .iter()
        .map(|name| match tuned.get(name) {
            Some(t) => format!(
                "{name} (it could sustain {} connections, and its databases need {})",
                t.sustainable, t.connections.minimum
            ),
            None => name.to_string(),
        })
        .collect();
    Err(invalid(format!(
        "the change would leave too few connections for the databases of cluster {}",
        named.join(", ")
    )))
}

/// Refuse giving the cluster `name` the budget weight `weight`, where it would
/// leave a cluster short of its connections.
// spec: PGM#changing-a-cluster
pub(crate) fn check_weight(
    state: &OiState,
    name: &PostgresClusterName,
    weight: f64,
) -> Result<(), OiError> {
    let before = inputs(state)?;
    let mut after = before.clone();
    for cluster in &mut after.clusters {
        if cluster.name == *name {
            cluster.budget_weight = weight;
        }
    }
    refuse_shortfalls(host()?, &before, &after)
}

/// Refuse creating `record`, where it would leave another cluster short of its
/// connections.
// spec: PGM#creating-a-cluster
pub(crate) fn check_new(state: &OiState, record: &ClusterRecord) -> Result<(), OiError> {
    let before = inputs(state)?;
    let mut after = before.clone();
    after.clusters.push(record.clone());
    after.clusters.sort_by(|a, b| a.name.cmp(&b.name));
    refuse_shortfalls(host()?, &before, &after)
}

/// What waits for the cluster to restart, as the listing gives it, and
/// whether that is known.
// spec: PGM#listing-clusters
pub(crate) fn awaiting_restart(
    state: &OiState,
    name: &PostgresClusterName,
    cluster_state: ClusterState,
) -> (Value, bool) {
    match cluster_state {
        ClusterState::Running => {
            let socket = state.driver.volume_store.postgres_socket_dir(name);
            let settings = block_on(probe::pending_restart(&socket));
            let extensions = block_on(missing_extensions(state, name, &socket));
            match (settings, extensions) {
                (Ok(settings), Ok(extensions)) if settings.is_empty() && extensions.is_empty() => {
                    (Value::Null, true)
                }
                (Ok(settings), Ok(extensions)) => (
                    json!({ "settings": settings, "extensions": extensions }),
                    true,
                ),
                (Err(e), _) | (_, Err(e)) => {
                    tracing::debug!(cluster = %name, "reading what waits for a restart: {e}");
                    (Value::Null, false)
                }
            }
        }
        ClusterState::Unknown => (Value::Null, false),
        // A cluster that is not running reads its settings when it starts.
        ClusterState::Starting | ClusterState::Stopped | ClusterState::Failed => {
            (Value::Null, true)
        }
    }
}

/// The extensions the databases mapped to the running cluster `name` declare
/// that the cluster does not run, which wait for it to restart.
// spec: PGCL#extensions
async fn missing_extensions(
    state: &OiState,
    name: &PostgresClusterName,
    socket: &std::path::Path,
) -> Result<Vec<String>, String> {
    use crate::runtime::postgres::{admin::Session, declarations, mappings};

    let lookup = name.clone();
    let declared = state
        .db
        .call(
            move |db| -> rusqlite::Result<std::collections::BTreeSet<String>> {
                let mut out = std::collections::BTreeSet::new();
                for mapping in mappings::to_cluster(db, &lookup)? {
                    if let Some(d) =
                        declarations::recorded_one(db, &mapping.app, &mapping.database)?
                        && d.declared
                    {
                        out.extend(d.extensions);
                    }
                }
                Ok(out)
            },
        )
        .map_err(|e| format!("reading the extensions mapped databases declare: {e}"))?;
    if declared.is_empty() {
        return Ok(Vec::new());
    }
    let available: std::collections::BTreeSet<String> = Session::connect(socket, "postgres")
        .await?
        .available_extensions()
        .await?
        .into_iter()
        .collect();
    Ok(declared.difference(&available).cloned().collect())
}

/// Each cluster's tuning as it stands, for the listing, `None` where it
/// cannot be worked out.
pub(crate) fn tuned(inputs: &Inputs) -> Option<BTreeMap<PostgresClusterName, Tuned>> {
    tuner::host_resources().map(|host| tuner::tune(host, inputs))
}

/// The listing's `connections` for a cluster's tuning.
// spec: PGM#listing-clusters
pub(crate) fn connections(tuned: Option<&Tuned>) -> Value {
    match tuned {
        Some(t) => json!({
            "capacity": t.sustainable,
            "count": t.count,
            "minimum": t.connections.minimum,
        }),
        None => Value::Null,
    }
}

// ---------------------------------------------------------------------------
// /postgres/clusters/settings
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingsParams {
    name: String,
    #[serde(default)]
    set: BTreeMap<String, String>,
    #[serde(default)]
    unset: Vec<String>,
}

/// Refuse a setting name that cannot be an override.
// spec: PGM#overriding-settings
fn check_name(name: &str) -> Result<(), OiError> {
    if !tuning::is_setting_name(name) {
        return Err(invalid(format!("{name:?} is not a setting name")));
    }
    if is_managed(name) {
        return Err(invalid(format!(
            "{name} is managed by the runtime and cannot be overridden"
        )));
    }
    Ok(())
}

/// Have the cluster's PostgreSQL check the overrides in `set`.
// spec: PGCL#overrides
fn check_against_postgres(
    state: &OiState,
    record: &ClusterRecord,
    set: &BTreeMap<String, String>,
) -> Result<(), OiError> {
    let user = format!("{}:{}", record.uid, record.gid);
    let spec = image::check_spec(&record.base_image, &user, set);
    let container = spec.name.clone();
    let ran = block_on(tokio::time::timeout(
        CHECK_WAIT,
        state.container_runtime.run_to_completion(spec),
    ));
    let output = match ran {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => {
            return Err(OiError::internal(format!(
                "checking the overrides against the cluster's PostgreSQL: {e}"
            )));
        }
        Err(_) => {
            if let Err(e) = block_on(state.container_runtime.remove_container(&container, true)) {
                tracing::warn!(%container, "removing the override check container after it ran too long: {e}");
            }
            return Err(OiError::internal(format!(
                "checking the overrides against the cluster's PostgreSQL did not finish within {} seconds",
                CHECK_WAIT.as_secs()
            )));
        }
    };
    image::parse_check(&output).map_err(|refusal| {
        invalid(format!(
            "the cluster's PostgreSQL refuses the overrides: {refusal}"
        ))
    })
}

// spec: PGM#overriding-settings
pub(crate) fn change_settings(
    state: &OiState,
    params: SettingsParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let name = cluster_name(&params.name)?;
    if params.set.is_empty() && params.unset.is_empty() {
        return Err(invalid("the request changes nothing"));
    }
    for setting in params.set.keys() {
        if params.unset.contains(setting) {
            return Err(invalid(format!("{setting} is both set and unset")));
        }
        check_name(setting)?;
    }
    for (setting, value) in &params.set {
        if !tuning::is_setting_value(value) {
            return Err(invalid(format!(
                "the value for {setting} holds a control character"
            )));
        }
    }
    for setting in &params.unset {
        if !tuning::is_setting_name(setting) {
            return Err(invalid(format!("{setting:?} is not a setting name")));
        }
    }

    let cluster = state.postgres_cluster_lock(&name);
    let _cluster = cluster.lock();
    let _changes = state.driver.postgres_tuner.hold_changes();
    let record = existing(state, &name)?;

    if !params.set.is_empty() {
        // spec: PGCL#overrides
        // Removing an override needs no check, so only setting one waits for
        // the cluster to run.
        let crash_loops = super::crash_looping_apps(state);
        let observed = super::observe(state, &record, &crash_loops);
        if observed.state != ClusterState::Running {
            return Err(invalid(format!(
                "cluster {name} is {}, and an override is checked against the running cluster",
                observed.state.as_str()
            )));
        }
        // spec: PGCL#overrides
        if let Some(value) = params.set.get("max_connections") {
            let current = inputs(state)?;
            let declared = current.connections.get(&name).copied().unwrap_or_default();
            let lowest = tuning::lowest_max_connections(declared);
            match value.trim().parse::<u32>() {
                Ok(n) if n < lowest => {
                    return Err(invalid(format!(
                        "max_connections {n} is below the {lowest} the cluster's databases and \
                         the runtime's own connections need"
                    )));
                }
                _ => {}
            }
        }
        check_against_postgres(state, &record, &params.set)?;
    }

    let (name_owned, set, unset) = (name.clone(), params.set.clone(), params.unset.clone());
    state
        .db
        .call(move |db| {
            db.atomically(|db| settings::change_overrides(db, &name_owned, &set, &unset))
        })
        .map_err(|e| OiError::internal(format!("recording the overrides: {e}")))?;

    // spec: PGCL#applying-settings
    if let Err(e) = block_on(
        state
            .driver
            .postgres_tuner
            .apply(&state.db, &state.driver.volume_store),
    ) {
        tracing::error!(cluster = %name, "applying the cluster's overrides: {e}");
    }

    let mut changes = Map::new();
    for (setting, value) in &params.set {
        changes.insert(setting.clone(), json!(value));
    }
    for setting in &params.unset {
        changes.insert(setting.clone(), Value::Null);
    }
    // spec: PGCL#clusters
    ctx.events.postgres_cluster_updated(&name, changes);

    let crash_loops = super::crash_looping_apps(state);
    let observed = super::observe(state, &record, &crash_loops);
    let (awaiting, known) = awaiting_restart(state, &name, observed.state);
    Ok(json!({
        "updated": true,
        "awaiting_restart": awaiting,
        "awaiting_restart_known": known,
    }))
}

// ---------------------------------------------------------------------------
// /postgres/budget/get and /postgres/budget/set
// ---------------------------------------------------------------------------

// spec: PGM#reading-the-budget
pub(crate) fn get_budget(state: &OiState) -> HandlerResult {
    let host = host()?;
    let operator = state
        .db
        .call(settings::budget)
        .map_err(|e| OiError::internal(format!("reading the Postgres budget: {e}")))?;
    let budget = tuning::budget(host, operator);
    let default = tuning::default_budget(host);
    Ok(json!({
        "memory": budget.memory,
        "processors": budget.processors,
        "default_memory": default.memory,
        "default_processors": default.processors,
        "set": operator != OperatorBudget::default(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BudgetParams {
    #[serde(default, deserialize_with = "super::present")]
    memory: Option<Option<u64>>,
    #[serde(default, deserialize_with = "super::present")]
    processors: Option<Option<u32>>,
}

// spec: PGM#setting-the-budget
pub(crate) fn set_budget(state: &OiState, params: BudgetParams, ctx: &RequestCtx) -> HandlerResult {
    if params.memory.is_none() && params.processors.is_none() {
        return Err(invalid("the request changes nothing"));
    }
    if params.memory == Some(Some(0)) || params.processors == Some(Some(0)) {
        return Err(invalid(
            "the budget's memory and processors must be greater than 0",
        ));
    }
    let host = host()?;
    // spec: PGCL#resource-parts
    if let Some(Some(memory)) = params.memory
        && memory > host.memory
    {
        return Err(invalid(format!(
            "memory {memory} is more than the host's {} bytes",
            host.memory
        )));
    }
    if let Some(Some(processors)) = params.processors
        && processors > host.processors
    {
        return Err(invalid(format!(
            "processors {processors} is more than the host's {}",
            host.processors
        )));
    }

    let _changes = state.driver.postgres_tuner.hold_changes();
    let before = inputs(state)?;
    let mut after = before.clone();
    if let Some(memory) = params.memory {
        after.operator.memory = memory;
    }
    if let Some(processors) = params.processors {
        after.operator.processors = processors;
    }
    refuse_shortfalls(host, &before, &after)?;

    let operator = after.operator;
    state
        .db
        .call(move |db| settings::set_budget(db, operator))
        .map_err(|e| OiError::internal(format!("recording the Postgres budget: {e}")))?;

    let mut changes = Map::new();
    if let Some(memory) = params.memory {
        changes.insert("memory".to_owned(), json!(memory));
    }
    if let Some(processors) = params.processors {
        changes.insert("processors".to_owned(), json!(processors));
    }
    // spec: EVT#postgres-events
    ctx.events.postgres_budget_updated(changes);
    state.tick_notify.notify_one();
    Ok(json!({ "updated": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: PGCL#overrides
    #[test]
    fn the_managed_settings_are_refused_whatever_their_case() {
        for name in [
            "port",
            "SSL",
            "ssl_cert_file",
            "allow_alter_system",
            "Logging_Collector",
            "wal_level",
            "max_wal_senders",
            "superuser_reserved_connections",
        ] {
            assert!(is_managed(name), "{name}");
        }
        for name in ["work_mem", "max_connections", "shared_preload_libraries"] {
            assert!(!is_managed(name), "{name}");
        }
    }
}
