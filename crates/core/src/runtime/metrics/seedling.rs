//! The Seedling metrics that describe what Seedling itself holds and does.

use std::{collections::BTreeMap, sync::Arc};

use futures_util::future::{BoxFuture, FutureExt};

use bestool_canopy::schema::CheckResult;

use super::{MetricSource, Reading, registry::name::*};
use crate::{
    oi::state::OiState,
    runtime::{apps::status, faults},
};

const RESULTS: [&str; 5] = ["passed", "warning", "failed", "broken", "skipped"];
const STATUSES: [&str; 7] = [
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
            readings
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
