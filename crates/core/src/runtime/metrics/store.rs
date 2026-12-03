//! The metrics store: a database file of its own, holding each series at the
//! resolutions the runtime keeps it at.

use std::{collections::HashMap, error::Error, path::Path};

use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::{Labels, counters::Sample, registry};
use crate::runtime::private_files;

/// A resolution and how long a point of it is kept, in seconds, finest first.
// spec: MTR#retention
pub const TIERS: [Tier; 4] = [
    Tier {
        resolution: 60,
        keep: 24 * 3600,
    },
    Tier {
        resolution: 5 * 60,
        keep: 9 * 24 * 3600,
    },
    Tier {
        resolution: 3600,
        keep: 45 * 24 * 3600,
    },
    Tier {
        resolution: 24 * 3600,
        keep: 450 * 24 * 3600,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tier {
    pub resolution: i64,
    pub keep: i64,
}

/// The most points a query returns for one series.
// spec: MTRM#range-queries
pub const MAX_POINTS: i64 = 2000;

const SCHEMA_VERSION: i64 = 1;

/// One point of a series: the interval it covers starts at `at`, in seconds
/// since the epoch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub at: i64,
    pub min: f64,
    pub max: f64,
    pub avg: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub labels: Labels,
    pub points: Vec<Point>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    pub step: i64,
    pub series: Vec<Series>,
}

/// A range to read one metric over, in seconds since the epoch.
#[derive(Debug, Clone)]
pub struct Query<'a> {
    pub metric: &'a str,
    pub labels: &'a Labels,
    pub from: i64,
    pub to: i64,
    pub step: Option<i64>,
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    /// Open the store at `path`, creating it if it is not there.
    // spec: INFRA#file-permissions
    pub fn open(path: &Path) -> Result<Self, Box<dyn Error + Send + Sync>> {
        private_files::prepare_private_database(path)?;
        Ok(Self::from_connection(Connection::open(path)?)?)
    }

    pub fn open_in_memory() -> rusqlite::Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(conn: Connection) -> rusqlite::Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        migrate(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Record one run's samples as 1-minute points, in a single transaction.
    // spec: MTR#sampling
    pub fn record(&self, at: i64, samples: &[Sample]) -> rusqlite::Result<()> {
        let at = at.div_euclid(60) * 60;
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut metric = tx.prepare_cached(
                "INSERT INTO metrics (name, kind) VALUES (?1, ?2) ON CONFLICT (name) DO NOTHING",
            )?;
            let mut series = tx.prepare_cached(
                "INSERT INTO series (metric, labels) VALUES (?1, ?2)
                 ON CONFLICT (metric, labels) DO UPDATE SET labels = excluded.labels
                 RETURNING id",
            )?;
            let mut point = tx.prepare_cached(
                "INSERT INTO points (series_id, resolution, at, min, max, avg, n)
                 VALUES (?1, 60, ?2, ?3, ?3, ?3, 1)
                 ON CONFLICT (series_id, resolution, at)
                 DO UPDATE SET min = excluded.min, max = excluded.max,
                               avg = excluded.avg, n = excluded.n",
            )?;
            let mut ids: HashMap<(&str, String), i64> = HashMap::new();
            for sample in samples {
                let Some(def) = registry::find(sample.metric) else {
                    continue;
                };
                let labels = canonical(&sample.labels);
                let id = match ids.get(&(sample.metric, labels.clone())) {
                    Some(id) => *id,
                    None => {
                        metric.execute(params![def.name, def.kind.as_str()])?;
                        let id: i64 =
                            series.query_row(params![def.name, labels], |row| row.get(0))?;
                        ids.insert((sample.metric, labels), id);
                        id
                    }
                };
                point.execute(params![id, at, sample.value])?;
            }
        }
        tx.commit()
    }

    /// Roll up every aligned UTC interval of each coarser resolution that has
    /// ended by `now` and has no point yet, weighting by the samples each
    /// finer point covers.
    // spec: MTR#retention
    pub fn roll_up(&self, now: i64) -> rusqlite::Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        for pair in TIERS.windows(2) {
            let (finer, coarser) = (pair[0].resolution, pair[1].resolution);
            let ended = now.div_euclid(coarser) * coarser;
            // The interval after the last one rolled up, as an interval once
            // rolled up gains no finer point.
            let from: i64 = tx.query_row(
                "SELECT COALESCE(MAX(at) + ?1, 0) FROM points WHERE resolution = ?1",
                [coarser],
                |row| row.get(0),
            )?;
            tx.execute(
                "INSERT INTO points (series_id, resolution, at, min, max, avg, n)
                 SELECT series_id, ?1, (at / ?1) * ?1, MIN(min), MAX(max),
                        SUM(avg * n) / SUM(n), SUM(n)
                 FROM points
                 WHERE resolution = ?2 AND at >= ?3 AND at < ?4
                 GROUP BY series_id, (at / ?1) * ?1
                 ON CONFLICT (series_id, resolution, at) DO NOTHING",
                params![coarser, finer, from, ended],
            )?;
        }
        tx.commit()
    }

    /// Remove each point once it is older than its resolution's period, and
    /// each series left with no point.
    // spec: MTR#retention
    pub fn remove_expired(&self, now: i64) -> rusqlite::Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        for tier in TIERS {
            tx.execute(
                "DELETE FROM points WHERE resolution = ?1 AND at < ?2",
                params![tier.resolution, now - tier.keep],
            )?;
        }
        tx.execute(
            "DELETE FROM series
             WHERE NOT EXISTS (SELECT 1 FROM points WHERE series_id = series.id)",
            [],
        )?;
        tx.commit()
    }

    /// Read every series of a metric whose labels hold each value `query`
    /// gives, over its range, as of `now`.
    // spec: MTRM#range-queries
    pub fn query(&self, now: i64, query: &Query<'_>) -> rusqlite::Result<QueryResult> {
        let resolution = resolution_for(now, query.from);
        let step = combined_step(resolution, query.from, query.to, query.step);
        let from = query.from.div_euclid(step) * step;

        let conn = self.conn.lock();
        let mut series = conn.prepare_cached("SELECT id, labels FROM series WHERE metric = ?1")?;
        let mut candidates = series
            .query_map([query.metric], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        candidates.sort_by(|a, b| a.1.cmp(&b.1));

        let mut matching = Vec::new();
        for (id, labels) in candidates {
            let Ok(labels) = serde_json::from_str::<Labels>(&labels) else {
                tracing::error!(
                    series = id,
                    "a series' labels in the metrics store are unreadable"
                );
                continue;
            };
            if query
                .labels
                .iter()
                .all(|(key, value)| labels.get(key) == Some(value))
            {
                matching.push((id, labels));
            }
        }
        let ids = serde_json::to_string(&matching.iter().map(|(id, _)| *id).collect::<Vec<_>>())
            .expect("ids are integers");

        let mut points = conn.prepare_cached(
            "SELECT series_id, (at / ?2) * ?2 AS bucket,
                    MIN(min), MAX(max), SUM(avg * n) / SUM(n)
             FROM points
             WHERE series_id IN (SELECT value FROM json_each(?1))
               AND resolution = ?3 AND at >= ?4 AND at < ?5
             GROUP BY series_id, bucket ORDER BY series_id, bucket",
        )?;
        let mut by_series: HashMap<i64, Vec<Point>> = HashMap::new();
        let mut rows = points.query(params![ids, step, resolution, from, query.to])?;
        while let Some(row) = rows.next()? {
            by_series.entry(row.get(0)?).or_default().push(Point {
                at: row.get(1)?,
                min: row.get(2)?,
                max: row.get(3)?,
                avg: row.get(4)?,
            });
        }
        let out = matching
            .into_iter()
            .map(|(id, labels)| Series {
                labels,
                points: by_series.remove(&id).unwrap_or_default(),
            })
            .collect();
        Ok(QueryResult { step, series: out })
    }

    /// The metrics that have a series in the store.
    pub fn recorded_metrics(&self) -> rusqlite::Result<Vec<String>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare("SELECT name FROM metrics ORDER BY name")?;
        stmt.query_map([], |row| row.get(0))?.collect()
    }
}

/// The finest resolution still kept for `from`.
// spec: MTRM#range-queries
fn resolution_for(now: i64, from: i64) -> i64 {
    TIERS
        .iter()
        .find(|tier| now - tier.keep <= from)
        .unwrap_or(&TIERS[TIERS.len() - 1])
        .resolution
}

/// The interval a query's points cover: the smallest multiple of `resolution`
/// no shorter than `step`, made longer where the intervals of it overlapping
/// the range would otherwise number more than [`MAX_POINTS`].
/// A `step` past the greatest multiple an `i64` holds is taken as that one.
// spec: MTRM#range-queries
fn combined_step(resolution: i64, from: i64, to: i64, step: Option<i64>) -> i64 {
    let mut factor = step.map_or(1, |step| {
        ceil_div(step.max(1), resolution).clamp(1, i64::MAX / resolution)
    });
    let span = (to - from).max(1);
    factor = factor.max(ceil_div(span, MAX_POINTS * resolution));
    while intervals(from, to, resolution * factor) > MAX_POINTS {
        factor += 1;
    }
    resolution * factor
}

/// How many intervals of `step`, each starting at a multiple of it, overlap
/// the range from `from` up to `to`.
fn intervals(from: i64, to: i64, step: i64) -> i64 {
    (to - 1).max(from).div_euclid(step) - from.div_euclid(step) + 1
}

fn ceil_div(a: i64, b: i64) -> i64 {
    a / b + i64::from(a % b != 0)
}

fn canonical(labels: &Labels) -> String {
    serde_json::to_string(labels).expect("labels are strings")
}

/// Bring the store's schema up to [`SCHEMA_VERSION`] in one transaction, so
/// a crash part way through leaves the schema as it was rather than tables
/// without the version row that records them.
fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS store_version (version INTEGER NOT NULL)")?;
    let version: Option<i64> = tx
        .query_row("SELECT version FROM store_version", [], |row| row.get(0))
        .optional()?;
    match version {
        None => {
            tx.execute_batch(
                "CREATE TABLE metrics (
                     name TEXT PRIMARY KEY,
                     kind TEXT NOT NULL
                 ) WITHOUT ROWID;
                 CREATE TABLE series (
                     id INTEGER PRIMARY KEY,
                     metric TEXT NOT NULL REFERENCES metrics (name),
                     labels TEXT NOT NULL,
                     UNIQUE (metric, labels)
                 );
                 CREATE TABLE points (
                     series_id INTEGER NOT NULL REFERENCES series (id),
                     resolution INTEGER NOT NULL,
                     at INTEGER NOT NULL,
                     min REAL NOT NULL,
                     max REAL NOT NULL,
                     avg REAL NOT NULL,
                     n INTEGER NOT NULL,
                     PRIMARY KEY (series_id, resolution, at)
                 ) WITHOUT ROWID;
                 CREATE INDEX points_by_resolution ON points (resolution, at);",
            )?;
            tx.execute(
                "INSERT INTO store_version (version) VALUES (?1)",
                [SCHEMA_VERSION],
            )?;
            tx.commit()
        }
        Some(v) if v == SCHEMA_VERSION => tx.commit(),
        Some(v) => Err(rusqlite::Error::InvalidParameterName(format!(
            "the metrics store is at schema version {v}, which this runtime does not know"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use registry::name::*;

    const DAY: i64 = 24 * 3600;
    /// A UTC day boundary, so tests' intervals are aligned.
    const T0: i64 = 1_700_000_000 / DAY * DAY;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    fn load(value: f64) -> Sample {
        Sample {
            metric: HOST_LOAD,
            labels: Labels::from([("period".to_owned(), "1m".to_owned())]),
            value,
        }
    }

    fn all(from: i64, to: i64) -> (Labels, i64, i64) {
        (Labels::new(), from, to)
    }

    fn read(store: &Store, now: i64, from: i64, to: i64, step: Option<i64>) -> QueryResult {
        let (labels, from, to) = all(from, to);
        store
            .query(
                now,
                &Query {
                    metric: HOST_LOAD,
                    labels: &labels,
                    from,
                    to,
                    step,
                },
            )
            .unwrap()
    }

    fn points(result: &QueryResult) -> &[Point] {
        assert_eq!(result.series.len(), 1, "{result:?}");
        &result.series[0].points
    }

    // spec: MTR#retention
    #[test]
    fn a_minute_point_is_one_sample_with_equal_minimum_maximum_and_mean() {
        let store = store();
        store.record(T0 + 65, &[load(2.5)]).unwrap();
        let result = read(&store, T0 + 3600, T0, T0 + 3600, None);
        assert_eq!(
            points(&result),
            [Point {
                at: T0 + 60,
                min: 2.5,
                max: 2.5,
                avg: 2.5
            }]
        );
        assert_eq!(result.step, 60);
    }

    // spec: MTR#retention
    #[test]
    fn five_minutes_roll_up_to_the_least_greatest_and_mean() {
        let store = store();
        for (minute, value) in [(0, 1.0), (1, 5.0), (2, 3.0), (3, 3.0), (4, 3.0)] {
            store.record(T0 + minute * 60, &[load(value)]).unwrap();
        }
        store.roll_up(T0 + 300).unwrap();
        let result = read(&store, T0 + 3 * DAY, T0, T0 + 600, None);
        assert_eq!(result.step, 300);
        assert_eq!(
            points(&result),
            [Point {
                at: T0,
                min: 1.0,
                max: 5.0,
                avg: 3.0
            }]
        );
    }

    // spec: MTR#retention
    #[test]
    fn an_interval_is_rolled_up_only_once_it_has_ended() {
        let store = store();
        store.record(T0, &[load(1.0)]).unwrap();
        store.roll_up(T0 + 299).unwrap();
        assert!(
            read(&store, T0 + 3 * DAY, T0, T0 + 600, None).series[0]
                .points
                .is_empty()
        );
        store.roll_up(T0 + 300).unwrap();
        assert_eq!(
            read(&store, T0 + 3 * DAY, T0, T0 + 600, None).series[0]
                .points
                .len(),
            1
        );
    }

    // spec: MTR#retention
    #[test]
    fn a_coarser_mean_is_weighted_by_the_samples_each_point_covers() {
        let store = store();
        // Twelve 5-minute points would need a day of minutes; seed the finer
        // tier directly: one point of 5 samples at 10, one of 1 sample at 40.
        {
            let conn = store.conn.lock();
            conn.execute_batch(
                "INSERT INTO metrics VALUES ('host_load', 'gauge');
                 INSERT INTO series (id, metric, labels) VALUES (1, 'host_load', '{\"period\":\"1m\"}');",
            )
            .unwrap();
            for (at, avg, n) in [(0, 10.0, 5), (300, 40.0, 1)] {
                conn.execute(
                    "INSERT INTO points VALUES (1, 300, ?1, ?2, ?2, ?2, ?3)",
                    params![T0 + at, avg, n],
                )
                .unwrap();
            }
        }
        store.roll_up(T0 + 3600).unwrap();
        let result = read(&store, T0 + 30 * DAY, T0, T0 + 3600, None);
        assert_eq!(result.step, 3600);
        assert_eq!(points(&result)[0].avg, 15.0);
    }

    // spec: MTR#retention
    #[test]
    fn an_interval_with_no_sample_has_no_point_and_gaps_stay_gaps() {
        let store = store();
        store.record(T0, &[load(1.0)]).unwrap();
        store.record(T0 + 10 * 60, &[load(2.0)]).unwrap();
        store.roll_up(T0 + 900).unwrap();
        let result = read(&store, T0 + 3 * DAY, T0, T0 + 900, None);
        let at: Vec<i64> = points(&result).iter().map(|p| p.at).collect();
        assert_eq!(at, [T0, T0 + 600]);
        let minutes = read(&store, T0 + 900, T0, T0 + 900, None);
        assert_eq!(points(&minutes).len(), 2);
    }

    // spec: MTR#retention
    #[test]
    fn a_point_is_removed_once_older_than_its_resolutions_period() {
        let store = store();
        store.record(T0, &[load(1.0)]).unwrap();
        store.roll_up(T0 + 300).unwrap();
        store.remove_expired(T0 + DAY).unwrap();
        let minutes = read(&store, T0 + DAY, T0, T0 + 600, None);
        assert_eq!(points(&minutes).len(), 1, "exactly a day old is kept");
        store.remove_expired(T0 + DAY + 1).unwrap();
        let conn = store.conn.lock();
        let left: Vec<i64> = conn
            .prepare("SELECT resolution FROM points ORDER BY resolution")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(left, [300]);
    }

    // spec: MTR#retention
    #[test]
    fn a_series_with_no_point_left_is_removed() {
        let store = store();
        store.record(T0, &[load(1.0)]).unwrap();
        store.remove_expired(T0 + 500 * DAY).unwrap();
        assert!(
            read(&store, T0 + 500 * DAY, T0, T0 + 600, None)
                .series
                .is_empty()
        );
    }

    // spec: MTRM#range-queries
    #[test]
    fn a_query_answers_from_the_finest_resolution_still_kept_for_its_start() {
        let now = T0 + 100 * DAY;
        assert_eq!(resolution_for(now, now - DAY), 60);
        assert_eq!(resolution_for(now, now - DAY - 1), 300);
        assert_eq!(resolution_for(now, now - 9 * DAY), 300);
        assert_eq!(resolution_for(now, now - 9 * DAY - 1), 3600);
        assert_eq!(resolution_for(now, now - 45 * DAY - 1), DAY);
        assert_eq!(resolution_for(now, now - 5000 * DAY), DAY);
    }

    // spec: MTRM#range-queries
    #[test]
    fn a_step_combines_points_to_the_smallest_multiple_no_shorter() {
        assert_eq!(combined_step(60, 0, 3600, Some(60)), 60);
        assert_eq!(combined_step(60, 0, 3600, Some(30)), 60);
        assert_eq!(combined_step(60, 0, 3600, Some(61)), 120);
        assert_eq!(combined_step(60, 0, 3600, Some(300)), 300);
        assert_eq!(combined_step(300, 0, 3600, Some(60)), 300);
    }

    // spec: MTRM#range-queries
    #[test]
    fn a_step_too_long_to_hold_is_taken_as_the_longest_multiple() {
        for tier in TIERS {
            let step = combined_step(tier.resolution, T0, T0 + 3600, Some(i64::MAX));
            assert_eq!(step, i64::MAX / tier.resolution * tier.resolution);
        }
        let store = store();
        store.record(T0, &[load(1.0)]).unwrap();
        store.record(T0 + 60, &[load(3.0)]).unwrap();
        let result = read(&store, T0 + 600, T0, T0 + 600, Some(i64::MAX));
        assert_eq!(result.step, i64::MAX / 60 * 60);
        assert_eq!(
            points(&result),
            [Point {
                at: 0,
                min: 1.0,
                max: 3.0,
                avg: 2.0
            }]
        );
    }

    // spec: MTRM#range-queries
    #[test]
    fn a_range_of_more_than_the_cap_is_combined_to_fit() {
        let span = 3 * DAY;
        let step = combined_step(60, 0, span, None);
        assert_eq!(step % 60, 0);
        assert!(ceil_div(span, step) <= MAX_POINTS);
        assert!(
            ceil_div(span, step - 60) > MAX_POINTS,
            "the smallest multiple"
        );
        assert_eq!(combined_step(60, 0, 2000 * 60, None), 60);
        assert_eq!(combined_step(60, 0, 2000 * 60 + 1, None), 120);
    }

    // spec: MTRM#range-queries
    #[test]
    fn a_range_starting_just_before_a_boundary_is_combined_to_fit_once_aligned() {
        let from = T0 + 60 - 1;
        let to = from + MAX_POINTS * 60;
        let step = combined_step(60, from, to, None);
        assert_eq!(step, 120);
        assert!(intervals(from, to, step) <= MAX_POINTS);

        let store = store();
        let from = T0 + 300 - 1;
        let to = from + MAX_POINTS * 300;
        {
            let conn = store.conn.lock();
            conn.execute_batch(
                "INSERT INTO metrics VALUES ('host_load', 'gauge');
                 INSERT INTO series (id, metric, labels) VALUES (1, 'host_load', '{\"period\":\"1m\"}');",
            )
            .unwrap();
            let mut at = T0;
            while at < to {
                conn.execute(
                    "INSERT INTO points VALUES (1, 300, ?1, 1.0, 1.0, 1.0, 1)",
                    [at],
                )
                .unwrap();
                at += 300;
            }
        }
        let result = read(&store, to, from, to, Some(300));
        assert_eq!(result.step, 600);
        assert_eq!(points(&result).len(), 1001);
    }

    // spec: MTRM#range-queries
    #[test]
    fn combined_points_take_the_least_greatest_and_weighted_mean() {
        let store = store();
        for (minute, value) in [(0, 1.0), (1, 3.0), (2, 8.0)] {
            store.record(T0 + minute * 60, &[load(value)]).unwrap();
        }
        let result = read(&store, T0 + 3600, T0, T0 + 600, Some(180));
        assert_eq!(result.step, 180);
        assert_eq!(
            points(&result),
            [Point {
                at: T0,
                min: 1.0,
                max: 8.0,
                avg: 4.0
            }]
        );
    }

    // spec: MTRM#range-queries
    #[test]
    fn a_label_filter_returns_matching_series_including_those_with_no_point() {
        let store = store();
        let other = Sample {
            metric: HOST_LOAD,
            labels: Labels::from([("period".to_owned(), "5m".to_owned())]),
            value: 1.0,
        };
        store.record(T0, &[load(1.0), other]).unwrap();
        let wanted = Labels::from([("period".to_owned(), "5m".to_owned())]);
        let result = store
            .query(
                T0 + 600,
                &Query {
                    metric: HOST_LOAD,
                    labels: &wanted,
                    from: T0 + 300,
                    to: T0 + 600,
                    step: None,
                },
            )
            .unwrap();
        assert_eq!(result.series.len(), 1);
        assert_eq!(result.series[0].labels, wanted);
        assert!(result.series[0].points.is_empty());

        let result = read(&store, T0 + 600, T0 + 300, T0 + 600, None);
        assert_eq!(result.series.len(), 2, "no filter returns every series");
    }

    // spec: MTRM#range-queries
    #[test]
    fn each_series_gets_its_own_points_in_label_order() {
        let store = store();
        let period = |period: &str, value| Sample {
            metric: HOST_LOAD,
            labels: Labels::from([("period".to_owned(), period.to_owned())]),
            value,
        };
        store
            .record(T0, &[period("5m", 5.0), period("1m", 1.0)])
            .unwrap();
        store.record(T0 + 60, &[period("1m", 2.0)]).unwrap();
        let result = read(&store, T0 + 600, T0, T0 + 600, None);
        let got: Vec<(&str, Vec<f64>)> = result
            .series
            .iter()
            .map(|s| {
                (
                    s.labels["period"].as_str(),
                    s.points.iter().map(|p| p.avg).collect(),
                )
            })
            .collect();
        assert_eq!(got, [("1m", vec![1.0, 2.0]), ("5m", vec![5.0])]);
    }

    // spec: MTRM#range-queries
    #[test]
    fn a_metric_with_no_series_gives_no_series() {
        let store = store();
        assert!(read(&store, T0, T0 - 600, T0, None).series.is_empty());
    }

    #[test]
    fn a_store_of_an_unknown_version_is_refused() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        conn.execute("UPDATE store_version SET version = 99", [])
            .unwrap();
        assert!(migrate(&conn).is_err());
    }

    #[test]
    fn a_migration_that_fails_part_way_leaves_nothing_behind() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE points (x)").unwrap();
        assert!(migrate(&conn).is_err());
        let left: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE name IN ('store_version', 'metrics', 'series')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
        conn.execute_batch("DROP TABLE points").unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
    }

    // spec: INFRA#file-permissions
    #[cfg(unix)]
    #[test]
    fn a_store_file_and_its_sidecars_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("metrics.db")).unwrap();
        store.record(T0, &[load(4.0)]).unwrap();
        for file in ["metrics.db", "metrics.db-wal", "metrics.db-shm"] {
            let mode = dir
                .path()
                .join(file)
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{file} is 0{mode:o}");
        }
    }

    // spec: INFRA#file-permissions
    #[cfg(unix)]
    #[test]
    fn a_store_file_others_can_read_is_refused() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metrics.db");
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let Err(err) = Store::open(&path) else {
            panic!("a 0644 store file must be refused");
        };
        assert!(err.to_string().contains("insecure permissions"), "{err}");
    }

    #[test]
    fn a_store_reopens_with_its_points() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metrics.db");
        Store::open(&path)
            .unwrap()
            .record(T0, &[load(4.0)])
            .unwrap();
        let again = Store::open(&path).unwrap();
        assert_eq!(points(&read(&again, T0 + 600, T0, T0 + 600, None)).len(), 1);
    }
}
