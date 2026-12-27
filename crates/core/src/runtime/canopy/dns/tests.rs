use std::collections::VecDeque;

use parking_lot::Mutex;
use serde_json::{Value, json};

use super::{
    relay::{Registered, RelayFailure},
    store::{Accepted, Failing},
    *,
};
use crate::{
    oi::test_support::TestOi,
    runtime::canopy::link::testing::{EMPTY_STATUS, FakeCanopy, FakeEnroller, registration},
};

const SERVER: &str = "6f8a2b1c-0000-4000-8000-000000000000";

/// A script for `app` declaring each of `hostnames`, typed `canopy_type` when
/// it is given.
fn script(canopy_type: Option<&str>, hostnames: &[&str]) -> String {
    let mut s = String::new();
    if let Some(t) = canopy_type {
        s.push_str(&format!("app.canopy_type(\"{t}\");\n"));
    }
    s.push_str("let web = app.service(\"web\", 80).exported().http();\n");
    for h in hostnames {
        s.push_str(&format!(
            "web.ingress(\"{h}\", 443).tls(Terminate.Https, Output.Http1);\n"
        ));
    }
    s.push_str("app.deployment(\"web\").image(\"docker.io/library/nginx:1.29\").http(80, web.route(\"/\"));\n");
    s
}

fn install(oi: &TestOi, app: &str, script: &str) {
    oi.call("/apps/create", json!({ "app": app, "script": script }))
        .unwrap();
    oi.install(app);
}

fn publish(oi: &TestOi, enabled: bool, addresses: &[&str]) {
    let addresses: Vec<String> = addresses.iter().map(|a| (*a).to_owned()).collect();
    oi.state
        .db
        .call(move |db| {
            store::change_settings(db, Some(enabled), Some(&addresses), jiff::Timestamp::now())
        })
        .unwrap()
        .unwrap();
}

fn names(oi: &TestOi) -> BTreeMap<String, NameRecord> {
    oi.state.db.call(store::load_names).unwrap()
}

fn dns_faults(oi: &TestOi) -> Vec<(String, String, String)> {
    oi.state.db.call(|db| {
        faults::list_active_faults(db, None)
            .unwrap()
            .into_iter()
            .filter(|f| f.kind == FAULT_KIND)
            .map(|f| (f.app.as_str().to_owned(), f.subject, f.description))
            .collect()
    })
}

type Sent = (String, Vec<String>, Option<String>);

/// A relay that answers from a queue, accepting as published once it runs
/// out, and keeps what it was sent.
#[derive(Default)]
struct FakeRelay {
    answers: Mutex<VecDeque<Result<Registered, RelayFailure>>>,
    sent: Mutex<Vec<Sent>>,
}

impl FakeRelay {
    fn answering(answers: impl IntoIterator<Item = Result<Registered, RelayFailure>>) -> Self {
        Self {
            answers: Mutex::new(answers.into_iter().collect()),
            sent: Mutex::default(),
        }
    }

    fn sent(&self) -> Vec<Sent> {
        std::mem::take(&mut *self.sent.lock())
    }
}

impl NameRelay for FakeRelay {
    async fn register(
        &self,
        name: &str,
        addresses: &[IpAddr],
        app_type: Option<&str>,
    ) -> Result<Registered, RelayFailure> {
        self.sent.lock().push((
            name.to_owned(),
            addresses.iter().map(ToString::to_string).collect(),
            app_type.map(str::to_owned),
        ));
        self.answers
            .lock()
            .pop_front()
            .unwrap_or(Ok(Registered { published: true }))
    }
}

fn run(oi: &TestOi, relay: &FakeRelay) -> usize {
    let state = Arc::clone(&oi.state);
    oi.block_on(async move {
        let mut budget = Budget::new();
        run_with(&state, relay, &mut budget).await;
        budget.asked
    })
}

fn refusal(status: u16, cause: &str) -> Result<Registered, RelayFailure> {
    Err(RelayFailure::Status {
        status,
        body: format!(r#"{{"type":"/errors/{cause}","detail":"because {cause}"}}"#),
    })
}

fn sent(name: &str, addresses: &[&str], app_type: Option<&str>) -> Sent {
    (
        name.to_owned(),
        addresses.iter().map(|a| (*a).to_owned()).collect(),
        app_type.map(str::to_owned),
    )
}

// spec: CDNS#publishing
// spec: CDNS#requests
#[test]
fn a_candidate_is_registered_once_and_then_left_until_due() {
    let oi = TestOi::new();
    install(
        &oi,
        "shop",
        &script(Some("tamanu"), &["shop.example.com", "shop.local"]),
    );
    publish(&oi, true, &["203.0.113.7"]);
    let relay = FakeRelay::default();

    run(&oi, &relay);
    assert_eq!(
        relay.sent(),
        [sent("shop.example.com", &["203.0.113.7"], Some("tamanu"))],
        "the internal name is not a candidate"
    );
    let accepted = names(&oi)["shop.example.com"].accepted.clone().unwrap();
    assert!(accepted.published);
    assert_eq!(accepted.app_type.as_deref(), Some("tamanu"));

    assert_eq!(run(&oi, &relay), 0);
    assert!(relay.sent().is_empty());
}

// spec: CDNS#publishing
#[test]
fn nothing_is_registered_while_publishing_is_off() {
    let oi = TestOi::new();
    install(&oi, "shop", &script(Some("tamanu"), &["shop.example.com"]));
    let relay = FakeRelay::default();
    assert_eq!(run(&oi, &relay), 0);

    install(&oi, "plain", &script(None, &["plain.example.com"]));
    publish(&oi, true, &["203.0.113.7"]);
    run(&oi, &relay);
    let hostnames: Vec<String> = relay.sent().into_iter().map(|s| s.0).collect();
    assert_eq!(
        hostnames,
        ["shop.example.com"],
        "an app without a type relies not on Canopy"
    );
}

// spec: CDNS#withdrawing
#[test]
fn turning_publishing_off_withdraws_every_held_name_under_its_type() {
    let oi = TestOi::new();
    install(&oi, "shop", &script(Some("tamanu"), &["shop.example.com"]));
    publish(&oi, true, &["203.0.113.7"]);
    let relay = FakeRelay::default();
    run(&oi, &relay);
    relay.sent();

    publish(&oi, false, &["203.0.113.7"]);
    run(&oi, &relay);
    assert_eq!(
        relay.sent(),
        [sent("shop.example.com", &[], Some("tamanu"))]
    );
    assert!(!names(&oi)["shop.example.com"].held());
    assert_eq!(run(&oi, &relay), 0, "nothing is left to withdraw");
}

// spec: CDNS#withdrawing
#[test]
fn a_name_an_app_stops_declaring_is_withdrawn() {
    let oi = TestOi::new();
    install(
        &oi,
        "shop",
        &script(Some("tamanu"), &["shop.example.com", "blog.example.com"]),
    );
    publish(&oi, true, &["203.0.113.7"]);
    let relay = FakeRelay::default();
    run(&oi, &relay);
    relay.sent();

    oi.call(
        "/apps/update",
        json!({ "app": "shop", "script": script(Some("tamanu"), &["shop.example.com"]) }),
    )
    .unwrap();
    run(&oi, &relay);
    assert_eq!(
        relay.sent(),
        [sent("blog.example.com", &[], Some("tamanu"))]
    );
}

// spec: CDNS#withdrawing
#[test]
fn nothing_is_withdrawn_while_a_registered_app_cannot_be_read() {
    let oi = TestOi::new();
    install(&oi, "shop", &script(Some("tamanu"), &["shop.example.com"]));
    publish(&oi, true, &["203.0.113.7"]);
    let relay = FakeRelay::default();
    run(&oi, &relay);
    relay.sent();

    // An app the registry could not load, and one that no longer declares the
    // name: the name may be the unloaded app's, so it stays.
    oi.state.registry.write().deregister("shop");
    run(&oi, &relay);
    assert!(relay.sent().is_empty());
    assert!(names(&oi)["shop.example.com"].held());
}

// spec: CDNS#withdrawing
#[test]
fn a_type_change_withdraws_then_registers_under_the_new_type() {
    let oi = TestOi::new();
    install(&oi, "shop", &script(Some("tamanu"), &["shop.example.com"]));
    publish(&oi, true, &["203.0.113.7"]);
    let relay = FakeRelay::default();
    run(&oi, &relay);
    relay.sent();

    oi.call(
        "/apps/update",
        json!({ "app": "shop", "script": script(Some("tupaia"), &["shop.example.com"]) }),
    )
    .unwrap();
    run(&oi, &relay);
    assert_eq!(
        relay.sent(),
        [sent("shop.example.com", &[], Some("tamanu"))]
    );
    run(&oi, &relay);
    assert_eq!(
        relay.sent(),
        [sent("shop.example.com", &["203.0.113.7"], Some("tupaia"))]
    );
}

// spec: CDNS#answers
#[test]
fn a_denial_ends_the_accepted_name_waits_an_hour_and_files_nothing() {
    let oi = TestOi::new();
    install(&oi, "shop", &script(Some("tamanu"), &["shop.example.com"]));
    publish(&oi, true, &["203.0.113.7"]);
    let relay = FakeRelay::default();
    run(&oi, &relay);

    publish(&oi, true, &["198.51.100.1"]);
    *relay.answers.lock() = [refusal(403, "dns-name-denied")].into();
    run(&oi, &relay);
    let record = &names(&oi)["shop.example.com"];
    assert!(record.accepted.is_none());
    let last = record.last.clone().unwrap();
    assert_eq!(last.outcome, store::Outcome::Refused);
    assert_eq!(last.reason.as_deref(), Some("because dns-name-denied"));
    assert!(record.wait.is_some());

    relay.sent();
    assert_eq!(run(&oi, &relay), 0, "the wait holds the next registration");
    oi.block_on(async { sync_faults(&oi.state) });
    assert!(dns_faults(&oi).is_empty());

    // An operator retry lets it through at once.
    oi.state
        .db
        .call(|db| store::clear_wait(db, "shop.example.com"))
        .unwrap();
    assert_eq!(run(&oi, &relay), 1);
}

// spec: CDNS#records
#[test]
fn a_registration_whose_answer_is_lost_is_withdrawn_as_if_accepted() {
    let oi = TestOi::new();
    install(&oi, "shop", &script(Some("tamanu"), &["shop.example.com"]));
    publish(&oi, true, &["203.0.113.7"]);
    let relay = FakeRelay::answering([Err(RelayFailure::Contact("timed out".into()))]);
    run(&oi, &relay);
    assert!(names(&oi)["shop.example.com"].held());

    publish(&oi, false, &["203.0.113.7"]);
    relay.sent();
    run(&oi, &relay);
    assert_eq!(
        relay.sent(),
        [sent("shop.example.com", &[], Some("tamanu"))]
    );
}

// spec: CDNS#failure-fault
#[test]
fn a_day_of_errors_files_the_fault_against_the_app_until_canopy_accepts() {
    let oi = TestOi::new();
    install(&oi, "shop", &script(Some("tamanu"), &["shop.example.com"]));
    publish(&oi, true, &["203.0.113.7"]);
    oi.block_on(
        oi.state
            .canopy
            .import_registration_for_tests(registration(SERVER)),
    );
    let now = jiff::Timestamp::now().as_second();
    oi.state
        .db
        .call(move |db| {
            store::record_answer(
                db,
                "shop.example.com",
                &Answered::Unavailable {
                    withdrawal: false,
                    reason: "first".into(),
                    contact: false,
                },
                now - FAILING_SECS + 60,
            )?;
            store::record_answer(
                db,
                "shop.example.com",
                &Answered::Unavailable {
                    withdrawal: false,
                    reason: "Canopy answered 500: database down".into(),
                    contact: false,
                },
                now,
            )
        })
        .unwrap();
    oi.block_on(async { sync_faults(&oi.state) });
    assert!(dns_faults(&oi).is_empty(), "not yet a day");

    oi.state
        .db
        .call(move |db| {
            store::record_answer(
                db,
                "shop.example.com",
                &Answered::Unavailable {
                    withdrawal: false,
                    reason: "Canopy answered 502: gateway".into(),
                    contact: false,
                },
                now + 60,
            )
        })
        .unwrap();
    oi.block_on(async { sync_faults(&oi.state) });
    let filed = dns_faults(&oi);
    assert_eq!(filed.len(), 1);
    assert_eq!(filed[0].0, "shop");
    assert_eq!(filed[0].1, "shop.example.com");
    assert!(filed[0].2.contains("502: gateway"), "{}", filed[0].2);

    let relay = FakeRelay::default();
    run(&oi, &relay);
    oi.block_on(async { sync_faults(&oi.state) });
    assert!(
        dns_faults(&oi).is_empty(),
        "an accepted registration clears it"
    );
}

// spec: CDNS#failure-fault
// spec: FLT#ingress-and-service-faults
#[test]
fn the_fault_clears_once_no_request_is_left_to_make() {
    let oi = TestOi::new();
    publish(&oi, true, &["203.0.113.7"]);
    oi.block_on(
        oi.state
            .canopy
            .import_registration_for_tests(registration(SERVER)),
    );
    let now = jiff::Timestamp::now().as_second();
    let failing = NameRecord {
        accepted: Some(Accepted {
            addresses: vec!["203.0.113.7".parse().unwrap()],
            app_type: None,
            at: now - 10,
            published: true,
        }),
        failing: Some(Failing {
            since: now - FAILING_SECS - 10,
            latest: now,
            reason: "down".into(),
        }),
        ..NameRecord::default()
    };
    assert_eq!(failing.failing.as_ref().unwrap().latest, now);
    oi.state
        .db
        .call(move |db| {
            store::record_answer(
                db,
                "gone.example.com",
                &Answered::Registered {
                    addresses: vec!["203.0.113.7".parse().unwrap()],
                    app_type: None,
                    published: true,
                },
                now - 10,
            )?;
            for at in [now - FAILING_SECS - 10, now] {
                store::record_answer(
                    db,
                    "gone.example.com",
                    &Answered::Unavailable {
                        withdrawal: true,
                        reason: "down".into(),
                        contact: false,
                    },
                    at,
                )?;
            }
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();
    oi.block_on(async { sync_faults(&oi.state) });
    assert_eq!(
        dns_faults(&oi)
            .iter()
            .map(|f| f.0.as_str())
            .collect::<Vec<_>>(),
        ["_system"],
        "no app declares the name it is withdrawing"
    );

    oi.state
        .db
        .call(|db| {
            db.conn.execute(
                "UPDATE canopy_dns_names SET accepted_addresses = NULL, accepted_type = NULL,
                 accepted_at = NULL, published = NULL",
                [],
            )
        })
        .unwrap();
    oi.block_on(async { sync_faults(&oi.state) });
    assert!(dns_faults(&oi).is_empty());
}

// spec: CDNS#schedule
#[test]
fn a_tick_asks_at_most_eight_and_the_next_resumes_after_the_last() {
    let oi = TestOi::new();
    let hostnames: Vec<String> = (0..10).map(|i| format!("h{i}.example.com")).collect();
    let refs: Vec<&str> = hostnames.iter().map(String::as_str).collect();
    install(&oi, "shop", &script(Some("tamanu"), &refs));
    publish(&oi, true, &["203.0.113.7"]);
    let relay =
        FakeRelay::answering((0..20).map(|_| Err(RelayFailure::Contact("timed out".into()))));

    assert_eq!(run(&oi, &relay), 8);
    let first: Vec<String> = relay.sent().into_iter().map(|s| s.0).collect();
    assert_eq!(first, hostnames[..8]);
    run(&oi, &relay);
    let second: Vec<String> = relay.sent().into_iter().map(|s| s.0).collect();
    assert_eq!(second[..2], hostnames[8..]);
    assert_eq!(second[2], hostnames[0]);
}

// spec: CDNS#registration-changes
#[test]
fn deregistering_discards_the_records_and_keeps_the_settings() {
    let oi = TestOi::new();
    install(&oi, "shop", &script(Some("tamanu"), &["shop.example.com"]));
    publish(&oi, true, &["203.0.113.7"]);
    oi.block_on(
        oi.state
            .canopy
            .import_registration_for_tests(registration(SERVER)),
    );
    run(&oi, &FakeRelay::default());
    assert!(!names(&oi).is_empty());

    oi.block_on(oi.state.canopy.unenrol()).unwrap();
    assert!(names(&oi).is_empty());
    let settings = oi.state.db.call(store::load_settings).unwrap();
    assert!(settings.enabled);
}

/// A host enrolled as [`SERVER`] whose Canopy accepts every report and
/// registration, keeping the registrations' bodies.
fn enrolled() -> (TestOi, Arc<FakeCanopy>) {
    let canopy = FakeCanopy::answering(|path| {
        if path == "/names/register" {
            Ok((
                200,
                br#"{"name":"x","addresses":[],"published_addresses":[],"published":false}"#
                    .to_vec(),
            ))
        } else {
            Ok((200, EMPTY_STATUS.as_bytes().to_vec()))
        }
    });
    let oi = TestOi::with_canopy(Arc::clone(&canopy) as _, FakeEnroller::answering([]));
    oi.block_on(
        oi.state
            .canopy
            .import_registration_for_tests(registration(SERVER)),
    );
    (oi, canopy)
}

// spec: CDNS#requests
// spec: CDNS#schedule
#[test]
fn the_report_tick_sends_the_registration_canopy_documents() {
    let (oi, canopy) = enrolled();
    install(&oi, "shop", &script(Some("tamanu"), &["shop.example.com"]));
    publish(&oi, true, &["203.0.113.7", "2001:db8::7"]);
    let state = Arc::clone(&oi.state);
    oi.block_on(async move { crate::runtime::canopy::report(&state).await });

    let bodies: Vec<Value> = canopy
        .requests()
        .into_iter()
        .filter(|r| r.path == "/names/register")
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    assert_eq!(
        bodies,
        [json!({
            "name": "shop.example.com",
            "addresses": ["203.0.113.7", "2001:db8::7"],
            "application_type": "tamanu",
        })]
    );
    let accepted = names(&oi)["shop.example.com"].accepted.clone().unwrap();
    assert!(!accepted.published);
}

// spec: CDNS#schedule
#[test]
fn no_name_is_registered_on_a_tick_whose_seedling_report_failed() {
    let canopy = FakeCanopy::answering(|_| Ok((500, br#"{"title":"down"}"#.to_vec())));
    let oi = TestOi::with_canopy(Arc::clone(&canopy) as _, FakeEnroller::answering([]));
    oi.block_on(
        oi.state
            .canopy
            .import_registration_for_tests(registration(SERVER)),
    );
    install(&oi, "shop", &script(Some("tamanu"), &["shop.example.com"]));
    publish(&oi, true, &["203.0.113.7"]);
    let state = Arc::clone(&oi.state);
    oi.block_on(async move { crate::runtime::canopy::report(&state).await });
    assert!(
        canopy
            .requests()
            .iter()
            .all(|r| r.path != "/names/register"),
        "no registration without a Seedling report"
    );
}
