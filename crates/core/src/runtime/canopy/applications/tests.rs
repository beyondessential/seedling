use seedling_protocol::names::ActionName;

use super::*;
use crate::{
    defs::{
        app::CanopyApplications,
        resource::{ResourceId, ResourceKind},
    },
    runtime::db::Db,
};

fn name(n: &str) -> AppName {
    AppName::new_unchecked(n)
}

fn db() -> Db {
    Db::open_in_memory().expect("in-memory db")
}

fn operating() -> AppStatus {
    AppStatus::Operating {
        operation: seedling_protocol::events::OperationTarget::Action(ActionName::new_unchecked(
            "migrate",
        )),
    }
}

/// Report the apps with each of their applications at the app's status.
///
/// An app with applications recorded and no status given is not registered,
/// so it is left out.
fn report_applications(
    db: &Db,
    statuses: &[(AppName, AppStatus)],
) -> rusqlite::Result<HashMap<String, ApplicationReport>> {
    let recorded = store::list_applications(db)?;
    let apps: Vec<_> = statuses
        .iter()
        .filter_map(|(name, status)| {
            let applications = recorded.iter().find(|a| a.app == name.as_str())?.clone();
            let statuses = applications
                .types()
                .map(|t| (t.to_owned(), status.clone()))
                .collect();
            Some((
                name.clone(),
                ApplicationStatuses {
                    applications,
                    statuses,
                },
            ))
        })
        .collect();
    super::report_applications(db, &apps)
}

/// The applications section as it goes on the wire.
fn wire(report: HashMap<String, ApplicationReport>) -> Value {
    serde_json::to_value(report).expect("a report serialises")
}

fn result_of(entry: &Value) -> &str {
    entry["health"][0]["result"].as_str().unwrap()
}

// spec: CNR#applications
#[test]
fn several_apps_of_one_type_are_each_an_application_keyed_by_name() {
    let db = db();
    store::sync_app_type(&db, "tamanu-a", Some("tamanu-central")).unwrap();
    store::sync_app_type(&db, "tamanu-b", Some("tamanu-central")).unwrap();
    let statuses = [
        (name("tamanu-a"), AppStatus::Running),
        (name("tamanu-b"), AppStatus::Running),
    ];

    let report = wire(report_applications(&db, &statuses).unwrap());
    let entries = report.as_object().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(report["tamanu-a"]["type"], "tamanu-central");
    assert_eq!(report["tamanu-b"]["type"], "tamanu-central");
    assert_eq!(report["tamanu-a"]["health"][0]["check"], "health/app");
}

// spec: CNR#applications
#[test]
fn an_untyped_app_is_not_reported() {
    let db = db();
    store::sync_app_type(&db, "typed", Some("tamanu-central")).unwrap();
    let statuses = [
        (name("typed"), AppStatus::Running),
        (name("plain"), AppStatus::Running),
    ];
    let report = wire(report_applications(&db, &statuses).unwrap());
    assert!(report.get("plain").is_none());
    assert!(report.get("typed").is_some());
}

// spec: CNR#applications
#[test]
fn a_type_with_no_registered_app_is_not_reported() {
    let db = db();
    store::sync_app_type(&db, "gone", Some("tamanu-central")).unwrap();
    let report = wire(report_applications(&db, &[]).unwrap());
    assert!(report.as_object().unwrap().is_empty());
}

// spec: CNR#application-health
#[test]
fn each_status_grades_as_specified() {
    let cases = [
        (AppStatus::Running, "passed"),
        (AppStatus::Degraded, "warning"),
        (AppStatus::Faulted, "failed"),
        (AppStatus::NotInstalled, "skipped"),
        (AppStatus::Installing, "skipped"),
        (AppStatus::Uninstalling, "skipped"),
        (operating(), "skipped"),
    ];
    for (status, expected) in cases {
        let db = db();
        store::sync_app_type(&db, "app", Some("t")).unwrap();
        let name_ = status.name();
        let report = wire(report_applications(&db, &[(name("app"), status)]).unwrap());
        assert_eq!(result_of(&report["app"]), expected, "{name_}");
        assert_eq!(report["app"]["health"][0]["detail"]["status"], name_);
    }
}

// spec: CNR#application-health
#[test]
fn an_operating_app_resends_the_grade_from_before_the_operation() {
    for (before, expected) in [
        (AppStatus::Running, "passed"),
        (AppStatus::Degraded, "warning"),
        (AppStatus::Faulted, "failed"),
    ] {
        let db = db();
        store::sync_app_type(&db, "app", Some("t")).unwrap();
        report_applications(&db, &[(name("app"), before)]).unwrap();

        let during = wire(report_applications(&db, &[(name("app"), operating())]).unwrap());
        assert_eq!(result_of(&during["app"]), expected);
        let again = wire(report_applications(&db, &[(name("app"), operating())]).unwrap());
        assert_eq!(
            result_of(&again["app"]),
            expected,
            "the operation does not wear the grade away"
        );
    }
}

// spec: CNR#application-health
#[test]
fn the_grade_before_an_operation_is_in_the_database_not_in_memory() {
    // Nothing in memory carries the grade: the report reads it from the
    // database each time, so a restart between the grade and the operation
    // reads the same row a fresh handle would.
    let db = db();
    store::sync_app_type(&db, "app", Some("t")).unwrap();
    report_applications(&db, &[(name("app"), AppStatus::Faulted)]).unwrap();

    assert_eq!(held_grade(&db).as_deref(), Some("failed"));

    let after_restart = wire(report_applications(&db, &[(name("app"), operating())]).unwrap());
    assert_eq!(result_of(&after_restart["app"]), "failed");
}

// spec: CNR#application-health
#[test]
fn an_operating_app_with_no_earlier_grade_is_skipped() {
    let db = db();
    store::sync_app_type(&db, "app", Some("t")).unwrap();
    let report = wire(report_applications(&db, &[(name("app"), operating())]).unwrap());
    assert_eq!(result_of(&report["app"]), "skipped");
}

// spec: CNR#application-health
#[test]
fn the_check_lists_each_active_fault_with_kind_resource_and_description() {
    let db = db();
    store::sync_app_type(&db, "app", Some("t")).unwrap();
    faults::file_fault(
        &db,
        &name("app"),
        Some("deployment"),
        Some("web"),
        None,
        "image_pull_failed",
        "no such tag",
    )
    .unwrap();
    faults::file_fault(&db, &name("app"), None, None, None, "script_error", "bad").unwrap();
    faults::file_fault(&db, &name("other"), None, None, None, "elsewhere", "x").unwrap();

    let report = wire(report_applications(&db, &[(name("app"), AppStatus::Faulted)]).unwrap());
    let listed = report["app"]["health"][0]["detail"]["faults"]
        .as_array()
        .unwrap();
    assert_eq!(listed.len(), 2, "only this app's faults: {listed:?}");
    let pull = listed
        .iter()
        .find(|f| f["kind"] == "image_pull_failed")
        .unwrap();
    assert_eq!(pull["resource"], "deployment/web");
    assert_eq!(pull["description"], "no such tag");
    let script = listed.iter().find(|f| f["kind"] == "script_error").unwrap();
    assert!(script.get("resource").is_none());
}

fn held_grade(db: &Db) -> Option<String> {
    store::list_applications(db)
        .unwrap()
        .remove(0)
        .applications
        .remove(0)
        .1
}

// spec: CNR#application-health
#[test]
fn an_uninstalled_app_does_not_carry_its_grade_into_the_next_install() {
    let db = db();
    store::sync_app_type(&db, "app", Some("t")).unwrap();
    report_applications(&db, &[(name("app"), AppStatus::Faulted)]).unwrap();
    assert_eq!(held_grade(&db).as_deref(), Some("failed"));

    report_applications(&db, &[(name("app"), AppStatus::Uninstalling)]).unwrap();
    assert_eq!(
        held_grade(&db).as_deref(),
        Some("failed"),
        "an operation during the uninstall still re-sends what it went in with"
    );

    report_applications(&db, &[(name("app"), AppStatus::NotInstalled)]).unwrap();
    assert_eq!(held_grade(&db), None);

    // The next install is a lifetime of its own, and has not been graded.
    report_applications(&db, &[(name("app"), AppStatus::Installing)]).unwrap();
    let during = wire(report_applications(&db, &[(name("app"), operating())]).unwrap());
    assert_eq!(result_of(&during["app"]), "skipped");
}

// spec: CNR#application-health
#[test]
fn a_grade_that_has_not_changed_is_not_written_again() {
    let db = db();
    store::sync_app_type(&db, "app", Some("t")).unwrap();
    report_applications(&db, &[(name("app"), AppStatus::Running)]).unwrap();

    let before = db.conn.total_changes();
    report_applications(&db, &[(name("app"), AppStatus::Running)]).unwrap();
    assert_eq!(
        db.conn.total_changes(),
        before,
        "a tick that grades the app the same as the last writes nothing"
    );

    report_applications(&db, &[(name("app"), AppStatus::Degraded)]).unwrap();
    assert_eq!(held_grade(&db).as_deref(), Some("warning"));
}

// spec: CNR#application-health
#[test]
fn a_fault_with_a_type_and_no_name_still_says_what_it_is_against() {
    let db = db();
    store::sync_app_type(&db, "app", Some("t")).unwrap();
    faults::file_fault(
        &db,
        &name("app"),
        Some("deployment"),
        None,
        None,
        "scale_refused",
        "no capacity",
    )
    .unwrap();

    let report = wire(report_applications(&db, &[(name("app"), AppStatus::Degraded)]).unwrap());
    let listed = report["app"]["health"][0]["detail"]["faults"]
        .as_array()
        .unwrap();
    assert_eq!(listed[0]["resource"], "deployment");
}

fn with_resources(db: &Db, own: &str, others: &[(ResourceKind, &str, &str)]) {
    let applications = CanopyApplications {
        own: own.to_owned(),
        others: others
            .iter()
            .map(|(kind, resource, ty)| {
                (
                    ResourceId {
                        kind: *kind,
                        name: std::sync::Arc::new((*resource).to_owned()),
                    },
                    (*ty).to_owned(),
                )
            })
            .collect(),
    };
    store::sync_applications(db, "app", Some(&applications)).unwrap();
}

/// Report the one app `app` with each application at the status given for its
/// type.
fn report_each(db: &Db, statuses: &[(&str, AppStatus)]) -> HashMap<String, ApplicationReport> {
    let applications = store::list_applications(db).unwrap().remove(0);
    let statuses = statuses
        .iter()
        .map(|(ty, status)| ((*ty).to_owned(), status.clone()))
        .collect();
    super::report_applications(
        db,
        &[(
            name("app"),
            ApplicationStatuses {
                applications,
                statuses,
            },
        )],
    )
    .unwrap()
}

// spec: CNR#applications
#[test]
fn an_application_of_another_type_is_keyed_by_the_app_and_its_type() {
    let db = db();
    with_resources(
        &db,
        "tamanu",
        &[(ResourceKind::Deployment, "database", "postgres")],
    );
    let report = wire(report_each(
        &db,
        &[
            ("tamanu", AppStatus::Running),
            ("postgres", AppStatus::Running),
        ],
    ));
    assert_eq!(report.as_object().unwrap().len(), 2);
    assert_eq!(report["app"]["type"], "tamanu");
    assert_eq!(report["app/postgres"]["type"], "postgres");
    assert_eq!(report["app/postgres"]["health"][0]["check"], "health/app");
}

// spec: CNR#application-health
#[test]
fn each_application_is_graded_from_its_own_status_and_faults() {
    let db = db();
    with_resources(
        &db,
        "tamanu",
        &[(ResourceKind::Deployment, "database", "postgres")],
    );
    faults::file_fault(
        &db,
        &name("app"),
        Some("deployment"),
        Some("database"),
        None,
        "image_pull_failed",
        "no such tag",
    )
    .unwrap();
    faults::file_fault(&db, &name("app"), None, None, None, "script_error", "bad").unwrap();
    faults::file_fault(
        &db,
        &name("app"),
        Some("deployment"),
        Some("web"),
        None,
        "scale_refused",
        "too many",
    )
    .unwrap();

    let report = wire(report_each(
        &db,
        &[
            ("tamanu", AppStatus::Degraded),
            ("postgres", AppStatus::Faulted),
        ],
    ));
    assert_eq!(result_of(&report["app"]), "warning");
    assert_eq!(result_of(&report["app/postgres"]), "failed");

    let own: Vec<&str> = report["app"]["health"][0]["detail"]["faults"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["kind"].as_str().unwrap())
        .collect();
    assert_eq!(own.len(), 2, "{own:?}");
    assert!(own.contains(&"script_error") && own.contains(&"scale_refused"));
    let postgres = report["app/postgres"]["health"][0]["detail"]["faults"]
        .as_array()
        .unwrap();
    assert_eq!(postgres.len(), 1);
    assert_eq!(postgres[0]["kind"], "image_pull_failed");
}

// spec: CNR#application-health
#[test]
fn an_operating_app_resends_each_applications_own_earlier_grade() {
    let db = db();
    with_resources(
        &db,
        "tamanu",
        &[(ResourceKind::Deployment, "database", "postgres")],
    );
    report_each(
        &db,
        &[
            ("tamanu", AppStatus::Running),
            ("postgres", AppStatus::Faulted),
        ],
    );
    let during = wire(report_each(
        &db,
        &[("tamanu", operating()), ("postgres", operating())],
    ));
    assert_eq!(result_of(&during["app"]), "passed");
    assert_eq!(result_of(&during["app/postgres"]), "failed");
}

// spec: CNR#application-health
#[test]
fn an_application_no_resource_declares_any_longer_loses_its_grade_and_a_new_one_starts_ungraded() {
    let db = db();
    with_resources(
        &db,
        "tamanu",
        &[(ResourceKind::Deployment, "database", "postgres")],
    );
    report_each(
        &db,
        &[
            ("tamanu", AppStatus::Running),
            ("postgres", AppStatus::Faulted),
        ],
    );
    with_resources(&db, "tamanu", &[]);
    with_resources(
        &db,
        "tamanu",
        &[(ResourceKind::Deployment, "database", "postgres")],
    );
    let during = wire(report_each(
        &db,
        &[("tamanu", operating()), ("postgres", operating())],
    ));
    assert_eq!(result_of(&during["app"]), "passed", "the app's own stays");
    assert_eq!(
        result_of(&during["app/postgres"]),
        "skipped",
        "the application was gone in between, so nothing of it is carried"
    );
}

// spec: CNR#application-health
#[test]
fn becoming_not_installed_discards_every_applications_grade() {
    let db = db();
    with_resources(
        &db,
        "tamanu",
        &[(ResourceKind::Deployment, "database", "postgres")],
    );
    report_each(
        &db,
        &[
            ("tamanu", AppStatus::Running),
            ("postgres", AppStatus::Degraded),
        ],
    );
    report_each(
        &db,
        &[
            ("tamanu", AppStatus::NotInstalled),
            ("postgres", AppStatus::NotInstalled),
        ],
    );
    let stored = store::list_applications(&db).unwrap().remove(0);
    assert!(stored.applications.iter().all(|(_, grade)| grade.is_none()));
}
