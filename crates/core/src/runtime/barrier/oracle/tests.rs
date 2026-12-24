use std::time::{Duration, UNIX_EPOCH};

use seedling_protocol::names::AppName;

use super::*;
use crate::defs::resource::ResourceKind;
use crate::runtime::db::{Db, DbHandle};
use crate::runtime::history::{WorldObservation, insert_observation, query_observations};

fn app_name(s: &str) -> AppName {
    AppName::new(s).unwrap()
}

fn dep(app: &str, name: &str) -> ResourceInstance {
    ResourceInstance::new_singleton(app_name(app), ResourceKind::Deployment, name)
}

fn svc(name: &str) -> ResourceInstance {
    ResourceInstance::new_singleton(app_name("app"), ResourceKind::Service, name)
}

fn ing(name: &str) -> ResourceInstance {
    ResourceInstance::new_singleton(app_name("app"), ResourceKind::Ingress, name)
}

fn vol(name: &str) -> ResourceInstance {
    ResourceInstance::new_singleton(app_name("app"), ResourceKind::Volume, name)
}

/// Build a `WorldObservation` with `recorded_at = 0` for testing the pure
/// derivation function.
fn obs(obs_kind: &str) -> WorldObservation {
    obs_at(obs_kind, 0)
}

/// Build a `WorldObservation` with an explicit timestamp (ms).
fn obs_at(obs_kind: &str, recorded_at: i64) -> WorldObservation {
    WorldObservation {
        id: 0,
        recorded_at,
        resource: dep("app", "web"),
        obs_kind: obs_kind.into(),
        payload: serde_json::Value::Null,
    }
}

// -----------------------------------------------------------------------
// Container derivation
// -----------------------------------------------------------------------

// spec: LCY#derivation
// spec: LCY#lifecycle-states
#[test]
fn empty_observations_gives_pending() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(&resource, &[]);
    assert_eq!(state, LifecycleState::Pending);
}

// spec: LCY#containers
// spec: LCY#derivation
#[test]
fn container_created_gives_scheduled() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(&resource, &[obs("container_created")]);
    assert_eq!(state, LifecycleState::Scheduled);
}

// spec: LCY#containers
#[test]
fn image_pull_started_gives_scheduled() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(&resource, &[obs("image_pull_started")]);
    assert_eq!(state, LifecycleState::Scheduled);
}

// spec: LCY#containers
// spec: LCY#derivation
#[test]
fn container_running_gives_running() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(&resource, &[obs("container_running")]);
    assert_eq!(state, LifecycleState::Running);
}

// spec: LCY#containers
#[test]
fn health_check_pass_gives_ready() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[obs("container_running"), obs("health_check_pass")],
    );
    assert_eq!(state, LifecycleState::Ready);
}

// spec: LCY#containers
#[test]
fn health_check_fail_demotes_ready_to_running() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[
            obs("container_running"),
            obs("health_check_pass"),
            obs("health_check_fail"),
        ],
    );
    assert_eq!(state, LifecycleState::Running);
}

// spec: LCY#containers
#[test]
fn health_check_pass_after_fail_returns_to_ready() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[
            obs("container_running"),
            obs("health_check_pass"),
            obs("health_check_fail"),
            obs("health_check_pass"),
        ],
    );
    assert_eq!(state, LifecycleState::Ready);
}

// spec: LCY#containers
#[test]
fn health_check_fail_on_running_is_noop() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[obs("container_running"), obs("health_check_fail")],
    );
    assert_eq!(state, LifecycleState::Running);
}

// spec: LCY#containers
// spec: LCY#transitions
#[test]
fn container_exited_gives_terminated_skipping_terminating() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[obs("container_running"), obs("container_exited")],
    );
    assert_eq!(state, LifecycleState::Terminated);
}

// spec: LCY#containers
// spec: LCY#transitions
#[test]
fn stop_sent_then_exited_gives_terminated_via_terminating() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[
            obs("container_running"),
            obs("stop_sent"),
            obs("container_exited"),
        ],
    );
    assert_eq!(state, LifecycleState::Terminated);
}

// spec: LCY#containers
// spec: LCY#transitions
#[test]
fn container_removed_gives_unscheduled() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[
            obs("container_running"),
            obs("container_exited"),
            obs("container_removed"),
        ],
    );
    assert_eq!(state, LifecycleState::Unscheduled);
}

// spec: LCY#derivation
// spec: RCN#reconciliation-loop
#[test]
fn duplicate_running_observations_do_not_regress() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[obs("container_running"), obs("container_running")],
    );
    assert_eq!(state, LifecycleState::Running);
}

// Reproducer for the postgres-tamanu install hang: a job that exits and is
// auto-removed before the observer caught the Exited state. The observer
// sees container_removed before container_running on the first poll cycle
// (initial state is "no container"), then container_running once the
// container starts, then container_removed again after the container is
// auto-removed by podman on exit.
#[test]
fn auto_removed_short_lived_job_reaches_unscheduled() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[
            obs("container_removed"),
            obs("container_running"),
            obs("health_check_pass"),
            obs("container_removed"),
        ],
    );
    assert_eq!(state, LifecycleState::Unscheduled);
}

// spec: LCY#transitions
// The supervisor reports a stopped unit inactive after the container it ran
// has been seen removed, which started a new cycle and left a torn-down
// instance Pending for good.
#[test]
fn an_inactive_unit_after_removal_does_not_start_a_new_cycle() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[
            obs("container_running"),
            obs("stop_sent"),
            obs("container_removed"),
            obs("unit_inactive"),
        ],
    );
    assert_eq!(state, LifecycleState::Unscheduled);
}

// spec: LCY#transitions
// A pod whose container had already gone is seen removed before the stop
// that cleans up what it left is recorded.
#[test]
fn a_stop_recorded_after_removal_does_not_start_a_new_cycle() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(&resource, &[obs("container_removed"), obs("stop_sent")]);
    assert_eq!(state, LifecycleState::Unscheduled);
}

// spec: LCY#transitions
#[test]
fn a_container_running_again_after_removal_starts_a_new_cycle() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[
            obs("container_running"),
            obs("container_removed"),
            obs("container_running"),
        ],
    );
    assert_eq!(state, LifecycleState::Running);
}

// spec: LCY#derivation
#[test]
fn unknown_obs_kind_is_ignored() {
    let resource = dep("app", "web");
    let state = derive_lifecycle_state(
        &resource,
        &[obs("container_running"), obs("some_unknown_event")],
    );
    assert_eq!(state, LifecycleState::Running);
}

// -----------------------------------------------------------------------
// Service derivation
// -----------------------------------------------------------------------

// spec: LCY#services
#[test]
fn service_no_observations_gives_pending() {
    assert_eq!(
        derive_lifecycle_state(&svc("lb"), &[]),
        LifecycleState::Pending
    );
}

// spec: LCY#services
#[test]
fn service_network_created_gives_scheduled() {
    assert_eq!(
        derive_lifecycle_state(&svc("lb"), &[obs("network_created")]),
        LifecycleState::Scheduled
    );
}

// spec: LCY#services
#[test]
fn service_backend_healthy_gives_ready() {
    assert_eq!(
        derive_lifecycle_state(
            &svc("lb"),
            &[obs("network_created"), obs("backend_healthy")]
        ),
        LifecycleState::Ready
    );
}

// spec: LCY#services
// spec: LCY#transitions
#[test]
fn service_backend_healthy_without_network_created_skips_to_ready() {
    assert_eq!(
        derive_lifecycle_state(&svc("lb"), &[obs("backend_healthy")]),
        LifecycleState::Ready
    );
}

// spec: LCY#services
// spec: LCY#transitions
#[test]
fn service_stop_then_network_removed_gives_terminated() {
    assert_eq!(
        derive_lifecycle_state(
            &svc("lb"),
            &[
                obs("network_created"),
                obs("backend_healthy"),
                obs("stop_sent"),
                obs("network_removed"),
            ]
        ),
        LifecycleState::Terminated
    );
}

// spec: LCY#services
// spec: LCY#transitions
#[test]
fn service_network_removed_without_stop_skips_terminating() {
    assert_eq!(
        derive_lifecycle_state(
            &svc("lb"),
            &[
                obs("network_created"),
                obs("backend_healthy"),
                obs("network_removed"),
            ]
        ),
        LifecycleState::Terminated
    );
}

// spec: LCY#services
#[test]
fn service_network_cleaned_up_gives_unscheduled() {
    assert_eq!(
        derive_lifecycle_state(
            &svc("lb"),
            &[
                obs("network_created"),
                obs("network_removed"),
                obs("network_cleaned_up"),
            ]
        ),
        LifecycleState::Unscheduled
    );
}

// spec: LCY#services
#[test]
fn service_container_obs_kinds_are_ignored() {
    assert_eq!(
        derive_lifecycle_state(&svc("lb"), &[obs("container_running")]),
        LifecycleState::Pending
    );
}

// -----------------------------------------------------------------------
// Ingress derivation
// -----------------------------------------------------------------------

// spec: LCY#ingresses
#[test]
fn ingress_no_observations_gives_pending() {
    assert_eq!(
        derive_lifecycle_state(&ing("main"), &[]),
        LifecycleState::Pending
    );
}

// spec: LCY#ingresses
#[test]
fn ingress_configured_gives_scheduled() {
    assert_eq!(
        derive_lifecycle_state(&ing("main"), &[obs("ingress_configured")]),
        LifecycleState::Scheduled
    );
}

// spec: LCY#ingresses
#[test]
fn ingress_ready_gives_ready() {
    assert_eq!(
        derive_lifecycle_state(
            &ing("main"),
            &[obs("ingress_configured"), obs("ingress_ready")]
        ),
        LifecycleState::Ready
    );
}

// spec: LCY#ingresses
// spec: LCY#transitions
#[test]
fn ingress_stop_then_removed_gives_terminated() {
    assert_eq!(
        derive_lifecycle_state(
            &ing("main"),
            &[
                obs("ingress_configured"),
                obs("ingress_ready"),
                obs("stop_sent"),
                obs("ingress_removed"),
            ]
        ),
        LifecycleState::Terminated
    );
}

// spec: LCY#ingresses
// spec: LCY#transitions
#[test]
fn ingress_removed_without_stop_skips_terminating() {
    assert_eq!(
        derive_lifecycle_state(
            &ing("main"),
            &[
                obs("ingress_configured"),
                obs("ingress_ready"),
                obs("ingress_removed")
            ]
        ),
        LifecycleState::Terminated
    );
}

// spec: LCY#ingresses
#[test]
fn ingress_cleaned_up_gives_unscheduled() {
    assert_eq!(
        derive_lifecycle_state(
            &ing("main"),
            &[
                obs("ingress_configured"),
                obs("ingress_removed"),
                obs("ingress_cleaned_up"),
            ]
        ),
        LifecycleState::Unscheduled
    );
}

// -----------------------------------------------------------------------
// Volume derivation
// -----------------------------------------------------------------------

// spec: LCY#volumes
#[test]
fn volume_no_observations_gives_pending() {
    assert_eq!(
        derive_lifecycle_state(&vol("data"), &[]),
        LifecycleState::Pending
    );
}

// spec: LCY#volumes
#[test]
fn volume_created_gives_scheduled() {
    assert_eq!(
        derive_lifecycle_state(&vol("data"), &[obs("volume_created")]),
        LifecycleState::Scheduled
    );
}

// spec: LCY#volumes
#[test]
fn volume_ready_gives_ready() {
    assert_eq!(
        derive_lifecycle_state(&vol("data"), &[obs("volume_created"), obs("volume_ready")]),
        LifecycleState::Ready
    );
}

// spec: LCY#volumes
// spec: LCY#transitions
#[test]
fn volume_stop_then_removed_gives_terminated() {
    assert_eq!(
        derive_lifecycle_state(
            &vol("data"),
            &[
                obs("volume_created"),
                obs("volume_ready"),
                obs("stop_sent"),
                obs("volume_removed"),
            ]
        ),
        LifecycleState::Terminated
    );
}

// spec: LCY#volumes
// spec: LCY#transitions
#[test]
fn volume_removed_without_stop_skips_terminating() {
    assert_eq!(
        derive_lifecycle_state(
            &vol("data"),
            &[
                obs("volume_created"),
                obs("volume_ready"),
                obs("volume_removed")
            ]
        ),
        LifecycleState::Terminated
    );
}

// spec: LCY#volumes
#[test]
fn volume_cleaned_up_gives_unscheduled() {
    assert_eq!(
        derive_lifecycle_state(
            &vol("data"),
            &[
                obs("volume_created"),
                obs("volume_removed"),
                obs("volume_cleaned_up"),
            ]
        ),
        LifecycleState::Unscheduled
    );
}

// -----------------------------------------------------------------------
// derive_state_with_transition_time
// -----------------------------------------------------------------------

// spec: LCY#derivation
#[test]
fn transition_time_is_none_when_pending() {
    let resource = dep("app", "web");
    let (state, time) = derive_state_with_transition_time(&resource, &[]);
    assert_eq!(state, LifecycleState::Pending);
    assert!(time.is_none());
}

// spec: LCY#derivation
#[test]
fn transition_time_matches_observation_recorded_at() {
    let resource = dep("app", "web");
    let ts_ms: i64 = 1_700_000_000_000;
    let observations = [obs_at("container_running", ts_ms)];
    let (state, time) = derive_state_with_transition_time(&resource, &observations);
    assert_eq!(state, LifecycleState::Running);
    let expected = UNIX_EPOCH + Duration::from_millis(ts_ms as u64);
    assert_eq!(time, Some(expected));
}

// spec: LCY#derivation
#[test]
fn transition_time_reflects_last_transition() {
    let resource = dep("app", "web");
    let t1: i64 = 1_000;
    let t2: i64 = 2_000;
    let observations = [
        obs_at("container_running", t1),
        obs_at("health_check_pass", t2),
    ];
    let (state, time) = derive_state_with_transition_time(&resource, &observations);
    assert_eq!(state, LifecycleState::Ready);
    let expected = UNIX_EPOCH + Duration::from_millis(t2 as u64);
    assert_eq!(time, Some(expected));
}

// spec: LCY#derivation
// spec: RCN#reconciliation-loop
#[test]
fn transition_time_not_updated_by_duplicate_observation() {
    let resource = dep("app", "web");
    let t1: i64 = 1_000;
    let t2: i64 = 5_000;
    let observations = [
        obs_at("container_running", t1),
        obs_at("container_running", t2),
    ];
    let (state, time) = derive_state_with_transition_time(&resource, &observations);
    assert_eq!(state, LifecycleState::Running);
    let expected = UNIX_EPOCH + Duration::from_millis(t1 as u64);
    assert_eq!(time, Some(expected));
}

// spec: LCY#services
// spec: LCY#derivation
#[test]
fn transition_time_works_for_service() {
    let ts_ms: i64 = 9_999_000;
    let resource = svc("lb");
    let observations = [obs_at("network_created", ts_ms)];
    let (state, time) = derive_state_with_transition_time(&resource, &observations);
    assert_eq!(state, LifecycleState::Scheduled);
    assert_eq!(time, Some(UNIX_EPOCH + Duration::from_millis(ts_ms as u64)));
}

// spec: LCY#services
#[test]
fn a_ready_service_whose_pool_empties_returns_to_scheduled_and_back() {
    let resource = svc("lb");
    let mut observations = vec![obs_at("network_created", 1), obs_at("backend_healthy", 2)];
    assert_eq!(
        derive_state_with_transition_time(&resource, &observations).0,
        LifecycleState::Ready
    );
    observations.push(obs_at("backend_lost", 3));
    assert_eq!(
        derive_state_with_transition_time(&resource, &observations).0,
        LifecycleState::Scheduled
    );
    observations.push(obs_at("backend_healthy", 4));
    assert_eq!(
        derive_state_with_transition_time(&resource, &observations).0,
        LifecycleState::Ready
    );
}

// -----------------------------------------------------------------------
// DbWorldOracle (DB-backed)
// -----------------------------------------------------------------------

// spec: OBS#ingresses
#[test]
fn a_certificate_that_stops_being_usable_no_longer_satisfies_a_warm_certs_barrier() {
    let db = DbHandle::from_db(Db::open_in_memory().expect("open"));
    let ingress =
        ResourceInstance::new_singleton(AppName::new("app").unwrap(), ResourceKind::Ingress, "web");
    let observe = |kind: &'static str| {
        let ingress = ingress.clone();
        db.call(move |db| {
            insert_observation(
                db,
                &ingress,
                kind,
                &serde_json::json!({ "hostname": "a.example.com" }),
            )
        })
        .expect("insert");
    };
    let oracle = DbWorldOracle::new(db.clone());

    observe("cert_valid");
    assert!(oracle.cert_valid_for(&ingress));

    observe("cert_not_valid");
    assert!(
        !oracle.cert_valid_for(&ingress),
        "the latest observation says no usable certificate is served"
    );

    observe("cert_valid");
    assert!(oracle.cert_valid_for(&ingress));
}

// spec: LCY#derivation
#[test]
fn db_oracle_empty_gives_pending() {
    let db = Db::open_in_memory().expect("open");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    let resource = dep("app", "web");
    assert_eq!(
        oracle.lifecycle_state(&resource),
        Ok(LifecycleState::Pending)
    );
}

// spec: LCY#derivation
#[test]
fn db_oracle_derives_from_observations() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "web");

    insert_observation(&db, &resource, "container_created", &serde_json::json!({}))
        .expect("insert");
    insert_observation(&db, &resource, "container_running", &serde_json::json!({}))
        .expect("insert");

    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(
        oracle.lifecycle_state(&resource),
        Ok(LifecycleState::Running)
    );
}

// spec: LCY#derivation
// spec: LCY#containers
// spec: LCY#transitions
#[test]
fn db_oracle_full_sequence_to_terminated() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "web");

    for kind in &["container_running", "stop_sent", "container_exited"] {
        insert_observation(&db, &resource, kind, &serde_json::json!({})).expect("insert");
    }

    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(
        oracle.lifecycle_state(&resource),
        Ok(LifecycleState::Terminated)
    );
}

// spec: LCY#derivation
#[test]
fn db_oracle_uses_query_observations_from_history() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "api");

    insert_observation(&db, &resource, "container_running", &serde_json::json!({}))
        .expect("insert");
    insert_observation(&db, &resource, "health_check_pass", &serde_json::json!({}))
        .expect("insert");

    let obs_vec = query_observations(&db, &resource).expect("query");
    let direct_state = derive_lifecycle_state(&resource, &obs_vec);
    assert_eq!(direct_state, LifecycleState::Ready);

    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.lifecycle_state(&resource), Ok(LifecycleState::Ready));
}

// spec: LCY#derivation
#[test]
fn db_oracle_unreadable_history_is_undetermined_not_pending() {
    let db = Db::open_in_memory().expect("open");
    db.conn
        .execute_batch("DROP TABLE world_observations;")
        .expect("drop");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(
        oracle.lifecycle_state(&dep("app", "web")),
        Err(Undetermined)
    );
}

// -----------------------------------------------------------------------
// termination_success
// -----------------------------------------------------------------------

// spec: RT#termination
#[test]
fn db_oracle_termination_success_none_before_exit() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "job");
    insert_observation(&db, &resource, "container_running", &serde_json::json!({}))
        .expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), None);
}

// spec: RT#termination
#[test]
fn db_oracle_termination_success_true_on_exit_zero() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "job");
    insert_observation(
        &db,
        &resource,
        "container_exited",
        &serde_json::json!({ "exit_code": 0 }),
    )
    .expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), Some(true));
}

// spec: RT#termination
#[test]
fn db_oracle_termination_success_false_on_nonzero_exit() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "job");
    insert_observation(
        &db,
        &resource,
        "container_exited",
        &serde_json::json!({ "exit_code": 1 }),
    )
    .expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), Some(false));
}

// spec: RT#termination
#[test]
fn db_oracle_termination_success_uses_latest_exit() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "job");
    // First run fails, second run succeeds (container restarted).
    insert_observation(
        &db,
        &resource,
        "container_exited",
        &serde_json::json!({ "exit_code": 42 }),
    )
    .expect("insert");
    insert_observation(&db, &resource, "container_running", &serde_json::json!({}))
        .expect("insert");
    insert_observation(
        &db,
        &resource,
        "container_exited",
        &serde_json::json!({ "exit_code": 0 }),
    )
    .expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), Some(true));
}

// spec: RT#termination
#[test]
fn db_oracle_termination_success_services_terminate_successfully() {
    let db = Db::open_in_memory().expect("open");
    let resource = svc("api");
    insert_observation(&db, &resource, "stop_sent", &serde_json::json!({})).expect("insert");
    insert_observation(&db, &resource, "network_removed", &serde_json::json!({})).expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), Some(true));
}

// spec: RT#termination
#[test]
fn db_oracle_termination_success_non_terminal_service_returns_none() {
    let db = Db::open_in_memory().expect("open");
    let resource = ing("api");
    insert_observation(&db, &resource, "ingress_configured", &serde_json::json!({}))
        .expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), None);
}

// spec: RT#termination
#[test]
fn db_oracle_termination_success_volume_terminated_is_success() {
    let db = Db::open_in_memory().expect("open");
    let resource = vol("data");
    insert_observation(&db, &resource, "stop_sent", &serde_json::json!({})).expect("insert");
    insert_observation(&db, &resource, "volume_removed", &serde_json::json!({})).expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), Some(true));
}

// spec: RT#termination
// spec: LINUX#exit-status
// Jobs run with `podman --rm` auto-remove on exit. The observer then sees
// ContainerMissing rather than ContainerExited, so no container_exited
// observation is ever written. The supervisor's success decides it.
#[test]
fn db_oracle_termination_success_rm_clean_exit_is_success() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "job");
    insert_observation(&db, &resource, "container_running", &serde_json::json!({}))
        .expect("insert");
    insert_observation(&db, &resource, "container_removed", &serde_json::json!({}))
        .expect("insert");
    insert_observation(&db, &resource, "unit_inactive", &serde_json::json!({})).expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), Some(true));
}

// spec: RT#termination
// With no exit status and no word from the supervisor, the run is not known
// to have succeeded.
#[test]
fn db_oracle_termination_without_the_supervisors_success_is_not_success() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "job");
    insert_observation(&db, &resource, "unit_inactive", &serde_json::json!({})).expect("insert");
    insert_observation(&db, &resource, "container_running", &serde_json::json!({}))
        .expect("insert");
    insert_observation(&db, &resource, "container_removed", &serde_json::json!({}))
        .expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_ne!(oracle.termination_success(&resource), Some(true));
}

// spec: RT#termination
// If systemd reports the unit failed, treat as failure even when the
// container's exit code was unobservable (podman --rm raced the
// inspect).
#[test]
fn db_oracle_termination_success_unit_failed_is_failure() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "job");
    insert_observation(&db, &resource, "container_running", &serde_json::json!({}))
        .expect("insert");
    insert_observation(&db, &resource, "unit_failed", &serde_json::json!({})).expect("insert");
    insert_observation(&db, &resource, "container_removed", &serde_json::json!({}))
        .expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), Some(false));
}

// spec: RT#termination
// When we DO capture a known exit code, trust it over the fallback —
// a healthy unit exit with a non-zero container exit must still be
// reported as a failure.
#[test]
fn db_oracle_termination_success_exit_code_wins_over_unit_success() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "job");
    insert_observation(&db, &resource, "container_running", &serde_json::json!({}))
        .expect("insert");
    insert_observation(
        &db,
        &resource,
        "container_exited",
        &serde_json::json!({ "exit_code": 7 }),
    )
    .expect("insert");
    insert_observation(&db, &resource, "container_removed", &serde_json::json!({}))
        .expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), Some(false));
}

// spec: RT#termination
// A container_exited with exit_code = -1 (podman didn't tell us) is an
// unknown outcome, which the supervisor's success then decides.
#[test]
fn db_oracle_termination_success_exit_code_unknown_falls_through() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "job");
    insert_observation(&db, &resource, "container_running", &serde_json::json!({}))
        .expect("insert");
    insert_observation(
        &db,
        &resource,
        "container_exited",
        &serde_json::json!({ "exit_code": -1 }),
    )
    .expect("insert");
    insert_observation(&db, &resource, "unit_inactive", &serde_json::json!({})).expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), Some(true));
}

// -----------------------------------------------------------------------
// Runs
// -----------------------------------------------------------------------

/// A `container_exited` observation with a known exit code.
fn exited(code: i64) -> WorldObservation {
    WorldObservation {
        payload: serde_json::json!({ "exit_code": code }),
        ..obs("container_exited")
    }
}

// spec: LCY#runs
// The iteration that starts an instance observes it absent before starting
// it and records what it saw after, so this is an instance being started,
// not one that has run and gone.
#[test]
fn an_absence_recorded_before_a_start_leaves_the_instance_scheduled() {
    let resource = dep("app", "job");
    let observations = [
        obs("container_removed"),
        obs("unit_inactive"),
        obs("start_issued"),
    ];
    assert_eq!(
        derive_lifecycle_state(&resource, &observations),
        LifecycleState::Scheduled
    );
    assert_eq!(container_run_succeeded(&observations), None);
}

// spec: LCY#runs
#[test]
fn an_instance_that_has_not_been_started_has_not_run() {
    let resource = dep("app", "job");
    let observations = [obs("container_removed"), obs("unit_inactive")];
    assert_eq!(
        derive_run_state(&resource, &observations),
        LifecycleState::Pending
    );
    assert_eq!(container_run_succeeded(&observations), None);
    // Its teardown, unlike its run, has nothing left to do.
    assert_eq!(
        derive_lifecycle_state(&resource, &observations),
        LifecycleState::Unscheduled
    );
}

// spec: LCY#runs
// spec: LINUX#exit-status
// A Job whose container `--rm` removed before it could be inspected: the run
// began with the start, and the supervisor's success ends it.
#[test]
fn a_run_begun_by_a_start_ends_as_its_supervisor_says() {
    let succeeded = [
        obs("start_issued"),
        obs("container_removed"),
        obs("unit_inactive"),
    ];
    assert_eq!(
        derive_run_state(&dep("app", "job"), &succeeded),
        LifecycleState::Unscheduled
    );
    assert_eq!(container_run_succeeded(&succeeded), Some(true));

    let failed = [
        obs("start_issued"),
        obs("container_removed"),
        obs("unit_failed"),
    ];
    assert_eq!(container_run_succeeded(&failed), Some(false));
}

// spec: LCY#runs
// spec: LCY#transitions
#[test]
fn a_start_after_a_run_that_ended_begins_another() {
    let resource = dep("app", "job");
    let observations = [
        obs("container_running"),
        exited(1),
        obs("container_removed"),
        obs("start_issued"),
    ];
    assert_eq!(
        derive_lifecycle_state(&resource, &observations),
        LifecycleState::Scheduled
    );
    assert_eq!(container_run_succeeded(&observations), None);
}

// spec: LCY#runs
// spec: RT#termination
#[test]
fn db_oracle_termination_success_none_before_the_instance_has_run() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "job");
    insert_observation(&db, &resource, "container_removed", &serde_json::json!({}))
        .expect("insert");
    insert_observation(&db, &resource, "unit_inactive", &serde_json::json!({})).expect("insert");
    let oracle = DbWorldOracle::new(DbHandle::from_db(db));
    assert_eq!(oracle.termination_success(&resource), None);
}

// spec: LCY#runs
// The supervisor takes a while to set a container up, and an iteration in
// between finds it missing.
#[test]
fn a_container_missing_while_its_unit_comes_up_leaves_the_instance_scheduled() {
    let resource = dep("app", "job");
    let mut observations = vec![obs("start_issued"), obs("container_removed")];
    assert_eq!(
        derive_run_state(&resource, &observations),
        LifecycleState::Scheduled
    );
    assert!(!crate::runtime::gc::is_torn_down(
        LifecycleState::Scheduled,
        &observations
    ));

    observations.push(obs("container_running"));
    assert_eq!(
        derive_run_state(&resource, &observations),
        LifecycleState::Running
    );
    // Once the container has been seen, its removal is the end of the run.
    observations.push(obs("container_removed"));
    assert_eq!(
        derive_run_state(&resource, &observations),
        LifecycleState::Unscheduled
    );
}

// spec: LCY#runs
#[test]
fn an_instance_stopped_before_its_container_was_seen_is_unscheduled_once_its_unit_ends() {
    let resource = dep("app", "job");
    for ended in ["unit_inactive", "unit_failed", "unit_start_limit_hit"] {
        for observations in [
            [
                obs("start_issued"),
                obs("container_removed"),
                obs("stop_sent"),
                obs(ended),
            ],
            [
                obs("start_issued"),
                obs("stop_sent"),
                obs(ended),
                obs("container_removed"),
            ],
        ] {
            assert_eq!(
                derive_lifecycle_state(&resource, &observations),
                LifecycleState::Unscheduled,
                "{ended}"
            );
        }
    }
}

// spec: RT#termination
// The supervisor can report the failure before the exit is recorded, and the
// unit's cleanup reads as inactive afterwards.
#[test]
fn a_failure_the_supervisor_reported_before_an_unknown_exit_is_a_failure() {
    let observations = [
        obs("container_running"),
        obs("unit_failed"),
        exited(-1),
        obs("container_removed"),
        obs("unit_inactive"),
    ];
    assert_eq!(container_run_succeeded(&observations), Some(false));
}

// spec: RT#barriers
// An instance whose start is held, as by an image still being pulled, has
// only its absence on record.
#[test]
fn db_oracle_run_state_is_pending_until_the_instance_has_run() {
    let db = Db::open_in_memory().expect("open");
    let resource = dep("app", "job");
    for kind in ["container_removed", "unit_inactive"] {
        insert_observation(&db, &resource, kind, &serde_json::json!({})).expect("insert");
    }
    let db = DbHandle::from_db(db);
    let oracle = DbWorldOracle::new(db.clone());
    assert_eq!(oracle.run_state(&resource), Ok(LifecycleState::Pending));
    assert_eq!(
        oracle.lifecycle_state(&resource),
        Ok(LifecycleState::Unscheduled)
    );

    let started = resource.clone();
    db.call(move |db| {
        for kind in ["start_issued", "container_removed", "unit_inactive"] {
            insert_observation(db, &started, kind, &serde_json::json!({})).expect("insert");
        }
    });
    assert_eq!(oracle.run_state(&resource), Ok(LifecycleState::Unscheduled));
    assert_eq!(oracle.termination_success(&resource), Some(true));
}
