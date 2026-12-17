use std::collections::VecDeque;

use parking_lot::Mutex;
use tokio::time::Instant;

use super::*;
use crate::runtime::postgres::catalog::{self, Key};

const DOCUMENT: &str = include_str!("../published/catalog-minimal-trixie.yaml");

/// Answers each fetch from a script, then repeats its last answer, and notes
/// when each fetch was made.
struct Scripted {
    answers: Mutex<VecDeque<Result<String, String>>>,
    last: Mutex<Result<String, String>>,
    at: Mutex<Vec<Instant>>,
}

impl Scripted {
    fn new(answers: impl IntoIterator<Item = Result<String, String>>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into_iter().collect()),
            last: Mutex::new(Err("unreachable".to_owned())),
            at: Mutex::new(Vec::new()),
        })
    }

    fn failing() -> Arc<Self> {
        Self::new([])
    }

    fn fetches(&self) -> usize {
        self.at.lock().len()
    }
}

impl Source for Scripted {
    fn fetch(&self) -> BoxFuture<'_, Result<String, String>> {
        self.at.lock().push(Instant::now());
        let answer = match self.answers.lock().pop_front() {
            Some(answer) => {
                *self.last.lock() = answer.clone();
                answer
            }
            None => self.last.lock().clone(),
        };
        Box::pin(async move { answer })
    }
}

fn fault_held(db: &DbHandle) -> bool {
    db.call(|db| {
        faults::list_active_faults(db, Some(&AppName::new_unchecked("_system")))
            .unwrap()
            .iter()
            .any(|f| f.kind == FAULT_KIND)
    })
}

fn start(db: &DbHandle, source: &Arc<Scripted>) -> tokio::task::JoinHandle<()> {
    let source: Arc<dyn Source> = Arc::clone(source) as _;
    tokio::spawn(keep_fetching(db.clone(), source))
}

/// Let the loop run for `d` of paused time.
async fn run_for(d: Duration) {
    tokio::time::sleep(d).await;
}

const MINUTE: Duration = Duration::from_secs(60);

// spec: PGCL#fetching-the-catalog
#[test]
fn the_retry_wait_doubles_from_a_minute_to_an_hour() {
    let waits: Vec<_> = (1..=9).map(|n| retry_delay(n).as_secs() / 60).collect();
    assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    assert_eq!(retry_delay(u32::MAX), RETRY_CAP);
}

// spec: PGCL#fetching-the-catalog
#[tokio::test(start_paused = true)]
async fn failed_fetches_back_off_and_stay_at_the_cap() {
    let db = DbHandle::open_in_memory().unwrap();
    let source = Scripted::failing();
    let task = start(&db, &source);
    run_for(Duration::from_secs(5 * 60 * 60)).await;
    task.abort();

    let at = source.at.lock().clone();
    let gaps: Vec<_> = at
        .windows(2)
        .map(|w| (w[1] - w[0]).as_secs() / 60)
        .collect();
    assert_eq!(gaps[..9], [1, 2, 4, 8, 16, 32, 60, 60, 60]);
}

// spec: PGCL#fetching-the-catalog
// spec: FLT#host-faults
#[tokio::test(start_paused = true)]
async fn the_fault_is_held_from_the_fifth_failure_until_a_success() {
    let db = DbHandle::open_in_memory().unwrap();
    let mut answers: Vec<Result<String, String>> =
        (0..6).map(|_| Err("unreachable".to_owned())).collect();
    answers.push(Ok(DOCUMENT.to_owned()));
    let source = Scripted::new(answers);
    let task = start(&db, &source);

    // Fetches at 0, 1, 3, 7 and 15 minutes; the sixth at 31, the seventh at 63.
    run_for(10 * MINUTE).await;
    assert_eq!(source.fetches(), 4);
    assert!(!fault_held(&db), "held after four failures");

    run_for(10 * MINUTE).await;
    assert_eq!(source.fetches(), 5);
    assert!(fault_held(&db), "not held after five failures");

    run_for(45 * MINUTE).await;
    assert_eq!(source.fetches(), 7);
    assert!(!fault_held(&db), "still held after a success");
    task.abort();
}

// spec: PGCL#fetching-the-catalog
#[tokio::test(start_paused = true)]
async fn a_failed_fetch_leaves_the_last_good_catalog() {
    let db = DbHandle::open_in_memory().unwrap();
    let broken = "kind: ClusterImageCatalog\nspec:\n  images: []\n".to_owned();
    let source = Scripted::new([Ok(DOCUMENT.to_owned()), Ok(broken)]);
    let task = start(&db, &source);

    run_for(MINUTE).await;
    let good = db.call(|db| catalog::read(db).unwrap());
    assert!(good.fetched_at.is_some());
    assert!(good.base_image(18).is_some());

    // The next fetch is a day on, and finds a catalog listing nothing.
    run_for(REFRESH - MINUTE / 2).await;
    assert_eq!(source.fetches(), 2);
    let after = db.call(|db| catalog::read(db).unwrap());
    assert_eq!(after.fetched_at, good.fetched_at);
    assert_eq!(after.entries, good.entries);
    task.abort();
}

// spec: PGCL#fetching-the-catalog
#[tokio::test(start_paused = true)]
async fn a_success_waits_a_day_before_the_next_fetch() {
    let db = DbHandle::open_in_memory().unwrap();
    let source = Scripted::new([Ok(DOCUMENT.to_owned())]);
    *source.last.lock() = Ok(DOCUMENT.to_owned());
    let task = start(&db, &source);
    run_for(REFRESH - MINUTE).await;
    assert_eq!(source.fetches(), 1);
    run_for(2 * MINUTE).await;
    assert_eq!(source.fetches(), 2);
    task.abort();
}

// spec: PGCL#fetching-the-catalog
#[tokio::test(start_paused = true)]
async fn a_start_soon_after_a_fetch_waits_out_the_day() {
    let db = DbHandle::open_in_memory().unwrap();
    let earlier = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(23);
    db.call(move |db| catalog::replace_fetched(db, &[], &earlier.to_string()))
        .unwrap();
    let source = Scripted::failing();
    let task = start(&db, &source);
    run_for(58 * MINUTE).await;
    assert_eq!(source.fetches(), 0);
    // The wait is taken from the wall clock, so a slow host shortens it a
    // little; stop short of where the failing fetch's own retry would fall.
    run_for(2 * MINUTE + MINUTE / 2).await;
    assert_eq!(source.fetches(), 1);
    task.abort();
    // A fetch never made leaves what was stored.
    assert!(
        db.call(|db| catalog::fetched(db, &Key::base(18)))
            .unwrap()
            .is_none()
    );
}
