//! Turning readings into samples: a gauge's value, and a counter's rate over
//! the interval since the previous tick.

use std::collections::{BTreeMap, HashMap};

use super::{Kind, Labels, Reading, registry};

/// One series' value at a tick, as the store records it: a gauge's value, or a
/// counter's rate per second over the interval ending at the tick.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub metric: &'static str,
    pub labels: Labels,
    pub value: f64,
}

type PartKey = (&'static str, Labels, Option<String>);

/// The previous raw total of each counter, held in memory only.
///
/// Empty when the runtime starts, so the interval ending at a counter's first
/// tick after the start has no increase.
// spec: MTR#metric-kinds
#[derive(Debug, Default)]
pub struct Counters {
    previous: HashMap<PartKey, (f64, f64)>,
}

impl Counters {
    /// The samples of one tick taken at `at` seconds on a clock that only
    /// moves forward.
    ///
    /// A counter series has a sample only if at least one of its parts was
    /// read at the previous tick as well and has not been reset since. A
    /// series with no reading has no sample, and its parts are forgotten, so
    /// the interval after a failed read has no increase either.
    // spec: MTR#metric-kinds
    // spec: MTR#sampling
    // spec: MTR#app-metrics
    pub fn advance(&mut self, at: f64, readings: Vec<Reading>) -> Vec<Sample> {
        let mut gauges: BTreeMap<(&'static str, Labels), f64> = BTreeMap::new();
        let mut rates: BTreeMap<(&'static str, Labels), Option<f64>> = BTreeMap::new();
        let mut now: HashMap<PartKey, (f64, f64)> = HashMap::new();

        for reading in readings {
            let Some(def) = registry::find(reading.metric) else {
                tracing::error!(metric = reading.metric, "a source read an unknown metric");
                continue;
            };
            if !reading.value.is_finite() {
                continue;
            }
            let series = (reading.metric, reading.labels.clone());
            match def.kind {
                Kind::Gauge => *gauges.entry(series).or_default() += reading.value,
                Kind::Counter => {
                    let key = (reading.metric, reading.labels, reading.part);
                    let rate = self.previous.get(&key).and_then(|&(total, then)| {
                        (reading.value >= total && at > then)
                            .then_some((reading.value - total) / (at - then))
                    });
                    let entry = rates.entry(series).or_default();
                    if let Some(rate) = rate {
                        *entry = Some(entry.unwrap_or(0.0) + rate);
                    }
                    now.insert(key, (reading.value, at));
                }
            }
        }
        self.previous = now;

        let gauges = gauges.into_iter().map(|((metric, labels), value)| Sample {
            metric,
            labels,
            value,
        });
        let counters = rates.into_iter().filter_map(|((metric, labels), rate)| {
            rate.map(|value| Sample {
                metric,
                labels,
                value,
            })
        });
        gauges.chain(counters).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use registry::name::*;

    fn cpu(total: f64) -> Reading {
        Reading::new(HOST_CPU_SECONDS_TOTAL, [("mode", "user")], total)
    }

    fn app_cpu(container: &str, total: f64) -> Reading {
        Reading::new(
            APP_CPU_SECONDS_TOTAL,
            [("app", "a"), ("resource", "web")],
            total,
        )
        .from_part(container)
    }

    fn only(samples: Vec<Sample>) -> f64 {
        assert_eq!(samples.len(), 1, "{samples:?}");
        samples[0].value
    }

    // spec: MTR#metric-kinds
    #[test]
    fn the_first_tick_after_a_start_records_no_increase() {
        let mut counters = Counters::default();
        assert!(counters.advance(0.0, vec![cpu(100.0)]).is_empty());
        assert_eq!(only(counters.advance(60.0, vec![cpu(160.0)])), 1.0);
    }

    // spec: MTR#metric-kinds
    #[test]
    fn a_counter_is_recorded_as_a_rate_per_second() {
        let mut counters = Counters::default();
        counters.advance(0.0, vec![cpu(0.0)]);
        assert_eq!(only(counters.advance(30.0, vec![cpu(15.0)])), 0.5);
    }

    // spec: MTR#metric-kinds
    #[test]
    fn a_reset_records_no_increase_and_the_next_interval_does() {
        let mut counters = Counters::default();
        counters.advance(0.0, vec![cpu(1000.0)]);
        assert!(counters.advance(60.0, vec![cpu(5.0)]).is_empty());
        assert_eq!(only(counters.advance(120.0, vec![cpu(65.0)])), 1.0);
    }

    // spec: MTR#metric-kinds
    #[test]
    fn a_counter_that_has_not_moved_records_a_rate_of_zero() {
        let mut counters = Counters::default();
        counters.advance(0.0, vec![cpu(7.0)]);
        assert_eq!(only(counters.advance(60.0, vec![cpu(7.0)])), 0.0);
    }

    // spec: MTR#sampling
    #[test]
    fn a_series_that_was_not_read_has_no_sample_and_is_not_bridged() {
        let mut counters = Counters::default();
        counters.advance(0.0, vec![cpu(0.0)]);
        assert!(counters.advance(60.0, vec![]).is_empty());
        assert!(counters.advance(120.0, vec![cpu(120.0)]).is_empty());
        assert_eq!(only(counters.advance(180.0, vec![cpu(180.0)])), 1.0);
    }

    // spec: MTR#app-metrics
    #[test]
    fn the_increases_of_replicas_are_summed_into_one_series() {
        let mut counters = Counters::default();
        counters.advance(0.0, vec![app_cpu("a", 0.0), app_cpu("b", 0.0)]);
        let samples = counters.advance(60.0, vec![app_cpu("a", 60.0), app_cpu("b", 30.0)]);
        assert_eq!(only(samples), 1.5);
    }

    // spec: MTR#app-metrics
    #[test]
    fn an_upgrade_that_replaces_every_container_records_no_reset_and_no_spike() {
        let mut counters = Counters::default();
        counters.advance(0.0, vec![app_cpu("old", 5000.0)]);
        assert!(counters.advance(60.0, vec![app_cpu("new", 2.0)]).is_empty());
        assert_eq!(
            only(counters.advance(120.0, vec![app_cpu("new", 62.0)])),
            1.0
        );
    }

    // spec: MTR#app-metrics
    #[test]
    fn a_container_present_at_one_end_only_adds_nothing() {
        let mut counters = Counters::default();
        counters.advance(0.0, vec![app_cpu("a", 0.0)]);
        let samples = counters.advance(60.0, vec![app_cpu("a", 30.0), app_cpu("b", 9999.0)]);
        assert_eq!(only(samples), 0.5);
    }

    // spec: MTR#app-metrics
    #[test]
    fn a_gauge_is_the_sum_of_its_parts() {
        let mut counters = Counters::default();
        let memory = |part: &str, value: f64| {
            Reading::new(APP_MEMORY_BYTES, [("app", "a"), ("resource", "web")], value)
                .from_part(part)
        };
        let samples = counters.advance(0.0, vec![memory("a", 100.0), memory("b", 50.0)]);
        assert_eq!(only(samples), 150.0);
    }

    // spec: MTR#sampling
    #[test]
    fn a_value_that_is_not_a_number_is_not_recorded() {
        let mut counters = Counters::default();
        let samples = counters.advance(
            0.0,
            vec![Reading::new(HOST_LOAD, [("period", "1m")], f64::NAN)],
        );
        assert!(samples.is_empty());
    }
}
