//! The checks pods report, as they are sent to Canopy under their sources.

use std::collections::{BTreeMap, HashMap};

use bestool_canopy::schema::{ApplicationReport, HealthCheck};
use jiff::Timestamp;

use super::{
    HOST_SOURCE,
    store::{self, AppApplications},
};
use crate::runtime::{
    db::Db,
    metadata::{callers::PodKey, check_reports},
};

/// Every Canopy application of every app relying on Canopy, and the reported
/// checks to send in them, by source.
#[derive(Debug, Default)]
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
                let health = held
                    .and_then(|held| held.get(key))
                    .cloned()
                    .unwrap_or_default();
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

/// A reported check the runtime sends to Canopy.
#[derive(Debug, Clone)]
pub(crate) struct Sent {
    pub app: String,
    pub source: String,
    /// The type of the application the check is sent in.
    pub application_type: String,
    /// The key of the application the check is sent in.
    pub key: String,
    pub check: check_reports::ReportedCheck,
    /// The pod whose report holds the check.
    pub pod: PodKey,
    pub accepted_at: Timestamp,
    /// Whether the report holding the check has expired.
    pub expired: bool,
}

// spec: CNR#reported-checks
/// The apps relying on Canopy with their applications, and the reported
/// checks to send in them as `reports` stand at `now`, ordered by app,
/// source and qualified name.
///
/// The newest report wins where several pods of an app name one check, and a
/// check of a type that is not one of the app's applications is left out. A
/// reading that fails fails whole: a reported check read as absent would read
/// to Canopy as recovered.
pub(crate) fn sent_checks(
    db: &Db,
    reports: &[(String, check_reports::store::StoredReport)],
    now: Timestamp,
) -> rusqlite::Result<(Vec<AppApplications>, Vec<Sent>)> {
    let relying = store::list_applications(db)?;
    let by_app: HashMap<&str, &AppApplications> =
        relying.iter().map(|a| (a.app.as_str(), a)).collect();

    let mut newest: HashMap<(&str, &str, &str), Sent> = HashMap::new();
    for (app, report) in reports {
        let Some(scope) = by_app.get(app.as_str()) else {
            continue;
        };
        let expired = report.expired(now);
        for check in &report.checks {
            let application_type = check.application_type();
            if !scope.types().any(|t| t == application_type) {
                continue;
            }
            let key = (app.as_str(), check.source.as_str(), check.check.as_str());
            if newest
                .get(&key)
                .is_some_and(|held| held.accepted_at >= report.accepted_at)
            {
                continue;
            }
            newest.insert(
                key,
                Sent {
                    app: app.clone(),
                    source: check.source.clone(),
                    application_type: application_type.to_owned(),
                    key: scope.key(application_type),
                    check: check.clone(),
                    pod: report.pod.clone(),
                    accepted_at: report.accepted_at,
                    expired,
                },
            );
        }
    }
    let mut sent: Vec<Sent> = newest.into_values().collect();
    sent.sort_by(|a, b| {
        (&a.app, &a.source, &a.check.check).cmp(&(&b.app, &b.source, &b.check.check))
    });
    Ok((relying, sent))
}

// spec: CNR#reported-checks
/// The reported checks to send, as `reports` stand at `now`.
pub(super) fn gather(
    db: &Db,
    reports: &[(String, check_reports::store::StoredReport)],
    now: Timestamp,
) -> rusqlite::Result<Reported> {
    let (relying, sent) = sent_checks(db, reports, now)?;
    let mut reported = Reported::default();
    for app in &relying {
        for application in app.types() {
            reported
                .applications
                .insert(app.key(application), application.to_owned());
        }
    }
    for check in sent {
        reported
            .checks
            .entry(check.source)
            .or_default()
            .entry(check.key)
            .or_default()
            .push(
                check
                    .check
                    .to_health_check(check.accepted_at, check.expired),
            );
    }
    Ok(reported)
}

#[cfg(test)]
mod tests;
