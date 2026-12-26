//! The metrics the runtime samples, the store that keeps them, and the loop
//! that samples them.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use parking_lot::RwLock;

pub mod apps;
pub mod counters;
pub mod handle;
pub mod histogram;
pub mod host;
pub mod proxy;
pub mod registry;
pub mod resolver;
pub mod sampler;
pub mod scrape;
pub mod seedling;
pub mod store;

pub use handle::MetricsStore;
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

    /// The reading with a label more, where `value` gives one.
    pub fn labelled(mut self, key: &str, value: Option<&str>) -> Self {
        if let Some(value) = value {
            self.labels.insert(key.to_owned(), value.to_owned());
        }
        self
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

/// Sample the metrics every minute for as long as the process runs.
// spec: MTR#sampling
pub fn spawn(
    state: Arc<crate::oi::state::OiState>,
    platform: Arc<dyn crate::system::metrics::PlatformMetrics>,
) -> tokio::task::JoinHandle<()> {
    let sources: Vec<Arc<dyn MetricSource>> = vec![
        Arc::new(host::HostSource::new(
            Arc::clone(&state),
            Arc::clone(&platform),
        )),
        Arc::new(seedling::SeedlingSource::new(Arc::clone(&state))),
        Arc::new(apps::AppSource::new(Arc::clone(&state), platform)),
        Arc::new(proxy::ProxySource::new(Arc::clone(&state))),
        Arc::new(resolver::ResolverSource::new(Arc::clone(&state))),
    ];
    let db = state.db.clone();
    sampler::Sampler::new(Arc::clone(&state.metrics.store), db, sources).spawn()
}

/// What the runtime holds in memory for the metrics, apart from the store.
pub struct MetricsState {
    pub store: Arc<MetricsStore>,
    /// The result of each Seedling check of the latest report tick that made
    /// them, as the report names it.
    // spec: MTR#seedling-metrics
    pub seedling_checks: RwLock<Vec<String>>,
    pub reconcile: Arc<ReconcileStats>,
}

impl MetricsState {
    /// With the store in the file at `path`.
    pub fn at(path: &Path, reconcile: Arc<ReconcileStats>) -> Self {
        Self {
            store: Arc::new(MetricsStore::at(path)),
            seedling_checks: RwLock::new(Vec::new()),
            reconcile,
        }
    }

    pub fn in_memory() -> Self {
        Self {
            store: Arc::new(MetricsStore::in_memory()),
            seedling_checks: RwLock::new(Vec::new()),
            reconcile: Arc::default(),
        }
    }
}

/// How many iterations of the reconciliation loop have completed, and the time
/// they took, since the runtime started.
// spec: MTR#seedling-metrics
#[derive(Debug, Default)]
pub struct ReconcileStats {
    iterations: AtomicU64,
    nanos: AtomicU64,
}

impl ReconcileStats {
    pub fn record(&self, took: Duration) {
        self.iterations.fetch_add(1, Ordering::Relaxed);
        self.nanos.fetch_add(
            u64::try_from(took.as_nanos()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    pub fn iterations(&self) -> u64 {
        self.iterations.load(Ordering::Relaxed)
    }

    pub fn seconds(&self) -> f64 {
        Duration::from_nanos(self.nanos.load(Ordering::Relaxed)).as_secs_f64()
    }
}
