use std::collections::BTreeMap;
use std::sync::Arc;

use seedling_bundle::{Bundle, Declared};
use seedling_protocol::error::{ErrorCode, OiError};
use seedling_protocol::events::OperationTarget;
use seedling_protocol::names::{ActionName, AppName, ParamName};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    defs::resource::{Resource, ResourceKind},
    oi::{handler::RequestCtx, state::OiState},
    runtime::{
        AppPhase,
        allocations::{Allocations, RecordError, Recording},
        apps::{AppEntry, AppRegistry, AppStatus, status as app_status},
        definition::{Source, version},
        desired::{DynamicCreator, list_dynamic_resources_for_app},
        faults,
        health::{InstanceHealth, declares_healthcheck, read_health},
        history::{find_instances_for_group, read_lifecycle},
        identity::{InstanceId, InstanceVariant, ResourceInstance},
        priority::{self, AppPriority},
        restart_gens, restarts, scaling,
        scheduler::AppBlocker,
        stopped, transition_phase,
    },
};

use super::{
    HandlerResult,
    appdef_json::{
        action_entry_json, param_schema_entry_json, resource_static_json, scale_bounds_of,
        shell_entry_json,
    },
    definition::{self, DefinitionInput, Resolved},
    gates as gate_surface,
    params::ParamChanges,
};

#[derive(Deserialize)]
pub(crate) struct AppParams {
    pub app: AppName,
}

#[derive(Deserialize)]
pub(crate) struct CreateParams {
    pub app: AppName,
    #[serde(flatten)]
    pub definition: DefinitionInput,
}

#[derive(Deserialize)]
pub(crate) struct UpdateParams {
    pub app: AppName,
    #[serde(flatten)]
    pub definition: DefinitionInput,
    /// Parameter changes made alongside the definition.
    // spec: APPS#update
    #[serde(default)]
    pub params: Option<ParamChanges>,
}

#[derive(Deserialize)]
pub(crate) struct GetScriptParams {
    pub app: AppName,
    pub generation: Option<u64>,
}

#[derive(Deserialize)]
pub(crate) struct ListGenerationsParams {
    pub app: AppName,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub before: Option<u64>,
}

#[derive(Deserialize)]
pub(crate) struct PlanParams {
    pub app: AppName,
    #[serde(default)]
    pub proposed_script: Option<String>,
    #[serde(default)]
    pub proposed_bundle: Option<serde_json::Map<String, Value>>,
    #[serde(default)]
    pub proposed_reference: Option<String>,
    #[serde(default, deserialize_with = "super::params::proposed_changes")]
    pub proposed_params: Option<ParamChanges>,
    // spec: PRM#change-planning
    #[serde(default)]
    pub discover_images: bool,
}

#[derive(Deserialize)]
pub(crate) struct ScaleParams {
    pub app: AppName,
    pub deployment: String,
    pub scale: u16,
}

#[derive(Deserialize)]
pub(crate) struct PriorityParams {
    pub app: AppName,
    pub priority: String,
}

#[derive(Deserialize)]
pub(crate) struct RestartParams {
    pub app: AppName,
    pub deployment: String,
}

#[derive(Deserialize)]
pub(crate) struct ResourceStopParams {
    pub app: AppName,
    pub kind: String,
    pub name: String,
}

/// The refusal of a request to `doing` an app that `blocker` holds, naming the
/// holder and what the operator can do about it.
// spec: WIRE#error-codes
pub(crate) fn app_blocked(app: &str, doing: &str, blocker: &AppBlocker) -> OiError {
    let advice = match blocker {
        AppBlocker::Active(_) => "cancel it first via /apps/action/cancel",
        // Only the active operation can be cancelled.
        AppBlocker::Queued(_) => "wait for it to finish",
        AppBlocker::Change => "try again once it is applied",
    };
    OiError::new(
        ErrorCode::OperationInProgress,
        format!("cannot {doing} {app} while {blocker}; {advice}"),
    )
}

/// Extract the fields needed to persist an app entry without holding `&AppEntry`.
pub(crate) fn extract_persist_fields(
    entry: &crate::runtime::apps::AppEntry,
) -> (AppName, u64, bool, bool) {
    use crate::runtime::apps::AppPhase;
    let phase = entry.phase.lock();
    let installed = matches!(*phase, AppPhase::Installed | AppPhase::Uninstalling);
    let uninstalling = matches!(*phase, AppPhase::Uninstalling);
    (
        entry.name.clone(),
        entry.current_generation,
        installed,
        uninstalling,
    )
}

/// Persist app row fields to the DB.
pub(crate) fn persist_app_fields(
    db: &crate::runtime::db::Db,
    name: &AppName,
    generation_n: u64,
    installed: bool,
    uninstalling: bool,
) -> rusqlite::Result<()> {
    db.conn.execute(
        // spec: INFRA#database
        "INSERT INTO registered_apps \
             (name, installed, uninstalling, current_generation) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(name) DO UPDATE SET \
             installed = excluded.installed, \
             uninstalling = excluded.uninstalling, \
             current_generation = excluded.current_generation",
        rusqlite::params![
            name,
            installed as i64,
            uninstalling as i64,
            generation_n as i64,
        ],
    )?;
    Ok(())
}

/// Synchronise script-error and disallowed-registry faults for `entry` without
/// holding `&AppEntry` across the DB call boundary.
pub(crate) fn sync_fault_state(
    db: &crate::runtime::db::DbHandle,
    entry: &crate::runtime::apps::AppEntry,
) {
    use crate::defs::{container::image_registry, resource::Resource};
    let app_name = entry.name.clone();
    let script_error = entry.script_error.clone();
    let phase = entry.phase.lock().clone();
    let declarations_unknown = entry.declarations_unknown().is_some();
    let canopy_applications = entry.app.def.load().canopy_applications();
    let backups = entry.app.def.load().declared_backups();
    let used_registries: std::collections::BTreeSet<String> = {
        let def = entry.app.def.load();
        let mut regs = std::collections::BTreeSet::new();
        for resource in def.resources.values() {
            let image = match resource {
                Resource::Deployment(d) => {
                    let dd = d.def.lock();
                    let pod = dd.pod.lock();
                    pod.container.lock().image.clone()
                }
                Resource::Job(j) => {
                    let jd = j.def.lock();
                    let pod = jd.pod.lock();
                    pod.container.lock().image.clone()
                }
                _ => None,
            };
            if let Some(ref img) = image
                && let Some(reg) = image_registry(img)
            {
                regs.insert(reg.to_owned());
            }
        }
        regs
    };
    db.call(move |db| {
        // spec: CNR#canopy-applications-of-an-app
        // A definition that failed to evaluate says nothing of its
        // applications, and dropping them would take the app out of Canopy as
        // if it had none.
        if script_error.is_none()
            && let Err(e) = crate::runtime::canopy::store::sync_applications(
                db,
                app_name.as_str(),
                canopy_applications.as_ref(),
            )
        {
            tracing::error!(app = %app_name, "cannot record the app's Canopy applications: {e}");
        }
        // spec: BKP#app-backups
        // Nor does it say anything of its backups.
        if script_error.is_none()
            && let Err(e) = crate::runtime::backups::declared::sync(db, &app_name, &backups)
        {
            tracing::error!(app = %app_name, "cannot record the app's backups: {e}");
        }
        crate::runtime::apps::sync_script_error_fault(
            db,
            &app_name,
            script_error.as_ref().map(|(e, _)| e),
            &phase,
        );
        // spec: APPS#unreadable-records
        // Which images it runs is unknown, so none of them says a disallowed
        // registry has gone.
        if !declarations_unknown {
            crate::runtime::apps::sync_registries_of_app(db, &app_name, used_registries);
        }
    });
}

// spec: SCHED#schedule-records
fn sync_action_schedules(state: &OiState, app_name: &AppName) {
    let valid_pairs: Vec<(ActionName, String)> = {
        let reg = state.registry.read();
        let Some(entry) = reg.get(app_name.as_str()) else {
            return;
        };
        let def = entry.app.def.load();
        def.actions
            .values()
            .flat_map(|a| {
                a.schedules
                    .iter()
                    .map(|expr| (a.name.clone(), expr.clone()))
            })
            .collect()
    };

    let app_name_owned = app_name.clone();
    let valid_pairs_owned = valid_pairs.clone();
    state.db.call(move |db| {
        if let Err(e) = crate::runtime::db::prune_schedules(db, &app_name_owned, &valid_pairs_owned)
        {
            tracing::warn!(app = %app_name_owned, "failed to prune schedules: {e}");
        }
        if let Err(e) =
            crate::runtime::db::ensure_schedules(db, &app_name_owned, &valid_pairs_owned)
        {
            tracing::warn!(app = %app_name_owned, "failed to ensure schedules: {e}");
        }
        if let Err(e) = crate::runtime::schedules::clear_faults_of_unscheduled_actions(
            db,
            &app_name_owned,
            &valid_pairs_owned,
        ) {
            tracing::warn!(app = %app_name_owned, "failed to read faults: {e}");
        }
    });
}

// spec: APPS#description — fills in `last_fired_at` and `next_fire_at` on each
// action's `schedules` entries. Schedules whose cronexpr is no longer present
// in the AppDef are ignored (they will be pruned by `sync_action_schedules`).
fn enrich_action_schedules(
    state: &OiState,
    app: &AppName,
    actions_json: &mut [Value],
) -> Result<(), OiError> {
    let app_owned = app.clone();
    let rows = state
        .db
        .call(move |db| crate::runtime::db::list_schedules(db, &app_owned))
        .map_err(|e| {
            OiError::new(
                ErrorCode::Internal,
                format!("could not read the app's schedules: {e}"),
            )
        })?;
    if rows.is_empty() {
        return Ok(());
    }
    // A last fire time that cannot be parsed is state the server cannot read,
    // not a schedule that never fired.
    for row in &rows {
        if let Some(text) = &row.last_fired_at
            && text.parse::<jiff::Timestamp>().is_err()
        {
            return Err(OiError::new(
                ErrorCode::Internal,
                format!(
                    "the last fire time of a schedule of {} cannot be read",
                    row.action
                ),
            ));
        }
    }

    let now = jiff::Timestamp::now();
    let mut last_fired: std::collections::HashMap<(String, String), Option<String>> =
        std::collections::HashMap::new();
    for row in &rows {
        last_fired.insert(
            (row.action.to_string(), row.cronexpr.clone()),
            row.last_fired_at.clone(),
        );
    }

    for action in actions_json.iter_mut() {
        let Some(action_name) = action
            .get("name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
        else {
            continue;
        };
        let Some(schedules) = action.get_mut("schedules").and_then(|v| v.as_array_mut()) else {
            continue;
        };
        for schedule in schedules.iter_mut() {
            let Some(cronexpr) = schedule
                .get("cronexpr")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
            else {
                continue;
            };
            let last = last_fired
                .get(&(action_name.clone(), cronexpr.clone()))
                .cloned()
                .unwrap_or(None);
            let next = compute_next_fire(app, &action_name, &cronexpr, last.as_deref(), now);
            schedule["last_fired_at"] = match &last {
                Some(s) => Value::String(s.clone()),
                None => Value::Null,
            };
            schedule["next_fire_at"] = match next {
                Some(ts) => Value::String(ts.to_string()),
                None => Value::Null,
            };
        }
    }
    Ok(())
}

fn compute_next_fire(
    app: &AppName,
    action_name: &str,
    cronexpr: &str,
    last_fired_at: Option<&str>,
    now: jiff::Timestamp,
) -> Option<jiff::Timestamp> {
    let action = ActionName::new(action_name).ok()?;
    let crontab = crate::defs::action::parse_cron_expr(cronexpr, app, &action).ok()?;
    let base_time = last_fired_at
        .and_then(|s| s.parse::<jiff::Timestamp>().ok())
        .unwrap_or(now);
    crate::defs::action::next_cron_fire(&crontab, base_time).ok()
}

pub(crate) fn validate_name(name: &str) -> Result<(), OiError> {
    if name.starts_with('_') {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            "name must not start with an underscore".to_string(),
        ));
    }
    // spec: BSL#names: ^[a-zA-Z][a-zA-Z0-9-]{1,60}[a-zA-Z0-9]$
    let ok = name.len() >= 3
        && name.len() <= 63
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.ends_with(|c: char| c.is_ascii_alphanumeric())
        && name[1..name.len() - 1]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    if ok {
        Ok(())
    } else {
        Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("invalid name '{name}': must match ^[a-zA-Z][a-zA-Z0-9-]{{1,60}}[a-zA-Z0-9]$"),
        ))
    }
}

// spec: APPS#listing
// spec: CTL#resource-stop
pub(crate) fn list_apps(state: &OiState) -> HandlerResult {
    // spec: CTL#app-priority
    // One read for every app's priority, rather than a round trip per app. A
    // failed read
    // is surfaced rather than defaulted: reporting every app as `normal` is
    // indistinguishable from nobody having set one, and would tell an operator
    // asking why their `high` app is being shed exactly the wrong thing.
    let priorities = state
        .db
        .call(priority::load_all_app_priorities)
        .map_err(|e| {
            OiError::new(
                ErrorCode::Internal,
                format!("could not read app priorities: {e}"),
            )
        })?;
    // spec: CTL#app-priority
    // A stored priority that is not a level is as unreadable as no read at all.
    if let Some((app, why)) = priorities
        .iter()
        .find_map(|(app, p)| p.as_ref().err().map(|e| (app, e)))
    {
        return Err(OiError::new(
            ErrorCode::Internal,
            format!("could not read the priority of {app}: {why}"),
        ));
    }
    // spec: APP#app-description
    let standings = app_status::standings(&state.registry, &state.scheduler, &state.db, |entry| {
        entry.app.def.load().description.clone()
    })
    .map_err(|e| {
        OiError::new(
            ErrorCode::Internal,
            format!("could not read the apps' standing: {e}"),
        )
    })?;
    let result: Vec<Value> = standings
        .into_iter()
        .map(|(name, standing, description)| {
            // spec: APPS#redacted-values
            let description = match description {
                Some(d) if super::params::current_sensitive(state, &name)?.found_in(&d) => None,
                d => d,
            };
            let mut obj = json!({
                "name": name,
                "status": standing.status.name(),
                "has_stopped_resources": standing.has_stopped,
                "fault_count": standing.fault_count,
                "priority": priorities
                    .get(&name)
                    .and_then(|p| p.as_ref().ok())
                    .copied()
                    .unwrap_or_default()
                    .as_str(),
                "description": description,
                "canopy_applications": canopy_applications_json(standing.applications.as_ref()),
            });
            if let AppStatus::Operating { operation } = &standing.status {
                match operation {
                    OperationTarget::Action(action) => obj["action_name"] = json!(action),
                    OperationTarget::Gate(gate) => obj["gate"] = json!(gate),
                }
            }
            Ok(obj)
        })
        .collect::<Result<_, OiError>>()?;
    Ok(json!(result))
}

// spec: APPS#listing
/// An app's Canopy applications as the listing and the description report
/// them: the app's own first, then the rest in ascending order of type, each
/// with its type and status. An app that does not rely on Canopy has none.
fn canopy_applications_json(applications: Option<&app_status::ApplicationStatuses>) -> Vec<Value> {
    applications
        .map(|applications| {
            applications
                .each()
                .map(|(canopy_type, _, status)| json!({ "type": canopy_type, "status": status.name() }))
                .collect()
        })
        .unwrap_or_default()
}

/// The app backups a definition declares, each with what it covers, ordered by
/// backup type.
// spec: APPS#description
fn backups_json(def: &crate::defs::app::AppDef) -> Vec<Value> {
    def.declared_backups()
        .into_iter()
        .map(|(backup_type, covered)| {
            json!({
                "type": backup_type,
                "volumes": covered.volumes,
                "external_volumes": covered.external_volumes,
            })
        })
        .collect()
}

// spec: APPS#description
pub(crate) fn describe_app(state: &OiState, params: AppParams) -> HandlerResult {
    let name = params.app.as_str();

    let active = app_status::active_operation(&state.scheduler);
    let reg = state.registry.read();
    let entry = reg
        .get(name)
        .ok_or_else(|| OiError::not_found(format!("app not found: {name}")))?;
    let generation = entry.current_generation;

    let app_status::Standing {
        status,
        applications: canopy_applications,
        ..
    } = app_status::standing(entry, active.as_ref(), &state.db).map_err(|e| {
        OiError::new(
            ErrorCode::Internal,
            format!("could not read the app's state to derive its status: {e}"),
        )
    })?;

    // Names come from AppDef; values come from the params table. A value in
    // secret storage is never returned: it is read only to match against, and
    // the listing keeps the names of the params that hold one.
    // spec: SEC#redaction
    let name_owned = params.app.clone();
    let cipher = Arc::clone(&state.cipher);
    let (plain_params, secret_params) = state
        .db
        .call(move |db| {
            Ok::<_, rusqlite::Error>((
                crate::runtime::apps::load_params_for_app(db, &name_owned)?,
                crate::runtime::apps::secret_params::load_secret_params_for_app(
                    db,
                    &cipher,
                    &name_owned,
                )?,
            ))
        })
        .map_err(|e| OiError::new(ErrorCode::Internal, format!("failed to read params: {e}")))?;
    // spec: SEC#matching
    // The app's sensitive values as they stand: what is stored now, under the
    // running definition, as `current_sensitive` reads them.
    let sensitive = {
        let mut stored = plain_params.clone();
        stored.extend(secret_params.iter().map(|(k, v)| (k.clone(), v.clone())));
        let (app, cipher, def) = (
            params.app.clone(),
            Arc::clone(&state.cipher),
            entry.app.def.load_full(),
        );
        state
            .db
            .call(move |db| {
                crate::runtime::apps::sensitive_values(db, &cipher, &app, &def, &stored)
            })
            .map_err(|e| {
                OiError::internal(format!("cannot read the app's sensitive values: {e}"))
            })?
    };
    let secret_param_names: std::collections::BTreeSet<String> =
        secret_params.into_keys().collect();

    // Fetch all active faults for this app once, then split by level.

    let name_owned = params.app.clone();
    let all_faults_for_app = state
        .db
        .call(move |db| faults::list_active_faults(db, Some(&name_owned)))
        .map_err(|e| {
            OiError::new(
                ErrorCode::Internal,
                format!("could not read the app's faults: {e}"),
            )
        })?;

    // spec: APPS#description — app-level faults from the DB.
    let app_faults_json: Vec<Value> = all_faults_for_app
        .iter()
        .filter(|f| f.resource_type.is_none())
        .map(|f| {
            json!({
                "id": f.id,
                "app": f.app,
                "resource_type": f.resource_type,
                "resource_name": f.resource_name,
                "instance_id": f.instance_id,
                "kind": f.kind,
                "timestamp": f.timestamp.to_string(),
                "description": f.description,
            })
        })
        .collect();

    // spec: CTL#resource-stop
    let stopped_set = {
        let name_owned = params.app.clone();
        state
            .db
            .call(move |db| stopped::load_stopped(db, &name_owned))
            .map_err(|e| {
                OiError::new(
                    ErrorCode::Internal,
                    format!("could not read the app's stopped resources: {e}"),
                )
            })?
    };

    let def = entry.app.def.load();

    // spec: APPS#gates
    let gate_standing = gate_surface::read(
        state,
        &params.app,
        &entry.app.def.load_full(),
        entry.script_error.as_ref().map(|(why, _)| why.to_string()),
        *entry.phase.lock() == AppPhase::Installed,
        stopped_set.clone(),
        entry
            .active_progress
            .read()
            .as_ref()
            .and_then(crate::runtime::OperationProgress::body_starts),
    )?;
    let running_gate = active
        .as_ref()
        .filter(|a| a.app == params.app)
        .and_then(|a| match &a.target {
            OperationTarget::Gate(gate) => Some(gate.clone()),
            OperationTarget::Action(_) => None,
        });
    let gates_json = gate_surface::gates_json(&def, &gate_standing, running_gate.as_ref());

    // spec: APPS#description
    // spec: APPS#parameters
    let params_json: Vec<Value> = def
        .params
        .iter()
        .map(|(k, schema)| {
            let mut obj = param_schema_entry_json(k.as_str(), schema);
            let is_set =
                plain_params.contains_key(k.as_str()) || secret_param_names.contains(k.as_str());
            // spec: APPS#parameters
            let value = if schema.is_secret() {
                Value::Null
            } else {
                plain_params
                    .get(k.as_str())
                    .filter(|v| !sensitive.found_in(v))
                    .map(|v| Value::String(v.clone()))
                    .unwrap_or(Value::Null)
            };
            obj["value"] = value;
            obj["is_set"] = json!(is_set);
            super::appdef_json::redact_definition_text(&mut obj, &sensitive);
            obj
        })
        .collect();

    // spec: APPS#description — params stored in the DB that the current script does
    // not reference; shown for operator awareness only.
    // spec: SEC#redaction
    // spec: APPS#unreadable-records
    // Which parameters the definition declares is unknown while a record it
    // needs could not be read, so no stored value is reported as one it does
    // not declare.
    let unknown_params_json: Vec<Value> = if entry.declarations_unknown().is_some() {
        Vec::new()
    } else {
        plain_params
            .iter()
            .map(|(k, v)| {
                if sensitive.found_in(v) {
                    (k, Value::Null)
                } else {
                    (k, Value::String(v.clone()))
                }
            })
            .chain(secret_param_names.iter().map(|k| (k, Value::Null)))
            .filter(|(k, _)| !def.params.contains_key(k.as_str()))
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .map(|(k, v)| json!({ "name": k, "value": v }))
            .collect()
    };

    // spec: APPS#description
    let mut actions_json: Vec<Value> = def.actions.values().map(action_entry_json).collect();
    for s in def.shells.values() {
        actions_json.push(shell_entry_json(s));
    }

    // spec: APPS#description — overlay live schedule timing onto each action's
    // `schedules` array. The bare entries from `action_entry_json` carry
    // `last_fired_at` and `next_fire_at` set to null; here we replace those
    // with the values stored in the schedule table and a freshly computed
    // next-fire timestamp.
    enrich_action_schedules(state, &params.app, &mut actions_json)?;

    // resources — with instance lifecycle state from DB observations.
    // Only query instances for Installed/Uninstalling apps; NotInstalled
    // apps have no live instances and stale DB records are misleading.
    let query_instances = matches!(
        status,
        AppStatus::Running
            | AppStatus::Degraded
            | AppStatus::Faulted
            | AppStatus::Operating { .. }
            | AppStatus::Installing
            | AppStatus::Uninstalling
    );
    // spec: APPS#description
    // Pre-render each resource's static declaration while we still hold the
    // def. The DB closure below only needs plain data (no locks) to augment
    // with instance state, faults, stopped flag, and current scale.
    struct ResourceInfo {
        held_by: Vec<String>,
        waiting_on: Option<Vec<Value>>,
        kind: ResourceKind,
        name_str: String,
        base_json: Value,
        scale_bounds: Option<(u16, u16)>,
        declares_healthcheck: bool,
        canopy_type: Option<String>,
    }
    let resource_infos: Vec<ResourceInfo> = def
        .resources
        .iter()
        .map(|(id, resource)| ResourceInfo {
            held_by: gate_surface::held_by(&gate_standing, id),
            waiting_on: gate_surface::waiting_on(&gate_standing, id),
            kind: id.kind,
            name_str: id.name.as_str().to_owned(),
            base_json: resource_static_json(id.kind, id.name.as_str(), resource, &def, &sensitive),
            scale_bounds: scale_bounds_of(resource),
            declares_healthcheck: declares_healthcheck(resource),
            // spec: APPS#resources
            // A resource declaring the app's own type belongs to its own
            // application.
            canopy_type: resource
                .canopy_type()
                .filter(|declared| def.canopy_type.as_ref() != Some(declared)),
        })
        .collect();

    let name_owned = params.app.clone();
    let all_faults_clone = all_faults_for_app.clone();
    let stopped_set_clone = stopped_set.clone();
    let mut resources_json: Vec<Value> = state
        .db
        .call(move |db| {
            // spec: APPS#description
            // Read the rate settings once per describe: every instance summary
            // reports its recent count over the same window.
            let restart_settings = restarts::settings(db)?;
            resource_infos
                .into_iter()
                .map(|info| {
                    let instances_json: Vec<Value> = if query_instances {
                        find_instances_for_group(db, &name_owned, info.kind, Some(&info.name_str))?
                            .iter()
                            .map(|inst| {
                                let (lifecycle, transition_time) = read_lifecycle(db, inst)?;
                                // spec: APPS#description
                                // Omitted entirely for an instance with no
                                // restart history, so a resource that has never
                                // restarted does not read as one that restarted
                                // zero times just now.
                                let restart_summary =
                                    restarts::summary(db, &inst.id.to_hex(), restart_settings)?;
                                Ok(json!({
                                    "id": inst.id.to_hex(),
                                    "display_name": inst.display_name,
                                    "lifecycle": format!("{lifecycle:?}"),
                                    "transition_time": transition_time.and_then(|t| {
                                        jiff::Timestamp::try_from(t).ok().map(|ts| ts.to_string())
                                    }),
                                    "restarts": restart_summary,
                                    "health": read_health(db, inst, info.declares_healthcheck)?
                                        .map(InstanceHealth::name),
                                }))
                            })
                            .collect::<rusqlite::Result<_>>()?
                    } else {
                        vec![]
                    };

                    let resource_type_str = info.kind.type_name();
                    let resource_faults: Vec<Value> = all_faults_clone
                        .iter()
                        .filter(|f| {
                            f.resource_type.as_deref() == Some(resource_type_str)
                                && f.resource_name.as_deref() == Some(&info.name_str)
                        })
                        .map(|f| {
                            json!({
                                "id": f.id,
                                "app": f.app,
                                "resource_type": f.resource_type,
                                "resource_name": f.resource_name,
                                "instance_id": f.instance_id,
                                "kind": f.kind,
                                "timestamp": f.timestamp.to_string(),
                                "description": f.description,
                            })
                        })
                        .collect();

                    let is_stopped =
                        stopped_set_clone.contains(&(info.kind, info.name_str.clone()));

                    let mut resource_obj = info.base_json;
                    resource_obj["instances"] = json!(instances_json);
                    resource_obj["faults"] = json!(resource_faults);
                    resource_obj["stopped"] = json!(is_stopped);
                    // spec: APPS#resources
                    resource_obj["canopy_type"] = json!(info.canopy_type);
                    // spec: APPS#resources
                    resource_obj["held_by"] = json!(info.held_by);
                    if let Some(waiting_on) = info.waiting_on {
                        resource_obj["waiting_on"] = json!(waiting_on);
                    }

                    // spec: CTL#scaling
                    if let Some((low, high)) = info.scale_bounds {
                        // spec: AUTO#unreadable-scale
                        // Null rather than the lower bound. The bounds come from
                        // the app definition and are known; what the operator
                        // chose within them is not, and reporting the floor would
                        // have someone who scaled up read it back as a scale-down
                        // that never happened.
                        let current = match scaling::effective_scale(
                            db,
                            &name_owned,
                            &info.name_str,
                            low,
                            high,
                        ) {
                            Ok(current) => json!(current),
                            Err(e) => {
                                tracing::warn!(
                                    app = %name_owned,
                                    deployment = %info.name_str,
                                    "could not read the scaling decision; reporting the current \
                                     scale as unavailable: {e}"
                                );
                                Value::Null
                            }
                        };
                        resource_obj["scale"] = json!({
                            "low": low,
                            "high": high,
                            "current": current,
                        });
                    }

                    Ok(resource_obj)
                })
                .collect::<rusqlite::Result<Vec<Value>>>()
        })
        .map_err(|e| {
            OiError::new(
                ErrorCode::Internal,
                format!("could not read the app's resource state: {e}"),
            )
        })?;

    super::appdef_json::redact_def_strings(&mut resources_json, &sensitive);
    for entry in &mut actions_json {
        super::appdef_json::redact_definition_text(entry, &sensitive);
    }

    // Dynamic resources (created inside action closures, not in AppDef).
    // Returned as a separate top-level field so consumers can choose whether
    // to merge them with `resources` or render them independently — anonymous
    // jobs from an in-flight action have a different lifecycle from declared
    // app resources and a UI may want to surface that distinction.
    let dynamic_resources_json: Vec<Value> = if query_instances {
        let name_owned = params.app.clone();
        let all_faults_clone2 = all_faults_for_app.clone();
        state
            .db
            .call(move |db| {
                let dyn_records = list_dynamic_resources_for_app(db, &name_owned)?;
                let mut out = Vec::new();
                for rec in dyn_records {
                    // spec: APPS#dynamic-resources
                    // A gate check's Job is the runtime's, not a closure's.
                    let (operation_id, session_id) = match rec.creator {
                        DynamicCreator::Operation => (Some(rec.operation_id.clone()), None),
                        DynamicCreator::ShellSession => (None, Some(rec.operation_id.clone())),
                        DynamicCreator::GateCheck => continue,
                    };
                    let Some(id) = InstanceId::from_hex(&rec.instance_id) else {
                        continue;
                    };
                    let Some(kind) = resource_kind_from_debug_str(&rec.kind) else {
                        continue;
                    };
                    let inst = ResourceInstance {
                        id,
                        app: rec.app.clone(),
                        kind,
                        name: rec.resource_name.clone(),
                        variant: InstanceVariant::Singleton,
                        display_name: rec.display_name.clone(),
                    };
                    let (lifecycle, transition_time) = read_lifecycle(db, &inst)?;
                    let kind_str = kind.type_name();
                    // Anonymous resources have no `resource_name`; fall back to
                    // the display_name so they have a stable identifier in the
                    // UI (e.g. `tamanu-central--abc12345`).
                    let display_name = rec
                        .resource_name
                        .as_deref()
                        .unwrap_or(&rec.display_name)
                        .to_owned();
                    let instance_faults: Vec<Value> = all_faults_clone2
                        .iter()
                        .filter(|f| f.instance_id.as_deref() == Some(&rec.instance_id))
                        .map(|f| {
                            json!({
                                "id": f.id,
                                "app": f.app,
                                "resource_type": f.resource_type,
                                "resource_name": f.resource_name,
                                "instance_id": f.instance_id,
                                "kind": f.kind,
                                "timestamp": f.timestamp.to_string(),
                                "description": f.description,
                            })
                        })
                        .collect();
                    out.push(json!({
                        "name": display_name,
                        "type": kind_str,
                        "anonymous": rec.resource_name.is_none(),
                        // spec: APPS#dynamic-resources
                        "operation_id": operation_id,
                        "session_id": session_id,
                        // spec: BSL#descriptions
                        "description": rec.description,
                        "instances": [{
                            "id": rec.instance_id,
                            "display_name": rec.display_name,
                            "lifecycle": format!("{lifecycle:?}"),
                            "transition_time": transition_time.and_then(|t| {
                                jiff::Timestamp::try_from(t).ok().map(|ts| ts.to_string())
                            }),
                        }],
                        "faults": instance_faults,
                    }));
                }
                Ok::<_, rusqlite::Error>(out)
            })
            .map_err(|e| {
                OiError::new(
                    ErrorCode::Internal,
                    format!("could not read the app's dynamic resources: {e}"),
                )
            })?
    } else {
        Vec::new()
    };

    // spec: CTL#resource-stop
    let stopped_resources_json: Vec<Value> = stopped_set
        .iter()
        .map(|(k, n)| json!({ "kind": k.type_name(), "name": n }))
        .collect();

    // spec: CTL#app-priority
    // Surfaced rather than defaulted, for the same reason as `/apps/list`.
    let app_priority = {
        let name_clone = params.app.clone();
        state
            .db
            .call(move |db| priority::effective_app_priority(db, &name_clone))
            .map_err(|e| {
                OiError::new(
                    ErrorCode::Internal,
                    format!("could not read app priority: {e}"),
                )
            })?
    };

    let mut dynamic_resources_json = dynamic_resources_json;
    for entry in &mut dynamic_resources_json {
        super::appdef_json::redact_definition_text(entry, &sensitive);
    }

    let mut desc = json!({
        "status": status.name(),
        "generation": generation,
        // spec: DEFN#provenance-reporting
        // spec: APPS#unreadable-records
        // Where the definition could not be read, the entry holds a stand-in
        // for one: reporting its content hash and its empty metadata would
        // describe the stand-in as the app's installed definition, under a
        // provenance nothing recorded.
        "definition": match entry.definition_unread() {
            Some(why) => json!({ "kind": "unreadable", "error": why.to_string() }),
            None => entry.source.to_json(&entry.bundle),
        },
        // spec: APPS#redacted-values
        "description": def.description.as_deref().filter(|d| !sensitive.found_in(d)),
        // spec: APPS#description
        "canopy_type": def.canopy_type,
        "canopy_applications": canopy_applications_json(canopy_applications.as_ref()),
        "priority": app_priority.as_str(),
        "faults": app_faults_json,
        "resources": resources_json,
        "dynamic_resources": dynamic_resources_json,
        "stopped_resources": stopped_resources_json,
        "params": params_json,
        // spec: APPS#description
        "awaiting_param": match &status {
            crate::runtime::apps::AppStatus::AwaitingParams { param } => Some(param.as_str()),
            _ => None,
        },
        "unknown_params": unknown_params_json,
        "actions": actions_json,
        "gates": gates_json,
        "backups": backups_json(&def),
    });

    // spec: APPS#current-operation
    // Surface the in-flight operation (action name, generation transition,
    // currently-blocking barrier) when the app is Operating, from the same
    // scheduler snapshot the status was derived from. An uninstall is driven
    // by the reconciler and has no operation to report.
    let reported_operation = active
        .as_ref()
        .filter(|a| a.app == params.app && matches!(&status, AppStatus::Operating { .. }));
    if let Some(op) = reported_operation {
        let op_id = &op.operation_id;
        // spec: APPS#current-operation
        // Surface the currently-blocking barrier (if any) so operators can
        // see elapsed time / deadline without tailing logs. Between replay
        // passes the unsatisfied barrier record sits in the action log
        // alongside its started_at_secs timestamp.
        let barrier_json = {
            let op_id_for_load = op_id.clone();
            let entries = state
                .db
                .call(move |db| crate::runtime::history::load_action_log(db, &op_id_for_load))
                .map_err(|e| {
                    OiError::new(
                        ErrorCode::Internal,
                        format!("could not read the running operation's log: {e}"),
                    )
                })?;
            entries
                .into_iter()
                .filter_map(|e| {
                    // spec: APPS#current-operation
                    // A call can hold several barriers; the one blocking it
                    // is whichever of them is still waiting.
                    let b = e.barriers.iter().find(|b| !b.satisfied)?;
                    let started_at = b.started_at_secs?;
                    Some((e.resources, b.required_state, b.deadline_secs, started_at))
                })
                .next()
                .map(|(resources, required_state, deadline_secs, started_at)| {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let elapsed_secs = now.saturating_sub(started_at);
                    let resources_json: Vec<Value> = resources
                        .iter()
                        .map(|r| Value::String(r.display_name.clone()))
                        .collect();
                    json!({
                        "resources": resources_json,
                        "required_state": format!("{required_state:?}"),
                        "deadline_secs": deadline_secs,
                        "elapsed_secs": elapsed_secs,
                    })
                })
                .unwrap_or(Value::Null)
        };

        let mut current = json!({
            "barrier": barrier_json,
            "generation": op.generation,
        });
        match &op.target {
            OperationTarget::Action(action) => current["action_name"] = json!(action),
            OperationTarget::Gate(gate) => current["gate"] = json!(gate),
        }
        desc["current_operation"] = current;
    }

    Ok(desc)
}

/// The current generation as the registry holds it, or `not_found`.
fn current_generation_of(state: &OiState, app: &AppName) -> Result<u64, OiError> {
    state
        .registry
        .read()
        .get(app.as_str())
        .map(|e| e.current_generation)
        .ok_or_else(|| OiError::not_found(format!("app not found: {app}")))
}

/// The definition active at `generation`, or at the current generation.
fn definition_for(
    state: &OiState,
    app: &AppName,
    generation: Option<u64>,
) -> Result<(u64, Arc<Bundle>, Source), OiError> {
    let current = current_generation_of(state, app)?;
    let gen_n = generation.unwrap_or(current);
    let app_owned = app.clone();
    let found = state
        .db
        .call(move |db| crate::runtime::apps::definition_at_generation(db, &app_owned, gen_n))
        .map_err(|e| {
            OiError::new(
                ErrorCode::Internal,
                format!("could not read definition: {e}"),
            )
        })?;
    let (bundle, source) = found
        .ok_or_else(|| OiError::not_found(format!("generation {gen_n} not found for app {app}")))?;
    Ok((gen_n, bundle, source))
}

// spec: APPS#definition-retrieval
pub(crate) fn get_app_script(state: &OiState, params: GetScriptParams) -> HandlerResult {
    let (generation, bundle, _) = definition_for(state, &params.app, params.generation)?;
    // spec: APPS#definition-retrieval
    let script = bundle.script().map_err(OiError::from)?;
    Ok(json!({
        "script": script.text(),
        "files": script.files().collect::<Vec<_>>(),
        "generation": generation,
    }))
}

// spec: APPS#definition-retrieval
pub(crate) fn get_app_bundle(state: &OiState, params: GetScriptParams) -> HandlerResult {
    let (generation, bundle, source) = definition_for(state, &params.app, params.generation)?;
    Ok(json!({
        "generation": generation,
        "provenance": source.to_json(&bundle),
        "bundle": bundle.to_wire(),
    }))
}

// spec: APPS#generation-history
pub(crate) fn list_generations(state: &OiState, params: ListGenerationsParams) -> HandlerResult {
    let name = params.app.as_str();
    {
        let reg = state.registry.read();
        if !reg.is_registered(name) {
            return Err(OiError::not_found(format!("app not found: {name}")));
        }
    }

    // Snapshot the live param schema once for redaction decisions, or `None`
    // where what the app declares is unknown, so that no parameter can be
    // told to be anything but secret.
    // spec: APPS#unreadable-records
    let live_params_schema = {
        let reg = state.registry.read();
        reg.get(name)
            .filter(|e| e.declarations_unknown().is_none())
            .map(|e| e.app.def.load().params.clone())
    };
    // spec: SEC#matching
    // An entry is matched against the sensitive values current now, not
    // those of when it was recorded.
    let sensitive = super::params::current_sensitive(state, &params.app)?;

    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let name_owned = params.app.clone();
    let before = params.before;
    let (entries, script_changed_for, definitions) = state
        .db
        .call(move |db| -> Result<_, crate::runtime::generations::Error> {
            use crate::runtime::generations::{self as gens, Kind};
            let entries = gens::list(db, &name_owned, before, limit)?;

            // Determine for each entry whether the script content changed relative to
            // the immediately preceding generation (informational, per APPS#generation-history).
            let mut script_changed_for: std::collections::BTreeMap<u64, bool> =
                std::collections::BTreeMap::new();
            // spec: APPS#generation-history — the provenance of each installed
            // definition, with the bundle-derived fields filled in.
            let mut definitions: std::collections::BTreeMap<u64, Value> =
                std::collections::BTreeMap::new();
            // Provenance needs the content hash, which the row carries, and
            // the bundle's declared requirement and metadata table, which are
            // one file; a page of 200 distinct definitions must not load 200
            // bundles.
            let mut declared: std::collections::HashMap<String, Declared> =
                std::collections::HashMap::new();
            for entry in &entries {
                let prior = if entry.generation > 1 {
                    gens::bundle_hash_at(db, &name_owned, entry.generation - 1).ok()
                } else {
                    None
                };
                let installs = matches!(entry.kind, Kind::Register | Kind::ScriptUpdate);
                let changed = installs || prior.as_deref() != Some(entry.bundle_hash.as_str());
                script_changed_for.insert(entry.generation, changed);
                if installs {
                    let bundle_declared = match declared.entry(entry.bundle_hash.clone()) {
                        std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::hash_map::Entry::Vacant(e) => {
                            e.insert(gens::bundle_declared(db, &entry.bundle_hash)?)
                        }
                    };
                    let source = entry
                        .provenance
                        .clone()
                        .unwrap_or_else(Source::unknown_push);
                    definitions.insert(
                        entry.generation,
                        source.to_json_with(
                            &entry.bundle_hash,
                            bundle_declared
                                .seedling_versions
                                .as_ref()
                                .map(|r| r.as_str()),
                            Some(&bundle_declared.metadata),
                        ),
                    );
                }
            }
            Ok((entries, script_changed_for, definitions))
        })
        .map_err(|e| OiError::new(ErrorCode::Internal, format!("db error: {e}")))?;

    let result: Vec<Value> = entries
        .into_iter()
        .map(|e| {
            let mut obj = serde_json::Map::new();
            obj.insert("generation".into(), json!(e.generation));
            obj.insert("timestamp".into(), json!(e.created_at));
            obj.insert("kind".into(), json!(e.kind.as_str()));
            if let Some(definition) = definitions.get(&e.generation) {
                obj.insert("definition".into(), definition.clone());
            }
            if !e.params.is_empty() {
                // spec: APPS#generation-history
                // spec: SEC#redaction
                let params: Vec<Value> = e
                    .params
                    .into_iter()
                    .map(|p| {
                        // spec: APPS#generation-history
                        let is_secret = live_params_schema.as_ref().is_none_or(|schema| {
                            schema.get(p.name.as_str()).is_some_and(|d| d.is_secret())
                        });
                        let mut entry = serde_json::Map::new();
                        entry.insert("name".into(), json!(p.name));
                        let holds_sensitive = [&p.previous_value, &p.new_value]
                            .into_iter()
                            .flatten()
                            .any(|v| sensitive.found_in(v));
                        if is_secret
                            || p.previous_value_redacted
                            || p.new_value_redacted
                            || holds_sensitive
                        {
                            entry.insert("redacted".into(), json!(true));
                        } else {
                            entry.insert(
                                "previous_value".into(),
                                p.previous_value.map_or(Value::Null, Value::String),
                            );
                            entry.insert(
                                "new_value".into(),
                                p.new_value.map_or(Value::Null, Value::String),
                            );
                        }
                        Value::Object(entry)
                    })
                    .collect();
                obj.insert("params".into(), Value::Array(params));
            }
            obj.insert(
                "script_changed".into(),
                json!(
                    script_changed_for
                        .get(&e.generation)
                        .copied()
                        .unwrap_or(false)
                ),
            );
            Value::Object(obj)
        })
        .collect();

    Ok(json!(result))
}

// spec: PRM#change-planning
pub(crate) fn dry_run_plan(state: &OiState, params: PlanParams, ctx: &RequestCtx) -> HandlerResult {
    let name = params.app.as_str();
    {
        let reg = state.registry.read();
        if !reg.is_registered(name) {
            return Err(OiError::not_found(format!("app not found: {name}")));
        }
    }

    let proposed_definition = DefinitionInput {
        script: params.proposed_script,
        bundle: params.proposed_bundle,
        reference: params.proposed_reference,
        origin: None,
    };

    // spec: PRM#change-planning
    // spec: APPS#unreadable-records
    // Without a proposed definition the plan evaluates the app's own, and
    // what stands in the registry for one that could not be read is not it.
    if proposed_definition.is_empty()
        && let Some(why) = state
            .registry
            .read()
            .get(name)
            .and_then(|e| e.definition_unread().map(ToString::to_string))
    {
        return Ok(json!({ "errors": [why] }));
    }

    // Empty input → empty diff.
    // spec: PRM#change-planning
    if proposed_definition.is_empty() && params.proposed_params.is_none() {
        // spec: PRM#change-planning
        // The evaluated definition is the current one, which fails to
        // evaluate while the app has a script error.
        let (current, script_error, installed) = {
            let reg = state.registry.read();
            let entry = reg.get(name).expect("confirmed registered");
            (
                entry.app.def.load_full(),
                entry.script_error.as_ref().map(|(why, _)| why.clone()),
                *entry.phase.lock() == AppPhase::Installed,
            )
        };
        // spec: PRM#change-planning
        if let Some(why) = script_error {
            return Ok(match why.awaited() {
                Some(param) => awaiting_plan(param, params.discover_images),
                None => json!({ "errors": [why.to_string()] }),
            });
        }
        let gates_would_run = if installed {
            gate_surface::would_run(state, &params.app, &current, None)?
        } else {
            Vec::new()
        };
        let mut result = json!({
            "diff": Vec::<Value>::new(),
            "gates_would_run": gates_would_run,
            "awaiting_param": null,
            "rejections": Vec::<Value>::new(),
            "errors": Vec::<String>::new(),
        });
        if params.discover_images {
            let (bundle, app) = {
                let reg = state.registry.read();
                let entry = reg.get(name).expect("confirmed registered");
                (Arc::clone(&entry.bundle), entry.app.clone())
            };
            result["images"] = planned_images(state, &params.app, &bundle, &app, &app);
        }
        return Ok(result);
    }

    // A proposed definition is refused on the same terms an update with it
    // would be, before anything is evaluated.
    let proposed_definition_given = !proposed_definition.is_empty();
    let proposed_bundle = if proposed_definition.is_empty() {
        let reg = state.registry.read();
        Arc::clone(&reg.get(name).expect("confirmed registered").bundle)
    } else {
        let Resolved { bundle, .. } = definition::resolve(state, proposed_definition, ctx)?;
        bundle.check_installable(&version::running())?;
        bundle
    };

    let name_owned = params.app.clone();
    let cipher = std::sync::Arc::clone(&state.cipher);
    let current_params = state
        .db
        .call(move |db| crate::runtime::apps::load_all_params_for_app(db, &cipher, &name_owned))
        .map_err(|e| OiError::internal(format!("db params: {e}")))?;

    // Build the proposed param map from current with the proposals overlaid.
    let proposed_supplied = match &params.proposed_params {
        Some(changes) => changes.proposed(&current_params),
        None => crate::runtime::apps::supplied_values(&current_params),
    };
    let proposed_param_map = crate::runtime::apps::canonical_values(&proposed_supplied);

    let seed = registered_seed(state, &params.app)?;
    // spec: PGDA#allocation
    // A plan's proposals go with the evaluation, which nothing adopts.
    let (proposed_app, evaluation) = crate::runtime::apps::evaluate_validated(
        &params.app,
        &proposed_bundle,
        &proposed_param_map,
        &proposed_supplied,
        &seed,
        allocations(state, &params.app)?,
        &state.script_limits,
    );
    if let Some(e) = &evaluation.failure
        && e.awaited().is_none()
    {
        return Ok(json!({ "errors": [e.to_string()] }));
    }
    // spec: PRM#validation
    // Planning parameter changes alone validates them as a parameter change
    // does, falling back to the last good evaluation.
    let (last_good, not_installed) = {
        let reg = state.registry.read();
        let entry = reg.get(name).expect("confirmed registered");
        (
            (!proposed_definition_given && !entry.provisional).then(|| {
                (
                    Arc::clone(&entry.app.bundle),
                    entry.app.stored.lock().clone(),
                )
            }),
            *entry.phase.lock() == AppPhase::NotInstalled,
        )
    };
    let rejections = super::params::rejections_of(
        state,
        &params.app,
        (&proposed_app, &evaluation),
        &proposed_supplied,
        last_good,
        &seed,
        not_installed,
    )?;
    // spec: PRM#change-planning
    if let Some(param) = evaluation.failure.as_ref().and_then(|e| e.awaited()) {
        let mut result = awaiting_plan(param, params.discover_images);
        result["rejections"] = Value::Array(rejections_json(rejections));
        return Ok(result);
    }
    let current_app = {
        let reg = state.registry.read();
        let entry = reg.get(name).expect("confirmed registered");
        // Clone the existing AppDef shape rather than re-evaluating; the
        // current AppDef is already the result of evaluating current_script
        // with current_params.
        entry.app.clone()
    };

    // spec: APPS#unreadable-records
    // What stands for the current definition declares nothing, and compared
    // with it every proposed resource would read as added.
    let uncompared = state
        .registry
        .read()
        .get(name)
        .and_then(|e| e.declarations_unknown().map(ToString::to_string));
    let cur_def = current_app.def.load();
    let prop_def = proposed_app.def.load();

    // spec: PRM#change-planning
    let installed = state
        .registry
        .read()
        .get(name)
        .is_some_and(|entry| *entry.phase.lock() == AppPhase::Installed);
    let gates_would_run = if installed {
        gate_surface::would_run(state, &params.app, &proposed_app.def.load_full(), None)?
    } else {
        Vec::new()
    };

    let mut diff: Vec<Value> = Vec::new();
    for id in prop_def.resources.keys() {
        if !cur_def.resources.contains_key(id) {
            diff.push(json!({
                "resource_type": id.kind.type_name(),
                "resource_name": id.name.as_str(),
                "change": "added",
            }));
        }
    }
    for (id, cur_resource) in &cur_def.resources {
        if let Some(prop_resource) = prop_def.resources.get(id) {
            // Both present — compare by `ResourceSummary` and only emit a
            // `modified` entry when fields actually differ.
            let cur_summary = cur_resource.summary(&cur_def);
            let prop_summary = prop_resource.summary(&prop_def);
            let fields = crate::defs::summary::diff_fields(&cur_summary, &prop_summary);
            if !fields.is_empty() {
                diff.push(json!({
                    "resource_type": id.kind.type_name(),
                    "resource_name": id.name.as_str(),
                    "change": "modified",
                    "fields": fields,
                }));
            }
        } else {
            diff.push(json!({
                "resource_type": id.kind.type_name(),
                "resource_name": id.name.as_str(),
                "change": "removed",
            }));
        }
    }

    let errors: Vec<String> = uncompared
        .map(|why| {
            diff.clear();
            format!("nothing was compared, as what the app declares is unknown: {why}")
        })
        .into_iter()
        .collect();

    let mut result = json!({
        "diff": diff,
        "gates_would_run": gates_would_run,
        "awaiting_param": null,
        "errors": errors,
        "rejections": rejections_json(rejections),
    });
    if params.discover_images {
        result["images"] = planned_images(
            state,
            &params.app,
            &proposed_bundle,
            &proposed_app,
            &current_app,
        );
    }
    Ok(result)
}

// spec: PRM#validation
fn rejections_json(rejections: Vec<crate::runtime::apps::Rejection>) -> Vec<Value> {
    rejections
        .into_iter()
        .map(|r| json!({ "name": r.name, "reason": r.reason }))
        .collect()
}

/// The plan of a definition that awaits `param`: no diff, since it declares
/// only what it reached, no gates, and no images to probe.
// spec: PRM#change-planning
fn awaiting_plan(param: &ParamName, discover_images: bool) -> Value {
    let mut result = json!({
        "diff": Vec::<Value>::new(),
        "gates_would_run": Vec::<String>::new(),
        "awaiting_param": param.as_str(),
        "rejections": Vec::<Value>::new(),
        "errors": Vec::<String>::new(),
    });
    if discover_images {
        result["images"] = Value::Null;
    }
    result
}

/// The images a planned definition's handlers might pull, probed in lenient
/// mode, or null where they could not be probed: the plan reports them
/// without being refused for it.
// spec: PRM#change-planning
fn planned_images(
    state: &OiState,
    name: &AppName,
    bundle: &Arc<Bundle>,
    app: &crate::defs::app::App,
    stored_app: &crate::defs::app::App,
) -> Value {
    super::images::probe_images(
        state,
        name,
        bundle,
        app,
        stored_app,
        Default::default(),
        true,
    )
    .unwrap_or_else(|e| {
        tracing::warn!(app = %name, "planned image discovery failed: {}", e.message);
        Value::Null
    })
}

// spec: APPS#registration
// spec: APPS#persistence
pub(crate) fn register_app(
    state: &OiState,
    params: CreateParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    check_registrable(state, &params.app)?;
    let resolved = definition::resolve(state, params.definition, ctx)?;
    register_resolved(state, &params.app, resolved, ctx)
}

/// The name checks that precede anything else about a registration.
pub(crate) fn check_registrable(state: &OiState, app: &AppName) -> Result<(), OiError> {
    let name = app.as_str();
    validate_name(name)?;

    // spec: PRIO#resource-control-groups
    // Creation only: a name the daemon claims is refused here, never on update
    // or delete, so an app registered before the reservation stays manageable.
    crate::reserved::check_app_name(app)
        .map_err(|e| OiError::new(ErrorCode::RequirementsInvalid, e.to_string()))?;

    let reg = state.registry.read();
    if reg.is_registered(name) {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("app already registered: {name}"),
        ));
    }
    Ok(())
}

/// The seed a registered app evaluates against.
// spec: SEC#app-seeds
pub(crate) fn registered_seed(
    state: &OiState,
    app: &AppName,
) -> Result<crate::runtime::seeds::AppSeed, OiError> {
    state
        .registry
        .read()
        .get(app.as_str())
        .map(|entry| entry.seed.clone())
        .ok_or_else(|| OiError::not_found(format!("app not found: {app}")))
}

/// The allocations for evaluating `app`'s definition, over what the runtime
/// has recorded.
// spec: PGDA#allocation
// spec: SVC#assigned-ports
pub(crate) fn allocations(state: &OiState, app: &AppName) -> Result<Allocations, OiError> {
    let (app, cipher) = (app.clone(), Arc::clone(&state.cipher));
    state
        .db
        .call(move |db| Allocations::recorded(db, &cipher, &app))
        .map_err(|e| OiError::internal(format!("reading what the app is allotted: {e}")))
}

/// The refusal of a commit that could not record what its evaluation
/// proposed, `context` naming what the commit was.
// spec: PGDA#allocation
pub(crate) fn commit_error(context: &str, e: RecordError) -> OiError {
    match e {
        // spec: PGDA#allocation
        // The change is refused as a whole, and the generation stays as it
        // was, since the commit that would have bumped it rolled back.
        RecordError::Taken { .. } => OiError::new(ErrorCode::RequirementsInvalid, e.to_string()),
        RecordError::Failed(e) => OiError::new(ErrorCode::Internal, format!("{context}: {e}")),
    }
}

/// Record a new registration's first definition run.
// spec: LIM#breakers
// A new registration has no breaker: deregistering under its name discarded
// any.
pub(crate) fn record_initial_run(
    state: &OiState,
    app_name: &AppName,
    bundle: &Bundle,
    app_seed: &crate::runtime::seeds::AppSeed,
    generation: u64,
    app: &crate::defs::app::App,
    error: Option<&crate::runtime::apps::ScriptError>,
) {
    let tracked = crate::runtime::apps::DefinitionRun::new(
        app_name,
        crate::runtime::breakers::Run::new(
            bundle.hash(),
            &BTreeMap::new(),
            Some(app_seed),
            &app.assigned_ports(),
            &state.script_limits,
        ),
        generation,
        &state.script_limits,
    );
    let (cipher, error, declared) = (
        Arc::clone(&state.cipher),
        error.cloned(),
        app.def.load_full(),
    );
    state.db.call(move |db| {
        tracked.record(
            db,
            &cipher,
            crate::runtime::breakers::Standing::Clear,
            error.as_ref(),
            &declared,
        );
    });
}

/// Register `app` from a definition already resolved from its source.
// spec: APPS#registration
pub(crate) fn register_resolved(
    state: &OiState,
    app_name: &AppName,
    resolved: Resolved,
    ctx: &RequestCtx,
) -> HandlerResult {
    let name = app_name.as_str();
    let Resolved { bundle, source } = resolved;
    // spec: DEFN#seedling-version-support
    bundle.check_installable(&version::running())?;

    // spec: APPS#registration — durable first, observable second. The rows all
    // commit or none do, and only then does the app appear in the registry,
    // so a failed persist leaves nothing for `/apps/list` to show, nothing
    // for a restart to silently drop (load_from_db skips generation-0 rows),
    // and nothing for a retried `/apps/create` to collide with.
    // spec: SEC#app-seeds — the seed is drawn before the first evaluation,
    // which derives from it, and committed with the registration.
    let seed = crate::runtime::seeds::Seed::draw()
        .map_err(|e| OiError::internal(format!("no seed could be drawn: {e:?}")))?;
    let app_seed = crate::runtime::seeds::AppSeed::Ready(seed.clone());
    // spec: PRM#validation — registration runs no validators: a newly
    // registered app has no set parameters.
    let (app, script_error) = crate::runtime::apps::evaluate(
        app_name,
        &bundle,
        &std::collections::BTreeMap::new(),
        &app_seed,
        allocations(state, app_name)?,
        &state.script_limits,
    );

    let name_owned = app_name.clone();
    let bundle_owned = Arc::clone(&bundle);
    let source_owned = source.clone();
    let cipher = Arc::clone(&state.cipher);
    let recording = Recording::of(&app, script_error.is_none());
    let generation = state
        .db
        .call(move |db| -> Result<u64, RecordError> {
            let tx = db.conn.unchecked_transaction()?;
            // The app row first, so the generation rows can FK against it.
            persist_app_fields(db, &name_owned, 0, false, false)?;
            crate::runtime::apps::seeds::store_app_seed(db, &cipher, &name_owned, &seed)?;
            // spec: GEN#generation-numbers — initial registration creates
            // generation 1.
            let generation = crate::runtime::generations::bump_register(
                db,
                &name_owned,
                &bundle_owned,
                &source_owned,
            )?;
            persist_app_fields(db, &name_owned, generation, false, false)?;
            // spec: PGDA#allocation
            // spec: PGDA#declarations
            recording.record(db, &cipher, &name_owned)?;
            tx.commit()?;
            Ok(generation)
        })
        .map_err(|e| commit_error("db persist", e))?;

    record_initial_run(
        state,
        app_name,
        &bundle,
        &app_seed,
        generation,
        &app,
        script_error.as_ref(),
    );

    state.registry.write().insert_registered(
        app_name.clone(),
        bundle,
        source,
        app,
        script_error,
        Arc::clone(&state.tick_notify),
        generation,
        app_seed,
    );

    {
        let reg = state.registry.read();
        if let Some(entry) = reg.get(name) {
            sync_fault_state(&state.db, entry);
        }
    }

    // spec: SCHED#schedule-records
    sync_action_schedules(state, app_name);

    tracing::info!(app = %name, generation, "registered app");
    ctx.events.app_registered(app_name, generation);
    Ok(json!({ "generation": generation }))
}

// spec: APPS#removal
pub(crate) fn deregister_app(
    state: &OiState,
    params: AppParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let name = params.app.as_str();

    {
        let reg = state.registry.read();
        if !reg.is_registered(name) {
            return Err(OiError::not_found(format!("app not found: {name}")));
        }
    }

    // spec: APPS#removal
    // Refused while an operation is active or queued for the app or a change
    // is being applied, and held until the removal is done, so neither can
    // begin on an app part-way gone.
    let _hold = crate::runtime::scheduler::AppHold::take_idle(&state.scheduler, &params.app)
        .map_err(|blocker| app_blocked(name, "remove", &blocker))?;

    // spec: APPS#removal
    // The teardown of a session or a gate check is driven through the app's
    // entry, and the records it has yet to tear down are spared only while the
    // entry holds its slot.
    if state
        .registry
        .read()
        .get(name)
        .is_some_and(AppEntry::has_dynamic_slots)
    {
        return Err(OiError::new(
            ErrorCode::OperationInProgress,
            format!(
                "a shell session or gate check is running on the app or still tearing down \
                 what it started; wait for it to finish: {name}"
            ),
        ));
    }

    // Reject if the app is not in the NotInstalled phase. The message
    // distinguishes the three non-removable phases so operators know whether
    // to wait (Installing, Uninstalling) or run a separate uninstall first
    // (Installed).
    {
        let reg = state.registry.read();
        if let Some(entry) = reg.get(name) {
            let phase = entry.phase.lock();
            match *phase {
                AppPhase::NotInstalled => {}
                AppPhase::Uninstalling => {
                    return Err(OiError::new(
                        ErrorCode::RequirementsInvalid,
                        format!("app is still uninstalling: {name}"),
                    ));
                }
                AppPhase::Installed => {
                    return Err(OiError::new(
                        ErrorCode::RequirementsInvalid,
                        format!("app is installed; call uninstall first: {name}"),
                    ));
                }
            }
            drop(phase);
        }
    }

    // spec: TRD#deregistration
    // Every piece of the app's state goes, or none does: a removal that left
    // some behind would hand it to the next app registered under this name.
    // What its Postgres databases left on their clusters is held first.
    let name_owned = params.app.clone();
    super::postgres::held::hold_all_and(state, &params.app, ctx, move |db| {
        discard_app_state(db, &name_owned)
    })?;

    // Remove from in-memory registry.
    state.registry.write().deregister(name);

    tracing::info!(app = %name, "deregistered app");
    ctx.events.app_deregistered(&params.app);
    Ok(json!({}))
}

/// Discard every piece of state the runtime holds under `name`, the app's
/// registration included. The caller makes it one indivisible step.
// spec: TRD#deregistration
pub(crate) fn discard_app_state(
    db: &crate::runtime::db::Db,
    name_owned: &AppName,
) -> rusqlite::Result<()> {
    AppRegistry::remove_app(db, name_owned)?;
    crate::runtime::apps::delete_app_params(db, name_owned)?;
    crate::runtime::apps::secret_params::delete_app_secret_params(db, name_owned)?;
    // spec: SEC#app-seeds
    crate::runtime::apps::seeds::delete_app_seed(db, name_owned)?;
    // spec: GEN#lineage
    crate::runtime::generations::delete_for_app(db, name_owned)?;
    // spec: CNR#applications
    crate::runtime::canopy::store::delete_app(db, name_owned.as_str())?;
    // spec: BKP#runs-outliving-their-app-backup
    crate::runtime::backups::declared::delete_app(db, name_owned)?;
    // spec: META#report-lifetime
    crate::runtime::metadata::check_reports::store::delete_app(db, name_owned.as_str())?;
    scaling::delete_scaling_decisions_for_app(db, name_owned)?;
    // spec: CTL#app-priority
    priority::delete_app_priority_for_app(db, name_owned)?;
    restart_gens::delete_restart_gens_for_app(db, name_owned)?;
    stopped::delete_stopped_for_app(db, name_owned)?;
    // spec: GC#unscheduled-instances
    // Once the app leaves the registry, the instance sweep can no
    // longer tell what it desires, so its rows go now or never.
    crate::runtime::history::delete_instances_for_app(db, name_owned)?;
    crate::runtime::db::delete_schedules_for_app(db, name_owned)?;
    // Left behind, these are inherited by the next app registered
    // under this name — and a volume mapping carries a target and
    // a read-only flag, so that app would come up already
    // mounting data an operator granted to a different one.
    crate::runtime::external_volume_mappings::delete_for_app(db, name_owned)?;
    crate::runtime::external_service_mappings::delete_for_app(db, name_owned)?;
    // spec: TRD#deregistration
    crate::runtime::postgres::mappings::delete_app(db, name_owned)?;
    // spec: PGDA#allocation
    // Left behind, an app registered later under this name would connect
    // with the names and passwords this one held.
    crate::runtime::allocations::delete_app(db, name_owned)?;
    // spec: LIM#breakers
    crate::runtime::breakers::discard_app(db, name_owned)?;
    // Last, because clearing announces itself: nothing after it
    // can roll back what the events have already said.
    crate::runtime::faults::clear_all_faults_for_app(db, name_owned)?;
    Ok(())
}

/// Refuse an install of `app` while a required parameter its current
/// definition declares has no value.
// spec: ACI#install
// spec: PARAM#required-parameters
fn required_refusal(state: &OiState, app: &AppName) -> Result<(), OiError> {
    let declared = state
        .registry
        .read()
        .get(app.as_str())
        .map(|entry| entry.app.def.load_full())
        .ok_or_else(|| OiError::not_found(format!("app not found: {app}")))?;
    // The values are read as stored now: the definition the registry holds
    // may have been evaluated with earlier ones.
    let stored = {
        let (name, cipher) = (app.clone(), Arc::clone(&state.cipher));
        state
            .db
            .call(move |db| crate::runtime::apps::load_all_params_for_app(db, &cipher, &name))
            .map_err(|e| OiError::internal(format!("could not read the app's parameters: {e}")))?
    };
    let unvalued = crate::runtime::apps::unvalued_required(&declared.params, |name| {
        stored.get(name).is_some_and(|v| !v.is_empty())
    });
    if unvalued.is_empty() {
        Ok(())
    } else {
        Err(validation_error(&unvalued))
    }
}

// spec: ACI#install
pub(crate) fn install_app(state: &OiState, params: AppParams, ctx: &RequestCtx) -> HandlerResult {
    let name = params.app.as_str();

    let phase_arc = {
        let reg = state.registry.read();
        let entry = reg
            .get(name)
            .ok_or_else(|| OiError::not_found(format!("app not found: {name}")))?;
        if !matches!(*entry.phase.lock(), AppPhase::NotInstalled) {
            return Err(already_installed(name));
        }
        install_refusal(&params.app, &entry.script_error)?;
        Arc::clone(&entry.phase)
    };

    let hold = match super::params::hold_for_change(state, &params.app) {
        Ok(hold) => hold,
        // spec: ACI#install
        // A required parameter with no value is refused ahead of a change
        // being applied.
        Err(e) => {
            required_refusal(state, &params.app)?;
            return Err(e);
        }
    };
    // The phase and the script error were read before the hold, so another
    // install, or a change that failed to evaluate, can have landed in between.
    if !matches!(*phase_arc.lock(), AppPhase::NotInstalled) {
        return Err(already_installed(name));
    }
    // spec: ACI#install
    match state.registry.read().get(name) {
        Some(entry) => install_refusal(&params.app, &entry.script_error)?,
        None => return Err(OiError::not_found(format!("app not found: {name}"))),
    }
    required_refusal(state, &params.app)?;

    // spec: ING#claims-across-apps
    // The install takes its place after every install before it, the app
    // becomes `Installed`, and an app with no gates is set up, in one durable
    // step: none is observable without the others.
    let name_owned = params.app.clone();
    // spec: GRUN#app-setup
    // An app that declares no gates is set up once it is installed.
    let declares_no_gates = state
        .registry
        .read()
        .get(name)
        .is_some_and(|entry| entry.app.def.load().gates.is_empty());
    let install_seq = state
        .db
        .call(move |db| {
            let seq = db.atomically(|db| {
                let seq = AppRegistry::record_install_completed(db, &name_owned)?;
                crate::runtime::apps::write_phase(db, &name_owned, &AppPhase::Installed)?;
                if declares_no_gates {
                    crate::runtime::gates::store::mark_set_up(db, &name_owned)?;
                }
                Ok(seq)
            })?;
            *phase_arc.lock() = AppPhase::Installed;
            Ok::<_, rusqlite::Error>(seq)
        })
        .map_err(|e| OiError::internal(format!("recording the install: {e}")))?;
    if let Some(entry) = state.registry.write().get_mut(name) {
        entry.install_seq = Some(install_seq);
    }
    drop(hold);

    // spec: EVT#event-types
    state.event_tx.app_phase_changed(
        &params.app,
        "installed",
        Some(Arc::clone(&ctx.events.actor)),
    );
    state.tick_notify.notify_one();

    tracing::info!(app = %name, "install accepted; app is now installed");
    Ok(json!({}))
}

/// The refusal of an install while the app's definition fails to evaluate,
/// other than by awaiting a parameter, which the required check refuses.
// spec: ACI#install
fn install_refusal(
    app: &AppName,
    script_error: &Option<(crate::runtime::apps::ScriptError, jiff::Timestamp)>,
) -> Result<(), OiError> {
    match script_error {
        Some((e, _)) if e.awaited().is_some() => Ok(()),
        _ => definition_refusal(app, script_error),
    }
}

fn already_installed(name: &str) -> OiError {
    OiError::new(
        ErrorCode::AlreadyInstalled,
        format!("app is already installed: {name}"),
    )
}

pub(crate) fn uninstall_app(state: &OiState, params: AppParams) -> HandlerResult {
    let name = params.app.as_str();

    let phase_arc = {
        let reg = state.registry.read();
        let entry = reg
            .get(name)
            .ok_or_else(|| OiError::not_found(format!("app not found: {name}")))?;
        match *entry.phase.lock() {
            AppPhase::Installed => {}
            AppPhase::NotInstalled | AppPhase::Uninstalling => {
                return Err(OiError::new(
                    ErrorCode::NotInstalled,
                    format!("app is not installed: {name}"),
                ));
            }
        }
        Arc::clone(&entry.phase)
    };

    // spec: TRD#uninstall-admission
    // Reaching here means the phase is `Installed`, which is also the phase an
    // app sits in while an action closure runs: the phase does not distinguish
    // an idle app from one mid-action. Ask the scheduler, which holds the
    // operations. Without this the reconciler starts tearing down the very
    // resources the closure is still driving. A gate run does not hold the
    // app: the runtime starts those itself, so waiting for none could wait
    // forever, and it is cancelled below instead.
    //
    // The lock is held across the phase transition below, not just the check,
    // because the transition is what the scheduler reads when it admits an
    // operation: holding it across both makes them one decision. Only the
    // transition is inside — every admission for every app waits behind this
    // lock, so the cleanup that follows, which admission never looks at, is
    // left outside it.
    let mut scheduled = state.scheduler.lock();
    if let Some(blocker) = scheduled.uninstall_blocker(&params.app) {
        // Named, because an operator told only that "an action is queued"
        // cannot tell what to cancel.
        return Err(app_blocked(name, "uninstall", &blocker));
    }
    // The phase was read and released before this lock, so a second uninstall
    // can have arrived in between. Both would otherwise transition, delete the
    // same rows again and wake the reconciler twice over one teardown.
    if !matches!(*phase_arc.lock(), AppPhase::Installed) {
        return Err(OiError::new(
            ErrorCode::NotInstalled,
            format!("app is not installed: {name}"),
        ));
    }

    // Persist the transition before waking the reconciler, and before the
    // scheduler lock goes, so no operation is admitted against the old phase.
    let name_owned = params.app.clone();
    state
        .db
        .call(move |db| transition_phase(&phase_arc, AppPhase::Uninstalling, db, &name_owned))
        .map_err(|e| OiError::internal(format!("recording the uninstall: {e}")))?;
    // spec: TRD#uninstall-admission
    // Only once the transition is recorded, so a refused uninstall leaves the
    // runs as they were. The cancel is not persisted as an operator's is: an
    // interrupted operation of an app that is not `Installed` is never
    // replayed. The reconciler holds the teardown until the run has ended.
    let withdrawn = scheduled.clear_gate_runs(&params.app);
    // spec: FWD#forward-lifetime
    // spec: SHL#session-end
    // The app has left `Installed`.
    state.end_sessions_of_app(name);
    // The app now reads `Uninstalling`, so an operation waiting on this lock
    // is refused by the scheduler's own gate.
    drop(scheduled);
    if let Some(withdrawn) = withdrawn {
        tracing::info!(app = %name, operation_id = %withdrawn.operation_id.0, "withdrawing the queued gate run of an app being uninstalled");
        let id = withdrawn.operation_id;
        state.db.call(move |db| {
            if let Err(e) = crate::runtime::history::clear_queued_operation(db, &id) {
                tracing::error!("cannot clear the withdrawn queued run: {e}");
            }
        });
    }

    // Keyed cleanup, outside the lock: none of it bears on what may be
    // admitted, and holding a node-wide lock across it stalls every app.
    let name_owned = params.app.clone();
    state.db.call(move |db| {
        // spec: CTL#scaling
        if let Err(e) = scaling::delete_scaling_decisions_for_app(db, &name_owned) {
            tracing::warn!(app = %name_owned, "failed to clear scaling decisions on uninstall: {e}");
        }
        // spec: CTL#app-priority
        if let Err(e) = priority::delete_app_priority_for_app(db, &name_owned) {
            tracing::warn!(app = %name_owned, "failed to clear app priority on uninstall: {e}");
        }
        if let Err(e) = restart_gens::delete_restart_gens_for_app(db, &name_owned) {
            tracing::warn!(app = %name_owned, "failed to clear restart generations on uninstall: {e}");
        }
        if let Err(e) = stopped::delete_stopped_for_app(db, &name_owned) {
            tracing::warn!(app = %name_owned, "failed to clear stopped resources on uninstall: {e}");
        }
    });

    // spec: EVT#event-types
    // Notify clients the app entered Uninstalling. The reconciler will emit a
    // second AppPhaseChanged(not_installed) once teardown completes.
    state
        .event_tx
        .app_phase_changed(&params.app, "uninstalling", None);

    // Wake the reconciler so it starts cleanup immediately.
    {
        let reg = state.registry.read();
        if let Some(entry) = reg.get(name) {
            entry.tick_notify.notify_one();
        }
    }

    tracing::info!(app = %name, "uninstall initiated");
    Ok(json!({}))
}

fn named_volumes(def: &crate::defs::app::AppDef) -> Vec<String> {
    def.resources
        .iter()
        .filter_map(|(id, resource)| match resource {
            Resource::Volume(v) if !v.def.lock().tmpfs => Some(id.name.as_str().to_owned()),
            _ => None,
        })
        .collect()
}

pub(crate) fn validation_error(rejections: &[crate::runtime::apps::Rejection]) -> OiError {
    // spec: PARAM#validators
    // spec: WIRE#error-codes
    // A validator that ran out of time neither accepted nor rejected its
    // value, so the request fails for that rather than for validation.
    let runaway: Vec<String> = rejections
        .iter()
        .filter(|r| r.runaway)
        .map(|r| format!("{}: {}", r.name, r.reason))
        .collect();
    if !runaway.is_empty() {
        return OiError::new(
            ErrorCode::EvaluationRunaway,
            format!("a validator ran out of time: {}", runaway.join("; ")),
        );
    }
    let detail: Vec<String> = rejections
        .iter()
        .map(|r| format!("{}: {}", r.name, r.reason))
        .collect();
    OiError::new(
        ErrorCode::ValidationFailed,
        format!("rejected by validation: {}", detail.join("; ")),
    )
}

/// The error a request fails with when an evaluation it made fails.
// spec: WIRE#error-codes
pub(crate) fn evaluation_error(context: &str, e: &crate::runtime::apps::ScriptError) -> OiError {
    use crate::runtime::apps::ScriptError;
    let code = match e {
        ScriptError::Failed { .. } | ScriptError::Awaiting { .. } => ErrorCode::ScriptError,
        ScriptError::Runaway(_) => ErrorCode::EvaluationRunaway,
        ScriptError::BreakerUnreadable(_) => ErrorCode::Internal,
    };
    OiError::new(code, format!("{context}{e}"))
}

/// The refusal of a request that needs the app's definition, while the app's
/// definition fails to evaluate.
// spec: ACI#invoking-an-action
// spec: ACI#install
pub(crate) fn definition_refusal(
    app: &AppName,
    script_error: &Option<(crate::runtime::apps::ScriptError, jiff::Timestamp)>,
) -> Result<(), OiError> {
    match script_error {
        Some((e, _)) => Err(evaluation_error(
            &format!("app's definition does not evaluate: {app}: "),
            e,
        )),
        None => Ok(()),
    }
}

// spec: APPS#update
pub(crate) fn update_app(
    state: &Arc<OiState>,
    params: UpdateParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let name = params.app.as_str();

    {
        let reg = state.registry.read();
        if !reg.is_registered(name) {
            return Err(OiError::not_found(format!("app not found: {name}")));
        }
    }

    // Hold the app against other changes and operation admission until this
    // change is applied.
    let _hold = super::params::hold_for_change(state, &params.app)?;

    // spec: APPS#update — everything up to the commit below is a check:
    // fetching, bundle rules, evaluation and validation all happen before
    // anything is stored, and every refusal returns with the database, the
    // registry and the fault store exactly as they were.
    let Resolved { bundle, source } = definition::resolve(state, params.definition, ctx)?;
    bundle.check_installable(&version::running())?;

    let (previous_generation, mut previous_named_volumes, provisional, not_installed) = {
        let reg = state.registry.read();
        let entry = reg.get(name).expect("confirmed registered");
        (
            entry.current_generation,
            named_volumes(&entry.app.def.load()),
            entry.provisional,
            *entry.phase.lock() == AppPhase::NotInstalled,
        )
    };
    // spec: ACTU#held-volumes
    // A definition that was not evaluated to the end, or not at all, does not
    // say which volumes the app has had; what is recorded of them does. Read
    // before anything is written, so that a failure refuses the request.
    if provisional {
        let app = params.app.clone();
        let recorded = state
            .db
            .call(move |db| crate::runtime::history::instances_for_app(db, &app))
            .map_err(|e| OiError::internal(format!("cannot read the app's volumes: {e}")))?;
        previous_named_volumes.extend(
            recorded
                .into_iter()
                .filter(|i| i.kind == ResourceKind::Volume)
                .filter_map(|i| i.name),
        );
        previous_named_volumes.sort();
        previous_named_volumes.dedup();
    }

    let current_params = super::params::load_current_values(state, &params.app)?;

    // spec: APPS#update — the parameter changes are carried in the same step
    // as the definition.
    let proposed_supplied = match &params.params {
        Some(changes) => changes.proposed(&current_params),
        None => crate::runtime::apps::supplied_values(&current_params),
    };
    let proposed = crate::runtime::apps::canonical_values(&proposed_supplied);
    let edits = match &params.params {
        Some(changes) => changes.edits(&current_params),
        None => Vec::new(),
    };

    // spec: PRM#validation — the validators are those of the new
    // definition, evaluated with the values the request would produce.
    let seed = registered_seed(state, &params.app)?;
    let (app, evaluation) = crate::runtime::apps::evaluate_validated(
        &params.app,
        &bundle,
        &proposed,
        &proposed_supplied,
        &seed,
        allocations(state, &params.app)?,
        &state.script_limits,
    );
    // spec: APPS#update
    // A definition awaiting a parameter does not fail to evaluate here: an app
    // that is not installed takes it, and validation rejects it for any other.
    if let Some(e) = &evaluation.failure
        && e.awaited().is_none()
    {
        return Err(evaluation_error("", e));
    }
    let rejections = super::params::rejections_of(
        state,
        &params.app,
        (&app, &evaluation),
        &proposed_supplied,
        None,
        &seed,
        not_installed,
    )?;
    if !rejections.is_empty() {
        return Err(validation_error(&rejections));
    }
    let script_error = evaluation.failure;
    // spec: PARAM#provisional-declarations
    // Nothing is derived from what a definition awaiting a parameter declared.
    let applied = script_error.is_none();

    // The new definition decides which changed parameters are secret.
    let secret: std::collections::BTreeMap<ParamName, bool> = {
        let def = app.def.load();
        edits
            .iter()
            .map(|e| {
                (
                    e.name.clone(),
                    def.params.get(&e.name).is_some_and(|d| d.is_secret()),
                )
            })
            .collect()
    };

    // spec: GEN#generation-numbers — the definition, the parameter change, and
    // the generation bump commit together or not at all.
    let name_owned = params.app.clone();
    let bundle_owned = Arc::clone(&bundle);
    let source_owned = source.clone();
    let cipher = Arc::clone(&state.cipher);
    let app_for_migration = app.clone();
    let declared: stopped::StoppedSet = app
        .def
        .load()
        .resources
        .keys()
        .map(|id| (id.kind, id.name.as_str().to_owned()))
        .collect();
    let recording = Recording::of(&app, applied);
    // spec: PGDA#mappings
    // Checked and committed under one hold of the tuning, so that the
    // connections the new declarations need are not taken by another change in
    // between.
    let changes = state.driver.postgres_tuner.hold_changes();
    if let Some(declared) = &recording.postgres.declarations {
        super::postgres::databases::admit_declarations(state, &params.app, declared)?;
    }
    let (generation, stored) = state
        .db
        .call(move |db| -> Result<_, RecordError> {
            let tx = db.conn.unchecked_transaction()?;
            // spec: SEC#generation-history — whether each value being replaced
            // is held in secret storage is read before anything is written,
            // since this update may be what stops the definition marking it
            // secret.
            let stored = super::params::store_edits(
                db,
                &cipher,
                &name_owned,
                edits,
                |name| secret[name],
                !applied,
            )?;
            let generation = {
                let records: Vec<_> = stored
                    .iter()
                    .map(super::params::StoredEdit::record)
                    .collect();
                crate::runtime::generations::bump_script_update(
                    db,
                    &name_owned,
                    &bundle_owned,
                    &source_owned,
                    (!records.is_empty()).then_some((records.as_slice(), cipher.as_ref())),
                )?
            };
            // spec: SEC#migration
            crate::runtime::apps::migrate_param_storage(
                db,
                &cipher,
                &name_owned,
                &app_for_migration,
                applied,
            );
            // spec: CTL#resource-stop
            stopped::discard_undeclared(db, &name_owned, &declared)?;
            // spec: PGDA#allocation
            // spec: PGDA#declarations
            recording.record(db, &cipher, &name_owned)?;
            tx.commit()?;
            Ok((generation, stored))
        })
        .map_err(|e| commit_error("db generation", e))?;
    drop(changes);

    // spec: LIM#breakers
    // The new definition is now the app's own, with the values it was
    // evaluated with, and that evaluation finished in time.
    {
        let run = crate::runtime::breakers::Run::new(
            bundle.hash(),
            &proposed,
            Some(&seed),
            &app.assigned_ports(),
            &state.script_limits,
        );
        let (name, cipher, declared) = (
            params.app.clone(),
            Arc::clone(&state.cipher),
            app.def.load_full(),
        );
        state.db.call(move |db| {
            crate::runtime::apps::record_adopted_definition(db, &cipher, &name, &run, &declared);
        });
    }

    // Durable; now observable.
    state.registry.write().replace_definition(
        &params.app,
        Arc::clone(&bundle),
        source.clone(),
        app,
        script_error,
        generation,
    );

    // spec: ACTU#held-volumes
    // Diff previous vs current volume resources and hold anything the new
    // definition dropped. Runs synchronously with the update so there's no
    // window where the operator sees the old volume as gone but the on-disk
    // data hasn't been relocated yet.
    let current_named_volumes: std::collections::HashSet<String> = {
        let reg = state.registry.read();
        reg.get(name)
            .map(|entry| named_volumes(&entry.app.def.load()).into_iter().collect())
            .unwrap_or_default()
    };
    let removed_volumes: Vec<String> = previous_named_volumes
        .into_iter()
        .filter(|n| applied && !current_named_volumes.contains(n))
        .collect();
    hold_removed_volumes(state, &params.app, &removed_volumes, ctx);

    {
        let reg = state.registry.read();
        if let Some(entry) = reg.get(name) {
            sync_fault_state(&state.db, entry);
        }
    }
    // spec: FLT#app-faults
    {
        let name_owned = params.app.clone();
        let bundle_owned = Arc::clone(&bundle);
        state.db.call(move |db| {
            crate::runtime::definition::faults::sync_unsupported(
                db,
                &name_owned,
                &bundle_owned,
                &version::running(),
            );
            crate::runtime::definition::faults::clear_source_moved(db, &name_owned);
        });
    }
    // spec: AUTO#clamping
    if applied {
        let running = state.registry.read().get(name).map(|e| e.app.clone());
        if let Some(running) = running {
            let name_owned = params.app.clone();
            state.db.call(move |db| {
                if let Err(e) = scaling::clamp_to_definition(db, &name_owned, &running) {
                    tracing::error!(app = %name_owned, error = %e, "failed to clamp scaling decisions");
                }
            });
        }
    }
    // Wake reconciler to pick up new desired state.
    if let Some(entry) = state.registry.read().get(name) {
        entry.tick_notify.notify_one();
    }

    // spec: FWD#forward-lifetime — tear down any forward whose target service,
    // or port for its proto, is no longer declared in the new AppDef.
    crate::oi::forwards::end_undeclared_forwards(state, name);

    if applied {
        // spec: SCHED#schedule-records
        sync_action_schedules(state, &params.app);

        // spec: IMG#pin-reconciliation
        super::images::reconcile_pins_post_update(state, &params.app);
    }

    tracing::info!(app = %name, generation, "updated app");
    // spec: EVT#app-events
    // spec: SEC#generation-history
    // spec: SEC#matching
    let sensitive = super::params::sensitive_after_change(state, &params.app);
    ctx.events.app_updated(
        &params.app,
        generation,
        (previous_generation != 0).then_some(previous_generation),
        source.to_json(&bundle),
        stored
            .iter()
            .map(|e| e.event_entry(sensitive.as_ref()))
            .collect(),
    );
    Ok(json!({ "generation": generation }))
}

// spec: ACTU#held-volumes
fn hold_removed_volumes(state: &OiState, app: &AppName, removed: &[String], ctx: &RequestCtx) {
    let name = app.as_str();
    let vol_store = &state.driver.volume_store;
    for vol_name in removed {
        // Each named volume may have one or more resource_instances
        // rows. Use the registry's display_name (the authoritative
        // on-disk name, which for volumes is "<app>-volume-<name>"
        // via kind_slug, not the "<app>-<name>" form Deployments
        // use) — hardcoding a format here would miss future
        // identity-scheme changes and trip on legacy rows with a
        // different slug.
        let name_owned = app.clone();
        let vol_name_owned = vol_name.clone();
        let instances = state.db.call(move |db| {
            crate::runtime::history::find_instances_for_group(
                db,
                &name_owned,
                crate::defs::resource::ResourceKind::Volume,
                Some(&vol_name_owned),
            )
            .unwrap_or_default()
        });
        for inst in &instances {
            let vol_name = crate::runtime::identity::VolumeName::of_instance(inst);
            match tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(vol_store.hold(
                    &vol_name,
                    name,
                    "removed from app definition",
                ))
            }) {
                Ok(Some(meta)) => {
                    tracing::info!(
                        app = %name,
                        volume = %vol_name,
                        display = %inst.display_name,
                        held_id = %meta.id,
                        "held volume removed from app definition"
                    );
                    // spec: ACTU#held-volumes
                    ctx.events
                        .held_volume_created(meta.id, app, &meta.volume_name, &meta.reason);
                }
                Ok(None) => {
                    // Volume declared but never created on disk
                    // (e.g. the app was never installed, or the
                    // user added + removed the volume quickly).
                    // The instance row still needs cleanup below.
                }
                Err(e) => {
                    tracing::error!(
                        app = %name,
                        volume = %vol_name,
                        display = %inst.display_name,
                        "failed to hold removed volume: {e}"
                    );
                }
            }
        }
        // Drop the instance rows so the registry matches the new
        // AppDef. Done after the hold so on failure the rows
        // remain and the next /apps/update retry can try again.
        let name_owned = app.clone();
        let inst_ids: Vec<_> = instances.iter().map(|i| i.id).collect();
        let inst_displays: Vec<_> = instances.iter().map(|i| i.display_name.clone()).collect();
        state.db.call(move |db| {
            for (id, disp) in inst_ids.iter().zip(inst_displays.iter()) {
                if let Err(e) = crate::runtime::history::delete_instance(db, *id) {
                    tracing::warn!(
                        app = %name_owned,
                        instance = %disp,
                        "failed to delete instance row for held volume: {e}"
                    );
                }
            }
        });
    }
}

/// Refuse a request that names a resource of an app whose declarations are
/// unknown, which looking the name up would answer as not declared.
// spec: APPS#unreadable-records
fn require_declarations(entry: &crate::runtime::apps::AppEntry) -> Result<(), OiError> {
    match entry.declarations_unknown() {
        Some(why) => Err(OiError::internal(format!(
            "what '{}' declares is unknown: {why}",
            entry.name
        ))),
        None => Ok(()),
    }
}

// spec: CTL#deployment-restart
pub(crate) fn restart_deployment(
    state: &OiState,
    params: RestartParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let name = params.app.as_str();
    let deployment_name = params.deployment.as_str();

    let reg = state.registry.read();
    let entry = reg
        .get(name)
        .ok_or_else(|| OiError::not_found(format!("app not found: {name}")))?;
    require_declarations(entry)?;

    {
        let def = entry.app.def.load();
        let found = def.resources.iter().any(|(id, resource)| {
            matches!(resource, Resource::Deployment(_)) && id.name.as_str() == deployment_name
        });
        if !found {
            return Err(OiError::not_found(format!(
                "deployment not found: {deployment_name}"
            )));
        }
    }

    if !matches!(*entry.phase.lock(), AppPhase::Installed) {
        return Err(OiError::new(
            ErrorCode::NotInstalled,
            format!("app is not installed: {name}"),
        ));
    }

    // spec: CTL#deployment-restart
    let holders = gate_surface::holders_of(
        state,
        &params.app,
        &entry.app.def.load(),
        &crate::defs::resource::ResourceId {
            kind: ResourceKind::Deployment,
            name: Arc::new(deployment_name.to_owned()),
        },
    )?;
    if !holders.is_empty() {
        let holders: Vec<&str> = holders.iter().map(|g| g.as_str()).collect();
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!(
                "deployment {deployment_name} cannot be restarted while a gate holds it: {}",
                holders.join(", ")
            ),
        ));
    }

    let restart_id = uuid::Uuid::new_v4().to_string();

    let name_owned = params.app.clone();
    let deployment_name_owned = deployment_name.to_owned();
    state
        .db
        .call(move |db| restart_gens::bump_restart_gen(db, &name_owned, &deployment_name_owned))
        .map_err(|e| OiError::internal(format!("db error: {e}")))?;

    entry.tick_notify.notify_one();

    ctx.events
        .deployment_restarted(&params.app, deployment_name, &restart_id);

    Ok(json!({ "restart_id": restart_id }))
}

// spec: CTL#scaling
pub(crate) fn scale_app(state: &OiState, params: ScaleParams, ctx: &RequestCtx) -> HandlerResult {
    let name = params.app.as_str();
    let deployment_name = params.deployment.as_str();

    let reg = state.registry.read();
    let entry = reg
        .get(name)
        .ok_or_else(|| OiError::not_found(format!("app not found: {name}")))?;
    require_declarations(entry)?;

    let def = entry.app.def.load();
    let (low, high) = {
        let mut found = None;
        for (id, resource) in &def.resources {
            if let Resource::Deployment(deployment) = resource
                && id.name.as_str() == deployment_name
            {
                let dep_def = deployment.def.lock();
                found = Some((*dep_def.scale.start(), *dep_def.scale.end()));
                break;
            }
        }
        found
            .ok_or_else(|| OiError::not_found(format!("deployment not found: {deployment_name}")))?
    };
    drop(def);

    let name_owned = params.app.clone();
    let deployment_name_owned = deployment_name.to_owned();
    let new_scale_clamped = params.scale.clamp(low, high);
    let (previous_scale, new_scale) = state.db.call(move |db| -> Result<_, OiError> {
        // spec: CTL#scaling — an unreadable earlier scale is reported as unknown
        // rather than refusing the request.
        let current = scaling::effective_scale(db, &name_owned, &deployment_name_owned, low, high)
            .inspect_err(|e| {
                tracing::warn!(app = %name_owned, deployment = %deployment_name_owned, error = %e, "cannot read the scale before the change");
            })
            .ok();
        // spec: CTL#scaling
        scaling::save_scaling_decision(db, &name_owned, &deployment_name_owned, new_scale_clamped)
            .map_err(|e| OiError::internal(format!("db error: {e}")))?;
        Ok((current, new_scale_clamped))
    })?;

    entry.tick_notify.notify_one();

    ctx.events
        .scale(params.app.clone(), deployment_name, low, high)
        .changed(new_scale, previous_scale);

    Ok(json!({
        "scale": new_scale,
        "bounds": { "low": low, "high": high },
    }))
}

// spec: CTL#app-priority
pub(crate) fn set_priority(
    state: &OiState,
    params: PriorityParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let name = params.app.as_str();

    // Reject an unknown level before touching the registry or the store, so a
    // typo changes nothing. Mirrors stop_resource's handling of a bad kind.
    let priority: AppPriority = params
        .priority
        .parse()
        .map_err(|e| OiError::new(ErrorCode::RequirementsInvalid, format!("{e}")))?;

    let reg = state.registry.read();
    let entry = reg
        .get(name)
        .ok_or_else(|| OiError::not_found(format!("app not found: {name}")))?;

    let name_owned = params.app.clone();
    let previous = state.db.call(move |db| -> Result<_, OiError> {
        let current = priority::effective_app_priority(db, &name_owned)
            .map_err(|e| OiError::internal(format!("db error: {e}")))?;
        // spec: PRIO#priority-setting
        priority::save_app_priority(db, &name_owned, priority)
            .map_err(|e| OiError::internal(format!("db error: {e}")))?;
        Ok(current)
    })?;

    // spec: PRIO#priority-setting
    // Wake the reconcile loop so the running workloads are re-weighted this
    // tick, without a redeploy or runtime restart.
    entry.tick_notify.notify_one();

    ctx.events
        .app_priority_changed(&params.app, priority.as_str(), previous.as_str());

    Ok(json!({ "priority": priority.as_str() }))
}

fn resource_kind_from_debug_str(s: &str) -> Option<ResourceKind> {
    match s {
        "Deployment" => Some(ResourceKind::Deployment),
        "Job" => Some(ResourceKind::Job),
        "Service" => Some(ResourceKind::Service),
        "Volume" => Some(ResourceKind::Volume),
        "ExternalVolume" => Some(ResourceKind::ExternalVolume),
        _ => None,
    }
}

// spec: CTL#resource-stop
fn stoppable_kind(kind: &str) -> Result<ResourceKind, OiError> {
    ResourceKind::from_type_name(kind)
        .filter(|k| {
            matches!(
                k,
                ResourceKind::Deployment | ResourceKind::Job | ResourceKind::Ingress
            )
        })
        .ok_or_else(|| {
            OiError::new(
                ErrorCode::RequirementsInvalid,
                format!(
                    "kind {kind:?} cannot be stopped; only deployment, job, or ingress are stoppable"
                ),
            )
        })
}

// spec: CTL#resource-stop
pub(crate) fn stop_resource(
    state: &OiState,
    params: ResourceStopParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let app = params.app.as_str();
    let resource_name = params.name.as_str();

    let kind = stoppable_kind(&params.kind)?;

    // spec: CTL#resource-stop
    // Desired-state mutations must not race with a running action, and an
    // action whose resource is about to vanish has no sensible continuation.
    // Operators cancel the active op first (via /apps/action/cancel), then
    // stop resources.
    if let Some(blocker) = state.scheduler.lock().blocker_for(&params.app) {
        return Err(app_blocked(app, "stop a resource of", &blocker));
    }

    let reg = state.registry.read();
    let entry = reg
        .get(app)
        .ok_or_else(|| OiError::not_found(format!("app not found: {app}")))?;
    require_declarations(entry)?;

    {
        let def = entry.app.def.load();
        let found = def
            .resources
            .iter()
            .any(|(id, _)| id.kind == kind && id.name.as_str() == resource_name);
        if !found {
            return Err(OiError::not_found(format!(
                "resource {}/{resource_name} not found in app {app}",
                kind.type_name()
            )));
        }
    }

    let app_owned = params.app.clone();
    let resource_name_owned = resource_name.to_owned();
    state
        .db
        .call(move |db| stopped::stop_resource(db, &app_owned, kind, &resource_name_owned))
        .map_err(|e| OiError::internal(format!("db error: {e}")))?;

    entry.tick_notify.notify_one();

    let ks = kind.type_name();
    tracing::info!(app = %app, kind = %ks, name = %resource_name, "resource stopped");
    ctx.events.resource_stopped(&params.app, ks, resource_name);

    Ok(json!({}))
}

// spec: CTL#resource-stop
pub(crate) fn unstop_resource(
    state: &OiState,
    params: ResourceStopParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let app = params.app.as_str();
    let resource_name = params.name.as_str();

    let kind = stoppable_kind(&params.kind)?;

    let reg = state.registry.read();
    let entry = reg
        .get(app)
        .ok_or_else(|| OiError::not_found(format!("app not found: {app}")))?;
    require_declarations(entry)?;
    let declared = entry
        .app
        .def
        .load()
        .resources
        .iter()
        .any(|(id, _)| id.kind == kind && id.name.as_str() == resource_name);
    if !declared {
        return Err(OiError::not_found(format!(
            "resource {}/{resource_name} not found in app {app}",
            kind.type_name()
        )));
    }

    // spec: CTL#resource-stop
    if let Some(blocker) = state.scheduler.lock().blocker_for(&params.app) {
        return Err(app_blocked(app, "start a resource of", &blocker));
    }

    let app_owned = params.app.clone();
    let resource_name_owned = resource_name.to_owned();
    let removed = state
        .db
        .call(move |db| stopped::unstop_resource(db, &app_owned, kind, &resource_name_owned))
        .map_err(|e| OiError::internal(format!("db error: {e}")))?;

    let ks = kind.type_name();
    if removed {
        tracing::info!(app = %app, kind = %ks, name = %resource_name, "resource unstopped");
        ctx.events
            .resource_unstopped(&params.app, ks, resource_name);
        entry.tick_notify.notify_one();
    }

    Ok(json!({}))
}

// spec: CTL#resource-stop
pub(crate) fn unstop_all_resources(
    state: &OiState,
    params: AppParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let app = params.app.as_str();

    {
        let reg = state.registry.read();
        if !reg.is_registered(app) {
            return Err(OiError::not_found(format!("app not found: {app}")));
        }
    }

    // spec: CTL#resource-stop
    if let Some(blocker) = state.scheduler.lock().blocker_for(&params.app) {
        return Err(app_blocked(app, "start the resources of", &blocker));
    }

    let app_owned = params.app.clone();
    let stopped_list = state.db.call(move |db| -> Result<_, OiError> {
        let set = stopped::load_stopped(db, &app_owned)
            .map_err(|e| OiError::internal(format!("db error: {e}")))?;
        stopped::unstop_all(db, &app_owned)
            .map_err(|e| OiError::internal(format!("db error: {e}")))?;
        Ok(set)
    })?;

    for (kind, name) in &stopped_list {
        let ks = kind.type_name();
        tracing::info!(app = %app, kind = %ks, name = %name, "resource unstopped (unstop-all)");
        ctx.events.resource_unstopped(&params.app, ks, name);
    }

    let reg = state.registry.read();
    if let Some(entry) = reg.get(app) {
        entry.tick_notify.notify_one();
    }

    Ok(json!({}))
}

// spec: CTL#seed-rotation
pub(crate) fn rotate_seed(state: &OiState, params: AppParams, ctx: &RequestCtx) -> HandlerResult {
    let app = &params.app;
    // Held before the app is looked up, so a removal cannot run between the
    // lookup and the write and leave a seed behind for an app that is gone.
    let _hold = crate::runtime::scheduler::AppHold::take_idle(&state.scheduler, app)
        .map_err(|blocker| app_blocked(app.as_str(), "rotate the seed of", &blocker))?;
    if !state.registry.read().is_registered(app.as_str()) {
        return Err(OiError::not_found(format!("app not found: {app}")));
    }

    // Read before the seed is replaced: once it is, the request has done what
    // it asked, and a failure to evaluate is the app's fault to report, not
    // the request's.
    let stored = {
        let (name, cipher) = (app.clone(), Arc::clone(&state.cipher));
        state
            .db
            .call(move |db| crate::runtime::apps::load_all_params_for_app(db, &cipher, &name))
            .map_err(|e| {
                OiError::internal(format!(
                    "the app's stored parameters cannot be read, so it could not be \
                     evaluated against a new seed; the seed is unchanged: {e}"
                ))
            })?
    };

    // spec: SEC#app-seed-rotation — the new seed is durable, and the old one
    // gone, before anything is evaluated against it.
    let seed = crate::runtime::seeds::Seed::draw()
        .map_err(|e| OiError::internal(format!("no seed could be drawn: {e:?}")))?;
    {
        let (name, cipher, seed) = (app.clone(), Arc::clone(&state.cipher), seed.clone());
        state
            .db
            .call(move |db| crate::runtime::apps::seeds::store_app_seed(db, &cipher, &name, &seed))
            .map_err(|e| OiError::internal(format!("the new seed cannot be stored: {e}")))?;
    }
    if let Some(entry) = state.registry.write().get_mut(app.as_str()) {
        entry.seed = crate::runtime::seeds::AppSeed::Ready(seed);
    }
    tracing::info!(app = %app, "app seed rotated");
    ctx.events.app_seed_rotated(app);

    // spec: SEC#app-seed-rotation — evaluated again at the same generation.
    // A definition that no longer evaluates keeps the new seed, and the
    // failure is the app's script_error fault. The hold keeps the stored
    // parameters as they were read.
    let _ = crate::runtime::apps::reload(
        &state.registry,
        &state.db,
        &state.cipher,
        app,
        &stored,
        &state.script_limits,
    );
    let reg = state.registry.read();
    if let Some(entry) = reg.get(app.as_str()) {
        sync_fault_state(&state.db, entry);
        entry.tick_notify.notify_one();
    }
    Ok(json!({}))
}

pub(crate) mod checks;

#[cfg(test)]
mod postgres_tests;
#[cfg(test)]
mod tests;
