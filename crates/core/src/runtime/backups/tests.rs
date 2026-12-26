use std::{sync::Arc, time::Duration};

use futures_util::FutureExt as _;
use jiff::{SignedDuration, Timestamp};
use parking_lot::Mutex;
use seedling_protocol::{
    backups::{Ending, Outcome, Progress, Trigger, TypeStatus},
    events::{EventSender, OiEvent, new_event_channel},
};
use serde_json::{Value, json};

use super::{
    runner::testing::{FakeRunner, Starting},
    *,
};
use crate::{
    runtime::{
        canopy::{
            link::testing::{EMPTY_STATUS, FakeCanopy, FakeEnroller, registration},
            seedling_app,
        },
        faults,
    },
    system::stub::StubVolumeStorage,
};

mod apps;

const SERVER: &str = "6f8a2b1c-0000-4000-8000-000000000000";
const OTHER: &str = "7deb2793-0425-427e-8a19-7213946fa9be";
const MINUTE: Duration = Duration::from_secs(60);

/// How the fake Canopy answers the backup requests.
struct Answers {
    capabilities: u16,
    report: u16,
    /// Called as a report reaches Canopy.
    on_report: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct Harness {
    db: DbHandle,
    cipher: Arc<Cipher>,
    link: Arc<CanopyLink>,
    canopy: Arc<FakeCanopy>,
    answers: Arc<Mutex<Answers>>,
    runner: Arc<FakeRunner>,
    backups: Arc<Backups>,
    journal: Arc<JournalStaging>,
    volumes: Arc<VolumeStore>,
    events: EventSender,
    now: Arc<Mutex<Timestamp>>,
    paths: Paths,
    _dir: tempfile::TempDir,
}

impl Harness {
    async fn new() -> Self {
        Self::storing(StubVolumeStorage::default(), "").await
    }

    /// A host that keeps volumes in `storage`, at `within` its data directory.
    async fn storing(storage: StubVolumeStorage, within: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            staging: dir.path().join("staging"),
            audit_log: dir.path().join("logs").join("audit.log"),
        };
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(&paths.audit_log, "live\n").unwrap();
        std::fs::write(logs.join("audit.log.1.gz"), "rotated\n").unwrap();
        std::fs::write(logs.join("audit.log-20261203"), "dated\n").unwrap();
        std::fs::write(logs.join("unrelated.log"), "not ours\n").unwrap();
        std::fs::write(logs.join("audit.logger"), "not ours\n").unwrap();

        let answers = Arc::new(Mutex::new(Answers {
            capabilities: 200,
            report: 200,
            on_report: None,
        }));
        let canopy = FakeCanopy::answering({
            let answers = Arc::clone(&answers);
            move |path| {
                let hook = answers.lock().on_report.clone();
                if let ("/backup-report", Some(hook)) = (path, hook) {
                    hook();
                }
                let answers = answers.lock();
                Ok(match path {
                    "/backup-capabilities" => (answers.capabilities, Vec::new()),
                    "/backup-report" => (answers.report, Vec::new()),
                    _ => (200, EMPTY_STATUS.as_bytes().to_vec()),
                })
            }
        });
        let db = DbHandle::open_in_memory().unwrap();
        let cipher = Arc::new(Cipher::for_tests());
        let link = Arc::new(CanopyLink::load_with(
            db.clone(),
            Arc::clone(&cipher),
            std::time::Instant::now(),
            Arc::clone(&canopy) as _,
            FakeEnroller::answering([]),
        ));
        let runner = FakeRunner::new();
        let events = new_event_channel();
        let now = Arc::new(Mutex::new("2026-06-01T12:00:00Z".parse().unwrap()));
        let journal = JournalStaging::new(
            db.clone(),
            Arc::clone(&link),
            Arc::new(crate::system::stub::StubJournal),
            dir.path().join("journal-staging"),
            journal::testing::roomy(),
            {
                let now = Arc::clone(&now);
                Arc::new(move || *now.lock())
            },
        );
        let volumes =
            Arc::new(VolumeStore::new(&dir.path().join(within), Arc::new(storage)).unwrap());
        let backups = Self::backups_over(
            &db, &link, &cipher, &events, &paths, &journal, &volumes, &runner, &now,
        );
        Self {
            db,
            cipher,
            link,
            canopy,
            answers,
            runner,
            backups,
            journal,
            volumes,
            events,
            now,
            paths,
            _dir: dir,
        }
    }

    async fn enrolled() -> Self {
        let harness = Self::new().await;
        harness.enrol(SERVER).await;
        harness
    }

    async fn enrol(&self, server: &str) {
        self.link
            .import_registration_for_tests(registration(server))
            .await;
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the harness's parts, passed through to the backups"
    )]
    fn backups_over(
        db: &DbHandle,
        link: &Arc<CanopyLink>,
        cipher: &Arc<Cipher>,
        events: &EventSender,
        paths: &Paths,
        journal: &Arc<JournalStaging>,
        volumes: &Arc<VolumeStore>,
        runner: &Arc<FakeRunner>,
        now: &Arc<Mutex<Timestamp>>,
    ) -> Arc<Backups> {
        let now = Arc::clone(now);
        Backups::with_runner(
            db.clone(),
            Arc::clone(link),
            Arc::clone(cipher),
            events.clone(),
            paths.clone(),
            Arc::clone(journal),
            Arc::clone(volumes),
            Arc::clone(runner) as _,
            Arc::new(move || *now.lock()),
        )
    }

    /// The backups as after a restart: the same database and link, nothing in
    /// memory.
    fn restarted(&self) -> Arc<Backups> {
        Self::backups_over(
            &self.db,
            &self.link,
            &self.cipher,
            &self.events,
            &self.paths,
            &self.journal,
            &self.volumes,
            &self.runner,
            &self.now,
        )
    }

    /// Let the wall clock and the monotonic one pass `by`.
    async fn advance(&self, by: Duration) {
        {
            *self.now.lock() += SignedDuration::try_from(by).unwrap();
        }
        tokio::time::advance(by).await;
    }

    /// Wait for the runs in progress to end.
    async fn idle(&self) {
        self.until("a run did not end", || {
            self.backups.live.lock().runs.is_empty()
        })
        .await;
    }

    /// Wait for `done` to hold, failing with `why` if it does not.
    ///
    /// Bounded by real time rather than the paused clock: staging runs on the
    /// blocking pool, which takes as long as the machine makes it.
    async fn until(&self, why: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            for _ in 0..50 {
                if done() {
                    return;
                }
                tokio::task::yield_now().await;
            }
            assert!(std::time::Instant::now() < deadline, "{why}");
            // Lets the blocking pool get on without the paused clock moving.
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn session(&self) -> Session {
        self.link.session().expect("the host is enrolled")
    }

    fn status(&self, ty: OwnType) -> TypeStatus {
        self.backups
            .status()
            .unwrap()
            .types
            .into_iter()
            .find(|t| t.backup_type == ty.as_str())
            .unwrap()
    }

    /// Canopy asks for `types`, and the runs started end.
    async fn ask(&self, types: &[&str]) {
        let listed: Vec<_> = types.iter().map(|t| named(t)).collect();
        self.backups.host_reported(&self.session(), &listed);
        self.idle().await;
    }

    fn requests(&self, path: &str) -> Vec<Value> {
        self.canopy
            .requests()
            .into_iter()
            .filter(|r| r.path == path)
            .map(|r| serde_json::from_slice(&r.body).unwrap_or(Value::Null))
            .collect()
    }

    fn faults(&self) -> Vec<(String, String, String)> {
        self.db.call(|db| {
            faults::list_active_faults(db, None)
                .unwrap()
                .into_iter()
                .filter(|f| f.kind == BACKUP_FAILED)
                .map(|f| (f.app.to_string(), f.subject, f.description))
                .collect()
        })
    }

    fn change_configuration(&self) {
        self.db.call(|db| {
            db.conn
                .execute(
                    "INSERT INTO allowed_registries (registry) VALUES (?1)",
                    [uuid::Uuid::new_v4().to_string()],
                )
                .unwrap();
        });
    }
}

/// The source of no instance Canopy names by its type alone.
fn named(backup_type: &str) -> BackupSourceRef {
    BackupSourceRef::builder()
        .type_(backup_type.to_owned())
        .build()
}

/// Let every task that can get on do so, without the paused clock moving.
async fn settled() {
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
}

fn failing(why: &str) -> Result<runner::Snapshot, String> {
    Err(why.to_owned())
}

// spec: BKP#registration
#[tokio::test(start_paused = true)]
async fn both_types_are_registered_once_the_host_is_enrolled() {
    let h = Harness::enrolled().await;
    h.backups.tick().await;
    let sent = h.requests("/backup-capabilities");
    assert_eq!(
        sent,
        [json!({
            "types": [],
            "sources": [{ "type": "seedling-config" }, { "type": "seedling-logs" }],
        })]
    );

    h.backups.tick().await;
    assert_eq!(
        h.requests("/backup-capabilities").len(),
        1,
        "registered types are not registered again"
    );
}

// spec: BKP#registration
#[tokio::test(start_paused = true)]
async fn nothing_is_registered_while_the_host_is_not_enrolled() {
    let h = Harness::new().await;
    h.backups.tick().await;
    assert!(h.canopy.requests().is_empty());
}

// spec: BKP#registration
#[tokio::test(start_paused = true)]
async fn a_restart_registers_again_and_so_does_a_new_registration() {
    let h = Harness::enrolled().await;
    h.backups.tick().await;
    let restarted = h.restarted();
    restarted.tick().await;
    assert_eq!(h.requests("/backup-capabilities").len(), 2);

    h.enrol(OTHER).await;
    restarted.tick().await;
    assert_eq!(h.requests("/backup-capabilities").len(), 3);
}

// spec: BKP#registration
#[tokio::test(start_paused = true)]
async fn a_registration_that_is_refused_is_tried_again_until_it_is_accepted() {
    let h = Harness::enrolled().await;
    h.answers.lock().capabilities = 500;
    h.backups.tick().await;
    assert_eq!(h.requests("/backup-capabilities").len(), 1);

    // Not before the pause between attempts has passed.
    h.advance(Duration::from_secs(1)).await;
    h.backups.tick().await;
    assert_eq!(h.requests("/backup-capabilities").len(), 1);

    h.advance(Duration::from_secs(10)).await;
    h.backups.tick().await;
    assert_eq!(h.requests("/backup-capabilities").len(), 2);

    h.answers.lock().capabilities = 200;
    h.advance(5 * MINUTE).await;
    h.backups.tick().await;
    assert_eq!(h.requests("/backup-capabilities").len(), 3);
    h.backups.tick().await;
    assert_eq!(
        h.requests("/backup-capabilities").len(),
        3,
        "accepted, so no more"
    );
}

// spec: BKP#registration
#[tokio::test(start_paused = true)]
async fn a_host_enrolled_again_registers_without_waiting_for_the_last_enrolments_pause() {
    let h = Harness::enrolled().await;
    h.answers.lock().capabilities = 500;
    h.backups.tick().await;
    h.backups.tick().await;
    assert_eq!(h.requests("/backup-capabilities").len(), 1, "it is waiting");

    h.link.unenrol().await.unwrap();
    h.backups.tick().await;
    h.enrol(OTHER).await;
    h.backups.tick().await;
    assert_eq!(h.requests("/backup-capabilities").len(), 2);
    h.backups.tick().await;
    assert_eq!(h.requests("/backup-capabilities").len(), 2, "it is waiting");

    // With nothing having looked while the host held no registration, and one
    // for the same server as the last.
    h.answers.lock().capabilities = 200;
    h.enrol(OTHER).await;
    h.backups.tick().await;
    assert_eq!(h.requests("/backup-capabilities").len(), 3);
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn a_listed_own_type_starts_one_run_and_another_type_is_ignored() {
    let h = Harness::enrolled().await;
    h.ask(&["seedling-logs", "tamanu-postgres"]).await;

    let started = h.runner.started();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].source.backup_type(), "seedling-logs");
    assert_eq!(started[0].server_id, SERVER);
    assert_eq!(started[0].device_id, format!("device-of-{SERVER}"));
    assert_eq!(
        h.status(OwnType::Logs).last_run.unwrap().trigger,
        Trigger::Canopy
    );
}

// spec: BKP#running-a-backup
#[tokio::test(start_paused = true)]
async fn each_run_has_an_identifier_of_its_own() {
    let h = Harness::enrolled().await;
    h.ask(&["seedling-logs"]).await;
    h.ask(&["seedling-logs"]).await;
    let started = h.runner.started();
    assert_eq!(started.len(), 2);
    assert_ne!(started[0].run_id, started[1].run_id);
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn a_type_has_one_run_at_a_time_and_another_types_waits_its_turn() {
    let h = Harness::enrolled().await;
    h.runner
        .holding()
        .printing(" | 1 hashing, 0 hashed (20 B), 0 cached (0 B), uploaded 10 B, estimating...");
    let session = h.session();
    h.backups.host_reported(&session, &[named("seedling-logs")]);
    h.runner.held().await;
    h.backups.host_reported(&session, &[named("seedling-logs")]);
    tokio::task::yield_now().await;
    assert_eq!(
        h.runner.started().len(),
        1,
        "a second run of the type did not start"
    );

    h.backups
        .host_reported(&session, &[named("seedling-config")]);
    settled().await;
    let waiting = |ty| h.status(ty).running.map(|run| run.waiting);
    assert_eq!(waiting(OwnType::Config), Some(true));
    assert_eq!(waiting(OwnType::Logs), Some(false));
    assert_eq!(
        h.runner.started().len(),
        1,
        "nothing is fetched for a run before its turn"
    );

    let running = h
        .status(OwnType::Logs)
        .running
        .expect("the run is in progress");
    assert_eq!(running.trigger, Trigger::Canopy);
    assert_eq!(
        running.progress,
        Progress {
            bytes_uploaded: Some(10),
            bytes_estimated: None
        }
    );

    h.runner.release();
    h.runner.held().await;
    assert_eq!(h.runner.started().len(), 2);
    assert_eq!(waiting(OwnType::Config), Some(false));
    h.runner.release();
    h.idle().await;
    assert!(h.status(OwnType::Logs).running.is_none());
}

// spec: BKPM#status
// spec: MTR#seedling-metrics
#[tokio::test(start_paused = true)]
async fn a_run_that_waited_is_timed_from_when_its_turn_came() {
    let h = Harness::enrolled().await;
    let started_at = || h.status(OwnType::Config).running.unwrap().started_at;
    h.runner.holding();
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.runner.held().await;
    let asked = *h.now.lock();
    h.backups.run_now("seedling-config", None, None).unwrap();
    h.advance(20 * MINUTE).await;
    settled().await;
    assert_eq!(started_at(), asked, "it is waiting still");

    h.runner.release();
    h.runner.held().await;
    let turn = *h.now.lock();
    assert_eq!(started_at(), turn);
    h.advance(3 * MINUTE).await;
    assert_eq!(started_at(), turn);
    h.runner.release();
    h.idle().await;

    assert_eq!(h.status(OwnType::Config).last_run.unwrap().started_at, turn);
    let figures = h.backups.figures();
    let config = figures.iter().find(|f| f.source == OwnType::Config.into());
    assert_eq!(config.unwrap().last_duration, Some(180.0));
}

/// A progress line of kopia's that has hashed `hashed`.
fn line(hashed: &str) -> String {
    format!(" / 1 hashing, 0 hashed ({hashed}), 0 cached (0 B), uploaded 0 B, estimating...")
}

// spec: BKP#stalled-runs
#[tokio::test(start_paused = true)]
async fn a_run_that_gets_no_further_for_an_hour_fails_and_the_next_has_its_turn() {
    for printed in [None, Some(line("5 MB"))] {
        let h = Harness::enrolled().await;
        h.runner.holding();
        h.backups.run_now("seedling-logs", None, None).unwrap();
        h.runner.held().await;
        h.backups.run_now("seedling-config", None, None).unwrap();
        if let Some(line) = &printed {
            h.runner.print(line);
        }
        settled().await;
        for _ in 0..59 {
            h.advance(MINUTE).await;
            // As kopia does whether or not it has got any further.
            if let Some(line) = &printed {
                h.runner.print(line);
            }
            settled().await;
        }
        assert!(
            h.status(OwnType::Logs).running.is_some(),
            "not within the hour"
        );
        h.advance(MINUTE).await;
        h.until("the run was not ended within the hour", || {
            h.status(OwnType::Logs).last_run.is_some()
        })
        .await;
        h.runner.held().await;

        let status = h.status(OwnType::Logs);
        let last = status.last_run.expect("the stalled run ended");
        assert_eq!(last.outcome, Outcome::Failure);
        let error = last.error.unwrap();
        assert!(error.contains("stopped making progress"), "{error}");
        assert!(status.retry_after.is_some());
        assert_eq!(h.faults().len(), 1);
        h.until("Canopy did not hear of it", || {
            h.requests("/backup-report").len() == 1
        })
        .await;
        let report = &h.requests("/backup-report")[0];
        assert_eq!(report["outcome"], "failure");
        assert_eq!(report["error"], error);

        h.advance(59 * MINUTE).await;
        settled().await;
        h.runner.release();
        h.idle().await;
        assert_eq!(
            h.status(OwnType::Config).last_run.unwrap().outcome,
            Outcome::Success,
            "the wait for its turn did not count"
        );
    }
}

// spec: BKP#stalled-runs
#[tokio::test(start_paused = true)]
async fn an_upload_that_gets_on_at_all_within_each_hour_is_not_stalled() {
    let h = Harness::enrolled().await;
    h.runner.holding();
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.runner.held().await;
    let tail = "estimated 5 TB (24.0%) 90h0m0s left";
    for line in [
        "2 hashing, 0 hashed (1 KB), 0 cached (0 B), uploaded 0 B, estimating...",
        "2 hashing, 1 hashed (1 KB), 0 cached (0 B), uploaded 0 B, estimating...",
        "2 hashing, 1 hashed (1 KB), 1 cached (0 B), uploaded 0 B, estimating...",
        "2 hashing, 1 hashed (1 KB), 1 cached (1 B), uploaded 0 B, estimating...",
        "2 hashing, 1 hashed (1 KB), 1 cached (1 B), uploaded 1 B, estimating...",
        &format!("2 hashing, 1 hashed (1.2 TB), 1 cached (1 B), uploaded 1 TB, {tail}"),
        &format!(
            "2 hashing, 1 hashed (1.2 TB), 1 cached (1 B), uploaded 1 TB, {}",
            tail.replace("24.0", "24.1")
        ),
    ] {
        h.advance(50 * MINUTE).await;
        h.runner.print(&format!(" - {line}"));
        settled().await;
        assert!(h.status(OwnType::Logs).running.is_some(), "before {line}");
    }
    h.advance(50 * MINUTE).await;
    settled().await;
    assert!(h.status(OwnType::Logs).running.is_some());
    h.runner.release();
    h.idle().await;
    assert_eq!(
        h.status(OwnType::Logs).last_run.unwrap().outcome,
        Outcome::Success
    );
}

// spec: BKP#stalled-runs
#[tokio::test(start_paused = true)]
async fn a_line_that_only_starts_a_file_or_guesses_again_at_the_time_left_is_no_progress() {
    let h = Harness::enrolled().await;
    h.runner.holding();
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.runner.held().await;
    let counters = "0 hashed (1 MB), 0 cached (0 B), uploaded 1 MB, estimated 5 GB (24.0%)";
    for minute in 0..70 {
        h.runner.print(&format!(
            " - {} hashing, {counters} {minute}m left",
            minute % 2
        ));
        settled().await;
        h.advance(MINUTE).await;
    }
    h.idle().await;
    assert_eq!(
        h.status(OwnType::Logs).last_run.unwrap().outcome,
        Outcome::Failure
    );
}

// spec: BKP#starting-a-run
#[tokio::test]
async fn turns_come_in_the_order_they_were_asked_for_whichever_run_gets_going_first() {
    let turn = Arc::new(Semaphore::new(1));
    let (first, waits) = run::queue_for(&turn);
    assert!(!waits);
    let (mut second, waits) = run::queue_for(&turn);
    assert!(waits);
    let (mut third, _) = run::queue_for(&turn);
    let (given_up, _) = run::queue_for(&turn);
    let (mut last, _) = run::queue_for(&turn);
    drop(given_up);

    assert!((&mut last).now_or_never().is_none());
    assert!((&mut third).now_or_never().is_none());
    drop(first.await);
    assert!((&mut last).now_or_never().is_none());
    assert!((&mut third).now_or_never().is_none());
    drop((&mut second).now_or_never().expect("the second's turn"));
    assert!((&mut last).now_or_never().is_none());
    drop((&mut third).now_or_never().expect("the third's turn"));
    assert!((&mut last).now_or_never().is_some());
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn a_run_whose_report_is_slow_to_send_does_not_hold_up_the_next() {
    let h = Harness::enrolled().await;
    let delivering = h.backups.delivering.lock().await;
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.backups.run_now("seedling-config", None, None).unwrap();
    h.until("the second run did not end", || {
        h.status(OwnType::Config).last_run.is_some()
    })
    .await;
    assert!(
        h.status(OwnType::Logs).running.is_some(),
        "its report is still to be sent"
    );
    drop(delivering);
    h.idle().await;
    assert_eq!(h.requests("/backup-report").len(), 2);
}

// spec: BKP#starting-a-run
// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn a_run_waiting_its_turn_is_cancelled_with_the_registration_and_gives_its_place_up() {
    let h = Harness::enrolled().await;
    h.runner.holding();
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.runner.held().await;
    h.backups.run_now("seedling-config", None, None).unwrap();
    let mut events = h.events.subscribe();
    h.link.unenrol().await.unwrap();
    h.idle().await;
    let ended: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|e| match e {
            OiEvent::BackupEnded { outcome, .. } => Some(outcome),
            _ => None,
        })
        .collect();
    assert_eq!(ended, [Ending::Cancelled, Ending::Cancelled]);
    assert_eq!(h.runner.started().len(), 1, "it never had its turn");
    assert!(h.requests("/backup-report").is_empty());
    assert!(h.status(OwnType::Config).last_run.is_none());

    h.enrol(OTHER).await;
    h.backups.run_now("seedling-config", None, None).unwrap();
    h.runner.held().await;
    h.runner.release();
    h.idle().await;
    assert_eq!(
        h.status(OwnType::Config).last_run.unwrap().outcome,
        Outcome::Success
    );
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn a_failed_run_holds_the_type_back_for_a_back_off_that_doubles_to_an_hour() {
    let h = Harness::enrolled().await;
    let mut waits = Vec::new();
    for _ in 0..9 {
        h.runner.then_snapshot(failing("no"));
        h.ask(&["seedling-logs"]).await;
        let started = h.runner.started().len();
        let retry = h
            .status(OwnType::Logs)
            .retry_after
            .expect("a back-off is in force");
        let wait = retry.duration_since(*h.now.lock()).as_secs();
        waits.push(wait);

        // Held back until it ends.
        h.ask(&["seedling-logs"]).await;
        assert_eq!(
            h.runner.started().len(),
            started,
            "started during the back-off"
        );
        h.advance(Duration::from_secs(wait.try_into().unwrap()))
            .await;
    }
    assert_eq!(waits, [60, 120, 240, 480, 960, 1920, 3600, 3600, 3600]);

    // Once it has ended, a run starts.
    let before = h.runner.started().len();
    h.ask(&["seedling-logs"]).await;
    assert_eq!(h.runner.started().len(), before + 1);
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn a_back_off_survives_a_restart_and_a_success_ends_it() {
    let h = Harness::enrolled().await;
    h.runner.then_snapshot(failing("no"));
    h.ask(&["seedling-logs"]).await;

    let restarted = h.restarted();
    restarted.host_reported(&h.session(), &[named("seedling-logs")]);
    tokio::task::yield_now().await;
    assert_eq!(
        h.runner.started().len(),
        1,
        "a restart did not end the back-off"
    );

    h.advance(MINUTE).await;
    restarted.host_reported(&h.session(), &[named("seedling-logs")]);
    h.until("the run after the back-off did not end", || {
        restarted.live.lock().runs.is_empty() && h.runner.started().len() == 2
    })
    .await;
    let status = restarted.status().unwrap();
    let logs = &status.types[1];
    assert_eq!(logs.last_run.as_ref().unwrap().outcome, Outcome::Success);
    assert_eq!(logs.retry_after, None);
    assert!(h.db.call(|db| {
        store::load(db, &OwnType::Logs.into())
            .unwrap()
            .consecutive_failures
            == 0
    }));
}

// spec: BKP#starting-a-run
#[tokio::test(start_paused = true)]
async fn one_types_back_off_does_not_hold_the_other_back() {
    let h = Harness::enrolled().await;
    h.runner.then_snapshot(failing("no"));
    h.ask(&["seedling-logs"]).await;
    h.ask(&["seedling-config", "seedling-logs"]).await;
    let types: Vec<_> = h
        .runner
        .started()
        .into_iter()
        .map(|i| i.source.backup_type().to_owned())
        .collect();
    assert_eq!(types, ["seedling-logs", "seedling-config"]);
}

// spec: BKP#starting-a-run
// spec: BKPM#running-a-backup
#[tokio::test(start_paused = true)]
async fn an_operators_run_starts_at_once_during_a_back_off() {
    let h = Harness::enrolled().await;
    h.runner.then_snapshot(failing("no"));
    h.ask(&["seedling-logs"]).await;
    assert!(h.status(OwnType::Logs).retry_after.is_some());

    let run_id = h
        .backups
        .run_now("seedling-logs", None, None)
        .expect("the run starts");
    h.idle().await;
    assert_eq!(h.runner.started().len(), 2);
    let last = h.status(OwnType::Logs).last_run.unwrap();
    assert_eq!(
        (last.run_id, last.trigger, last.outcome),
        (run_id, Trigger::Operator, Outcome::Success)
    );
    assert_eq!(h.status(OwnType::Logs).retry_after, None);
}

// spec: BKPM#running-a-backup
#[tokio::test(start_paused = true)]
async fn an_operators_run_is_refused_for_an_unknown_type_while_not_enrolled_and_while_running() {
    let h = Harness::new().await;
    assert_eq!(
        h.backups.run_now("seedling-logs", None, None),
        Err(OperatorRefusal::NotEnrolled)
    );
    assert_eq!(
        h.backups.run_now("tamanu-postgres", None, None),
        Err(OperatorRefusal::UnknownType("tamanu-postgres".into()))
    );

    h.enrol(SERVER).await;
    h.runner.holding();
    let run_id = h.backups.run_now("seedling-logs", None, None).unwrap();
    assert_eq!(
        h.backups.run_now("seedling-logs", None, None),
        Err(OperatorRefusal::InProgress { run_id })
    );
    h.runner.release();
    h.idle().await;
}

// spec: BKP#starting-a-run
// spec: BKP#outcome
// spec: BKP#failure-fault
#[tokio::test(start_paused = true)]
async fn a_run_that_panics_fails_like_any_other_and_gives_its_type_back() {
    let h = Harness::enrolled().await;
    let mut events = h.events.subscribe();
    h.runner.inspecting(|_| panic!("the run driver fell over"));
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.idle().await;

    let status = h.status(OwnType::Logs);
    assert_eq!(
        status.running, None,
        "the type is not left as one already running"
    );
    let last = status.last_run.expect("the run is recorded");
    assert_eq!(last.outcome, Outcome::Failure);
    assert_eq!(
        last.error.as_deref(),
        Some("the backup run panicked: the run driver fell over")
    );
    assert!(status.retry_after.is_some(), "a back-off is set");
    let reports = h.requests("/backup-report");
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["outcome"], "failure");
    assert_eq!(
        h.faults()
            .into_iter()
            .map(|(_, subject, _)| subject)
            .collect::<Vec<_>>(),
        ["seedling-logs"]
    );
    let ended: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|e| match e {
            OiEvent::BackupEnded { outcome, .. } => Some(outcome),
            _ => None,
        })
        .collect();
    assert_eq!(ended, [Ending::Failure]);

    h.runner.inspecting(|_| ());
    h.backups
        .run_now("seedling-logs", None, None)
        .expect("another run starts");
    h.idle().await;
}

// spec: BKP#configuration-changes
#[tokio::test(start_paused = true)]
async fn a_configuration_change_starts_a_run_once_five_minutes_pass_without_another() {
    let h = Harness::enrolled().await;
    // The first run, for a host nothing has been backed up of.
    h.backups.tick().await;
    h.advance(SETTLE).await;
    h.backups.tick().await;
    h.idle().await;
    assert_eq!(h.runner.started().len(), 1);
    assert_eq!(
        h.status(OwnType::Config).last_run.unwrap().trigger,
        Trigger::Change
    );
    assert_eq!(h.status(OwnType::Config).change_pending, Some(false));

    h.change_configuration();
    h.backups.tick().await;
    assert_eq!(h.status(OwnType::Config).change_pending, Some(true));
    h.advance(SETTLE - Duration::from_secs(10)).await;
    h.backups.tick().await;
    assert_eq!(h.runner.started().len(), 1, "not before five minutes");

    h.advance(Duration::from_secs(10)).await;
    h.backups.tick().await;
    h.idle().await;
    assert_eq!(h.runner.started().len(), 2);
    assert_eq!(h.status(OwnType::Config).change_pending, Some(false));
}

// spec: BKP#configuration-changes
#[tokio::test(start_paused = true)]
async fn changes_a_minute_apart_start_one_run_five_minutes_after_the_last() {
    let h = Harness::enrolled().await;
    h.backups.tick().await;
    h.advance(SETTLE).await;
    h.backups.tick().await;
    h.idle().await;
    let before = h.runner.started().len();

    for _ in 0..3 {
        h.change_configuration();
        h.backups.tick().await;
        h.advance(MINUTE).await;
    }
    h.advance(SETTLE - MINUTE - Duration::from_secs(5)).await;
    h.backups.tick().await;
    assert_eq!(
        h.runner.started().len(),
        before,
        "five minutes have not passed since the last change"
    );
    h.advance(Duration::from_secs(10)).await;
    h.backups.tick().await;
    h.idle().await;
    assert_eq!(h.runner.started().len(), before + 1);
}

// spec: BKP#configuration-changes
#[tokio::test(start_paused = true)]
async fn a_change_during_a_run_starts_exactly_one_more_once_it_settles() {
    let h = Harness::enrolled().await;
    h.backups.tick().await;
    h.advance(SETTLE).await;
    h.runner.holding();
    h.backups.tick().await;
    h.runner.held().await;

    h.change_configuration();
    h.backups.tick().await;
    h.runner.release();
    h.idle().await;
    assert_eq!(h.runner.started().len(), 1);
    assert_eq!(h.status(OwnType::Config).change_pending, Some(true));

    h.advance(SETTLE + Duration::from_secs(1)).await;
    h.backups.tick().await;
    h.runner.release();
    h.idle().await;
    assert_eq!(h.runner.started().len(), 2);
    h.advance(SETTLE * 3).await;
    h.backups.tick().await;
    assert_eq!(h.runner.started().len(), 2, "no more until another change");
}

// spec: BKP#configuration-changes
#[tokio::test(start_paused = true)]
async fn a_change_recorded_before_a_restart_starts_a_run_after_it() {
    let h = Harness::enrolled().await;
    h.backups.tick().await;
    h.advance(SETTLE).await;
    h.backups.tick().await;
    h.idle().await;
    h.change_configuration();

    let restarted = h.restarted();
    restarted.tick().await;
    h.advance(SETTLE + Duration::from_secs(1)).await;
    restarted.tick().await;
    h.until("no run started after the restart", || {
        h.runner.started().len() == 2 && restarted.live.lock().runs.is_empty()
    })
    .await;
    assert_eq!(h.runner.started().len(), 2);
}

// spec: BKP#configuration-changes
#[tokio::test(start_paused = true)]
async fn a_change_made_while_not_enrolled_waits_and_runs_once_the_host_is_enrolled() {
    let h = Harness::new().await;
    h.change_configuration();
    h.backups.tick().await;
    h.advance(SETTLE * 2).await;
    h.backups.tick().await;
    assert!(h.runner.started().is_empty());
    assert_eq!(h.status(OwnType::Config).change_pending, Some(true));

    h.enrol(SERVER).await;
    h.backups.tick().await;
    h.advance(SETTLE + Duration::from_secs(1)).await;
    h.backups.tick().await;
    h.idle().await;
    assert_eq!(h.runner.started().len(), 1);
    assert_eq!(h.status(OwnType::Config).change_pending, Some(false));
}

// spec: BKP#configuration-changes
#[tokio::test(start_paused = true)]
async fn a_host_that_imports_a_registration_backs_up_its_configuration_once_it_settles() {
    let h = Harness::enrolled().await;
    h.backups.tick().await;
    h.advance(SETTLE + Duration::from_secs(1)).await;
    h.backups.tick().await;
    h.idle().await;
    assert_eq!(h.runner.started().len(), 1);

    // Nothing has changed, but nothing has been backed up under this one.
    h.enrol(OTHER).await;
    assert_eq!(h.status(OwnType::Config).change_pending, Some(true));
    h.backups.tick().await;
    h.advance(SETTLE + Duration::from_secs(1)).await;
    h.backups.tick().await;
    h.idle().await;
    assert_eq!(h.runner.started().len(), 2);
}

// spec: BKP#configuration-changes
#[tokio::test(start_paused = true)]
async fn a_change_to_runtime_state_starts_no_run() {
    let h = Harness::enrolled().await;
    h.backups.tick().await;
    h.advance(SETTLE).await;
    h.backups.tick().await;
    h.idle().await;
    let before = h.runner.started().len();

    h.db.call(|db| {
        db.conn
            .execute_batch(
                "INSERT INTO resource_instances (id, app, kind, display_name, created_at) VALUES ('i', 'a', 'container', 'i', 0);
                 INSERT INTO canopy_dns_names (hostname, last_at, last_outcome) VALUES ('example.test', 0, 'accepted');",
            )
            .unwrap();
        faults::file_once(
            db,
            &faults::FaultKey::new(&seedling_app(), "x", ""),
            &faults::FaultMeta::default(),
            "x",
        )
        .unwrap();
    });
    h.backups.tick().await;
    h.advance(SETTLE * 2).await;
    h.backups.tick().await;
    assert_eq!(h.runner.started().len(), before);
    assert_eq!(h.status(OwnType::Config).change_pending, Some(false));
}

// spec: BKP#configuration-changes
#[test]
fn a_change_waits_while_canopy_has_not_been_contacted_for_a_while() {
    use crate::runtime::canopy::unreachable::Quiet;
    let now: Timestamp = "2026-06-01T12:00:00Z".parse().unwrap();
    let quiet = |since: Duration| Quiet {
        last_contact: Some(now - SignedDuration::try_from(since).unwrap()),
        since_start: Duration::from_secs(86_400),
        since_registration: None,
        since_contact: None,
    };
    assert!(schedule::reachable(&quiet(MINUTE), now));
    assert!(!schedule::reachable(&quiet(10 * MINUTE), now));
}

// spec: BKP#configuration-secrets
// spec: BKP#running-a-backup
#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn the_configuration_is_staged_for_the_run_and_gone_when_it_ends() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::enrolled().await;
    let seen = Arc::new(Mutex::new(None));
    h.runner.inspecting({
        let seen = Arc::clone(&seen);
        move |source| {
            let mode = source.metadata().unwrap().permissions().mode() & 0o777;
            let format = std::fs::read_to_string(source.join("FORMAT")).unwrap();
            *seen.lock() = Some((source.to_path_buf(), mode, format));
        }
    });
    h.backups.run_now("seedling-config", None, None).unwrap();
    h.idle().await;

    let (source, mode, format) = seen.lock().take().expect("a snapshot was made");
    assert_eq!(format, "seedling-config 1");
    assert_eq!(mode, 0o700);
    assert_eq!(
        source,
        h.paths.staging.join("seedling-config"),
        "the same source on every run"
    );
    assert!(!source.exists(), "removed once the run ended");

    h.runner.holding();
    h.runner.then_snapshot(failing("upload failed"));
    h.backups.run_now("seedling-config", None, None).unwrap();
    h.runner.held().await;
    assert!(source.exists());
    h.runner.release();
    h.idle().await;
    assert!(!source.exists(), "removed after a run that failed too");
}

// spec: BKP#configuration-consistency
// spec: BKP#configuration-secrets
#[tokio::test(start_paused = true)]
async fn a_configuration_that_cannot_be_decrypted_fails_the_run_and_leaves_nothing_staged() {
    let h = Harness::enrolled().await;
    h.db.call(|db| {
        db.conn
            .execute(
                "INSERT INTO tls_dns_providers (name, kind, config_ciphertext, created_at, updated_at)
                 VALUES ('broken', 'cloudflare', x'00010203', 0, 0)",
                [],
            )
            .unwrap()
    });
    h.backups.run_now("seedling-config", None, None).unwrap();
    h.idle().await;

    assert!(h.runner.sources().is_empty(), "nothing was snapshotted");
    assert!(!h.paths.staging.join("seedling-config").exists());
    let last = h.status(OwnType::Config).last_run.unwrap();
    assert_eq!(last.outcome, Outcome::Failure);
    let error = last.error.unwrap();
    assert!(error.contains("broken"), "{error}");
}

// spec: BKP#configuration-secrets
#[tokio::test(start_paused = true)]
async fn staging_left_behind_by_a_killed_daemon_is_removed_when_it_starts() {
    let h = Harness::new().await;
    let left = h.paths.staging.join("seedling-config");
    std::fs::create_dir_all(left.join("apps/x")).unwrap();
    std::fs::write(left.join("apps/x/seed"), "secret").unwrap();
    std::fs::write(h.paths.staging.join("stray"), "x").unwrap();
    h.backups.sweep_staging().await;
    assert!(!left.exists());
    assert!(!h.paths.staging.join("stray").exists());
}

// spec: BKP#freezing-app-volumes
#[tokio::test(start_paused = true)]
async fn a_staging_folder_of_no_known_source_is_left_as_it_is_when_the_daemon_starts() {
    let h = Harness::new().await;
    let view = h.paths.staging.join("clusters/main/data");
    std::fs::create_dir_all(&view).unwrap();
    std::fs::write(view.join("table"), "live").unwrap();
    let own = h.paths.staging.join("seedling-logs");
    std::fs::create_dir_all(&own).unwrap();
    h.backups.sweep_staging().await;
    assert_eq!(std::fs::read_to_string(view.join("table")).unwrap(), "live");
    assert!(!own.exists());
}

/// Every file under `dir`, by its path within it, with its contents.
fn tree(dir: &std::path::Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for e in std::fs::read_dir(&at).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let rel = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            out.push((
                rel,
                String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned(),
            ));
        }
    }
    out.sort();
    out
}

/// Look at what the next snapshot holds, once it is taken.
fn seen_by(runner: &FakeRunner) -> Arc<Mutex<Vec<(String, String)>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    runner.inspecting({
        let seen = Arc::clone(&seen);
        move |source| *seen.lock() = tree(source)
    });
    seen
}

// spec: BKP#log-contents
// spec: BKP#audit-log-files
#[tokio::test(start_paused = true)]
async fn the_logs_snapshot_holds_its_format_and_the_audit_log_and_its_rotated_files_alone() {
    let h = Harness::enrolled().await;
    let seen = seen_by(&h.runner);
    h.ask(&["seedling-logs"]).await;
    let file = |name: &str, body: &str| (name.to_owned(), body.to_owned());
    assert_eq!(
        *seen.lock(),
        [
            file("FORMAT", "seedling-logs 1"),
            file("audit/audit.log", "live\n"),
            file("audit/audit.log-20261203", "dated\n"),
            file("audit/audit.log.1.gz", "rotated\n"),
        ]
    );
    let staged = h.paths.staging.join("seedling-logs");
    assert_eq!(h.runner.sources(), std::slice::from_ref(&staged));
    assert!(
        !staged.exists(),
        "the staged logs are removed when the run ends"
    );
    assert_eq!(
        h.status(OwnType::Logs).last_run.unwrap().outcome,
        Outcome::Success
    );
}

// spec: BKP#journal-log-files
// spec: BKP#staging-retention
#[tokio::test(start_paused = true)]
async fn the_logs_snapshot_carries_the_staged_journal_logs_until_a_run_succeeds() {
    let h = Harness::enrolled().await;
    let owner =
        crate::system::journal::Owner::App(seedling_protocol::names::AppName::new("demo").unwrap());
    let staged = journal::testing::entry(owner.clone(), "2026-06-01T11:00:00Z", "kept");
    h.journal.stage_now(std::slice::from_ref(&staged)).unwrap();
    let body = String::from_utf8(staged.data.clone()).unwrap();

    h.runner.then_snapshot(Err("the bucket refused it".into()));
    let seen = seen_by(&h.runner);
    h.ask(&["seedling-logs"]).await;
    assert!(seen.lock().contains(&(
        "journal/apps/demo/2026-06-01.export".to_owned(),
        body.clone()
    )));
    assert_eq!(
        h.status(OwnType::Logs).staging.unwrap().oldest_entry,
        Some(staged.recorded_at),
        "a failed run leaves the entries staged"
    );

    h.advance(Duration::from_secs(3600)).await;
    let seen = seen_by(&h.runner);
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.idle().await;
    assert!(
        seen.lock()
            .contains(&("journal/apps/demo/2026-06-01.export".to_owned(), body))
    );
    assert_eq!(h.status(OwnType::Logs).staging.unwrap().oldest_entry, None);
}

// spec: BKP#audit-log-files
#[tokio::test(start_paused = true)]
async fn a_missing_audit_log_directory_fails_the_run_naming_it() {
    let h = Harness::enrolled().await;
    let logs = h.paths.audit_log.parent().unwrap().to_path_buf();
    std::fs::remove_dir_all(&logs).unwrap();
    h.ask(&["seedling-logs"]).await;
    let last = h.status(OwnType::Logs).last_run.unwrap();
    assert_eq!(last.outcome, Outcome::Failure);
    assert!(last.error.unwrap().contains(&logs.display().to_string()));
}

// spec: BKP#audit-log-files
#[tokio::test(start_paused = true)]
async fn an_absent_live_audit_log_does_not_fail_the_run() {
    let h = Harness::enrolled().await;
    std::fs::remove_file(&h.paths.audit_log).unwrap();
    h.ask(&["seedling-logs"]).await;
    assert_eq!(
        h.status(OwnType::Logs).last_run.unwrap().outcome,
        Outcome::Success
    );
}

// spec: BKP#skipped-runs
#[tokio::test(start_paused = true)]
async fn a_skipped_run_reports_nothing_files_nothing_and_backs_off() {
    let h = Harness::enrolled().await;
    h.runner.then_start(Starting::Dormant(
        "canopy answered 409: Machine has no group".into(),
    ));
    h.ask(&["seedling-logs"]).await;

    let last = h.status(OwnType::Logs).last_run.unwrap();
    assert_eq!(last.outcome, Outcome::Skipped);
    assert_eq!(
        last.error.as_deref(),
        Some("canopy answered 409: Machine has no group")
    );
    assert!(h.requests("/backup-report").is_empty());
    assert!(h.faults().is_empty());
    assert!(
        h.status(OwnType::Logs).retry_after.is_some(),
        "counts as a failure for the back-off"
    );
    assert_eq!(h.status(OwnType::Logs).last_success, None);
}

// spec: BKP#skipped-runs
#[tokio::test(start_paused = true)]
async fn a_skipped_run_neither_files_nor_clears_the_failure_fault() {
    let h = Harness::enrolled().await;
    h.runner.then_snapshot(failing("upload failed"));
    h.ask(&["seedling-logs"]).await;
    assert_eq!(h.faults().len(), 1);

    h.advance(MINUTE).await;
    h.runner.then_start(Starting::Dormant("no group".into()));
    h.ask(&["seedling-logs"]).await;
    assert_eq!(
        h.status(OwnType::Logs).last_run.unwrap().outcome,
        Outcome::Skipped
    );
    assert_eq!(h.faults().len(), 1, "the earlier failure still stands");
}

// spec: BKP#skipped-runs
#[tokio::test(start_paused = true)]
async fn a_skipped_configuration_run_leaves_the_change_pending() {
    let h = Harness::enrolled().await;
    h.runner.then_start(Starting::Dormant("no group".into()));
    h.backups.tick().await;
    h.advance(SETTLE).await;
    h.backups.tick().await;
    h.idle().await;
    assert_eq!(
        h.status(OwnType::Config).last_run.unwrap().outcome,
        Outcome::Skipped
    );
    assert_eq!(h.status(OwnType::Config).change_pending, Some(true));
}

// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn a_run_reports_once_whether_it_succeeded_or_failed() {
    let h = Harness::enrolled().await;
    let frozen_at = *h.now.lock();
    h.ask(&["seedling-logs"]).await;
    let reports = h.requests("/backup-report");
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["outcome"], "success");
    assert_eq!(
        reports[0]["snapshot_taken_at"]
            .as_str()
            .and_then(|at| at.parse::<Timestamp>().ok()),
        Some(frozen_at),
        "{}",
        reports[0]
    );
    assert_eq!(reports[0]["type"], "seedling-logs");
    assert_eq!(reports[0]["snapshot_id"], "snapshot-1");
    assert_eq!(reports[0]["bytes_uploaded"], 1234);
    assert_eq!(
        h.status(OwnType::Logs)
            .last_run
            .unwrap()
            .snapshot_id
            .as_deref(),
        Some("snapshot-1")
    );

    h.runner.then_snapshot(failing("upload failed"));
    h.advance(Duration::from_secs(1)).await;
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.idle().await;
    let reports = h.requests("/backup-report");
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[1]["outcome"], "failure");
    assert_eq!(reports[1]["error"], "upload failed");
}

// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn a_run_that_cannot_get_started_still_reports_its_failure() {
    let h = Harness::enrolled().await;
    h.runner.then_start(Starting::Failed(
        "fetching the backup target from canopy: unreachable".into(),
    ));
    h.ask(&["seedling-logs"]).await;
    let reports = h.requests("/backup-report");
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["outcome"], "failure");
    assert_eq!(
        h.status(OwnType::Logs).last_run.unwrap().outcome,
        Outcome::Failure
    );
}

// spec: MTR#seedling-metrics
#[tokio::test(start_paused = true)]
async fn the_metrics_count_runs_by_outcome_and_read_ages_from_the_record() {
    let h = Harness::enrolled().await;
    let logs = |h: &Harness| {
        h.backups
            .figures()
            .into_iter()
            .find(|f| f.source == OwnType::Logs.into())
            .unwrap()
    };
    let before = logs(&h);
    assert_eq!(
        before.runs,
        [("success", 0), ("failure", 0), ("skipped", 0)]
    );
    assert_eq!(before.last_success_age, None);
    assert_eq!(before.last_duration, None);

    h.ask(&["seedling-logs"]).await;
    h.advance(Duration::from_secs(90)).await;
    let after = logs(&h);
    assert_eq!(after.runs, [("success", 1), ("failure", 0), ("skipped", 0)]);
    assert_eq!(after.uploaded_bytes, 1234);
    assert_eq!(after.last_success_age, Some(90.0));
    assert_eq!(after.last_duration, Some(0.0));

    h.runner.then_snapshot(failing("upload failed"));
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.idle().await;
    let failed = logs(&h);
    assert_eq!(
        failed.runs,
        [("success", 1), ("failure", 1), ("skipped", 0)]
    );
    assert_eq!(
        failed.uploaded_bytes, 1234,
        "a failed run uploads nothing it counts"
    );
    assert_eq!(
        failed.last_success_age,
        Some(90.0),
        "the age runs from the latest success"
    );
}

// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn a_backlog_longer_than_a_page_is_sent_in_full_oldest_first() {
    let h = Harness::enrolled().await;
    let runs: Vec<String> = (0..70).map(|_| uuid::Uuid::new_v4().to_string()).collect();
    let kept = runs.clone();
    h.db.call(move |db| {
        for run in &kept {
            let report = runner::failure_report(run.parse().unwrap(), &OwnType::Logs.into(), "no");
            store::keep_unsent(db, run, &serde_json::to_string(&report).unwrap()).unwrap();
        }
    });
    h.backups.host_reported(&h.session(), &[]);
    h.until("the backlog was not sent", || {
        h.requests("/backup-report").len() == runs.len()
    })
    .await;
    let sent: Vec<String> = h
        .requests("/backup-report")
        .iter()
        .map(|r| r["run_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(sent, runs);
    assert!(
        h.db.call(|db| store::unsent_after(db, 0, i64::MAX).unwrap())
            .is_empty()
    );
}

// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn a_report_that_cannot_be_sent_is_kept_across_a_restart_and_sent_under_its_run() {
    let h = Harness::enrolled().await;
    h.answers.lock().report = 503;
    h.ask(&["seedling-logs"]).await;
    let run_id = h.status(OwnType::Logs).last_run.unwrap().run_id;
    assert_eq!(
        h.db.call(|db| store::unsent_after(db, 0, i64::MAX).unwrap())
            .len(),
        1
    );
    let refused = h.requests("/backup-report").len();

    h.answers.lock().report = 200;
    let restarted = h.restarted();
    restarted.host_reported(&h.session(), &[]);
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    let reports = h.requests("/backup-report");
    assert_eq!(reports.len(), refused + 1);
    assert_eq!(reports.last().unwrap()["run_id"], run_id);
    assert!(
        h.db.call(|db| store::unsent_after(db, 0, i64::MAX).unwrap())
            .is_empty()
    );
}

// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn the_outcome_is_recorded_and_its_report_kept_before_the_report_is_sent() {
    let h = Harness::enrolled().await;
    let seen = Arc::new(Mutex::new(None));
    h.answers.lock().on_report = Some(Arc::new({
        let db = h.db.clone();
        let seen = Arc::clone(&seen);
        move || {
            let held = db.call(|db| {
                let record = store::load(db, &OwnType::Logs.into()).unwrap();
                let unsent = store::unsent_after(db, 0, i64::MAX).unwrap();
                (record.last_run.map(|r| r.run_id), unsent.len())
            });
            *seen.lock() = Some(held);
        }
    }));
    h.ask(&["seedling-logs"]).await;
    let run_id = h.status(OwnType::Logs).last_run.unwrap().run_id;
    assert_eq!(*seen.lock(), Some((Some(run_id), 1)));
    assert!(
        h.db.call(|db| store::unsent_after(db, 0, i64::MAX).unwrap())
            .is_empty(),
        "forgotten once sent"
    );
}

// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn a_run_is_recorded_while_another_report_is_sent_and_never_sends_one_already_dealt_with() {
    let h = Harness::enrolled().await;
    let delivering = h.backups.delivering.lock().await;
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.until("the run was not recorded", || {
        h.status(OwnType::Logs).last_run.is_some()
    })
    .await;
    let run_id = h
        .status(OwnType::Logs)
        .last_run
        .expect("recorded while another report is being sent")
        .run_id;
    let kept: Vec<_> =
        h.db.call(|db| store::unsent_after(db, 0, i64::MAX).unwrap())
            .into_iter()
            .map(|u| u.run_id)
            .collect();
    assert_eq!(kept, std::slice::from_ref(&run_id));

    // As a resend that sent it meanwhile would.
    h.db.call(move |db| store::drop_unsent(db, &run_id).unwrap());
    drop(delivering);
    h.idle().await;
    assert!(h.requests("/backup-report").is_empty());
}

// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn a_report_canopy_refuses_is_not_kept() {
    let h = Harness::enrolled().await;
    h.answers.lock().report = 400;
    h.ask(&["seedling-logs"]).await;
    assert!(
        h.db.call(|db| store::unsent_after(db, 0, i64::MAX).unwrap())
            .is_empty()
    );
    assert_eq!(
        h.status(OwnType::Logs).last_run.unwrap().outcome,
        Outcome::Success
    );
}

// spec: BKP#outcome
// spec: BKP#failure-fault
#[tokio::test(start_paused = true)]
async fn a_failure_files_a_fault_for_its_type_with_the_latest_failure_and_a_success_clears_it() {
    let h = Harness::enrolled().await;
    h.runner.then_snapshot(failing("first"));
    h.ask(&["seedling-logs"]).await;
    assert_eq!(
        h.faults(),
        [("seedling".into(), "seedling-logs".into(), "first".into())]
    );

    h.advance(MINUTE).await;
    h.runner.then_snapshot(failing("second"));
    h.ask(&["seedling-logs"]).await;
    assert_eq!(
        h.faults(),
        [("seedling".into(), "seedling-logs".into(), "second".into())]
    );

    // The other type failing is a fault of its own, and its success does not
    // touch the first's.
    h.runner.then_snapshot(failing("other"));
    h.ask(&["seedling-config"]).await;
    assert_eq!(h.faults().len(), 2);
    h.ask(&["seedling-config"]).await;
    h.advance(MINUTE).await;
    h.ask(&["seedling-config"]).await;
    let remaining: Vec<_> = h.faults().into_iter().map(|f| f.1).collect();
    assert_eq!(remaining, ["seedling-logs"]);

    h.advance(MINUTE).await;
    h.ask(&["seedling-logs"]).await;
    assert!(h.faults().is_empty());
}

// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn the_latest_outcomes_survive_a_restart() {
    let h = Harness::enrolled().await;
    h.ask(&["seedling-logs"]).await;
    h.runner.then_snapshot(failing("no"));
    h.advance(Duration::from_secs(5)).await;
    h.ask(&["seedling-config"]).await;
    let restarted = h.restarted().status().unwrap();
    assert_eq!(
        restarted.types[1].last_run.as_ref().unwrap().outcome,
        Outcome::Success
    );
    assert!(restarted.types[1].last_success.is_some());
    assert_eq!(
        restarted.types[0].last_run.as_ref().unwrap().outcome,
        Outcome::Failure
    );
    assert_eq!(restarted.types[0].last_success, None);
}

// spec: BKPM#run-events
// spec: BKP#outcome
#[tokio::test(start_paused = true)]
async fn unenrolling_cancels_a_run_reports_nothing_and_discards_what_was_held() {
    let h = Harness::enrolled().await;
    h.answers.lock().report = 503;
    h.runner.then_snapshot(failing("no"));
    h.ask(&["seedling-config"]).await;
    assert_eq!(h.faults().len(), 1);
    assert_eq!(
        h.db.call(|db| store::unsent_after(db, 0, i64::MAX).unwrap())
            .len(),
        1
    );

    h.runner.holding();
    h.backups.run_now("seedling-logs", None, None).unwrap();
    h.runner.held().await;
    let reports = h.requests("/backup-report").len();
    let mut events = h.events.subscribe();
    h.link.unenrol().await.unwrap();
    h.idle().await;

    assert_eq!(
        h.requests("/backup-report").len(),
        reports,
        "the cancelled run reports nothing"
    );
    assert!(
        h.db.call(|db| store::unsent_after(db, 0, i64::MAX).unwrap())
            .is_empty()
    );
    assert!(h.faults().is_empty(), "every failure fault is cleared");
    assert!(
        h.status(OwnType::Logs).last_run.is_none(),
        "nothing is recorded of the cancelled run"
    );
    assert!(h.status(OwnType::Config).last_run.is_none());
    assert_eq!(h.status(OwnType::Config).change_pending, Some(true));
    let ended: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|e| match e {
            OiEvent::BackupEnded { outcome, .. } => Some(outcome),
            _ => None,
        })
        .collect();
    assert_eq!(ended, [Ending::Cancelled]);
}

// spec: BKPM#run-events
#[tokio::test(start_paused = true)]
async fn every_run_emits_when_it_starts_with_its_trigger_and_when_it_ends_with_its_outcome() {
    let h = Harness::enrolled().await;
    let mut events = h.events.subscribe();
    h.runner.then_snapshot(failing("no"));
    h.ask(&["seedling-logs"]).await;
    h.advance(Duration::from_secs(1)).await;
    let run_id = h.backups.run_now("seedling-config", None, None).unwrap();
    h.idle().await;

    let events: Vec<Value> = std::iter::from_fn(|| events.try_recv().ok())
        .filter(|e| {
            matches!(
                e,
                OiEvent::BackupStarted { .. } | OiEvent::BackupEnded { .. }
            )
        })
        .map(|e| serde_json::to_value(e).unwrap())
        .collect();
    let summary: Vec<_> = events
        .iter()
        .map(|e| {
            (
                e["type"].as_str().unwrap().to_owned(),
                e["backup_type"].as_str().unwrap().to_owned(),
                e["trigger"]
                    .as_str()
                    .or(e["outcome"].as_str())
                    .unwrap()
                    .to_owned(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            (
                "BackupStarted".into(),
                "seedling-logs".into(),
                "canopy".into()
            ),
            (
                "BackupEnded".into(),
                "seedling-logs".into(),
                "failure".into()
            ),
            (
                "BackupStarted".into(),
                "seedling-config".into(),
                "operator".into()
            ),
            (
                "BackupEnded".into(),
                "seedling-config".into(),
                "success".into()
            ),
        ]
    );
    assert_eq!(events[2]["run_id"], run_id);
}

// spec: BKPM#status
#[tokio::test(start_paused = true)]
async fn the_status_lists_both_types_in_order_and_a_change_is_pending_for_the_configuration_alone()
{
    let h = Harness::new().await;
    let status = h.backups.status().unwrap();
    let names: Vec<_> = status
        .types
        .iter()
        .map(|t| t.backup_type.as_str())
        .collect();
    assert_eq!(names, ["seedling-config", "seedling-logs"]);
    assert_eq!(status.types[0].change_pending, Some(true));
    assert_eq!(status.types[1].change_pending, None);
    assert!(
        status
            .types
            .iter()
            .all(|t| t.running.is_none() && t.last_run.is_none() && t.retry_after.is_none())
    );
}

#[test]
fn the_back_off_doubles_from_a_minute_to_an_hour() {
    let secs: Vec<_> = (1..=9).map(|n| backoff(n).as_secs()).collect();
    assert_eq!(secs, [60, 120, 240, 480, 960, 1920, 3600, 3600, 3600]);
    assert_eq!(backoff(u32::MAX).as_secs(), 3600);
}
