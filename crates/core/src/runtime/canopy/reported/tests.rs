use std::collections::BTreeMap;

use bestool_canopy::schema::CheckResult;
use serde_json::{Value, json};

use super::*;
use crate::{
    defs::{
        app::CanopyApplications,
        resource::{ResourceId, ResourceKind},
    },
    runtime::metadata::{
        callers::PodKey,
        check_reports::{ReportedCheck, store::StoredReport},
    },
};

fn gather(db: &Db, now: Timestamp) -> rusqlite::Result<Reported> {
    super::gather(db, &check_reports::store::list_all(db, None)?, now)
}

fn db() -> Db {
    Db::open_in_memory().expect("in-memory db")
}

fn typed(db: &Db, app: &str, own: &str, others: &[(&str, &str)]) {
    let applications = CanopyApplications {
        own: own.to_owned(),
        others: others
            .iter()
            .map(|(resource, ty)| {
                (
                    ResourceId {
                        kind: ResourceKind::Deployment,
                        name: std::sync::Arc::new((*resource).to_owned()),
                    },
                    (*ty).to_owned(),
                )
            })
            .collect::<BTreeMap<_, _>>(),
    };
    store::sync_applications(db, app, Some(&applications)).unwrap();
}

fn reported_check(source: &str, name: &str, result: CheckResult) -> ReportedCheck {
    ReportedCheck {
        source: source.to_owned(),
        check: name.to_owned(),
        result: Some(result),
        instances: None,
        detail: serde_json::from_value(json!({ "from": name })).unwrap(),
    }
}

fn report(
    db: &Db,
    app: &str,
    pod: &str,
    accepted: &str,
    valid_for: u32,
    checks: Vec<ReportedCheck>,
) {
    check_reports::store::record(
        db,
        app,
        &StoredReport {
            pod: PodKey {
                kind: ResourceKind::Deployment,
                name: pod.to_owned(),
                anonymous: false,
            },
            accepted_at: accepted.parse().unwrap(),
            valid_for,
            checks,
        },
    )
    .unwrap();
}

fn wire(applications: HashMap<String, ApplicationReport>) -> Value {
    serde_json::to_value(applications).unwrap()
}

const T0: &str = "2026-12-08T00:00:00Z";
const T1: &str = "2026-12-08T00:01:00Z";

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

// spec: CNR#reported-applications
#[test]
fn the_host_report_carries_every_application_with_its_checks_or_none() {
    let db = db();
    typed(&db, "central", "tamanu", &[("database", "postgres")]);
    typed(&db, "plain", "other", &[]);
    report(
        &db,
        "central",
        "web",
        T0,
        300,
        vec![
            reported_check("alertd", "tamanu:sync", CheckResult::Passed),
            reported_check("alertd", "postgres:wal", CheckResult::Failed),
        ],
    );

    let reported = gather(&db, at(T1)).unwrap();
    let host = wire(reported.host_applications());
    assert_eq!(host.as_object().unwrap().len(), 3);
    assert_eq!(host["central"]["type"], "tamanu");
    assert_eq!(host["central"]["health"][0]["check"], "sync");
    assert_eq!(host["central"]["health"][0]["result"], "passed");
    assert_eq!(host["central/postgres"]["health"][0]["check"], "wal");
    assert_eq!(host["central/postgres"]["health"][0]["result"], "failed");
    assert_eq!(host["plain"]["health"], json!([]));
    assert!(host["plain"]["detail"].as_object().unwrap().is_empty());
}

// spec: CNR#source-reports
#[test]
fn other_sources_get_reports_of_their_own_holding_only_the_applications_they_concern() {
    let db = db();
    typed(&db, "central", "tamanu", &[("database", "postgres")]);
    report(
        &db,
        "central",
        "web",
        T0,
        300,
        vec![
            reported_check("alertd", "tamanu:sync", CheckResult::Passed),
            reported_check("extra", "tamanu:one", CheckResult::Warning),
            reported_check("extra", "postgres:two", CheckResult::Passed),
            reported_check("another", "tamanu:three", CheckResult::Passed),
        ],
    );
    let reported = gather(&db, at(T1)).unwrap();
    let sources = reported.source_reports();
    assert_eq!(
        sources.keys().copied().collect::<Vec<_>>(),
        ["another", "extra"]
    );
    let extra = wire(sources["extra"].clone());
    assert_eq!(extra.as_object().unwrap().len(), 2);
    assert_eq!(extra["central"]["health"][0]["check"], "one");
    assert_eq!(extra["central/postgres"]["health"][0]["check"], "two");
    let another = wire(sources["another"].clone());
    assert_eq!(another.as_object().unwrap().len(), 1);

    let host = wire(reported.host_applications());
    assert_eq!(host["central"]["health"].as_array().unwrap().len(), 1);
}

// spec: CNR#reported-checks
#[test]
fn the_check_from_the_newest_report_is_sent_and_none_from_the_others() {
    let db = db();
    typed(&db, "central", "tamanu", &[]);
    report(
        &db,
        "central",
        "older",
        T0,
        3000,
        vec![reported_check("alertd", "tamanu:sync", CheckResult::Failed)],
    );
    report(
        &db,
        "central",
        "newer",
        T1,
        3000,
        vec![reported_check("alertd", "tamanu:sync", CheckResult::Passed)],
    );
    let host = wire(gather(&db, at(T1)).unwrap().host_applications());
    let health = host["central"]["health"].as_array().unwrap();
    assert_eq!(health.len(), 1);
    assert_eq!(health[0]["result"], "passed");
}

// spec: CNR#reported-checks
#[test]
fn a_check_of_a_type_that_is_not_one_of_the_apps_applications_is_not_sent() {
    let db = db();
    typed(&db, "central", "tamanu", &[("database", "postgres")]);
    report(
        &db,
        "central",
        "web",
        T0,
        300,
        vec![
            reported_check("alertd", "postgres:wal", CheckResult::Passed),
            reported_check("alertd", "tamanu:sync", CheckResult::Passed),
        ],
    );
    typed(&db, "central", "tamanu", &[]);
    let host = wire(gather(&db, at(T1)).unwrap().host_applications());
    assert_eq!(host.as_object().unwrap().len(), 1);
    assert_eq!(host["central"]["health"].as_array().unwrap().len(), 1);
}

// spec: CNR#reported-checks
#[test]
fn an_expired_report_is_sent_broken_rather_than_dropped() {
    let db = db();
    typed(&db, "central", "tamanu", &[]);
    report(
        &db,
        "central",
        "web",
        T0,
        30,
        vec![reported_check("alertd", "tamanu:sync", CheckResult::Passed)],
    );
    let host = wire(gather(&db, at(T1)).unwrap().host_applications());
    let check = &host["central"]["health"][0];
    assert_eq!(check["result"], "broken");
    assert_eq!(check["detail"]["from"], "tamanu:sync");
    assert!(check["detail"]["reason"].as_str().unwrap().contains(T0));

    let live = wire(
        gather(&db, at("2026-12-08T00:00:29Z"))
            .unwrap()
            .host_applications(),
    );
    assert_eq!(live["central"]["health"][0]["result"], "passed");
}

// spec: CNR#reported-checks
#[test]
fn only_apps_relying_on_canopy_have_their_checks_sent() {
    let db = db();
    typed(&db, "central", "tamanu", &[]);
    report(
        &db,
        "central",
        "web",
        T0,
        300,
        vec![reported_check("alertd", "tamanu:sync", CheckResult::Passed)],
    );
    store::sync_applications(&db, "central", None).unwrap();
    let reported = gather(&db, at(T1)).unwrap();
    assert!(reported.host_applications().is_empty());
    assert!(reported.source_reports().is_empty());
}

// spec: CNR#reported-checks
#[test]
fn a_report_that_cannot_be_read_fails_the_gather_whole() {
    let db = db();
    typed(&db, "central", "tamanu", &[]);
    report(
        &db,
        "central",
        "web",
        T0,
        300,
        vec![reported_check("alertd", "tamanu:sync", CheckResult::Passed)],
    );
    db.conn
        .execute("UPDATE check_reports SET accepted_at = 'never'", [])
        .unwrap();
    assert!(gather(&db, at(T1)).is_err());
}
