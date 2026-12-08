use std::{sync::Arc, time::Duration};

use seedling_protocol::events::OiEvent;
use serde_json::{Value, json};

use crate::{
    oi::test_support::TestOi,
    runtime::canopy::link::testing::{EMPTY_STATUS, FakeCanopy, FakeEnroller, registration},
};

const SERVER: &str = "6f8a2b1c-0000-4000-8000-000000000000";

/// A host that answers the host report with `backup_now`.
fn enrolled_oi(backup_now: &'static str) -> TestOi {
    let oi = TestOi::with_canopy(
        FakeCanopy::answering_requests(move |path, body| {
            if path.starts_with("/status/")
                && serde_json::from_slice::<Value>(body).unwrap()["source"] == "alertd"
            {
                let answer = EMPTY_STATUS.replace(
                    r#""backup_now":[]"#,
                    &format!(r#""backup_now":{backup_now}"#),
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

fn settle(oi: &TestOi) {
    oi.block_on(async { tokio::time::sleep(Duration::from_millis(100)).await });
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
            ]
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
    settle(&oi);

    let started = std::iter::from_fn(|| events.try_recv().ok())
        .find(|e| matches!(e, OiEvent::BackupStarted { .. }))
        .map(|e| serde_json::to_value(e).unwrap())
        .expect("the start is announced");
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
    settle(&oi);
    let status = oi.call("/backups/status", json!({})).unwrap();
    assert_eq!(status["types"][1]["running"], Value::Null);
    assert_eq!(status["types"][1]["last_run"]["outcome"], "success");
    assert_eq!(status["types"][1]["last_run"]["run_id"], run_id);
}

// spec: BKP#starting-a-run
// spec: CNR#report-response
#[test]
fn a_host_report_answer_listing_a_type_starts_a_run_of_it_and_a_stranger_is_ignored() {
    let oi = enrolled_oi(r#"["seedling-logs","tamanu-postgres"]"#);
    let state = Arc::clone(&oi.state);
    oi.block_on(async move {
        let _ = crate::runtime::canopy::report(&state).await;
    });
    settle(&oi);

    let started = oi.backup_runner.started();
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0].backup_type, "seedling-logs");
    let status = oi.call("/backups/status", json!({})).unwrap();
    assert_eq!(status["types"][1]["last_run"]["trigger"], "canopy");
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
    settle(&oi);

    assert!(
        oi.backup_runner.sources().is_empty(),
        "nothing was snapshotted"
    );
    let status = oi.call("/backups/status", json!({})).unwrap();
    let last = &status["types"][0]["last_run"];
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
    let mut entry = crate::oi::audit_entries(Arc::clone(&oi.state));
    let mut events = oi.state.event_tx.subscribe();
    oi.call("/backups/run", json!({ "type": "seedling-logs" }))
        .unwrap();
    settle(&oi);

    let written: Vec<Value> = std::iter::from_fn(|| events.try_recv().ok())
        .filter(|e| {
            matches!(
                e,
                OiEvent::BackupStarted { .. } | OiEvent::BackupEnded { .. }
            )
        })
        .map(|e| entry(&e).expect("the event can be written"))
        .collect();
    assert_eq!(written.len(), 2);
    assert_eq!(written[0]["type"], "BackupStarted");
    assert_eq!(written[1]["type"], "BackupEnded");
    assert_eq!(written[1]["outcome"], "success");
}
