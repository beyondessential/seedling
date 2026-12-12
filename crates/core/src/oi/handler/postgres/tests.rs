use std::{sync::Arc, time::Duration};

use seedling_protocol::events::OiEvent;
use serde_json::{Value, json};

use crate::{
    oi::test_support::TestOi,
    runtime::apps::AppPhase,
    system::{stub::StubContainerRuntime, types::ExecOutput},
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

/// A harness whose base images report `probe` when run.
fn probing(probe: &str) -> TestOi {
    let dir = tempfile::tempdir().unwrap();
    let containers = Arc::new(StubContainerRuntime::new(dir.keep().join("vols")));
    containers.set_one_shot_output(ExecOutput {
        exit_code: 0,
        stdout: probe.as_bytes().to_vec(),
        stderr: Vec::new(),
    });
    TestOi::with_container_runtime(containers)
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
fn a_cluster_runs_its_workloads_under_its_key_with_its_data_and_socket_bound() {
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
    assert_eq!(resolved.len(), 2);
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

// spec: PGM#requests
#[test]
fn deleting_or_restarting_an_unknown_cluster_is_not_found() {
    let oi = TestOi::new();
    for method in ["/postgres/clusters/delete", "/postgres/clusters/restart"] {
        let (code, _) = oi.call(method, json!({ "name": "main" })).unwrap_err();
        assert_eq!(code, "not_found", "{method}");
    }
}

// spec: PGM#restarting-a-cluster
#[test]
fn a_restart_not_seen_starting_from_a_known_server_waits_for_a_second_one() {
    let started = |at: &str| Some(at.to_owned());

    // The server did not answer when the restart was asked for, so the first
    // one to answer may still be the old one.
    let mut baseline = None;
    assert!(!super::restarted(&mut baseline, None));
    assert!(!super::restarted(&mut baseline, started("10:00")));
    assert!(!super::restarted(&mut baseline, started("10:00")));
    assert!(!super::restarted(&mut baseline, None));
    assert!(super::restarted(&mut baseline, started("10:05")));

    let mut baseline = started("09:00");
    assert!(!super::restarted(&mut baseline, started("09:00")));
    assert!(!super::restarted(&mut baseline, None));
    assert!(super::restarted(&mut baseline, started("10:00")));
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
