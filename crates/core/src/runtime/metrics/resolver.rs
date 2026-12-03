//! The resolver metrics, read from the resolver's own metrics.

use std::{collections::HashMap, sync::Arc, time::Duration};

use futures_util::future::{BoxFuture, FutureExt};
use parking_lot::Mutex;

use super::{
    MetricSource, Reading,
    histogram::{self, Percentiles},
    registry::name::*,
    scrape,
};
use crate::{oi::state::OiState, system::resolver::resolver_addr};

/// The port the resolver serves its metrics on.
// spec: MTR#seedling-metrics
pub const METRICS_PORT: u16 = 9153;

const RESPONSES: &str = "coredns_dns_responses_total";
const CACHE_HITS: &str = "coredns_cache_hits_total";
const LATENCY: &str = "coredns_dns_request_duration_seconds";

const NAMED_RCODES: [&str; 4] = ["NOERROR", "NXDOMAIN", "SERVFAIL", "REFUSED"];
const SCRAPE_BOUND: Duration = Duration::from_secs(10);

pub struct ResolverSource {
    state: Arc<OiState>,
    client: reqwest::Client,
    latency: Arc<Mutex<Percentiles<String>>>,
}

impl ResolverSource {
    pub fn new(state: Arc<OiState>) -> Self {
        Self {
            state,
            client: reqwest::Client::builder()
                .timeout(SCRAPE_BOUND)
                .build()
                .expect("a plain HTTP client builds"),
            latency: Arc::default(),
        }
    }
}

impl MetricSource for ResolverSource {
    fn name(&self) -> &'static str {
        "resolver"
    }

    fn read(&self) -> BoxFuture<'static, Vec<Reading>> {
        let url = format!(
            "http://[{}]:{METRICS_PORT}/metrics",
            resolver_addr(&self.state.node_prefix)
        );
        let client = self.client.clone();
        let latency = Arc::clone(&self.latency);
        async move {
            let text = scrape_text(&client, &url).await;
            histogram::scrape_readings("resolver", text, &latency, readings)
        }
        .boxed()
    }
}

async fn scrape_text(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let response = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("the resolver answered {}", response.status()));
    }
    response.text().await.map_err(|e| e.to_string())
}

/// The readings of one scrape of the resolver's metrics.
// spec: MTR#seedling-metrics
pub fn readings(text: &str, latency: &mut Percentiles<String>) -> Result<Vec<Reading>, String> {
    let scrape = scrape::parse(text)?;
    let mut readings = Vec::new();

    // A scrape with no response sample at all says nothing of the response
    // codes, so they are left out rather than read as zero.
    let by_rcode = scrape::sum_by(&scrape, RESPONSES, "rcode");
    if !by_rcode.is_empty() {
        for rcode in NAMED_RCODES {
            let count = by_rcode.get(rcode).copied().unwrap_or(0.0);
            readings.push(Reading::new(
                SEEDLING_DNS_QUERIES_TOTAL,
                [("rcode", rcode)],
                count,
            ));
        }
        let other: f64 = by_rcode
            .iter()
            .filter(|(rcode, _)| !NAMED_RCODES.contains(&rcode.as_str()))
            .map(|(_, count)| count)
            .sum();
        readings.push(Reading::new(
            SEEDLING_DNS_QUERIES_TOTAL,
            [("rcode", "other")],
            other,
        ));
    }

    if let Some(hits) = scrape::total(&scrape, CACHE_HITS) {
        readings.push(Reading::new(SEEDLING_DNS_CACHE_HITS_TOTAL, [], hits));
    }

    let histograms = scrape::histograms(&scrape, LATENCY, None, |_| Some(""));
    for (_, values) in latency.advance(histograms) {
        readings.extend(histogram::readings(
            SEEDLING_DNS_LATENCY_SECONDS,
            &Default::default(),
            values,
        ));
    }
    Ok(readings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(noerror: u32, nxdomain: u32, formerr: u32, fast: u32, total: u32) -> String {
        format!(
            "\
# TYPE coredns_dns_responses_total counter
coredns_dns_responses_total{{rcode=\"NOERROR\",server=\"dns://:53\",zone=\".\"}} {noerror}
coredns_dns_responses_total{{rcode=\"NXDOMAIN\",server=\"dns://:53\",zone=\".\"}} {nxdomain}
coredns_dns_responses_total{{rcode=\"FORMERR\",server=\"dns://:53\",zone=\".\"}} {formerr}
# TYPE coredns_cache_hits_total counter
coredns_cache_hits_total{{server=\"dns://:53\",type=\"success\"}} 4
coredns_cache_hits_total{{server=\"dns://:53\",type=\"denial\"}} 1
# TYPE coredns_dns_request_duration_seconds histogram
coredns_dns_request_duration_seconds_bucket{{server=\"dns://:53\",zone=\".\",le=\"0.01\"}} {fast}
coredns_dns_request_duration_seconds_bucket{{server=\"dns://:53\",zone=\".\",le=\"+Inf\"}} {total}
coredns_dns_request_duration_seconds_sum{{server=\"dns://:53\",zone=\".\"}} 1
coredns_dns_request_duration_seconds_count{{server=\"dns://:53\",zone=\".\"}} {total}
"
        )
    }

    fn value(readings: &[Reading], metric: &str, labels: &[(&str, &str)]) -> Option<f64> {
        readings
            .iter()
            .find(|r| {
                r.metric == metric
                    && labels
                        .iter()
                        .all(|(k, v)| r.labels.get(*k).map(String::as_str) == Some(*v))
            })
            .map(|r| r.value)
    }

    // spec: MTR#seedling-metrics
    #[test]
    fn response_codes_outside_the_named_four_are_other_and_absent_ones_are_zero() {
        let mut latency = Percentiles::default();
        let r = readings(&text(10, 3, 2, 5, 5), &mut latency).unwrap();
        let rcode = |c| value(&r, SEEDLING_DNS_QUERIES_TOTAL, &[("rcode", c)]);
        assert_eq!(rcode("NOERROR"), Some(10.0));
        assert_eq!(rcode("NXDOMAIN"), Some(3.0));
        assert_eq!(rcode("SERVFAIL"), Some(0.0));
        assert_eq!(rcode("REFUSED"), Some(0.0));
        assert_eq!(rcode("other"), Some(2.0));
    }

    // spec: MTR#sampling
    #[test]
    fn a_scrape_with_no_response_sample_records_no_response_code() {
        let mut latency = Percentiles::default();
        let idle = "\
# TYPE coredns_cache_hits_total counter
coredns_cache_hits_total{server=\"dns://:53\",type=\"success\"} 0
";
        let r = readings(idle, &mut latency).unwrap();
        assert!(!r.iter().any(|r| r.metric == SEEDLING_DNS_QUERIES_TOTAL));
        assert_eq!(value(&r, SEEDLING_DNS_CACHE_HITS_TOTAL, &[]), Some(0.0));
    }

    // spec: MTR#seedling-metrics
    #[test]
    fn cache_hits_of_every_type_are_added() {
        let mut latency = Percentiles::default();
        let r = readings(&text(1, 1, 0, 1, 1), &mut latency).unwrap();
        assert_eq!(value(&r, SEEDLING_DNS_CACHE_HITS_TOTAL, &[]), Some(5.0));
    }

    // spec: MTR#seedling-metrics
    #[test]
    fn latency_percentiles_come_from_the_change_between_scrapes() {
        let mut latency = Percentiles::default();
        let first = readings(&text(1, 0, 0, 5, 5), &mut latency).unwrap();
        assert!(value(&first, SEEDLING_DNS_LATENCY_SECONDS, &[]).is_none());
        let second = readings(&text(1, 0, 0, 15, 15), &mut latency).unwrap();
        let p99 = value(
            &second,
            SEEDLING_DNS_LATENCY_SECONDS,
            &[("quantile", "0.99")],
        )
        .unwrap();
        assert!(p99 <= 0.01, "{p99}");
    }
}
