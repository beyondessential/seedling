use seedling_protocol::names::{ActionName, AppName};

use super::*;
use crate::defs::resource::ResourceKind;
use crate::runtime::barrier::{ActionLogEntry, BarrierRecord, CallKind, OperationId};
use crate::runtime::db::Db;
use crate::runtime::identity::{InstanceId, InstanceVariant, ResourceInstance};
use crate::runtime::lifecycle::LifecycleState;

fn app_name(s: &str) -> AppName {
    AppName::new(s).unwrap()
}

fn action_name(s: &str) -> ActionName {
    ActionName::new(s).unwrap()
}

fn dep(app: &str, name: &str) -> ResourceInstance {
    ResourceInstance::new_singleton(app_name(app), ResourceKind::Deployment, name)
}

// -----------------------------------------------------------------------
// Current operation
// -----------------------------------------------------------------------

// spec: OPS#persistence
// spec: OPS#interrupted-operations
#[test]
fn a_gate_run_is_persisted_and_read_back_as_a_gate_run() {
    use crate::runtime::secrets::Cipher;
    use seedling_protocol::{events::OperationTarget, names::GateName};

    let db = Db::open_in_memory().unwrap();
    let cipher = Cipher::for_tests();
    let op = CurrentOperation {
        operation_id: OperationId("gate-run".into()),
        app: app_name("myapp"),
        target: OperationTarget::Gate(GateName::new("migrate").unwrap()),
        generation: 7,
    };
    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();
    let loaded = load_current_operation(&db).unwrap().unwrap();
    assert_eq!(loaded.target, op.target);
    assert_eq!(loaded.generation, 7);

    save_current_operation(
        &db,
        &cipher,
        &CurrentOperation {
            target: action_name("start").into(),
            ..op
        },
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        load_current_operation(&db).unwrap().unwrap().target,
        action_name("start").into(),
        "a later action's record replaces the gate run's, leaving no gate behind"
    );
}

// spec: OPS#concurrency
#[test]
fn a_queued_gate_run_is_restored_as_a_gate_run_in_order() {
    use crate::runtime::{scheduler::QueuedOperation, secrets::Cipher};
    use seedling_protocol::{events::OperationTarget, names::GateName};

    let db = Db::open_in_memory().unwrap();
    let cipher = Cipher::for_tests();
    let queued = |app: &str, id: &str, target: OperationTarget| QueuedOperation {
        app: app_name(app),
        target,
        operation_id: OperationId(id.into()),
        params: crate::runtime::param_map::ParamMap::default(),
        generation: 3,
        trigger: "gate".into(),
        actor: None,
    };
    let gate = OperationTarget::Gate(GateName::new("migrate").unwrap());
    save_queued_operation(&db, &cipher, &queued("one", "a", gate.clone())).unwrap();
    save_queued_operation(
        &db,
        &cipher,
        &queued("two", "b", action_name("backup").into()),
    )
    .unwrap();

    let restored = load_queued_operations(&db, &cipher).unwrap();
    assert_eq!(
        restored.iter().map(|q| &q.target).collect::<Vec<_>>(),
        vec![&gate, &action_name("backup").into()]
    );
}

// spec: OPS#persistence
#[test]
fn a_row_naming_both_an_action_and_a_gate_is_refused() {
    let db = Db::open_in_memory().unwrap();
    let both = db.conn.execute(
        "INSERT INTO current_operation (singleton, operation_id, app, action_name, gate)
         VALUES (1, 'x', 'myapp', 'backup', 'migrate')",
        [],
    );
    assert!(
        both.is_err(),
        "an operation runs an action or a gate, not both"
    );
}

// spec: HIST#durability
// spec: OPS#initiating-events
#[test]
fn save_and_load_current_operation() {
    use crate::runtime::secrets::Cipher;

    let db = Db::open_in_memory().unwrap();
    let cipher = Cipher::for_tests();
    let op = CurrentOperation {
        operation_id: OperationId("test-op-id".into()),
        app: app_name("myapp"),
        target: action_name("start").into(),
        generation: 4,
    };
    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();
    let loaded = load_current_operation(&db).unwrap().unwrap();
    assert_eq!(loaded.operation_id.0, "test-op-id");
    assert_eq!(loaded.app, "myapp");
    assert_eq!(loaded.target, action_name("start").into());
    assert_eq!(loaded.generation, 4);
}

#[test]
fn load_current_operation_returns_none_when_empty() {
    let db = Db::open_in_memory().unwrap();
    assert!(load_current_operation(&db).unwrap().is_none());
}

#[test]
fn clear_current_operation_removes_record() {
    use crate::runtime::secrets::Cipher;

    let db = Db::open_in_memory().unwrap();
    let cipher = Cipher::for_tests();
    let op = CurrentOperation {
        operation_id: OperationId("op-1".into()),
        app: app_name("app"),
        target: action_name("start").into(),
        generation: 1,
    };
    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();
    clear_current_operation(&db).unwrap();
    assert!(load_current_operation(&db).unwrap().is_none());
}

// spec: OPS#cancel-persistence
#[test]
fn cancel_requested_round_trips_through_db() {
    use crate::runtime::secrets::Cipher;

    let db = Db::open_in_memory().unwrap();
    let cipher = Cipher::for_tests();
    let op = CurrentOperation {
        operation_id: OperationId("op-c1".into()),
        app: app_name("app"),
        target: action_name("reindex").into(),
        generation: 1,
    };
    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();

    // Fresh rows default to cancel_requested = false.
    assert!(!load_cancel_requested(&db).unwrap());

    // Matching op_id: flag flips and persists.
    let flipped = set_cancel_requested(&db, &OperationId("op-c1".into())).unwrap();
    assert!(flipped);
    assert!(load_cancel_requested(&db).unwrap());

    // Non-matching op_id: no-op (a later op with a different id must not
    // inherit the cancel from a stale row).
    clear_current_operation(&db).unwrap();
    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();
    let flipped = set_cancel_requested(&db, &OperationId("other-op".into())).unwrap();
    assert!(!flipped);
    assert!(!load_cancel_requested(&db).unwrap());

    // No current_operation row at all: load returns false; set returns false.
    clear_current_operation(&db).unwrap();
    assert!(!load_cancel_requested(&db).unwrap());
    let flipped = set_cancel_requested(&db, &OperationId("op-c1".into())).unwrap();
    assert!(!flipped);
}

// spec: OPS#operation-scoped-volumes
#[test]
fn volume_bindings_persist_with_the_current_operation() {
    let db = Db::open_in_memory().unwrap();
    let cipher = crate::runtime::secrets::Cipher::for_tests();
    assert!(
        load_current_operation_volume_bindings(&db)
            .unwrap()
            .is_empty()
    );

    let op = CurrentOperation {
        operation_id: OperationId("backup-op".into()),
        app: app_name("myapp"),
        target: action_name("backup").into(),
        generation: 1,
    };
    let mut params = serde_json::Map::new();
    params.insert(
        "dest_volume".into(),
        serde_json::json!("seedling-op-backupop-0"),
    );
    let bindings = OperationVolumeBindings::from([(
        "seedling-op-backupop-0".to_owned(),
        crate::defs::volume::OperationVolumeBinding {
            host_path: "/srv/site/backups".into(),
            read_only: true,
        },
    )]);
    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::from_values(params.clone()),
        &bindings,
    )
    .unwrap();
    assert_eq!(
        load_current_operation_volume_bindings(&db).unwrap(),
        bindings
    );

    // A later save without bindings leaves none behind.
    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::from_values(params.clone()),
        &Default::default(),
    )
    .unwrap();
    assert!(
        load_current_operation_volume_bindings(&db)
            .unwrap()
            .is_empty()
    );

    db.conn
        .execute(
            "UPDATE current_operation SET volume_bindings = 'not json'",
            [],
        )
        .unwrap();
    assert!(
        load_current_operation_volume_bindings(&db).is_err(),
        "an unreadable record is not an empty one"
    );
}

// spec: OPS#persistence
#[test]
fn operation_params_round_trip_through_cipher() {
    use crate::runtime::secrets::Cipher;

    let db = Db::open_in_memory().unwrap();
    let cipher = Cipher::for_tests();
    let op = CurrentOperation {
        operation_id: OperationId("restore-op".into()),
        app: app_name("myapp"),
        target: action_name("restore").into(),
        generation: 1,
    };
    let mut params = serde_json::Map::new();
    params.insert("passphrase".into(), serde_json::json!("hunter2"));
    params.insert("bucket".into(), serde_json::json!("my-backups"));

    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::from_values(params.clone()),
        &Default::default(),
    )
    .unwrap();

    // Metadata loads via the normal path.
    let meta = load_current_operation(&db).unwrap().unwrap();
    assert_eq!(meta.target, action_name("restore").into());

    // Params decrypt back to the original map.
    let restored = load_current_operation_params(&db, &cipher)
        .unwrap()
        .unwrap();
    assert_eq!(
        restored,
        crate::runtime::param_map::ParamMap::from_values(params)
    );

    // Clearing the row clears the ciphertext too.
    clear_current_operation(&db).unwrap();
    assert!(
        load_current_operation_params(&db, &cipher)
            .unwrap()
            .is_none()
    );
}

// spec: OPS#persistence
#[test]
fn empty_params_round_trip() {
    use crate::runtime::secrets::Cipher;

    let db = Db::open_in_memory().unwrap();
    let cipher = Cipher::for_tests();
    let op = CurrentOperation {
        operation_id: OperationId("start-op".into()),
        app: app_name("myapp"),
        target: action_name("start").into(),
        generation: 1,
    };
    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();

    // Empty params map round-trips through the cipher without losing
    // identity; replay restores it as an empty map, not as None.
    let restored = load_current_operation_params(&db, &cipher)
        .unwrap()
        .unwrap();
    assert!(restored.is_empty());
}

#[test]
fn save_overwrites_previous_current_operation() {
    use crate::runtime::secrets::Cipher;

    let db = Db::open_in_memory().unwrap();
    let cipher = Cipher::for_tests();
    let op1 = CurrentOperation {
        operation_id: OperationId("op-1".into()),
        app: app_name("app"),
        target: action_name("start").into(),
        generation: 1,
    };
    let op2 = CurrentOperation {
        operation_id: OperationId("op-2".into()),
        app: app_name("app"),
        target: action_name("stop").into(),
        generation: 1,
    };
    save_current_operation(
        &db,
        &cipher,
        &op1,
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();
    save_current_operation(
        &db,
        &cipher,
        &op2,
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();
    let loaded = load_current_operation(&db).unwrap().unwrap();
    assert_eq!(loaded.operation_id.0, "op-2");
    assert_eq!(loaded.target, action_name("stop").into());
}

// -----------------------------------------------------------------------
// Instance registry
// -----------------------------------------------------------------------

// spec: IDN#instance-identity
#[test]
fn insert_and_find_instance() {
    let db = Db::open_in_memory().unwrap();
    let instance = dep("myapp", "web");
    insert_instance(&db, &instance).unwrap();

    let found = find_instance(&db, instance.id).unwrap().unwrap();
    assert_eq!(found.id, instance.id);
    assert_eq!(found.app, "myapp");
    assert_eq!(found.name.as_deref(), Some("web"));
    assert_eq!(found.display_name, instance.display_name);
}

// spec: IDN#instance-identity
#[test]
fn find_instance_returns_none_for_unknown_id() {
    let db = Db::open_in_memory().unwrap();
    let id = InstanceId::generate();
    assert!(find_instance(&db, id).unwrap().is_none());
}

// spec: IDN#instance-identity
#[test]
fn insert_instance_is_idempotent() {
    let db = Db::open_in_memory().unwrap();
    let instance = dep("myapp", "web");
    insert_instance(&db, &instance).unwrap();
    insert_instance(&db, &instance).unwrap();
    let found = find_instance(&db, instance.id).unwrap().unwrap();
    assert_eq!(found.id, instance.id);
}

// spec: IDN#instance-identity
#[test]
fn get_or_create_singleton_creates_on_first_call() {
    let db = Db::open_in_memory().unwrap();
    let instance = get_or_create_singleton(
        &db,
        &app_name("myapp"),
        ResourceKind::Deployment,
        Some("web"),
    )
    .unwrap();
    assert_eq!(instance.app, "myapp");
    assert_eq!(instance.name.as_deref(), Some("web"));
    assert_eq!(instance.variant, InstanceVariant::Singleton);
}

// spec: IDN#instance-identity
#[test]
fn get_or_create_singleton_returns_same_id_on_second_call() {
    let db = Db::open_in_memory().unwrap();
    let a = get_or_create_singleton(
        &db,
        &app_name("myapp"),
        ResourceKind::Deployment,
        Some("web"),
    )
    .unwrap();
    let b = get_or_create_singleton(
        &db,
        &app_name("myapp"),
        ResourceKind::Deployment,
        Some("web"),
    )
    .unwrap();
    assert_eq!(a.id, b.id);
    assert_eq!(a.display_name, b.display_name);
}

// spec: IDN#instance-identity
// spec: IDN#job-instances
// Every static Job had the nil id, which is the registry's primary key, so
// the second one on a host was never recorded and could not be resolved.
#[test]
fn every_static_job_on_a_host_is_recorded_with_an_id_it_keeps() {
    let db = Db::open_in_memory().unwrap();
    let resolve = |app: &str, name: &str| {
        get_or_create_singleton(&db, &app_name(app), ResourceKind::Job, Some(name)).unwrap()
    };
    let jobs = [("one", "migrate"), ("two", "migrate"), ("two", "seed")];
    let created = jobs.map(|(app, name)| resolve(app, name));

    let ids: std::collections::HashSet<_> = created.iter().map(|job| job.id).collect();
    assert_eq!(ids.len(), jobs.len());
    assert_eq!(jobs.map(|(app, name)| resolve(app, name)), created);
}

// spec: IDN#instance-identity
// A static Job recorded before static Jobs had ids of their own holds the nil
// id, and an instance's id and display name never change.
#[test]
fn a_static_job_already_recorded_keeps_its_id_beside_new_ones() {
    let db = Db::open_in_memory().unwrap();
    let recorded = ResourceInstance {
        id: InstanceId(uuid::Uuid::nil()),
        app: app_name("one"),
        kind: ResourceKind::Job,
        name: Some("migrate".to_owned()),
        variant: InstanceVariant::Singleton,
        display_name: "one-migrate-00000000".to_owned(),
    };
    insert_instance(&db, &recorded).unwrap();

    let resolve = |app: &str| {
        get_or_create_singleton(&db, &app_name(app), ResourceKind::Job, Some("migrate")).unwrap()
    };
    assert_eq!(resolve("one"), recorded);
    assert_ne!(resolve("two").id, recorded.id);
}

// spec: IDN#job-instances
// The instance an action starts of a Job the definition also declares is
// another instance of that Job. Recorded as the one the Job keeps, it was
// dropped wherever the Job already had one, and its observations were held
// against an instance the registry did not have.
#[test]
fn a_job_an_operation_starts_is_recorded_beside_the_one_the_job_keeps() {
    let db = Db::open_in_memory().unwrap();
    let kept =
        get_or_create_singleton(&db, &app_name("one"), ResourceKind::Job, Some("migrate")).unwrap();
    let id = InstanceId::generate();
    let started = ResourceInstance {
        id,
        app: app_name("one"),
        kind: ResourceKind::Job,
        name: Some("migrate".to_owned()),
        variant: InstanceVariant::Scaled,
        display_name: format!("one-migrate-{}", id.display_suffix()),
    };

    insert_observation(&db, &started, "container_running", &serde_json::json!({})).unwrap();

    assert_eq!(find_instance(&db, id).unwrap().as_ref(), Some(&started));
    assert_eq!(query_observations(&db, &started).unwrap().len(), 1);
    assert!(query_observations(&db, &kept).unwrap().is_empty());
    assert_eq!(
        get_or_create_singleton(&db, &app_name("one"), ResourceKind::Job, Some("migrate")).unwrap(),
        kept,
        "the Job keeps the instance it had"
    );
}

// spec: IDN#instance-identity
// Recording an instance as the one its resource keeps, where the resource
// keeps another, is a caller claiming an identity that is taken: it is
// reported, where it used to be dropped without a word.
#[test]
fn an_instance_recorded_in_place_of_one_a_resource_keeps_is_reported() {
    let db = Db::open_in_memory().unwrap();
    let kept =
        get_or_create_singleton(&db, &app_name("one"), ResourceKind::Job, Some("migrate")).unwrap();
    let id = InstanceId::generate();
    let claimant = ResourceInstance {
        id,
        display_name: format!("one-migrate-{}", id.display_suffix()),
        ..kept.clone()
    };

    let error = insert_instance(&db, &claimant).unwrap_err();

    assert!(
        matches!(error, rusqlite::Error::SqliteFailure(..)),
        "a clash is reported as the constraint failure it is, not as {error}"
    );
    assert!(find_instance(&db, id).unwrap().is_none());
    assert_eq!(find_instance(&db, kept.id).unwrap().as_ref(), Some(&kept));
}

// spec: IDN#instance-identity
#[test]
fn find_instances_for_group_returns_all_scaled() {
    let db = Db::open_in_memory().unwrap();
    let a = ResourceInstance::new_scaled(app_name("myapp"), ResourceKind::Deployment, "web");
    let b = ResourceInstance::new_scaled(app_name("myapp"), ResourceKind::Deployment, "web");
    insert_instance(&db, &a).unwrap();
    insert_instance(&db, &b).unwrap();

    let found = find_instances_for_group(
        &db,
        &app_name("myapp"),
        ResourceKind::Deployment,
        Some("web"),
    )
    .unwrap();
    assert_eq!(found.len(), 2);
    let ids: std::collections::HashSet<_> = found.iter().map(|i| i.id).collect();
    assert!(ids.contains(&a.id));
    assert!(ids.contains(&b.id));
}

// -----------------------------------------------------------------------
// World observations
// -----------------------------------------------------------------------

// spec: HIST#world-observation-history
// spec: HIST#observations
#[test]
fn insert_and_retrieve_observation() {
    let db = Db::open_in_memory().unwrap();
    let resource = dep("app", "web");
    insert_observation(&db, &resource, "container_created", &serde_json::json!({})).unwrap();

    let obs = query_observations(&db, &resource).unwrap();
    assert_eq!(obs.len(), 1);
    assert_eq!(obs[0].obs_kind, "container_created");
    assert_eq!(obs[0].resource.id, resource.id);
}

// spec: HIST#observations
#[test]
fn observations_ordered_by_recorded_at() {
    let db = Db::open_in_memory().unwrap();
    let resource = dep("app", "web");
    insert_observation(&db, &resource, "container_created", &serde_json::json!({})).unwrap();
    insert_observation(&db, &resource, "container_running", &serde_json::json!({})).unwrap();

    let obs = query_observations(&db, &resource).unwrap();
    assert_eq!(obs.len(), 2);
    assert_eq!(obs[0].obs_kind, "container_created");
    assert_eq!(obs[1].obs_kind, "container_running");
}

// spec: HIST#observations
#[test]
fn observations_with_tied_timestamp_return_in_insertion_order() {
    let db = Db::open_in_memory().unwrap();
    let resource = dep("app", "web");
    let kinds = [
        "container_created",
        "container_running",
        "health_check_pass",
        "health_check_fail",
        "stop_sent",
        "container_exited",
        "container_removed",
    ];
    // Insert in this exact order, then force every row to share the same
    // recorded_at so the secondary id ordering is the only signal.
    for k in kinds {
        insert_observation(&db, &resource, k, &serde_json::json!({})).unwrap();
    }
    db.conn
        .execute(
            "UPDATE world_observations SET recorded_at = 1 WHERE instance_id = ?1",
            [resource.id.to_hex()],
        )
        .unwrap();

    let obs = query_observations(&db, &resource).unwrap();
    let observed_kinds: Vec<&str> = obs.iter().map(|o| o.obs_kind.as_str()).collect();
    assert_eq!(observed_kinds, kinds);
}

// spec: HIST#observations
#[test]
fn observations_scoped_to_instance_id() {
    let db = Db::open_in_memory().unwrap();
    let web = dep("app", "web");
    let api = dep("app", "api");
    insert_observation(&db, &web, "container_created", &serde_json::json!({})).unwrap();
    insert_observation(&db, &api, "container_running", &serde_json::json!({})).unwrap();

    let web_obs = query_observations(&db, &web).unwrap();
    assert_eq!(web_obs.len(), 1);
    assert_eq!(web_obs[0].obs_kind, "container_created");

    let api_obs = query_observations(&db, &api).unwrap();
    assert_eq!(api_obs.len(), 1);
    assert_eq!(api_obs[0].obs_kind, "container_running");
}

// spec: HIST#observations
#[test]
fn observations_empty_for_unknown_instance() {
    let db = Db::open_in_memory().unwrap();
    let resource = dep("app", "web");
    let obs = query_observations(&db, &resource).unwrap();
    assert!(obs.is_empty());
}

// -----------------------------------------------------------------------
// Autonomous operations
// -----------------------------------------------------------------------

// spec: HIST#autonomous-operations-log
// spec: HIST#autonomous-operations
// spec: HIST#operation-provenance
#[test]
fn insert_and_retrieve_autonomous_operation() {
    let db = Db::open_in_memory().unwrap();
    let resource = dep("app", "web");
    let prov = Provenance {
        observation_ids: vec![1, 2],
        rule: "health-check-failed".into(),
    };
    let id = insert_autonomous_operation(&db, resource.id, "restart", &prov).unwrap();
    assert!(id > 0);

    let ops = query_autonomous_operations(&db, resource.id).unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].resource_id, resource.id);
    assert_eq!(ops[0].operation, "restart");
    assert!(ops[0].outcome.is_none());
}

// spec: HIST#autonomous-operations
#[test]
fn complete_autonomous_operation_sets_outcome() {
    let db = Db::open_in_memory().unwrap();
    let resource = dep("app", "web");
    let prov = Provenance {
        observation_ids: vec![],
        rule: "test".into(),
    };
    let id = insert_autonomous_operation(&db, resource.id, "restart", &prov).unwrap();
    complete_autonomous_operation(&db, id, "success").unwrap();

    let ops = query_autonomous_operations(&db, resource.id).unwrap();
    assert_eq!(ops[0].outcome.as_deref(), Some("success"));
    assert!(ops[0].completed_at.is_some());
}

// spec: HIST#autonomous-operations
#[test]
fn complete_autonomous_operation_with_error() {
    let db = Db::open_in_memory().unwrap();
    let resource = dep("app", "web");
    let prov = Provenance {
        observation_ids: vec![],
        rule: "test".into(),
    };
    let id = insert_autonomous_operation(&db, resource.id, "restart", &prov).unwrap();
    complete_autonomous_operation(&db, id, "error: container exited 1").unwrap();

    let ops = query_autonomous_operations(&db, resource.id).unwrap();
    assert_eq!(ops[0].outcome.as_deref(), Some("error: container exited 1"));
}

// spec: HIST#autonomous-operations
#[test]
fn autonomous_operations_scoped_to_instance_id() {
    let db = Db::open_in_memory().unwrap();
    let web = dep("app", "web");
    let api = dep("app", "api");
    let prov = Provenance {
        observation_ids: vec![],
        rule: "test".into(),
    };
    insert_autonomous_operation(&db, web.id, "restart", &prov).unwrap();
    insert_autonomous_operation(&db, api.id, "rebuild", &prov).unwrap();

    let web_ops = query_autonomous_operations(&db, web.id).unwrap();
    assert_eq!(web_ops.len(), 1);
    assert_eq!(web_ops[0].operation, "restart");

    let api_ops = query_autonomous_operations(&db, api.id).unwrap();
    assert_eq!(api_ops.len(), 1);
    assert_eq!(api_ops[0].operation, "rebuild");
}

// -----------------------------------------------------------------------
// Action log
// -----------------------------------------------------------------------

fn make_entry(
    call_index: usize,
    call_kind: CallKind,
    barrier: Option<BarrierRecord>,
) -> ActionLogEntry {
    ActionLogEntry {
        call_index,
        call_kind,
        resources: vec![dep("app", "web")],
        barriers: barrier.into_iter().collect(),
        extra: None,
        begun: false,
    }
}

// spec: HIST#action-execution-log
// spec: HIST#action-calls
#[test]
fn insert_and_load_action_log_entry_without_barrier() {
    let db = Db::open_in_memory().unwrap();
    let op = OperationId("op-1".into());
    let entry = make_entry(0, CallKind::Start, None);
    insert_action_log_entry(&db, &op, &app_name("myapp"), &action_name("start"), &entry).unwrap();

    let loaded = load_action_log(&db, &op).unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].call_index, 0);
    assert!(matches!(loaded[0].call_kind, CallKind::Start));
    assert!(loaded[0].barrier(0).is_none());
}

// spec: HIST#action-calls
#[test]
fn insert_and_load_action_log_entry_with_barrier() {
    let db = Db::open_in_memory().unwrap();
    let op = OperationId("op-1".into());
    let barrier = BarrierRecord {
        seq: 0,
        required_state: LifecycleState::Ready,
        deadline_secs: Some(30),
        satisfied: false,
        started_at_secs: Some(1000),
    };
    let entry = make_entry(0, CallKind::Start, Some(barrier));
    insert_action_log_entry(&db, &op, &app_name("myapp"), &action_name("start"), &entry).unwrap();

    let loaded = load_action_log(&db, &op).unwrap();
    let b = loaded[0].barrier(0).unwrap();
    assert_eq!(b.required_state, LifecycleState::Ready);
    assert_eq!(b.deadline_secs, Some(30));
    assert!(!b.satisfied);
    assert_eq!(b.started_at_secs, Some(1000));
}

// spec: RCN#reconciliation-loop
#[test]
fn barrier_satisfaction_update_via_replace() {
    let db = Db::open_in_memory().unwrap();
    let op = OperationId("op-1".into());
    let barrier = BarrierRecord {
        seq: 0,
        required_state: LifecycleState::Ready,
        deadline_secs: Some(30),
        satisfied: false,
        started_at_secs: Some(1000),
    };
    let entry = make_entry(0, CallKind::Start, Some(barrier));
    insert_action_log_entry(&db, &op, &app_name("myapp"), &action_name("start"), &entry).unwrap();

    let satisfied_entry = ActionLogEntry {
        call_index: 0,
        call_kind: CallKind::Start,
        resources: vec![dep("app", "web")],
        barriers: vec![BarrierRecord {
            seq: 0,
            required_state: LifecycleState::Ready,
            deadline_secs: Some(30),
            satisfied: true,
            started_at_secs: Some(1000),
        }],
        extra: None,
        begun: false,
    };
    insert_action_log_entry(
        &db,
        &op,
        &app_name("myapp"),
        &action_name("start"),
        &satisfied_entry,
    )
    .unwrap();

    let loaded = load_action_log(&db, &op).unwrap();
    assert_eq!(loaded.len(), 1, "INSERT OR REPLACE should not duplicate");
    assert!(loaded[0].barrier(0).unwrap().satisfied);
}

// spec: HIST#action-calls
#[test]
fn action_log_multiple_entries_ordered_by_call_index() {
    let db = Db::open_in_memory().unwrap();
    let op = OperationId("op-1".into());
    for i in [2usize, 0, 1] {
        insert_action_log_entry(
            &db,
            &op,
            &app_name("myapp"),
            &action_name("start"),
            &make_entry(i, CallKind::Start, None),
        )
        .unwrap();
    }
    let loaded = load_action_log(&db, &op).unwrap();
    assert_eq!(loaded.len(), 3);
    assert_eq!(loaded[0].call_index, 0);
    assert_eq!(loaded[1].call_index, 1);
    assert_eq!(loaded[2].call_index, 2);
}

// spec: HIST#action-calls
#[test]
fn action_log_scoped_to_operation_id() {
    let db = Db::open_in_memory().unwrap();
    let op1 = OperationId("op-1".into());
    let op2 = OperationId("op-2".into());
    insert_action_log_entry(
        &db,
        &op1,
        &app_name("myapp"),
        &action_name("start"),
        &make_entry(0, CallKind::Start, None),
    )
    .unwrap();
    insert_action_log_entry(
        &db,
        &op2,
        &app_name("myapp"),
        &action_name("start"),
        &make_entry(0, CallKind::Stop, None),
    )
    .unwrap();

    let loaded1 = load_action_log(&db, &op1).unwrap();
    assert_eq!(loaded1.len(), 1);
    assert!(matches!(loaded1[0].call_kind, CallKind::Start));

    let loaded2 = load_action_log(&db, &op2).unwrap();
    assert_eq!(loaded2.len(), 1);
    assert!(matches!(loaded2[0].call_kind, CallKind::Stop));
}

fn ensure_faults_init() {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::runtime::faults::init(seedling_protocol::events::new_event_channel());
        }));
    });
}

// spec: GC#instance-retirement
#[test]
fn delete_instance_clears_observations_and_faults_atomically() {
    ensure_faults_init();
    let db = Db::open_in_memory().unwrap();
    let inst = dep("app", "web");

    insert_instance(&db, &inst).unwrap();
    insert_observation(&db, &inst, "container_running", &serde_json::json!({})).unwrap();
    insert_observation(&db, &inst, "container_removed", &serde_json::json!({})).unwrap();
    let inst_hex = inst.id.to_hex();
    crate::runtime::faults::file_fault(
        &db,
        &app_name("app"),
        Some("Deployment"),
        Some("web"),
        Some(&inst_hex),
        "health_check_failed",
        "boom",
    )
    .unwrap();
    let prov = Provenance {
        observation_ids: vec![],
        rule: "test".into(),
    };
    insert_autonomous_operation(&db, inst.id, "restart", &prov).unwrap();

    delete_instance(&db, inst.id).unwrap();

    let registry_count: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM resource_instances WHERE id = ?1",
            [&inst_hex],
            |r| r.get(0),
        )
        .unwrap();
    let obs_count: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM world_observations WHERE instance_id = ?1",
            [&inst_hex],
            |r| r.get(0),
        )
        .unwrap();
    let fault_count: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM faults WHERE instance_id = ?1",
            [&inst_hex],
            |r| r.get(0),
        )
        .unwrap();

    let op_count: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM autonomous_operations WHERE instance_id = ?1",
            [&inst_hex],
            |r| r.get(0),
        )
        .unwrap();

    assert_eq!(registry_count, 0, "registry row deleted");
    assert_eq!(obs_count, 0, "observations deleted");
    assert_eq!(fault_count, 0, "faults deleted");
    assert_eq!(op_count, 0, "autonomous operations deleted");
}

// spec: HIST#autonomous-operations
#[test]
fn incomplete_autonomous_operations_are_interrupted_and_completed_ones_kept() {
    let db = Db::open_in_memory().unwrap();
    let inst = dep("app", "web");
    let prov = Provenance {
        observation_ids: vec![],
        rule: "test".into(),
    };
    let done = insert_autonomous_operation(&db, inst.id, "restart", &prov).unwrap();
    complete_autonomous_operation(&db, done, "ok").unwrap();
    insert_autonomous_operation(&db, inst.id, "start", &prov).unwrap();

    assert_eq!(interrupt_incomplete_autonomous_operations(&db).unwrap(), 1);

    let ops = query_autonomous_operations(&db, inst.id).unwrap();
    let outcomes: Vec<_> = ops.iter().map(|o| o.outcome.as_deref()).collect();
    assert_eq!(outcomes, [Some("ok"), Some(INTERRUPTED_OUTCOME)]);
    assert!(ops.iter().all(|o| o.completed_at.is_some()));
    assert_eq!(interrupt_incomplete_autonomous_operations(&db).unwrap(), 0);
}

// spec: TRD#uninstall-scope
// `seedling-{app}-` is not prefix-free: both app names and resource names may
// contain hyphens, so uninstalling `app` matched every unit belonging to a
// sibling called `app-db`, and the retry branch reset and stopped that
// healthy sibling's units every tick while the uninstall never completed.
#[test]
fn display_names_are_scoped_to_their_own_app() {
    let db = Db::open_in_memory().expect("open");

    let instance = |app: &str, name: &str| ResourceInstance {
        id: InstanceId::generate(),
        app: AppName::new(app).unwrap(),
        kind: ResourceKind::Deployment,
        name: Some(name.to_owned()),
        variant: InstanceVariant::Singleton,
        display_name: format!("{app}-{name}"),
    };

    let app = instance("app", "web");
    let sibling = instance("app-db", "web");
    insert_instance(&db, &app).expect("insert app");
    insert_instance(&db, &sibling).expect("insert sibling");

    let names = display_names_for_app(&db, &AppName::new("app").unwrap()).expect("query");
    assert_eq!(names, vec!["app-web".to_owned()]);
    // The sibling's unit is `seedling-app-db-web.service`, which starts with
    // `seedling-app-` — the exact match is what excludes it.
    assert!(
        format!("seedling-{}.service", sibling.display_name).starts_with("seedling-app-"),
        "precondition: the sibling really does match the old prefix"
    );
}

// spec: HIST#durability
// The replay path re-saves the operation row immediately after the daemon has
// read the cancel flag. Under INSERT OR REPLACE — delete-then-insert — that
// reverted `cancel_requested` to its default, silently dropping a
// cancellation while the operation it cancelled was still in flight. The
// column is owned by `set_cancel_requested`, not by this writer.
#[test]
fn re_saving_the_operation_preserves_a_cancel_request() {
    use crate::runtime::secrets::Cipher;

    let db = Db::open_in_memory().unwrap();
    let cipher = Cipher::for_tests();
    let op = CurrentOperation {
        operation_id: OperationId("op-cancel".into()),
        app: app_name("app"),
        target: action_name("migrate").into(),
        generation: 1,
    };

    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();
    assert!(set_cancel_requested(&db, &OperationId("op-cancel".into())).unwrap());
    assert!(load_cancel_requested(&db).unwrap());

    // The same operation is re-saved, as the replay path does.
    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();

    assert!(
        load_cancel_requested(&db).unwrap(),
        "a writer must not reset a column another writer owns"
    );
}

// spec: HIST#durability
// The kind column is written on one side and parsed on the other, so a
// variant missing from the parse turns a persisted row into a conversion
// failure. `ExternalService` was exactly that: the reconciler writes those
// rows, and `find_instance` could not read them back.
#[test]
fn every_resource_kind_round_trips_through_the_kind_column() {
    use super::{parse_resource_kind, resource_kind_str};
    use crate::defs::resource::ResourceKind;

    for kind in [
        ResourceKind::Parameter,
        ResourceKind::Service,
        ResourceKind::Ingress,
        ResourceKind::Deployment,
        ResourceKind::Job,
        ResourceKind::Volume,
        ResourceKind::ExternalVolume,
        ResourceKind::ExternalService,
        ResourceKind::Action,
    ] {
        let s = resource_kind_str(kind);
        assert_eq!(
            parse_resource_kind(s).expect("must parse what we write"),
            kind,
            "round trip failed for {kind:?}"
        );
        // The column has existing rows written with Debug, so the spelling
        // must not drift from it.
        assert_eq!(s, format!("{kind:?}"), "spelling changed for {kind:?}");
    }
}

// spec: SUSP#barrier-anchoring
#[test]
fn a_row_written_before_an_entry_held_several_barriers_still_loads_its_wait() {
    // Rows written before the barriers column existed carry their one
    // record in the four barrier_* columns and nothing in `barriers`. An
    // operation suspended across the upgrade has to come back with the wait
    // it was already timing, or its deadline restarts from the upgrade.
    let db = Db::open_in_memory().unwrap();
    let op = OperationId("op-legacy".into());
    let resources = serde_json::to_string(&vec![dep("app", "web")]).unwrap();

    db.conn
        .execute(
            "INSERT INTO action_log
                 (recorded_at, operation_id, app, action_name, call_index, call_kind,
                  resources, barrier_state, barrier_deadline, barrier_satisfied,
                  barrier_started_at, extra, barriers)
             VALUES (?1, ?2, 'myapp', 'start', 0, 'Start', ?3, 'Ready', 30, 0, 1000, NULL, NULL)",
            rusqlite::params![0_i64, op.0, resources],
        )
        .unwrap();

    let loaded = load_action_log(&db, &op).unwrap();
    assert_eq!(loaded.len(), 1);
    let barrier = loaded[0]
        .barrier(0)
        .expect("the one record it carries reads as the call's first barrier");
    assert_eq!(barrier.required_state, LifecycleState::Ready);
    assert_eq!(barrier.deadline_secs, Some(30));
    assert!(!barrier.satisfied);
    assert_eq!(
        barrier.started_at_secs,
        Some(1000),
        "the wait it was already timing carries over"
    );
}

// spec: HIST#observations
#[test]
fn observations_for_a_group_come_back_per_instance_in_order() {
    let db = Db::open_in_memory().unwrap();
    let web = dep("app", "web");
    let api = dep("app", "api");
    let absent = dep("app", "absent");
    for inst in [&web, &api] {
        insert_instance(&db, inst).unwrap();
    }
    for kind in ["container_running", "health_check_pass"] {
        insert_observation(&db, &web, kind, &serde_json::json!({})).unwrap();
    }
    insert_observation(&db, &api, "container_removed", &serde_json::json!({})).unwrap();

    let got = query_observations_for(&db, &[web.clone(), api.clone(), absent.clone()]).unwrap();

    let kinds = |inst: &ResourceInstance| -> Vec<String> {
        got[&inst.id].iter().map(|o| o.obs_kind.clone()).collect()
    };
    assert_eq!(kinds(&web), ["container_running", "health_check_pass"]);
    assert_eq!(kinds(&api), ["container_removed"]);
    assert!(
        got[&absent.id].is_empty(),
        "an instance with no observations is present and empty, not missing"
    );

    // Each instance's own history, matched one at a time, is what the
    // batched read returns for it.
    for inst in [&web, &api] {
        let one: Vec<String> = query_observations(&db, inst)
            .unwrap()
            .iter()
            .map(|o| o.obs_kind.clone())
            .collect();
        assert_eq!(one, kinds(inst), "{}", inst.display_name);
    }
}

// spec: OPS#cancel-persistence
// spec: OPS#unreadable-operation-state
#[test]
fn the_persisted_operation_state_carries_a_persisted_cancel() {
    use crate::runtime::secrets::Cipher;

    let db = Db::open_in_memory().unwrap();
    let cipher = Cipher::for_tests();
    let op = CurrentOperation {
        operation_id: OperationId("op-cancelled".into()),
        app: app_name("myapp"),
        target: action_name("start").into(),
        generation: 1,
    };
    save_current_operation(
        &db,
        &cipher,
        &op,
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();
    assert!(!read_operation_state(&db, &cipher).unwrap().cancel_requested);

    assert!(set_cancel_requested(&db, &OperationId("op-cancelled".into())).unwrap());
    assert!(read_operation_state(&db, &cipher).unwrap().cancel_requested);
}

// spec: LCY#external-volumes
#[test]
fn an_external_volumes_state_is_the_one_held_for_it_and_no_observation_changes_it() {
    let db = Db::open_in_memory().unwrap();
    let volume =
        ResourceInstance::new_singleton(app_name("myapp"), ResourceKind::ExternalVolume, "data");
    insert_instance(&db, &volume).unwrap();

    let state = |db: &Db| read_lifecycle(db, &volume).unwrap();
    assert_eq!(state(&db), (LifecycleState::Pending, None));

    insert_observation(&db, &volume, "volume_ready", &serde_json::json!({})).unwrap();
    assert_eq!(
        state(&db).0,
        LifecycleState::Pending,
        "an observation is not where an external volume's state comes from"
    );

    set_external_volume_state(&db, &volume, LifecycleState::Ready).unwrap();
    let (held, since) = state(&db);
    assert_eq!(held, LifecycleState::Ready);

    set_external_volume_state(&db, &volume, LifecycleState::Ready).unwrap();
    assert_eq!(
        state(&db).1,
        since,
        "holding the same state again is no transition"
    );

    set_external_volume_state(&db, &volume, LifecycleState::Unscheduled).unwrap();
    assert_eq!(state(&db).0, LifecycleState::Unscheduled);

    delete_instance(&db, volume.id).unwrap();
    let rows: i64 = db
        .conn
        .query_row("SELECT COUNT(*) FROM external_volume_states", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(rows, 0);
}

fn op(id: &str) -> CurrentOperation {
    CurrentOperation {
        operation_id: OperationId(id.into()),
        app: app_name("myapp"),
        target: action_name("start").into(),
        generation: 1,
    }
}

fn save(db: &Db, cipher: &crate::runtime::secrets::Cipher, id: &str) {
    save_current_operation(
        db,
        cipher,
        &op(id),
        &crate::runtime::param_map::ParamMap::default(),
        &Default::default(),
    )
    .unwrap();
}

fn seed_of(db: &Db, cipher: &crate::runtime::secrets::Cipher, id: &str) -> [u8; 32] {
    *load_operation_seed(db, cipher, &OperationId(id.into()))
        .unwrap()
        .expose()
}

// spec: SEC#operation-seeds
#[test]
fn an_operation_keeps_the_seed_first_drawn_for_it() {
    let db = Db::open_in_memory().unwrap();
    let cipher = crate::runtime::secrets::Cipher::for_tests();
    save(&db, &cipher, "op-1");
    let first = seed_of(&db, &cipher, "op-1");
    assert_eq!(first, seed_of(&db, &cipher, "op-1"));
    save(&db, &cipher, "op-1");
    assert_eq!(
        first,
        seed_of(&db, &cipher, "op-1"),
        "a replay's save keeps the seed on record"
    );

    save(&db, &cipher, "op-2");
    assert_ne!(
        first,
        seed_of(&db, &cipher, "op-2"),
        "the next operation draws its own"
    );
    assert!(load_operation_seed(&db, &cipher, &OperationId("op-1".into())).is_err());
}

// spec: SEC#operation-seeds
#[test]
fn an_unreadable_operation_seed_is_not_replaced() {
    let db = Db::open_in_memory().unwrap();
    let other_key = crate::runtime::secrets::Cipher::for_tests_with(&[3; 32]);
    save(&db, &other_key, "op-1");
    seed_of(&db, &other_key, "op-1");
    let cipher = crate::runtime::secrets::Cipher::for_tests();
    let id = OperationId("op-1".into());
    assert!(load_operation_seed(&db, &cipher, &id).is_err());
    assert!(load_operation_seed(&db, &cipher, &id).is_err());
}

// spec: OPS#persistence
#[test]
fn a_persisted_version_param_is_restored_as_a_version() {
    use crate::{
        defs::{
            param_def::ParsedValue,
            purl::Purl,
            url::Url,
            version::{SemVer, Version},
        },
        runtime::{param_map::ParamMap, secrets::Cipher},
    };

    let db = Db::open_in_memory().unwrap();
    let cipher = Cipher::for_tests();
    let op = CurrentOperation {
        operation_id: OperationId("upgrade-op".into()),
        app: app_name("myapp"),
        target: action_name("upgrade").into(),
        generation: 1,
    };
    let mut params = ParamMap::default();
    params.insert_parsed(
        "base".into(),
        ParsedValue::Version(Version::parse("v16.4").unwrap()),
    );
    params.insert_parsed(
        "release".into(),
        ParsedValue::SemVer(SemVer::parse("2.1.0").unwrap()),
    );
    params.insert_parsed("canary".into(), ParsedValue::Bool(true));
    params.insert_parsed(
        "package".into(),
        ParsedValue::Purl(Purl::parse("pkg:npm/foo@1.0?arch=x64").unwrap()),
    );
    params.insert_parsed(
        "database".into(),
        ParsedValue::Url(Url::parse("postgres://db.internal:5432/app").unwrap()),
    );

    save_current_operation(&db, &cipher, &op, &params, &Default::default()).unwrap();
    let restored = load_current_operation_params(&db, &cipher)
        .unwrap()
        .expect("params on record");
    assert_eq!(restored, params);

    let delivered = restored.to_rhai().unwrap();
    let base = delivered["base"]
        .clone()
        .try_cast::<Version>()
        .expect("a Version");
    assert_eq!(base.to_string(), "v16.4");
    let release = delivered["release"]
        .clone()
        .try_cast::<SemVer>()
        .expect("a SemVer");
    assert_eq!(release.to_string(), "2.1.0");
    assert!(delivered["canary"].as_bool().unwrap());
    let package = delivered["package"].clone().cast::<rhai::Map>();
    let version = package["version"]
        .clone()
        .try_cast::<Version>()
        .expect("a purl's version is a Version");
    assert_eq!(version.to_string(), "1.0");
    assert_eq!(package["name"].clone().into_string().unwrap(), "foo");
    assert_eq!(
        package["qualifiers"].clone().cast::<rhai::Map>()["arch"]
            .clone()
            .into_string()
            .unwrap(),
        "x64"
    );
    let database = delivered["database"].clone().cast::<rhai::Map>();
    assert_eq!(database["port"].as_int().unwrap(), 5432);
    assert_eq!(
        database["host"].clone().into_string().unwrap(),
        "db.internal"
    );
}
