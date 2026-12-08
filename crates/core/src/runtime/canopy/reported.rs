//! The checks pods report, as they are sent to Canopy under their sources.

use std::collections::{BTreeMap, HashMap};

use bestool_canopy::schema::{ApplicationReport, HealthCheck};
use jiff::Timestamp;

use super::{
    HOST_SOURCE,
    store::{self, AppApplications},
};
use crate::runtime::{db::Db, metadata::check_reports};

/// Every Canopy application of every app relying on Canopy, and the reported
/// checks to send in them, by source.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Reported {
    /// Each application's type, by its key.
    applications: BTreeMap<String, String>,
    /// The checks to send in each application, by source and then by
    /// application key.
    checks: BTreeMap<String, BTreeMap<String, Vec<HealthCheck>>>,
}

fn report_of(application_type: &str, health: Vec<HealthCheck>) -> ApplicationReport {
    ApplicationReport::builder()
        .type_(application_type.to_owned())
        .health(health)
        .detail(Default::default())
        .build()
}

impl Reported {
    // spec: CNR#reported-applications
    /// The `applications` of the host report: every application of every app
    /// relying on Canopy, with its checks under the host's source, or none.
    pub(super) fn host_applications(&self) -> HashMap<String, ApplicationReport> {
        let held = self.checks.get(HOST_SOURCE);
        self.applications
            .iter()
            .map(|(key, application_type)| {
                let health = held.and_then(|held| held.get(key)).cloned().unwrap_or_default();
                (key.clone(), report_of(application_type, health))
            })
            .collect()
    }

    // spec: CNR#source-reports
    /// The sources, other than the host's, that checks are sent under, and
    /// for each the `applications` of its source report: those its checks
    /// concern.
    pub(super) fn source_reports(&self) -> BTreeMap<&str, HashMap<String, ApplicationReport>> {
        self.checks
            .iter()
            .filter(|(source, _)| source.as_str() != HOST_SOURCE)
            .map(|(source, held)| {
                let applications = held
                    .iter()
                    .filter_map(|(key, health)| {
                        let application_type = self.applications.get(key)?;
                        Some((key.clone(), report_of(application_type, health.clone())))
                    })
                    .collect();
                (source.as_str(), applications)
            })
            .collect()
    }
}

// spec: CNR#reported-checks
/// The reported checks to send, as the reports stand at `now`.
///
/// A reading that fails fails whole: a reported check read as absent would
/// read to Canopy as recovered.
pub(super) fn gather(db: &Db, now: Timestamp) -> rusqlite::Result<Reported> {
    let relying = store::list_applications(db)?;
    let reports = check_reports::store::list_all(db, None)?;

    let mut reported = Reported::default();
    for app in &relying {
        for application in app.types() {
            reported
                .applications
                .insert(app.key(application), application.to_owned());
        }
    }
    let by_app: HashMap<&str, &AppApplications> =
        relying.iter().map(|a| (a.app.as_str(), a)).collect();

    // The newest report wins where several pods of an app name one check.
    let mut newest: HashMap<(&str, &str, &str), (Timestamp, &check_reports::ReportedCheck, bool)> =
        HashMap::new();
    for (app, report) in &reports {
        let Some(scope) = by_app.get(app.as_str()) else {
            continue;
        };
        let expired = report.expired(now);
        for check in &report.checks {
            if !scope.types().any(|t| t == check.application_type()) {
                continue;
            }
            let key = (app.as_str(), check.source.as_str(), check.check.as_str());
            match newest.get(&key) {
                Some((accepted, ..)) if *accepted >= report.accepted_at => {}
                _ => {
                    newest.insert(key, (report.accepted_at, check, expired));
                }
            }
        }
    }

    let mut ordered: Vec<_> = newest.into_iter().collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0));
    for ((app, source, _), (accepted, check, expired)) in ordered {
        let scope = by_app[app];
        let key = scope.key(check.application_type());
        reported
            .checks
            .entry(source.to_owned())
            .or_default()
            .entry(key)
            .or_default()
            .push(check.to_health_check(accepted, expired));
    }
    Ok(reported)
}

#[cfg(test)]
mod tests;
