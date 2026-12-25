use std::collections::{HashMap, HashSet};
use std::time::Duration;

use jiff::Timestamp;
use seedling_protocol::names::AppName;
use tokio::task::JoinHandle;
use tracing::{debug, error};

use crate::runtime::db::{Db, DbHandle};
use crate::runtime::event_history;
use crate::runtime::identity::InstanceId;

/// Restart records kept per resource instance unless the operator says otherwise.
// spec: GC#restart-records
pub const DEFAULT_RETAIN_RESTART_RECORDS: usize = 50;

/// Events kept in the event history unless the operator says otherwise.
// spec: GC#collection
pub const DEFAULT_RETAIN_EVENTS: usize = 500_000;

pub struct GcConfig {
    pub interval: Duration,
    pub retain_action_log: Duration,
    pub retain_cleared_faults: Duration,
    pub retain_completed_operations: Duration,
    pub retain_restart_records: usize,
    pub retain_events: event_history::Retention,
}

impl Default for GcConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(60 * 60),
            retain_action_log: Duration::from_secs(24 * 60 * 60),
            retain_cleared_faults: Duration::from_secs(7 * 24 * 60 * 60),
            retain_completed_operations: Duration::from_secs(7 * 24 * 60 * 60),
            retain_restart_records: DEFAULT_RETAIN_RESTART_RECORDS,
            retain_events: event_history::Retention {
                age: Duration::from_secs(90 * 24 * 60 * 60),
                events: DEFAULT_RETAIN_EVENTS,
            },
        }
    }
}

// spec: GC#collection
pub fn spawn_gc_task(db: DbHandle, config: GcConfig) -> JoinHandle<()> {
    use std::sync::Arc;
    let config = Arc::new(config);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(config.interval);
        loop {
            ticker.tick().await;
            let cfg = Arc::clone(&config);
            db.call(move |db| run_gc_cycle(db, &cfg));
            gc_event_history(&db, config.retain_events);
        }
    })
}

/// Delete the events beyond `retention` in steps, letting other work reach the
/// database between them: a retention an operator has shortened can leave most
/// of the history to delete at once.
// spec: GC#retention
fn gc_event_history(db: &DbHandle, retention: event_history::Retention) {
    let mut excess = match db.call(move |db| event_history::excess(db, retention)) {
        Ok(excess) => excess,
        Err(e) => {
            error!(error = %e, "gc: event history cleanup failed");
            return;
        }
    };
    loop {
        let age = retention.age;
        match db
            .call(move |db| event_history::collect(db, age, excess, event_history::DELETE_BATCH))
        {
            Ok(0) => break,
            Ok(n) => {
                excess = excess.saturating_sub(i64::try_from(n).unwrap_or(i64::MAX));
                debug!(rows = n, "gc: pruned the event history");
            }
            Err(e) => {
                error!(error = %e, "gc: event history cleanup failed");
                break;
            }
        }
    }
}

fn run_gc_cycle(db: &Db, config: &GcConfig) {
    match gc_action_log(db, config.retain_action_log) {
        Ok(n) if n > 0 => debug!(rows = n, "gc: pruned action_log"),
        Err(e) => error!(error = %e, "gc: action_log cleanup failed"),
        _ => {}
    }
    match gc_cleared_faults(db, config.retain_cleared_faults) {
        Ok(n) if n > 0 => debug!(rows = n, "gc: pruned cleared faults"),
        Err(e) => error!(error = %e, "gc: cleared faults cleanup failed"),
        _ => {}
    }
    match gc_orphaned_observations(db) {
        Ok(n) if n > 0 => debug!(rows = n, "gc: pruned orphaned observations"),
        Err(e) => error!(error = %e, "gc: orphaned observations cleanup failed"),
        _ => {}
    }
    match gc_completed_operations(db, config.retain_completed_operations) {
        Ok(n) if n > 0 => debug!(rows = n, "gc: pruned completed operations"),
        Err(e) => error!(error = %e, "gc: completed operations cleanup failed"),
        _ => {}
    }
    match gc_orphaned_operations(db) {
        Ok(n) if n > 0 => debug!(rows = n, "gc: pruned orphaned operations"),
        Err(e) => error!(error = %e, "gc: orphaned operations cleanup failed"),
        _ => {}
    }
    // spec: GC#restart-records
    match crate::system::reconcile::gc_restart_records(db, config.retain_restart_records) {
        Ok(n) if n > 0 => debug!(rows = n, "gc: pruned restart records"),
        Err(e) => error!(error = %e, "gc: restart records cleanup failed"),
        _ => {}
    }
}

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

// spec: GC#retention
fn gc_action_log(db: &Db, retain: Duration) -> rusqlite::Result<usize> {
    let cutoff = now_ms() - retain.as_millis() as i64;
    db.conn.execute(
        "DELETE FROM action_log
         WHERE operation_id NOT IN (SELECT operation_id FROM current_operation)
           AND recorded_at < ?1",
        rusqlite::params![cutoff],
    )
}

// spec: GC#retention
fn gc_cleared_faults(db: &Db, retain: Duration) -> rusqlite::Result<usize> {
    let cutoff = Timestamp::now()
        .checked_sub(jiff::SignedDuration::from_secs(retain.as_secs() as i64))
        .expect("timestamp subtraction should not overflow");
    let cutoff_str = cutoff.to_string();
    db.conn.execute(
        "DELETE FROM faults WHERE cleared_at IS NOT NULL AND cleared_at < ?1",
        rusqlite::params![cutoff_str],
    )
}

// spec: GC#retention
fn gc_orphaned_observations(db: &Db) -> rusqlite::Result<usize> {
    db.conn.execute(
        "DELETE FROM world_observations WHERE instance_id NOT IN (SELECT id FROM resource_instances)",
        [],
    )
}

// spec: GC#retention
fn gc_completed_operations(db: &Db, retain: Duration) -> rusqlite::Result<usize> {
    let cutoff = now_ms() - retain.as_millis() as i64;
    db.conn.execute(
        "DELETE FROM autonomous_operations WHERE completed_at IS NOT NULL AND completed_at < ?1",
        rusqlite::params![cutoff],
    )
}

// spec: GC#retention
fn gc_orphaned_operations(db: &Db) -> rusqlite::Result<usize> {
    db.conn.execute(
        "DELETE FROM autonomous_operations WHERE instance_id NOT IN (SELECT id FROM resource_instances)",
        [],
    )
}

/// Terminal observation kinds that correspond to the Unscheduled lifecycle state.
pub(crate) const UNSCHEDULED_OBS_KINDS: &[&str] = &[
    "container_removed",
    "network_cleaned_up",
    "ingress_cleaned_up",
    "volume_cleaned_up",
];

/// Whether an instance is torn down: its lifecycle state is `Unscheduled`, or
/// its most recent observation is one that moves an instance to `Unscheduled`.
///
/// Only the most recent observation counts, as a terminal observation earlier
/// in the history belongs to a previous cycle of an instance that has since
/// started again.
// spec: GC#instances-started-by-actions
pub(crate) fn is_torn_down(
    state: crate::runtime::lifecycle::LifecycleState,
    observations: &[crate::runtime::history::WorldObservation],
) -> bool {
    state == crate::runtime::lifecycle::LifecycleState::Unscheduled
        || observations
            .last()
            .is_some_and(|o| UNSCHEDULED_OBS_KINDS.contains(&o.obs_kind.as_str()))
}

/// Collection settings the reconciler applies itself: the unscheduled-instance
/// sweep (only the reconciler knows each app's active desired state), image
/// collection (on the same interval), and the restart records it writes.
#[derive(Clone, Copy)]
pub struct InstanceGcConfig {
    pub interval: Duration,
    pub retain: Duration,
    pub retain_restart_records: usize,
}

/// The instances each app's active desired state holds, for the apps whose
/// desired state is known. An app with no entry is one whose desired state
/// could not be determined, so none of its instances may be swept.
#[derive(Default)]
pub struct KnownDesiredState {
    apps: HashMap<String, HashSet<InstanceId>>,
}

impl KnownDesiredState {
    pub fn insert_app(&mut self, app: &AppName, members: impl IntoIterator<Item = InstanceId>) {
        self.apps
            .insert(app.as_str().to_owned(), members.into_iter().collect());
    }

    /// Whether `id` may be swept: its app's desired state is known and does
    /// not hold it.
    pub(crate) fn sweepable(&self, app: &str, id: InstanceId) -> bool {
        self.apps
            .get(app)
            .is_some_and(|members| !members.contains(&id))
    }
}

/// Delete instances that have been Unscheduled for longer than `retain` and
/// are not part of their app's active desired state, returning the ids
/// retired.
// spec: GC#unscheduled-instances
pub fn gc_unscheduled_instances(
    db: &Db,
    retain: Duration,
    known: &KnownDesiredState,
) -> rusqlite::Result<Vec<InstanceId>> {
    let cutoff = now_ms() - retain.as_millis() as i64;

    // Find instances whose most recent observation is a terminal
    // (Unscheduled) kind and was recorded before the cutoff.
    let placeholders: String = UNSCHEDULED_OBS_KINDS
        .iter()
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(", ");

    let query = format!(
        "SELECT DISTINCT ri.id, ri.app
         FROM resource_instances ri
         INNER JOIN (
             SELECT instance_id, obs_kind, recorded_at
             FROM world_observations wo1
             WHERE recorded_at = (
                 SELECT MAX(wo2.recorded_at)
                 FROM world_observations wo2
                 WHERE wo2.instance_id = wo1.instance_id
             )
         ) latest ON latest.instance_id = ri.id
         WHERE latest.obs_kind IN ({placeholders})
           AND latest.recorded_at < ?{param}",
        placeholders = placeholders,
        param = UNSCHEDULED_OBS_KINDS.len() + 1,
    );

    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = UNSCHEDULED_OBS_KINDS
        .iter()
        .map(|k| Box::new(k.to_string()) as Box<dyn rusqlite::types::ToSql>)
        .collect();
    params.push(Box::new(cutoff));

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| &**p).collect();

    // spec: GC#instance-retirement
    // One atomic section across the selection and every instance's deletion,
    // so a mid-sequence error can't leave one of an instance's records in a
    // state the GC will never see again (observation history empty means the
    // selecting query stops matching the instance).
    db.atomically(|db| {
        let candidates: Vec<(String, String)> = db
            .conn
            .prepare(&query)?
            .query_map(param_refs.as_slice(), |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;

        let mut retired = Vec::new();
        for (hex, app) in candidates {
            // A row whose id does not parse cannot be matched against the
            // desired state, so it is not known to be outside it; one that does
            // not parse back to the same text cannot be deleted by its id.
            let Some(id) = InstanceId::from_hex(&hex).filter(|id| id.to_hex() == hex) else {
                continue;
            };
            if !known.sweepable(&app, id) {
                continue;
            }
            crate::runtime::history::delete_instance(db, id)?;
            retired.push(id);
        }
        Ok(retired)
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Once;

    use rusqlite::params;

    use super::*;
    use crate::defs::resource::ResourceKind;
    use crate::runtime::barrier::{ActionLogEntry, CallKind, OperationId};
    use crate::runtime::history::{self, CurrentOperation, Provenance};
    use crate::runtime::identity::ResourceInstance;

    fn app_name(s: &str) -> seedling_protocol::names::AppName {
        seedling_protocol::names::AppName::new(s).unwrap()
    }

    fn action_name(s: &str) -> seedling_protocol::names::ActionName {
        seedling_protocol::names::ActionName::new(s).unwrap()
    }

    fn dep(app: &str, name: &str) -> ResourceInstance {
        ResourceInstance::new_singleton(app_name(app), ResourceKind::Deployment, name)
    }

    fn make_entry(call_index: usize) -> ActionLogEntry {
        ActionLogEntry {
            call_index,
            call_kind: CallKind::Start,
            resources: vec![dep("app", "web")],
            barriers: Vec::new(),
            extra: None,
            begun: false,
        }
    }

    fn known_app(app: &str, members: impl IntoIterator<Item = InstanceId>) -> KnownDesiredState {
        let mut known = KnownDesiredState::default();
        known.insert_app(&app_name(app), members);
        known
    }

    fn ensure_faults_init() {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::runtime::faults::init(seedling_protocol::events::new_event_channel());
            }));
        });
    }

    // spec: GC#retention
    #[test]
    fn gc_action_log_removes_old_entries() {
        let db = Db::open_in_memory().unwrap();

        let current_op = OperationId("current-op".into());
        let old_op = OperationId("old-op".into());

        for i in 0..3 {
            history::insert_action_log_entry(
                &db,
                &current_op,
                &app_name("app"),
                &action_name("start"),
                &make_entry(i),
            )
            .unwrap();
        }
        for i in 0..2 {
            history::insert_action_log_entry(
                &db,
                &old_op,
                &app_name("app"),
                &action_name("start"),
                &make_entry(i),
            )
            .unwrap();
        }

        let cipher = crate::runtime::secrets::Cipher::for_tests();
        history::save_current_operation(
            &db,
            &cipher,
            &CurrentOperation {
                operation_id: current_op.clone(),
                app: app_name("app"),
                target: action_name("start").into(),
                generation: 1,
            },
            &crate::runtime::param_map::ParamMap::default(),
            &Default::default(),
        )
        .unwrap();

        let old_ts = now_ms() - 48 * 60 * 60 * 1000;
        db.conn
            .execute(
                "UPDATE action_log SET recorded_at = ?1 WHERE operation_id = ?2",
                params![old_ts, old_op.0],
            )
            .unwrap();

        let deleted = gc_action_log(&db, Duration::from_secs(3600)).unwrap();
        assert_eq!(deleted, 2);

        let remaining: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM action_log WHERE operation_id = ?1",
                params![current_op.0],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 3);

        let old_remaining: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM action_log WHERE operation_id = ?1",
                params![old_op.0],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old_remaining, 0);
    }

    #[test]
    fn gc_action_log_preserves_recent() {
        let db = Db::open_in_memory().unwrap();

        let op = OperationId("recent-op".into());
        for i in 0..3 {
            history::insert_action_log_entry(
                &db,
                &op,
                &app_name("app"),
                &action_name("start"),
                &make_entry(i),
            )
            .unwrap();
        }

        let deleted = gc_action_log(&db, Duration::from_secs(24 * 60 * 60)).unwrap();
        assert_eq!(deleted, 0);

        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM action_log", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 3);
    }

    // spec: GC#retention
    #[test]
    fn gc_cleared_faults_removes_old() {
        ensure_faults_init();
        let db = Db::open_in_memory().unwrap();

        let id1 = crate::runtime::faults::file_fault(
            &db,
            &app_name("app"),
            Some("Deployment"),
            Some("web"),
            None,
            "health",
            "unhealthy",
        )
        .unwrap();
        let id2 = crate::runtime::faults::file_fault(
            &db,
            &app_name("app"),
            Some("Deployment"),
            Some("api"),
            None,
            "health",
            "unhealthy",
        )
        .unwrap();

        crate::runtime::faults::clear_fault(&db, &id1, &app_name("app")).unwrap();

        let old_ts = Timestamp::now()
            .checked_sub(jiff::SignedDuration::from_hours(30 * 24))
            .unwrap();
        db.conn
            .execute(
                "UPDATE faults SET cleared_at = ?1 WHERE id = ?2",
                params![old_ts.to_string(), id1],
            )
            .unwrap();

        let deleted = gc_cleared_faults(&db, Duration::from_secs(7 * 24 * 60 * 60)).unwrap();
        assert_eq!(deleted, 1);

        let active = crate::runtime::faults::list_active_faults(&db, None).unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, id2);

        let total: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM faults", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, 1);
    }

    // spec: GC#retention
    #[test]
    fn gc_orphaned_observations_removes_unreferenced() {
        let db = Db::open_in_memory().unwrap();
        let resource = dep("app", "web");

        history::insert_observation(
            &db,
            &resource,
            "container_running",
            &serde_json::json!({"status": "running"}),
        )
        .unwrap();

        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM world_observations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);

        db.conn
            .execute(
                "DELETE FROM resource_instances WHERE id = ?1",
                params![resource.id.to_hex()],
            )
            .unwrap();

        let deleted = gc_orphaned_observations(&db).unwrap();
        assert_eq!(deleted, 1);

        let remaining: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM world_observations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 0);
    }

    // spec: GC#retention
    #[test]
    fn gc_completed_operations_removes_old() {
        let db = Db::open_in_memory().unwrap();
        let resource = dep("app", "web");
        let prov = Provenance {
            observation_ids: vec![],
            rule: "test".into(),
        };

        let op_id =
            history::insert_autonomous_operation(&db, resource.id, "restart", &prov).unwrap();
        history::complete_autonomous_operation(&db, op_id, "success").unwrap();

        let old_ts = now_ms() - 30 * 24 * 60 * 60 * 1000;
        db.conn
            .execute(
                "UPDATE autonomous_operations SET completed_at = ?1 WHERE id = ?2",
                params![old_ts, op_id],
            )
            .unwrap();

        let deleted = gc_completed_operations(&db, Duration::from_secs(7 * 24 * 60 * 60)).unwrap();
        assert_eq!(deleted, 1);

        let remaining: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM autonomous_operations", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(remaining, 0);
    }

    // spec: GC#retention
    #[test]
    fn gc_orphaned_operations_removes_unreferenced() {
        let db = Db::open_in_memory().unwrap();
        let live = dep("app", "web");
        let gone = dep("app", "db");
        history::insert_instance(&db, &live).unwrap();
        let prov = Provenance {
            observation_ids: vec![],
            rule: "test".into(),
        };
        history::insert_autonomous_operation(&db, live.id, "start", &prov).unwrap();
        history::insert_autonomous_operation(&db, gone.id, "start", &prov).unwrap();

        assert_eq!(gc_orphaned_operations(&db).unwrap(), 1);

        assert_eq!(
            history::query_autonomous_operations(&db, live.id)
                .unwrap()
                .len(),
            1
        );
        assert!(
            history::query_autonomous_operations(&db, gone.id)
                .unwrap()
                .is_empty()
        );
    }

    // spec: GC#unscheduled-instances
    // spec: GC#instance-retirement
    #[test]
    fn gc_unscheduled_instances_removes_old() {
        ensure_faults_init();
        let db = Db::open_in_memory().unwrap();

        let unscheduled = dep("app", "old-web");
        history::insert_instance(&db, &unscheduled).unwrap();
        history::insert_observation(
            &db,
            &unscheduled,
            "container_running",
            &serde_json::json!({}),
        )
        .unwrap();
        history::insert_observation(
            &db,
            &unscheduled,
            "container_removed",
            &serde_json::json!({}),
        )
        .unwrap();
        // File a fault and an autonomous operation tied to this instance so we
        // exercise the full atomic sweep across every record held against it.
        let inst_hex = unscheduled.id.to_hex();
        let prov = Provenance {
            observation_ids: vec![],
            rule: "test".into(),
        };
        history::insert_autonomous_operation(&db, unscheduled.id, "start", &prov).unwrap();
        crate::runtime::faults::file_fault(
            &db,
            &app_name("app"),
            Some("Deployment"),
            Some("old-web"),
            Some(&inst_hex),
            "health_check_failed",
            "stale",
        )
        .unwrap();

        // Backdate the terminal observation well past the retention period.
        let old_ts = now_ms() - 20 * 60 * 1000;
        db.conn
            .execute(
                "UPDATE world_observations SET recorded_at = ?1 WHERE instance_id = ?2",
                params![old_ts, unscheduled.id.to_hex()],
            )
            .unwrap();

        let deleted =
            gc_unscheduled_instances(&db, Duration::from_secs(10 * 60), &known_app("app", []))
                .unwrap();
        assert_eq!(deleted, vec![unscheduled.id]);

        let remaining: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM resource_instances WHERE id = ?1",
                params![unscheduled.id.to_hex()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0);

        let obs_remaining: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM world_observations WHERE instance_id = ?1",
                params![unscheduled.id.to_hex()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(obs_remaining, 0);

        let fault_remaining: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM faults WHERE instance_id = ?1",
                params![unscheduled.id.to_hex()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fault_remaining, 0);

        assert!(
            history::query_autonomous_operations(&db, unscheduled.id)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn gc_unscheduled_instances_preserves_recent() {
        let db = Db::open_in_memory().unwrap();

        let recent = dep("app", "just-stopped");
        history::insert_instance(&db, &recent).unwrap();
        history::insert_observation(&db, &recent, "container_removed", &serde_json::json!({}))
            .unwrap();

        let deleted =
            gc_unscheduled_instances(&db, Duration::from_secs(10 * 60), &known_app("app", []))
                .unwrap();
        assert!(deleted.is_empty());

        let remaining: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM resource_instances WHERE id = ?1",
                params![recent.id.to_hex()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 1);
    }

    #[test]
    fn gc_unscheduled_instances_preserves_running() {
        let db = Db::open_in_memory().unwrap();

        let running = dep("app", "active-web");
        history::insert_instance(&db, &running).unwrap();
        history::insert_observation(&db, &running, "container_running", &serde_json::json!({}))
            .unwrap();

        // Backdate so it would be old enough to GC if it were unscheduled.
        let old_ts = now_ms() - 20 * 60 * 1000;
        db.conn
            .execute(
                "UPDATE world_observations SET recorded_at = ?1 WHERE instance_id = ?2",
                params![old_ts, running.id.to_hex()],
            )
            .unwrap();

        let deleted =
            gc_unscheduled_instances(&db, Duration::from_secs(10 * 60), &known_app("app", []))
                .unwrap();
        assert!(deleted.is_empty());

        let remaining: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM resource_instances WHERE id = ?1",
                params![running.id.to_hex()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 1);
    }

    /// Register `instance` with a lone `container_removed` observation
    /// recorded well past the retention period.
    fn long_unscheduled(db: &Db, instance: &ResourceInstance) {
        history::insert_instance(db, instance).unwrap();
        history::insert_observation(db, instance, "container_removed", &serde_json::json!({}))
            .unwrap();
        db.conn
            .execute(
                "UPDATE world_observations SET recorded_at = ?1 WHERE instance_id = ?2",
                params![now_ms() - 20 * 60 * 1000, instance.id.to_hex()],
            )
            .unwrap();
    }

    fn instance_exists(db: &Db, instance: &ResourceInstance) -> bool {
        db.conn
            .query_row(
                "SELECT COUNT(*) FROM resource_instances WHERE id = ?1",
                params![instance.id.to_hex()],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
            == 1
    }

    // spec: GC#unscheduled-instances
    // A kept replica whose container has been missing for longer than the
    // retention period (an image pull failing during a recreate, say) looks
    // exactly like a retired one to the observation history.
    #[test]
    fn gc_unscheduled_instances_preserves_desired_members() {
        ensure_faults_init();
        let db = Db::open_in_memory().unwrap();

        let kept = ResourceInstance::new_scaled(app_name("app"), ResourceKind::Deployment, "web");
        let stopped_ingress =
            ResourceInstance::new_singleton(app_name("app"), ResourceKind::Ingress, "public");
        let retired =
            ResourceInstance::new_scaled(app_name("app"), ResourceKind::Deployment, "web");
        for instance in [&kept, &stopped_ingress, &retired] {
            long_unscheduled(&db, instance);
        }
        let kept_hex = kept.id.to_hex();
        crate::runtime::faults::file_fault(
            &db,
            &app_name("app"),
            Some("Deployment"),
            Some("web"),
            Some(&kept_hex),
            "image_pull_failed",
            "registry unreachable",
        )
        .unwrap();

        let known = known_app("app", [kept.id, stopped_ingress.id]);
        let deleted = gc_unscheduled_instances(&db, Duration::from_secs(10 * 60), &known).unwrap();
        assert_eq!(deleted, vec![retired.id]);

        assert!(instance_exists(&db, &kept));
        assert!(instance_exists(&db, &stopped_ingress));
        assert!(!instance_exists(&db, &retired));
        let kept_faults: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM faults WHERE instance_id = ?1",
                params![kept_hex],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept_faults, 1);
    }

    // spec: GC#unscheduled-instances
    // An app with no entry is one whose desired state is not known this pass
    // (mid-operation, failed to compute, failed to load), not one that
    // desires nothing.
    #[test]
    fn gc_unscheduled_instances_preserves_apps_with_unknown_desired_state() {
        let db = Db::open_in_memory().unwrap();

        let unknown = dep("busy", "web");
        let not_installed = dep("gone", "web");
        long_unscheduled(&db, &unknown);
        long_unscheduled(&db, &not_installed);

        let deleted =
            gc_unscheduled_instances(&db, Duration::from_secs(10 * 60), &known_app("gone", []))
                .unwrap();
        assert_eq!(deleted, vec![not_installed.id]);
        assert!(instance_exists(&db, &unknown));
    }

    #[test]
    fn gc_unscheduled_instances_preserves_no_observations() {
        let db = Db::open_in_memory().unwrap();

        let fresh = dep("app", "brand-new");
        history::insert_instance(&db, &fresh).unwrap();

        let deleted =
            gc_unscheduled_instances(&db, Duration::from_secs(10 * 60), &known_app("app", []))
                .unwrap();
        assert!(deleted.is_empty());

        let remaining: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM resource_instances WHERE id = ?1",
                params![fresh.id.to_hex()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 1);
    }
}
