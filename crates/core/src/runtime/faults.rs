use std::sync::OnceLock;

use jiff::Timestamp;
use rusqlite::OptionalExtension as _;
use seedling_protocol::events::EventSender;
use seedling_protocol::names::AppName;
use serde::Serialize;
use tracing::warn;

static EVENT_TX: OnceLock<EventSender> = OnceLock::new();

/// Install the broadcast sender used by fault operations.
/// Call once at startup before any faults are filed.
pub fn init(tx: EventSender) {
    EVENT_TX
        .set(tx)
        .expect("faults::init must be called exactly once");
}

// spec: FLT#fault-records
fn emit_filed(record: &FaultRecord) {
    if let Some(tx) = EVENT_TX.get() {
        tx.fault_filed(
            &record.id,
            &record.app,
            record.resource_type.as_deref(),
            record.resource_name.as_deref(),
            record.instance_id.as_deref(),
            &record.kind,
            &record.description,
        );
    }
}

fn emit_cleared(
    id: &str,
    app: &AppName,
    kind: &str,
    actor: Option<std::sync::Arc<seedling_protocol::actor::Actor>>,
) {
    if let Some(tx) = EVENT_TX.get() {
        tx.fault_cleared(id, app, kind, actor);
    }
}

// spec: FLT#fault-records
#[derive(Debug, Clone, Serialize)]
pub struct FaultRecord {
    pub id: String,
    pub app: AppName,
    pub resource_type: Option<String>,
    pub resource_name: Option<String>,
    pub instance_id: Option<String>,
    pub kind: String,
    /// The faulty thing; see [`FaultKey`]. Empty for app-wide faults.
    pub subject: String,
    pub timestamp: Timestamp,
    pub description: String,
}

/// A fault's identity: the thing that is faulty, and in what way.
///
/// Before this existed, every site invented its own notion of sameness —
/// `(kind, instance_id)` here, `(kind, resource_name)` there, `(kind,
/// description)` elsewhere, bare `kind` in one place, and nothing at all in
/// another. Clears were then either too broad (a success for one volume
/// cleared every volume's failure) or too fragile (matching on a `host:port`
/// substring of the description).
///
/// `resource_type`/`resource_name`/`instance_id` remain display metadata.
/// Matching and clearing use this key alone.
// spec: FLT#filing-and-clearing
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FaultKey {
    pub app: AppName,
    pub kind: String,
    /// The faulty thing: a volume id, an image ref, a `host:port`, an
    /// instance hex. Empty when the fault is about the app as a whole.
    pub subject: String,
}

impl FaultKey {
    pub fn new(app: &AppName, kind: impl Into<String>, subject: impl Into<String>) -> Self {
        Self {
            app: app.clone(),
            kind: kind.into(),
            subject: subject.into(),
        }
    }

    /// A fault about the app itself rather than any one thing within it.
    pub fn app_wide(app: &AppName, kind: impl Into<String>) -> Self {
        Self::new(app, kind, "")
    }
}

/// The display metadata that rides along with a fault but takes no part in
/// its identity.
#[derive(Debug, Clone, Default)]
pub struct FaultMeta {
    pub resource_type: Option<String>,
    pub resource_name: Option<String>,
    pub instance_id: Option<String>,
}

impl FaultMeta {
    pub fn instance(resource_type: &str, resource_name: &str, instance_id: &str) -> Self {
        Self {
            resource_type: Some(resource_type.to_owned()),
            resource_name: Some(resource_name.to_owned()),
            instance_id: Some(instance_id.to_owned()),
        }
    }

    pub fn resource(resource_type: &str, resource_name: &str) -> Self {
        Self {
            resource_type: Some(resource_type.to_owned()),
            resource_name: Some(resource_name.to_owned()),
            instance_id: None,
        }
    }
}

// spec: FLTS#fault-records
pub fn file_fault(
    db: &crate::runtime::db::Db,
    app: &AppName,
    resource_type: Option<&str>,
    resource_name: Option<&str>,
    instance_id: Option<&str>,
    kind: &str,
    description: &str,
) -> rusqlite::Result<String> {
    // Sites that have not yet been given an explicit subject derive one the
    // same way migration v53 backfilled the existing rows, so a fault filed
    // before the migration matches the key its site computes after it.
    let subject = instance_id.or(resource_name).unwrap_or("");
    file_keyed(
        db,
        &FaultKey::new(app, kind, subject),
        &FaultMeta {
            resource_type: resource_type.map(str::to_owned),
            resource_name: resource_name.map(str::to_owned),
            instance_id: instance_id.map(str::to_owned),
        },
        description,
    )
    .map(|(id, _)| id)
}

/// File `key` unless an active fault already holds it.
///
/// Returns the fault's id and whether it was newly filed. This is the dedup
/// that four sites hand-rolled as an `already_filed` scan of
/// `list_active_faults`, and that `audit_lag` omitted entirely — so it
/// duplicated without bound.
// spec: FLT#filing-and-clearing
pub fn file_once(
    db: &crate::runtime::db::Db,
    key: &FaultKey,
    meta: &FaultMeta,
    description: &str,
) -> rusqlite::Result<bool> {
    file_keyed(db, key, meta, description).map(|(_, filed)| filed)
}

/// Insert the fault, or return the id of the active one already holding the
/// key. The uniqueness is enforced by a partial unique index rather than by a
/// read-then-write, so concurrent filers cannot both win.
fn file_keyed(
    db: &crate::runtime::db::Db,
    key: &FaultKey,
    meta: &FaultMeta,
    description: &str,
) -> rusqlite::Result<(String, bool)> {
    let id = uuid::Uuid::new_v4().to_string();
    let now = Timestamp::now();
    let timestamp = now.to_string();
    let app = &key.app;
    let kind = key.kind.as_str();
    let resource_type = meta.resource_type.as_deref();
    let resource_name = meta.resource_name.as_deref();
    let instance_id = meta.instance_id.as_deref();
    let inserted = db.conn.execute(
        "INSERT INTO faults (id, app, resource_type, resource_name, instance_id, kind, timestamp, description, subject)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT DO NOTHING",
        rusqlite::params![id, app, resource_type, resource_name, instance_id, kind, timestamp, description, key.subject],
    )?;
    if inserted == 0 {
        // The row that won the conflict can be cleared before this reads it,
        // in which case the key is free again and the caller's fault should
        // be filed rather than reported as a duplicate.
        let existing = db
            .conn
            .query_row(
                &format!(
                    "SELECT {RECORD_COLUMNS} FROM faults
                     WHERE app = ?1 AND kind = ?2 AND subject = ?3 AND cleared_at IS NULL"
                ),
                rusqlite::params![app, kind, key.subject],
                row_to_record,
            )
            .optional()?;
        let Some(held) = existing else {
            return file_keyed(db, key, meta, description);
        };
        if held.description == description {
            return Ok((held.id, false));
        }
        // The same condition, holding differently: a profile that was not
        // loaded is now loaded and denying nothing, a second facility has
        // gone missing. The fault says what it now is, and keeps the time it
        // was filed, which is how long its condition has held.
        // spec: FLT#fault-records
        let updated = db.conn.execute(
            "UPDATE faults SET description = ?1 WHERE id = ?2 AND cleared_at IS NULL",
            rusqlite::params![description, held.id],
        )?;
        if updated == 0 {
            // Cleared between the read and the write, so the key is free.
            return file_keyed(db, key, meta, description);
        }
        warn!(
            app = %app,
            kind,
            resource_type = held.resource_type.as_deref(),
            resource_name = held.resource_name.as_deref(),
            instance_id = held.instance_id.as_deref(),
            "fault re-described: {description}",
        );
        let record = FaultRecord {
            description: description.to_owned(),
            ..held
        };
        emit_filed(&record);
        return Ok((record.id, false));
    }
    warn!(
        app = %app,
        kind, resource_type, resource_name, instance_id, "fault filed: {description}",
    );
    let record = FaultRecord {
        id: id.clone(),
        app: app.clone(),
        resource_type: resource_type.map(str::to_owned),
        resource_name: resource_name.map(str::to_owned),
        instance_id: instance_id.map(str::to_owned),
        kind: kind.to_owned(),
        subject: key.subject.clone(),
        timestamp: now,
        description: description.to_owned(),
    };
    emit_filed(&record);
    Ok((id, true))
}

/// Clear a single fault by ID. The `app` is needed for the event broadcast;
/// pass it from the context that looked up the fault record. The fault's
/// kind is read in the same statement and included in the emitted
/// `FaultCleared` event so clients can render a meaningful summary without
/// having to remember every fault ID they saw.
// spec: FLTS#listing-faults
pub fn clear_fault(
    db: &crate::runtime::db::Db,
    fault_id: &str,
    app: &AppName,
) -> rusqlite::Result<()> {
    clear_fault_by(db, fault_id, app, None)
}

/// Clear a fault on behalf of `actor`, the operator whose request clears it,
/// or of the runtime when `None`.
// spec: EVT#event-objects
pub fn clear_fault_by(
    db: &crate::runtime::db::Db,
    fault_id: &str,
    app: &AppName,
    actor: Option<std::sync::Arc<seedling_protocol::actor::Actor>>,
) -> rusqlite::Result<()> {
    let now = Timestamp::now();
    // Read the kind before the UPDATE — after clearing, the row is no longer
    // "active" but still exists, so this also works post-clear, but reading
    // up-front keeps the happy path to a single pair of statements.
    let kind: Option<String> = db
        .conn
        .query_row("SELECT kind FROM faults WHERE id = ?1", [fault_id], |row| {
            row.get(0)
        })
        .ok();
    let changed = db.conn.execute(
        "UPDATE faults SET cleared_at = ?1 WHERE id = ?2 AND cleared_at IS NULL",
        rusqlite::params![now.to_string(), fault_id],
    )?;
    if changed > 0 {
        emit_cleared(fault_id, app, kind.as_deref().unwrap_or(""), actor);
    }
    Ok(())
}

// spec: FLTS#listing-faults
pub fn list_active_faults(
    db: &crate::runtime::db::Db,
    app: Option<&AppName>,
) -> rusqlite::Result<Vec<FaultRecord>> {
    let mut records = Vec::new();
    match app {
        Some(app_name) => {
            let mut stmt = db.conn.prepare(
                "SELECT id, app, resource_type, resource_name, instance_id, kind, timestamp, description, subject
                 FROM faults WHERE cleared_at IS NULL AND app = ?1
                 ORDER BY timestamp",
            )?;
            let rows = stmt.query_map([app_name], row_to_record)?;
            for row in rows {
                records.push(row?);
            }
        }
        None => {
            let mut stmt = db.conn.prepare(
                "SELECT id, app, resource_type, resource_name, instance_id, kind, timestamp, description, subject
                 FROM faults WHERE cleared_at IS NULL
                 ORDER BY timestamp",
            )?;
            let rows = stmt.query_map([], row_to_record)?;
            for row in rows {
                records.push(row?);
            }
        }
    }
    Ok(records)
}

/// The columns [`row_to_record`] reads, in the order it reads them.
const RECORD_COLUMNS: &str =
    "id, app, resource_type, resource_name, instance_id, kind, timestamp, description, subject";

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<FaultRecord> {
    let ts_str: String = row.get(6)?;
    let timestamp = ts_str
        .parse::<Timestamp>()
        .unwrap_or_else(|_| Timestamp::now());
    Ok(FaultRecord {
        id: row.get(0)?,
        app: row.get(1)?,
        resource_type: row.get(2)?,
        resource_name: row.get(3)?,
        instance_id: row.get(4)?,
        kind: row.get(5)?,
        subject: row.get(8)?,
        timestamp,
        description: row.get(7)?,
    })
}

/// Clear all active faults matching an app + kind. Returns how many were cleared.
// spec: FLTS#listing-faults
/// Clear the active fault holding `key`, if one does, announcing it as any
/// clear is. Returns whether one was cleared.
pub fn clear_fault_by_key(db: &crate::runtime::db::Db, key: &FaultKey) -> rusqlite::Result<bool> {
    let id: Option<String> = db
        .conn
        .query_row(
            "SELECT id FROM faults
             WHERE app = ?1 AND kind = ?2 AND subject = ?3 AND cleared_at IS NULL",
            rusqlite::params![key.app, key.kind, key.subject],
            |row| row.get(0),
        )
        .optional()?;
    match id {
        Some(id) => clear_fault(db, &id, &key.app).map(|()| true),
        None => Ok(false),
    }
}

pub fn clear_faults_by_kind(
    db: &crate::runtime::db::Db,
    app: &AppName,
    kind: &str,
) -> rusqlite::Result<u64> {
    clear_faults_in_scope(db, &FaultScope::AppKind(app.clone(), kind.to_owned()))
}

/// Clear every active fault a scope owns. Returns how many were cleared.
///
/// The scope picks the rows in SQL, so a sweep that clears a kind across every
/// app costs what that kind costs rather than what the whole fault table does.
// spec: FLT#filing-and-clearing
pub fn clear_faults_in_scope(
    db: &crate::runtime::db::Db,
    scope: &FaultScope,
) -> rusqlite::Result<u64> {
    let to_clear = list_active_faults_in_scope(db, scope)?;
    let count = to_clear.len() as u64;
    for f in &to_clear {
        clear_fault(db, &f.id, &f.app)?;
    }
    Ok(count)
}

/// Clear all active faults for an app (used during deregistration).
pub fn clear_all_faults_for_app(
    db: &crate::runtime::db::Db,
    app: &AppName,
) -> rusqlite::Result<()> {
    let to_clear = list_active_faults(db, Some(app))?;
    for f in &to_clear {
        clear_fault(db, &f.id, app)?;
    }
    Ok(())
}

/// The kinds of fault that outlast an uninstall of their app, being about
/// something it leaves in place: the app's definition, the records of its
/// schedules, or the dynamic resources of something that ended.
// spec: FLT#faults-at-the-end-of-an-uninstall
pub const OUTLASTING_UNINSTALL_KINDS: [&str; 10] = [
    "script_error",
    "disallowed_registry",
    "definition_unsupported",
    "definition_source_moved",
    "definition_recheck_failed",
    "canopy_not_enrolled",
    "evaluation_runaway",
    "breaker_state_unreadable",
    "schedule_unreadable",
    OPERATION_CLEANUP_STALLED,
];

/// Clear the faults of an app whose teardown is completing, other than those
/// of [`OUTLASTING_UNINSTALL_KINDS`].
///
/// What is kept is named, rather than what is cleared, so that a new kind is
/// cleared unless it is said to outlast the uninstall: most clearing
/// conditions can no longer come about once the app is gone.
// spec: FLT#faults-at-the-end-of-an-uninstall
pub fn clear_faults_ended_by_uninstall(
    db: &crate::runtime::db::Db,
    app: &AppName,
) -> rusqlite::Result<()> {
    for f in list_active_faults(db, Some(app))? {
        if !OUTLASTING_UNINSTALL_KINDS.contains(&f.kind.as_str()) {
            clear_fault(db, &f.id, app)?;
        }
    }
    Ok(())
}

/// Clear every active fault tied to a specific instance_id. Called when the
/// instance is being torn down — either because the operation that created
/// an ephemeral dynamic resource has finished, or because the resource is
/// being retired. Without this, per-instance faults (image_pull_failed,
/// container_start_failed, …) filed against short-lived Job instances
/// linger forever because nothing ever references the dead instance id again.
// spec: FLTS#listing-faults
pub fn clear_faults_for_instance(
    db: &crate::runtime::db::Db,
    app: &AppName,
    instance_id: &str,
) -> rusqlite::Result<()> {
    let to_clear: Vec<_> = list_active_faults(db, Some(app))?
        .into_iter()
        .filter(|f| f.instance_id.as_deref() == Some(instance_id))
        .collect();
    for f in &to_clear {
        clear_fault(db, &f.id, app)?;
    }
    Ok(())
}

pub fn count_active_faults_for_app(
    db: &crate::runtime::db::Db,
    app: &AppName,
) -> rusqlite::Result<i64> {
    db.conn.query_row(
        "SELECT COUNT(*) FROM faults WHERE app = ?1 AND cleared_at IS NULL",
        [app],
        |r| r.get(0),
    )
}

/// The fault held against an app while an ended operation's dynamic resources
/// are not all torn down a minute after the cleanup began, or while their
/// records cannot be read. Its subject is the operation.
// spec: FLT#app-faults
pub const OPERATION_CLEANUP_STALLED: &str = "operation_cleanup_stalled";

/// Hold [`OPERATION_CLEANUP_STALLED`] for `operation_id` of `app`, logging an
/// error when it is newly filed.
// spec: FLT#app-faults
// spec: OPS#completion
pub fn hold_operation_cleanup_stalled(
    db: &crate::runtime::db::Db,
    app: &AppName,
    operation_id: &str,
    why: &str,
) {
    let key = FaultKey::new(app, OPERATION_CLEANUP_STALLED, operation_id);
    let description =
        format!("the dynamic resources of operation {operation_id} are not torn down: {why}");
    match file_once(db, &key, &FaultMeta::default(), &description) {
        Ok(true) => tracing::error!(
            %app,
            operation_id,
            "the operation's dynamic resources are not torn down; still trying: {why}"
        ),
        Ok(false) => {}
        Err(e) => tracing::error!(
            %app,
            operation_id,
            "could not file {OPERATION_CLEANUP_STALLED} ({why}): {e}"
        ),
    }
}

/// Clear [`OPERATION_CLEANUP_STALLED`] for `operation_id` of `app`, once every
/// dynamic resource of the operation is torn down.
// spec: FLT#app-faults
// spec: OPS#completion
pub fn clear_operation_cleanup_stalled(
    db: &crate::runtime::db::Db,
    app: &AppName,
    operation_id: &str,
) {
    let key = FaultKey::new(app, OPERATION_CLEANUP_STALLED, operation_id);
    if let Err(e) = clear_fault_by_key(db, &key) {
        tracing::warn!(%app, operation_id, "could not clear {OPERATION_CLEANUP_STALLED}: {e}");
    }
}

/// The host fault held while the runtime cannot read the records of the
/// dynamic resources previous runs left to tear down.
// spec: FLT#host-faults
pub const DYNAMIC_RESOURCES_UNREADABLE: &str = "dynamic_resources_unreadable";

fn dynamic_resources_unreadable_key() -> FaultKey {
    FaultKey::app_wide(
        &AppName::new_unchecked("_system"),
        DYNAMIC_RESOURCES_UNREADABLE,
    )
}

/// Hold [`DYNAMIC_RESOURCES_UNREADABLE`], logging an error alongside.
// spec: FLT#host-faults
// spec: SUSP#abandoned-replay
pub fn hold_dynamic_resources_unreadable(db: &crate::runtime::db::Db, why: &str) {
    tracing::error!("cannot read the dynamic resources left to tear down: {why}");
    let description = format!(
        "the records of the dynamic resources previous runs left to tear down cannot be read: {why}"
    );
    if let Err(e) = file_once(
        db,
        &dynamic_resources_unreadable_key(),
        &FaultMeta::default(),
        &description,
    ) {
        tracing::warn!("could not file {DYNAMIC_RESOURCES_UNREADABLE}: {e}");
    }
}

/// Clear [`DYNAMIC_RESOURCES_UNREADABLE`] once those records are read.
// spec: FLT#host-faults
// spec: SUSP#abandoned-replay
pub fn clear_dynamic_resources_unreadable(db: &crate::runtime::db::Db) {
    if let Err(e) = clear_fault_by_key(db, &dynamic_resources_unreadable_key()) {
        tracing::warn!("could not clear {DYNAMIC_RESOURCES_UNREADABLE}: {e}");
    }
}

/// The host fault held while the runtime cannot store a sampling run's samples,
/// roll them up, or remove expired points.
// spec: FLT#host-faults
pub const METRICS_UNRECORDED: &str = "metrics_unrecorded";

fn metrics_unrecorded_key() -> FaultKey {
    FaultKey::app_wide(&AppName::new_unchecked("_system"), METRICS_UNRECORDED)
}

/// Hold [`METRICS_UNRECORDED`], logging an error alongside.
// spec: MTR#sampling
// spec: FLT#host-faults
pub fn hold_metrics_unrecorded(db: &crate::runtime::db::Db, why: &str) {
    tracing::error!("cannot record the sampled metrics: {why}");
    let description = format!("the sampled metrics cannot be recorded: {why}");
    if let Err(e) = file_once(
        db,
        &metrics_unrecorded_key(),
        &FaultMeta::default(),
        &description,
    ) {
        tracing::warn!("could not file {METRICS_UNRECORDED}: {e}");
    }
}

/// Clear [`METRICS_UNRECORDED`] once a sampling run's samples are stored and
/// its roll-ups and removals succeed.
// spec: FLT#host-faults
pub fn clear_metrics_unrecorded(db: &crate::runtime::db::Db) {
    if let Err(e) = clear_fault_by_key(db, &metrics_unrecorded_key()) {
        tracing::warn!("could not clear {METRICS_UNRECORDED}: {e}");
    }
}

/// The fault held against `seedling` while the journal logs cannot be staged.
// spec: FLT#reporting-faults
pub const LOG_STAGING_FAILED: &str = "log_staging_failed";

/// The fault held against `seedling` while a snapshot or view of an app's
/// volumes that a backup run left cannot be taken away. Its subject is the app
/// backup, as `<app>/<type>`.
// spec: FLT#reporting-faults
pub const BACKUP_VIEW_LEFT: &str = "backup_view_left";

fn backup_view_left_key(subject: &str) -> FaultKey {
    let app = crate::runtime::canopy::seedling_app();
    FaultKey::new(&app, BACKUP_VIEW_LEFT, subject)
}

/// Hold [`BACKUP_VIEW_LEFT`] for the app backup `subject` with the latest
/// failure, which names what is left, logging it alongside.
// spec: BKP#freezing-app-volumes
// spec: FLT#reporting-faults
pub fn hold_backup_view_left(db: &crate::runtime::db::Db, subject: &str, why: &str) {
    tracing::error!("a view of volumes left by the backup {subject} was not taken away: {why}");
    let description = format!(
        "a snapshot or view of volumes left by the backup {subject} cannot be taken away: {why}"
    );
    let key = backup_view_left_key(subject);
    if let Err(e) = file_once(db, &key, &FaultMeta::default(), &description) {
        tracing::warn!("could not file {BACKUP_VIEW_LEFT}: {e}");
    }
}

/// Clear [`BACKUP_VIEW_LEFT`] for the app backup `subject` once nothing its
/// runs left remains. Whether it is known not to be held any more.
// spec: FLT#reporting-faults
pub fn clear_backup_view_left(db: &crate::runtime::db::Db, subject: &str) -> bool {
    clear_fault_by_key(db, &backup_view_left_key(subject))
        .inspect_err(|e| tracing::warn!("could not clear {BACKUP_VIEW_LEFT}: {e}"))
        .is_ok()
}

/// The fault filed against `seedling` when journal log entries are lost before
/// a backup holds them.
// spec: FLT#reporting-faults
pub const LOGS_CULLED: &str = "logs_culled";

/// Hold [`LOG_STAGING_FAILED`] with the latest failure, logging it alongside.
// spec: BKP#journal-log-files
// spec: FLT#reporting-faults
pub fn hold_log_staging_failed(db: &crate::runtime::db::Db, why: &str) {
    tracing::error!("cannot stage the journal logs: {why}");
    let key = FaultKey::app_wide(&crate::runtime::canopy::seedling_app(), LOG_STAGING_FAILED);
    let description = format!("the journal logs cannot be staged for backup: {why}");
    let held = file_once(db, &key, &FaultMeta::default(), &description).and_then(|filed| {
        if filed {
            Ok(true)
        } else {
            update_description(db, &key, &description)
        }
    });
    if let Err(e) = held {
        tracing::warn!("could not file {LOG_STAGING_FAILED}: {e}");
    }
}

/// Clear [`LOG_STAGING_FAILED`] once an attempt to stage succeeds.
// spec: FLT#reporting-faults
pub fn clear_log_staging_failed(db: &crate::runtime::db::Db) {
    let key = FaultKey::app_wide(&crate::runtime::canopy::seedling_app(), LOG_STAGING_FAILED);
    if let Err(e) = clear_fault_by_key(db, &key) {
        tracing::warn!("could not clear {LOG_STAGING_FAILED}: {e}");
    }
}

/// File [`LOGS_CULLED`] for a loss of journal log entries, described as
/// `loss`, adding it to the losses the fault already states while it is
/// active.
// spec: FLT#reporting-faults
pub fn record_logs_culled(db: &crate::runtime::db::Db, loss: &str) {
    let app = crate::runtime::canopy::seedling_app();
    let key = FaultKey::app_wide(&app, LOGS_CULLED);
    const LEAD: &str = "journal log entries were lost before a backup held them: ";
    let recorded = (|| {
        let active = list_active_faults(db, Some(&app))?
            .into_iter()
            .find(|f| f.kind == LOGS_CULLED && f.subject.is_empty());
        match active {
            Some(fault) => {
                update_description(db, &key, &format!("{}; {loss}", fault.description)).map(|_| ())
            }
            None => {
                file_once(db, &key, &FaultMeta::default(), &format!("{LEAD}{loss}")).map(|_| ())
            }
        }
    })();
    if let Err(e) = recorded {
        tracing::warn!("could not file {LOGS_CULLED}: {e}");
    }
}

/// The kinds of fault under which the runtime stops acting on the fault's
/// subject until it clears.
// spec: FLT#withholding-faults
pub const WITHHOLDING_KINDS: [&str; 9] = [
    "external_volume_not_mapped",
    "postgres_database_unavailable",
    "volume_not_mappable",
    "crash_loop",
    "health_check_replace_failed",
    "gate_failed",
    "gate_check_unavailable",
    "gate_state_unreadable",
    "volume_update_failed",
];

/// Whether an active fault of `kind` about `subject` is a withholding fault:
/// one of [`WITHHOLDING_KINDS`], or a breaker's fault about the app's
/// definition or a gate's body.
// spec: FLT#withholding-faults
pub fn withholds(kind: &str, subject: &str) -> bool {
    use crate::runtime::breakers;
    if WITHHOLDING_KINDS.contains(&kind) {
        return true;
    }
    (kind == breakers::EVALUATION_RUNAWAY || kind == breakers::BREAKER_STATE_UNREADABLE)
        && breakers::Thing::from_subject(subject).is_some_and(|thing| thing.withholds())
}

/// What an app's active faults come to for its status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaultStanding {
    /// How many faults are active against the app.
    pub active: i64,
    /// Whether any of them is a [withholding fault](withholds).
    pub withholding: bool,
}

pub fn fault_standing(
    db: &crate::runtime::db::Db,
    app: &AppName,
) -> rusqlite::Result<FaultStanding> {
    let mut stmt = db
        .conn
        .prepare_cached("SELECT kind, subject FROM faults WHERE app = ?1 AND cleared_at IS NULL")?;
    let mut active = 0;
    let mut withholding = false;
    for row in stmt.query_map([app], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (kind, subject) = row?;
        active += 1;
        withholding |= withholds(&kind, &subject);
    }
    Ok(FaultStanding {
        active,
        withholding,
    })
}

pub fn count_active_faults(db: &crate::runtime::db::Db) -> rusqlite::Result<i64> {
    db.conn.query_row(
        "SELECT COUNT(*) FROM faults WHERE cleared_at IS NULL",
        [],
        |r| r.get(0),
    )
}

/// How many faults are active, other than those of the kinds `except`.
pub fn count_active_faults_except(
    db: &crate::runtime::db::Db,
    except: &[&str],
) -> rusqlite::Result<i64> {
    let excluded = serde_json::to_string(except).expect("kinds serialise");
    db.conn.query_row(
        "SELECT COUNT(*) FROM faults
         WHERE cleared_at IS NULL AND kind NOT IN (SELECT value FROM json_each(?1))",
        [excluded],
        |r| r.get(0),
    )
}

/// Which active faults a [`sync_faults`] call owns, and may therefore clear.
///
/// Scoping is what keeps a converge call from clearing kinds it knows nothing
/// about: a sweep that computes every currently-conflicting `(host, port)`
/// must not treat the absence of an unrelated key as a reason to clear
/// one.
// spec: FLT#filing-and-clearing
#[derive(Debug, Clone)]
pub enum FaultScope {
    /// Every active fault of this kind, across all apps. For conditions
    /// computed globally each tick, such as ingress conflicts.
    Kind(String),
    /// Every active fault of this kind belonging to one app.
    AppKind(AppName, String),
}

impl FaultScope {
    fn owns(&self, record: &FaultRecord) -> bool {
        match self {
            Self::Kind(kind) => record.kind == *kind,
            Self::AppKind(app, kind) => record.app == *app && record.kind == *kind,
        }
    }

    fn kind(&self) -> &str {
        match self {
            Self::Kind(kind) | Self::AppKind(_, kind) => kind,
        }
    }
}

/// Replace the description of the active fault holding `key`, and say whether
/// one did. For a fault whose description carries a count that moves while it
/// stays active.
pub fn update_description(
    db: &crate::runtime::db::Db,
    key: &FaultKey,
    description: &str,
) -> rusqlite::Result<bool> {
    let changed = db.conn.execute(
        "UPDATE faults SET description = ?1
         WHERE app = ?2 AND kind = ?3 AND subject = ?4 AND cleared_at IS NULL",
        rusqlite::params![description, key.app, key.kind, key.subject],
    )?;
    Ok(changed > 0)
}

/// Whether any active fault of `kind` is filed, anywhere.
///
/// For a sweep that would otherwise do its whole pass only to find nothing to
/// file and nothing to clear.
pub fn any_active_fault_of_kind(db: &crate::runtime::db::Db, kind: &str) -> rusqlite::Result<bool> {
    db.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM faults WHERE cleared_at IS NULL AND kind = ?1)",
        [kind],
        |row| row.get::<_, i64>(0).map(|n| n != 0),
    )
}

/// The active faults a scope owns, filtered in SQL.
///
/// A global sweep such as ingress conflicts runs every tick; reading every
/// active fault in the database and discarding all but one kind would make
/// that cost grow with the total fault count rather than with the kind's.
pub fn list_active_faults_in_scope(
    db: &crate::runtime::db::Db,
    scope: &FaultScope,
) -> rusqlite::Result<Vec<FaultRecord>> {
    match scope {
        FaultScope::Kind(kind) => {
            let mut stmt = db.conn.prepare(&format!(
                "SELECT {RECORD_COLUMNS} FROM faults
                 WHERE cleared_at IS NULL AND kind = ?1
                 ORDER BY timestamp"
            ))?;
            stmt.query_map([kind], row_to_record)?.collect()
        }
        FaultScope::AppKind(app, kind) => {
            let mut stmt = db.conn.prepare(&format!(
                "SELECT {RECORD_COLUMNS} FROM faults
                 WHERE cleared_at IS NULL AND app = ?1 AND kind = ?2
                 ORDER BY timestamp"
            ))?;
            stmt.query_map(rusqlite::params![app, kind], row_to_record)?
                .collect()
        }
    }
}

/// What a [`sync_faults`] call did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncOutcome {
    pub filed: usize,
    pub cleared: usize,
}

/// Converge the active faults within `scope` to exactly `current`.
///
/// Files the keys in `current` that are not active, clears the active ones
/// that are no longer in `current`. `describe` supplies a description for each
/// newly-filed key.
///
/// This replaces the two in-memory prev-set diffs in the reconciler, which
/// cleared only `prior \ current` where `prior` was a `Reconciler` field that
/// starts empty on every daemon start — the faults are in the database, so one
/// filed before a restart could never clear. Comparing against the persisted
/// active set instead is restart-safe by construction: there is no warm-up
/// state to reconstruct and none to forget to persist.
// spec: FLT#filing-and-clearing
pub fn sync_faults(
    db: &crate::runtime::db::Db,
    scope: &FaultScope,
    current: &std::collections::BTreeMap<FaultKey, (FaultMeta, String)>,
) -> rusqlite::Result<SyncOutcome> {
    let active = list_active_faults_in_scope(db, scope)?;

    let mut outcome = SyncOutcome::default();

    for record in &active {
        let key = FaultKey::new(&record.app, record.kind.clone(), record.subject.clone());
        if !current.contains_key(&key) {
            clear_fault(db, &record.id, &record.app)?;
            outcome.cleared += 1;
        }
    }

    for (key, (meta, description)) in current {
        debug_assert!(
            scope.owns(&FaultRecord {
                id: String::new(),
                app: key.app.clone(),
                resource_type: None,
                resource_name: None,
                instance_id: None,
                kind: key.kind.clone(),
                subject: key.subject.clone(),
                timestamp: Timestamp::now(),
                description: String::new(),
            }),
            "sync_faults given a key outside its own scope: {key:?}"
        );
        if file_once(db, key, meta, description)? {
            outcome.filed += 1;
        }
    }

    Ok(outcome)
}

#[cfg(test)]
mod tests;
