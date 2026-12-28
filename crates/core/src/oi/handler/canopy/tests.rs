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
                | OiEvent::CanopyDnsChanged { .. }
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
            { "app": "alpha", "type": "tamanu-central", "key": "alpha" },
            { "app": "zeta", "type": "tamanu-facility", "key": "zeta" },
        ])
    );
}

// spec: CNPM#status
#[test]
fn status_lists_each_canopy_application_of_an_app_with_its_key() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "central", "script": r#"
            app.canopy_type("tamanu-central");
            app.deployment("database").image("docker.io/library/postgres:17").canopy_type("postgres");
        "# }),
    )
    .unwrap();
    let status = oi.call("/canopy/status", json!({})).unwrap();
    assert_eq!(
        status["applications"],
        json!([
            { "app": "central", "type": "tamanu-central", "key": "central" },
            { "app": "central", "type": "postgres", "key": "central/postgres" },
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
        json!({ "seedling": null, "host": null, "sources": {} }),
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

fn typed_shop(oi: &TestOi) {
    oi.call(
        "/apps/create",
        json!({ "app": "shop", "script": r#"
            app.canopy_type("tamanu");
            let web = app.service("web", 80).exported().http();
            web.ingress("shop.example.com", 443).tls(Terminate.Https, Output.Http1);
            app.deployment("web").image("docker.io/library/nginx:1.29").http(80, web.route("/"));
        "# }),
    )
    .unwrap();
    oi.install("shop");
}

// spec: CNPM#dns-status
// spec: CNPM#dns-names
#[test]
fn dns_status_works_while_not_enrolled_and_lists_each_candidate_as_off() {
    let oi = TestOi::new();
    typed_shop(&oi);
    assert_eq!(
        oi.call("/canopy/dns/status", json!({})).unwrap(),
        json!({
            "enabled": false,
            "addresses": [],
            "updated_at": null,
            "names": [{
                "hostname": "shop.example.com",
                "apps": ["shop"],
                "site_ingresses": [],
                "state": "off",
                "held": false,
                "accepted": null,
                "last_attempt": null,
                "next_attempt": null,
            }],
        })
    );
}

// spec: CNPM#changing-dns-settings
#[test]
fn setting_both_members_at_once_emits_one_event_and_a_repeat_emits_none() {
    let oi = TestOi::new();
    let params = json!({ "addresses": ["203.0.113.7", "::ffff:198.51.100.1"], "enabled": true });
    let events = canopy_events(&oi, || {
        let status = oi.call("/canopy/dns/set", params.clone()).unwrap();
        assert_eq!(status["enabled"], true);
        assert_eq!(
            status["addresses"],
            json!([
                { "address": "203.0.113.7", "mismatched": false },
                { "address": "198.51.100.1", "mismatched": false },
            ])
        );
        assert!(status["updated_at"].is_string());
    });
    assert_eq!(
        events,
        [json!({
            "type": "CanopyDnsChanged",
            "enabled": true,
            "addresses": ["203.0.113.7", "198.51.100.1"],
        })]
    );

    let before = oi.call("/canopy/dns/status", json!({})).unwrap()["updated_at"].clone();
    let events = canopy_events(&oi, || {
        oi.call("/canopy/dns/set", params.clone()).unwrap();
    });
    assert!(events.is_empty());
    assert_eq!(
        oi.call("/canopy/dns/status", json!({})).unwrap()["updated_at"],
        before
    );
}

// spec: CNPM#changing-dns-settings
#[test]
fn a_refused_setting_names_each_offending_address_and_changes_nothing() {
    let oi = TestOi::new();
    let (code, message) = oi
        .call(
            "/canopy/dns/set",
            json!({ "addresses": ["127.0.0.1", "nope", "203.0.113.7"], "enabled": true }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("127.0.0.1"), "{message}");
    assert!(message.contains("nope"), "{message}");

    let (code, message) = oi
        .call("/canopy/dns/set", json!({ "enabled": true }))
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("needs at least one address"), "{message}");
    assert_eq!(
        oi.call("/canopy/dns/status", json!({})).unwrap()["enabled"],
        false
    );
}

// spec: CNPM#retrying-a-dns-name
#[test]
fn retrying_clears_the_wait_and_an_unknown_hostname_is_not_found() {
    let oi = TestOi::new();
    typed_shop(&oi);
    // Headed for publishing, so a refused registration's wait holds it back.
    oi.call(
        "/canopy/dns/set",
        json!({ "addresses": ["203.0.113.7"], "enabled": true }),
    )
    .unwrap();
    oi.state
        .db
        .call(|db| {
            crate::runtime::canopy::dns::store::record_answer(
                db,
                "shop.example.com",
                &crate::runtime::canopy::dns::store::Answered::Refused {
                    withdrawal: false,
                    reason: "no".into(),
                    ends_accepted: false,
                },
                jiff::Timestamp::now().as_second(),
            )
        })
        .unwrap();
    let names = &oi.call("/canopy/dns/status", json!({})).unwrap()["names"];
    assert!(names[0]["next_attempt"].is_string());

    let status = oi
        .call(
            "/canopy/dns/retry",
            json!({ "hostname": "Shop.Example.com" }),
        )
        .unwrap();
    assert!(status["names"][0]["next_attempt"].is_null());

    let (code, message) = oi
        .call(
            "/canopy/dns/retry",
            json!({ "hostname": "other.example.com" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
    assert!(message.starts_with("other.example.com "), "{message}");

    let (code, message) = oi
        .call(
            "/canopy/dns/retry",
            json!({ "hostname": "\u{1b}]2;x\u{7}" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
    assert!(!message.contains('\u{1b}'), "{message}");
}

/// A host whose public IPv4 and local addresses are known.
struct Addressed;

impl crate::system::host_report::HostSource for Addressed {
    fn check(
        &self,
        check: crate::system::host_report::HostCheck,
    ) -> futures_util::future::BoxFuture<'static, crate::system::host_report::Check> {
        crate::system::stub::StubHostSource.check(check)
    }

    fn btrfs(
        &self,
    ) -> futures_util::future::BoxFuture<
        'static,
        Result<
            Vec<crate::system::host_report::btrfs::Filesystem>,
            crate::system::host_report::Check,
        >,
    > {
        crate::system::stub::StubHostSource.btrfs()
    }

    fn machine_facts(
        &self,
    ) -> futures_util::future::BoxFuture<'static, seedling_protocol::host::HostFacts> {
        crate::system::stub::StubHostSource.machine_facts()
    }

    fn munin(&self) -> futures_util::future::BoxFuture<'static, Result<bool, String>> {
        crate::system::stub::StubHostSource.munin()
    }

    fn local_addresses(
        &self,
    ) -> futures_util::future::BoxFuture<'static, Result<Vec<std::net::IpAddr>, String>> {
        Box::pin(async { Ok(vec!["192.168.1.10".parse().unwrap()]) })
    }

    fn public_ipv4(
        &self,
    ) -> futures_util::future::BoxFuture<'static, Result<std::net::Ipv4Addr, String>> {
        Box::pin(async { Ok("203.0.113.7".parse().unwrap()) })
    }

    fn public_ipv6(
        &self,
    ) -> futures_util::future::BoxFuture<'static, Result<std::net::Ipv6Addr, String>> {
        crate::system::stub::StubHostSource.public_ipv6()
    }
}

// spec: CNPM#dns-address-suggestions
#[test]
fn suggestions_offer_the_public_and_local_addresses_and_change_nothing() {
    let oi = TestOi::with_host_source(Arc::new(Addressed));
    let suggested = oi.call("/canopy/dns/suggest", json!({})).unwrap();
    assert_eq!(suggested["public"], json!(["203.0.113.7"]));
    assert_eq!(suggested["local"], json!(["192.168.1.10"]));
    assert_eq!(
        oi.call("/canopy/dns/status", json!({})).unwrap()["addresses"],
        json!([])
    );
}
