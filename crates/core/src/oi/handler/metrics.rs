use jiff::Timestamp;
use seedling_protocol::{
    error::{ErrorCode, OiError},
    metrics::{MetricInfo, MetricPoint, MetricSeries, MetricsList, MetricsQuery, MetricsResult},
};

use super::HandlerResult;
use crate::{
    oi::state::OiState,
    runtime::metrics::{registry, store},
};

fn refuse(message: impl Into<String>) -> OiError {
    OiError::new(ErrorCode::RequirementsInvalid, message)
}

// spec: MTRM#metric-listing
pub(crate) fn list() -> HandlerResult {
    let metrics = registry::ALL
        .iter()
        .map(|metric| MetricInfo {
            name: metric.name.to_owned(),
            kind: metric.kind.as_str().to_owned(),
            description: metric.description.to_owned(),
            labels: metric.labels.iter().map(|&l| l.to_owned()).collect(),
        })
        .collect();
    serde_json::to_value(MetricsList { metrics })
        .map_err(|e| OiError::internal(format!("cannot encode the metrics: {e}")))
}

// spec: MTRM#range-queries
pub(crate) fn query(state: &OiState, params: MetricsQuery) -> HandlerResult {
    let Some(metric) = registry::find(&params.metric) else {
        return Err(refuse(format!(
            "the runtime does not sample a metric named {:?}",
            params.metric
        )));
    };
    if let Some(key) = params
        .labels
        .keys()
        .find(|k| !metric.labels.contains(&k.as_str()))
    {
        return Err(refuse(format!("{} has no label {key:?}", metric.name)));
    }
    let now = Timestamp::now();
    let to = params.to.unwrap_or(now);
    if to <= params.from {
        return Err(refuse("the end of the range is not after its start"));
    }

    let store = state.metrics.store.get().map_err(OiError::internal)?;
    let result = store
        .query(
            now.as_second(),
            &store::Query {
                metric: metric.name,
                labels: &params.labels,
                from: params.from.as_second(),
                to: to.as_second(),
                step: params.step.map(|s| i64::try_from(s).unwrap_or(i64::MAX)),
            },
        )
        .map_err(|e| OiError::internal(format!("cannot read the metrics store: {e}")))?;

    let series = result
        .series
        .into_iter()
        .map(|series| MetricSeries {
            labels: series.labels,
            points: series
                .points
                .into_iter()
                .filter_map(|point| {
                    Some(MetricPoint {
                        at: Timestamp::from_second(point.at).ok()?,
                        min: point.min,
                        max: point.max,
                        avg: point.avg,
                    })
                })
                .collect(),
        })
        .collect();
    serde_json::to_value(MetricsResult {
        metric: metric.name.to_owned(),
        kind: metric.kind.as_str().to_owned(),
        step: u64::try_from(result.step).unwrap_or(0),
        series,
    })
    .map_err(|e| OiError::internal(format!("cannot encode the metrics: {e}")))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{
        oi::test_support::TestOi,
        runtime::metrics::{Labels, counters::Sample, registry::name::HOST_LOAD},
    };

    fn from(secs_ago: i64) -> String {
        jiff::Timestamp::now()
            .checked_sub(jiff::SignedDuration::from_secs(secs_ago))
            .unwrap()
            .to_string()
    }

    // spec: MTRM#metric-listing
    #[test]
    fn the_listing_has_each_metric_with_its_kind_and_labels() {
        let oi = TestOi::new();
        let result = oi.call("/metrics/list", json!({})).unwrap();
        let metrics = result["metrics"].as_array().unwrap();
        let load = metrics.iter().find(|m| m["name"] == "host_load").unwrap();
        assert_eq!(load["kind"], "gauge");
        assert_eq!(load["labels"], json!(["period"]));
        assert!(!load["description"].as_str().unwrap().is_empty());
        let cpu = metrics
            .iter()
            .find(|m| m["name"] == "host_cpu_seconds_total")
            .unwrap();
        assert_eq!(cpu["kind"], "counter");
    }

    // spec: MTRM#range-queries
    #[test]
    fn a_query_is_refused_for_an_unknown_metric_label_or_range() {
        let oi = TestOi::new();
        let unknown = oi.call(
            "/metrics/query",
            json!({"metric": "nope", "from": from(3600)}),
        );
        assert!(unknown.is_err());
        let label = oi.call(
            "/metrics/query",
            json!({"metric": "host_load", "labels": {"zone": "a"}, "from": from(3600)}),
        );
        assert!(label.is_err());
        let backwards = oi.call(
            "/metrics/query",
            json!({"metric": "host_load", "from": from(60), "to": from(3600)}),
        );
        assert!(backwards.is_err());
        let empty = oi
            .call(
                "/metrics/query",
                json!({"metric": "host_load", "from": "2026-01-01T00:00:00Z", "to": "2026-01-01T00:00:00Z"}),
            )
            ;
        assert!(empty.is_err());
    }

    // spec: MTRM#range-queries
    #[test]
    fn a_query_returns_the_series_with_points_and_those_without() {
        let oi = TestOi::new();
        let store = oi.state.metrics.store.get().unwrap();
        let now = jiff::Timestamp::now().as_second();
        let sample = |period: &str, value| Sample {
            metric: HOST_LOAD,
            labels: Labels::from([("period".to_owned(), period.to_owned())]),
            value,
        };
        store.record(now - 120, &[sample("1m", 1.5)]).unwrap();
        store.record(now - 3000000, &[sample("5m", 2.0)]).unwrap();

        let result = oi
            .call(
                "/metrics/query",
                json!({"metric": "host_load", "from": from(3600)}),
            )
            .unwrap();
        assert_eq!(result["metric"], "host_load");
        assert_eq!(result["kind"], "gauge");
        let series = result["series"].as_array().unwrap();
        assert_eq!(series.len(), 2);
        let one = series
            .iter()
            .find(|s| s["labels"]["period"] == "1m")
            .unwrap();
        assert_eq!(one["points"].as_array().unwrap().len(), 1);
        assert_eq!(one["points"][0]["avg"], 1.5);
        assert_eq!(one["points"][0]["min"], 1.5);
        let five = series
            .iter()
            .find(|s| s["labels"]["period"] == "5m")
            .unwrap();
        assert!(five["points"].as_array().unwrap().is_empty());

        let filtered = oi
            .call(
                "/metrics/query",
                json!({"metric": "host_load", "labels": {"period": "1m"}, "from": from(3600)}),
            )
            .unwrap();
        assert_eq!(filtered["series"].as_array().unwrap().len(), 1);
    }

    // spec: MTRM#range-queries
    #[test]
    fn a_step_too_long_to_hold_is_answered_with_one_point() {
        let oi = TestOi::new();
        let store = oi.state.metrics.store.get().unwrap();
        let now = jiff::Timestamp::now().as_second();
        store
            .record(
                now - 120,
                &[Sample {
                    metric: HOST_LOAD,
                    labels: Labels::from([("period".to_owned(), "1m".to_owned())]),
                    value: 1.5,
                }],
            )
            .unwrap();
        for step in [i64::MAX as u64, u64::MAX] {
            let result = oi
                .call(
                    "/metrics/query",
                    json!({"metric": "host_load", "from": from(3600), "step": step}),
                )
                .unwrap();
            assert_eq!(result["step"], i64::MAX / 60 * 60);
            assert_eq!(result["series"][0]["points"].as_array().unwrap().len(), 1);
        }
    }
}
