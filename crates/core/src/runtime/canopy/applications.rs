//! The apps reported to Canopy as applications.

use std::collections::{HashMap, HashSet};

use bestool_canopy::schema::ApplicationReport;
use seedling_protocol::names::AppName;
use serde_json::{Value, json};

use super::{Result_, check, detail, store};
use crate::runtime::{
    apps::{AppStatus, status::ApplicationStatuses},
    db::Db,
    faults,
};

/// What grading an app's status gave.
#[derive(Debug, PartialEq, Eq)]
struct Graded {
    result: Result_,
    hold: Hold,
}

/// What becomes of the grade held against the app for an operation to re-send.
#[derive(Debug, PartialEq, Eq)]
enum Hold {
    /// Hold this result: the app was graded in its own right.
    Graded,
    /// Leave the held result alone, since this one is not the app's own.
    Unchanged,
    /// Drop the held result. An app that has finished uninstalling starts its
    /// next install ungraded, so the grade from the last one is not its to
    /// re-send.
    Dropped,
}

// spec: CNR#application-health
/// Grade an app's `health/app` check from its status.
///
/// A lifecycle operation neither raises nor recovers health, and Canopy closes
/// a check's issue when the check is skipped, so an operating app re-sends the
/// result it had before the operation began.
fn grade(status: &AppStatus, before_operation: Option<Result_>) -> Graded {
    let graded = |result| Graded {
        result,
        hold: Hold::Graded,
    };
    let skipped = |hold| Graded {
        result: Result_::Skipped,
        hold,
    };
    match status {
        AppStatus::Running => graded(Result_::Passed),
        AppStatus::Degraded => graded(Result_::Warning),
        AppStatus::Faulted => graded(Result_::Failed),
        AppStatus::Operating { .. } => Graded {
            result: before_operation.unwrap_or(Result_::Skipped),
            hold: Hold::Unchanged,
        },
        // Held until the uninstall finishes, so an operation during one still
        // re-sends the result the app had going into it.
        AppStatus::Installing | AppStatus::Uninstalling => skipped(Hold::Unchanged),
        AppStatus::NotInstalled => skipped(Hold::Dropped),
    }
}

fn fault_detail(fault: &faults::FaultRecord) -> Value {
    let mut detail = json!({ "kind": fault.kind, "description": fault.description });
    // A fault carries its type and its name independently, so either alone is
    // a shape that reaches here. Say what there is: a fault against a kind of
    // thing still tells an operator more than no resource at all.
    let resource = match (&fault.resource_type, &fault.resource_name) {
        (Some(kind), Some(name)) => Some(format!("{kind}/{name}")),
        (Some(kind), None) => Some(kind.clone()),
        (None, Some(name)) => Some(name.clone()),
        (None, None) => None,
    };
    if let (Some(map), Some(resource)) = (detail.as_object_mut(), resource) {
        map.insert("resource".into(), Value::String(resource));
    }
    detail
}

// spec: CNR#applications
/// The `applications` section of the Seedling report: one entry for each
/// Canopy application of each app that relies on Canopy, keyed as
/// [`store::application_key`] gives.
///
/// Records each grade that a following operation will re-send. An app not in
/// `apps` is not reported: it is not registered, so it has no status to
/// report.
pub(super) fn report_applications(
    db: &Db,
    apps: &[(AppName, ApplicationStatuses)],
) -> rusqlite::Result<HashMap<String, ApplicationReport>> {
    // The report runs every minute. Asking for each app's faults in a query of
    // its own would grow the tick's cost with the app count on top of the work
    // itself, so they are gathered once and only for the apps that will be
    // reported.
    let reporting: HashSet<&str> = apps.iter().map(|(name, _)| name.as_str()).collect();
    let mut faults_by_app: HashMap<&str, Vec<&faults::FaultRecord>> = HashMap::new();
    let active = faults::list_active_faults(db, None)?;
    for fault in &active {
        let app = fault.app.as_str();
        if reporting.contains(app) {
            faults_by_app.entry(app).or_default().push(fault);
        }
    }

    let mut applications = HashMap::new();
    for (name, standing) in apps {
        let scope = &standing.applications;
        let app_faults = faults_by_app.get(name.as_str());
        for ((application, status), (_, held)) in standing.statuses.iter().zip(&scope.applications)
        {
            let held = held.as_deref();
            let graded = grade(status, held.and_then(Result_::from_stored));
            // Only when it differs: the grade is the same from one minute to
            // the next for as long as nothing happens to the app, and a write
            // that stores what is already there costs a WAL write for nothing.
            match graded.hold {
                Hold::Graded if held != Some(graded.result.as_str()) => {
                    store::set_last_grade(
                        db,
                        name.as_str(),
                        application,
                        Some(graded.result.as_str()),
                    )?;
                }
                Hold::Dropped if held.is_some() => {
                    store::set_last_grade(db, name.as_str(), application, None)?;
                }
                _ => {}
            }

            let concerning: Vec<Value> = app_faults
                .into_iter()
                .flatten()
                .filter(|fault| {
                    scope.application_of(
                        fault.resource_type.as_deref().unwrap_or_default(),
                        fault.resource_name.as_deref().unwrap_or_default(),
                    ) == application
                })
                .map(|fault| fault_detail(fault))
                .collect();
            let health = check(
                "health/app",
                graded.result,
                detail!(
                    "status": status.name(),
                    "faults": concerning,
                ),
            );
            applications.insert(
                scope.key(application),
                ApplicationReport::builder()
                    .type_(application.clone())
                    .health(vec![health])
                    .detail(Default::default())
                    .build(),
            );
        }
    }
    Ok(applications)
}

#[cfg(test)]
mod tests;
