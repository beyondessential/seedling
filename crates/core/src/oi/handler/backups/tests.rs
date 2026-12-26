use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use seedling_protocol::events::{OiEvent, PublishedEvent};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::TryRecvError;

use crate::{
    oi::test_support::TestOi,
    runtime::canopy::link::testing::{EMPTY_STATUS, FakeCanopy, FakeEnroller, registration},
};

const SERVER: &str = "6f8a2b1c-0000-4000-8000-000000000000";

/// A host whose Canopy answers the host report with `sources` to back up now.
fn enrolled_oi(sources: &'static str) -> TestOi {
    let oi = TestOi::with_canopy(
        FakeCanopy::answering_requests(move |path, body| {
            if path.starts_with("/status/")
                && serde_json::from_slice::<Value>(body).unwrap()["source"] == "alertd"
            {
                let answer = EMPTY_STATUS.replace(
                    r#""backup_sources_now":[]"#,
                    &format!(r#""backup_sources_now":{sources}"#),
                );
                return Ok((200, answer.into_bytes()));
            }
            Ok((200, EMPTY_STATUS.as_bytes().to_vec()))
        }),
        FakeEnroller::answering([Ok(registration(SERVER))]),
    );
    oi.call("/canopy/enrol", json!({ "ticket": "t", "passphrase": "p" }))
        .unwrap();
    oi
}

/// Long enough for a run to finish on a loaded CI runner.
const DEADLINE: Duration = Duration::from_secs(30);

/// Poll `check` until it gives a value, panicking with `what` and the last
/// thing `check` saw once [`DEADLINE`] passes.
fn wait_for<T>(oi: &TestOi, what: &str, mut check: impl FnMut() -> Result<T, String>) -> T {
    let deadline = Instant::now() + DEADLINE;
    loop {
        match check() {
            Ok(value) => return value,
            Err(seen) if Instant::now() >= deadline => {
                panic!("timed out waiting for {what}; last saw {seen}")
            }
            Err(_) => oi.block_on(async { tokio::time::sleep(Duration::from_millis(10)).await }),
        }
    }
}

/// The events `events` receives, gathered until `done` holds of them.
fn events_until(
    oi: &TestOi,
    events: &mut seedling_protocol::events::EventReceiver,
    what: &str,
    done: impl Fn(&[OiEvent]) -> bool,
) -> Vec<OiEvent> {
    let mut seen = Vec::new();
    wait_for(oi, what, || {
        loop {
            match events.try_recv() {
                Ok(event) => seen.push(event),
                Err(TryRecvError::Empty) => break,
                Err(e) => panic!("the event channel failed: {e}"),
            }
        }
        if done(&seen) {
            Ok(std::mem::take(&mut seen))
        } else {
            Err(format!("{seen:?}"))
        }
    })
}

/// The status of the `seedling-logs` backup type.
fn logs_status(oi: &TestOi) -> Value {
    oi.call("/backups/status", json!({})).unwrap()["types"][1].take()
}

// spec: BKPM#status
#[test]
fn the_status_lists_both_types_ordered_with_a_change_pending_for_the_configuration_alone() {
    let oi = TestOi::new();
    let status = oi.call("/backups/status", json!({})).unwrap();
    assert_eq!(
        status,
        json!({
            "types": [
                {
                    "type": "seedling-config", "running": null, "last_run": null,
                    "last_success": null, "retry_after": null, "change_pending": true,
                    "staging": null,
                },
                {
                    "type": "seedling-logs", "running": null, "last_run": null,
                    "last_success": null, "retry_after": null, "change_pending": null,
                    "staging": { "oldest_entry": null, "bytes": 0, "error": null },
                },
            ],
            "apps": [],
        })
    );
}

// spec: BKPM#running-a-backup
#[test]
fn a_run_is_refused_for_an_unknown_type_and_while_the_host_is_not_enrolled() {
    let oi = TestOi::new();
    let (code, message) = oi
        .call("/backups/run", json!({ "type": "tamanu-postgres" }))
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("tamanu-postgres"), "{message}");

    let (code, _) = oi
        .call("/backups/run", json!({ "type": "seedling-logs" }))
        .unwrap_err();
    assert_eq!(code, "not_enrolled");
    assert!(oi.backup_runner.started().is_empty());
}

// spec: BKPM#running-a-backup
// spec: BKPM#run-events
#[test]
fn a_run_answers_its_identifier_before_it_ends_and_emits_its_start() {
    let oi = enrolled_oi("[]");
    oi.backup_runner.holding();
    let mut events = oi.state.event_tx.subscribe();

    let result = oi
        .call("/backups/run", json!({ "type": "seedling-logs" }))
        .unwrap();
    let run_id = result["run_id"].as_str().unwrap().to_owned();

    let started = events_until(&oi, &mut events, "the start to be announced", |seen| {
        seen.iter()
            .any(|e| matches!(e, OiEvent::BackupStarted { .. }))
    })
    .into_iter()
    .find(|e| matches!(e, OiEvent::BackupStarted { .. }))
    .map(|e| serde_json::to_value(e).unwrap())
    .unwrap();
    assert_eq!(started["backup_type"], "seedling-logs");
    assert_eq!(started["run_id"], run_id);
    assert_eq!(started["trigger"], "operator");
    assert_eq!(started["actor"]["id"], "test-suite");

    let status = oi.call("/backups/status", json!({})).unwrap();
    assert_eq!(status["types"][1]["running"]["run_id"], run_id);
    assert_eq!(status["types"][1]["running"]["trigger"], "operator");
    assert_eq!(
        status["types"][1]["running"]["progress"],
        json!({ "bytes_uploaded": null, "bytes_estimated": null })
    );

    let (code, message) = oi
        .call("/backups/run", json!({ "type": "seedling-logs" }))
        .unwrap_err();
    assert_eq!(code, "operation_in_progress");
    assert!(message.contains(&run_id), "{message}");

    oi.backup_runner.release();
    let status = wait_for(&oi, "the run to end", || {
        let status = logs_status(&oi);
        if status["last_run"]["run_id"] == run_id && status["running"].is_null() {
            Ok(status)
        } else {
            Err(status.to_string())
        }
    });
    assert_eq!(status["last_run"]["outcome"], "success");
}

// spec: BKP#starting-a-run
// spec: CNR#report-response
#[test]
fn a_host_report_answer_listing_a_type_starts_a_run_of_it_and_a_stranger_is_ignored() {
    let oi = enrolled_oi(
        r#"[{"type":"seedling-logs"},{"type":"tamanu-postgres"},{"type":"media","instance":"nobody"}]"#,
    );
    let state = Arc::clone(&oi.state);
    oi.block_on(async move {
        let _ = crate::runtime::canopy::report(&state).await;
    });

    let status = wait_for(&oi, "the run to end", || {
        let status = logs_status(&oi);
        if status["last_run"].is_null() {
            Err(status.to_string())
        } else {
            Ok(status)
        }
    });
    assert_eq!(status["last_run"]["trigger"], "canopy");
    let started = oi.backup_runner.started();
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0].source.backup_type(), "seedling-logs");
}

// spec: BKP#configuration-consistency
// spec: BKP#failure-fault
#[test]
fn a_secret_that_cannot_be_decrypted_fails_the_run_before_anything_is_uploaded_and_the_fault_names_it()
 {
    use crate::oi::test_support::PARAMS_SCRIPT;
    let oi = enrolled_oi("[]");
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": PARAMS_SCRIPT }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "demo", "params": { "api-key": "Hoiho-Quarry-35" } }),
    )
    .unwrap();
    oi.state
        .db
        .call(|db| {
            db.conn
                .execute("UPDATE secret_params SET ciphertext = x'00010203'", [])
        })
        .unwrap();

    oi.call("/backups/run", json!({ "type": "seedling-config" }))
        .unwrap();

    let last = wait_for(&oi, "the run to end", || {
        let mut status = oi.call("/backups/status", json!({})).unwrap();
        let last = status["types"][0]["last_run"].take();
        if last.is_null() {
            Err(status.to_string())
        } else {
            Ok(last)
        }
    });
    assert!(
        oi.backup_runner.sources().is_empty(),
        "nothing was snapshotted"
    );
    assert_eq!(last["outcome"], "failure");
    let error = last["error"].as_str().unwrap();
    assert!(
        error.contains("demo") && error.contains("api-key"),
        "{error}"
    );

    let faults = oi.call("/faults/list", json!({})).unwrap();
    let filed = faults
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["kind"] == "backup_failed")
        .unwrap_or_else(|| panic!("no backup_failed fault in {faults}"));
    assert_eq!(filed["app"], "seedling");
    assert!(filed["description"].as_str().unwrap().contains("api-key"));
}

// spec: BKPM#run-events
// spec: AUD#entries
#[test]
fn the_backup_events_are_written_to_the_audit_log() {
    let oi = enrolled_oi("[]");
    let mut entry = crate::oi::event_entries(Arc::clone(&oi.state));
    let mut events = oi.state.event_tx.subscribe();
    oi.call("/backups/run", json!({ "type": "seedling-logs" }))
        .unwrap();

    let written: Vec<Value> = events_until(&oi, &mut events, "the run to end", |seen| {
        seen.iter()
            .any(|e| matches!(e, OiEvent::BackupEnded { .. }))
    })
    .into_iter()
    .filter(|e| {
        matches!(
            e,
            OiEvent::BackupStarted { .. } | OiEvent::BackupEnded { .. }
        )
    })
    .map(|event| {
        let published = PublishedEvent { event_id: 1, event };
        entry(&published).expect("the event can be written")
    })
    .collect();
    assert_eq!(written.len(), 2);
    assert_eq!(written[0]["type"], "BackupStarted");
    assert_eq!(written[1]["type"], "BackupEnded");
    assert_eq!(written[1]["outcome"], "success");
}

// spec: BKP#starting-a-run
#[test]
fn a_type_listed_only_as_a_type_to_back_up_now_is_not_run() {
    let oi = TestOi::with_canopy(
        FakeCanopy::answering_requests(|_, _| {
            let answer =
                EMPTY_STATUS.replace(r#""backup_now":[]"#, r#""backup_now":["seedling-logs"]"#);
            Ok((200, answer.into_bytes()))
        }),
        FakeEnroller::answering([Ok(registration(SERVER))]),
    );
    oi.call("/canopy/enrol", json!({ "ticket": "t", "passphrase": "p" }))
        .unwrap();
    let state = Arc::clone(&oi.state);
    oi.block_on(async move { crate::runtime::canopy::report(&state).await });
    assert!(oi.backup_runner.started().is_empty());
}

const BACKED_UP: &str = r#"
    let data = app.volume("data");
    app.backup("media").volume(data).volume(app.external_volume("shared"));
"#;

// spec: BKPM#status
// spec: BKPM#running-a-backup
// spec: APPS#description
#[test]
fn an_installed_apps_backup_is_described_listed_and_run_by_its_app() {
    let oi = enrolled_oi("[]");
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": BACKED_UP }),
    )
    .unwrap();
    let described = oi.call("/apps/show", json!({ "app": "demo" })).unwrap();
    assert_eq!(
        described["backups"],
        json!([{ "type": "media", "volumes": ["data"], "external_volumes": ["shared"] }])
    );
    let run = |params: Value| oi.call("/backups/run", params);
    let media = json!({ "app": "demo", "type": "media" });
    let (code, _) = run(media.clone()).unwrap_err();
    assert_eq!(code, "requirements_invalid", "it is not installed");

    oi.install("demo");
    let status = oi.call("/backups/status", json!({})).unwrap();
    assert_eq!(
        status["apps"],
        json!([{
            "app": "demo", "type": "media", "running": null, "last_run": null,
            "last_success": null, "retry_after": null,
        }])
    );

    let (code, _) = run(json!({ "app": "ghost", "type": "media" })).unwrap_err();
    assert_eq!(code, "not_found");
    let (code, message) = run(json!({ "app": "demo", "type": "other" })).unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("other"), "{message}");
    let (code, _) = run(json!({ "type": "media" })).unwrap_err();
    assert_eq!(code, "requirements_invalid", "it is not an own type");

    let run_id = run(media).unwrap()["run_id"].clone();
    let last = wait_for(&oi, "the run to end", || {
        let last = oi.call("/backups/status", json!({})).unwrap()["apps"][0]["last_run"].take();
        if last.is_null() {
            Err(last.to_string())
        } else {
            Ok(last)
        }
    });
    assert_eq!(last["run_id"], run_id);
    assert_eq!(last["outcome"], "failure");
    let error = last["error"].as_str().unwrap();
    assert!(error.contains("shared"), "{error}");
}

// spec: BKP#app-backups
// spec: BKP#runs-outliving-their-app-backup
#[test]
fn a_definition_that_does_not_evaluate_keeps_the_backups_and_deregistering_drops_them() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "demo", "script": BACKED_UP }),
    )
    .unwrap();
    let declaring = || {
        oi.state
            .db
            .call(|db| crate::runtime::backups::declared::declaring_apps(db).unwrap())
            .len()
    };
    assert_eq!(declaring(), 1);
    {
        let registry = oi.state.registry.read();
        let entry = registry.get("demo").unwrap();
        let app = &entry.app;
        app.def.rcu(|d| {
            let mut d = (**d).clone();
            d.backups.clear();
            d
        });
    }
    {
        let mut registry = oi.state.registry.write();
        let entry = registry.get_mut("demo").unwrap();
        entry.script_error = Some((
            crate::runtime::apps::ScriptError::failed("broken".to_owned()),
            jiff::Timestamp::now(),
        ));
        crate::oi::handler::apps::sync_fault_state(&oi.state.db, entry);
    }
    assert_eq!(declaring(), 1);
    oi.call("/apps/remove", json!({ "app": "demo" })).unwrap();
    assert_eq!(declaring(), 0);
}
