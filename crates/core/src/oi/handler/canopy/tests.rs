use std::sync::Arc;

use seedling_protocol::events::OiEvent;
use serde_json::{Value, json};

use crate::{
    oi::test_support::TestOi,
    runtime::canopy::link::{
        CanopyError,
        testing::{EMPTY_STATUS, FakeCanopy, FakeEnroller, registration},
    },
};

const SERVER: &str = "6f8a2b1c-0000-4000-8000-000000000000";
const OTHER: &str = "7deb2793-0425-427e-8a19-7213946fa9be";

fn oi_enrolling(
    outcomes: impl IntoIterator<
        Item = Result<crate::runtime::canopy::registration::Registration, CanopyError>,
    >,
) -> TestOi {
    TestOi::with_canopy(
        FakeCanopy::answering(|_| Ok((200, EMPTY_STATUS.as_bytes().to_vec()))),
        FakeEnroller::answering(outcomes),
    )
}

fn enrol(oi: &TestOi) -> Result<Value, (String, String)> {
    oi.call(
        "/canopy/enrol",
        json!({ "ticket": "ticket", "passphrase": "pass" }),
    )
}

/// The Canopy events emitted while `f` runs, as their wire objects.
fn canopy_events(oi: &TestOi, f: impl FnOnce()) -> Vec<Value> {
    let mut rx = oi.state.event_tx.subscribe();
    f();
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if matches!(
            event,
            OiEvent::CanopyEnrolled { .. }
                | OiEvent::CanopyUnenrolled { .. }
                | OiEvent::CanopyExported { .. }
        ) {
            let mut value = serde_json::to_value(&event).unwrap();
            let object = value.as_object_mut().unwrap();
            object.remove("timestamp");
            object.remove("actor");
            events.push(value);
        }
    }
    events
}

// spec: CNPM#status
#[test]
fn a_fresh_host_is_not_enrolled() {
    let oi = TestOi::new();
    assert_eq!(
        oi.call("/canopy/status", json!({})).unwrap(),
        json!({
            "state": "not_enrolled",
            "server_id": null,
            "device_id": null,
            "api_url": null,
            "enrolled_at": null,
            "last_contact": null,
            "last_reports": null,
            "applications": [],
        })
    );
}

// spec: CNPM#status
#[test]
fn status_lists_the_apps_relying_on_canopy_by_name() {
    let oi = TestOi::new();
    for (app, script) in [
        ("zeta", "app.canopy_type(\"tamanu-facility\");"),
        ("alpha", "app.canopy_type(\"tamanu-central\");"),
        ("plain", "app.description(\"x\");"),
    ] {
        oi.call("/apps/create", json!({ "app": app, "script": script }))
            .unwrap();
    }
    let status = oi.call("/canopy/status", json!({})).unwrap();
    assert_eq!(
        status["applications"],
        json!([
            { "app": "alpha", "type": "tamanu-central" },
            { "app": "zeta", "type": "tamanu-facility" },
        ])
    );
}

// spec: CNPM#enrolling
// spec: CNPM#status
#[test]
fn enrolling_answers_the_server_and_the_status_describes_the_registration() {
    let oi = oi_enrolling([Ok(registration(SERVER))]);
    let events = canopy_events(&oi, || {
        assert_eq!(enrol(&oi).unwrap(), json!({ "server_id": SERVER }));
    });
    assert_eq!(
        events,
        [json!({ "type": "CanopyEnrolled", "server_id": SERVER, "via": "enrol" })]
    );

    let status = oi.call("/canopy/status", json!({})).unwrap();
    assert_eq!(status["state"], "enrolled");
    assert_eq!(status["server_id"], SERVER);
    assert_eq!(status["device_id"], format!("device-of-{SERVER}"));
    assert_eq!(status["api_url"], "https://canopy.invalid/");
    assert!(status["enrolled_at"].is_string());
    assert!(
        status["last_contact"].is_string(),
        "the enrolment's answer is contact"
    );
    assert_eq!(
        status["last_reports"],
        json!({ "seedling": null, "host": null }),
        "no report has been attempted"
    );
    assert!(
        !status.to_string().contains("PRIVATE KEY"),
        "the device key is never in the status"
    );
}

// spec: CNPM#enrolling
#[test]
fn each_failed_enrolment_has_its_own_code() {
    let oi = oi_enrolling([
        Err(CanopyError::Invalid(
            "the ticket is not valid base64".into(),
        )),
        Err(CanopyError::Refused("register/begin answered 403".into())),
        Err(CanopyError::Unreachable("could not reach Canopy".into())),
    ]);
    for (code, message) in [
        ("requirements_invalid", "base64"),
        ("canopy_refused", "403"),
        ("canopy_unreachable", "could not reach"),
    ] {
        let events = canopy_events(&oi, || {
            let (got, why) = enrol(&oi).unwrap_err();
            assert_eq!(got, code);
            assert!(why.contains(message), "{why}");
        });
        assert!(events.is_empty(), "a refusal emits nothing");
    }
    assert_eq!(
        oi.call("/canopy/status", json!({})).unwrap()["state"],
        "not_enrolled"
    );
}

// spec: CNPM#enrolling
#[test]
fn a_ticket_that_is_not_one_is_requirements_invalid() {
    // The real exchange, which refuses the ticket before any network.
    let oi = TestOi::new();
    let (code, _) = enrol(&oi).unwrap_err();
    assert_eq!(code, "requirements_invalid");
}

// spec: CNPM#unenrolling
#[test]
fn unenrolling_discards_the_registration_and_names_it() {
    let oi = oi_enrolling([Ok(registration(SERVER))]);
    enrol(&oi).unwrap();
    let events = canopy_events(&oi, || {
        assert_eq!(oi.call("/canopy/unenrol", json!({})).unwrap(), json!({}));
    });
    assert_eq!(
        events,
        [json!({ "type": "CanopyUnenrolled", "server_id": SERVER })]
    );
    assert_eq!(
        oi.call("/canopy/status", json!({})).unwrap()["state"],
        "not_enrolled"
    );
}

// spec: CNPM#unenrolling
// spec: CNPM#exporting
#[test]
fn unenrolling_or_exporting_a_host_that_is_not_enrolled_is_not_enrolled() {
    let oi = TestOi::new();
    for method in ["/canopy/unenrol", "/canopy/export"] {
        let (code, _) = oi.call(method, json!({})).unwrap_err();
        assert_eq!(code, "not_enrolled", "{method}");
    }
}

// spec: CNPM#exporting
// spec: CNPM#importing
#[test]
fn an_export_imports_on_another_host() {
    let from = oi_enrolling([Ok(registration(SERVER))]);
    enrol(&from).unwrap();
    let mut exported = Value::Null;
    let events = canopy_events(&from, || {
        exported = from.call("/canopy/export", json!({})).unwrap();
    });
    assert_eq!(
        events,
        [json!({ "type": "CanopyExported", "server_id": SERVER })]
    );
    assert!(exported["export"].is_string());
    assert!(exported["passphrase"].is_string());
    assert_eq!(
        from.call("/canopy/status", json!({})).unwrap()["state"],
        "enrolled",
        "exporting leaves the host enrolled"
    );

    let to = TestOi::new();
    let events = canopy_events(&to, || {
        assert_eq!(
            to.call("/canopy/import", exported.clone()).unwrap(),
            json!({ "server_id": SERVER })
        );
    });
    assert_eq!(
        events,
        [json!({ "type": "CanopyEnrolled", "server_id": SERVER, "via": "import" })]
    );
    let status = to.call("/canopy/status", json!({})).unwrap();
    assert_eq!(status["server_id"], SERVER);
    assert_eq!(status["last_contact"], Value::Null);
}

// spec: CNPM#importing
#[test]
fn an_export_the_passphrase_does_not_open_is_requirements_invalid() {
    let from = oi_enrolling([Ok(registration(SERVER))]);
    enrol(&from).unwrap();
    let exported = from.call("/canopy/export", json!({})).unwrap();

    let to = TestOi::new();
    let (code, _) = to
        .call(
            "/canopy/import",
            json!({ "export": exported["export"], "passphrase": "wrong" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
}

// spec: CNPM#enrolling
#[test]
fn enrolling_over_an_enrolled_host_replaces_its_registration() {
    let oi = oi_enrolling([Ok(registration(SERVER)), Ok(registration(OTHER))]);
    enrol(&oi).unwrap();
    enrol(&oi).unwrap();
    assert_eq!(
        oi.call("/canopy/status", json!({})).unwrap()["server_id"],
        OTHER
    );
}

// spec: CNPM#refusals
#[test]
fn an_unreadable_registration_is_its_own_state_answers_export_with_internal_and_can_be_unenrolled()
{
    let oi = oi_enrolling([Ok(registration(SERVER))]);
    enrol(&oi).unwrap();
    oi.state.db.call(|db| {
        db.conn
            .execute(
                "UPDATE canopy_registration SET device_key_ciphertext = x'00'",
                [],
            )
            .unwrap();
    });
    oi.block_on(oi.state.canopy.reload_for_tests());

    let status = oi.call("/canopy/status", json!({})).unwrap();
    assert_eq!(status["state"], "unreadable");
    assert_eq!(status["server_id"], Value::Null);
    let (code, _) = oi.call("/canopy/export", json!({})).unwrap_err();
    assert_eq!(code, "internal");
    oi.call("/canopy/unenrol", json!({})).unwrap();
    assert_eq!(
        oi.call("/canopy/status", json!({})).unwrap()["state"],
        "not_enrolled"
    );
}

// spec: CNPM#status
#[test]
fn the_status_carries_the_latest_report_of_each_kind() {
    let oi = TestOi::with_canopy(
        FakeCanopy::answering_requests(|_, body| {
            let source = serde_json::from_slice::<Value>(body).unwrap()["source"].clone();
            if source == "alertd" {
                Ok((500, br#"{"title":"database down"}"#.to_vec()))
            } else {
                Ok((200, EMPTY_STATUS.as_bytes().to_vec()))
            }
        }),
        FakeEnroller::answering([Ok(registration(SERVER))]),
    );
    enrol(&oi).unwrap();
    let state = Arc::clone(&oi.state);
    oi.block_on(async move {
        let _ = crate::runtime::canopy::report(&state).await;
    });
    let status = oi.call("/canopy/status", json!({})).unwrap();
    let seedling = &status["last_reports"]["seedling"];
    assert_eq!(seedling["ok"], true, "{status}");
    assert!(seedling["at"].is_string());
    assert!(seedling.get("error").is_none());
    let host = &status["last_reports"]["host"];
    assert_eq!(host["ok"], false, "{status}");
    assert!(host["at"].is_string());
    assert!(host["error"].as_str().unwrap().contains("500"), "{status}");
}
