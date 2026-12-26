use std::{sync::Arc, time::Duration};

use seedling_protocol::{events::OiEvent, names::PostgresClusterName};
use serde_json::{Value, json};

use super::StartedWith;
use crate::{
    defs::resource::ResourceKind,
    oi::test_support::TestOi,
    runtime::{
        apps::AppPhase,
        definition::Source,
        generations, history,
        identity::{InstanceId, ResourceInstance},
    },
    system::{
        stub::StubContainerRuntime,
        types::{ExecOutput, INSTANCE_LABEL, RESTART_GEN_LABEL},
    },
};

const IMAGE: &str = "ghcr.io/cloudnative-pg/postgresql:18.1-minimal-trixie";
const KEY: &str = "_postgres/main";

fn create(oi: &TestOi, params: Value) -> Result<Value, (String, String)> {
    oi.call("/postgres/clusters/create", params)
}

fn created(oi: &TestOi) {
    create(oi, json!({ "name": "main", "base_image": IMAGE })).expect("the cluster is created");
}

fn listed(oi: &TestOi) -> Vec<Value> {
    oi.call("/postgres/clusters/list", json!({}))
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

/// A harness and the container runtime under it, so a test can plant the
/// containers the reconciler would create.
fn with_containers() -> (TestOi, Arc<StubContainerRuntime>) {
    let dir = tempfile::tempdir().unwrap();
    let containers = Arc::new(StubContainerRuntime::new(dir.keep().join("vols")));
    (
        TestOi::with_container_runtime(containers.clone()),
        containers,
    )
}

/// A harness whose base images report `probe` when run.
fn probing(probe: &str) -> TestOi {
    let (oi, containers) = with_containers();
    containers.set_one_shot_output(ExecOutput::ok(probe));
    oi
}

/// Stand in for the reconciler's teardown: once the cluster's app is being
/// uninstalled, report it uninstalled.
fn tear_down_when_asked(oi: &TestOi) -> std::thread::JoinHandle<()> {
    let phase = Arc::clone(&oi.state.registry.read().get(KEY).unwrap().phase);
    std::thread::spawn(move || {
        for _ in 0..200 {
            let mut phase = phase.lock();
            if *phase == AppPhase::Uninstalling {
                *phase = AppPhase::NotInstalled;
                return;
            }
            drop(phase);
            std::thread::sleep(Duration::from_millis(25));
        }
    })
}

// spec: PGM#creating-a-cluster
// spec: PGM#listing-clusters
// spec: PGCL#clusters
#[test]
fn a_created_cluster_is_listed_with_its_image_major_and_defaults() {
    let oi = TestOi::new();
    let mut events = oi.state.event_tx.subscribe();
    created(&oi);

    let clusters = listed(&oi);
    assert_eq!(clusters.len(), 1);
    let main = &clusters[0];
    assert_eq!(main["name"], "main");
    assert_eq!(main["key"], KEY);
    assert_eq!(main["major"], 18);
    assert_eq!(main["base_image"], IMAGE);
    assert_eq!(main["budget_weight"], 1.0);
    assert_eq!(main["priority"], "high");
    assert_eq!(main["databases"], 0);
    // Nothing answers on the stub's socket.
    assert_eq!(main["state"], "starting");
    assert_eq!(main["version"], Value::Null);

    let event = std::iter::from_fn(|| events.try_recv().ok())
        .find(|e| matches!(e, OiEvent::PostgresClusterCreated { .. }))
        .map(|e| serde_json::to_value(e).unwrap())
        .expect("the creation is announced");
    assert_eq!(event["cluster"], "main");
    assert_eq!(event["major"], 18);
    assert_eq!(event["base_image"], IMAGE);
}

/// The state each listed cluster is in, by name.
fn states(oi: &TestOi) -> Vec<(String, String)> {
    listed(oi)
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap().to_owned(),
                c["state"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

// spec: PGCL#cluster-states
#[test]
fn only_a_cluster_whose_key_holds_a_crash_loop_is_listed_failed() {
    let oi = TestOi::new();
    created(&oi);
    create(&oi, json!({ "name": "other", "base_image": IMAGE })).unwrap();
    oi.state.db.call(|db| {
        let key = seedling_protocol::names::PostgresClusterName::new("main")
            .unwrap()
            .key();
        crate::runtime::faults::file_fault(db, &key, None, None, None, "crash_loop", "test")
            .unwrap();
    });
    assert_eq!(
        states(&oi),
        [
            ("main".to_owned(), "failed".to_owned()),
            ("other".to_owned(), "starting".to_owned()),
        ]
    );
}

/// A server on the cluster's socket that accepts connections and then says
/// nothing, as [`probe`](crate::runtime::postgres::probe)'s own test models:
/// every connection to it runs out the probe's whole window.
#[cfg(unix)]
struct SilentServer {
    _listener: Arc<std::os::unix::net::UnixListener>,
}

#[cfg(unix)]
impl SilentServer {
    fn on(oi: &TestOi, cluster: &str) -> Self {
        let name = PostgresClusterName::new(cluster).unwrap();
        let socket = oi
            .state
            .driver
            .volume_store
            .postgres_socket_dir(&name)
            .join(format!(
                ".s.PGSQL.{}",
                crate::runtime::postgres::paths::PORT
            ));
        let listener = Arc::new(std::os::unix::net::UnixListener::bind(socket).unwrap());
        let accepting = Arc::clone(&listener);
        std::thread::spawn(move || {
            let mut held = Vec::new();
            while let Ok((stream, _)) = accepting.accept() {
                held.push(stream);
            }
        });
        Self {
            _listener: listener,
        }
    }
}

/// A cluster whose state its phase and faults settle is never connected to,
/// so a server of its own that never answers costs the listing nothing.
// spec: PGCL#cluster-states
// spec: PGM#listing-clusters
#[cfg(unix)]
#[test]
fn the_listing_connects_only_to_the_clusters_whose_state_is_unsettled() {
    let oi = TestOi::new();
    for name in ["looping", "running", "stopping"] {
        create(&oi, json!({ "name": name, "base_image": IMAGE })).unwrap();
    }
    oi.state.db.call(|db| {
        let key = PostgresClusterName::new("looping").unwrap().key();
        crate::runtime::faults::file_fault(db, &key, None, None, None, "crash_loop", "test")
            .unwrap();
    });
    *oi.state
        .registry
        .read()
        .get("_postgres/stopping")
        .unwrap()
        .phase
        .lock() = AppPhase::Uninstalling;

    // Only `running` is connected to, and nothing listens on its socket.
    let _silent = ["looping", "stopping"].map(|name| SilentServer::on(&oi, name));
    let started = std::time::Instant::now();
    assert_eq!(
        states(&oi),
        [
            ("looping".to_owned(), "failed".to_owned()),
            ("running".to_owned(), "starting".to_owned()),
            ("stopping".to_owned(), "stopped".to_owned()),
        ]
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a settled cluster was connected to: the listing took {:?}",
        started.elapsed()
    );
}

/// Two clusters that accept connections and never answer cost the listing one
/// probe window between them, not one each.
// spec: PGM#listing-clusters
#[cfg(unix)]
#[test]
fn clusters_that_never_answer_are_connected_to_at_once() {
    let oi = TestOi::new();
    for name in ["one", "two"] {
        create(&oi, json!({ "name": name, "base_image": IMAGE })).unwrap();
    }
    let _silent = ["one", "two"].map(|name| SilentServer::on(&oi, name));

    let started = std::time::Instant::now();
    assert_eq!(
        states(&oi),
        [
            ("one".to_owned(), "unknown".to_owned()),
            ("two".to_owned(), "unknown".to_owned()),
        ]
    );
    // One window is ten seconds, two in turn would be twenty.
    assert!(
        started.elapsed() < Duration::from_secs(16),
        "the clusters were connected to in turn: the listing took {:?}",
        started.elapsed()
    );
}

// spec: PGCL#cluster-states
#[test]
fn faults_that_cannot_be_read_leave_every_listed_cluster_unknown() {
    let oi = TestOi::new();
    created(&oi);
    create(&oi, json!({ "name": "other", "base_image": IMAGE })).unwrap();
    oi.state.db.call(|db| {
        db.conn
            .execute_batch("ALTER TABLE faults RENAME TO faults_unreadable")
            .unwrap();
    });
    assert_eq!(
        states(&oi),
        [
            ("main".to_owned(), "unknown".to_owned()),
            ("other".to_owned(), "unknown".to_owned()),
        ]
    );
}

// spec: PGCL#clusters
#[test]
fn a_cluster_runs_its_workloads_under_its_key_with_its_data_socket_and_settings_bound() {
    let oi = TestOi::new();
    created(&oi);
    let reg = oi.state.registry.read();
    let entry = reg
        .get(KEY)
        .expect("the cluster's workloads are registered");
    assert_eq!(*entry.phase.lock(), AppPhase::Installed);
    drop(reg);

    let store = &oi.state.driver.volume_store;
    let name = seedling_protocol::names::PostgresClusterName::new("main").unwrap();
    assert!(store.exists(&crate::runtime::postgres::paths::data_volume(&name)));
    assert!(store.postgres_socket_dir(&name).is_dir());
    let key = name.key();
    let resolved =
        crate::system::actuator::try_resolve_external_volumes(&oi.state.db, store, &key).unwrap();
    assert_eq!(resolved.len(), 3);
    // spec: PGCL#settings
    let conf = &resolved[&seedling_protocol::names::ExternalVolumeName::new_unchecked(
        crate::runtime::postgres::paths::CONF_VOLUME,
    )];
    assert!(conf.read_only);
}

// spec: PGM#creating-a-cluster
#[test]
fn a_cluster_needs_a_base_image_while_the_catalog_lists_none() {
    let oi = TestOi::new();
    let (code, _) = create(&oi, json!({ "name": "main" })).unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(listed(&oi).is_empty());
}

// spec: PGCL#clusters
#[test]
fn a_major_before_18_is_refused() {
    let oi = TestOi::new();
    let (code, _) = create(
        &oi,
        json!({ "name": "main", "base_image": IMAGE, "major": 17 }),
    )
    .unwrap_err();
    assert_eq!(code, "requirements_invalid");
}

// spec: PGCL#images
#[test]
fn an_image_of_another_major_than_asked_is_refused() {
    let oi = TestOi::new();
    let (code, message) = create(
        &oi,
        json!({ "name": "main", "base_image": IMAGE, "major": 19 }),
    )
    .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("18.1"), "{message}");
    assert!(listed(&oi).is_empty());
}

// spec: PGCL#clusters
#[test]
fn an_image_of_postgres_17_is_refused() {
    let oi = probing("postgres (PostgreSQL) 17.6\n999\n999\n");
    let (code, _) = create(&oi, json!({ "name": "main", "base_image": IMAGE })).unwrap_err();
    assert_eq!(code, "requirements_invalid");
}

// spec: PGCL#images
#[test]
fn an_image_whose_major_cannot_be_determined_is_refused_and_leaves_nothing() {
    let oi = probing("nginx version: nginx/1.29\n");
    let (code, _) = create(&oi, json!({ "name": "main", "base_image": IMAGE })).unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(listed(&oi).is_empty());
    assert!(oi.state.registry.read().get(KEY).is_none());
}

// spec: PGCL#clusters
#[test]
fn no_two_clusters_share_a_name() {
    let oi = TestOi::new();
    created(&oi);
    let (code, _) = create(&oi, json!({ "name": "main", "base_image": IMAGE })).unwrap_err();
    assert_eq!(code, "requirements_invalid");
}

/// Hold the cluster `main`'s data as a deletion would, returning the hold's id.
fn hold_data(oi: &TestOi) -> String {
    let name = PostgresClusterName::new("main").unwrap();
    let held = oi
        .block_on(oi.state.driver.volume_store.hold_as(
            &crate::runtime::postgres::paths::data_volume(&name),
            "data",
            KEY,
            "Postgres cluster main deleted",
        ))
        .unwrap()
        .expect("there is data to hold");
    held.id.to_string()
}

// spec: PGM#deleting-a-cluster
#[test]
fn a_deletion_retried_after_holding_the_data_reports_that_hold() {
    let oi = TestOi::new();
    created(&oi);
    // An earlier attempt held the data and then failed to remove the record.
    let held_id = hold_data(&oi);
    let teardown = tear_down_when_asked(&oi);

    let result = oi
        .call("/postgres/clusters/delete", json!({ "name": "main" }))
        .unwrap();
    teardown.join().unwrap();

    assert_eq!(result["deleted"], true);
    assert_eq!(result["held_id"], held_id);
}

// spec: PGM#deleting-a-cluster
#[test]
fn a_hold_left_by_an_earlier_cluster_of_the_name_is_not_reported() {
    let oi = TestOi::new();
    left_unrecorded(&oi);
    hold_data(&oi);
    std::thread::sleep(Duration::from_millis(5));
    created(&oi);
    // This cluster's data is gone, held by nothing.
    let name = PostgresClusterName::new("main").unwrap();
    std::fs::remove_dir_all(
        oi.state
            .driver
            .volume_store
            .path(&crate::runtime::postgres::paths::data_volume(&name)),
    )
    .unwrap();
    let teardown = tear_down_when_asked(&oi);

    let result = oi
        .call("/postgres/clusters/delete", json!({ "name": "main" }))
        .unwrap();
    teardown.join().unwrap();

    assert_eq!(result["deleted"], true);
    assert_eq!(result["held_id"], Value::Null);
}

// spec: PGM#requests
#[test]
fn a_malformed_cluster_name_is_refused() {
    let oi = TestOi::new();
    for name in ["ab", "_postgres", "has/slash"] {
        let (code, _) = create(&oi, json!({ "name": name, "base_image": IMAGE })).unwrap_err();
        assert_eq!(code, "requirements_invalid", "{name}");
    }
}

// spec: PGCL#clusters
#[test]
fn a_cluster_named_like_an_app_is_kept_apart_from_it() {
    let oi = TestOi::with_app("main");
    created(&oi);

    let apps = oi.call("/apps/list", json!({})).unwrap();
    let names: Vec<_> = apps
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["main"]);
    assert_eq!(listed(&oi).len(), 1);
}

// spec: FLTS#listing-faults
// spec: FLTS#listing-restarts
#[test]
fn faults_and_restarts_take_a_clusters_key() {
    let oi = TestOi::new();
    created(&oi);
    let faults = oi.call("/faults/list", json!({ "app": KEY })).unwrap();
    assert!(faults.as_array().unwrap().is_empty());
    let cleared = oi.call("/faults/clear", json!({ "app": KEY })).unwrap();
    assert_eq!(cleared["app"], KEY);
    let restarts = oi.call("/restarts/list", json!({ "app": KEY })).unwrap();
    assert!(restarts.as_array().unwrap().is_empty());

    let (code, _) = oi
        .call("/faults/list", json!({ "app": "_postgres/other" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: PGCL#cluster-key
#[test]
fn a_malformed_key_or_app_name_is_refused_by_its_noun() {
    let oi = TestOi::new();
    let refusal = |app: &str| oi.call("/faults/list", json!({ "app": app })).unwrap_err();
    assert_eq!(
        refusal("_postgres/../etc"),
        (
            "requirements_invalid".to_owned(),
            "invalid cluster key \"_postgres/../etc\": invalid name '../etc': must be 3 to 63 \
             characters matching ^[a-zA-Z][a-zA-Z0-9-]{1,61}[a-zA-Z0-9]$"
                .to_owned()
        )
    );
    assert_eq!(
        refusal("ab"),
        (
            "requirements_invalid".to_owned(),
            "invalid app name \"ab\": invalid name 'ab': must be 3 to 63 characters matching \
             ^[a-zA-Z][a-zA-Z0-9-]{1,61}[a-zA-Z0-9]$"
                .to_owned()
        )
    );
}

// spec: PGM#changing-a-cluster
// spec: PRIO#priority-setting
#[test]
fn an_update_changes_priority_and_weight_and_announces_them() {
    let oi = TestOi::new();
    created(&oi);
    let mut events = oi.state.event_tx.subscribe();
    oi.call(
        "/postgres/clusters/update",
        json!({ "name": "main", "priority": "low", "budget_weight": 0.5 }),
    )
    .unwrap();
    let main = &listed(&oi)[0];
    assert_eq!(main["priority"], "low");
    assert_eq!(main["budget_weight"], 0.5);

    let event = std::iter::from_fn(|| events.try_recv().ok())
        .find(|e| matches!(e, OiEvent::PostgresClusterUpdated { .. }))
        .map(|e| serde_json::to_value(e).unwrap())
        .expect("the change is announced");
    assert_eq!(
        event["changes"],
        json!({ "priority": "low", "budget_weight": 0.5 })
    );
}

// spec: PGM#changing-a-cluster
#[test]
fn an_update_refuses_a_weight_of_zero_and_an_unknown_cluster() {
    let oi = TestOi::new();
    created(&oi);
    let (code, _) = oi
        .call(
            "/postgres/clusters/update",
            json!({ "name": "main", "budget_weight": 0 }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    let (code, _) = oi
        .call(
            "/postgres/clusters/update",
            json!({ "name": "other", "priority": "low" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: PGM#deleting-a-cluster
// spec: PGCL#cluster-deletion
#[test]
fn a_deleted_cluster_is_gone_and_its_data_held_under_its_key() {
    let oi = TestOi::new();
    created(&oi);
    let mut events = oi.state.event_tx.subscribe();
    let teardown = tear_down_when_asked(&oi);

    let result = oi
        .call("/postgres/clusters/delete", json!({ "name": "main" }))
        .unwrap();
    teardown.join().unwrap();
    assert_eq!(result["deleted"], true);
    let held_id = result["held_id"]
        .as_str()
        .expect("the data is held")
        .to_owned();

    assert!(listed(&oi).is_empty());
    assert!(oi.state.registry.read().get(KEY).is_none());
    let held = oi.call("/volumes/held/list", json!({})).unwrap();
    let held = held
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == held_id)
        .expect("the held volume is listed")
        .clone();
    assert_eq!(held["app"], KEY);
    assert_eq!(held["volume_name"], "data");

    let event = std::iter::from_fn(|| events.try_recv().ok())
        .find(|e| matches!(e, OiEvent::PostgresClusterDeleted { .. }))
        .map(|e| serde_json::to_value(e).unwrap())
        .expect("the deletion is announced");
    assert_eq!(event["held_id"], held_id);

    // The name is free again.
    created(&oi);
}

/// Map `shop`'s database `orders` to the cluster `main`, with another of its
/// databases held there.
fn mapped_and_held(oi: &TestOi) {
    oi.call(
        "/apps/create",
        json!({ "app": "shop", "script": r#"app.postgres("orders");"# }),
    )
    .unwrap();
    oi.call(
        "/postgres/databases/map",
        json!({ "app": "shop", "database": "orders", "cluster": "main" }),
    )
    .unwrap();
    oi.state.db.call(|db| {
        db.conn
            .execute_batch(
                "INSERT INTO postgres_held_databases VALUES \
                 ('6f0d8e4a-1c2b-4f6e-9a3d-0123456789ab', 'clinic', 'records', 'main', \
                  'clinic_records_held_1', 'clinic_records', 'uninstall', NULL, 'held', \
                  '2026-12-20T00:00:00Z')",
            )
            .unwrap();
    });
}

fn mappings(oi: &TestOi) -> usize {
    oi.state
        .db
        .call(|db| crate::runtime::postgres::mappings::list(db).unwrap().len())
}

fn held_databases(oi: &TestOi) -> usize {
    oi.call("/postgres/held/list", json!({}))
        .unwrap()
        .as_array()
        .unwrap()
        .len()
}

// spec: PGM#deleting-a-cluster
// spec: PGCL#cluster-deletion
#[test]
fn a_cluster_deleted_with_its_mappings_takes_them_and_its_held_databases_with_it() {
    let oi = TestOi::new();
    created(&oi);
    mapped_and_held(&oi);
    let mut events = oi.state.event_tx.subscribe();
    assert_eq!(listed(&oi)[0]["held_databases"], 1);

    let (code, message) = oi
        .call("/postgres/clusters/delete", json!({ "name": "main" }))
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("shop/orders"), "{message}");

    let teardown = tear_down_when_asked(&oi);
    let result = oi
        .call(
            "/postgres/clusters/delete",
            json!({ "name": "main", "unmap": true }),
        )
        .unwrap();
    teardown.join().unwrap();

    assert_eq!(
        result["unmapped"],
        json!([{ "app": "shop", "database": "orders" }])
    );
    assert!(listed(&oi).is_empty());
    assert_eq!(mappings(&oi), 0);
    assert_eq!(held_databases(&oi), 0);
    let volumes = oi.call("/volumes/held/list", json!({})).unwrap();
    let reason = volumes[0]["reason"].as_str().unwrap();
    assert!(
        reason.contains("clinic/records as clinic_records_held_1")
            && reason.contains("shop/orders"),
        "{reason}"
    );
    let unmapped: Vec<Value> = std::iter::from_fn(|| events.try_recv().ok())
        .filter(|e| matches!(e, OiEvent::PostgresDatabaseUnmapped { .. }))
        .map(|e| serde_json::to_value(e).unwrap())
        .collect();
    assert_eq!(unmapped.len(), 1);
    assert_eq!(unmapped[0]["app"], "shop");
    assert!(unmapped[0].get("held_database_id").is_none());
}

// spec: PGCL#cluster-deletion
#[test]
fn a_cluster_with_held_databases_and_no_mappings_is_deleted_without_asking_for_them() {
    let oi = TestOi::new();
    created(&oi);
    mapped_and_held(&oi);
    oi.state.db.call(|db| {
        crate::runtime::postgres::mappings::remove(db, &"shop".parse().unwrap(), "orders").unwrap()
    });
    let teardown = tear_down_when_asked(&oi);

    let result = oi
        .call("/postgres/clusters/delete", json!({ "name": "main" }))
        .unwrap();
    teardown.join().unwrap();

    assert_eq!(result["unmapped"], json!([]));
    assert_eq!(held_databases(&oi), 0);
    let volumes = oi.call("/volumes/held/list", json!({})).unwrap();
    let reason = volumes[0]["reason"].as_str().unwrap();
    assert!(reason.contains("clinic/records"), "{reason}");
}

// spec: PGM#deleting-a-cluster
#[test]
fn a_deletion_with_mappings_whose_data_cannot_be_held_keeps_the_cluster_and_them() {
    let oi = TestOi::new();
    created(&oi);
    mapped_and_held(&oi);
    // Nothing can be held while a file stands where held volumes are kept.
    let held_dir = oi
        .state
        .driver
        .volume_store
        .volumes_dir()
        .parent()
        .unwrap()
        .join("held-volumes");
    let _ = std::fs::remove_dir_all(&held_dir);
    std::fs::write(&held_dir, "").unwrap();
    let teardown = tear_down_when_asked(&oi);

    let (code, _) = oi
        .call(
            "/postgres/clusters/delete",
            json!({ "name": "main", "unmap": true }),
        )
        .unwrap_err();
    teardown.join().unwrap();

    assert_eq!(code, "internal");
    assert_eq!(listed(&oi).len(), 1);
    assert_eq!(mappings(&oi), 1);
    assert_eq!(held_databases(&oi), 1);
}

// spec: PGCL#cluster-deletion
// spec: PGM#deleting-a-cluster
#[cfg(unix)]
#[test]
fn a_cluster_is_deleted_with_its_mappings_only_once_known_not_to_run() {
    let Some(server) = crate::runtime::postgres::testing::Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let oi = TestOi::new();
    created(&oi);
    mapped_and_held(&oi);
    let sockets = oi
        .state
        .driver
        .volume_store
        .postgres_socket_dir(&PostgresClusterName::new("main").unwrap());
    let refused = || {
        let (code, message) = oi
            .call(
                "/postgres/clusters/delete",
                json!({ "name": "main", "unmap": true }),
            )
            .unwrap_err();
        assert_eq!(code, "requirements_invalid");
        assert_eq!(mappings(&oi), 1);
        assert_eq!(held_databases(&oi), 1);
        message
    };

    std::fs::remove_dir_all(&sockets).unwrap();
    std::os::unix::fs::symlink(server.sockets(), &sockets).unwrap();
    assert!(refused().contains("is running"));

    // Something at the socket's path that is no socket: whether the cluster
    // accepts connections cannot be told.
    std::fs::remove_file(&sockets).unwrap();
    std::fs::write(&sockets, "").unwrap();
    assert!(refused().contains("is unknown"));
}

// spec: PGCL#cluster-deletion
#[test]
fn a_mapping_asked_for_while_its_cluster_is_deleted_is_refused_once_it_is_gone() {
    let oi = Arc::new(TestOi::new());
    created(&oi);
    mapped_and_held(&oi);
    oi.call(
        "/apps/create",
        json!({ "app": "late", "script": r#"app.postgres("orders");"# }),
    )
    .unwrap();
    let deleting = {
        let oi = Arc::clone(&oi);
        std::thread::spawn(move || {
            oi.call(
                "/postgres/clusters/delete",
                json!({ "name": "main", "unmap": true }),
            )
        })
    };
    let phase = Arc::clone(&oi.state.registry.read().get(KEY).unwrap().phase);
    while *phase.lock() != AppPhase::Uninstalling {
        std::thread::sleep(Duration::from_millis(10));
    }
    let mapping = {
        let oi = Arc::clone(&oi);
        std::thread::spawn(move || {
            oi.call(
                "/postgres/databases/map",
                json!({ "app": "late", "database": "orders", "cluster": "main" }),
            )
        })
    };
    std::thread::sleep(Duration::from_millis(200));
    assert!(!mapping.is_finished(), "it waits for the deletion");
    *phase.lock() = AppPhase::NotInstalled;

    assert_eq!(deleting.join().unwrap().unwrap()["deleted"], true);
    assert_eq!(mapping.join().unwrap().unwrap_err().0, "not_found");
    assert_eq!(mappings(&oi), 0);
}

// spec: PGM#requests
#[test]
fn deleting_or_restarting_an_unknown_cluster_is_not_found() {
    let oi = TestOi::new();
    for method in ["/postgres/clusters/delete", "/postgres/clusters/restart"] {
        let (code, _) = oi.call(method, json!({ "name": "main" })).unwrap_err();
        assert_eq!(code, "not_found", "{method}");
    }
}

/// The cluster's deployment instance, recorded as the reconciler records it
/// before creating its container.
fn deployment_instance(oi: &TestOi) -> ResourceInstance {
    oi.state
        .db
        .call(|db| {
            history::get_or_create_singleton(
                db,
                &PostgresClusterName::new("main").unwrap().key(),
                ResourceKind::Deployment,
                Some("postgres"),
            )
        })
        .expect("the deployment's instance is recorded")
}

/// Plant the container running `instance`, started with `generation` where it
/// carries one.
fn running(
    containers: &StubContainerRuntime,
    instance: &ResourceInstance,
    generation: Option<&str>,
) {
    let id = instance.id.to_hex();
    let mut labels = vec![(INSTANCE_LABEL, id.as_str())];
    if let Some(generation) = generation {
        labels.push((RESTART_GEN_LABEL, generation));
    }
    containers.seed_container(&instance.display_name, &labels);
}

// spec: PGM#restarting-a-cluster
// spec: CTL#deployment-restart
#[test]
fn a_restart_is_answered_once_the_cluster_runs_the_generation_it_recorded() {
    // The container the restart replaces still runs: one from before any
    // restart was recorded, or one an earlier restart put there. Neither
    // turns on whether the cluster answered when the restart was asked for,
    // so a cluster that was down, starting or crash looping then is answered
    // for by its replacement all the same.
    assert!(!super::replaced(&StartedWith::Generation(0), 1));
    assert!(!super::replaced(&StartedWith::Generation(2), 3));

    // The replacement carries the generation the restart recorded, or a later
    // one where another restart followed it, and only a container created
    // since the restart was recorded can carry either.
    assert!(super::replaced(&StartedWith::Generation(3), 3));
    assert!(super::replaced(&StartedWith::Generation(4), 3));

    // No container, and a container that could not be read, are each the wait
    // going on rather than a restart that has been applied.
    assert!(!super::replaced(&StartedWith::NoContainer, 3));
    assert!(!super::replaced(
        &StartedWith::Unknown("the container runtime is away".to_owned()),
        3
    ));
}

// spec: CTL#deployment-restart
#[test]
fn the_generation_read_is_the_one_the_clusters_own_container_carries() {
    let (oi, containers) = with_containers();
    created(&oi);
    let key = PostgresClusterName::new("main").unwrap().key();
    let _entered = oi.entered();
    let read = || super::started_with(&oi.state, &key);

    // Nothing is running the cluster until the reconciler has recorded its
    // deployment's instance and created a container for it.
    assert!(matches!(read(), StartedWith::NoContainer));
    let instance = deployment_instance(&oi);
    assert!(matches!(read(), StartedWith::NoContainer));

    // A container of another instance is not the cluster's, even where it is
    // named as the cluster's is.
    let other = ResourceInstance {
        id: InstanceId::generate(),
        ..instance.clone()
    };
    running(&containers, &other, Some("9"));
    assert!(matches!(read(), StartedWith::NoContainer));

    // A container started before any restart was recorded carries no
    // generation, which is generation 0.
    running(&containers, &instance, None);
    assert!(matches!(read(), StartedWith::Generation(0)));

    running(&containers, &instance, Some("2"));
    assert!(matches!(read(), StartedWith::Generation(2)));

    // A container the restart replaced, left standing beside its
    // replacement, does not hide it.
    let lingering = ResourceInstance {
        display_name: format!("{}-replaced", instance.display_name),
        ..instance.clone()
    };
    running(&containers, &lingering, Some("1"));
    assert!(matches!(read(), StartedWith::Generation(2)));

    // A generation that cannot be read is not a generation.
    running(&containers, &instance, Some("later"));
    assert!(matches!(read(), StartedWith::Unknown(_)));
}

// spec: PGCL#clusters
#[test]
fn a_cluster_is_reloaded_as_a_cluster() {
    let oi = TestOi::with_app("demo");
    created(&oi);
    let cipher = Arc::clone(&oi.state.cipher);
    let reloaded = oi
        .state
        .db
        .call(move |db| {
            crate::runtime::apps::AppRegistry::load_from_db(
                db,
                &cipher,
                Arc::new(tokio::sync::Notify::new()),
                &crate::ScriptLimits::default(),
            )
        })
        .unwrap();
    let entry = reloaded
        .get(KEY)
        .expect("the cluster's workloads are reloaded");
    assert!(matches!(
        &entry.kind,
        crate::runtime::apps::AppKind::PostgresCluster(name) if name == "main"
    ));
    assert_eq!(*entry.phase.lock(), AppPhase::Installed);
    assert_eq!(reloaded.names(), ["demo"]);
    assert_eq!(reloaded.all_names().len(), 2);
}

// spec: PGCL#clusters
// spec: DEFN#provenance-reporting
#[test]
fn a_clusters_definition_is_recorded_as_built_in() {
    let oi = TestOi::new();
    created(&oi);
    let (key, generation, source) = {
        let reg = oi.state.registry.read();
        let entry = reg.get(KEY).unwrap();
        (
            entry.name.clone(),
            entry.current_generation,
            entry.source.clone(),
        )
    };
    let built_in = Source::built_in();
    assert_eq!(source, built_in);
    let (_, recorded) = oi
        .state
        .db
        .call(move |db| generations::definition_at(db, &key, generation))
        .unwrap();
    assert_eq!(recorded, built_in);
}

/// Restart the cluster `main` on a thread of its own, once nothing will
/// answer for it, and hand back its answer when it comes.
fn restart_in_background(
    oi: &Arc<TestOi>,
) -> std::sync::mpsc::Receiver<Result<Value, (String, String)>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let oi = Arc::clone(oi);
    std::thread::spawn(move || {
        let _ = tx.send(oi.call("/postgres/clusters/restart", json!({ "name": "main" })));
    });
    rx
}

/// Wait until the restart has been recorded, so that what a test does next
/// lands in its wait rather than before it.
fn restart_recorded(oi: &TestOi) {
    let key = PostgresClusterName::new("main").unwrap().key();
    for _ in 0..200 {
        let lookup = key.clone();
        let recorded = oi.state.db.call(move |db| {
            crate::runtime::restart_gens::load_restart_gen(db, &lookup, "postgres")
        });
        if recorded.is_ok_and(|generation| generation > 0) {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("the restart was never recorded");
}

/// The answer a restart gives, well within the five minutes it would wait
/// on a cluster still there.
fn answered(
    rx: &std::sync::mpsc::Receiver<Result<Value, (String, String)>>,
) -> Result<Value, (String, String)> {
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the restart answers once its cluster is gone")
}

// spec: PGM#requests
#[test]
fn a_restart_whose_cluster_is_deleted_meanwhile_is_not_found() {
    let oi = Arc::new(TestOi::new());
    created(&oi);
    let rx = restart_in_background(&oi);
    restart_recorded(&oi);

    let teardown = tear_down_when_asked(&oi);
    oi.call("/postgres/clusters/delete", json!({ "name": "main" }))
        .unwrap();
    teardown.join().unwrap();

    let (code, _) = answered(&rx).unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: PGM#requests
#[test]
fn a_restart_waits_out_a_deletion_and_is_not_found_once_it_is_done() {
    let oi = Arc::new(TestOi::new());
    created(&oi);
    let rx = restart_in_background(&oi);
    restart_recorded(&oi);

    // A deletion waiting for the cluster to stop may yet give up and start it
    // again, and the restart with it.
    *oi.state.registry.read().get(KEY).unwrap().phase.lock() = AppPhase::Uninstalling;
    assert!(rx.recv_timeout(Duration::from_secs(2)).is_err());

    let teardown = tear_down_when_asked(&oi);
    oi.call("/postgres/clusters/delete", json!({ "name": "main" }))
        .unwrap();
    teardown.join().unwrap();
    let (code, _) = answered(&rx).unwrap_err();
    assert_eq!(code, "not_found");
}

#[test]
fn a_restart_looks_at_its_cluster_ever_less_often_up_to_a_few_seconds_apart() {
    let pauses: Vec<Duration> = super::restart_pauses().take(6).collect();
    assert_eq!(
        pauses,
        [500, 1000, 2000, 4000, 4000, 4000].map(Duration::from_millis)
    );

    // A restart that runs its full five minutes looks at the cluster a few
    // dozen times, not once every half second.
    let mut waited = Duration::ZERO;
    let looks = super::restart_pauses()
        .take_while(|pause| {
            waited += *pause;
            waited < super::RESTART_WAIT
        })
        .count();
    assert!(looks < 100, "{looks} looks");
}

/// Leave storage at the cluster `main`'s data path with no record of the
/// cluster, as a create cut off before it recorded the cluster leaves it.
fn left_unrecorded(oi: &TestOi) -> std::path::PathBuf {
    let name = PostgresClusterName::new("main").unwrap();
    let data = oi
        .state
        .driver
        .volume_store
        .path(&crate::runtime::postgres::paths::data_volume(&name));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("PG_VERSION"), "18\n").unwrap();
    data
}

// spec: PGCL#clusters
// spec: ACTU#held-volumes
#[test]
fn storage_a_cut_off_create_left_is_held_and_the_cluster_created_afresh() {
    let oi = TestOi::new();
    let data = left_unrecorded(&oi);
    let mut events = oi.state.event_tx.subscribe();

    created(&oi);
    assert!(data.is_dir());
    assert!(!data.join("PG_VERSION").exists(), "the data volume is new");

    let held = oi.call("/volumes/held/list", json!({})).unwrap();
    let held = held.as_array().unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0]["app"], KEY);
    assert_eq!(held[0]["volume_name"], "data");
    assert!(
        held[0]["reason"]
            .as_str()
            .unwrap()
            .contains("found unrecorded"),
        "{}",
        held[0]["reason"]
    );
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|e| matches!(e, OiEvent::HeldVolumeCreated { .. })),
        "the hold is announced"
    );
}

// spec: ACTU#held-volumes
#[test]
fn storage_that_cannot_be_held_refuses_the_create_and_stays() {
    let oi = TestOi::new();
    let data = left_unrecorded(&oi);
    // Nothing can be held while a file stands where held volumes are kept.
    let held_dir = oi
        .state
        .driver
        .volume_store
        .volumes_dir()
        .parent()
        .unwrap()
        .join("held-volumes");
    std::fs::write(&held_dir, "").unwrap();

    let (code, _) = create(&oi, json!({ "name": "main", "base_image": IMAGE })).unwrap_err();
    assert_eq!(code, "internal");
    assert!(data.join("PG_VERSION").exists());
    assert!(listed(&oi).is_empty());
    assert!(oi.state.registry.read().get(KEY).is_none());
}

// spec: PGCL#images
#[test]
fn a_pull_that_does_not_finish_in_time_is_refused_as_a_pull() {
    let (oi, containers) = with_containers();
    containers.disturb_pulls_of(IMAGE, crate::system::stub::PullFault::Hang);
    let _entered = oi.entered();
    let error = super::pull(&oi.state, IMAGE, Duration::from_millis(100)).unwrap_err();
    assert_eq!(error.code.wire_name(), "requirements_invalid");
    assert!(
        error.message.contains("the base image could not be pulled"),
        "{}",
        error.message
    );
}

// spec: PGCL#images
#[test]
fn a_probe_that_does_not_finish_in_time_is_internal_and_its_container_removed() {
    let (oi, containers) = with_containers();
    containers.hang_one_shots();
    let _entered = oi.entered();
    let error = super::probe_image(&oi.state, IMAGE, Duration::from_millis(100)).unwrap_err();
    assert_eq!(error.code.wire_name(), "internal");
    let left: Vec<String> = oi
        .block_on(crate::system::ContainerRuntime::list(
            &*containers,
            crate::system::types::ContainerFilter::default(),
        ))
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .filter(|name| name.starts_with("seedling-postgres-probe-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

// spec: PGCL#cluster-deletion
#[test]
fn a_request_for_a_missing_cluster_is_refused_before_a_lock_is_made_for_it() {
    let oi = TestOi::new();
    let (code, _) = oi
        .call("/postgres/clusters/restart", json!({ "name": "gone" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
    assert_eq!(oi.state.driver.postgres_databases.cluster_locks(), 0);
}

fn settings(oi: &TestOi, params: Value) -> Result<Value, (String, String)> {
    oi.call("/postgres/clusters/settings", params)
}

// spec: PGM#listing-clusters
#[test]
fn a_listed_cluster_gives_its_connections_and_nothing_awaiting_a_restart() {
    let oi = TestOi::new();
    created(&oi);
    let main = &listed(&oi)[0];
    assert_eq!(main["overrides"], json!({}));
    // Starting: the settings are read when it starts.
    assert_eq!(main["awaiting_restart"], Value::Null);
    assert_eq!(main["awaiting_restart_known"], true);
    assert_eq!(main["connections"]["minimum"], 0);
    let capacity = main["connections"]["capacity"].as_u64().unwrap();
    let count = main["connections"]["count"].as_u64().unwrap();
    assert!(capacity > 0);
    assert_eq!(
        count,
        u64::from(crate::runtime::postgres::tuning::KEPT_CONNECTIONS)
    );
}

/// A cluster that answers awaits a restart while the container running it has
/// another shared memory limit than its part gives it.
// spec: PGCL#applying-settings
// spec: PGM#listing-clusters
#[cfg(unix)]
#[test]
fn a_running_cluster_awaits_a_restart_while_its_shared_memory_limit_is_another() {
    let Some(server) = crate::runtime::postgres::testing::Server::start() else {
        eprintln!("no PostgreSQL server is installed; skipping");
        return;
    };
    let (oi, containers) = with_containers();
    created(&oi);
    let name = PostgresClusterName::new("main").unwrap();
    let sockets = oi.state.driver.volume_store.postgres_socket_dir(&name);
    std::fs::remove_dir_all(&sockets).unwrap();
    std::os::unix::fs::symlink(server.sockets(), &sockets).unwrap();
    let waits = || {
        let main = listed(&oi).remove(0);
        assert_eq!(main["state"], "running");
        (
            main["awaiting_restart"].clone(),
            main["awaiting_restart_known"].clone(),
        )
    };
    let limit = || {
        let inputs = oi
            .state
            .db
            .call(crate::runtime::postgres::tuner::Inputs::read)
            .unwrap();
        super::tuning::tuned(&inputs).unwrap()[&name]
            .shared_memory
            .get()
    };
    // What the settings and the extensions say is read and reported whether
    // or not the limit can be, so an unread limit leaves them standing.
    let unread = (
        json!({ "settings": [], "extensions": [], "shared_memory": Value::Null }),
        json!(true),
    );
    let nothing = (Value::Null, json!(true));
    let shared_memory = (
        json!({ "settings": [], "extensions": [], "shared_memory": true }),
        json!(true),
    );

    // It answers, yet no container is found to be running it.
    assert_eq!(waits(), unread);

    // Started before it had a limit of its own.
    let instance = deployment_instance(&oi);
    running(&containers, &instance, None);
    assert_eq!(waits(), shared_memory);
    // spec: PGM#overriding-settings
    let answer = settings(&oi, json!({ "name": "main", "unset": ["work_mem"] })).unwrap();
    assert_eq!(answer["awaiting_restart"], shared_memory.0);
    assert_eq!(answer["awaiting_restart_known"], true);

    containers.set_shm_size(&instance.display_name, Some(limit()));
    assert_eq!(waits(), nothing);

    // Another cluster takes from its part.
    let before = limit();
    create(&oi, json!({ "name": "other", "base_image": IMAGE })).unwrap();
    assert!(limit() < before);
    assert_eq!(waits(), shared_memory);

    // A size that cannot be read is not a size that matches.
    containers.set_shm_size(&instance.display_name, None);
    assert_eq!(waits(), unread);

    // Nor is a cluster two containers run, as one draining beside its
    // replacement leaves it.
    containers.set_shm_size(&instance.display_name, Some(limit()));
    let draining = ResourceInstance {
        display_name: format!("{}-replaced", instance.display_name),
        ..instance.clone()
    };
    running(&containers, &draining, None);
    assert_eq!(waits(), unread);
}

// spec: PGM#overriding-settings
// spec: PGCL#overrides
#[test]
fn an_override_of_a_managed_setting_is_refused_by_name() {
    let oi = TestOi::new();
    created(&oi);
    for setting in ["port", "ssl_ciphers", "allow_alter_system", "wal_level"] {
        let (code, message) =
            settings(&oi, json!({ "name": "main", "set": { setting: "1" } })).unwrap_err();
        assert_eq!(code, "requirements_invalid");
        assert!(message.contains(setting), "{message}");
    }
}

// spec: PGM#overriding-settings
#[test]
fn a_setting_both_set_and_unset_is_refused() {
    let oi = TestOi::new();
    created(&oi);
    let (code, _) = settings(
        &oi,
        json!({ "name": "main", "set": { "work_mem": "64MB" }, "unset": ["work_mem"] }),
    )
    .unwrap_err();
    assert_eq!(code, "requirements_invalid");
}

// spec: PGM#overriding-settings
#[test]
fn a_setting_name_that_could_break_its_line_is_refused() {
    let oi = TestOi::new();
    created(&oi);
    let (code, _) = settings(
        &oi,
        json!({ "name": "main", "set": { "work_mem\nport": "1" } }),
    )
    .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    let (code, _) = settings(
        &oi,
        json!({ "name": "main", "set": { "work_mem": "1MB\nport = 1" } }),
    )
    .unwrap_err();
    assert_eq!(code, "requirements_invalid");
}

// spec: PGCL#overrides
#[test]
fn an_override_is_set_only_on_a_running_cluster_and_removed_in_any_state() {
    let oi = TestOi::new();
    created(&oi);
    let mut events = oi.state.event_tx.subscribe();
    let (code, message) = settings(
        &oi,
        json!({ "name": "main", "set": { "work_mem": "64MB" } }),
    )
    .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("starting"), "{message}");

    let answer = settings(&oi, json!({ "name": "main", "unset": ["work_mem"] })).unwrap();
    assert_eq!(answer["updated"], true);
    assert_eq!(answer["awaiting_restart_known"], true);
    let event = std::iter::from_fn(|| events.try_recv().ok())
        .find(|e| matches!(e, OiEvent::PostgresClusterUpdated { .. }))
        .map(|e| serde_json::to_value(e).unwrap())
        .expect("the change is announced");
    assert_eq!(event["changes"]["work_mem"], Value::Null);
}

// spec: PGM#reading-the-budget
// spec: PGM#setting-the-budget
#[test]
fn the_budget_defaults_until_set_and_returns_to_it_when_cleared() {
    let oi = TestOi::new();
    let mut events = oi.state.event_tx.subscribe();
    let budget = oi.call("/postgres/budget/get", json!({})).unwrap();
    assert_eq!(budget["set"], false);
    assert_eq!(budget["memory"], budget["default_memory"]);

    oi.call("/postgres/budget/set", json!({ "processors": 1 }))
        .unwrap();
    let budget = oi.call("/postgres/budget/get", json!({})).unwrap();
    assert_eq!(budget["set"], true);
    assert_eq!(budget["processors"], 1);
    assert_eq!(budget["memory"], budget["default_memory"]);
    let event = std::iter::from_fn(|| events.try_recv().ok())
        .find(|e| matches!(e, OiEvent::PostgresBudgetUpdated { .. }))
        .map(|e| serde_json::to_value(e).unwrap())
        .expect("the change is announced");
    assert_eq!(event["changes"], json!({ "processors": 1 }));

    oi.call("/postgres/budget/set", json!({ "processors": null }))
        .unwrap();
    let budget = oi.call("/postgres/budget/get", json!({})).unwrap();
    assert_eq!(budget["set"], false);
}

// spec: PGCL#resource-parts
#[test]
fn a_budget_greater_than_the_host_is_refused() {
    let oi = TestOi::new();
    let (code, _) = oi
        .call("/postgres/budget/set", json!({ "memory": u64::MAX }))
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    let (code, _) = oi
        .call("/postgres/budget/set", json!({ "processors": 0 }))
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
}
