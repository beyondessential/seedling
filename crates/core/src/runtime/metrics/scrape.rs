//! Reading a Prometheus text exposition into the sums the metrics need.

use std::collections::{BTreeMap, HashMap};

use prometheus_parse::{Sample, Scrape, Value};

use super::histogram::Buckets;

pub fn parse(text: &str) -> Result<Scrape, String> {
    Scrape::parse(text.lines().map(|line| Ok(line.to_owned())))
        .map_err(|e| format!("cannot read the metrics: {e}"))
}

fn number(sample: &Sample) -> Option<f64> {
    match sample.value {
        Value::Counter(v) | Value::Gauge(v) | Value::Untyped(v) => Some(v),
        Value::Histogram(_) | Value::Summary(_) => None,
    }
}

/// The values of the samples named `metric`, summed by the value of the label
/// `by`; samples without the label are left out.
pub fn sum_by(scrape: &Scrape, metric: &str, by: &str) -> BTreeMap<String, f64> {
    let mut sums = BTreeMap::new();
    for sample in scrape.samples.iter().filter(|s| s.metric == metric) {
        if let (Some(value), Some(key)) = (number(sample), sample.labels.get(by)) {
            *sums.entry(key.to_owned()).or_insert(0.0) += value;
        }
    }
    sums
}

/// The samples named `metric` that carry both the labels `first` and
/// `second`, each as its two label values and its value; samples without both
/// labels are left out.
///
/// The caller sums them itself, so a label value it does not keep costs it
/// nothing.
pub fn pairs<'a>(
    scrape: &'a Scrape,
    metric: &'a str,
    first: &'a str,
    second: &'a str,
) -> impl Iterator<Item = (&'a str, &'a str, f64)> {
    scrape
        .samples
        .iter()
        .filter(move |s| s.metric == metric)
        .filter_map(move |s| Some((s.labels.get(first)?, s.labels.get(second)?, number(s)?)))
}

/// The sum of the values of every sample named `metric`.
pub fn total(scrape: &Scrape, metric: &str) -> Option<f64> {
    let mut values = scrape
        .samples
        .iter()
        .filter(|s| s.metric == metric)
        .filter_map(number)
        .peekable();
    values.peek()?;
    Some(values.sum())
}

/// The histograms named `metric`, their buckets added together under the key
/// `key` gives the value of the label `by`, or `""` where `by` is `None`.
///
/// A value `key` gives no key for is never merged, so a histogram the caller
/// discards costs it nothing.
pub fn histograms<'k>(
    scrape: &Scrape,
    metric: &str,
    by: Option<&str>,
    key: impl Fn(&str) -> Option<&'k str>,
) -> HashMap<String, Buckets> {
    let mut merged: HashMap<&'k str, BTreeMap<u64, (f64, f64)>> = HashMap::new();
    for sample in scrape.samples.iter().filter(|s| s.metric == metric) {
        let Value::Histogram(counts) = &sample.value else {
            continue;
        };
        let value = match by {
            Some(label) => match sample.labels.get(label) {
                Some(value) => value,
                None => continue,
            },
            None => "",
        };
        let Some(key) = key(value) else {
            continue;
        };
        let buckets = merged.entry(key).or_default();
        for count in counts {
            let entry = buckets
                .entry(count.less_than.to_bits())
                .or_insert((count.less_than, 0.0));
            entry.1 += count.count;
        }
    }
    merged
        .into_iter()
        .map(|(key, buckets)| {
            let mut buckets: Buckets = buckets.into_values().collect();
            buckets.sort_by(|a, b| a.0.total_cmp(&b.0));
            (key.to_owned(), buckets)
        })
        .collect()
}

/// The class of an HTTP status code as `1xx` to `5xx`, or `None` for a value
/// that is not a status code.
pub fn status_class(code: &str) -> Option<&'static str> {
    match code.parse::<u16>().ok()? {
        100..=199 => Some("1xx"),
        200..=299 => Some("2xx"),
        300..=399 => Some("3xx"),
        400..=499 => Some("4xx"),
        500..=599 => Some("5xx"),
        _ => None,
    }
}

/// Every status class, in order.
pub const CLASSES: [&str; 5] = ["1xx", "2xx", "3xx", "4xx", "5xx"];

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "\
# HELP caddy_http_request_duration_seconds d
# TYPE caddy_http_request_duration_seconds histogram
caddy_http_request_duration_seconds_bucket{code=\"200\",handler=\"reverse_proxy\",host=\"a.example\",le=\"0.1\"} 4
caddy_http_request_duration_seconds_bucket{code=\"200\",handler=\"reverse_proxy\",host=\"a.example\",le=\"+Inf\"} 5
caddy_http_request_duration_seconds_sum{code=\"200\",handler=\"reverse_proxy\",host=\"a.example\"} 0.5
caddy_http_request_duration_seconds_count{code=\"200\",handler=\"reverse_proxy\",host=\"a.example\"} 5
caddy_http_request_duration_seconds_bucket{code=\"404\",handler=\"static_response\",host=\"a.example\",le=\"0.1\"} 1
caddy_http_request_duration_seconds_bucket{code=\"404\",handler=\"static_response\",host=\"a.example\",le=\"+Inf\"} 1
caddy_http_request_duration_seconds_sum{code=\"404\",handler=\"static_response\",host=\"a.example\"} 0.01
caddy_http_request_duration_seconds_count{code=\"404\",handler=\"static_response\",host=\"a.example\"} 1
";

    #[test]
    fn counts_are_summed_by_label() {
        let scrape = parse(TEXT).unwrap();
        let by_code = sum_by(&scrape, "caddy_http_request_duration_seconds_count", "code");
        assert_eq!(by_code["200"], 5.0);
        assert_eq!(by_code["404"], 1.0);
    }

    #[test]
    fn histogram_buckets_are_added_across_the_other_labels() {
        let scrape = parse(TEXT).unwrap();
        let hists = histograms(
            &scrape,
            "caddy_http_request_duration_seconds",
            Some("host"),
            |host| (host == "a.example").then_some("a.example"),
        );
        assert_eq!(hists["a.example"], vec![(0.1, 5.0), (f64::INFINITY, 6.0)]);
    }

    #[test]
    fn a_histogram_whose_key_is_refused_is_not_merged() {
        let scrape = parse(TEXT).unwrap();
        let hists = histograms(
            &scrape,
            "caddy_http_request_duration_seconds",
            Some("host"),
            |host| (host != "a.example").then_some("kept"),
        );
        assert!(hists.is_empty(), "{hists:?}");
    }

    #[test]
    fn a_metric_that_is_not_there_has_no_total() {
        let scrape = parse(TEXT).unwrap();
        assert_eq!(total(&scrape, "nothing"), None);
        assert_eq!(
            total(&scrape, "caddy_http_request_duration_seconds_sum"),
            Some(0.51)
        );
    }

    #[test]
    fn status_codes_are_classed() {
        assert_eq!(status_class("204"), Some("2xx"));
        assert_eq!(status_class("502"), Some("5xx"));
        assert_eq!(status_class("0"), None);
        assert_eq!(status_class("abc"), None);
    }
}
