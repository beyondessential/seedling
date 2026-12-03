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
                },
                {
                    "type": "seedling-logs", "running": null, "last_run": null,
                    "last_success": null, "retry_after": null, "change_pending": null,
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
