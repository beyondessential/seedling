//! Percentiles over the change in a Prometheus histogram between two ticks.

use std::{collections::HashMap, hash::Hash};

use parking_lot::Mutex;

use super::{Labels, Reading};

/// The percentiles the runtime samples, as the label value and the quantile.
pub const QUANTILES: [(&str, f64); 3] = [("0.5", 0.5), ("0.95", 0.95), ("0.99", 0.99)];

/// A histogram's cumulative buckets: each upper bound and the count of
/// observations at or below it, in ascending order of bound, ending with the
/// unbounded bucket.
pub type Buckets = Vec<(f64, f64)>;

/// The `q` quantile of the observations `buckets` hold, interpolated linearly
/// within the bucket it falls in, as `histogram_quantile` does.
///
/// A quantile in the unbounded bucket is the upper bound of the last bounded
/// one. `None` where the buckets hold no observation.
// spec: MTR#ingress-metrics
pub fn quantile(buckets: &[(f64, f64)], q: f64) -> Option<f64> {
    let total = buckets.last()?.1;
    if total <= 0.0 {
        return None;
    }
    let rank = q * total;
    let at = buckets.iter().position(|&(_, count)| count >= rank)?;
    let (bound, count) = buckets[at];
    if bound.is_infinite() {
        return at
            .checked_sub(1)
            .map(|before| buckets[before].0)
            .or(Some(0.0));
    }
    let (lower, below) = match at.checked_sub(1) {
        Some(before) => buckets[before],
        None => (0.0, 0.0),
    };
    if count == below {
        return Some(bound);
    }
    Some(lower + (bound - lower) * (rank - below) / (count - below))
}

/// The change from `before` to `now`, bucket by bucket. `None` where the
/// histogram has been reset or changed shape.
fn change(before: &[(f64, f64)], now: &[(f64, f64)]) -> Option<Buckets> {
    if before.len() != now.len() {
        return None;
    }
    before
        .iter()
        .zip(now)
        .map(|(&(was, then), &(bound, count))| {
            (was == bound && count >= then).then_some((bound, count - then))
        })
        .collect()
}

/// The previous buckets of each histogram, held in memory only, so the first
/// tick after a start has no percentile.
#[derive(Debug)]
pub struct Percentiles<K> {
    previous: HashMap<K, Buckets>,
}

impl<K> Default for Percentiles<K> {
    fn default() -> Self {
        Self {
            previous: HashMap::new(),
        }
    }
}

impl<K: Hash + Eq + Clone> Percentiles<K> {
    /// The percentiles of the observations since the previous tick of every
    /// histogram in `now`, and forget the histograms not in it.
    // spec: MTR#ingress-metrics
    pub fn advance(&mut self, now: HashMap<K, Buckets>) -> HashMap<K, [f64; 3]> {
        let mut out = HashMap::new();
        for (key, buckets) in &now {
            let Some(before) = self.previous.get(key) else {
                continue;
            };
            let Some(delta) = change(before, buckets) else {
                continue;
            };
            let values = QUANTILES.map(|(_, q)| quantile(&delta, q));
            if let [Some(a), Some(b), Some(c)] = values {
                out.insert(key.clone(), [a, b, c]);
            }
        }
        self.previous = now;
        out
    }

    /// The keys whose buckets are held from the previous tick.
    #[cfg(test)]
    pub(super) fn tracked(&self) -> Vec<K> {
        self.previous.keys().cloned().collect()
    }
}

/// The readings `read` takes from one scrape of `source`'s metrics, with the
/// histograms `latency` holds from the scrape before. A scrape that could not
/// be fetched or read yields no reading and drops the held histograms, so the
/// next percentiles do not span the gap.
// spec: MTR#sampling
pub fn scrape_readings<K: Hash + Eq + Clone>(
    source: &str,
    text: Result<String, String>,
    latency: &Mutex<Percentiles<K>>,
    read: impl FnOnce(&str, &mut Percentiles<K>) -> Result<Vec<Reading>, String>,
) -> Vec<Reading> {
    let mut latency = latency.lock();
    let text = match text {
        Ok(text) => text,
        Err(why) => {
            tracing::debug!(%source, error = %why, "the metrics cannot be fetched");
            latency.advance(HashMap::new());
            return Vec::new();
        }
    };
    match read(&text, &mut latency) {
        Ok(readings) => readings,
        Err(why) => {
            tracing::warn!(%source, error = %why, "cannot read the scraped metrics");
            latency.advance(HashMap::new());
            Vec::new()
        }
    }
}

/// The three percentile readings of one histogram as the gauge `metric`
/// carries them, under `labels` and a `quantile` label.
pub fn readings(metric: &'static str, labels: &Labels, values: [f64; 3]) -> Vec<Reading> {
    QUANTILES
        .iter()
        .zip(values)
        .map(|(&(label, _), value)| {
            let mut reading = Reading::new(metric, [], value);
            reading.labels = labels.clone();
            reading
                .labels
                .insert("quantile".to_owned(), label.to_owned());
            reading
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const INF: f64 = f64::INFINITY;

    // spec: MTR#sampling
    #[test]
    fn a_scrape_that_cannot_be_read_drops_the_held_histograms() {
        let latency = Mutex::new(Percentiles::default());
        latency
            .lock()
            .advance(HashMap::from([("a", vec![(1.0, 1.0), (INF, 1.0)])]));
        let readings = scrape_readings("test", Ok("garbled".to_owned()), &latency, |_, _| {
            Err("unreadable".to_owned())
        });
        assert!(readings.is_empty());
        assert!(latency.lock().tracked().is_empty());

        latency
            .lock()
            .advance(HashMap::from([("a", vec![(1.0, 1.0), (INF, 1.0)])]));
        let readings = scrape_readings("test", Err("refused".to_owned()), &latency, |_, _| {
            unreachable!("nothing was fetched")
        });
        assert!(readings.is_empty());
        assert!(latency.lock().tracked().is_empty());
    }

    // spec: MTR#ingress-metrics
    #[test]
    fn a_quantile_is_interpolated_linearly_within_its_bucket() {
        let buckets = [(0.1, 10.0), (0.5, 20.0), (INF, 20.0)];
        assert_eq!(quantile(&buckets, 0.5), Some(0.1));
        let median = quantile(&[(1.0, 0.0), (2.0, 10.0), (INF, 10.0)], 0.5).unwrap();
        assert!((median - 1.5).abs() < 1e-9, "{median}");
        let p95 = quantile(&buckets, 0.95).unwrap();
        assert!((p95 - 0.1 - 0.4 * 0.9).abs() < 1e-9, "{p95}");
    }

    // spec: MTR#ingress-metrics
    #[test]
    fn a_quantile_in_the_unbounded_bucket_is_the_last_bound() {
        assert_eq!(quantile(&[(1.0, 1.0), (INF, 10.0)], 0.99), Some(1.0));
    }

    // spec: MTR#ingress-metrics
    #[test]
    fn no_observation_has_no_quantile() {
        assert_eq!(quantile(&[(1.0, 0.0), (INF, 0.0)], 0.5), None);
        assert_eq!(quantile(&[], 0.5), None);
    }

    // spec: MTR#ingress-metrics
    #[test]
    fn percentiles_come_from_the_change_since_the_previous_tick() {
        let mut p: Percentiles<&str> = Percentiles::default();
        let first = HashMap::from([("h", vec![(1.0, 100.0), (2.0, 100.0), (INF, 100.0)])]);
        assert!(p.advance(first).is_empty(), "no previous tick");
        let second = HashMap::from([("h", vec![(1.0, 100.0), (2.0, 110.0), (INF, 110.0)])]);
        let out = p.advance(second);
        let [p50, ..] = out["h"];
        assert!(
            (p50 - 1.5).abs() < 1e-9,
            "only the ten new observations count: {p50}"
        );
    }

    // spec: MTR#ingress-metrics
    #[test]
    fn a_histogram_with_no_new_observation_has_no_sample() {
        let mut p: Percentiles<&str> = Percentiles::default();
        let same = || HashMap::from([("h", vec![(1.0, 5.0), (INF, 5.0)])]);
        p.advance(same());
        assert!(p.advance(same()).is_empty());
    }

    // spec: MTR#metric-kinds
    #[test]
    fn a_reset_histogram_has_no_sample() {
        let mut p: Percentiles<&str> = Percentiles::default();
        p.advance(HashMap::from([("h", vec![(1.0, 50.0), (INF, 50.0)])]));
        let out = p.advance(HashMap::from([("h", vec![(1.0, 3.0), (INF, 3.0)])]));
        assert!(out.is_empty());
    }
}
