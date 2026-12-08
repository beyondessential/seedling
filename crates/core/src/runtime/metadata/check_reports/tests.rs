use std::{
    net::{Ipv6Addr, SocketAddr},
    sync::Arc,
};

use axum::{
    Router,
    body::Body,
    extract::{Request, connect_info::MockConnectInfo},
    http::{StatusCode, header},
    response::Response,
};
use jiff::Timestamp;
use parking_lot::Mutex;
use seedling_protocol::names::{AppName, SessionId};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::*;
use crate::{
    defs::{
        job::{Job, JobDef},
        pod::{Declarations, PodDef},
        resource::{Resource, ResourceKind},
    },
    oi::{
        shells::{ShellSession, StopSignal},
        test_support::TestOi,
    },
    runtime::{
        OperationProgress,
        desired::{DynamicCreator, delete_dynamic_resource, insert_dynamic_resource},
        identity::ResourceInstance,
        metadata::{
            Peer, ServiceState,
            callers::{Callers, Lookup},
            identity_tokens::IdentityTokens,
            service,
            sessions::{Sessions, tests::manual_clock},
        },
    },
};

const FROM: &str = "[fd5e:1:2:301::5]:40000";
const SCRIPT: &str = r#"
    app.canopy_type("tamanu-central");
    app.deployment("web").image("docker.io/library/nginx:1.30").reports_checks();
    app.deployment("worker").image("docker.io/library/nginx:1.30").reports_checks();
    app.deployment("silent").image("docker.io/library/nginx:1.30");
    app.deployment("database").image("docker.io/library/postgres:17").canopy_type("postgres").reports_checks();
"#;

struct FixedCaller(Mutex<Caller>);

impl Callers for FixedCaller {
    type Caller = Caller;

    async fn lookup(&self, _source: Ipv6Addr) -> Lookup<Caller> {
        Lookup::Found(self.0.lock().clone())
    }
}

fn pod(kind: ResourceKind, name: &str, anonymous: bool) -> PodKey {
    PodKey {
        kind,
        name: name.to_owned(),
        anonymous,
    }
}

fn caller(app: &str, pod: PodKey, reports_checks: bool) -> Caller {
    Caller {
        app: Some(AppCaller {
            name: seedling_protocol::names::AppName::new_unchecked(app),
            pod,
            canopy_oidc: None,
            reports_checks,
            canopy_type: Some("tamanu-central".to_owned()),
        }),
    }
}

fn deployment(name: &str) -> PodKey {
    pod(ResourceKind::Deployment, name, false)
}

struct Rig {
    oi: TestOi,
    caller: Arc<FixedCaller>,
    sessions: Sessions,
    now: Arc<Mutex<Timestamp>>,
}

impl Rig {
    fn new() -> Self {
        let oi = TestOi::new();
        oi.call("/apps/create", json!({ "app": "demo", "script": SCRIPT }))
            .expect("register the app");
        let (clock, _) = manual_clock(1_000);
        Self {
            oi,
            caller: Arc::new(FixedCaller(Mutex::new(caller(
                "demo",
                deployment("web"),
                true,
            )))),
            sessions: Sessions::new([9; 32], clock),
            now: Arc::new(Mutex::new("2026-12-08T00:00:00Z".parse().unwrap())),
        }
    }

    fn as_pod(&self, name: &str) {
        *self.caller.0.lock() = caller("demo", deployment(name), true);
    }

    fn as_caller(&self, caller: Caller) {
        *self.caller.0.lock() = caller;
    }

    fn advance(&self, seconds: i64) {
        let mut now = self.now.lock();
        *now = now
            .checked_add(jiff::SignedDuration::from_secs(seconds))
            .unwrap();
    }

    fn service(&self) -> Router {
        let now = Arc::clone(&self.now);
        service(
            ServiceState {
                sessions: self.sessions.clone(),
                callers: Arc::clone(&self.caller),
            },
            IdentityTokens::new(Arc::clone(&self.oi.state.canopy)),
            CheckReports::with_clock(
                self.oi.state.db.clone(),
                Arc::clone(&self.oi.state.registry),
                Arc::clone(&self.oi.state.shells),
                Arc::new(move || *now.lock()),
            ),
        )
        .layer(MockConnectInfo(FROM.parse::<SocketAddr>().unwrap()))
    }

    fn put_raw(&self, body: Vec<u8>) -> Response {
        let token = self
            .sessions
            .mint(&Peer::of(FROM.parse().unwrap()).network, 60);
        let request = Request::builder()
            .method("PUT")
            .uri(CHECKS_PATH)
            .header("metadata-token", token)
            .body(Body::from(body))
            .unwrap();
        self.oi.block_on(self.service().oneshot(request)).unwrap()
    }

    fn put(&self, body: Value) -> (StatusCode, Value) {
        self.answer(self.put_raw(serde_json::to_vec(&body).unwrap()))
    }

    fn answer(&self, response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let content_type = response.headers()[header::CONTENT_TYPE].clone();
        let body = self
            .oi
            .block_on(axum::body::to_bytes(response.into_body(), usize::MAX))
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        if status != StatusCode::OK {
            assert_eq!(content_type, "application/problem+json");
            assert_eq!(body["status"], status.as_u16());
            assert!(body["detail"].as_str().is_some_and(|d| !d.is_empty()));
        }
        (status, body)
    }

    fn refusal(&self, body: Value) -> (StatusCode, String) {
        let (status, body) = self.put(body);
        (status, body["type"].as_str().unwrap_or_default().to_owned())
    }

    /// Discard the expired reports of pods that do not declare check
    /// reports, as the runtime does each time it reports to Canopy.
    fn discard(&self) {
        let declaring = Declaring::held_by_app(&self.oi.state.registry, &self.oi.state.shells);
        let now = *self.now.lock();
        self.oi
            .state
            .db
            .call(move |db| discard_expired_undeclared(db, declaring, now))
            .unwrap();
    }

    /// Put `progress` in the app's operation slot, as a running operation
    /// holds the dynamic jobs it started.
    fn hold(&self, progress: Option<OperationProgress>) {
        *self
            .oi
            .state
            .registry
            .read()
            .get("demo")
            .unwrap()
            .active_progress
            .write() = progress;
    }

    fn stored(&self) -> Vec<store::StoredReport> {
        self.oi
            .state
            .db
            .call(|db| store::list_reports(db, Some("demo")))
            .unwrap()
    }
}

fn check(source: &str, name: &str, result: &str) -> Value {
    json!({ "source": source, "check": name, "result": result })
}

fn report(checks: Vec<Value>) -> Value {
    json!({ "valid_for": 300, "checks": checks })
}

// spec: META#check-reports
#[test]
fn an_accepted_report_is_recorded_whole_and_answered_with_nothing_set_aside() {
    let rig = Rig::new();
    let (status, body) = rig.put(json!({
        "valid_for": 300,
        "checks": [
            check("alertd", "tamanu-central:sync", "passed"),
            {
                "source": "alertd", "check": "tamanu-central:fhir",
                "instances": { "a": { "result": "failed", "detail": { "lag": 4 } } },
                "detail": { "shared": true },
            },
        ],
    }));
    assert_eq!((status, body), (StatusCode::OK, json!({ "set_aside": [] })));

    let stored = rig.stored();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].pod, deployment("web"));
    assert_eq!(stored[0].valid_for, 300);
    assert_eq!(stored[0].accepted_at, *rig.now.lock());
    assert_eq!(stored[0].checks.len(), 2);
}

// spec: META#check-reports
#[test]
fn each_report_replaces_the_pods_earlier_one() {
    let rig = Rig::new();
    rig.put(report(vec![
        check("alertd", "tamanu-central:one", "passed"),
        check("alertd", "tamanu-central:two", "passed"),
    ]));
    rig.advance(10);
    let (status, _) = rig.put(report(vec![check(
        "alertd",
        "tamanu-central:two",
        "failed",
    )]));
    assert_eq!(status, StatusCode::OK);

    let stored = rig.stored();
    assert_eq!(stored.len(), 1, "one report for each pod");
    assert_eq!(stored[0].checks.len(), 1);
    assert_eq!(stored[0].checks[0].result, Some(CheckResult::Failed));
    assert_eq!(stored[0].accepted_at, *rig.now.lock());
}

// spec: META#check-reports
#[test]
fn a_pod_is_held_to_one_report_whichever_of_its_instances_made_it() {
    let rig = Rig::new();
    rig.put(report(vec![check(
        "alertd",
        "tamanu-central:one",
        "passed",
    )]));
    rig.put(report(vec![check(
        "alertd",
        "tamanu-central:two",
        "passed",
    )]));
    let stored = rig.stored();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].checks[0].check, "tamanu-central:two");
}

// spec: META#check-reports
#[test]
fn an_anonymous_job_is_told_apart_by_its_instance() {
    let rig = Rig::new();
    let job = |identity: &str| caller("demo", pod(ResourceKind::Job, identity, true), true);
    rig.as_caller(job("job-aaa"));
    rig.put(report(vec![check("alertd", "tamanu-central:a", "passed")]));
    rig.as_caller(job("job-bbb"));
    rig.put(report(vec![check("alertd", "tamanu-central:b", "passed")]));
    rig.as_caller(job("job-aaa"));
    rig.put(report(vec![check("alertd", "tamanu-central:c", "passed")]));

    let stored = rig.stored();
    assert_eq!(stored.len(), 2);
    assert!(stored.iter().all(|r| r.pod.anonymous));
}

// spec: META#check-report-refusals
#[test]
fn a_pod_that_does_not_declare_check_reports_is_refused() {
    let rig = Rig::new();
    rig.as_caller(caller("demo", deployment("silent"), false));
    assert_eq!(
        rig.refusal(report(vec![])),
        (
            StatusCode::FORBIDDEN,
            "/errors/check-reports-not-declared".to_owned()
        )
    );
    rig.as_caller(Caller { app: None });
    assert_eq!(
        rig.refusal(report(vec![])),
        (
            StatusCode::FORBIDDEN,
            "/errors/check-reports-not-declared".to_owned()
        ),
        "a volume shell declares nothing"
    );
    assert!(rig.stored().is_empty());
}

// spec: META#check-report-refusals
#[test]
fn an_oversized_body_is_refused_as_too_large() {
    let rig = Rig::new();
    let response = rig.put_raw(vec![b' '; MAX_BODY + 1]);
    let (status, body) = rig.answer(response);
    assert_eq!(
        (status, body["type"].as_str().unwrap()),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            "/errors/check-report-too-large"
        )
    );
}

// spec: META#check-report-refusals
#[test]
fn a_report_that_is_not_a_report_is_refused_saying_what_is_at_fault() {
    let rig = Rig::new();
    let cases = [
        (json!([]), "the report"),
        (json!({ "checks": [] }), "valid_for"),
        (json!({ "valid_for": 300 }), "checks"),
        (
            json!({ "valid_for": 300, "checks": [], "extra": 1 }),
            "extra",
        ),
        (json!({ "valid_for": 0, "checks": [] }), "valid_for"),
        (json!({ "valid_for": 86401, "checks": [] }), "valid_for"),
        (json!({ "valid_for": 1.5, "checks": [] }), "valid_for"),
        (json!({ "valid_for": "300", "checks": [] }), "valid_for"),
        (json!({ "valid_for": 300, "checks": {} }), "checks"),
        (report(vec![json!("x")]), "checks[0]"),
        (
            report(vec![json!({ "check": "t:n", "result": "passed" })]),
            "source",
        ),
        (
            report(vec![check("", "tamanu-central:n", "passed")]),
            "source",
        ),
        (
            report(vec![check("alertd", "nocolon", "passed")]),
            "nocolon",
        ),
        (report(vec![check("alertd", "Bad:n", "passed")]), "Bad:n"),
        (
            report(vec![check("alertd", "tamanu-central:", "passed")]),
            "tamanu-central:",
        ),
        (
            report(vec![check("alertd", "tamanu-central:n", "ok")]),
            "result",
        ),
        (
            report(vec![
                json!({ "source": "alertd", "check": "tamanu-central:n" }),
            ]),
            "neither",
        ),
        (
            report(vec![json!({
                "source": "alertd", "check": "tamanu-central:n",
                "result": "passed", "instances": {},
            })]),
            "both",
        ),
        (
            report(vec![json!({
                "source": "alertd", "check": "tamanu-central:n",
                "result": "passed", "healthy": true,
            })]),
            "healthy",
        ),
        (
            report(vec![json!({
                "source": "alertd", "check": "tamanu-central:n",
                "result": "passed", "detail": [],
            })]),
            "detail",
        ),
        (
            report(vec![json!({
                "source": "alertd", "check": "tamanu-central:n", "result": "broken",
            })]),
            "reason",
        ),
        (
            report(vec![json!({
                "source": "alertd", "check": "tamanu-central:n",
                "instances": { "a": { "result": "broken" } },
            })]),
            "broken",
        ),
        (
            report(vec![json!({
                "source": "alertd", "check": "tamanu-central:n",
                "instances": { "a": { "result": "passed", "label": "A" } },
            })]),
            "label",
        ),
        (
            report(vec![json!({
                "source": "alertd", "check": "tamanu-central:n",
                "instances": { "": { "result": "passed" } },
            })]),
            "instance key",
        ),
        (
            report(vec![json!({
                "source": "alertd", "check": "tamanu-central:n",
                "instances": { "k".repeat(257): { "result": "passed" } },
            })]),
            "instance key",
        ),
        (
            report(vec![
                check("alertd", "tamanu-central:n", "passed"),
                check("alertd", "tamanu-central:n", "failed"),
            ]),
            "more than once",
        ),
        (
            report(vec![check("alert\u{1b}[2Jd", "tamanu-central:n", "passed")]),
            "control character",
        ),
        (
            report(vec![check("alertd", "tamanu-central:n\nfake", "passed")]),
            "control character",
        ),
        (
            report(vec![check(&"s".repeat(257), "tamanu-central:n", "passed")]),
            "at most 256",
        ),
        (
            report(vec![check(
                "alertd",
                &format!("tamanu-central:{}", "n".repeat(257)),
                "passed",
            )]),
            "at most 256",
        ),
    ];
    for (body, mentions) in cases {
        let (status, answer) = rig.put(body.clone());
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(answer["type"], "/errors/check-report-invalid", "{body}");
        assert!(
            answer["detail"].as_str().unwrap().contains(mentions),
            "{body}: {}",
            answer["detail"]
        );
    }
    assert!(rig.stored().is_empty(), "a refused report records nothing");

    let many: serde_json::Map<String, Value> = (0..=1000)
        .map(|n| (format!("i{n}"), json!({ "result": "passed" })))
        .collect();
    let (status, answer) = rig.put(report(vec![json!({
        "source": "alertd", "check": "tamanu-central:n", "instances": many,
    })]));
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(answer["detail"].as_str().unwrap().contains("1000"));
}

// spec: META#check-reports
#[test]
fn a_report_is_not_corrected_defaulted_or_partly_taken() {
    let rig = Rig::new();
    rig.put(report(vec![check(
        "alertd",
        "tamanu-central:one",
        "passed",
    )]));
    let before = rig.stored();
    let (status, _) = rig.put(report(vec![
        check("alertd", "tamanu-central:two", "passed"),
        json!({ "source": "alertd", "check": "tamanu-central:bad", "result": "nope" }),
    ]));
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        rig.stored(),
        before,
        "a refused report leaves the earlier one"
    );
}

// spec: META#check-reports
#[test]
fn a_report_may_carry_up_to_a_thousand_instances_with_keys_of_up_to_256_characters() {
    let rig = Rig::new();
    let mut many: serde_json::Map<String, Value> = (0..999)
        .map(|n| (format!("i{n}"), json!({ "result": "passed" })))
        .collect();
    many.insert("k".repeat(256), json!({ "result": "passed" }));
    let (status, _) = rig.put(report(vec![json!({
        "source": "alertd", "check": "tamanu-central:n", "instances": many,
    })]));
    assert_eq!(status, StatusCode::OK);
}

// spec: META#checks-set-aside
#[test]
fn reserved_sources_and_undeclared_types_are_set_aside_and_the_rest_kept() {
    let rig = Rig::new();
    let (status, body) = rig.put(report(vec![
        check("alertd", "tamanu-central:sync", "passed"),
        check("alertd", "postgres:wal", "passed"),
        check("seedling", "tamanu-central:x", "passed"),
        check("Canopy", "tamanu-central:y", "passed"),
        check("MANUAL", "tamanu-central:z", "passed"),
        check("alertd", "redis:memory", "passed"),
        check("alertd", "seedling:self", "passed"),
    ]));
    assert_eq!(status, StatusCode::OK);
    let aside = body["set_aside"].as_array().unwrap();
    let named: Vec<(&str, &str)> = aside
        .iter()
        .map(|a| (a["source"].as_str().unwrap(), a["check"].as_str().unwrap()))
        .collect();
    assert_eq!(
        named,
        [
            ("seedling", "tamanu-central:x"),
            ("Canopy", "tamanu-central:y"),
            ("MANUAL", "tamanu-central:z"),
            ("alertd", "redis:memory"),
            ("alertd", "seedling:self"),
        ]
    );
    assert!(
        aside
            .iter()
            .all(|a| !a["reason"].as_str().unwrap().is_empty())
    );

    let kept: Vec<_> = rig.stored()[0]
        .checks
        .iter()
        .map(|c| c.check.clone())
        .collect();
    assert_eq!(kept, ["tamanu-central:sync", "postgres:wal"]);
}

// spec: META#check-report-refusals
#[test]
fn a_check_another_pod_holds_is_refused_naming_the_check_and_the_pod() {
    let rig = Rig::new();
    rig.put(report(vec![check(
        "alertd",
        "tamanu-central:sync",
        "passed",
    )]));
    rig.as_pod("worker");
    let (status, body) = rig.put(report(vec![check(
        "alertd",
        "tamanu-central:sync",
        "failed",
    )]));
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["type"], "/errors/check-held-elsewhere");
    let detail = body["detail"].as_str().unwrap();
    assert!(
        detail.contains("tamanu-central:sync") && detail.contains("web"),
        "{detail}"
    );

    let (status, _) = rig.put(report(vec![check(
        "other",
        "tamanu-central:sync",
        "failed",
    )]));
    assert_eq!(status, StatusCode::OK, "another source is another check");
    let stored = rig.stored();
    assert_eq!(stored.len(), 2);
}

// spec: META#check-report-refusals
#[test]
fn a_set_aside_check_is_held_by_no_one() {
    let rig = Rig::new();
    rig.put(report(vec![check(
        "seedling",
        "tamanu-central:sync",
        "passed",
    )]));
    rig.as_pod("worker");
    let (status, _) = rig.put(report(vec![check(
        "seedling",
        "tamanu-central:sync",
        "passed",
    )]));
    assert_eq!(status, StatusCode::OK);
}

// spec: META#check-report-refusals
#[test]
fn a_pod_takes_a_check_over_once_its_holder_has_expired() {
    let rig = Rig::new();
    rig.put(json!({
        "valid_for": 60,
        "checks": [check("alertd", "tamanu-central:sync", "passed")],
    }));
    rig.as_pod("worker");
    assert_eq!(
        rig.refusal(report(vec![check(
            "alertd",
            "tamanu-central:sync",
            "failed"
        )]))
        .0,
        StatusCode::CONFLICT
    );
    rig.advance(59);
    assert_eq!(
        rig.refusal(report(vec![check(
            "alertd",
            "tamanu-central:sync",
            "failed"
        )]))
        .0,
        StatusCode::CONFLICT,
        "held until the last second"
    );
    rig.advance(1);
    let (status, _) = rig.put(report(vec![check(
        "alertd",
        "tamanu-central:sync",
        "failed",
    )]));
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        rig.stored().len(),
        2,
        "the expired report stays until it is replaced"
    );
}

// spec: META#check-report-refusals
#[test]
fn a_pod_takes_a_check_over_once_its_holder_no_longer_declares_check_reports() {
    let rig = Rig::new();
    rig.put(report(vec![check(
        "alertd",
        "tamanu-central:sync",
        "passed",
    )]));
    rig.as_pod("worker");
    assert_eq!(
        rig.refusal(report(vec![check(
            "alertd",
            "tamanu-central:sync",
            "failed"
        )]))
        .0,
        StatusCode::CONFLICT
    );

    let narrowed = SCRIPT.replacen(
        r#"app.deployment("web").image("docker.io/library/nginx:1.30").reports_checks();"#,
        r#"app.deployment("web").image("docker.io/library/nginx:1.30");"#,
        1,
    );
    rig.oi
        .call("/apps/update", json!({ "app": "demo", "script": narrowed }))
        .expect("update the app");
    let (status, _) = rig.put(report(vec![check(
        "alertd",
        "tamanu-central:sync",
        "failed",
    )]));
    assert_eq!(status, StatusCode::OK);
}

// spec: META#check-reports
#[test]
fn the_sources_one_apps_reports_name_together_are_bounded() {
    let rig = Rig::new();
    let named = |name: &str, from: usize, to: usize| {
        report(
            (from..to)
                .map(|n| {
                    check(
                        &format!("source{n}"),
                        &format!("tamanu-central:{name}"),
                        "passed",
                    )
                })
                .collect(),
        )
    };
    let sources = |from: usize, to: usize| named("c", from, to);
    assert_eq!(rig.put(sources(0, MAX_SOURCES)).0, StatusCode::OK);
    rig.as_pod("worker");
    let (status, body) = rig.put(sources(MAX_SOURCES - 1, MAX_SOURCES + 1));
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["type"], "/errors/check-report-invalid");
    rig.as_pod("web");
    assert_eq!(
        rig.put(sources(0, 1)).0,
        StatusCode::OK,
        "a pod's earlier report no longer counts once it is replaced"
    );
    rig.as_pod("worker");
    assert_eq!(rig.put(named("w", 0, 5)).0, StatusCode::OK);
}

// spec: META#check-report-refusals
#[test]
fn the_refusals_are_checked_in_the_order_the_spec_gives() {
    let rig = Rig::new();
    let invalid = || b"nonsense".to_vec();
    let kind = |response: Response| rig.answer(response).1["type"].as_str().unwrap().to_owned();

    // 1 before 2: what the report is checked against cannot be read.
    rig.as_caller(caller("demo", deployment("silent"), false));
    rig.oi.state.db.call(|db| {
        db.conn
            .execute_batch("ALTER TABLE canopy_applications RENAME TO canopy_applications_away")
            .unwrap();
    });
    assert_eq!(
        kind(rig.put_raw(invalid())),
        "/errors/check-reports-unreadable"
    );
    rig.oi.state.db.call(|db| {
        db.conn
            .execute_batch("ALTER TABLE canopy_applications_away RENAME TO canopy_applications")
            .unwrap();
    });

    // 2 before 3.
    assert_eq!(
        kind(rig.put_raw(vec![b' '; MAX_BODY + 1])),
        "/errors/check-reports-not-declared"
    );
    rig.as_pod("web");
    // 3 before 4.
    assert_eq!(
        kind(rig.put_raw(vec![b'x'; MAX_BODY + 1])),
        "/errors/check-report-too-large"
    );
    // 4 before 5.
    rig.put(report(vec![check(
        "alertd",
        "tamanu-central:sync",
        "passed",
    )]));
    rig.as_pod("worker");
    assert_eq!(
        kind(
            rig.put_raw(
                serde_json::to_vec(&report(vec![
                    check("alertd", "tamanu-central:sync", "passed"),
                    check("alertd", "tamanu-central:sync", "passed"),
                ]))
                .unwrap()
            )
        ),
        "/errors/check-report-invalid"
    );
    // 5 before 6.
    rig.oi.state.db.call(|db| {
        db.conn
            .execute_batch(
                "CREATE TRIGGER no_more BEFORE INSERT ON check_reports \
                 BEGIN SELECT RAISE(ABORT, 'full'); END",
            )
            .unwrap();
    });
    assert_eq!(
        rig.refusal(report(vec![check(
            "alertd",
            "tamanu-central:sync",
            "passed"
        )]))
        .1,
        "/errors/check-held-elsewhere"
    );
    // 6.
    let (status, body) = rig.put(report(vec![check(
        "alertd",
        "tamanu-central:other",
        "passed",
    )]));
    assert_eq!(
        (status, body["type"].as_str().unwrap()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "/errors/check-report-unrecorded"
        )
    );
}

// spec: META#report-lifetime
#[test]
fn a_report_that_cannot_be_recorded_leaves_the_pods_earlier_one() {
    let rig = Rig::new();
    rig.put(report(vec![check(
        "alertd",
        "tamanu-central:one",
        "passed",
    )]));
    let before = rig.stored();
    rig.oi.state.db.call(|db| {
        db.conn
            .execute_batch(
                "CREATE TRIGGER no_more BEFORE UPDATE ON check_reports \
                 BEGIN SELECT RAISE(ABORT, 'full'); END",
            )
            .unwrap();
    });
    let (status, _) = rig.put(report(vec![check(
        "alertd",
        "tamanu-central:two",
        "passed",
    )]));
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(rig.stored(), before);
}

// spec: META#report-lifetime
#[test]
fn a_report_neither_disappears_nor_renews_across_a_restart() {
    let rig = Rig::new();
    rig.put(json!({
        "valid_for": 60,
        "checks": [check("alertd", "tamanu-central:sync", "passed")],
    }));
    let accepted = *rig.now.lock();

    // Nothing is held in memory but the database, so what a restarted runtime
    // reads is what a fresh read of the table finds.
    rig.advance(120);
    let after: Vec<store::StoredReport> = rig.stored();
    assert_eq!(after.len(), 1);
    assert_eq!(
        after[0].accepted_at, accepted,
        "the acceptance time is kept"
    );
    assert!(
        after[0].expired(*rig.now.lock()),
        "so a restart does not renew it"
    );
    assert_eq!(
        after[0].expires_at(),
        accepted
            .checked_add(jiff::SignedDuration::from_secs(60))
            .unwrap()
    );
}

// spec: META#report-lifetime
#[test]
fn a_row_that_cannot_be_read_fails_the_read() {
    let rig = Rig::new();
    rig.put(report(vec![check(
        "alertd",
        "tamanu-central:sync",
        "passed",
    )]));
    rig.oi.state.db.call(|db| {
        db.conn
            .execute("UPDATE check_reports SET checks = 'not json'", [])
            .unwrap();
    });
    assert!(
        rig.oi
            .state
            .db
            .call(|db| store::list_reports(db, Some("demo")))
            .is_err()
    );
    assert_eq!(
        rig.refusal(report(vec![check(
            "alertd",
            "tamanu-central:sync",
            "passed"
        )])),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "/errors/check-reports-unreadable".to_owned()
        ),
        "a report that cannot be read is never taken for an empty one"
    );
}

// spec: CNR#reported-checks
#[test]
fn an_expired_check_is_sent_broken_with_its_own_detail_and_a_reason() {
    let reported = ReportedCheck {
        source: "alertd".to_owned(),
        check: "tamanu-central:fhir".to_owned(),
        result: None,
        instances: Some(
            [(
                "a".to_owned(),
                ReportedInstance {
                    result: CheckResult::Failed,
                    detail: Default::default(),
                },
            )]
            .into(),
        ),
        detail: serde_json::from_value(json!({ "lag": 4, "reason": "earlier" })).unwrap(),
    };
    let accepted: Timestamp = "2026-12-08T00:00:00Z".parse().unwrap();

    let live = serde_json::to_value(reported.to_health_check(accepted, false)).unwrap();
    assert_eq!(live["check"], "fhir");
    assert_eq!(live["instances"]["a"]["result"], "failed");
    assert!(live.get("result").is_none());

    let expired = serde_json::to_value(reported.to_health_check(accepted, true)).unwrap();
    assert_eq!(expired["check"], "fhir");
    assert_eq!(expired["result"], "broken");
    assert!(expired.get("instances").is_none());
    assert_eq!(expired["detail"]["lag"], 4);
    assert!(
        expired["detail"]["reason"]
            .as_str()
            .unwrap()
            .contains("2026-12-08T00:00:00Z"),
        "{expired}"
    );
}

fn anonymous(name: &str) -> Caller {
    caller("demo", pod(ResourceKind::Job, name, true), true)
}

fn expiring(checks: Vec<Value>) -> Value {
    json!({ "valid_for": 60, "checks": checks })
}

fn sync(result: &str) -> Vec<Value> {
    vec![check("alertd", "tamanu-central:sync", result)]
}

/// A dynamic job's instance, as an action closure names it.
fn dynamic_job() -> ResourceInstance {
    ResourceInstance::new_anonymous(AppName::new_unchecked("demo"), ResourceKind::Job)
}

/// A dynamic job's definition, as an evaluation declaring check reports on it
/// gives it.
fn reporting_job(instance: &ResourceInstance) -> Resource {
    let pod = PodDef {
        reports_checks: true,
        ..PodDef::default()
    };
    pod.container.lock().image = Some("docker.io/library/busybox:1.37".to_owned());
    Resource::Job(Job {
        name: Arc::new(String::new()),
        def: Arc::new(Mutex::new(JobDef {
            pod: Arc::new(Mutex::new(pod)),
            ..JobDef::default()
        })),
        frozen: true,
        anon_id: Some(instance.id),
    })
}

// spec: META#report-lifetime
#[test]
fn a_finished_anonymous_job_s_report_is_discarded_once_expired() {
    let rig = Rig::new();
    rig.as_caller(anonymous("job-gone"));
    assert_eq!(rig.put(expiring(sync("passed"))).0, StatusCode::OK);
    rig.discard();
    assert_eq!(rig.stored().len(), 1, "an unexpired report is kept");

    rig.advance(60);
    rig.discard();
    assert!(rig.stored().is_empty());
}

// spec: META#governing-declaration
// spec: META#check-report-refusals
#[test]
fn a_finished_anonymous_job_holds_no_check_against_another_pod() {
    let rig = Rig::new();
    rig.as_caller(anonymous("job-gone"));
    assert_eq!(rig.put(report(sync("passed"))).0, StatusCode::OK);
    rig.as_pod("web");
    assert_eq!(rig.put(report(sync("failed"))).0, StatusCode::OK);
}

// spec: META#governing-declaration
// spec: META#report-lifetime
#[test]
fn an_action_job_holds_its_checks_and_its_report_while_it_is_held() {
    let rig = Rig::new();
    let job = dynamic_job();
    let mut progress = OperationProgress::new();
    progress.started_dynamic(job.clone(), reporting_job(&job));
    rig.hold(Some(progress));
    rig.as_caller(anonymous(&job.display_name));
    assert_eq!(rig.put(expiring(sync("passed"))).0, StatusCode::OK);
    rig.as_pod("web");
    assert_eq!(rig.refusal(report(sync("failed"))).0, StatusCode::CONFLICT);

    rig.advance(60);
    rig.discard();
    assert_eq!(rig.stored().len(), 1, "a live job's expired report is kept");

    rig.hold(None);
    rig.discard();
    assert!(rig.stored().is_empty());
}

// spec: META#governing-declaration
// spec: META#report-lifetime
#[test]
fn a_shell_session_s_job_holds_its_checks_only_while_it_is_live() {
    let rig = Rig::new();
    let id = SessionId::generate();
    rig.oi.state.shells.insert(ShellSession::starting(
        id,
        AppName::new_unchecked("demo"),
        "tools".to_owned(),
        None,
        (24, 80),
        StopSignal::new(),
    ));
    let job_name = "demo-tools-5e55";
    assert!(rig.oi.state.shells.prepare(
        &id,
        "fd5e:ed11:9000:401::/64".parse().unwrap(),
        job_name.to_owned(),
        Declarations {
            canopy_oidc: None,
            reports_checks: true,
        },
    ));
    rig.as_caller(anonymous(job_name));
    assert_eq!(rig.put(expiring(sync("passed"))).0, StatusCode::OK);
    rig.as_pod("web");
    assert_eq!(rig.refusal(report(sync("failed"))).0, StatusCode::CONFLICT);
    // spec: APPS#reporters
    rig.advance(60);
    rig.discard();
    let stored = rig.stored();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].pod,
        pod(ResourceKind::Job, job_name, true),
        "the live job reports under its instance's display name"
    );

    rig.oi.state.shells.detach(&id);
    assert_eq!(rig.put(report(sync("failed"))).0, StatusCode::OK);
    rig.advance(60);
    rig.discard();
    let stored = rig.stored();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].pod, deployment("web"));
}

// spec: META#governing-declaration
// spec: META#report-lifetime
#[test]
fn a_recorded_job_whose_declaration_is_not_held_keeps_its_report_and_its_checks() {
    recorded_job_keeps_its_report_and_its_checks(DynamicCreator::Operation);
}

// spec: META#governing-declaration
// spec: META#report-lifetime
#[test]
fn a_recorded_job_a_shell_session_started_is_found_by_its_display_name() {
    recorded_job_keeps_its_report_and_its_checks(DynamicCreator::ShellSession);
}

/// A dynamic job `creator` recorded, whose declaration is not held, keeps its
/// report and its checks until its record is gone.
fn recorded_job_keeps_its_report_and_its_checks(creator: DynamicCreator) {
    let rig = Rig::new();
    let job = dynamic_job();
    let recorded = job.clone();
    rig.oi
        .state
        .db
        .call(move |db| insert_dynamic_resource(db, &recorded, "creator", creator, None))
        .unwrap();
    rig.as_caller(anonymous(&job.display_name));
    assert_eq!(rig.put(expiring(sync("passed"))).0, StatusCode::OK);
    rig.as_pod("web");
    assert_eq!(
        rig.refusal(report(sync("failed"))).0,
        StatusCode::CONFLICT,
        "a job that may still be live is not taken for one that declares nothing"
    );

    rig.advance(60);
    rig.discard();
    assert_eq!(rig.stored().len(), 1);

    let instance_id = job.id.to_hex();
    rig.oi
        .state
        .db
        .call(move |db| delete_dynamic_resource(db, &instance_id))
        .unwrap();
    rig.discard();
    assert!(rig.stored().is_empty());
}
