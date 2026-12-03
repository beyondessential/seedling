//! The metrics the runtime samples, the store that keeps them, and the loop
//! that samples them.

use std::collections::BTreeMap;

pub mod counters;
pub mod registry;
pub mod sampler;
pub mod store;

pub use registry::{Kind, MetricDef};

/// One series' label values, keyed by label key.
pub type Labels = BTreeMap<String, String>;

/// One value a source read for a series at one tick.
///
/// A gauge's reading is its value. A counter's is its cumulative total, which
/// the sampler turns into a rate over the interval. Readings of one series
/// that carry different `part`s are summed: the containers of a resource, for
/// instance.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub metric: &'static str,
    pub labels: Labels,
    pub value: f64,
    /// What contributed the value to a series several things contribute to,
    /// so that a counter's increase is taken per part. `None` where the
    /// series has one source.
    pub part: Option<String>,
}

impl Reading {
    pub fn new<const N: usize>(
        metric: &'static str,
        labels: [(&str, &str); N],
        value: f64,
    ) -> Self {
        Self {
            metric,
            labels: labels
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            value,
            part: None,
        }
    }

    pub fn from_part(mut self, part: impl Into<String>) -> Self {
        self.part = Some(part.into());
        self
    }
}

/// A source of readings, read once on each sampling tick.
///
/// A series the source cannot read is left out of what it returns, and never
/// given a value it did not read.
pub trait MetricSource: Send + Sync + 'static {
    /// Names the source in logs.
    fn name(&self) -> &'static str;

    fn read(&self) -> futures_util::future::BoxFuture<'static, Vec<Reading>>;
}
