//! The Postgres methods for apps' databases: mapping, remapping and
//! unmapping them, and listing them.

use seedling_protocol::{
    error::{HandlerResult, OiError},
    names::{AppName, PostgresClusterName},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{cluster_name, existing, invalid, tuning};
use crate::{
    oi::{handler::RequestCtx, handler::definition::block_on, state::OiState},
    runtime::postgres::{
        clusters::ClusterRecord,
        databases::recorded as recorded_names,
        declarations::{self, Declared},
        mappings::{self, Mapping},
        readiness::{self, Placement},
        tuning::Connections,
    },
    system::types::{APP_LABEL, ContainerFilter, ContainerStatus, POSTGRES_DATABASES_LABEL},
};

/// What an operator is told where holding is asked of, until it is available.
const HOLDING_UNAVAILABLE: &str = "holding a database is not available yet";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MapParams {
    app: AppName,
    database: String,
    cluster: String,
    #[serde(default)]
    adopt: bool,
    #[serde(default)]
    held_database_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemapParams {
    app: AppName,
    database: String,
    cluster: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnmapParams {
    app: AppName,
    database: String,
}

// spec: PGM#requests
fn database_name(name: &str) -> Result<String, OiError> {
    crate::defs::validate_name(name)
        .map_err(|e| invalid(format!("invalid Postgres database name: {e}")))?;
    Ok(name.to_owned())
}

fn read_error(what: &str, e: impl std::fmt::Display) -> OiError {
    OiError::internal(format!("reading {what}: {e}"))
}

/// Whether `app` is registered. An app with a mapping cannot be deregistered,
/// so a mapping always belongs to a registered app, an uninstalled one
/// included.
// spec: PGM#requests
fn registered(state: &OiState, app: &AppName) -> Result<(), OiError> {
    if state.registry.read().is_registered(app.as_str()) {
        Ok(())
    } else {
        Err(OiError::not_found(format!("app not found: {app}")))
    }
}

/// What is recorded of `app`'s Postgres database, answering `not_found` where
/// nothing is.
// spec: PGM#requests
fn recorded(state: &OiState, app: &AppName, database: &str) -> Result<Declared, OiError> {
    let (a, d) = (app.clone(), database.to_owned());
    state
        .db
        .call(move |db| declarations::recorded_one(db, &a, &d))
        .map_err(|e| read_error("the database's record", e))?
        .ok_or_else(|| {
            OiError::not_found(format!(
                "app {app} has no Postgres database named {database}"
            ))
        })
}

fn mapping_of(state: &OiState, app: &AppName, database: &str) -> Result<Option<Mapping>, OiError> {
    let (a, d) = (app.clone(), database.to_owned());
    state
        .db
        .call(move |db| mappings::get(db, &a, &d))
        .map_err(|e| read_error("the database's mapping", e))
}

/// The running container of a pod of `app` that mounts `database`, by name.
///
/// The pod names its databases on its container, so a pod an action or a
/// shell started is found as one the definition names is. What cannot be told
/// is an error: a container that could not be looked at is not one that is
/// not running.
// spec: PGDA#removing-a-mapping
fn mounting_instance_active(
    state: &OiState,
    app: &AppName,
    database: &str,
) -> Result<Option<String>, String> {
    let containers = block_on(state.container_runtime.list(ContainerFilter {
        label: Some((APP_LABEL, app.as_str())),
        ..ContainerFilter::default()
    }))
    .map_err(|e| format!("listing the containers of {app}: {e}"))?;
    Ok(containers
        .into_iter()
        .filter(|c| !matches!(c.status, ContainerStatus::Created | ContainerStatus::Exited))
        .find(|c| {
            c.labels
                .get(POSTGRES_DATABASES_LABEL)
                .is_some_and(|names| names.split(',').any(|name| name == database))
        })
        .map(|c| c.name))
}

/// Refuse a change that would take a cluster below sustaining its databases'
/// connection minimums, `changes` being how each cluster's bounds move.
// spec: PGDA#mappings
fn admit(
    state: &OiState,
    changes: &[(&PostgresClusterName, Connections, Connections)],
) -> Result<(), OiError> {
    let before = tuning::inputs(state)?;
    let after = before.shifted(changes);
    // The clusters the change asks more of, which are refused whenever they
    // cannot sustain their databases' minimums afterwards: a cluster already
    // below them does not have to be taken further below for a mapping onto
    // it to be one it cannot sustain.
    let asking: Vec<&PostgresClusterName> = changes
        .iter()
        .filter(|(_, remove, add)| add.minimum > remove.minimum)
        .map(|(cluster, ..)| *cluster)
        .collect();
    tuning::refuse_shortfalls(tuning::host()?, &before, &after, &asking)
}

fn bounds(declared: &Declared) -> Connections {
    Connections {
        minimum: declared.connections.min,
        maximum: declared.connections.max,
    }
}

/// Refuse a change to `app`'s declarations that would take a cluster below
/// sustaining the connection minimums of the databases mapped to it, where
/// `declared` is what the change would leave declared.
// spec: PGDA#mappings
pub(crate) fn admit_declarations(
    state: &OiState,
    app: &AppName,
    declared: &declarations::Declarations,
) -> Result<(), OiError> {
    let (lookup, declared) = (app.clone(), declared.clone());
    let moves = state
        .db
        .call(move |db| -> rusqlite::Result<Vec<_>> {
            let mut moves = Vec::new();
            let recorded = declarations::recorded(db, &lookup)?;
            for mapping in mappings::of_app(db, &lookup)? {
                let old = recorded
                    .get(&mapping.database)
                    .filter(|d| d.declared)
                    .map(bounds)
                    .unwrap_or_default();
                let new = declared
                    .get(&mapping.database)
                    .map(bounds)
                    .unwrap_or_default();
                if old != new {
                    moves.push((mapping.cluster, old, new));
                }
            }
            Ok(moves)
        })
        .map_err(|e| read_error("the app's mappings", e))?;
    if moves.is_empty() {
        return Ok(());
    }
    let changes: Vec<_> = moves.iter().map(|(c, r, a)| (c, *r, *a)).collect();
    admit(state, &changes)
}

/// Refuse a mapping to `cluster` of a database declared as `declared`, where
/// the cluster runs an older major version than it needs.
// spec: PGDA#mappings
fn check_major(cluster: &ClusterRecord, declared: &Declared) -> Result<(), OiError> {
    if cluster.major < declared.min_major {
        return Err(invalid(format!(
            "cluster {} runs major version {}, and the database needs at least {}",
            cluster.name, cluster.major, declared.min_major
        )));
    }
    Ok(())
}

/// Refuse an adoption onto `cluster` unless it holds a database under the
/// recorded name.
// spec: PGDA#adoption-of-placed-databases
fn check_placed(state: &OiState, cluster: &ClusterRecord, dbname: &str) -> Result<(), OiError> {
    let sockets = state.driver.volume_store.postgres_socket_dir(&cluster.name);
    match block_on(readiness::placement(&sockets, dbname)) {
        Ok(Placement::Placed) => Ok(()),
        Ok(Placement::Absent) => Err(invalid(format!(
            "cluster {} holds no database named {dbname}, so there is nothing to adopt",
            cluster.name
        ))),
        // The check could not be made, which is not the request's fault.
        Err(e) => Err(OiError::internal(format!(
            "cluster {} could not be checked for a database named {dbname}: {e}",
            cluster.name
        ))),
    }
}

/// The recorded names, roles and declarations of `app`'s database, as
/// adoption works on them.
fn live_of(
    state: &OiState,
    app: &AppName,
    database: &str,
    declared: Declared,
) -> Result<readiness::Live, OiError> {
    let (a, d, cipher) = (
        app.clone(),
        database.to_owned(),
        std::sync::Arc::clone(&state.cipher),
    );
    state
        .db
        .call(move |db| readiness::build(db, &cipher, &a, &d, declared))
        .map_err(|e| read_error("the database's recorded names", e))?
        .ok_or_else(|| OiError::internal("the database has no recorded names"))
}

/// What recording a mapping came to.
enum Created {
    Mapped,
    AlreadyMapped,
    AppGone,
}

// spec: PGM#mapping-a-database
// spec: PGDA#mappings
pub(crate) fn map_database(state: &OiState, params: MapParams, ctx: &RequestCtx) -> HandlerResult {
    let database = database_name(&params.database)?;
    let cluster_name = cluster_name(&params.cluster)?;
    if params.adopt && params.held_database_id.is_some() {
        return Err(invalid(
            "a mapping either adopts the database the cluster holds or restores a held one, not both",
        ));
    }
    registered(state, &params.app)?;
    recorded(state, &params.app, &database)?;
    let _ = existing(state, &cluster_name)?;
    if params.held_database_id.is_some() {
        return Err(invalid(format!(
            "restoring a held database is not available yet: {HOLDING_UNAVAILABLE}"
        )));
    }

    let lock = state.postgres_cluster_lock(&cluster_name);
    let _cluster = lock.lock();
    let _database = block_on(
        state
            .driver
            .postgres_databases
            .hold_for_change(&params.app, &database),
    );
    let record = existing(state, &cluster_name)?;
    // Read under the locks, so that a change to the declarations that was
    // admitted before this mapping existed is the one it is admitted against.
    let declared = recorded(state, &params.app, &database)?;

    if mapping_of(state, &params.app, &database)?.is_some() {
        return Err(invalid(format!(
            "Postgres database {database} of app {} already has a mapping",
            params.app
        )));
    }
    if !declared.declared {
        return Err(invalid(format!(
            "app {}'s definition does not declare a Postgres database named {database}",
            params.app
        )));
    }
    check_major(&record, &declared)?;

    let live = live_of(state, &params.app, &database, declared.clone())?;
    // A cluster connect, which the cluster's own lock is enough to keep the
    // answer of, so it is made before the tuning hold is taken.
    if params.adopt {
        check_placed(state, &record, &live.dbname)?;
    }

    let (app, db_name, cluster, adopt) = (
        params.app.clone(),
        database.clone(),
        cluster_name.clone(),
        params.adopt,
    );
    let wanted: Vec<Option<String>> = live.roles.iter().map(|r| r.declared.clone()).collect();
    // spec: PGDA#mappings
    // The tuning hold covers the admission and the write it admits, which are
    // one indivisible step, and nothing else: it is what every app's
    // definition and parameter changes wait on, so the adoption's own cluster
    // work is left outside it.
    let created = {
        let _changes = state.driver.postgres_tuner.hold_changes();
        admit(
            state,
            &[(&cluster_name, Connections::default(), bounds(&declared))],
        )?;
        state
            .db
            .call(move |db| {
                db.atomically(|db| {
                    // Deregistering the app takes its hold and mapping does not,
                    // so the declaration is checked in the transaction that
                    // writes the mapping.
                    if declarations::recorded_one(db, &app, &db_name)?.is_none() {
                        return Ok(Created::AppGone);
                    }
                    if !mappings::insert(db, &app, &db_name, &cluster, adopt)? {
                        return Ok(Created::AlreadyMapped);
                    }
                    if adopt {
                        mappings::record_objects(db, &app, &db_name, &wanted)?;
                    }
                    Ok(Created::Mapped)
                })
            })
            .map_err(|e| OiError::internal(format!("recording the mapping: {e}")))?
    };
    match created {
        Created::Mapped => {}
        Created::AlreadyMapped => {
            return Err(invalid(format!(
                "Postgres database {database} of app {} already has a mapping",
                params.app
            )));
        }
        Created::AppGone => {
            return Err(OiError::not_found(format!(
                "app {} has no Postgres database named {database}",
                params.app
            )));
        }
    }

    if params.adopt {
        let sockets = state.driver.volume_store.postgres_socket_dir(&record.name);
        match block_on(readiness::adopt(&sockets, &record, &state.db, &live)) {
            Ok(()) => {}
            // spec: PGDA#adoption-of-placed-databases
            // Nothing was taken over, so the mapping goes and the database is
            // left as the operator had it.
            Err(readiness::NotAdopted::Untouched(reason)) => {
                let (app, db_name) = (params.app.clone(), database.clone());
                if let Err(undo) = state
                    .db
                    .call(move |db| db.atomically(|db| mappings::remove(db, &app, &db_name)))
                {
                    tracing::error!(app = %params.app, %database, "removing a mapping whose adoption failed: {undo}");
                }
                return Err(OiError::internal(format!(
                    "adopting the database on cluster {} failed, so it is not mapped: {reason}",
                    record.name
                )));
            }
            // spec: PGDA#adoption-of-placed-databases
            // The database and its roles are the runtime's by now, so the
            // mapping stands and what is left of the takeover is the
            // readiness pass's, which reports it as not ready meanwhile.
            Err(readiness::NotAdopted::TakenOver(reason)) => {
                tracing::warn!(
                    app = %params.app,
                    %database,
                    cluster = %record.name,
                    "the database was taken over and is not ready: {reason}"
                );
            }
        }
    }

    tracing::info!(app = %params.app, %database, cluster = %cluster_name, adopted = params.adopt, "mapped a Postgres database");
    // spec: PGDA#mappings
    ctx.events
        .postgres_database_mapped(&params.app, &database, &cluster_name, params.adopt, None);
    state.tick_notify.notify_one();
    Ok(json!({ "mapped": true }))
}

/// Whether the cluster holds anything of `live` under its recorded names,
/// answering with why where that is not something an unmapping or a remapping
/// can go on from until holding is available.
// spec: PGDA#removing-a-mapping
fn refuse_while_held(
    state: &OiState,
    cluster: &PostgresClusterName,
    live: &readiness::Live,
    what: &str,
) -> Result<(), OiError> {
    let sockets = state.driver.volume_store.postgres_socket_dir(cluster);
    match block_on(readiness::held_of(&sockets, live)) {
        Ok(None) => Ok(()),
        Ok(Some(held)) => Err(invalid(format!(
            "cluster {cluster} holds {held}, which {what} would have to hold, \
             and {HOLDING_UNAVAILABLE}"
        ))),
        // The check could not be made, which is not the request's fault.
        Err(e) => Err(OiError::internal(format!(
            "what cluster {cluster} holds of Postgres database {} could not be determined, \
             which {what} needs to know before holding it: {e}",
            live.database
        ))),
    }
}

fn require_idle(state: &OiState, app: &AppName, database: &str) -> Result<(), OiError> {
    match mounting_instance_active(state, app, database) {
        Ok(None) => Ok(()),
        Ok(Some(instance)) => Err(invalid(format!(
            "instance {instance} of a pod that mounts Postgres database {database} is running"
        ))),
        // The check could not be made, which is not the request's fault.
        Err(e) => Err(OiError::internal(format!(
            "whether an instance that mounts Postgres database {database} is running could not be \
             determined: {e}"
        ))),
    }
}

// spec: PGM#unmapping-a-database
// spec: PGDA#removing-a-mapping
pub(crate) fn unmap_database(
    state: &OiState,
    params: UnmapParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let database = database_name(&params.database)?;
    registered(state, &params.app)?;
    let mapping = mapping_of(state, &params.app, &database)?.ok_or_else(|| {
        OiError::not_found(format!(
            "Postgres database {database} of app {} has no mapping",
            params.app
        ))
    })?;
    let lock = state.postgres_cluster_lock(&mapping.cluster);
    let _cluster = lock.lock();
    let _database = block_on(
        state
            .driver
            .postgres_databases
            .hold_for_change(&params.app, &database),
    );
    let mapping = mapping_of(state, &params.app, &database)?.ok_or_else(|| {
        OiError::not_found(format!(
            "Postgres database {database} of app {} has no mapping",
            params.app
        ))
    })?;
    require_idle(state, &params.app, &database)?;
    let live = live_of(
        state,
        &params.app,
        &database,
        recorded(state, &params.app, &database)?,
    )?;
    refuse_while_held(state, &mapping.cluster, &live, "unmapping")?;

    let (app, db_name) = (params.app.clone(), database.clone());
    state
        .db
        .call(move |db| db.atomically(|db| mappings::remove(db, &app, &db_name)))
        .map_err(|e| OiError::internal(format!("removing the mapping: {e}")))?;

    tracing::info!(app = %params.app, %database, cluster = %mapping.cluster, "unmapped a Postgres database");
    ctx.events
        .postgres_database_unmapped(&params.app, &database, &mapping.cluster, None);
    state.tick_notify.notify_one();
    Ok(json!({ "unmapped": true, "held_database_id": Value::Null }))
}

// spec: PGM#remapping-a-database
// spec: PGDA#remapping
pub(crate) fn remap_database(
    state: &OiState,
    params: RemapParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let database = database_name(&params.database)?;
    let target_name = cluster_name(&params.cluster)?;
    registered(state, &params.app)?;
    recorded(state, &params.app, &database)?;
    let mapping = mapping_of(state, &params.app, &database)?.ok_or_else(|| {
        OiError::not_found(format!(
            "Postgres database {database} of app {} has no mapping",
            params.app
        ))
    })?;
    let _ = existing(state, &target_name)?;
    if mapping.cluster == target_name {
        return Err(invalid(format!(
            "Postgres database {database} is already mapped to cluster {target_name}"
        )));
    }

    // Both clusters' locks, in name order, so two remaps in opposite
    // directions cannot each wait on the other.
    let (first, second) = if mapping.cluster < target_name {
        (&mapping.cluster, &target_name)
    } else {
        (&target_name, &mapping.cluster)
    };
    let first_lock = state.postgres_cluster_lock(first);
    let _first = first_lock.lock();
    let second_lock = state.postgres_cluster_lock(second);
    let _second = second_lock.lock();
    let _database = block_on(
        state
            .driver
            .postgres_databases
            .hold_for_change(&params.app, &database),
    );
    let target = existing(state, &target_name)?;
    let declared = recorded(state, &params.app, &database)?;
    let mapping = mapping_of(state, &params.app, &database)?.ok_or_else(|| {
        OiError::not_found(format!(
            "Postgres database {database} of app {} has no mapping",
            params.app
        ))
    })?;

    require_idle(state, &params.app, &database)?;
    check_major(&target, &declared)?;
    let moved = if declared.declared {
        bounds(&declared)
    } else {
        Connections::default()
    };

    let live = live_of(state, &params.app, &database, declared)?;
    check_placed(state, &target, &live.dbname)?;
    refuse_while_held(state, &mapping.cluster, &live, "remapping")?;

    let wanted: Vec<Option<String>> = live.roles.iter().map(|r| r.declared.clone()).collect();
    let (app, db_name, to) = (params.app.clone(), database.clone(), target_name.clone());
    // spec: PGDA#mappings
    // As for a mapping: the hold is taken for the admission and the write it
    // admits, and the adoption that follows runs without it.
    let changed = {
        let _changes = state.driver.postgres_tuner.hold_changes();
        admit(
            state,
            &[
                (&mapping.cluster, moved, Connections::default()),
                (&target_name, Connections::default(), moved),
            ],
        )?;
        state
            .db
            .call(move |db| {
                db.atomically(|db| {
                    // A remapping adopts the database on the target cluster.
                    if !mappings::move_to(db, &app, &db_name, &to, true)? {
                        return Ok(false);
                    }
                    mappings::forget_objects(db, &app, &db_name)?;
                    mappings::record_objects(db, &app, &db_name, &wanted)?;
                    Ok(true)
                })
            })
            .map_err(|e| OiError::internal(format!("recording the new mapping: {e}")))?
    };
    if !changed {
        return Err(OiError::not_found(format!(
            "Postgres database {database} of app {} has no mapping",
            params.app
        )));
    }

    let sockets = state.driver.volume_store.postgres_socket_dir(&target.name);
    match block_on(readiness::adopt(&sockets, &target, &state.db, &live)) {
        Ok(()) => {}
        // spec: PGDA#adoption-of-placed-databases
        // Nothing on the target was taken over, so the mapping goes back as
        // it was.
        Err(readiness::NotAdopted::Untouched(reason)) => {
            let (app, db_name, back, was_adopted) = (
                params.app.clone(),
                database.clone(),
                mapping.cluster.clone(),
                mapping.adopted,
            );
            let undone = state.db.call(move |db| {
                db.atomically(|db| {
                    mappings::move_to(db, &app, &db_name, &back, was_adopted)?;
                    Ok(())
                })
            });
            if let Err(undo) = undone {
                tracing::error!(app = %params.app, %database, "restoring a mapping whose remapping failed: {undo}");
            }
            return Err(OiError::internal(format!(
                "adopting the database on cluster {} failed, so it stays mapped to {}: {reason}",
                target.name, mapping.cluster
            )));
        }
        // spec: PGDA#adoption-of-placed-databases
        // The target's database is the runtime's by now, so moving the
        // mapping back would leave it taken over and managed by nothing.
        Err(readiness::NotAdopted::TakenOver(reason)) => {
            tracing::warn!(
                app = %params.app,
                %database,
                cluster = %target.name,
                "the database was taken over on the new cluster and is not ready: {reason}"
            );
        }
    }

    tracing::info!(app = %params.app, %database, from = %mapping.cluster, to = %target_name, "remapped a Postgres database");
    ctx.events.postgres_database_remapped(
        &params.app,
        &database,
        &target_name,
        &mapping.cluster,
        None,
    );
    state.tick_notify.notify_one();
    Ok(json!({ "remapped": true, "held_database_id": Value::Null }))
}

// spec: PGM#listing-databases
pub(crate) fn list_databases(state: &OiState) -> HandlerResult {
    let cipher = std::sync::Arc::clone(&state.cipher);
    let rows = state
        .db
        .call(move |db| -> rusqlite::Result<Vec<_>> {
            // Read in grouped queries and joined here, so the listing costs
            // the same few reads whatever it lists. Only the names are read
            // per app, since each app's are decrypted together.
            let declarations = declarations::all(db)?;
            let installed = readiness::installed_apps(db)?;
            let mappings: std::collections::BTreeMap<_, _> = mappings::list(db)?
                .into_iter()
                .map(|m| ((m.app.clone(), m.database.clone()), m))
                .collect();
            let mut keys: std::collections::BTreeSet<(AppName, String)> =
                declarations.keys().cloned().collect();
            keys.extend(mappings.keys().cloned());

            let mut out = Vec::new();
            let mut names = std::collections::BTreeMap::new();
            for (app, database) in keys {
                let declared = declarations.get(&(app.clone(), database.clone()));
                let live = match declared {
                    Some(declared) => {
                        if !names.contains_key(&app) {
                            names.insert(app.clone(), recorded_names(db, &cipher, &app)?);
                        }
                        readiness::build_from(&names[&app], &app, &database, declared.clone())
                    }
                    None => None,
                };
                out.push((
                    app.clone(),
                    database.clone(),
                    declared.cloned(),
                    mappings.get(&(app.clone(), database)).cloned(),
                    live,
                    installed.contains(&app),
                ));
            }
            Ok(out)
        })
        .map_err(|e| read_error("the Postgres databases' records", e))?;

    let mut result = Vec::new();
    for (app, database, declared, mapping, live, installed) in rows {
        let Some(declared) = declared else {
            return Err(OiError::internal(format!(
                "Postgres database {database} of app {app} has a mapping and no record of it"
            )));
        };
        let Some(live) = live else {
            return Err(OiError::internal(format!(
                "Postgres database {database} of app {app} has no recorded names"
            )));
        };
        let not_ready = if mapping.is_none() {
            Some("it is not mapped to a cluster".to_owned())
        } else if !declared.declared {
            Some("the app's definition no longer declares it".to_owned())
        } else if !installed {
            Some("the app is not installed".to_owned())
        } else {
            match state.driver.postgres_databases.standing(&app, &database) {
                Some(readiness::Standing::Ready) => None,
                Some(readiness::Standing::NotReady(reason)) => Some(reason),
                None => Some("it has not been checked yet".to_owned()),
            }
        };
        let roles: Vec<Value> = live
            .roles
            .iter()
            .filter(|role| role.declared.is_none() || !role.retired)
            .map(|role| json!({ "role": role.declared, "name": role.name }))
            .collect();
        result.push(json!({
            "app": app,
            "database": database,
            "declared": declared.declared,
            "cluster": mapping.as_ref().map(|m| m.cluster.to_string()),
            "dbname": live.dbname,
            "roles": roles,
            "extensions": declared.extensions,
            "min_major": declared.min_major,
            "ready": not_ready.is_none(),
            "not_ready": not_ready,
        }));
    }
    Ok(Value::Array(result))
}

#[cfg(test)]
mod tests;
