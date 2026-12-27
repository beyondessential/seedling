use serde_json::json;

use crate::oi::test_support::{PARAMS_SCRIPT, TestOi, runaway_limits};

fn oi_with_params_app() -> TestOi {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": PARAMS_SCRIPT }),
    )
    .expect("register app");
    oi
}

// spec: PRM#parameter-changes
// spec: PRM#parameter-storage
#[test]
fn set_param_bumps_generation_and_stores_value() {
    let oi = oi_with_params_app();
    let result = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "greeting": "hello" } }),
        )
        .unwrap();
    assert_eq!(result, json!({ "generation": 2 }));

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let params = desc["params"].as_array().unwrap();
    let greeting = params
        .iter()
        .find(|p| p["name"] == "greeting")
        .expect("greeting param");
    assert_eq!(greeting["value"], "hello");
    assert_eq!(greeting["is_set"], true);
}

// spec: PRM#parameter-changes
#[test]
fn set_same_value_is_a_noop() {
    let oi = oi_with_params_app();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "greeting": "hello" } }),
    )
    .unwrap();
    let result = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "greeting": "hello" } }),
        )
        .unwrap();
    assert_eq!(result["generation"], 2);
}

// spec: PRM#parameter-storage
// spec: APPS#parameters
#[test]
fn secret_param_is_redacted_in_describe_and_history() {
    let oi = oi_with_params_app();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "api-key": "hunter2-Gravel-Otter-91" } }),
    )
    .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let params = desc["params"].as_array().unwrap();
    let key = params
        .iter()
        .find(|p| p["name"] == "api-key")
        .expect("api-key param");
    assert_eq!(key["is_set"], true);
    assert!(key["value"].is_null());

    let generations = oi
        .call("/apps/generations", json!({ "app": "demo" }))
        .unwrap();
    let entry = generations
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "param_change")
        .expect("param_change entry");
    let changed = &entry["params"][0];
    assert_eq!(changed["name"], "api-key");
    assert_eq!(changed["redacted"], true);
    assert!(changed.get("new_value").is_none());
    assert!(!generations.to_string().contains("hunter2-Gravel-Otter-91"));
}

fn drain_events(rx: &mut seedling_protocol::events::EventReceiver) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    while let Ok(event) = rx.try_recv() {
        out.push(serde_json::to_value(&event).unwrap());
    }
    out
}

// spec: SEC#redaction
// spec: EVT#app-events
#[test]
fn setting_and_unsetting_a_secret_param_emits_no_value() {
    let oi = oi_with_params_app();
    let mut rx = oi.state.event_tx.subscribe();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "api-key": "hunter2-Gravel-Otter-91" } }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "api-key": "correcthorse9-Ladle-Fig-44" } }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "api-key": null } }),
    )
    .unwrap();

    let events = drain_events(&mut rx);
    let events_of_changes: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "ParamsChanged")
        .collect();
    assert_eq!(events_of_changes.len(), 3);
    for event in events_of_changes {
        let change = &event["changes"][0];
        assert_eq!(change["name"], "api-key", "{event}");
        assert_eq!(change["redacted"], true, "{event}");
        assert!(change.get("previous_value").is_none(), "{event}");
        assert!(change.get("new_value").is_none(), "{event}");
    }
    let everything = serde_json::to_string(&events).unwrap();
    for value in ["hunter2-Gravel-Otter-91", "correcthorse9-Ladle-Fig-44"] {
        assert!(!everything.contains(value), "{value} leaked: {everything}");
    }
}

// spec: SEC#redaction
// A value still in plain storage under a parameter the definition now marks
// secret is withheld from the event as it is from every response.
#[test]
fn unsetting_a_param_the_definition_makes_secret_withholds_a_plain_stored_value() {
    let oi = oi_with_params_app();
    oi.state.db.call(|db| {
        let app = seedling_protocol::names::AppName::new_unchecked("demo");
        let key = seedling_protocol::names::ParamName::new_unchecked("api-key");
        crate::runtime::apps::upsert_param(db, &app, &key, "plain-leftover-1").unwrap();
    });
    let mut rx = oi.state.event_tx.subscribe();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "api-key": null } }),
    )
    .unwrap();

    let events = drain_events(&mut rx);
    let changed = events
        .iter()
        .find(|e| e["type"] == "ParamsChanged")
        .expect("a ParamsChanged event");
    let entry = &changed["changes"][0];
    assert_eq!(entry["redacted"], true, "{changed}");
    assert!(entry.get("previous_value").is_none(), "{changed}");
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("plain-leftover-1")
    );
}

// spec: SEC#matching
// spec: PRM#parameter-changes
// A change committed while the app's sensitive values cannot be read is
// still announced, so a stream holding the app's values reads them again.
#[test]
fn a_change_is_announced_with_no_value_when_sensitive_values_cannot_be_read() {
    let oi = oi_with_params_app();
    oi.state.db.call(|db| {
        db.conn
            .execute(
                "INSERT INTO generation_params
                    (app, generation, param_name, new_value_ciphertext)
                 VALUES ('demo', 1, 'api-key', x'00')",
                [],
            )
            .unwrap();
    });
    let mut rx = oi.state.event_tx.subscribe();
    let _ = oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "greeting": "kia ora" } }),
    );

    let events = drain_events(&mut rx);
    let changed = events
        .iter()
        .find(|e| e["type"] == "ParamsChanged")
        .expect("a ParamsChanged event");
    let entry = &changed["changes"][0];
    assert_eq!(entry["name"], "greeting", "{changed}");
    assert_eq!(entry["redacted"], true, "{changed}");
    assert!(entry.get("new_value").is_none(), "{changed}");
}

// spec: SEC#redaction
#[test]
fn a_definition_update_changing_a_secret_param_emits_no_value() {
    let oi = oi_with_params_app();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "api-key": "hunter2-Gravel-Otter-91" } }),
    )
    .unwrap();
    let mut rx = oi.state.event_tx.subscribe();
    oi.call(
        "/apps/update",
        json!({
            "app": "demo",
            "script": PARAMS_SCRIPT,
            "params": { "api-key": "correcthorse9-Ladle-Fig-44" },
        }),
    )
    .unwrap();

    let events = drain_events(&mut rx);
    let updated = events
        .iter()
        .find(|e| e["type"] == "AppUpdated")
        .expect("an AppUpdated event");
    assert_eq!(
        updated["changes"],
        json!([{ "name": "api-key", "redacted": true }])
    );
    let everything = serde_json::to_string(&events).unwrap();
    for value in ["hunter2-Gravel-Otter-91", "correcthorse9-Ladle-Fig-44"] {
        assert!(!everything.contains(value), "{value} leaked: {everything}");
    }
}

// spec: PRM#parameter-storage
#[test]
fn set_undeclared_param_is_stored_as_unknown() {
    let oi = oi_with_params_app();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "mystery": "42" } }),
    )
    .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let unknown = desc["unknown_params"].as_array().unwrap();
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0]["name"], "mystery");
    assert_eq!(unknown[0]["value"], "42");
}

// spec: SEC#redaction
// spec: APPS#parameters
#[test]
fn unknown_param_held_in_secret_storage_is_not_returned() {
    let oi = oi_with_params_app();
    let cipher = std::sync::Arc::clone(&oi.state.cipher);
    oi.state.db.call(move |db| {
        crate::runtime::apps::secret_params::upsert_secret_param(
            db,
            &cipher,
            &seedling_protocol::names::AppName::new_unchecked("demo"),
            &seedling_protocol::names::ParamName::new_unchecked("retired-token"),
            &secrecy::SecretString::new("hunter2-Gravel-Otter-91".into()),
        )
        .unwrap();
    });

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let unknown = desc["unknown_params"].as_array().unwrap();
    let retired = unknown
        .iter()
        .find(|p| p["name"] == "retired-token")
        .expect("the stored secret is listed as unknown");
    assert!(retired["value"].is_null());
    assert!(!desc.to_string().contains("hunter2-Gravel-Otter-91"));
}

// spec: PRM#parameter-changes
#[test]
fn unset_param_removes_value_and_bumps_generation() {
    let oi = oi_with_params_app();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "greeting": "hello" } }),
    )
    .unwrap();
    let result = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "greeting": null } }),
        )
        .unwrap();
    assert_eq!(result["generation"], 3);

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let greeting = desc["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "greeting")
        .expect("greeting param");
    assert_eq!(greeting["is_set"], false);
    assert!(greeting["value"].is_null());
}

// spec: GEN#generation-numbers
#[test]
fn a_param_set_whose_bump_fails_stores_nothing() {
    let oi = oi_with_params_app();
    oi.state.db.call(|db| {
        db.conn
            .execute_batch(
                "CREATE TRIGGER fail_bump BEFORE UPDATE OF current_generation ON registered_apps
                 BEGIN SELECT RAISE(ABORT, 'injected'); END;",
            )
            .unwrap()
    });

    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "greeting": "hello" } }),
    )
    .expect_err("injected failure");

    let (stored, generations): (i64, i64) = oi.state.db.call(|db| {
        let stored = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM params WHERE app_name = 'demo'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let generations = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM generations WHERE app = 'demo'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        (stored, generations)
    });
    assert_eq!(stored, 0);
    assert_eq!(generations, 1);
}

// spec: PRM#parameter-changes
#[test]
fn unset_never_set_param_is_a_noop() {
    let oi = oi_with_params_app();
    let result = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "greeting": null } }),
        )
        .unwrap();
    assert_eq!(result["generation"], 1);
}

// spec: PRM#parameter-changes
#[test]
fn param_calls_on_unknown_app_are_not_found() {
    let oi = TestOi::new();
    let (code, _) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "ghost", "params": { "greeting": "x" } }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");

    let (code, _) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "ghost", "params": { "greeting": null } }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: PRM#parameter-changes, TRD#uninstall-admission
#[test]
fn a_param_set_during_an_uninstall_stores_the_value() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.deployment("web").image("docker.io/library/nginx:1.29");
                app.param("greeting");
            "#,
        }),
    )
    .unwrap();
    oi.install("demo");
    oi.call("/apps/uninstall", json!({ "app": "demo" }))
        .unwrap();

    let result = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "greeting": "hello" } }),
        )
        .unwrap();
    assert_eq!(result["generation"], 2);
    assert!(oi.state.scheduler.lock().active().is_none());
}

// spec: OPS#changes-to-an-app
#[test]
fn a_param_change_initiates_no_operation() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.deployment("web").image("docker.io/library/nginx:1.29");
                app.param("greeting");
            "#,
        }),
    )
    .unwrap();
    oi.install("demo");

    let result = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "greeting": "hello" } }),
        )
        .unwrap();
    assert_eq!(result["generation"], 2);
    assert!(oi.state.scheduler.lock().active().is_none());
    assert_eq!(oi.state.scheduler.lock().queue_iter().count(), 0);
}

// spec: OPS#changes-to-an-app
#[test]
fn a_param_change_is_accepted_while_an_operation_runs_for_the_app() {
    use seedling_protocol::events::OperationTarget;
    use seedling_protocol::names::{ActionName, AppName};

    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.deployment("web").image("docker.io/library/nginx:1.29");
                app.param("greeting");
            "#,
        }),
    )
    .unwrap();
    oi.install("demo");
    oi.state.scheduler.lock().admit(
        &AppName::new_unchecked("demo"),
        &OperationTarget::Action(ActionName::new_unchecked("backup")),
        crate::runtime::param_map::ParamMap::default(),
        1,
        "test",
        &parking_lot::Mutex::new(crate::runtime::apps::AppPhase::Installed),
        None,
    );

    let result = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "greeting": "hello" } }),
        )
        .unwrap();
    assert_eq!(result["generation"], 2);
    assert_eq!(
        oi.state.scheduler.lock().active().map(|a| a.target.clone()),
        Some(OperationTarget::Action(ActionName::new_unchecked("backup"))),
        "the operation goes on"
    );
}

// spec: SEC#migration
// Only startup and a definition update migrated, so a param made secret by
// another param's change kept its plaintext row until the daemon restarted.
#[test]
fn a_param_made_secret_by_a_param_change_moves_to_secret_storage() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                let mode = app.param("mode").default_value("plain");
                let key = app.param("apikey");
                if mode.value() == "secure" {
                    key.secret(true);
                }
            "#,
        }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "apikey": "hunter2" } }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "mode": "secure" } }),
    )
    .unwrap();

    let (plaintext, secret) = oi.state.db.call(|db| {
        let app = seedling_protocol::names::AppName::new_unchecked("demo");
        let key = seedling_protocol::names::ParamName::new_unchecked("apikey");
        let plaintext: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM params WHERE app_name = 'demo' AND param_name = 'apikey'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let secret = crate::runtime::apps::secret_params::is_stored_secret(db, &app, &key).unwrap();
        (plaintext, secret)
    });
    assert_eq!(plaintext, 0, "no plaintext copy remains");
    assert!(secret, "the value is in secret storage");
}

fn stored_values(oi: &TestOi) -> Vec<(String, String)> {
    oi.state.db.call(|db| {
        db.conn
            .prepare(
                "SELECT param_name, value FROM params WHERE app_name = 'demo' ORDER BY param_name",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    })
}

fn generation_count(oi: &TestOi) -> i64 {
    oi.state.db.call(|db| {
        db.conn
            .query_row(
                "SELECT COUNT(*) FROM generations WHERE app = 'demo'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    })
}

// spec: PRM#parameter-changes
// spec: GEN#generation-numbers
// spec: EVT#app-events
#[test]
fn a_change_of_several_parameters_is_one_generation_and_one_event() {
    let oi = oi_with_params_app();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "greeting": "hello" } }),
    )
    .unwrap();
    let mut rx = oi.state.event_tx.subscribe();

    let result = oi
        .call(
            "/apps/params/set",
            json!({
                "app": "demo",
                "params": {
                    "mystery": "42",
                    "greeting": null,
                    "api-key": "hunter2-Gravel-Otter-91",
                },
            }),
        )
        .unwrap();

    assert_eq!(result, json!({ "generation": 3 }));
    assert_eq!(
        generation_count(&oi),
        3,
        "one generation for the whole change"
    );
    assert_eq!(
        stored_values(&oi),
        vec![("mystery".to_owned(), "42".to_owned())],
        "the secret is held apart from the plaintext values"
    );

    let events = drain_events(&mut rx);
    let changed: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "ParamsChanged")
        .collect();
    assert_eq!(changed.len(), 1, "{events:?}");
    assert_eq!(changed[0]["generation"], 3);
    assert_eq!(changed[0]["previous_generation"], 2);
    assert_eq!(
        changed[0]["changes"],
        json!([
            { "name": "api-key", "redacted": true },
            { "name": "greeting", "previous_value": "hello" },
            { "name": "mystery", "new_value": "42" },
        ]),
        "ascending by name, secret withheld"
    );

    let generations = oi
        .call("/apps/generations", json!({ "app": "demo" }))
        .unwrap();
    let entry = &generations[0];
    assert_eq!(entry["generation"], 3);
    assert_eq!(entry["kind"], "param_change");
    assert_eq!(
        entry["params"],
        json!([
            { "name": "api-key", "redacted": true },
            { "name": "greeting", "previous_value": "hello", "new_value": null },
            { "name": "mystery", "previous_value": null, "new_value": "42" },
        ])
    );
}

// spec: PRM#parameter-changes
#[test]
fn members_that_change_nothing_are_left_out_of_the_change() {
    let oi = oi_with_params_app();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "greeting": "hello" } }),
    )
    .unwrap();
    let mut rx = oi.state.event_tx.subscribe();

    let result = oi
        .call(
            "/apps/params/set",
            json!({
                "app": "demo",
                "params": { "greeting": "hello", "mystery": null, "api-key": "k-Gravel-Otter-91" },
            }),
        )
        .unwrap();
    assert_eq!(result["generation"], 3);
    let events = drain_events(&mut rx);
    let changed = events
        .iter()
        .find(|e| e["type"] == "ParamsChanged")
        .expect("an event");
    assert_eq!(
        changed["changes"],
        json!([{ "name": "api-key", "redacted": true }])
    );

    let mut rx = oi.state.event_tx.subscribe();
    let result = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "greeting": "hello", "mystery": null } }),
        )
        .unwrap();
    assert_eq!(result["generation"], 3, "a change of nothing is a no-op");
    assert_eq!(generation_count(&oi), 3);
    assert!(
        drain_events(&mut rx)
            .iter()
            .all(|e| e["type"] != "ParamsChanged"),
        "a no-op emits no event"
    );
}

// spec: PRM#parameter-changes
#[test]
fn a_change_the_server_refuses_as_malformed_stores_nothing() {
    let oi = oi_with_params_app();
    let refused = |params: &str| {
        let request = format!(
            r#"{{"method":"/apps/params/set","params":{{"app":"demo","params":{params}}}}}"#
        );
        let (code, message) = oi
            .call_raw(request.as_bytes())
            .expect_err("the change is refused");
        assert_eq!(code, "requirements_invalid", "{params}: {message}");
        message
    };

    refused("{}");
    refused("null");
    refused(r#"["greeting"]"#);
    let message = refused(r#"{"greeting":"a","greeting":"b"}"#);
    assert!(message.contains("greeting"), "{message}");
    let message = refused(r#"{"mystery":"x","not a name":"y"}"#);
    assert!(message.contains("not a name"), "{message}");
    refused(r#"{"_hidden":"y"}"#);
    refused(r#"{"ab":"y"}"#);
    let message = refused(r#"{"greeting":1.5}"#);
    assert!(message.contains("greeting"), "{message}");
    refused(r#"{"greeting":1e3}"#);
    refused(r#"{"greeting":9223372036854775808}"#);
    refused(r#"{"greeting":{"a":"b"}}"#);
    refused(r#"{"greeting":["a"]}"#);
    refused(r#"{"mystery":"x","greeting":2.5}"#);

    assert_eq!(stored_values(&oi), vec![]);
    assert_eq!(generation_count(&oi), 1);
}

// spec: PRM#parameter-changes
#[test]
fn a_change_without_params_is_refused() {
    let oi = oi_with_params_app();
    let (code, _) = oi
        .call("/apps/params/set", json!({ "app": "demo" }))
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    let (code, _) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "name": "greeting", "value": "hello" }),
        )
        .unwrap_err();
    assert_eq!(
        code, "requirements_invalid",
        "the single-parameter form is gone"
    );
}

// spec: PRM#parameter-changes
#[test]
fn the_unset_method_no_longer_exists() {
    let oi = oi_with_params_app();
    let (code, _) = oi
        .call(
            "/apps/params/unset",
            json!({ "app": "demo", "name": "greeting" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: PRM#validation
// spec: PRM#parameter-changes
#[test]
fn validators_see_the_whole_change_and_a_rejection_stores_none_of_it() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.param("host").required(false);
                app.param("port").required(false).validate(|v, all| {
                    if "host" in all && v == "0" { throw "port must not be 0 with a host"; }
                });
                app.deployment("web").image("docker.io/library/nginx:1.29");
            "#,
        }),
    )
    .unwrap();

    let (code, message) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "host": "h.example", "port": "0" } }),
        )
        .unwrap_err();
    assert_eq!(code, "validation_failed", "{message}");
    assert_eq!(stored_values(&oi), vec![]);
    assert_eq!(generation_count(&oi), 1);

    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "host": "h.example", "port": "80" } }),
    )
    .unwrap();
    assert_eq!(generation_count(&oi), 2);
}

// spec: PRM#parameter-changes
// spec: OPS#changes-to-an-app
#[test]
fn a_change_is_refused_while_another_is_being_applied() {
    let oi = oi_with_params_app();
    let demo = seedling_protocol::names::AppName::new_unchecked("demo");
    let hold = crate::runtime::scheduler::AppHold::take(&oi.state.scheduler, &demo)
        .expect("a free app can be held");

    let (code, _) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "greeting": "hello" } }),
        )
        .unwrap_err();
    assert_eq!(code, "operation_in_progress");
    assert_eq!(stored_values(&oi), vec![]);

    drop(hold);
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "greeting": "hello" } }),
    )
    .expect("accepted once the other change is applied");
}

// spec: OPS#changes-to-an-app
#[test]
fn a_change_is_accepted_while_an_operation_runs_for_the_app() {
    use seedling_protocol::events::OperationTarget;
    use seedling_protocol::names::{ActionName, AppName};

    let oi = oi_with_params_app();
    oi.install("demo");
    oi.state.scheduler.lock().admit(
        &AppName::new_unchecked("demo"),
        &OperationTarget::Action(ActionName::new_unchecked("backup")),
        crate::runtime::param_map::ParamMap::default(),
        1,
        "test",
        &parking_lot::Mutex::new(crate::runtime::apps::AppPhase::Installed),
        None,
    );

    let result = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "greeting": "hello", "mystery": "1" } }),
        )
        .expect("an operation does not refuse a change");
    assert_eq!(result["generation"], 2);
    assert_eq!(
        oi.state
            .scheduler
            .lock()
            .active()
            .map(|a| a.target.name().to_owned()),
        Some("backup".to_owned()),
        "the operation goes on"
    );
}

// spec: APPS#update
// spec: EVT#app-events
#[test]
fn an_update_changes_several_parameters_in_one_generation_and_event() {
    let oi = oi_with_params_app();
    let mut rx = oi.state.event_tx.subscribe();

    let result = oi
        .call(
            "/apps/update",
            json!({
                "app": "demo",
                "script": PARAMS_SCRIPT,
                "params": { "greeting": "hello", "mystery": "42", "api-key": "hunter2-Gravel-Otter-91" },
            }),
        )
        .unwrap();

    assert_eq!(result, json!({ "generation": 2 }));
    assert_eq!(generation_count(&oi), 2);
    let events = drain_events(&mut rx);
    let updated = events
        .iter()
        .find(|e| e["type"] == "AppUpdated")
        .expect("an AppUpdated event");
    assert_eq!(
        updated["changes"],
        json!([
            { "name": "api-key", "redacted": true },
            { "name": "greeting", "new_value": "hello" },
            { "name": "mystery", "new_value": "42" },
        ])
    );
    let generations = oi
        .call("/apps/generations", json!({ "app": "demo" }))
        .unwrap();
    assert_eq!(generations[0]["kind"], "script_update");
    assert_eq!(generations[0]["params"].as_array().unwrap().len(), 3);
}

// spec: APPS#update
#[test]
fn an_update_without_a_parameter_change_has_no_changes_member() {
    let oi = oi_with_params_app();
    let mut rx = oi.state.event_tx.subscribe();
    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": PARAMS_SCRIPT }),
    )
    .unwrap();
    let events = drain_events(&mut rx);
    let updated = events
        .iter()
        .find(|e| e["type"] == "AppUpdated")
        .expect("an AppUpdated event");
    assert!(updated.get("changes").is_none(), "{updated}");
}

// spec: PRM#change-planning
#[test]
fn a_plan_treats_proposed_params_with_no_members_as_none_and_refuses_what_a_change_refuses() {
    let oi = oi_with_params_app();
    let plan = |proposed: &str| {
        let request = format!(
            r#"{{"method":"/apps/plan","params":{{"app":"demo","proposed_params":{proposed}}}}}"#
        );
        oi.call_raw(request.as_bytes())
    };

    let none = oi.call("/apps/plan", json!({ "app": "demo" })).unwrap();
    assert_eq!(plan("{}").unwrap(), none);
    assert_eq!(plan("null").unwrap(), none);
    assert!(none["rejections"].as_array().unwrap().is_empty());

    let (code, message) = plan(r#"{"greeting":"a","greeting":"b"}"#).unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("greeting"), "{message}");
    let (code, _) = plan(r#"{"not a name":"y"}"#).unwrap_err();
    assert_eq!(code, "requirements_invalid");
    let (code, _) = plan(r#"{"greeting":3.5}"#).unwrap_err();
    assert_eq!(code, "requirements_invalid");
}

// spec: APPS#update
#[test]
fn an_update_refuses_what_a_parameter_change_refuses() {
    let oi = oi_with_params_app();
    let script = serde_json::to_string(PARAMS_SCRIPT).unwrap();
    let refused = |params: &str| {
        let request = format!(
            r#"{{"method":"/apps/update","params":{{"app":"demo","script":{script},"params":{params}}}}}"#
        );
        let (code, message) = oi
            .call_raw(request.as_bytes())
            .expect_err("the update is refused");
        assert_eq!(code, "requirements_invalid", "{params}: {message}");
    };
    refused("{}");
    refused(r#"{"greeting":"a","greeting":"b"}"#);
    refused(r#"{"not a name":"y"}"#);
    refused(r#"{"greeting":3.5}"#);

    assert_eq!(generation_count(&oi), 1);
    assert_eq!(stored_values(&oi), vec![]);
}

// spec: PRM#change-planning
#[test]
fn a_plan_takes_several_proposed_parameters() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                let tier = app.param("tier").required(false);
                let extra = app.param("extra").required(false);
                let web = app.deployment("web").image("docker.io/library/nginx:1.29");
                if tier.is_set() { web.env("TIER", tier.value()); }
                if extra.is_set() {
                    app.deployment("extra").image("docker.io/library/nginx:1.29");
                }
            "#,
        }),
    )
    .unwrap();

    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_params": { "tier": "gold", "extra": "on" } }),
        )
        .unwrap();
    let diff = plan["diff"].as_array().unwrap();
    assert!(
        diff.iter()
            .any(|d| d["resource_name"] == "extra" && d["change"] == "added"),
        "{plan}"
    );
    assert!(
        diff.iter()
            .any(|d| d["resource_name"] == "web" && d["change"] == "modified"),
        "{plan}"
    );
    assert_eq!(generation_count(&oi), 1, "a plan changes nothing");
}

fn oi_with_contact_app(validator: &str) -> TestOi {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": format!(
                r#"
                app.param("contact").kind("email").required(false){validator};
                app.deployment("web").image("docker.io/library/nginx:1.29");
                "#
            ),
        }),
    )
    .unwrap();
    oi
}

// spec: PARAM#kind-checks
// spec: PRM#validation
#[test]
fn a_value_its_kind_refuses_is_not_stored() {
    let oi = oi_with_contact_app("");
    let (code, message) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "contact": "not-an-email" } }),
        )
        .unwrap_err();
    assert_eq!(code, "validation_failed", "{message}");
    assert!(
        message.contains("contact: invalid email address"),
        "{message}"
    );
    assert_eq!(stored_values(&oi), vec![]);
    assert_eq!(generation_count(&oi), 1);

    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "contact": "ops@example.org" } }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "contact": null } }),
    )
    .expect("an unset parameter is not checked");
    assert_eq!(stored_values(&oi), vec![]);
}

// spec: PARAM#kind-checks
// spec: PURL#accepted-values
#[test]
fn a_purl_its_kind_refuses_is_not_stored() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.param("package").kind("purl").required(false);
                app.deployment("web").image("docker.io/library/nginx:1.29");
            "#,
        }),
    )
    .unwrap();
    let (code, message) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "package": "pkg:npm/foo?arch=x64&ARCH=arm" } }),
        )
        .unwrap_err();
    assert_eq!(code, "validation_failed", "{message}");
    assert!(
        message.contains("package: the qualifier \"arch\" appears more than once"),
        "{message}"
    );
    assert_eq!(stored_values(&oi), vec![]);

    let written = "pkg://NPM/%40scope/foo@1.0#lib";
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "package": written } }),
    )
    .unwrap();
    assert_eq!(
        stored_values(&oi),
        vec![("package".to_owned(), written.to_owned())]
    );
}

// spec: PARAM#kind-checks
// spec: VER#generic-versions
// spec: VER#semver-versions
#[test]
fn a_version_its_kind_refuses_is_not_stored() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.param("base").kind("version").required(false);
                app.param("release").kind("version-semver").required(false);
                app.deployment("web").image("docker.io/library/nginx:1.29");
            "#,
        }),
    )
    .unwrap();
    for (param, value, reason) in [
        (
            "base",
            "16.4 bookworm",
            "base: a version holds only printable ASCII characters other than space",
        ),
        (
            "release",
            "2.71",
            "release: \"2.71\" is not a SemVer version",
        ),
    ] {
        let (code, message) = oi
            .call(
                "/apps/params/set",
                json!({ "app": "demo", "params": { param: value } }),
            )
            .unwrap_err();
        assert_eq!(code, "validation_failed", "{value}: {message}");
        assert!(message.contains(reason), "{value}: {message}");
    }
    assert_eq!(stored_values(&oi), vec![]);

    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "base": "16.4", "release": "v2.71.3" } }),
    )
    .unwrap();
    assert_eq!(
        stored_values(&oi),
        vec![
            ("base".to_owned(), "16.4".to_owned()),
            ("release".to_owned(), "v2.71.3".to_owned()),
        ]
    );
}

// spec: PARAM#kind-checks
#[test]
fn a_validator_never_sees_a_value_its_kind_refuses() {
    let oi = oi_with_contact_app(r#".validate(|v, all| { throw "the validator ran"; })"#);
    let (code, message) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "contact": "not-an-email" } }),
        )
        .unwrap_err();
    assert_eq!(code, "validation_failed");
    assert!(message.contains("invalid email address"), "{message}");
    assert!(!message.contains("the validator ran"), "{message}");
}

// spec: PARAM#validators
// spec: ACN#kind-parsers
#[test]
fn a_validator_calling_a_parser_rejects_with_its_reason() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.param("contact").required(false).validate(|v, all| { std::parse_email(v); });
                app.deployment("web").image("docker.io/library/nginx:1.29");
            "#,
        }),
    )
    .unwrap();
    let (code, message) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "contact": "nobody" } }),
        )
        .unwrap_err();
    assert_eq!(code, "validation_failed");
    assert!(
        message.contains("contact: invalid email address"),
        "{message}"
    );
}

// spec: PRM#validation
// spec: PARAM#kind-checks
#[test]
fn an_update_changing_a_kind_is_refused_when_a_stored_value_breaks_it() {
    let oi = TestOi::new();
    let script = |kind: &str| {
        format!(
            r#"
            app.param("contact").kind("{kind}").required(false);
            app.deployment("web").image("docker.io/library/nginx:1.29");
            "#
        )
    };
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": script("text") }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "contact": "the ops desk" } }),
    )
    .unwrap();

    let (code, message) = oi
        .call(
            "/apps/update",
            json!({ "app": "demo", "script": script("email") }),
        )
        .unwrap_err();
    assert_eq!(code, "validation_failed", "{message}");
    assert!(message.contains("contact"), "{message}");
}

// spec: PRM#change-planning
// spec: PARAM#kind-checks
#[test]
fn a_plan_reports_a_kind_rejection() {
    let oi = oi_with_contact_app("");
    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_params": { "contact": "a\nb@example.org" } }),
        )
        .unwrap();
    assert_eq!(
        plan["rejections"],
        json!([{
            "name": "contact",
            "reason": "contains U+000A, which a single-line value cannot hold",
        }])
    );
    assert_eq!(generation_count(&oi), 1, "a plan changes nothing");
}

// spec: TRD#deregistration
#[test]
fn a_secret_value_is_not_inherited_by_the_next_app_of_the_name() {
    let oi = oi_with_params_app();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "api-key": "hunter2-Gravel-Otter-91" } }),
    )
    .unwrap();
    oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": PARAMS_SCRIPT }),
    )
    .unwrap();

    let desc = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    let api_key_set = desc["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "api-key")
        .expect("api-key param")["is_set"]
        .clone();
    assert_eq!(api_key_set, false);
}

const TYPED_SCRIPT: &str = r#"
    app.param("enabled").kind("boolean").required(false);
    app.param("replicas").kind(#{ name: "integer", range: 1..=9 }).required(false);
    app.param("tier").kind(#{ name: "choice", options: ["small", "large"] }).required(false);
    app.param("memory").kind(#{ name: "quantity", range: 1..=1073741824 }).required(false);
    app.param("greeting").required(false);
    app.param("ttl").kind(#{ name: "duration", min: "1m", precision: "s" }).required(false);
    app.deployment("web").image("docker.io/library/nginx:1.29");
"#;

fn oi_with_typed_app() -> TestOi {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": TYPED_SCRIPT }),
    )
    .expect("register app");
    oi
}

// spec: PRM#parameter-storage
// spec: PRM#parameter-changes
#[test]
fn a_boolean_or_integer_is_stored_as_its_canonical_form() {
    let oi = oi_with_typed_app();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": {
            "enabled": true, "replicas": 3, "tier": "large", "memory": 536870912
        } }),
    )
    .unwrap();
    assert_eq!(
        stored_values(&oi),
        vec![
            ("enabled".to_owned(), "true".to_owned()),
            ("memory".to_owned(), "536870912".to_owned()),
            ("replicas".to_owned(), "3".to_owned()),
            ("tier".to_owned(), "large".to_owned()),
        ]
    );

    // The same value given as its canonical text changes nothing.
    let generation = generation_count(&oi);
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "enabled": "true", "replicas": "3" } }),
    )
    .unwrap();
    assert_eq!(generation_count(&oi), generation);
}

// spec: PRM#validation
#[test]
fn a_value_the_kind_rejects_or_a_native_value_of_the_wrong_kind_fails_validation() {
    let oi = oi_with_typed_app();
    for (params, reason) in [
        (
            json!({ "enabled": "yes" }),
            "enabled: must be true or false",
        ),
        (
            json!({ "replicas": 10 }),
            "replicas: must be between 1 and 9",
        ),
        (
            json!({ "replicas": "03" }),
            "replicas: must be an integer in decimal form",
        ),
        (
            json!({ "memory": "512m" }),
            "memory: m is milli; did you mean 512Mi?",
        ),
        (
            json!({ "memory": 2147483648_i64 }),
            "memory: must be between 1 and 1Gi",
        ),
        (
            json!({ "tier": "Large" }),
            "tier: must be one of the options",
        ),
        (
            json!({ "greeting": true }),
            "greeting: a boolean is given for a param of kind text",
        ),
        (
            json!({ "enabled": 1 }),
            "enabled: an integer is given for a param of kind boolean",
        ),
        (json!({ "ttl": "30s" }), "ttl: must be at least 1m"),
        (
            json!({ "ttl": "90500ms" }),
            "ttl: must be a whole number of seconds",
        ),
        (json!({ "ttl": "90" }), "ttl: \"90\" is not a duration"),
        (
            json!({ "ttl": 90 }),
            "ttl: an integer is given for a param of kind duration",
        ),
        (
            json!({ "unknown": 1 }),
            "unknown: a boolean or integer is given for a parameter the definition does not declare",
        ),
    ] {
        let (code, message) = oi
            .call(
                "/apps/params/set",
                json!({ "app": "demo", "params": params }),
            )
            .unwrap_err();
        assert_eq!(code, "validation_failed", "{params}: {message}");
        assert!(message.contains(reason), "{params}: {message}");
    }
    assert_eq!(stored_values(&oi), vec![]);

    // A string for a parameter the definition does not declare is stored.
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "unknown": "kept" } }),
    )
    .unwrap();
    assert_eq!(
        stored_values(&oi),
        vec![("unknown".to_owned(), "kept".to_owned())]
    );
}

// spec: PRM#change-planning
// spec: APPS#update
#[test]
fn a_plan_and_an_update_take_native_values_as_a_change_does() {
    let oi = oi_with_typed_app();
    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_params": { "enabled": 1 } }),
        )
        .unwrap();
    let rejections = plan["rejections"].as_array().unwrap();
    assert_eq!(rejections.len(), 1, "{plan}");
    assert_eq!(rejections[0]["name"], "enabled");

    oi.call(
        "/apps/update",
        json!({ "app": "demo", "script": TYPED_SCRIPT, "params": { "replicas": 2 } }),
    )
    .unwrap();
    assert_eq!(
        stored_values(&oi),
        vec![("replicas".to_owned(), "2".to_owned())]
    );
}

// spec: PARAM#validators
// spec: PRM#change-planning
// spec: WIRE#error-codes
#[test]
fn a_validator_that_runs_away_refuses_the_change_and_is_a_plan_rejection() {
    let oi = TestOi::with_script_limits(runaway_limits());
    oi.call(
        "/apps/create",
        json!({
            "app": "demo",
            "script": r#"
                app.param("pattern").required(false).validate(|v, all| {
                    if v == "spin" { loop {} }
                });
                app.deployment("web").image("docker.io/library/nginx:1.29");
            "#,
        }),
    )
    .unwrap();

    let (code, message) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "pattern": "spin" } }),
        )
        .unwrap_err();
    assert_eq!(code, "evaluation_runaway", "{message}");
    assert_eq!(stored_values(&oi), vec![]);
    assert_eq!(generation_count(&oi), 1);

    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "demo", "proposed_params": { "pattern": "spin" } }),
        )
        .unwrap();
    let rejections = plan["rejections"].as_array().unwrap();
    assert_eq!(rejections.len(), 1, "{plan}");
    assert_eq!(rejections[0]["name"], "pattern");
    assert!(
        rejections[0]["reason"]
            .as_str()
            .unwrap()
            .contains("evaluation time limit"),
        "{plan}"
    );
}

// spec: APPS#unreadable-records
// spec: PRM#parameter-changes
#[test]
fn a_change_is_refused_while_the_app_has_an_unreadable_record() {
    let oi = oi_with_params_app();
    oi.state
        .db
        .call(|db| db.conn.execute("DELETE FROM definition_bundles", []))
        .expect("lose the stored bundle");
    oi.restart_registry();

    let (code, message) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "demo", "params": { "api-key": "hunter2-Gravel-Otter-91" } }),
        )
        .expect_err("the declarations are unknown, so the change is refused");

    assert_eq!(code, "internal", "{message}");
    assert!(message.contains("could not be read"), "{message}");
    // The secret would otherwise land in plain storage, and in the history.
    assert_eq!(stored_values(&oi), vec![]);
    assert_eq!(generation_count(&oi), 1);
}
