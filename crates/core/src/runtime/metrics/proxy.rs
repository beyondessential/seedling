//! The proxy metrics, read from the proxy's own metrics.

use std::{borrow::Cow, collections::HashMap, sync::Arc};

use futures_util::future::{BoxFuture, FutureExt};
use parking_lot::Mutex;

use super::{
    MetricSource, Reading,
    histogram::{self, Percentiles},
    registry::name::*,
    scrape::{self, CLASSES},
};
use crate::{
    defs::resource::Resource,
    oi::state::OiState,
    runtime::{apps::AppPhase, site_ingresses},
};

const REQUESTS: &str = "caddy_http_request_duration_seconds_count";
const LATENCY: &str = "caddy_http_request_duration_seconds";
const REQUEST_BYTES: &str = "caddy_http_request_size_bytes_sum";
const RESPONSE_BYTES: &str = "caddy_http_response_size_bytes_sum";

pub struct ProxySource {
    state: Arc<OiState>,
    latency: Arc<Mutex<Percentiles<String>>>,
}

impl ProxySource {
    pub fn new(state: Arc<OiState>) -> Self {
        Self {
            state,
            latency: Arc::default(),
        }
    }

    /// The app each recorded ingress hostname belongs to, empty for a site
    /// ingress's, keyed by the hostname in lower case.
    ///
    /// A hostname that is not recorded is not matched by its shape.
    // spec: MTR#ingress-metrics
    fn hostnames(&self) -> HashMap<String, String> {
        let mut hosts = HashMap::new();
        {
            let registry = self.state.registry.read();
            for entry in registry.iter() {
                if *entry.phase.lock() == AppPhase::NotInstalled {
                    continue;
                }
                let def = entry.app.def.load();
                for resource in def.resources.values() {
                    if let Resource::Ingress(ingress) = resource {
                        let hostname = ingress.def.lock().hostname.to_lowercase();
                        hosts.insert(hostname, entry.name.to_string());
                    }
                }
            }
        }
        match self.state.db.call(site_ingresses::list) {
            Ok(sites) => {
                for site in sites {
                    hosts.entry(site.hostname.to_lowercase()).or_default();
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the site ingresses for the ingress metrics");
            }
        }
        hosts
    }
}

impl MetricSource for ProxySource {
    fn name(&self) -> &'static str {
        "proxy"
    }

    fn read(&self) -> BoxFuture<'static, Vec<Reading>> {
        let state = Arc::clone(&self.state);
        let latency = Arc::clone(&self.latency);
        let hosts = self.hostnames();
        async move {
            let text = state
                .driver
                .proxy
                .metrics_text()
                .await
                .map_err(|e| e.to_string());
            histogram::scrape_readings("proxy", text, &latency, |text, latency| {
                readings(text, &hosts, latency)
            })
        }
        .boxed()
    }
}

/// The readings of one scrape of the proxy's metrics.
///
/// `hosts` maps each recorded hostname, in lower case, to its app. Requests
/// for a hostname that is not recorded count towards the proxy's totals only.
// spec: MTR#ingress-metrics
// spec: MTR#seedling-metrics
pub fn readings(
    text: &str,
    hosts: &HashMap<String, String>,
    latency: &mut Percentiles<String>,
) -> Result<Vec<Reading>, String> {
    let scrape = scrape::parse(text)?;
    let mut readings = Vec::new();

    // The proxy reports a series per `Host` header it is sent, which a remote
    // client chooses, so only a recorded hostname is held per host; the rest
    // count towards the proxy's own totals and are not kept. A header naming a
    // recorded hostname in another case or with a port counts for that
    // hostname, under its recorded name.
    let recorded = |host: &str| {
        hosts
            .get_key_value(hostname_of(host).as_ref())
            .map(|(hostname, _)| hostname.as_str())
    };
    let mut proxy_classes = None::<[f64; 5]>;
    let mut host_classes: HashMap<&str, [f64; 5]> = HashMap::new();
    for (host, code, count) in scrape::pairs(&scrape, REQUESTS, "host", "code") {
        let proxy_classes = proxy_classes.get_or_insert_default();
        let Some(class) = scrape::status_class(code) else {
            continue;
        };
        let at = CLASSES.iter().position(|c| *c == class).expect("a class");
        proxy_classes[at] += count;
        if let Some(hostname) = recorded(host) {
            host_classes.entry(hostname).or_default()[at] += count;
        }
    }
    // A scrape with no request sample at all says nothing of the classes, so
    // they are left out rather than read as zero.
    for (class, total) in CLASSES.iter().zip(proxy_classes.into_iter().flatten()) {
        readings.push(Reading::new(
            SEEDLING_PROXY_REQUESTS_TOTAL,
            [("class", class)],
            total,
        ));
    }
    for (host, classes) in &host_classes {
        let app = &hosts[*host];
        for (class, total) in CLASSES.iter().zip(classes) {
            readings.push(Reading::new(
                INGRESS_REQUESTS_TOTAL,
                [("app", app), ("hostname", host), ("class", class)],
                *total,
            ));
        }
    }

    if let Some(bytes) = scrape::total(&scrape, REQUEST_BYTES) {
        readings.push(Reading::new(SEEDLING_PROXY_RECEIVED_BYTES_TOTAL, [], bytes));
    }
    if let Some(bytes) = scrape::total(&scrape, RESPONSE_BYTES) {
        readings.push(Reading::new(SEEDLING_PROXY_SENT_BYTES_TOTAL, [], bytes));
    }

    let histograms = scrape::histograms(&scrape, LATENCY, Some("host"), recorded);
    for (host, values) in latency.advance(histograms) {
        let app = &hosts[&host];
        let labels = [("app", app.as_str()), ("hostname", host.as_str())]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        readings.extend(histogram::readings(
            INGRESS_LATENCY_SECONDS,
            &labels,
            values,
        ));
    }
    Ok(readings)
}

/// The hostname a `Host` header names, in lower case and without its port or
/// the brackets round an IPv6 literal.
fn hostname_of(host: &str) -> Cow<'_, str> {
    let name = match host.rsplit_once(':') {
        Some((name, port))
            if !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit())
                && (name.starts_with('[') || !name.contains(':')) =>
        {
            name
        }
        _ => host,
    };
    let name = name
        .strip_prefix('[')
        .and_then(|name| name.strip_suffix(']'))
        .unwrap_or(name);
    if name.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(web_200: u32, web_500: u32, other_404: u32, fast: u32, slow: u32) -> String {
        format!(
            "\
# TYPE caddy_http_request_duration_seconds histogram
caddy_http_request_duration_seconds_bucket{{code=\"200\",host=\"web.example\",le=\"0.1\"}} {fast}
caddy_http_request_duration_seconds_bucket{{code=\"200\",host=\"web.example\",le=\"1\"}} {web_200}
caddy_http_request_duration_seconds_bucket{{code=\"200\",host=\"web.example\",le=\"+Inf\"}} {web_200}
caddy_http_request_duration_seconds_sum{{code=\"200\",host=\"web.example\"}} 1
caddy_http_request_duration_seconds_count{{code=\"200\",host=\"web.example\"}} {web_200}
caddy_http_request_duration_seconds_bucket{{code=\"500\",host=\"web.example\",le=\"0.1\"}} 0
caddy_http_request_duration_seconds_bucket{{code=\"500\",host=\"web.example\",le=\"1\"}} {slow}
caddy_http_request_duration_seconds_bucket{{code=\"500\",host=\"web.example\",le=\"+Inf\"}} {web_500}
caddy_http_request_duration_seconds_sum{{code=\"500\",host=\"web.example\"}} 1
caddy_http_request_duration_seconds_count{{code=\"500\",host=\"web.example\"}} {web_500}
caddy_http_request_duration_seconds_bucket{{code=\"404\",host=\"nobody.example\",le=\"+Inf\"}} {other_404}
caddy_http_request_duration_seconds_count{{code=\"404\",host=\"nobody.example\"}} {other_404}
# TYPE caddy_http_request_size_bytes histogram
caddy_http_request_size_bytes_sum{{code=\"200\",host=\"web.example\"}} 100
# TYPE caddy_http_response_size_bytes histogram
caddy_http_response_size_bytes_sum{{code=\"200\",host=\"web.example\"}} 900
"
        )
    }

    fn hosts() -> HashMap<String, String> {
        HashMap::from([
            ("web.example".to_owned(), "shop".to_owned()),
            ("site.example".to_owned(), String::new()),
        ])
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

    // spec: MTR#ingress-metrics
    #[test]
    fn requests_are_counted_per_hostname_and_class_with_the_app_it_belongs_to() {
        let mut latency = Percentiles::default();
        let r = readings(&text(10, 2, 7, 5, 2), &hosts(), &mut latency).unwrap();
        let ok = [
            ("app", "shop"),
            ("hostname", "web.example"),
            ("class", "2xx"),
        ];
        assert_eq!(value(&r, INGRESS_REQUESTS_TOTAL, &ok), Some(10.0));
        let bad = [("hostname", "web.example"), ("class", "5xx")];
        assert_eq!(value(&r, INGRESS_REQUESTS_TOTAL, &bad), Some(2.0));
        let none = [("hostname", "web.example"), ("class", "3xx")];
        assert_eq!(value(&r, INGRESS_REQUESTS_TOTAL, &none), Some(0.0));
    }

    // spec: MTR#ingress-metrics
    #[test]
    fn a_hostname_that_is_not_recorded_has_no_ingress_series_but_counts_for_the_proxy() {
        let mut latency = Percentiles::default();
        let r = readings(&text(10, 2, 7, 5, 2), &hosts(), &mut latency).unwrap();
        assert!(
            !r.iter()
                .any(|r| r.labels.get("hostname").map(String::as_str) == Some("nobody.example"))
        );
        assert_eq!(
            value(&r, SEEDLING_PROXY_REQUESTS_TOTAL, &[("class", "4xx")]),
            Some(7.0)
        );
        assert_eq!(
            value(&r, SEEDLING_PROXY_REQUESTS_TOTAL, &[("class", "2xx")]),
            Some(10.0)
        );
        assert_eq!(
            value(&r, SEEDLING_PROXY_RECEIVED_BYTES_TOTAL, &[]),
            Some(100.0)
        );
        assert_eq!(value(&r, SEEDLING_PROXY_SENT_BYTES_TOTAL, &[]), Some(900.0));
    }

    // spec: MTR#sampling
    #[test]
    fn a_scrape_with_no_request_sample_records_no_request_class() {
        let mut latency = Percentiles::default();
        let idle = "\
# TYPE caddy_http_request_size_bytes histogram
caddy_http_request_size_bytes_sum{code=\"200\",host=\"web.example\"} 0
";
        let r = readings(idle, &hosts(), &mut latency).unwrap();
        assert!(!r.iter().any(|r| r.metric == SEEDLING_PROXY_REQUESTS_TOTAL));
        assert_eq!(
            value(&r, SEEDLING_PROXY_RECEIVED_BYTES_TOTAL, &[]),
            Some(0.0)
        );
    }

    /// The scrape of a proxy sent `flood` requests, each under a hostname of
    /// its own that no ingress records.
    fn flooded(flood: u32) -> String {
        let mut unrecorded = String::new();
        for n in 0..flood {
            unrecorded.push_str(&format!(
                "caddy_http_request_duration_seconds_bucket{{code=\"200\",host=\"{n}.flood.example\",le=\"+Inf\"}} 1\n\
                 caddy_http_request_duration_seconds_sum{{code=\"200\",host=\"{n}.flood.example\"}} 0.01\n\
                 caddy_http_request_duration_seconds_count{{code=\"200\",host=\"{n}.flood.example\"}} 1\n"
            ));
        }
        text(10, 2, 7, 5, 2).replace(
            "# TYPE caddy_http_request_size_bytes histogram",
            &format!("{unrecorded}# TYPE caddy_http_request_size_bytes histogram"),
        )
    }

    // spec: MTR#ingress-metrics
    #[test]
    fn hostnames_that_are_not_recorded_count_for_the_proxy_without_being_held() {
        let mut latency = Percentiles::default();
        let flood = 500;
        let r = readings(&flooded(flood), &hosts(), &mut latency).unwrap();
        assert_eq!(
            value(&r, SEEDLING_PROXY_REQUESTS_TOTAL, &[("class", "2xx")]),
            Some(10.0 + f64::from(flood))
        );
        let ok = [("hostname", "web.example"), ("class", "2xx")];
        assert_eq!(value(&r, INGRESS_REQUESTS_TOTAL, &ok), Some(10.0));
        assert!(!r.iter().any(|r| {
            r.labels
                .get("hostname")
                .is_some_and(|host| host.ends_with("flood.example"))
        }));
        assert_eq!(latency.tracked(), ["web.example".to_owned()]);
    }

    // spec: MTR#ingress-metrics
    #[test]
    fn an_ipv6_literal_hostname_is_matched_without_its_brackets() {
        let mut latency = Percentiles::default();
        let hosts = HashMap::from([("2001:db8::1".to_owned(), "shop".to_owned())]);
        let text = "\
# TYPE caddy_http_request_duration_seconds histogram
caddy_http_request_duration_seconds_count{code=\"200\",host=\"[2001:db8::1]\"} 2
caddy_http_request_duration_seconds_count{code=\"200\",host=\"[2001:db8::1]:8443\"} 3
";
        let r = readings(text, &hosts, &mut latency).unwrap();
        let ok = [("hostname", "2001:db8::1"), ("class", "2xx")];
        assert_eq!(value(&r, INGRESS_REQUESTS_TOTAL, &ok), Some(5.0));
    }

    // spec: MTR#ingress-metrics
    #[test]
    fn a_hostname_is_matched_whatever_its_case_or_port_under_its_recorded_name() {
        let mut latency = Percentiles::default();
        let hosts = HashMap::from([("web.example".to_owned(), "shop".to_owned())]);
        let text = text(3, 0, 0, 3, 0).replace(
            "code=\"200\",host=\"web.example\"",
            "code=\"200\",host=\"Web.Example\"",
        );
        let text = format!(
            "{text}caddy_http_request_duration_seconds_count{{code=\"200\",host=\"web.example:8443\"}} 4\n"
        );
        let r = readings(&text, &hosts, &mut latency).unwrap();
        let ok = [("hostname", "web.example"), ("class", "2xx")];
        assert_eq!(value(&r, INGRESS_REQUESTS_TOTAL, &ok), Some(7.0));
        assert!(!r.iter().any(|r| {
            r.labels
                .get("hostname")
                .is_some_and(|host| host != "web.example")
        }));
        assert_eq!(latency.tracked(), ["web.example".to_owned()]);
    }

    // spec: MTR#ingress-metrics
    #[test]
    fn latency_needs_two_scrapes_and_a_hostname_with_no_new_request_has_none() {
        let mut latency = Percentiles::default();
        let first = readings(&text(10, 0, 0, 10, 0), &hosts(), &mut latency).unwrap();
        assert!(value(&first, INGRESS_LATENCY_SECONDS, &[]).is_none());

        let idle = readings(&text(10, 0, 0, 10, 0), &hosts(), &mut latency).unwrap();
        assert!(value(&idle, INGRESS_LATENCY_SECONDS, &[]).is_none());

        let busy = readings(&text(20, 0, 0, 20, 0), &hosts(), &mut latency).unwrap();
        let p50 = value(&busy, INGRESS_LATENCY_SECONDS, &[("quantile", "0.5")]).unwrap();
        assert!(p50 > 0.0 && p50 <= 0.1, "{p50}");
        assert_eq!(
            busy.iter()
                .filter(|r| r.metric == INGRESS_LATENCY_SECONDS)
                .count(),
            3
        );
    }
}
