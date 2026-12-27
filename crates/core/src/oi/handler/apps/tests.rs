use serde_json::json;

use crate::oi::test_support::{MINIMAL_SCRIPT, TestOi, runaway_limits};

// spec: APPS#registration
// spec: APPS#listing
#[test]
fn register_creates_generation_one_and_lists_app() {
    let oi = TestOi::new();
    let result = oi
        .call(
            "/apps/create",
            json!({ "app": "demo", "script": MINIMAL_SCRIPT }),
        )
        .unwrap();
    assert_eq!(result["generation"], 1);

    let list = oi.call("/apps/list", json!({})).unwrap();
    let apps = list.as_array().unwrap();
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0]["name"], "demo");
    assert_eq!(apps[0]["status"], "not_installed");
    assert_eq!(apps[0]["fault_count"], 0);
    assert_eq!(apps[0]["has_stopped_resources"], false);
}

// spec: APPS#registration
#[test]
fn register_rejects_invalid_names() {
    let oi = TestOi::new();
    for name in ["_hidden", "ab", "-leading", "trailing-"] {
        let (code, _) = oi
            .call(
                "/apps/create",
                json!({ "app": name, "script": MINIMAL_SCRIPT }),
            )
            .unwrap_err();
        assert_eq!(code, "requirements_invalid", "name: {name}");
    }
}

// spec: APPS#registration
#[test]
fn register_rejects_duplicate_app() {
    let oi = TestOi::with_app("demo");
    let (code, message) = oi
        .call(
            "/apps/create",
            json!({ "app": "demo", "script": MINIMAL_SCRIPT }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("already registered"), "message: {message}");
}

// spec: APPS#registration
// spec: FLTS#fault-records
#[test]
fn register_with_failing_script_files_script_error_fault() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "broken", "script": r#"throw "boom";"# }),
    )
    .unwrap();

    let faults = oi.call("/faults/list", json!({ "app": "broken" })).unwrap();
    let faults = faults.as_array().unwrap();
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0]["kind"], "script_error");

    // The script-error gate also blocks install.
    let (code, _) = oi
        .call("/apps/install", json!({ "app": "broken" }))
        .unwrap_err();
    assert_eq!(code, "script_error");
}

// spec: APPS#description
#[test]
fn describe_returns_resources_and_status() {
    let oi = TestOi::with_app("demo");
    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["status"], "not_installed");
    assert_eq!(desc["generation"], 1);
    let resources = desc["resources"].as_array().unwrap();
    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0]["name"], "web");
    assert_eq!(resources[0]["stopped"], false);
    // spec: CTL#scaling
    assert_eq!(resources[0]["scale"]["low"], 1);
    assert_eq!(resources[0]["scale"]["high"], 4);
    assert_eq!(resources[0]["scale"]["current"], 1);
    assert!(desc["faults"].as_array().unwrap().is_empty());
    assert!(desc["params"].as_array().unwrap().is_empty());
}

// spec: WIRE#resource-type-names
// The type names were the Rust names lowercased, which wrote an external
// volume as `externalvolume`.
#[test]
fn describe_and_plan_name_resource_types_as_the_wire_does() {
    let oi = TestOi::new();
    let script = r#"
        app.external_volume("shared");
        app.external_service("upstream", 5432);
        app.deployment("web");
        app.job("migrate");
        app.service("front");
        app.volume("data");
    "#;
    oi.call("/apps/create", json!({ "app": "demo", "script": script }))
        .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let mut types: Vec<&str> = desc["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["type"].as_str().unwrap())
        .collect();
    types.sort_unstable();
    assert_eq!(
        types,
        [
            "deployment",
            "external_service",
            "external_volume",
            "job",
            "service",
            "volume"
        ]
    );

    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_script": MINIMAL_SCRIPT }),
        )
        .unwrap();
    let mut removed: Vec<&str> = plan["diff"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["change"] == "removed")
        .map(|d| d["resource_type"].as_str().unwrap())
        .collect();
    removed.sort_unstable();
    assert_eq!(
        removed,
        [
            "external_service",
            "external_volume",
            "job",
            "service",
            "volume"
        ]
    );
}

// spec: APPS#description
#[test]
fn describe_unknown_app_is_not_found() {
    let oi = TestOi::new();
    let (code, _) = oi
        .call("/apps/show", json!({ "app": "ghost" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: APPS#update
// spec: APPS#generation-history
#[test]
fn update_bumps_generation_and_records_history() {
    let oi = TestOi::with_app("demo");
    let updated_script = r#"
        app.deployment("web")
            .image("docker.io/library/nginx:1.30")
            .scale(2);
    "#;
    let result = oi
        .call(
            "/apps/update",
            json!({ "app": "demo", "script": updated_script }),
        )
        .unwrap();
    assert_eq!(result["generation"], 2);

    let generations = oi
        .call("/apps/generations", json!({ "app": "demo" }))
        .unwrap();
    let entries = generations.as_array().unwrap();
    assert_eq!(entries.len(), 2);
    let kinds: Vec<&str> = entries
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"register"));
    assert!(kinds.contains(&"script_update"));
}

// spec: APPS#update
// spec: WIRE#error-codes
#[test]
fn an_update_whose_definition_runs_away_is_refused_and_files_nothing() {
    let oi = TestOi::with_script_limits(runaway_limits());
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();

    let (code, message) = oi
        .call(
            "/apps/update",
            json!({ "app": "demo", "script": format!("loop {{}}\n{MINIMAL_SCRIPT}") }),
        )
        .unwrap_err();
    assert_eq!(code, "evaluation_runaway", "{message}");
    let generations = oi
        .call("/apps/generations", json!({ "app": "demo" }))
        .unwrap();
    assert_eq!(generations.as_array().unwrap().len(), 1);
    let faults = oi.call("/faults/list", json!({ "app": "demo" })).unwrap();
    assert_eq!(faults, json!([]));
}

// spec: APPS#update
#[test]
fn update_unknown_app_is_not_found() {
    let oi = TestOi::new();
    let (code, _) = oi
        .call(
            "/apps/update",
            json!({ "app": "ghost", "script": MINIMAL_SCRIPT }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: APPS#removal
#[test]
fn remove_deletes_registered_app() {
    let oi = TestOi::with_app("demo");
    oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();
    let list = oi.call("/apps/list", json!({})).unwrap();
    assert!(list.as_array().unwrap().is_empty());

    let (code, _) = oi
        .call("/apps/remove", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: APPS#removal
#[test]
fn remove_rejects_installed_app() {
    let oi = TestOi::with_app("demo");
    oi.install("demo");
    let (code, message) = oi
        .call("/apps/remove", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("uninstall first"), "message: {message}");
}

#[test]
fn uninstall_requires_installed_phase() {
    let oi = TestOi::with_app("demo");
    let (code, _) = oi
        .call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "not_installed");

    let (code, _) = oi
        .call("/apps/uninstall", json!({ "app": "ghost" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: SHL#session-end
#[test]
fn uninstalling_an_app_ends_its_shell_sessions() {
    use crate::oi::shells::{ShellSession, StopSignal};
    use seedling_protocol::names::SessionId;

    let oi = TestOi::with_app("demo");
    oi.install("demo");
    let stop = StopSignal::new();
    oi.state.shells.insert(ShellSession::starting(
        SessionId::generate(),
        seedling_protocol::names::AppName::new("demo").unwrap(),
        "shell".to_owned(),
        None,
        (24, 80),
        stop.clone(),
    ));

    oi.call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap();

    assert!(stop.is_requested(), "the session outlived the install");
    assert!(oi.state.shells.list(Some("demo")).is_empty());
}

// spec: ACI#uninstall
#[test]
fn uninstall_answers_each_phase_as_the_spec_says() {
    use crate::runtime::apps::AppPhase;
    use seedling_protocol::events::OiEvent;

    let oi = TestOi::with_app("demo");
    oi.install("demo");
    let mut events = oi.state.event_tx.subscribe();

    let result = oi
        .call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap();
    assert_eq!(result, json!({}));

    // The app is already `Uninstalling` when the answer arrives.
    assert!(matches!(
        *oi.state.registry.read().get("demo").unwrap().phase.lock(),
        AppPhase::Uninstalling
    ));
    let phase_event = loop {
        if let OiEvent::AppPhaseChanged { app, phase, .. } =
            events.try_recv().expect("an AppPhaseChanged event")
        {
            break (app.to_string(), phase);
        }
    };
    assert_eq!(phase_event, ("demo".to_owned(), "uninstalling".to_owned()));

    let (code, _) = oi
        .call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "not_installed", "while Uninstalling");
}

// spec: TRD#uninstall-admission
// The app stays in `Installed` for the whole of an action, so the phase gate
// let an uninstall through mid-action and the reconciler began tearing down
// what the closure was still driving. Only the scheduler knows.
#[test]
fn uninstall_is_refused_while_an_action_holds_the_app() {
    use seedling_protocol::events::OperationTarget;
    use seedling_protocol::names::{ActionName, AppName};

    let oi = TestOi::with_app("demo");
    oi.install("demo");

    let app = AppName::new("demo").expect("app name");
    let action = ActionName::new("backup").expect("action name");
    oi.state.scheduler.lock().admit(
        &app,
        &OperationTarget::Action(action),
        crate::runtime::param_map::ParamMap::default(),
        1,
        "test",
        &parking_lot::Mutex::new(crate::runtime::apps::AppPhase::Installed),
        None,
    );

    let (code, message) = oi
        .call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "operation_in_progress");
    assert!(message.contains("backup"), "names the action: {message}");

    // The refusal left the app alone: no teardown was started under the
    // action. (`status` is a health rollup over the installed app, so an
    // app whose deployment is not actually running reads as degraded.)
    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_ne!(desc["status"], "uninstalling", "no teardown began");
    assert_ne!(desc["status"], "not_installed");

    // Once the action is done the uninstall goes through.
    oi.state.scheduler.lock().complete_current(|_| None);
    oi.call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap();
    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["status"], "uninstalling");
}

// spec: TRD#uninstall-admission
// A queued action came back as the anonymous "an action is queued", which
// tells an operator nothing they can cancel. The spec asks for the action to
// be named whether it is running or waiting.
#[test]
fn the_refusal_names_a_queued_action_as_well_as_a_running_one() {
    use seedling_protocol::events::OperationTarget;
    use seedling_protocol::names::{ActionName, AppName};

    let oi = TestOi::with_app("demo");
    oi.install("demo");

    let installed = || parking_lot::Mutex::new(crate::runtime::apps::AppPhase::Installed);
    let demo = AppName::new("demo").expect("app name");
    let other = AppName::new("other").expect("app name");
    let backup = ActionName::new("backup").expect("action name");

    // Another app holds the one operation slot, so demo's action queues
    // behind it rather than running.
    let mut sched = oi.state.scheduler.lock();
    sched.admit(
        &other,
        &OperationTarget::Action(backup.clone()),
        crate::runtime::param_map::ParamMap::default(),
        1,
        "test",
        &installed(),
        None,
    );
    let queued = sched.admit(
        &demo,
        &OperationTarget::Action(backup),
        crate::runtime::param_map::ParamMap::default(),
        1,
        "test",
        &installed(),
        None,
    );
    assert_eq!(queued, crate::runtime::scheduler::ScheduleResult::Queued);
    drop(sched);

    let (code, message) = oi
        .call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "operation_in_progress");
    assert!(message.contains("backup"), "names the action: {message}");
    assert!(message.contains("queued"), "says it is waiting: {message}");
}

// spec: TRD#uninstall-admission
// The runtime queues gate runs of its own accord, so an uninstall refused
// while one waited could be refused for as long as the app failed to set up.
#[test]
fn an_uninstall_withdraws_a_queued_gate_run() {
    use seedling_protocol::events::OperationTarget;
    use seedling_protocol::names::{ActionName, AppName, GateName};

    let oi = TestOi::with_app("demo");
    oi.install("demo");

    let installed = || parking_lot::Mutex::new(crate::runtime::apps::AppPhase::Installed);
    let demo = AppName::new("demo").expect("app name");
    let other = AppName::new("other").expect("app name");

    let mut sched = oi.state.scheduler.lock();
    sched.admit(
        &other,
        &OperationTarget::Action(ActionName::new("backup").expect("action name")),
        crate::runtime::param_map::ParamMap::default(),
        1,
        "test",
        &installed(),
        None,
    );
    let queued = sched.admit(
        &demo,
        &OperationTarget::Gate(GateName::new("migrate").expect("gate name")),
        crate::runtime::param_map::ParamMap::default(),
        1,
        "gate",
        &installed(),
        None,
    );
    assert_eq!(queued, crate::runtime::scheduler::ScheduleResult::Queued);
    drop(sched);

    oi.call("/apps/uninstall", json!({ "app": "demo" }))
        .expect("a queued gate run does not hold the app");
    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["status"], "uninstalling");
    let sched = oi.state.scheduler.lock();
    assert!(
        sched.queue_iter().all(|q| q.app != demo),
        "the gate run is withdrawn"
    );
    assert!(
        sched
            .active()
            .is_some_and(|a| a.app == other && !a.cancel_token.is_cancelled()),
        "another app's operation is left alone"
    );
}

// spec: CTL#scaling
#[test]
fn uninstall_transitions_phase_and_resets_scaling() {
    let oi = TestOi::with_app("demo");
    oi.install("demo");
    oi.call(
        "/apps/scale",
        json!({ "app": "demo", "deployment": "web", "scale": 3 }),
    )
    .unwrap();

    oi.call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["status"], "uninstalling");
    assert_eq!(desc["resources"][0]["scale"]["current"], 1);
}

// spec: APPS#definition-retrieval
#[test]
fn script_returns_current_and_historic_generations() {
    let oi = TestOi::with_app("demo");
    let result = oi.call("/apps/script", json!({ "app": "demo" })).unwrap();
    assert_eq!(result["generation"], 1);
    assert_eq!(result["script"], MINIMAL_SCRIPT);

    let updated_script = r#"app.deployment("web").image("docker.io/library/nginx:1.30");"#;
    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": updated_script }),
    )
    .unwrap();
    let result = oi
        .call("/apps/script", json!({ "app": "demo", "generation": 1 }))
        .unwrap();
    assert_eq!(result["generation"], 1);
    assert_eq!(result["script"], MINIMAL_SCRIPT);

    let (code, _) = oi
        .call("/apps/script", json!({ "app": "ghost" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: APPS#definition-retrieval
#[test]
fn script_at_nonexistent_generation_is_not_found() {
    let oi = TestOi::with_app("demo");
    let (code, message) = oi
        .call("/apps/script", json!({ "app": "demo", "generation": 42 }))
        .unwrap_err();
    assert_eq!(code, "not_found");
    assert!(message.contains("generation 42"), "message: {message}");
}

// spec: APPS#generation-history
#[test]
fn generations_unknown_app_is_not_found() {
    let oi = TestOi::new();
    let (code, _) = oi
        .call("/apps/generations", json!({ "app": "ghost" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: PRM#change-planning
#[test]
fn plan_with_no_proposals_returns_empty_diff() {
    let oi = TestOi::with_app("demo");
    let plan = oi.call("/apps/plan", json!({ "app": "demo" })).unwrap();
    assert!(plan["diff"].as_array().unwrap().is_empty());
    assert!(plan["gates_would_run"].as_array().unwrap().is_empty());
    assert_eq!(plan["errors"], json!([]));
}

// spec: PRM#change-planning
#[test]
fn plan_reports_added_removed_and_modified_resources() {
    let oi = TestOi::with_app("demo");
    let proposed = r#"
        app.deployment("web")
            .image("docker.io/library/nginx:1.30")
            .scale(1..=4);
        app.volume("data");
    "#;
    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_script": proposed }),
        )
        .unwrap();
    let diff = plan["diff"].as_array().unwrap();
    let added = diff
        .iter()
        .find(|d| d["change"] == "added")
        .expect("added entry");
    assert_eq!(added["resource_type"], "volume");
    assert_eq!(added["resource_name"], "data");
    let modified = diff
        .iter()
        .find(|d| d["change"] == "modified")
        .expect("modified entry");
    assert_eq!(modified["resource_name"], "web");
    assert!(!modified["fields"].as_array().unwrap().is_empty());

    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_script": r#"app.volume("data");"# }),
        )
        .unwrap();
    let diff = plan["diff"].as_array().unwrap();
    assert!(
        diff.iter()
            .any(|d| d["change"] == "removed" && d["resource_name"] == "web")
    );
}

// spec: PRM#change-planning
#[test]
fn plan_with_failing_proposed_script_reports_errors() {
    let oi = TestOi::with_app("demo");
    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_script": r#"throw "nope";"# }),
        )
        .unwrap();
    assert_eq!(plan["errors"].as_array().unwrap().len(), 1);
}

// spec: CTL#scaling
#[test]
fn scale_persists_decision_within_bounds() {
    let oi = TestOi::with_app("demo");
    let result = oi
        .call(
            "/apps/scale",
            json!({ "app": "demo", "deployment": "web", "scale": 3 }),
        )
        .unwrap();
    assert_eq!(result["scale"], 3);
    assert_eq!(result["bounds"]["low"], 1);
    assert_eq!(result["bounds"]["high"], 4);

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["resources"][0]["scale"]["current"], 3);
}

// spec: CTL#scaling
// spec: EVT#app-events
#[test]
fn an_unreadable_earlier_scale_is_reported_as_null() {
    use seedling_protocol::events::OiEvent;

    let oi = TestOi::with_app("demo");
    oi.state.db.call(|db| {
        db.conn
            .execute(
                "INSERT INTO scaling_decisions (app, deployment, scale, updated_at) \
                 VALUES ('demo', 'web', 'many', '')",
                [],
            )
            .unwrap()
    });
    let mut events = oi.state.event_tx.subscribe();
    let result = oi
        .call(
            "/apps/scale",
            json!({ "app": "demo", "deployment": "web", "scale": 2 }),
        )
        .unwrap();
    assert_eq!(result["scale"], 2);

    let previous = std::iter::from_fn(|| events.try_recv().ok())
        .find_map(|ev| match ev {
            OiEvent::ScaleChanged { previous_scale, .. } => Some(previous_scale),
            _ => None,
        })
        .expect("a ScaleChanged event");
    assert_eq!(previous, None);

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["resources"][0]["scale"]["current"], 2);
}

// spec: CTL#scaling
#[test]
fn scale_clamps_to_bounds_and_validates_targets() {
    let oi = TestOi::with_app("demo");
    let result = oi
        .call(
            "/apps/scale",
            json!({ "app": "demo", "deployment": "web", "scale": 99 }),
        )
        .unwrap();
    assert_eq!(result["scale"], 4);

    let (code, _) = oi
        .call(
            "/apps/scale",
            json!({ "app": "demo", "deployment": "ghost", "scale": 2 }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");

    let (code, _) = oi
        .call(
            "/apps/scale",
            json!({ "app": "ghost", "deployment": "web", "scale": 2 }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: CTL#deployment-restart
#[test]
fn restart_returns_restart_id_for_known_deployment() {
    let oi = TestOi::with_app("demo");
    oi.install("demo");
    let result = oi
        .call(
            "/apps/restart",
            json!({ "app": "demo", "deployment": "web" }),
        )
        .unwrap();
    assert!(!result["restart_id"].as_str().unwrap().is_empty());
    assert!(result.get("operation_id").is_none());

    let (code, _) = oi
        .call(
            "/apps/restart",
            json!({ "app": "demo", "deployment": "ghost" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: CTL#deployment-restart
#[test]
fn restart_of_an_app_that_is_not_installed_is_refused() {
    let oi = TestOi::with_app("demo");
    let (code, _) = oi
        .call(
            "/apps/restart",
            json!({ "app": "demo", "deployment": "web" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_installed");
}

// spec: CTL#resource-stop
#[test]
fn stop_resource_marks_it_stopped_everywhere() {
    let oi = TestOi::with_app("demo");
    oi.call(
        "/apps/resource/stop",
        json!({ "app": "demo", "kind": "deployment", "name": "web" }),
    )
    .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["resources"][0]["stopped"], true);
    let stopped = desc["stopped_resources"].as_array().unwrap();
    assert_eq!(stopped.len(), 1);
    assert_eq!(stopped[0]["kind"], "deployment");
    assert_eq!(stopped[0]["name"], "web");

    let list = oi.call("/apps/list", json!({})).unwrap();
    assert_eq!(list[0]["has_stopped_resources"], true);
}

// spec: CTL#resource-stop
#[test]
fn stop_resource_rejects_unstoppable_kind_and_unknown_resource() {
    let oi = TestOi::with_app("demo");
    let (code, message) = oi
        .call(
            "/apps/resource/stop",
            json!({ "app": "demo", "kind": "service", "name": "web" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("cannot be stopped"), "message: {message}");

    // A kind that names nothing at all is rejected the same way: the endpoint
    // takes deployment, job and ingress, and refuses everything else.
    let (code, _) = oi
        .call(
            "/apps/resource/stop",
            json!({ "app": "demo", "kind": "wombat", "name": "web" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");

    let (code, _) = oi
        .call(
            "/apps/resource/stop",
            json!({ "app": "demo", "kind": "deployment", "name": "ghost" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: CTL#resource-stop
#[test]
fn unstop_resource_clears_stopped_flag() {
    let oi = TestOi::with_app("demo");
    oi.call(
        "/apps/resource/stop",
        json!({ "app": "demo", "kind": "deployment", "name": "web" }),
    )
    .unwrap();
    oi.call(
        "/apps/resource/unstop",
        json!({ "app": "demo", "kind": "deployment", "name": "web" }),
    )
    .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["resources"][0]["stopped"], false);
    assert!(desc["stopped_resources"].as_array().unwrap().is_empty());

    let (code, _) = oi
        .call(
            "/apps/resource/unstop",
            json!({ "app": "demo", "kind": "gadget", "name": "web" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");

    let (code, _) = oi
        .call(
            "/apps/resource/unstop",
            json!({ "app": "demo", "kind": "service", "name": "web" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
}

// spec: CTL#resource-stop
#[test]
fn unstop_resource_names_only_declared_resources() {
    let oi = TestOi::with_app("demo");
    let (code, _) = oi
        .call(
            "/apps/resource/unstop",
            json!({ "app": "demo", "kind": "deployment", "name": "ghost" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");

    let (code, _) = oi
        .call(
            "/apps/resource/unstop",
            json!({ "app": "ghost", "kind": "deployment", "name": "web" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: CTL#resource-stop
#[test]
fn unstopping_a_resource_that_is_not_stopped_emits_no_event() {
    use seedling_protocol::events::OiEvent;

    let oi = TestOi::with_app("demo");
    let mut events = oi.state.event_tx.subscribe();
    oi.call(
        "/apps/resource/unstop",
        json!({ "app": "demo", "kind": "deployment", "name": "web" }),
    )
    .unwrap();
    assert!(
        !std::iter::from_fn(|| events.try_recv().ok())
            .any(|ev| matches!(ev, OiEvent::ResourceUnstopped { .. })),
        "a no-op unstop emitted an event"
    );

    oi.call(
        "/apps/resource/stop",
        json!({ "app": "demo", "kind": "deployment", "name": "web" }),
    )
    .unwrap();
    oi.call(
        "/apps/resource/unstop",
        json!({ "app": "demo", "kind": "deployment", "name": "web" }),
    )
    .unwrap();
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|ev| matches!(ev, OiEvent::ResourceUnstopped { .. })),
        "reversing a stop emitted no event"
    );
}

// spec: CTL#resource-stop
#[test]
fn an_update_discards_stops_of_resources_it_no_longer_declares() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": r#"
            app.deployment("web").image("docker.io/library/nginx:1.29");
            app.deployment("worker").image("docker.io/library/nginx:1.29");
        "# }),
    )
    .unwrap();
    for name in ["web", "worker"] {
        oi.call(
            "/apps/resource/stop",
            json!({ "app": "demo", "kind": "deployment", "name": name }),
        )
        .unwrap();
    }

    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": r#"
            app.deployment("web").image("docker.io/library/nginx:1.29");
        "# }),
    )
    .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let stopped = desc["stopped_resources"].as_array().unwrap();
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert_eq!(stopped[0]["name"], "web");

    // Declaring it again does not bring the old stop back.
    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": r#"
            app.deployment("web").image("docker.io/library/nginx:1.29");
            app.deployment("worker").image("docker.io/library/nginx:1.29");
        "# }),
    )
    .unwrap();
    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["stopped_resources"].as_array().unwrap().len(), 1);
}

// spec: CTL#resource-stop
#[test]
fn unstop_all_clears_every_stopped_resource() {
    let oi = TestOi::with_app("demo");
    oi.call(
        "/apps/resource/stop",
        json!({ "app": "demo", "kind": "deployment", "name": "web" }),
    )
    .unwrap();
    oi.call("/apps/unstop", json!({ "app": "demo" })).unwrap();

    let list = oi.call("/apps/list", json!({})).unwrap();
    assert_eq!(list[0]["has_stopped_resources"], false);

    let (code, _) = oi
        .call("/apps/unstop", json!({ "app": "ghost" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: CTL#resource-stop
// A change being committed holds the app with no operation behind it, and the
// refusal told the operator to cancel an operation that did not exist.
#[test]
fn a_stop_during_a_change_names_the_change_rather_than_an_operation() {
    let oi = TestOi::with_app("demo");
    let demo = seedling_protocol::names::AppName::new("demo").expect("app name");
    let _hold = crate::runtime::scheduler::AppHold::take(&oi.state.scheduler, &demo)
        .expect("a free app can be held");

    let (code, message) = oi
        .call(
            "/apps/resource/stop",
            json!({ "app": "demo", "kind": "deployment", "name": "web" }),
        )
        .unwrap_err();
    assert_eq!(code, "operation_in_progress");
    assert!(
        message.contains("a change to it is being applied"),
        "{message}"
    );
    assert!(!message.contains("/apps/action/cancel"), "{message}");
}

/// An app whose definition carries every kind of state `/apps/update` derives
/// by diffing the registry: a named volume, a scaled deployment, and a
/// scheduled action.
const DERIVED_STATE_SCRIPT: &str = r#"
    app.volume("data");
    app.deployment("web")
        .image("docker.io/library/nginx:1.29")
        .scale(1..=4);
    app.on_action("vacuum", |rt, _p| {
        rt.start(app.job().image("docker.io/library/busybox:1.37").command("true"))
            .terminated();
    }).on_schedule("H 3 * * *");
"#;

// spec: APPS#update
// A script that throws part-way through evaluation must not have its partial
// result swapped into the registry, or every post-update diff reads the
// resources declared below the throw as deleted — holding live volume data,
// wiping scaling decisions, tearing down forwards, and pruning schedules, all
// from a typo.
#[test]
fn failed_update_leaves_derived_state_untouched() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": DERIVED_STATE_SCRIPT }),
    )
    .unwrap();
    oi.install("demo");
    oi.call(
        "/apps/scale",
        json!({ "app": "demo", "deployment": "web", "scale": 3 }),
    )
    .unwrap();

    let schedules_before = oi
        .state
        .db
        .call(|db| {
            crate::runtime::db::list_schedules(
                db,
                &seedling_protocol::names::AppName::new("demo").unwrap(),
            )
        })
        .unwrap();
    assert_eq!(schedules_before.len(), 1, "precondition: schedule exists");

    // Declares the deployment, then throws. Everything below the throw —
    // the volume, the scale bounds, the scheduled action — is absent from
    // the partial evaluation.
    let broken = r#"
        app.deployment("web").image("docker.io/library/nginx:1.29");
        throw "typo";
        app.volume("data");
    "#;
    let generation_before =
        oi.call("/apps/show", json!({ "app": "demo" })).unwrap()["generation"].clone();
    // spec: APPS#update — the request is refused.
    let (code, message) = oi
        .call("/apps/update", json!({ "app": "demo", "script": broken }))
        .unwrap_err();
    assert_eq!(code, "script_error");
    assert!(message.contains("typo"), "{message}");

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(
        desc["generation"], generation_before,
        "the generation is not bumped"
    );

    let resources = desc["resources"].as_array().unwrap();
    assert!(
        resources
            .iter()
            .any(|r| r["type"] == "volume" && r["name"] == "data"),
        "the volume must survive a failed update: {resources:#?}"
    );

    let web = resources
        .iter()
        .find(|r| r["name"] == "web")
        .expect("deployment still present");
    assert_eq!(
        web["scale"]["current"], 3,
        "scaling decisions must not be clamped against a partial definition"
    );

    let schedules_after = oi
        .state
        .db
        .call(|db| {
            crate::runtime::db::list_schedules(
                db,
                &seedling_protocol::names::AppName::new("demo").unwrap(),
            )
        })
        .unwrap();
    assert_eq!(
        schedules_after.len(),
        1,
        "the scheduled action must not be pruned"
    );

    // The refusal is the report; nothing is filed against the app.
    let faults = desc["faults"].as_array().unwrap();
    assert!(
        faults.is_empty(),
        "a refused update files no fault: {faults:#?}"
    );
}

// spec: APPS#registration
// A registration that could not be persisted must not be observable: the
// in-memory entry used to survive the failed DB write, so `/apps/list` showed
// an app that a restart silently dropped (load_from_db skips generation-0
// rows) and a retried `/apps/create` was rejected as already registered.
#[test]
fn failed_registration_leaves_nothing_behind() {
    let oi = TestOi::new();

    // Break the generation write specifically: the app row is written first,
    // so this exercises the half-committed case rather than a total failure.
    oi.state
        .db
        .call(|db| {
            db.conn
                .execute("ALTER TABLE generations RENAME TO generations_hidden", [])
        })
        .expect("hide generations table");

    let err = oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": MINIMAL_SCRIPT }),
    );
    assert!(err.is_err(), "registration must fail when persistence does");

    let list = oi.call("/apps/list", json!({})).unwrap();
    assert!(
        list.as_array().unwrap().is_empty(),
        "a failed registration must not appear in listings: {list:#?}"
    );

    oi.state
        .db
        .call(|db| {
            db.conn
                .execute("ALTER TABLE generations_hidden RENAME TO generations", [])
        })
        .expect("restore generations table");

    // The retry contract: nothing was left to collide with.
    let result = oi
        .call(
            "/apps/create",
            json!({ "app": "demo", "script": MINIMAL_SCRIPT }),
        )
        .expect("retry after a transient persistence failure must succeed");
    assert_eq!(result["generation"], 1);
}

// spec: CTL#app-priority
#[test]
fn priority_persists_and_is_described() {
    let oi = TestOi::with_app("demo");
    let result = oi
        .call(
            "/apps/priority",
            json!({ "app": "demo", "priority": "high" }),
        )
        .unwrap();
    assert_eq!(result["priority"], "high");

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["priority"], "high");

    let list = oi.call("/apps/list", json!({})).unwrap();
    assert_eq!(list[0]["priority"], "high");
}

// spec: CTL#app-priority
#[test]
fn an_app_that_was_never_set_describes_as_normal() {
    let oi = TestOi::with_app("demo");
    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["priority"], "normal");
    let list = oi.call("/apps/list", json!({})).unwrap();
    assert_eq!(list[0]["priority"], "normal");
}

// spec: CTL#app-priority
// The per-Deployment field carries the level the definition declares, which is
// a different thing from the app's operator-set priority.
#[test]
fn show_carries_the_declared_deployment_priority() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.deployment("api")
                    .image("docker.io/library/nginx:1.29")
                    .priority(Priority.Critical);
                app.deployment("batch")
                    .image("docker.io/library/nginx:1.29");
            "#,
        }),
    )
    .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let by_name: std::collections::BTreeMap<String, String> = desc["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["name"].as_str().unwrap().to_owned(),
                r["priority"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert_eq!(by_name["api"], "critical");
    assert_eq!(by_name["batch"], "normal");
}

// spec: CTL#app-priority
#[test]
fn priority_rejects_an_unknown_level_and_leaves_the_stored_value() {
    let oi = TestOi::with_app("demo");
    oi.call(
        "/apps/priority",
        json!({ "app": "demo", "priority": "low" }),
    )
    .unwrap();

    let (code, _) = oi
        .call(
            "/apps/priority",
            json!({ "app": "demo", "priority": "urgent" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["priority"], "low");
}

// spec: CTL#app-priority
#[test]
fn priority_on_an_unregistered_app_is_not_found() {
    let oi = TestOi::new();
    let (code, _) = oi
        .call(
            "/apps/priority",
            json!({ "app": "ghost", "priority": "high" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: CTL#app-priority
#[test]
fn every_accepted_level_round_trips() {
    let oi = TestOi::with_app("demo");
    for level in ["high", "normal", "low"] {
        let result = oi
            .call(
                "/apps/priority",
                json!({ "app": "demo", "priority": level }),
            )
            .unwrap();
        assert_eq!(result["priority"], level);
        let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
        assert_eq!(desc["priority"], level);
    }
}

// spec: CTL#app-priority
#[test]
fn uninstall_discards_the_stored_priority() {
    let oi = TestOi::with_app("demo");
    oi.install("demo");
    oi.call(
        "/apps/priority",
        json!({ "app": "demo", "priority": "high" }),
    )
    .unwrap();

    oi.call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["priority"], "normal");
}

// spec: PRIO#resource-control-groups
// An app named for the infrastructure slice component would have its workloads
// share the group holding the proxy and the resolver.
#[test]
fn an_app_cannot_be_registered_into_the_infra_slice() {
    let oi = TestOi::new();
    let (code, message) = oi
        .call(
            "/apps/create",
            json!({ "app": "infra", "script": crate::oi::test_support::MINIMAL_SCRIPT }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("reserved"), "got: {message}");

    // A name that merely contains it is an ordinary app.
    oi.call(
        "/apps/create",
        json!({ "app": "infra-tools", "script": crate::oi::test_support::MINIMAL_SCRIPT }),
    )
    .unwrap();
}

const TYPED_SCRIPT: &str = r#"
    app.canopy_type("tamanu-central");
    app.deployment("web").image("docker.io/library/nginx:1.29");
"#;

fn stored_canopy_types(oi: &TestOi) -> Vec<(String, String)> {
    oi.state
        .db
        .call(crate::runtime::canopy::store::list_apps)
        .unwrap()
        .into_iter()
        .map(|a| (a.app, a.canopy_type))
        .collect()
}

// spec: APPS#description
#[test]
fn show_carries_the_declared_canopy_type_or_null() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "typed", "script": TYPED_SCRIPT }),
    )
    .unwrap();
    oi.call(
        "/apps/create",
        json!({ "app": "plain", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();

    let typed = oi.call("/apps/show", json!({ "app": "typed" })).unwrap();
    assert_eq!(typed["canopy_type"], "tamanu-central");
    let plain = oi.call("/apps/show", json!({ "app": "plain" })).unwrap();
    assert_eq!(plain["canopy_type"], serde_json::Value::Null);
}

// spec: CNR#applications
#[test]
fn applying_a_definition_records_changes_and_drops_the_canopy_type() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": TYPED_SCRIPT }),
    )
    .unwrap();
    assert_eq!(
        stored_canopy_types(&oi),
        [("demo".to_owned(), "tamanu-central".to_owned())]
    );

    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": TYPED_SCRIPT.replace("tamanu-central", "tamanu-facility") }),
    )
    .unwrap();
    assert_eq!(
        stored_canopy_types(&oi),
        [("demo".to_owned(), "tamanu-facility".to_owned())]
    );

    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();
    assert!(stored_canopy_types(&oi).is_empty());
}

// spec: CNR#applications
#[test]
fn a_refused_update_leaves_the_recorded_type_alone() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": TYPED_SCRIPT }),
    )
    .unwrap();
    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": "throw \"typo\";" }),
    )
    .unwrap_err();
    assert_eq!(
        stored_canopy_types(&oi),
        [("demo".to_owned(), "tamanu-central".to_owned())],
        "a definition that did not evaluate says nothing of its type"
    );
}

// spec: CNR#applications
#[test]
fn deregistering_forgets_the_canopy_type() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": TYPED_SCRIPT }),
    )
    .unwrap();
    oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();
    assert!(stored_canopy_types(&oi).is_empty());
}

/// An app name is the runtime's identity for an app, so a mapping outliving
/// the app it was made for is inherited by the next app of that name rather
/// than belonging to nobody — and a volume mapping carries a target and a
/// read-only flag, so the inheritance is access, not clutter.
// spec: TRD#deregistration
#[test]
fn deregistering_discards_the_external_mappings_made_for_the_app() {
    let oi = TestOi::with_app("demo");
    oi.call(
        "/volumes/site/create",
        json!({ "name": "shared", "kind": "managed" }),
    )
    .unwrap();
    oi.call(
        "/volumes/external/map",
        json!({ "app": "demo", "external_name": "store",
                "target": { "kind": "site", "name": "shared" } }),
    )
    .unwrap();
    oi.call("/services/site/create", json!({ "name": "upstream" }))
        .unwrap();
    oi.call(
        "/services/external/map",
        json!({ "app": "demo", "external_name": "api",
                "target": { "kind": "site", "name": "upstream" } }),
    )
    .unwrap();

    oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();

    let volumes = oi
        .call("/volumes/external/list", json!({ "app": "demo" }))
        .unwrap();
    assert!(
        volumes.as_array().unwrap().is_empty(),
        "a later app of this name must not inherit it: {volumes}"
    );
    let services = oi
        .call("/services/external/list", json!({ "app": "demo" }))
        .unwrap();
    assert!(services.as_array().unwrap().is_empty(), "{services}");
}

/// Admit `action` for the installed app `app`, as the scheduler would for an
/// operator invocation.
fn admit(oi: &TestOi, app: &str, action: &str) {
    use seedling_protocol::events::OperationTarget;
    use seedling_protocol::names::{ActionName, AppName};

    oi.state.scheduler.lock().admit(
        &AppName::new(app).expect("app name"),
        &OperationTarget::Action(ActionName::new(action).expect("action name")),
        crate::runtime::param_map::ParamMap::default(),
        1,
        "test",
        &parking_lot::Mutex::new(crate::runtime::apps::AppPhase::Installed),
        None,
    );
}

// spec: APPS#status-derivation, APPS#listing, APPS#description
// The list reported an operating app's action as "", a placeholder the
// status was built with because only the scheduler knows the action.
#[test]
fn an_operating_app_is_reported_with_the_action_it_runs() {
    let oi = TestOi::with_app("demo");
    oi.install("demo");
    admit(&oi, "demo", "backup");

    let list = oi.call("/apps/list", json!({})).unwrap();
    assert_eq!(list[0]["status"], "operating");
    assert_eq!(list[0]["action_name"], "backup");

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["status"], "operating");
    assert_eq!(desc["current_operation"]["action_name"], "backup");
}

// spec: APPS#status-derivation
#[test]
fn an_operation_outranks_the_app_not_being_installed() {
    let oi = TestOi::with_app("demo");
    admit(&oi, "demo", "backup");

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["status"], "operating", "{desc}");
}

// spec: APPS#description
// An uninstall is reconciler-driven and has no operation, and an operation
// running for another app is not this one's.
#[test]
fn no_operation_is_reported_for_an_app_the_scheduler_is_not_running() {
    let oi = TestOi::with_app("demo");
    oi.call(
        "/apps/create",
        json!({ "app": "other", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();
    oi.install("demo");
    oi.install("other");
    admit(&oi, "other", "backup");

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_ne!(desc["status"], "operating");
    assert!(desc.get("current_operation").is_none(), "{desc}");

    oi.state.scheduler.lock().complete_current(|_| None);
    oi.call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap();
    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["status"], "uninstalling");
    assert!(desc.get("current_operation").is_none(), "{desc}");
}

// spec: STS#server-status
// The summary counted apps by a status that stops short of the health
// rollup, so an installed app whose deployment is not running was counted
// as running.
#[test]
fn the_server_summary_counts_apps_by_their_reported_status() {
    let oi = TestOi::with_app("demo");
    oi.install("demo");

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let status = desc["status"].as_str().unwrap().to_owned();
    assert_eq!(status, "degraded", "nothing runs the deployment here");

    let summary = oi.call("/server/status", json!({})).unwrap();
    assert_eq!(summary["apps_by_status"][&status], 1, "{summary}");
}

// spec: APPS#status-derivation, CTL#resource-stop
// The rollup wanted a Ready instance of every resource, so stopping one, as
// asked, left the app degraded until it was unstopped.
#[test]
fn a_stopped_resource_does_not_degrade_the_app() {
    let oi = TestOi::with_app("demo");
    oi.install("demo");
    let status =
        |oi: &TestOi| oi.call("/apps/show", json!({ "app": "demo" })).unwrap()["status"].clone();
    assert_eq!(status(&oi), "degraded", "nothing runs the deployment here");

    oi.call(
        "/apps/resource/stop",
        json!({ "app": "demo", "kind": "deployment", "name": "web" }),
    )
    .unwrap();
    assert_eq!(status(&oi), "running");
}

// spec: APPS#status-derivation, FLT#withholding-faults
// Any active fault faulted the app, though only a withholding fault stops the
// runtime acting; the rest are conditions the app runs on through.
#[test]
fn only_a_withholding_fault_faults_the_app() {
    use seedling_protocol::names::AppName;

    let oi = TestOi::with_app("demo");
    oi.install("demo");
    oi.call(
        "/apps/resource/stop",
        json!({ "app": "demo", "kind": "deployment", "name": "web" }),
    )
    .unwrap();
    let status =
        |oi: &TestOi| oi.call("/apps/show", json!({ "app": "demo" })).unwrap()["status"].clone();
    assert_eq!(status(&oi), "running");

    let file = |kind: &'static str| {
        oi.state.db.call(move |db| {
            crate::runtime::faults::file_fault(
                db,
                &AppName::new_unchecked("demo"),
                None,
                None,
                None,
                kind,
                "filed by the test",
            )
            .unwrap()
        })
    };
    let clear = |id: String| {
        oi.state.db.call(move |db| {
            crate::runtime::faults::clear_fault(db, &id, &AppName::new_unchecked("demo")).unwrap()
        })
    };

    let other = file("image_pull_failed");
    assert_eq!(status(&oi), "degraded", "an ordinary fault degrades");
    for kind in crate::runtime::faults::WITHHOLDING_KINDS {
        let held = file(kind);
        assert_eq!(status(&oi), "faulted", "{kind}");
        clear(held);
        assert_eq!(status(&oi), "degraded", "{kind} cleared, the other remains");
    }
    clear(other);
    assert_eq!(status(&oi), "running");
}

// spec: APPS#status-derivation
// A deployment scaled to zero wants nothing Ready, and an external service is
// never observed, so neither can hold the app back from running.
#[test]
fn resources_meant_to_have_nothing_ready_do_not_degrade_the_app() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.deployment("web")
                    .image("docker.io/library/nginx:1.29")
                    .scale(0..=4);
                app.external_service("api", 5432);
            "#,
        }),
    )
    .unwrap();
    oi.install("demo");

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(desc["status"], "running", "{desc}");
}

// spec: APPS#status-derivation
// A Job runs once and is not restarted, so after a successful run it rests
// terminated or removed. The rollup wanted it Ready, and an app with one read
// as degraded whenever its job was not running.
#[test]
fn a_static_job_is_judged_by_how_its_run_ended() {
    use crate::{
        defs::resource::ResourceKind,
        runtime::{history::insert_observation, identity::ResourceInstance},
    };

    let run = |exit_code: i32| {
        let oi = TestOi::new();
        oi.call(
            "/apps/create",
            json!({
                "app": "demo",
                "script": r#"
                    app.job("migrate")
                        .image("docker.io/library/busybox:1.37")
                        .command("true");
                "#,
            }),
        )
        .unwrap();
        oi.install("demo");
        let status = |oi: &TestOi| {
            oi.call("/apps/show", json!({ "app": "demo" })).unwrap()["status"].clone()
        };
        assert_eq!(status(&oi), "degraded", "the job has not run");

        let job = ResourceInstance::new_singleton(
            seedling_protocol::names::AppName::new_unchecked("demo"),
            ResourceKind::Job,
            "migrate",
        );
        oi.state.db.call(move |db| {
            for (kind, payload) in [
                ("container_created", json!({})),
                ("container_running", json!({ "pid": 1 })),
                ("container_exited", json!({ "exit_code": exit_code })),
                ("container_removed", json!({})),
            ] {
                insert_observation(db, &job, kind, &payload).unwrap();
            }
        });
        status(&oi)
    };

    assert_eq!(run(0), "running");
    assert_eq!(run(1), "degraded");
}

// spec: APPS#description
#[test]
fn describing_an_app_whose_state_cannot_be_read_is_internal() {
    let oi = TestOi::with_app("demo");
    oi.install("demo");
    oi.state
        .db
        .call(|db| db.conn.execute_batch("DROP TABLE faults;").unwrap());

    let (code, _) = oi.call("/apps/show", json!({ "app": "demo" })).unwrap_err();
    assert_eq!(code, "internal");
}

// spec: APPS#actions
#[test]
fn an_unreadable_schedule_record_makes_the_description_internal() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.deployment("web").image("docker.io/library/nginx:1.29");
                app.on_action("tick", |rt, p| {}).on_schedule("* * * * *");
            "#,
        }),
    )
    .unwrap();
    oi.state.db.call(|db| {
        db.conn
            .execute("UPDATE action_schedules SET last_fired_at = 'garbage'", [])
            .unwrap()
    });

    let (code, _) = oi.call("/apps/show", json!({ "app": "demo" })).unwrap_err();
    assert_eq!(code, "internal");
}

// spec: APPS#redacted-values
#[test]
fn an_env_value_containing_a_secret_parameter_is_null_and_a_plan_carries_no_values() {
    let oi = TestOi::new();
    let script = |tag: &str| {
        format!(
            r#"
            let key = app.param("api-key").kind("password").required(false);
            let web = app.deployment("web").image("docker.io/library/nginx:{tag}");
            if key.is_set() {{
                web.env("TOKEN", "Bearer " + key.value());
            }}
            web.env("PLAIN", "visible");
        "#
        )
    };
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": script("1.29") }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "api-key": "hunter2-Gravel-Otter-91" } }),
    )
    .unwrap();

    let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let env = &shown["resources"][0]["def"]["container"]["env"];
    assert_eq!(env["TOKEN"], json!(null), "{env}");
    assert_eq!(env["PLAIN"], json!("visible"));

    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_script": script("1.30") }),
        )
        .unwrap();
    assert!(
        !plan.to_string().contains("hunter2"),
        "a plan names fields, never values: {plan}"
    );
}

// spec: APPS#redacted-values
// spec: SEC#redaction
#[test]
fn an_env_value_containing_a_derived_value_is_null() {
    let oi = TestOi::new();
    let script = r#"
        let pw = std::random_string("db-password", 24, "abcdefghijklmnopqrstuvwxyz0123456789");
        let raw = std::random_bytes("raw", 8);
        let web = app.deployment("web").image("docker.io/library/nginx:1.29");
        web.env("URL", "postgres://app:" + pw + "@db/app");
        web.env("RAW", "key=" + raw.to_string());
        web.env("AUTH", "Basic " + std::encode_base64("admin:" + pw));
        web.env("RAW_HEX", std::encode_hex(raw));
        web.env("DIGEST", std::encode_hex(std::digest_sha256("plain")));
        web.env("PLAIN", "visible");
        let odd = std::random_string("odd", 24, "' ");
        web.env("SHELL", "sh -c " + std::quote_shell(["--pw", odd]));
        web.env("PCT", std::encode_percent(odd));
        web.env("RAW_PCT", std::encode_percent(raw));
        web.env("QUOTED", std::quote_shell("plain"));
    "#;
    oi.call("/apps/create", json!({ "app": "demo", "script": script }))
        .unwrap();

    let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let env = &shown["resources"][0]["def"]["container"]["env"];
    assert_eq!(env["URL"], json!(null), "{env}");
    assert_eq!(
        env["RAW"],
        json!(null),
        "a Blob's string form is withheld too: {env}"
    );
    assert_eq!(
        env["AUTH"],
        json!(null),
        "a helper result computed from a derived value: {env}"
    );
    assert_eq!(env["RAW_HEX"], json!(null), "a Blob's hex: {env}");
    assert_ne!(
        env["DIGEST"],
        json!(null),
        "computed from nothing withheld: {env}"
    );
    assert_eq!(env["PLAIN"], json!("visible"));
    assert_eq!(
        env["SHELL"],
        json!(null),
        "a quoted array holding a derived value: {env}"
    );
    assert_eq!(env["PCT"], json!(null), "a percent-encoded string: {env}");
    assert_eq!(env["RAW_PCT"], json!(null), "a percent-encoded Blob: {env}");
    assert_eq!(env["QUOTED"], json!("plain"));
}

// spec: APPS#redacted-values
#[test]
fn every_string_in_a_description_holding_a_sensitive_value_is_null_on_its_own() {
    let oi = TestOi::new();
    let script = r#"
        let key = app.param("api-key").kind("password").required(false);
        let pw = std::random_string("db-password", 24, "abcdefghijklmnopqrstuvwxyz0123456789");
        let secret = if key.is_set() { key.value() } else { "unset" };
        let data = app.volume("data")
            .write("/conf/key", "key=" + secret)
            .write("/keys/" + pw + ".pem", "public")
            .write("/conf/pw", pw)
            .write("/conf/plain", "visible");
        app.deployment("web")
            .image("docker.io/library/nginx:1.29")
            .command(["nginx", "--key=" + secret])
            .arg(["--pw", pw, "--plain"])
            .healthcheck(#{ kind: "command", cmd: ["check", "--key=" + secret] })
            .mount("/data", data);
    "#;
    oi.call("/apps/create", json!({ "app": "demo", "script": script }))
        .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "api-key": "hunter2-Gravel-Otter-91" } }),
    )
    .unwrap();

    let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let def_of = |name: &str| {
        shown["resources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap()["def"]
            .clone()
    };
    let writes = &def_of("data")["writes"];
    assert_eq!(writes["/conf/key"], json!(null), "{writes}");
    assert_eq!(writes["/conf/pw"], json!(null), "{writes}");
    assert_eq!(writes["/conf/plain"], json!("visible"));
    assert_eq!(writes["/keys/<redacted>.pem"], json!("public"), "{writes}");

    let container = &def_of("web")["container"];
    assert_eq!(container["command"], json!(["nginx", null]), "{container}");
    assert_eq!(
        container["args"],
        json!(["--pw", null, "--plain"]),
        "{container}"
    );
    assert_eq!(
        container["healthcheck"]["cmd"],
        json!(["check", null]),
        "{container}"
    );
    assert!(
        !shown.to_string().contains("hunter2-Gravel-Otter-91"),
        "{shown}"
    );
}

// spec: APPS#redacted-values
#[test]
fn a_binary_write_whose_bytes_hold_a_sensitive_value_is_null() {
    let oi = TestOi::new();
    let script = r#"
        let key = app.param("crypto-key").secret(true).required(false);
        let raw = if key.is_set() { std::decode_hex(key.value()) } else { std::decode_hex("00") };
        app.volume("keys")
            .write("/crypto.key", raw)
            .write("/random.bin", std::random_bytes("filler", 32))
            .write("/plain.bin", std::decode_hex("00ff00ff"));
    "#;
    oi.call("/apps/create", json!({ "app": "demo", "script": script }))
        .unwrap();
    let hex = "ff00fe01fd02fc03fb04fa05f906f807f708f609f50af40bf30cf20df10ef00f";
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "crypto-key": hex } }),
    )
    .unwrap();

    let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let writes = &shown["resources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "keys")
        .unwrap()["def"]["writes"];
    assert_eq!(writes["/crypto.key"], json!(null), "{writes}");
    assert_eq!(writes["/random.bin"], json!(null), "{writes}");
    assert!(
        writes["/plain.bin"]
            .as_str()
            .is_some_and(|s| s.starts_with("<4 bytes")),
        "{writes}"
    );
}

// spec: APPS#redacted-values
#[test]
fn descriptions_and_defaults_outside_def_holding_a_sensitive_value_are_null() {
    let oi = TestOi::new();
    let script = r#"
        let pw = std::random_string("db-password", 24, "abcdefghijklmnopqrstuvwxyz0123456789");
        app.description("seeded with " + pw);
        app.param("seed").required(false).default_value(pw).description("defaults to " + pw);
        app.param("plain").required(false).default_value("visible").description("shown");
        app.on_action("rotate", |rt, p| {}, #{
            description: "rotates " + pw,
            params: #{ "target": #{ kind: "text", default_value: pw, description: "kept" } },
        });
        app.deployment("web").image("docker.io/library/nginx:1.29");
    "#;
    oi.call("/apps/create", json!({ "app": "demo", "script": script }))
        .unwrap();

    let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(shown["description"], json!(null), "{shown}");
    let param = |name: &str| {
        shown["params"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(param("seed")["default_value"], json!(null));
    assert_eq!(param("seed")["description"], json!(null));
    assert_eq!(param("plain")["default_value"], json!("visible"));
    assert_eq!(param("plain")["description"], json!("shown"));
    let action = &shown["actions"][0];
    assert_eq!(action["description"], json!(null), "{action}");
    assert_eq!(
        action["params"]["target"]["default_value"],
        json!(null),
        "{action}"
    );
    assert_eq!(
        action["params"]["target"]["description"],
        json!("kept"),
        "{action}"
    );

    let listed = oi.call("/apps/list", json!({})).unwrap();
    assert_eq!(listed[0]["description"], json!(null), "{listed}");
}

// spec: APPS#parameters
// spec: SEC#sensitive-value
#[test]
fn a_secret_default_is_withheld_and_withholds_what_holds_it() {
    let oi = TestOi::new();
    let script = r#"
        let key = app.param("api-key").kind("password").required(false).default_value("Moa-Kettle-12");
        app.on_shell("tools", |rt, shell, p| {}, #{
            params: #{ "token": #{ kind: "text", secret: true, default_value: "Weta-Lantern-40" } },
        });
        app.deployment("web")
            .image("docker.io/library/nginx:1.29")
            .env("KEY", "k=" + key.value())
            .env("TOKEN", "t=Weta-Lantern-40")
            .env("PLAIN", "visible");
    "#;
    oi.call("/apps/create", json!({ "app": "demo", "script": script }))
        .unwrap();

    let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let key = shown["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "api-key")
        .unwrap();
    assert_eq!(key["default_value"], json!(null), "{key}");
    let shell = shown["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "tools")
        .unwrap();
    assert_eq!(
        shell["params"]["token"]["default_value"],
        json!(null),
        "{shell}"
    );
    let env = &shown["resources"][0]["def"]["container"]["env"];
    assert_eq!(env["KEY"], json!(null), "{env}");
    assert_eq!(env["TOKEN"], json!(null), "{env}");
    assert_eq!(env["PLAIN"], json!("visible"));
    for value in ["Moa-Kettle-12", "Weta-Lantern-40"] {
        assert!(
            !shown.to_string().contains(value),
            "{value} leaked: {shown}"
        );
    }
}

// spec: APPS#parameters
// spec: APPS#generation-history
// spec: SEC#matching
#[test]
fn a_plain_parameter_holding_a_secret_value_is_withheld_once_the_secret_is_set() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.param("db-password").kind("password").required(false);
                app.param("db-url").required(false);
                app.deployment("web").image("docker.io/library/nginx:1.29");
            "#,
        }),
    )
    .unwrap();
    let url = "postgres://app:Quokka-Ledger-77@db/app";
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "db-url": url } }),
    )
    .unwrap();
    let url_value = |oi: &TestOi| {
        let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
        shown["params"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "db-url")
            .unwrap()["value"]
            .clone()
    };
    assert_eq!(url_value(&oi), json!(url));

    let mut rx = oi.state.event_tx.subscribe();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "db-password": "Quokka-Ledger-77", "db-url": url.to_owned() + "?sslmode=require" } }),
    )
    .unwrap();

    assert_eq!(url_value(&oi), json!(null));

    let generations = oi
        .call("/apps/generations", json!({ "app": "demo" }))
        .unwrap();
    for entry in generations.as_array().unwrap() {
        for change in entry["params"].as_array().into_iter().flatten() {
            if change["name"] == "db-url" {
                assert_eq!(change["redacted"], true, "{entry}");
            }
        }
    }
    assert!(
        !generations.to_string().contains("Quokka-Ledger-77"),
        "an entry recorded before the secret was set is withheld now: {generations}"
    );

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(serde_json::to_value(&event).unwrap());
    }
    let changed = events
        .iter()
        .find(|e| e["type"] == "ParamsChanged")
        .expect("a ParamsChanged event");
    let url_change = changed["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "db-url")
        .unwrap();
    assert_eq!(url_change["redacted"], true, "{changed}");
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Quokka-Ledger-77")
    );
}

// spec: SEC#matching
#[test]
fn a_one_character_secret_withholds_every_string_holding_it() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.param("pin").kind("weak-password").required(false);
                app.deployment("web")
                    .image("docker.io/library/nginx:1.29")
                    .env("WITH", "seven")
                    .env("WITHOUT", "abc");
            "#,
        }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "pin": "e" } }),
    )
    .unwrap();

    let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let web = &shown["resources"][0];
    assert_eq!(web["name"], "web");
    let env = &web["def"]["container"]["env"];
    assert_eq!(env["WITH"], json!(null), "{env}");
    assert_eq!(env["WITHOUT"], json!("abc"), "{env}");
}

// spec: SEC#matching
#[test]
fn a_fault_quoting_a_value_that_became_sensitive_is_masked_when_served() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.param("db-password").kind("password").required(false);
                app.deployment("web").image("docker.io/library/nginx:1.29");
            "#,
        }),
    )
    .unwrap();
    oi.state.db.call(|db| {
        crate::runtime::faults::file_fault(
            db,
            &seedling_protocol::names::AppName::new("demo").unwrap(),
            None,
            None,
            None,
            "operation_failed",
            "migrate failed: cannot reach postgres://app:Kiwi-Anchor-63@db",
        )
        .unwrap();
    });
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "db-password": "Kiwi-Anchor-63" } }),
    )
    .unwrap();

    let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let listed = oi.call("/faults/list", json!({ "app": "demo" })).unwrap();
    for (from, served) in [("describe", &shown["faults"]), ("listing", &listed)] {
        let fault = served
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["kind"] == "operation_failed")
            .unwrap_or_else(|| panic!("{from}: {served}"));
        assert_eq!(
            fault["description"], "migrate failed: cannot reach postgres://app:<redacted>@db",
            "{from}"
        );
    }
}

// spec: SEC#matching
#[test]
fn a_secrets_earlier_value_stays_withheld_after_it_changes() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.param("db-password").kind("password").required(false);
                app.param("db-url").required(false);
                app.deployment("web").image("docker.io/library/nginx:1.29");
            "#,
        }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": {
            "db-password": "Pukeko-Ember-24",
            "db-url": "postgres://app:Pukeko-Ember-24@db/app",
        } }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "db-password": "Takahe-Cinder-88" } }),
    )
    .unwrap();

    let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let url = shown["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "db-url")
        .unwrap();
    assert_eq!(url["value"], json!(null), "{url}");
    let generations = oi
        .call("/apps/generations", json!({ "app": "demo" }))
        .unwrap();
    assert!(
        !generations.to_string().contains("Pukeko-Ember-24"),
        "{generations}"
    );
}

// spec: SEC#withheld-values
#[test]
fn a_validator_rejection_masks_a_secret_value_it_quotes() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.param("token").kind("password").required(false).validate(|v, all| {
                    if v.len() < 30 { throw `token ${v} is too short`; }
                });
                app.deployment("web").image("docker.io/library/nginx:1.29");
            "#,
        }),
    )
    .unwrap();

    let (code, message) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "token": "Kea-Basin-31" } }),
        )
        .unwrap_err();
    assert_eq!(code, "validation_failed", "{message}");
    assert!(
        message.contains("token <redacted> is too short"),
        "{message}"
    );
    assert!(!message.contains("Kea-Basin-31"), "{message}");
}

// spec: APPS#resources
#[test]
fn an_instance_reports_the_state_of_its_health_check() {
    use crate::{
        defs::resource::ResourceKind,
        runtime::{history::insert_observation, identity::ResourceInstance},
    };
    use seedling_protocol::names::AppName;

    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.deployment("checked")
                    .image("docker.io/library/nginx:1.30")
                    .healthcheck(#{ kind: "command", cmd: ["true"] });
                app.deployment("unchecked").image("docker.io/library/nginx:1.30");
            "#,
        }),
    )
    .unwrap();
    oi.install("demo");

    let health_of = |name: &str| {
        let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
        desc["resources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap()["instances"][0]["health"]
            .clone()
    };
    let instances: std::collections::HashMap<&str, ResourceInstance> = ["checked", "unchecked"]
        .into_iter()
        .map(|name| {
            let instance = ResourceInstance::new_singleton(
                AppName::new_unchecked("demo"),
                ResourceKind::Deployment,
                name,
            );
            (name, instance)
        })
        .collect();
    let observe = |name: &str, kinds: &[&str]| {
        let kinds: Vec<String> = kinds.iter().map(|k| (*k).to_owned()).collect();
        let instance = instances[name].clone();
        oi.state.db.call(move |db| {
            for kind in kinds {
                insert_observation(db, &instance, &kind, &json!({})).unwrap();
            }
        });
    };
    let start = ["container_created", "container_running"];

    observe("checked", &["container_created"]);
    observe("unchecked", &start);
    assert_eq!(health_of("checked"), json!(null), "no running container");

    observe("checked", &["container_running"]);
    assert_eq!(
        health_of("checked"),
        json!(null),
        "no check has been observed"
    );

    observe("checked", &["health_check_starting"]);
    assert_eq!(health_of("checked"), "starting");
    observe("checked", &["health_check_pass"]);
    assert_eq!(health_of("checked"), "passing");
    observe("checked", &["health_check_fail"]);
    assert_eq!(health_of("checked"), "failing");
    observe("checked", &["health_check_pass"]);
    assert_eq!(health_of("checked"), "passing");

    observe("unchecked", &["health_check_pass"]);
    assert_eq!(
        health_of("unchecked"),
        json!(null),
        "a Deployment with no health check has no health"
    );

    observe("checked", &["container_exited", "container_removed"]);
    assert_eq!(health_of("checked"), json!(null), "no running container");
    observe("checked", &["container_created", "container_running"]);
    assert_eq!(
        health_of("checked"),
        json!(null),
        "an earlier container's check is not this one's"
    );
}

// spec: APPS#dynamic-resources
#[test]
fn a_dynamic_resource_reports_the_operation_or_the_session_that_created_it() {
    use crate::{
        defs::resource::ResourceKind,
        runtime::{
            desired::{DynamicCreator, insert_dynamic_resource},
            identity::ResourceInstance,
        },
    };

    let oi = TestOi::with_app("demo");
    oi.install("demo");
    let app = || "demo".parse().unwrap();
    let by_operation = ResourceInstance::new_anonymous(app(), ResourceKind::Job);
    let by_session = ResourceInstance::new_anonymous(app(), ResourceKind::Job);
    let (op, session) = (by_operation.clone(), by_session.clone());
    oi.state.db.call(move |db| {
        insert_dynamic_resource(db, &op, "op-1", DynamicCreator::Operation, None).unwrap();
        insert_dynamic_resource(db, &session, "sess-1", DynamicCreator::ShellSession, None)
            .unwrap();
    });

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let dynamic = desc["dynamic_resources"].as_array().unwrap();
    let of = |instance: &ResourceInstance| {
        dynamic
            .iter()
            .find(|r| r["instances"][0]["id"] == instance.id.to_hex())
            .unwrap_or_else(|| panic!("{} is reported", instance.display_name))
    };
    let operation = of(&by_operation);
    assert_eq!(operation["operation_id"], "op-1");
    assert_eq!(operation["session_id"], json!(null));
    let session = of(&by_session);
    assert_eq!(session["operation_id"], json!(null));
    assert_eq!(session["session_id"], "sess-1");
}

// spec: APPS#removal
#[test]
fn an_app_cannot_be_removed_while_a_session_on_it_has_a_slot() {
    let oi = TestOi::with_app("demo");
    let session = seedling_protocol::names::SessionId::generate();
    let sessions = std::sync::Arc::clone(&oi.state.registry.read().get("demo").unwrap().sessions);
    sessions.open(session);

    let (code, message) = oi
        .call("/apps/remove", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "operation_in_progress");
    assert!(!message.contains("  "), "{message:?}");
    assert!(oi.state.registry.read().is_registered("demo"));

    sessions.close(&session);
    oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();
    assert!(!oi.state.registry.read().is_registered("demo"));
}

// spec: APPS#removal
#[test]
fn an_app_cannot_be_removed_while_a_check_of_its_gates_has_a_slot() {
    let oi = TestOi::with_app("demo");
    let check = crate::runtime::apps::CheckId::generate();
    let checks = std::sync::Arc::clone(&oi.state.registry.read().get("demo").unwrap().checks);
    checks.open(check);

    let (code, _) = oi
        .call("/apps/remove", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "operation_in_progress");

    checks.close(&check);
    oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();
}

// spec: ACI#install
#[test]
fn install_takes_only_the_app_and_moves_it_straight_to_installed() {
    use crate::runtime::apps::AppPhase;
    use seedling_protocol::events::OiEvent;

    let oi = TestOi::with_app("demo");
    let mut events = oi.state.event_tx.subscribe();

    let result = oi.call("/apps/install", json!({ "app": "demo" })).unwrap();

    assert_eq!(result, json!({}));
    assert_eq!(
        *oi.state.registry.read().get("demo").unwrap().phase.lock(),
        AppPhase::Installed
    );
    let phase_event = loop {
        if let OiEvent::AppPhaseChanged { app, phase, .. } =
            events.try_recv().expect("an AppPhaseChanged event")
        {
            break (app.to_string(), phase);
        }
    };
    assert_eq!(phase_event, ("demo".to_owned(), "installed".to_owned()));
    assert!(
        oi.state.scheduler.lock().active().is_none(),
        "no operation runs for an install"
    );
    let persisted: bool = oi.state.db.call(|db| {
        db.conn
            .query_row(
                "SELECT installed FROM registered_apps WHERE name = 'demo'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    });
    assert!(persisted);
}

// spec: ACI#install
#[test]
fn install_refusals() {
    let oi = TestOi::with_app("demo");

    let (code, _) = oi
        .call("/apps/install", json!({ "app": "ghost" }))
        .unwrap_err();
    assert_eq!(code, "not_found");

    oi.install("demo");
    let (code, _) = oi
        .call("/apps/install", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "already_installed", "while Installed");

    oi.call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap();
    let (code, _) = oi
        .call("/apps/install", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "already_installed", "while Uninstalling");
}

// spec: ACI#install
#[test]
fn install_refusals_are_given_in_the_order_the_spec_lists_them() {
    use crate::runtime::scheduler::AppHold;
    use jiff::Timestamp;
    use seedling_protocol::names::AppName;

    let oi = TestOi::with_app("demo");
    let name = AppName::new("demo").unwrap();
    let break_app = || {
        oi.state
            .registry
            .write()
            .get_mut("demo")
            .unwrap()
            .script_error = Some((
            crate::runtime::apps::ScriptError::failed("it broke".to_owned()),
            Timestamp::now(),
        ));
    };

    let hold = AppHold::take(&oi.state.scheduler, &name).expect("nothing holds the app");
    break_app();
    let (code, _) = oi
        .call("/apps/install", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "script_error", "before a change being applied");
    drop(hold);

    oi.state
        .registry
        .write()
        .get_mut("demo")
        .unwrap()
        .script_error = None;
    oi.install("demo");
    let hold = AppHold::take(&oi.state.scheduler, &name).expect("nothing holds the app");
    break_app();
    let (code, _) = oi
        .call("/apps/install", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "already_installed", "before a script error");
    drop(hold);
}

// spec: ACI#install
#[test]
fn an_install_that_cannot_be_recorded_in_full_leaves_the_app_not_installed() {
    use crate::runtime::apps::AppPhase;

    let oi = TestOi::with_app("demo");
    oi.state.db.call(|db| {
        db.conn
            .execute_batch(
                "CREATE TRIGGER refuse_set_up BEFORE UPDATE OF set_up ON registered_apps
                 BEGIN SELECT RAISE(ABORT, 'refused'); END;",
            )
            .unwrap()
    });

    let (code, _) = oi
        .call("/apps/install", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "internal");
    assert_eq!(
        *oi.state.registry.read().get("demo").unwrap().phase.lock(),
        AppPhase::NotInstalled
    );
    let (installed, seq): (i64, Option<i64>) = oi.state.db.call(|db| {
        db.conn
            .query_row(
                "SELECT installed, install_seq FROM registered_apps WHERE name = 'demo'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    });
    assert_eq!((installed, seq), (0, None));

    oi.state.db.call(|db| {
        db.conn
            .execute_batch("DROP TRIGGER refuse_set_up;")
            .unwrap()
    });
    oi.call("/apps/install", json!({ "app": "demo" })).unwrap();
}

// spec: ACI#install
#[test]
fn install_is_refused_while_a_change_to_the_app_is_being_applied() {
    use crate::runtime::{apps::AppPhase, scheduler::AppHold};
    use seedling_protocol::names::AppName;

    let oi = TestOi::with_app("demo");
    let name = AppName::new("demo").unwrap();
    let hold = AppHold::take(&oi.state.scheduler, &name).expect("nothing holds the app");

    let (code, _) = oi
        .call("/apps/install", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "operation_in_progress");
    assert_eq!(
        *oi.state.registry.read().get("demo").unwrap().phase.lock(),
        AppPhase::NotInstalled
    );

    drop(hold);
    oi.call("/apps/install", json!({ "app": "demo" })).unwrap();
}

// spec: ING#claims-across-apps
#[test]
fn installs_are_ordered_by_when_they_completed() {
    let oi = TestOi::with_app("first");
    oi.call(
        "/apps/create",
        json!({ "app": "second", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();

    oi.install("second");
    oi.install("first");

    let seq = |app: &str| oi.state.registry.read().get(app).unwrap().install_seq;
    assert!(seq("second").unwrap() < seq("first").unwrap());
}

const GATED_SCRIPT: &str = r#"
    let migrate = app.gate("migrate").key(1);
    app.deployment("web").image("docker.io/library/nginx:1.29").after(migrate);
"#;

fn status_of(oi: &TestOi, app: &str) -> String {
    let list = oi.call("/apps/list", json!({})).unwrap();
    list.as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == app)
        .unwrap()["status"]
        .as_str()
        .unwrap()
        .to_owned()
}

// spec: APPS#status-derivation
#[test]
fn an_installed_app_is_installing_until_every_gate_has_been_satisfied_at_once() {
    use seedling_protocol::names::AppName;

    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": GATED_SCRIPT }),
    )
    .unwrap();
    oi.install("demo");
    assert_eq!(status_of(&oi, "demo"), "installing");

    let name = AppName::new("demo").unwrap();
    oi.state
        .db
        .call(move |db| crate::runtime::gates::store::mark_set_up(db, &name).unwrap());
    assert_ne!(status_of(&oi, "demo"), "installing");
}

// spec: APPS#status-derivation
// spec: GRUN#app-setup
#[test]
fn an_app_that_declares_no_gates_is_not_installing_once_installed() {
    let oi = TestOi::with_app("demo");
    oi.install("demo");
    assert_ne!(status_of(&oi, "demo"), "installing");
}

// spec: APPS#status-derivation
#[test]
fn a_withholding_gate_fault_outranks_installing() {
    use seedling_protocol::names::AppName;

    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": GATED_SCRIPT }),
    )
    .unwrap();
    oi.install("demo");
    let name = AppName::new("demo").unwrap();
    oi.state.db.call(move |db| {
        crate::runtime::faults::file_fault(
            db,
            &name,
            None,
            None,
            None,
            "gate_failed",
            "gate migrate is not satisfied",
        )
        .unwrap();
    });
    assert_eq!(status_of(&oi, "demo"), "faulted");
}

/// The app's listed description, which the scripts below set to the first
/// part of a derived value: the value itself is withheld.
fn listed_description(oi: &TestOi, app: &str) -> String {
    let list = oi.call("/apps/list", json!({})).unwrap();
    list.as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == app)
        .and_then(|a| a["description"].as_str())
        .expect("described")
        .to_owned()
}

// spec: SEC#app-seeds
#[test]
fn each_registration_has_a_seed_of_its_own() {
    let oi = TestOi::new();
    let script = r#"app.description(std::uuid_v4("id").sub_string(0, 8));"#;
    oi.call("/apps/create", json!({ "app": "demo", "script": script }))
        .unwrap();
    oi.call("/apps/create", json!({ "app": "other", "script": script }))
        .unwrap();
    let first = listed_description(&oi, "demo");
    assert_ne!(
        first,
        listed_description(&oi, "other"),
        "two apps derive apart"
    );

    oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();
    let rows: i64 = oi
        .state
        .db
        .call(|db| {
            db.conn.query_row(
                "SELECT count(*) FROM app_seeds WHERE app_name = 'demo'",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(rows, 0, "deregistration discards the seed");

    oi.call("/apps/create", json!({ "app": "demo", "script": script }))
        .unwrap();
    assert_ne!(
        first,
        listed_description(&oi, "demo"),
        "registering again draws a new seed"
    );
}

fn stored_seed(oi: &TestOi, app: &str) -> Vec<u8> {
    let app = app.to_owned();
    oi.state
        .db
        .call(move |db| {
            db.conn.query_row(
                "SELECT ciphertext FROM app_seeds WHERE app_name = ?1",
                [app],
                |r| r.get(0),
            )
        })
        .unwrap()
}

// spec: CTL#seed-rotation
// spec: SEC#app-seed-rotation
#[test]
fn rotating_the_seed_changes_derived_values_at_the_same_generation() {
    use seedling_protocol::events::OiEvent;

    let oi = TestOi::new();
    let script = r#"app.description(std::uuid_v4("id").sub_string(0, 8));"#;
    oi.call("/apps/create", json!({ "app": "demo", "script": script }))
        .unwrap();
    let before = listed_description(&oi, "demo");
    let mut events = oi.state.event_tx.subscribe();

    let result = oi
        .call("/apps/seed/rotate", json!({ "app": "demo" }))
        .unwrap();
    assert_eq!(result, json!({}));
    assert_ne!(before, listed_description(&oi, "demo"));

    let generations = oi
        .call("/apps/generations", json!({ "app": "demo" }))
        .unwrap();
    assert_eq!(
        generations.as_array().unwrap().len(),
        1,
        "no generation is added"
    );
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|ev| matches!(ev, OiEvent::AppSeedRotated { .. })),
        "the rotation was announced"
    );
}

// spec: APPS#removal
#[test]
fn removal_is_refused_while_a_change_holds_the_app() {
    let oi = TestOi::with_app("demo");
    let demo = seedling_protocol::names::AppName::new("demo").unwrap();
    {
        let _hold = crate::runtime::scheduler::AppHold::take(&oi.state.scheduler, &demo).unwrap();
        let (code, _) = oi
            .call("/apps/remove", json!({ "app": "demo" }))
            .unwrap_err();
        assert_eq!(code, "operation_in_progress");
    }
    oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();
    assert!(
        crate::runtime::scheduler::AppHold::take(&oi.state.scheduler, &demo).is_ok(),
        "the removal let go of its hold"
    );
}

// spec: CTL#seed-rotation
#[test]
fn rotating_the_seed_of_an_unregistered_app_is_not_found() {
    let oi = TestOi::new();
    let (code, _) = oi
        .call("/apps/seed/rotate", json!({ "app": "ghost" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: CTL#seed-rotation
#[test]
fn rotation_is_refused_while_an_operation_or_change_holds_the_app() {
    use seedling_protocol::events::OperationTarget;
    use seedling_protocol::names::{ActionName, AppName};

    let oi = TestOi::with_app("demo");
    oi.install("demo");
    let demo = AppName::new("demo").unwrap();
    let other = AppName::new("other").unwrap();
    let backup = OperationTarget::Action(ActionName::new("backup").unwrap());
    let installed = || parking_lot::Mutex::new(crate::runtime::apps::AppPhase::Installed);
    let seed = stored_seed(&oi, "demo");
    let refused = |what: &str| {
        let (code, message) = oi
            .call("/apps/seed/rotate", json!({ "app": "demo" }))
            .unwrap_err();
        assert_eq!(code, "operation_in_progress", "{what}: {message}");
        assert_eq!(
            stored_seed(&oi, "demo"),
            seed,
            "{what}: the seed is untouched"
        );
    };

    {
        let _hold = crate::runtime::scheduler::AppHold::take(&oi.state.scheduler, &demo).unwrap();
        refused("a change");
    }

    let admit = |app: &AppName| {
        oi.state.scheduler.lock().admit(
            app,
            &backup,
            crate::runtime::param_map::ParamMap::default(),
            1,
            "test",
            &installed(),
            None,
        )
    };
    admit(&demo);
    refused("a running operation");
    oi.state.scheduler.lock().complete_current(|_| None);

    admit(&other);
    assert_eq!(
        admit(&demo),
        crate::runtime::scheduler::ScheduleResult::Queued
    );
    refused("a queued operation");
}

// spec: CTL#seed-rotation
// spec: SEC#app-seed-rotation
#[test]
fn a_definition_failing_against_the_new_seed_keeps_it_and_files_script_error() {
    let oi = TestOi::new();
    let script = r#"if std::random_bytes("coin", 1)[0] < 128 { throw "tails"; }"#;
    // Register until the first seed lands heads, so registration succeeds.
    let registered_clean = (0..64).any(|_| {
        oi.call("/apps/create", json!({ "app": "demo", "script": script }))
            .unwrap();
        let faults = oi.call("/faults/list", json!({ "app": "demo" })).unwrap();
        let clean = faults.as_array().unwrap().is_empty();
        if !clean {
            oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();
        }
        clean
    });
    assert!(registered_clean, "no registration landed heads");
    // Each rotation lands tails half the time; 64 heads in a row is not a
    // chance worth counting.
    for _ in 0..64 {
        let before = stored_seed(&oi, "demo");
        oi.call("/apps/seed/rotate", json!({ "app": "demo" }))
            .unwrap();
        assert_ne!(before, stored_seed(&oi, "demo"), "the new seed is kept");
        let faults = oi.call("/faults/list", json!({ "app": "demo" })).unwrap();
        if let Some(fault) = faults.as_array().unwrap().first() {
            assert_eq!(fault["kind"], "script_error");
            return;
        }
    }
    panic!("no rotation landed tails");
}

// spec: CTL#seed-rotation
#[test]
fn rotation_that_cannot_read_the_parameters_changes_nothing() {
    let oi = TestOi::with_app("demo");
    let seed = stored_seed(&oi, "demo");
    oi.state
        .db
        .call(|db| db.conn.execute_batch("DROP TABLE params;"))
        .unwrap();
    let (code, _) = oi
        .call("/apps/seed/rotate", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "internal");
    assert_eq!(stored_seed(&oi, "demo"), seed, "the seed is unchanged");
}

// spec: APPS#parameters
// spec: APPS#actions
// spec: APPS#resources
#[test]
fn a_description_reports_each_param_range_and_options() {
    let oi = TestOi::new();
    let script = r#"
        app.param("port").kind(#{ name: "integer", range: 1..=65535 }).required(false);
        app.param("above").kind(#{ name: "integer", range: 1.. }).required(false);
        app.param("upto").kind(#{ name: "integer", range: ..5 }).required(false);
        app.param("from").kind(#{ name: "integer", range: -3..= }).required(false);
        app.param("count").kind("integer").default_value(3);
        app.param("memory").kind(#{ name: "quantity", range: 1048576.. }).default_value(1073741824);
        app.param("tier").kind(#{ name: "choice", options: ["small", "large", "medium"] })
            .required(false);
        app.param("flag").kind("boolean").default_value(true);
        app.param("ttl").kind(#{ name: "duration", min: "90s", precision: "s" }).required(false);
        app.param("wait").kind(#{ name: "duration", max: "1d" }).required(false);
        app.param("any").kind("duration").default_value(std::parse_duration("2w"));
        app.on_action("scale", |rt, p| {}, #{ params: #{
            open: #{ kind: #{ name: "integer", range: 1..=10 } },
            size: #{ kind: #{ name: "choice", options: ["b", "a"] } },
        } });
        app.deployment("web").memory("512Mi");
    "#;
    oi.call("/apps/create", json!({ "app": "demo", "script": script }))
        .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let param = |name: &str| {
        desc["params"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("{name} described"))
            .clone()
    };
    assert_eq!(param("port")["range"], json!({ "min": 1, "max": 65535 }));
    assert_eq!(param("above")["range"], json!({ "min": 1, "max": null }));
    assert_eq!(param("upto")["range"], json!({ "min": 0, "max": 4 }));
    assert_eq!(param("from")["range"], json!({ "min": -3, "max": null }));
    assert_eq!(param("count")["range"], json!(null));
    assert_eq!(param("count")["kind"], "integer");
    assert_eq!(param("count")["default_value"], "3");
    assert_eq!(param("memory")["kind"], "quantity");
    assert_eq!(
        param("memory")["range"],
        json!({ "min": 1048576, "max": null })
    );
    assert_eq!(param("memory")["default_value"], "1073741824");
    assert_eq!(param("flag")["default_value"], "true");
    assert_eq!(
        param("tier")["options"],
        json!(["small", "large", "medium"])
    );
    assert_eq!(param("tier")["range"], json!(null));
    assert_eq!(param("port")["options"], json!(null));
    assert_eq!(
        param("ttl")["range"],
        json!({ "min": "1m 30s", "max": null })
    );
    assert_eq!(param("ttl")["precision"], "s");
    assert_eq!(param("wait")["range"], json!({ "min": null, "max": "1d" }));
    assert_eq!(param("wait")["precision"], json!(null));
    assert_eq!(param("any")["range"], json!(null));
    assert_eq!(param("any")["default_value"], "14d");
    assert_eq!(param("port")["precision"], json!(null));

    let scale = desc["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "scale")
        .unwrap()
        .clone();
    assert_eq!(
        scale["params"]["open"]["range"],
        json!({ "min": 1, "max": 10 })
    );
    assert_eq!(scale["params"]["size"]["options"], json!(["b", "a"]));

    let web = desc["resources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "web")
        .unwrap()
        .clone();
    assert_eq!(web["def"]["container"]["memory"], json!(536870912));
}

// spec: APPS#parameters
// spec: APPS#actions
#[test]
fn a_description_reports_each_ip_param_family() {
    let oi = TestOi::new();
    let script = r#"
        app.param("pool").kind(#{ name: "ip-range", family: 4 }).required(false);
        app.param("proxy").kind("ip-address").required(false);
        app.param("port").kind("integer").required(false);
        app.on_action("allow", |rt, p| {}, #{ params: #{
            subnet: #{ kind: #{ name: "ip-subnet", family: 6 } },
        } });
        app.deployment("web");
    "#;
    oi.call("/apps/create", json!({ "app": "demo", "script": script }))
        .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let param = |name: &str| {
        desc["params"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("{name} described"))
            .clone()
    };
    assert_eq!(param("pool")["family"], json!(4));
    assert_eq!(param("pool")["kind"], "ip-range");
    assert_eq!(param("proxy")["family"], json!(null));
    assert_eq!(param("port")["family"], json!(null));

    let allow = desc["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "allow")
        .unwrap()
        .clone();
    assert_eq!(allow["params"]["subnet"]["family"], json!(6));
}

// spec: LIM#breakers
#[test]
fn removing_an_app_discards_its_breakers() {
    use crate::runtime::breakers::{self, Run, Thing};
    let oi = TestOi::with_app("demo");
    let run = {
        let reg = oi.state.registry.read();
        Run::of_app(&reg.get("demo").unwrap().app, &oi.state.script_limits)
    };
    let cipher = std::sync::Arc::clone(&oi.state.cipher);
    let limits = oi.state.script_limits.clone();
    oi.state
        .db
        .call(move |db| {
            breakers::trip(
                db,
                &cipher,
                &seedling_protocol::names::AppName::new_unchecked("demo"),
                &Thing::Definition,
                &run,
                1,
                &limits,
            )
        })
        .unwrap();
    oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();
    let left: i64 = oi
        .state
        .db
        .call(|db| {
            db.conn
                .query_row("SELECT COUNT(*) FROM breakers", [], |row| row.get(0))
        })
        .unwrap();
    assert_eq!(left, 0);
}

const MULTI_SCRIPT: &str = r#"
    app.canopy_type("tamanu-central");
    app.deployment("web").image("docker.io/library/nginx:1.29").reports_checks();
    app.deployment("database").image("docker.io/library/postgres:17").canopy_type("postgres");
"#;

// spec: APPS#listing
#[test]
fn list_gives_each_apps_canopy_applications_own_first_with_a_status() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "central", "script": MULTI_SCRIPT }),
    )
    .unwrap();
    oi.call(
        "/apps/create",
        json!({ "app": "plain", "script": r#"app.description("x");"# }),
    )
    .unwrap();
    let listed = oi.call("/apps/list", json!({})).unwrap();
    let entry = |name: &str| {
        listed
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == name)
            .unwrap()
            .clone()
    };
    let applications = entry("central")["canopy_applications"].clone();
    let types: Vec<_> = applications
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["type"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(types, ["tamanu-central", "postgres"]);
    assert!(applications[0]["status"].is_string());
    assert_eq!(entry("plain")["canopy_applications"], json!([]));
}

// spec: APPS#description
#[test]
fn show_carries_canopy_applications_and_each_resources_declared_type() {
    let oi = TestOi::new();
    let script = format!(
        "{MULTI_SCRIPT}\napp.deployment(\"worker\").image(\"docker.io/library/nginx:1.29\")\
         .canopy_type(\"tamanu-central\");"
    );
    oi.call(
        "/apps/create",
        json!({ "app": "central", "script": script }),
    )
    .unwrap();
    let shown = oi.call("/apps/show", json!({ "app": "central" })).unwrap();
    assert_eq!(shown["canopy_applications"].as_array().unwrap().len(), 2);
    let type_of = |name: &str| {
        shown["resources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap()["canopy_type"]
            .clone()
    };
    assert_eq!(type_of("database"), "postgres");
    assert_eq!(type_of("web"), serde_json::Value::Null);
    assert_eq!(type_of("worker"), serde_json::Value::Null);
}

// spec: APPS#reported-checks
#[test]
fn checks_describe_the_reported_checks_by_application_and_the_reporters() {
    use crate::{
        defs::resource::ResourceKind,
        runtime::metadata::{
            callers::PodKey,
            check_reports::{
                ReportedCheck,
                store::{self, StoredReport},
            },
        },
    };
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "central", "script": MULTI_SCRIPT }),
    )
    .unwrap();
    let now = jiff::Timestamp::now();
    let check =
        |source: &str, name: &str, result: bestool_canopy::schema::CheckResult| ReportedCheck {
            source: source.to_owned(),
            check: name.to_owned(),
            result: Some(result),
            instances: None,
            detail: Default::default(),
        };
    oi.state.db.call(move |db| {
        store::record(
            db,
            "central",
            &StoredReport {
                pod: PodKey {
                    kind: ResourceKind::Deployment,
                    name: "web".to_owned(),
                    anonymous: false,
                },
                accepted_at: now,
                valid_for: 600,
                checks: vec![
                    check(
                        "alertd",
                        "tamanu-central:sync",
                        bestool_canopy::schema::CheckResult::Passed,
                    ),
                    check(
                        "alertd",
                        "postgres:wal",
                        bestool_canopy::schema::CheckResult::Failed,
                    ),
                ],
            },
        )
        .unwrap();
        store::record(
            db,
            "central",
            &StoredReport {
                pod: PodKey {
                    kind: ResourceKind::Job,
                    name: "job-gone".to_owned(),
                    anonymous: true,
                },
                accepted_at: now
                    .checked_add(jiff::SignedDuration::from_secs(-1000))
                    .unwrap(),
                valid_for: 10,
                checks: vec![check(
                    "extra",
                    "tamanu-central:old",
                    bestool_canopy::schema::CheckResult::Passed,
                )],
            },
        )
        .unwrap();
    });

    let described = oi
        .call("/apps/checks", json!({ "app": "central" }))
        .unwrap();
    let applications = described["applications"].as_array().unwrap();
    assert_eq!(applications[0]["type"], "tamanu-central");
    assert_eq!(applications[0]["key"], "central");
    assert_eq!(applications[1]["key"], "central/postgres");
    let own = applications[0]["checks"].as_array().unwrap();
    assert_eq!(own.len(), 2);
    assert_eq!(own[0]["source"], "alertd");
    assert_eq!(own[0]["check"], "sync");
    assert_eq!(own[0]["result"], "passed");
    assert_eq!(
        own[0]["pod"],
        json!({ "type": "deployment", "name": "web" })
    );
    assert_eq!(own[0]["expired"], false);
    assert_eq!(own[0]["detail"], json!({}));
    assert_eq!(own[1]["source"], "extra");
    assert_eq!(own[1]["result"], "broken");
    assert_eq!(own[1]["expired"], true);
    assert!(own[1]["detail"]["reason"].is_string());
    assert_eq!(applications[1]["checks"][0]["check"], "wal");

    let reporters = described["reporters"].as_array().unwrap();
    let web = reporters.iter().find(|r| r["name"] == "web").unwrap();
    assert_eq!(web["declared"], true);
    assert!(web["reported_at"].is_string() && web["expires_at"].is_string());
    let gone = reporters.iter().find(|r| r["name"] == "job-gone").unwrap();
    assert_eq!(gone["anonymous"], true);
    assert_eq!(gone["declared"], false);
}

// spec: APPS#reported-checks
#[test]
fn a_declared_pod_with_no_report_is_listed_without_times() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "central", "script": MULTI_SCRIPT }),
    )
    .unwrap();
    let described = oi
        .call("/apps/checks", json!({ "app": "central" }))
        .unwrap();
    assert_eq!(
        described["reporters"],
        json!([{
            "type": "deployment", "name": "web", "anonymous": false, "declared": true,
            "reported_at": null, "expires_at": null,
        }])
    );
}

// spec: APPS#reported-checks
#[test]
fn checks_of_an_app_that_is_not_registered_are_not_found() {
    let oi = TestOi::new();
    let err = oi
        .call("/apps/checks", json!({ "app": "nowhere" }))
        .unwrap_err();
    assert_eq!(err.0, "not_found");
}

const AWAITING_SCRIPT: &str = r#"
    app.param("first").kind("text");
    let version = app.param("version").required(true).value();
    app.param("later").kind("text");
"#;

// spec: PARAM#awaiting-a-parameter
// spec: APPS#status-derivation
// spec: APPS#description
#[test]
fn a_registered_app_awaiting_a_parameter_waits_for_it_without_a_fault() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": AWAITING_SCRIPT }),
    )
    .unwrap();

    let faults = oi.call("/faults/list", json!({ "app": "demo" })).unwrap();
    assert_eq!(faults.as_array().unwrap().len(), 0, "{faults}");
    let list = oi.call("/apps/list", json!({})).unwrap();
    assert_eq!(list[0]["status"], "awaiting_params");

    let show = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(show["status"], "awaiting_params");
    assert_eq!(show["awaiting_param"], "version");
    let names: Vec<_> = show["params"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["first", "version"], "the provisional declarations");
}

// spec: ACI#install
// spec: PARAM#provisional-declarations
#[test]
fn install_waits_for_every_required_parameter() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": AWAITING_SCRIPT }),
    )
    .unwrap();
    let (code, message) = oi
        .call("/apps/install", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "validation_failed");
    assert!(message.contains("version"), "{message}");

    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "version": "1.0" } }),
    )
    .unwrap();
    let show = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(show["status"], "not_installed");
    assert!(show["awaiting_param"].is_null());
    assert_eq!(show["params"].as_array().unwrap().len(), 3);
    oi.call("/apps/install", json!({ "app": "demo" })).unwrap();
}

// spec: ACI#install
#[test]
fn install_refuses_an_unvalued_required_parameter_ahead_of_a_change() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": AWAITING_SCRIPT }),
    )
    .unwrap();
    let demo = seedling_protocol::names::AppName::new("demo").expect("app name");
    let hold = crate::runtime::scheduler::AppHold::take(&oi.state.scheduler, &demo)
        .expect("a free app can be held");
    let (code, _) = oi
        .call("/apps/install", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "validation_failed");

    drop(hold);
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "version": "1.0" } }),
    )
    .unwrap();
    let _hold = crate::runtime::scheduler::AppHold::take(&oi.state.scheduler, &demo)
        .expect("a free app can be held");
    let (code, _) = oi
        .call("/apps/install", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "operation_in_progress");
}

// spec: ACI#install
#[test]
fn install_refuses_a_required_parameter_the_definition_does_not_read() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": r#"
            app.param("token").required(true);
            app.param("mode").required(true).default_value("fast");
        "# }),
    )
    .unwrap();
    let (code, message) = oi
        .call("/apps/install", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "validation_failed");
    assert!(
        message.contains("token") && !message.contains("mode"),
        "{message}"
    );
}

// spec: PARAM#provisional-declarations
#[test]
fn unsetting_the_awaited_parameter_keeps_the_last_good_declarations() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": AWAITING_SCRIPT }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "version": "1.0" } }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "version": null } }),
    )
    .unwrap();
    let show = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(show["status"], "awaiting_params");
    assert_eq!(show["params"].as_array().unwrap().len(), 3);
}

// spec: PARAM#provisional-declarations
// spec: SEC#storage
#[test]
fn a_secret_the_provisional_declarations_leave_undeclared_stays_secret() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": r#"app.param("token").secret(true);"# }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "token": "Kea-Orchard-17" } }),
    )
    .unwrap();
    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": r#"
            let version = app.param("version").required(true).value();
            app.param("token").secret(true);
        "# }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "token": "Tui-Harbour-58" } }),
    )
    .unwrap();

    let show = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(show["status"], "awaiting_params");
    assert_eq!(
        show["unknown_params"],
        json!([{ "name": "token", "value": null }]),
        "{show}"
    );
}

const REQUIRED_SCRIPT: &str = r#"
    let version = app.param("version").required(true).value();
"#;

/// An app running `REQUIRED_SCRIPT` with a version set, installed.
fn installed_with_version() -> TestOi {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": REQUIRED_SCRIPT }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "version": "1.0" } }),
    )
    .unwrap();
    oi.install("demo");
    oi
}

// spec: PRM#validation
#[test]
fn an_installed_app_keeps_its_required_parameters() {
    let oi = installed_with_version();
    for unset in [json!(null), json!("")] {
        let (code, message) = oi
            .call(
                "/apps/params/set",
                json!({ "app": "demo", "params": { "version": unset } }),
            )
            .unwrap_err();
        assert_eq!(code, "validation_failed");
        assert!(message.contains("version"), "{message}");
    }
}

// spec: PRM#validation
#[test]
fn a_not_installed_app_may_leave_a_required_parameter_unset() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": REQUIRED_SCRIPT }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "version": "1.0" } }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "version": null } }),
    )
    .unwrap();
}

// spec: PRM#parameter-storage
#[test]
fn an_empty_string_unsets_a_parameter() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": r#"app.param("mode").default_value("fast");"# }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "mode": "slow" } }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "mode": "" } }),
    )
    .unwrap();
    let show = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let mode = &show["params"][0];
    assert_eq!(mode["is_set"], false, "{mode}");
    assert!(mode["value"].is_null(), "{mode}");

    let generation = show["generation"].clone();
    let result = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "mode": "" } }),
        )
        .unwrap();
    assert_eq!(result["generation"], generation, "a no-op");
}

// spec: APPS#update
#[test]
fn an_update_awaiting_a_parameter_is_taken_only_while_not_installed() {
    let oi = TestOi::with_app("demo");
    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": REQUIRED_SCRIPT }),
    )
    .unwrap();
    let show = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(show["status"], "awaiting_params");

    let oi = installed_with_version();
    let (code, message) = oi
        .call(
            "/apps/update",
            json!({ "app": "demo", "script": r#"
                let version = app.param("version").required(true).value();
                let channel = app.param("channel").required(true).value();
            "# }),
        )
        .unwrap_err();
    assert_eq!(code, "validation_failed");
    assert!(message.contains("channel"), "{message}");
}

// spec: PRM#change-planning
#[test]
fn a_plan_awaiting_a_parameter_names_it() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": REQUIRED_SCRIPT }),
    )
    .unwrap();
    let plan = oi.call("/apps/plan", json!({ "app": "demo" })).unwrap();
    assert_eq!(plan["awaiting_param"], "version", "{plan}");
    assert_eq!(plan["errors"], json!([]));

    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_params": { "version": "1.0" } }),
        )
        .unwrap();
    assert!(plan["awaiting_param"].is_null(), "{plan}");

    let oi = installed_with_version();
    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_params": { "version": null } }),
        )
        .unwrap();
    assert_eq!(plan["awaiting_param"], "version", "{plan}");
    assert_eq!(plan["rejections"][0]["name"], "version", "{plan}");
}

// spec: IMGM#image-discovery
#[test]
fn discovery_over_a_definition_that_has_never_evaluated_names_the_awaited_parameter() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": REQUIRED_SCRIPT }),
    )
    .unwrap();
    let (code, message) = oi
        .call("/apps/images/discover", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "script_error");
    assert!(message.contains("version"), "{message}");
}

// spec: PRM#validation
// spec: PARAM#provisional-declarations
#[test]
fn a_new_app_checks_kinds_against_the_declarations_it_reached() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": r#"
            let port = app.param("port").kind("integer").required(true).value();
            let host = app.param("host").required(true).value();
        "# }),
    )
    .unwrap();
    let (code, message) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "port": "eighty" } }),
        )
        .unwrap_err();
    assert_eq!(code, "validation_failed");
    assert!(message.contains("port"), "{message}");
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "port": "80" } }),
    )
    .unwrap();
    let show = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(show["awaiting_param"], "host");
}

/// The port the app's current definition holds for `service`.
fn service_port(oi: &TestOi, service: &str) -> u16 {
    let registry = oi.state.registry.read();
    let def = registry.get("demo").expect("registered").app.def.load();
    let found = def.resources.values().find_map(|r| match r {
        crate::defs::resource::Resource::Service(s) if s.name.as_str() == service => {
            Some(s.port.get())
        }
        _ => None,
    });
    found.unwrap_or_else(|| panic!("no service {service}"))
}

fn recorded_ports(oi: &TestOi) -> std::collections::BTreeMap<String, u16> {
    oi.state.db.call(|db| {
        crate::runtime::service_ports::recorded(
            db,
            &seedling_protocol::names::AppName::new_unchecked("demo"),
        )
        .expect("readable")
    })
}

// spec: SVC#assigned-ports
#[test]
fn an_assigned_port_outlives_updates_and_goes_with_the_app() {
    let oi = TestOi::new();
    let update = |script: &str| {
        oi.call("/apps/update", json!({ "app": "demo", "script": script }))
            .unwrap();
    };
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": r#"app.service("web"); app.service("api");"# }),
    )
    .unwrap();
    let (web, api) = (service_port(&oi, "web"), service_port(&oi, "api"));
    assert_ne!(web, api);

    // A plan reads what is recorded, so it shows no port changing, and
    // records nothing of what it would assign.
    let plan = oi
        .call(
            "/apps/plan",
            json!({
                "app": "demo",
                "proposed_script":
                    r#"app.service("web"); app.service("api"); app.service("extra");"#,
            }),
        )
        .unwrap();
    let changed: Vec<_> = plan["diff"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["change"].as_str().unwrap(),
                d["resource_name"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(changed, [("added", "extra")], "{plan}");
    assert_eq!(recorded_ports(&oi).len(), 2);

    update(r#"app.service("api"); app.service("extra");"#);
    let extra = service_port(&oi, "extra");
    assert_eq!(service_port(&oi, "api"), api);
    assert!(extra != web && extra != api, "web's stays recorded for it");
    update(r#"app.service("extra"); app.service("web"); app.service("api");"#);
    assert_eq!(service_port(&oi, "web"), web);
    assert_eq!(service_port(&oi, "api"), api);
    assert_eq!(service_port(&oi, "extra"), extra);

    oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();
    assert!(recorded_ports(&oi).is_empty());
}

// spec: APPS#unreadable-records
// spec: APPS#description
#[test]
fn a_definition_that_could_not_be_read_is_reported_as_unreadable() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": crate::oi::test_support::PARAMS_SCRIPT }),
    )
    .expect("register app");
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "greeting": "hello" } }),
    )
    .expect("set a param");
    let installed = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(installed["definition"]["kind"], "pushed");

    oi.state
        .db
        .call(|db| db.conn.execute("DELETE FROM definition_bundles", []))
        .expect("lose the stored bundle");
    oi.restart_registry();

    let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let definition = &shown["definition"];
    assert_eq!(definition["kind"], "unreadable", "{definition}");
    assert!(
        definition["error"]
            .as_str()
            .expect("an error")
            .contains("could not be read"),
        "{definition}"
    );
    // Not the stand-in's hash, its empty metadata, or a push by nobody.
    assert!(definition.get("content_hash").is_none(), "{definition}");
    assert!(definition.get("metadata").is_none(), "{definition}");
    assert!(definition.get("pushed_by").is_none(), "{definition}");
    // And the stored value of a parameter the app declares, which the
    // declarations no longer say it declares, is not reported as unknown.
    assert_eq!(shown["unknown_params"], json!([]), "{shown}");
    assert_eq!(shown["params"], json!([]), "{shown}");
}

// spec: APPS#unreadable-records
// spec: CTR#registry-allowlist
#[test]
fn syncing_an_unreadable_apps_faults_keeps_its_disallowed_registry_fault() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": crate::oi::test_support::PARAMS_SCRIPT }),
    )
    .expect("register app");
    let app = seedling_protocol::names::AppName::new("demo").unwrap();
    oi.state
        .db
        .call(move |db| {
            crate::runtime::faults::file_fault(
                db,
                &app,
                None,
                None,
                None,
                "disallowed_registry",
                "image references use disallowed registries: example.com",
            )
        })
        .unwrap();
    lose_the_definition(&oi);

    super::sync_fault_state(
        &oi.state.db,
        oi.state.registry.read().get("demo").expect("registered"),
    );

    let shown = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let faults = shown["faults"].to_string();
    assert!(faults.contains("disallowed_registry"), "{shown}");
}

fn lose_the_definition(oi: &TestOi) {
    oi.state
        .db
        .call(|db| db.conn.execute("DELETE FROM definition_bundles", []))
        .expect("lose the stored bundle");
    oi.restart_registry();
}

// spec: APPS#unreadable-records
// spec: APPS#generation-history
// spec: SEC#matching
#[test]
fn an_apps_history_and_secrets_stay_withheld_while_its_declarations_are_unknown() {
    // Recorded in the clear, and declared secret by a later definition.
    let oi = TestOi::new();
    let plain = crate::oi::test_support::PARAMS_SCRIPT.replace(r#".kind("password")"#, "");
    oi.call("/apps/create", json!({ "app": "demo", "script": plain }))
        .expect("register app");
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "api-key": "Hoiho-Quarry-35" } }),
    )
    .expect("set a param");
    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": crate::oi::test_support::PARAMS_SCRIPT }),
    )
    .expect("declare it secret");
    lose_the_definition(&oi);

    let app = seedling_protocol::names::AppName::new("demo").unwrap();
    let sensitive = crate::oi::handler::current_sensitive(&oi.state, &app).unwrap();
    assert!(
        sensitive.found_in("Hoiho-Quarry-35"),
        "a value held in secret storage is secret whatever can be read of the definition"
    );

    // The listing of generations reads each definition's metadata, so the
    // history is read of an app whose definition is there and whose seed is
    // not.
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": crate::oi::test_support::PARAMS_SCRIPT }),
    )
    .expect("register app");
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "greeting": "Takahe-Ridge-19" } }),
    )
    .expect("set a param");
    oi.state
        .db
        .call(|db| {
            db.conn
                .execute("UPDATE app_seeds SET ciphertext = 'garbled'", [])
        })
        .expect("garble the seed");
    oi.restart_registry();

    let generations = oi
        .call("/apps/generations", json!({ "app": "demo" }))
        .unwrap();
    let text = generations.to_string();
    assert!(!text.contains("Takahe-Ridge-19"), "{text}");
    assert!(text.contains(r#""redacted":true"#), "{text}");
}

const WITH_A_VOLUME: &str = r#"
    let data = app.volume("data");
    app.deployment("web")
        .image("docker.io/library/nginx:1.29")
        .mount("/data", data);
"#;

// spec: APPS#unreadable-records
// spec: ACTU#held-volumes
#[test]
fn replacing_an_unreadable_definition_holds_the_volumes_it_drops() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": WITH_A_VOLUME }),
    )
    .expect("register app");
    let app = seedling_protocol::names::AppName::new("demo").unwrap();
    let instance = oi
        .state
        .db
        .call(move |db| {
            crate::runtime::history::get_or_create_singleton(
                db,
                &app,
                crate::defs::resource::ResourceKind::Volume,
                Some("data"),
            )
        })
        .expect("record the volume");
    let store = std::sync::Arc::clone(&oi.state.driver.volume_store);
    let volume = crate::runtime::identity::VolumeName::of_instance(&instance);
    std::fs::create_dir_all(store.path(&volume)).expect("give the volume storage");
    lose_the_definition(&oi);

    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": crate::oi::test_support::PARAMS_SCRIPT }),
    )
    .expect("replace the definition");

    let held = store.list_held().expect("list held volumes");
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(held[0].volume_name, instance.display_name);
}

// spec: APPS#unreadable-records
#[test]
fn a_request_naming_a_resource_of_an_unreadable_app_is_not_told_it_is_not_declared() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": crate::oi::test_support::PARAMS_SCRIPT }),
    )
    .expect("register app");
    oi.install("demo");
    lose_the_definition(&oi);

    let deployment = json!({ "app": "demo", "deployment": "web", "scale": 1 });
    let resource = json!({ "app": "demo", "kind": "deployment", "name": "web" });
    for (method, request) in [
        ("/apps/scale", &deployment),
        ("/apps/restart", &deployment),
        ("/apps/resource/stop", &resource),
        ("/apps/resource/unstop", &resource),
    ] {
        let (code, message) = oi.call(method, request.clone()).unwrap_err();
        assert_eq!(code, "internal", "{method}: {message}");
        assert!(message.contains("could not be read"), "{method}: {message}");
    }

    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_script": WITH_A_VOLUME }),
        )
        .unwrap();
    assert_eq!(plan["diff"], json!([]), "nothing to compare with: {plan}");
    assert!(plan["errors"].to_string().contains("compared"), "{plan}");
}
