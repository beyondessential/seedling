//! The sampling loop: every minute, read each source, turn the readings into
//! samples, store them, roll them up and remove what has expired.

use std::{sync::Arc, time::Duration};

use futures_util::future::join_all;
use tokio::time::{Instant, MissedTickBehavior};

use super::{MetricSource, MetricsStore, counters::Counters};
use crate::runtime::{db::DbHandle, faults};

/// The time between sampling runs.
// spec: MTR#sampling
pub const INTERVAL: Duration = Duration::from_secs(60);

/// The longest a sampling run may take, shorter than the interval.
// spec: MTR#sampling
pub const RUN_BOUND: Duration = Duration::from_secs(50);

/// The longest one source may take to read within a run.
// spec: MTR#sampling
pub const SOURCE_BOUND: Duration = Duration::from_secs(40);

pub struct Sampler {
    store: Arc<MetricsStore>,
    db: DbHandle,
    sources: Vec<Arc<dyn MetricSource>>,
    counters: Counters,
    started: Instant,
}

impl Sampler {
    pub fn new(
        store: Arc<MetricsStore>,
        db: DbHandle,
        sources: Vec<Arc<dyn MetricSource>>,
    ) -> Self {
        Self {
            store,
            db,
            sources,
            counters: Counters::default(),
            started: Instant::now(),
        }
    }

    /// Sample every [`INTERVAL`] until the process ends, whether or not the
    /// host is enrolled. A run that is still going when the next is due makes
    /// that one wait.
    // spec: MTR#sampling
    pub fn spawn(mut self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(INTERVAL);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                self.run_bounded().await;
            }
        })
    }

    async fn run_bounded(&mut self) {
        let at = self.started.elapsed().as_secs_f64();
        let now = jiff::Timestamp::now().as_second();
        if tokio::time::timeout(RUN_BOUND, self.run(at, now))
            .await
            .is_err()
        {
            self.hold("the sampling run passed its time limit");
        }
    }

    /// One run at `at` seconds on the sampler's own clock and `now` seconds
    /// since the epoch.
    // spec: MTR#sampling
    pub async fn run(&mut self, at: f64, now: i64) {
        let reads = self.sources.iter().map(|source| {
            let name = source.name();
            let read = source.read();
            async move {
                match tokio::time::timeout(SOURCE_BOUND, read).await {
                    Ok(readings) => readings,
                    Err(_) => {
                        tracing::warn!(source = name, "a metrics source passed its time limit");
                        Vec::new()
                    }
                }
            }
        });
        let readings = join_all(reads).await.into_iter().flatten().collect();
        let samples = self.counters.advance(at, readings);

        let store = Arc::clone(&self.store);
        let stored = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let store = store.get()?;
            store
                .record(now, &samples)
                .map_err(|e| format!("cannot store the samples: {e}"))?;
            store
                .roll_up(now)
                .map_err(|e| format!("cannot roll the samples up: {e}"))?;
            store
                .remove_expired(now)
                .map_err(|e| format!("cannot remove the expired points: {e}"))
        })
        .await
        .unwrap_or_else(|e| Err(format!("the run's write did not finish: {e}")));

        match stored {
            Ok(()) => self.db.call(faults::clear_metrics_unrecorded),
            Err(why) => self.hold(&why),
        }
    }

    fn hold(&self, why: &str) {
        let why = why.to_owned();
        self.db
            .call(move |db| faults::hold_metrics_unrecorded(db, &why));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use futures_util::FutureExt;

    use super::*;
    use crate::runtime::metrics::{
        Labels, Reading,
        registry::name::*,
        store::{Query, Store},
    };

    struct Fake {
        readings: parking_lot::Mutex<Vec<Reading>>,
        hang: AtomicBool,
    }

    impl Fake {
        fn new(readings: Vec<Reading>) -> Arc<Self> {
            Arc::new(Self {
                readings: parking_lot::Mutex::new(readings),
                hang: AtomicBool::new(false),
            })
        }
    }

    impl MetricSource for Fake {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn read(&self) -> futures_util::future::BoxFuture<'static, Vec<Reading>> {
            let readings = self.readings.lock().clone();
            let hang = self.hang.load(Ordering::SeqCst);
            async move {
                if hang {
                    futures_util::future::pending::<()>().await;
                }
                readings
            }
            .boxed()
        }
    }

    fn load(value: f64) -> Reading {
        Reading::new(HOST_LOAD, [("period", "1m")], value)
    }

    fn faults_active(db: &DbHandle) -> i64 {
        db.call(faults::count_active_faults).unwrap()
    }

    fn recorded(store: &Store, from: i64) -> usize {
        let labels = Labels::new();
        store
            .query(
                from + 3600,
                &Query {
                    metric: HOST_LOAD,
                    labels: &labels,
                    from,
                    to: from + 3600,
                    step: None,
                },
            )
            .unwrap()
            .series
            .iter()
            .map(|s| s.points.len())
            .sum()
    }

    const NOW: i64 = 1_700_000_040;

    // spec: MTR#sampling
    #[tokio::test]
    async fn a_run_stores_the_samples_it_read() {
        let store = Arc::new(MetricsStore::in_memory());
        let db = DbHandle::open_in_memory().unwrap();
        let mut sampler = Sampler::new(
            Arc::clone(&store),
            db.clone(),
            vec![Fake::new(vec![load(1.5)])],
        );
        sampler.run(0.0, NOW).await;
        assert_eq!(recorded(&store.get().unwrap(), NOW - 60), 1);
        assert_eq!(faults_active(&db), 0);
    }

    // spec: MTR#sampling
    #[tokio::test]
    async fn a_source_that_read_nothing_leaves_no_sample() {
        let store = Arc::new(MetricsStore::in_memory());
        let db = DbHandle::open_in_memory().unwrap();
        let mut sampler = Sampler::new(Arc::clone(&store), db.clone(), vec![Fake::new(vec![])]);
        sampler.run(0.0, NOW).await;
        assert_eq!(recorded(&store.get().unwrap(), NOW - 60), 0);
    }

    // spec: MTR#sampling
    #[tokio::test(start_paused = true)]
    async fn a_source_that_passes_its_bound_leaves_no_sample_and_does_not_stop_the_others() {
        let store = Arc::new(MetricsStore::in_memory());
        let db = DbHandle::open_in_memory().unwrap();
        let stopped = Fake::new(vec![load(9.0)]);
        stopped.hang.store(true, Ordering::SeqCst);
        let working = Fake::new(vec![Reading::new(HOST_LOAD, [("period", "5m")], 2.0)]);
        let mut sampler = Sampler::new(Arc::clone(&store), db.clone(), vec![stopped, working]);
        sampler.run(0.0, NOW).await;
        assert_eq!(recorded(&store.get().unwrap(), NOW - 60), 1);
    }

    // spec: MTR#sampling
    // spec: FLT#host-faults
    #[tokio::test]
    async fn a_write_that_fails_files_a_fault_and_a_later_success_clears_it() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("later");
        let store = Arc::new(MetricsStore::at(&missing.join("metrics.db")));
        let db = DbHandle::open_in_memory().unwrap();
        let mut sampler = Sampler::new(
            Arc::clone(&store),
            db.clone(),
            vec![Fake::new(vec![load(1.0)])],
        );

        sampler.run(0.0, NOW).await;
        assert_eq!(faults_active(&db), 1);
        sampler.run(60.0, NOW + 60).await;
        assert_eq!(faults_active(&db), 1, "filed once");

        std::fs::create_dir(&missing).unwrap();
        sampler.run(120.0, NOW + 120).await;
        assert_eq!(faults_active(&db), 0);
        assert_eq!(recorded(&store.get().unwrap(), NOW), 1);
    }
}
