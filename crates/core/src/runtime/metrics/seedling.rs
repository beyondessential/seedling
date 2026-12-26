//! The Seedling metrics that describe what Seedling itself holds and does.

use std::{collections::BTreeMap, sync::Arc};

use futures_util::future::{BoxFuture, FutureExt};

use bestool_canopy::schema::CheckResult;

use super::{MetricSource, Reading, registry::name::*};
use crate::{
    oi::state::OiState,
    runtime::{apps::status, backups::Figures, faults},
};

const RESULTS: [&str; 5] = ["passed", "warning", "failed", "broken", "skipped"];
const STATUSES: [&str; 8] = [
    "awaiting_params",
    "not_installed",
    "installing",
    "uninstalling",
    "operating",
    "running",
    "degraded",
    "faulted",
];

pub struct SeedlingSource {
    state: Arc<OiState>,
}

impl SeedlingSource {
    pub fn new(state: Arc<OiState>) -> Self {
        Self { state }
    }
}

/// The name a check's result has as a label of the `seedling_checks` metric.
pub(crate) fn result_name(result: &CheckResult) -> &'static str {
    match result {
        CheckResult::Passed => "passed",
        CheckResult::Warning => "warning",
        CheckResult::Failed => "failed",
        CheckResult::Broken => "broken",
        CheckResult::Skipped => "skipped",
    }
}

fn check_counts(source: &str, results: impl IntoIterator<Item = String>) -> Vec<Reading> {
    let mut counts: BTreeMap<String, f64> = BTreeMap::new();
    for result in results {
        *counts.entry(result).or_default() += 1.0;
    }
    RESULTS
        .iter()
        .map(|result| {
            Reading::new(
                SEEDLING_CHECKS,
                [("source", source), ("result", result)],
                counts.get(*result).copied().unwrap_or(0.0),
            )
        })
        .collect()
}

// spec: MTR#seedling-metrics
fn backup_readings(figures: &[Figures]) -> Vec<Reading> {
    let mut readings = Vec::new();
    for f in figures {
        let of_source = |metric, value| {
            Reading::new(metric, [("type", f.source.backup_type())], value)
                .labelled("instance", f.source.instance())
        };
        for (outcome, count) in f.runs {
            readings.push(
                of_source(SEEDLING_BACKUP_RUNS_TOTAL, count as f64)
                    .labelled("outcome", Some(outcome)),
            );
        }
        readings.push(of_source(
            SEEDLING_BACKUP_UPLOADED_BYTES_TOTAL,
            f.uploaded_bytes as f64,
        ));
        if let Some(age) = f.last_success_age {
            readings.push(of_source(SEEDLING_BACKUP_LAST_SUCCESS_AGE_SECONDS, age));
        }
        if let Some(took) = f.last_duration {
            readings.push(of_source(SEEDLING_BACKUP_DURATION_SECONDS, took));
        }
    }
    readings
}

impl MetricSource for SeedlingSource {
    fn name(&self) -> &'static str {
        "seedling"
    }

    fn read(&self) -> BoxFuture<'static, Vec<Reading>> {
        let state = Arc::clone(&self.state);
        async move {
            let mut readings = Vec::new();

            // spec: MTR#seedling-metrics
            let snapshot = state.host.latest();
            if snapshot.checked_at.is_some() {
                let results = snapshot.checks.iter().filter_map(|check| {
                    check
                        .to_health_check()
                        .result
                        .as_ref()
                        .map(|result| result_name(result).to_owned())
                });
                readings.extend(check_counts("host", results));
            }
            let seedling = state.metrics.seedling_checks.read().clone();
            if !seedling.is_empty() {
                readings.extend(check_counts("seedling", seedling));
            }

            match status::all(&state.registry, &state.scheduler, &state.db) {
                Ok(apps) => {
                    let mut by_status: BTreeMap<&str, f64> = BTreeMap::new();
                    for (_, status) in &apps {
                        *by_status.entry(status.name()).or_default() += 1.0;
                    }
                    for name in STATUSES {
                        readings.push(Reading::new(
                            SEEDLING_APPS,
                            [("status", name)],
                            by_status.get(name).copied().unwrap_or(0.0),
                        ));
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "cannot read the apps' status for the metrics")
                }
            }

            match state.db.call(faults::count_active_faults) {
                Ok(count) => readings.push(Reading::new(SEEDLING_ACTIVE_FAULTS, [], count as f64)),
                Err(e) => {
                    tracing::warn!(error = %e, "cannot count the active faults for the metrics")
                }
            }
            let operating = usize::from(state.scheduler.lock().active().is_some());
            readings.push(Reading::new(
                SEEDLING_ACTIVE_OPERATIONS,
                [],
                operating as f64,
            ));

            readings.push(Reading::new(
                SEEDLING_RECONCILE_ITERATIONS_TOTAL,
                [],
                state.metrics.reconcile.iterations() as f64,
            ));
            readings.push(Reading::new(
                SEEDLING_RECONCILE_SECONDS_TOTAL,
                [],
                state.metrics.reconcile.seconds(),
            ));

            let backups = Arc::clone(&state.backups);
            match tokio::task::spawn_blocking(move || backups.figures()).await {
                Ok(figures) => readings.extend(backup_readings(&figures)),
                Err(e) => tracing::warn!(error = %e, "cannot read the backups for the metrics"),
            }
            readings
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use seedling_protocol::names::AppName;

    use super::*;
    use crate::runtime::backups::{BackupSource, OwnType};

    // spec: MTR#seedling-metrics
    #[test]
    fn every_result_has_a_count_including_zero() {
        let readings = check_counts("host", ["passed", "passed", "failed"].map(str::to_owned));
        let count = |result: &str| {
            readings
                .iter()
                .find(|r| r.labels["result"] == result)
                .map(|r| r.value)
        };
        assert_eq!(count("passed"), Some(2.0));
        assert_eq!(count("failed"), Some(1.0));
        assert_eq!(count("broken"), Some(0.0));
        assert_eq!(readings.len(), 5);
    }

    // spec: MTR#seedling-metrics
    #[test]
    fn a_backup_type_without_a_success_or_an_ended_run_has_no_sample_of_either() {
        let readings = backup_readings(&[Figures {
            source: OwnType::Logs.into(),
            runs: [("success", 0), ("failure", 2), ("skipped", 0)],
            uploaded_bytes: 0,
            last_success_age: None,
            last_duration: Some(3.0),
        }]);
        let names: Vec<_> = readings.iter().map(|r| r.metric).collect();
        assert!(!names.contains(&SEEDLING_BACKUP_LAST_SUCCESS_AGE_SECONDS));
        assert!(names.contains(&SEEDLING_BACKUP_DURATION_SECONDS));
        let failures = readings
            .iter()
            .find(|r| r.metric == SEEDLING_BACKUP_RUNS_TOTAL && r.labels["outcome"] == "failure")
            .map(|r| r.value);
        assert_eq!(failures, Some(2.0));
        assert_eq!(
            readings
                .iter()
                .filter(|r| r.metric == SEEDLING_BACKUP_RUNS_TOTAL)
                .count(),
            3,
            "every outcome has a series, at zero until a run ends with it"
        );
        assert!(readings.iter().all(|r| !r.labels.contains_key("instance")));
    }

    // spec: MTR#seedling-metrics
    #[test]
    fn an_app_backups_series_are_labelled_with_its_app() {
        let readings = backup_readings(&[Figures {
            source: BackupSource::App {
                app: AppName::new_unchecked("clinic"),
                backup_type: "media".into(),
            },
            runs: [("success", 1), ("failure", 0), ("skipped", 0)],
            uploaded_bytes: 9,
            last_success_age: Some(1.0),
            last_duration: Some(3.0),
        }]);
        assert_eq!(readings.len(), 6);
        for reading in readings {
            assert_eq!(reading.labels["type"], "media");
            assert_eq!(reading.labels["instance"], "clinic", "{}", reading.metric);
        }
    }
}
