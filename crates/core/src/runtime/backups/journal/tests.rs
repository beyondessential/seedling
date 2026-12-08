use std::{collections::VecDeque, sync::atomic::AtomicU64};

use seedling_protocol::names::AppName;

use super::{testing::entry, *};
use crate::{
    runtime::{
        canopy::{
            link::testing::{EMPTY_STATUS, FakeCanopy, FakeEnroller, registration},
            seedling_app,
        },
        secrets::Cipher,
    },
    system::{
        BoxError,
        journal::{InfraComponent, LogEntry, LogStreamOptions},
    },
};

const SERVER: &str = "6f8a2b1c-0000-4000-8000-000000000000";
const NOW: &str = "2026-06-30T12:00:00Z";

/// What the host's standing with Canopy is in a test.
#[derive(Clone, Copy)]
enum Held {
    NotEnrolled,
    Enrolled,
    Unreadable,
}

/// A journal that yields what each attempt to follow it is scripted to.
#[derive(Default)]
struct ScriptedJournal {
    attempts: Mutex<VecDeque<Result<Vec<Followed>, String>>>,
    /// The cursor each attempt followed after.
    afters: Mutex<Vec<Option<String>>>,
    /// Kept so the streams stay open once their script is read.
    senders: Mutex<Vec<tokio::sync::mpsc::Sender<Followed>>>,
}

impl JournalSource for ScriptedJournal {
    fn open(
        &self,
        _opts: LogStreamOptions,
    ) -> Result<tokio::sync::mpsc::Receiver<LogEntry>, BoxError> {
        unreachable!("log streams are not read here")
    }

    fn follow(
        &self,
        after: Option<String>,
    ) -> Result<tokio::sync::mpsc::Receiver<Followed>, BoxError> {
        self.afters.lock().push(after);
        let script = self.attempts.lock().pop_front().unwrap_or(Ok(Vec::new()))?;
        let (tx, rx) = tokio::sync::mpsc::channel(script.len().max(1));
        for followed in script {
            tx.try_send(followed).unwrap();
        }
        self.senders.lock().push(tx);
        Ok(rx)
    }
}

struct Harness {
    db: DbHandle,
    link: Arc<CanopyLink>,
    source: Arc<ScriptedJournal>,
    /// The bytes free on the filesystem, out of 1000.
    free: Arc<AtomicU64>,
    now: Arc<Mutex<Timestamp>>,
    staging: Arc<JournalStaging>,
    dir: tempfile::TempDir,
}

impl Harness {
    async fn new(held: Held) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = DbHandle::open_in_memory().unwrap();
        let cipher = Arc::new(Cipher::for_tests());
        let load = |db: &DbHandle| {
            Arc::new(CanopyLink::load_with(
                db.clone(),
                Arc::clone(&cipher),
                std::time::Instant::now(),
                FakeCanopy::answering(|_| Ok((200, EMPTY_STATUS.as_bytes().to_vec()))) as _,
                FakeEnroller::answering([]),
            ))
        };
        let mut link = load(&db);
        if !matches!(held, Held::NotEnrolled) {
            link.import_registration_for_tests(registration(SERVER))
                .await;
        }
        if matches!(held, Held::Unreadable) {
            db.call(|db| {
                db.conn
                    .execute(
                        "UPDATE canopy_registration SET device_key_ciphertext = x'00'",
                        [],
                    )
                    .unwrap();
            });
            link = load(&db);
            assert!(matches!(link.standing(), Standing::Unreadable(_)));
        }
        let source = Arc::new(ScriptedJournal::default());
        let free = Arc::new(AtomicU64::new(500));
        let now = Arc::new(Mutex::new(NOW.parse().unwrap()));
        let staging = Self::staging_over(&db, &link, &source, &free, &now, dir.path());
        Self {
            db,
            link,
            source,
            free,
            now,
            staging,
            dir,
        }
    }

    fn staging_over(
        db: &DbHandle,
        link: &Arc<CanopyLink>,
        source: &Arc<ScriptedJournal>,
        free: &Arc<AtomicU64>,
        now: &Arc<Mutex<Timestamp>>,
        dir: &Path,
    ) -> Arc<JournalStaging> {
        let free = Arc::clone(free);
        let now = Arc::clone(now);
        JournalStaging::new(
            db.clone(),
            Arc::clone(link),
            Arc::clone(source) as _,
            dir.join("staging"),
            Arc::new(move |_| {
                Ok(Space {
                    available: free.load(std::sync::atomic::Ordering::SeqCst),
                    total: 1000,
                })
            }),
            Arc::new(move || *now.lock()),
        )
    }

    /// The staging as after a restart: the same directory, nothing in memory.
    fn restarted(&self) -> Arc<JournalStaging> {
        Self::staging_over(
            &self.db,
            &self.link,
            &self.source,
            &self.free,
            &self.now,
            self.dir.path(),
        )
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("staging")
    }

    /// Seal into a fresh directory and read back every file it holds.
    fn seal(&self) -> (Seal, BTreeMap<String, String>) {
        let into = tempfile::tempdir().unwrap();
        let seal = self.staging.seal(into.path()).unwrap();
        (seal, messages(into.path()))
    }

    fn faults(&self, kind: &'static str) -> Vec<String> {
        self.db.call(move |db| {
            faults::list_active_faults(db, Some(&seedling_app()))
                .unwrap()
                .into_iter()
                .filter(|f| f.kind == kind)
                .map(|f| f.description)
                .collect()
        })
    }
}

fn app(name: &str) -> Owner {
    Owner::App(AppName::new(name).unwrap())
}

/// Each file under `dir`, by its path within it, with the messages of its
/// entries joined by commas.
fn messages(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let data = std::fs::read(&path).unwrap();
            let text = String::from_utf8_lossy(&data);
            let found: Vec<&str> = text
                .lines()
                .filter_map(|l| l.strip_prefix("MESSAGE="))
                .collect();
            let rel = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            out.insert(rel, found.join(","));
        }
    }
    out
}

fn files(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

// spec: BKP#journal-log-files
#[tokio::test]
async fn entries_are_staged_by_owner_and_utc_day_in_the_export_format() {
    let h = Harness::new(Held::Enrolled).await;
    h.staging
        .stage_now(&[
            entry(app("demo"), "2026-06-29T23:59:59Z", "late"),
            entry(app("demo"), "2026-06-30T00:00:01Z", "early"),
            entry(
                Owner::Infra(InfraComponent::Daemon),
                "2026-06-30T01:00:00Z",
                "daemon",
            ),
        ])
        .unwrap();
    let (_, sealed) = h.seal();
    assert_eq!(
        sealed,
        files(&[
            ("apps/demo/2026-06-29.export", "late"),
            ("apps/demo/2026-06-30.export", "early"),
            ("infra/daemon/2026-06-30.export", "daemon"),
        ])
    );
}

// spec: BKP#journal-log-files
#[cfg(unix)]
#[tokio::test]
async fn the_staging_directory_is_readable_by_its_owner_alone() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::new(Held::Enrolled).await;
    h.staging
        .stage_now(&[entry(app("demo"), "2026-06-30T00:00:01Z", "one")])
        .unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&h.root()), 0o700);
    let file = h.root().join("segments/0/apps/demo/2026-06-30.export");
    assert_eq!(mode(&file), 0o600);
}

// spec: BKP#journal-log-files
#[tokio::test]
async fn a_retry_after_a_failed_append_starts_from_what_was_committed() {
    let h = Harness::new(Held::Enrolled).await;
    let batch = [
        entry(app("demo"), "2026-06-30T00:00:01Z", "one"),
        entry(app("other"), "2026-06-30T00:00:02Z", "two"),
    ];
    // The second file cannot be opened, after the first has been written to.
    let blocker = h.root().join("segments/0/apps/other/2026-06-30.export");
    std::fs::create_dir_all(&blocker).unwrap();
    assert!(h.staging.stage_now(&batch).is_err());
    std::fs::remove_dir(&blocker).unwrap();

    h.staging.stage_now(&batch).unwrap();
    let (_, sealed) = h.seal();
    assert_eq!(
        sealed,
        files(&[
            ("apps/demo/2026-06-30.export", "one"),
            ("apps/other/2026-06-30.export", "two"),
        ])
    );
}

// spec: BKP#journal-log-files
#[tokio::test]
async fn a_restart_resumes_after_the_last_committed_entry_and_drops_what_was_not_committed() {
    let h = Harness::new(Held::Enrolled).await;
    let first = entry(app("demo"), "2026-06-30T00:00:01Z", "one");
    h.staging.stage_now(std::slice::from_ref(&first)).unwrap();

    // A crash between writing more and committing it: bytes past the
    // committed length, a file and a segment the state does not name.
    let seg = h.root().join("segments/0");
    let file = seg.join("apps/demo/2026-06-30.export");
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap();
    f.write_all(&entry(app("demo"), "2026-06-30T00:00:02Z", "uncommitted").data)
        .unwrap();
    std::fs::create_dir_all(seg.join("apps/other")).unwrap();
    std::fs::write(seg.join("apps/other/2026-06-30.export"), "x").unwrap();
    std::fs::create_dir_all(h.root().join("segments/9")).unwrap();

    let restarted = h.restarted();
    let after = restarted
        .with_state(|_, state| Ok(state.cursor.clone()))
        .unwrap();
    assert_eq!(after, Some(first.cursor.clone()));
    assert!(!h.root().join("segments/9").exists());
    let into = tempfile::tempdir().unwrap();
    restarted.seal(into.path()).unwrap();
    assert_eq!(
        messages(into.path()),
        files(&[("apps/demo/2026-06-30.export", "one")])
    );
}

// spec: BKP#journal-log-files
// spec: BKP#staging-retention
#[tokio::test]
async fn a_success_releases_what_its_snapshot_holds_and_a_failure_keeps_it_for_the_next() {
    let h = Harness::new(Held::Enrolled).await;
    h.staging
        .stage_now(&[entry(app("demo"), "2026-06-30T00:00:01Z", "one")])
        .unwrap();
    let (failed, _) = h.seal();
    h.staging
        .stage_now(&[entry(app("demo"), "2026-06-30T00:00:02Z", "two")])
        .unwrap();

    // The failed run's segment is carried again, joined to what came after.
    let (succeeded, sealed) = h.seal();
    assert!(succeeded.through > failed.through);
    assert_eq!(sealed, files(&[("apps/demo/2026-06-30.export", "one,two")]));

    h.staging
        .stage_now(&[entry(app("demo"), "2026-06-30T00:00:03Z", "three")])
        .unwrap();
    h.staging.release(succeeded);
    let (_, sealed) = h.seal();
    assert_eq!(sealed, files(&[("apps/demo/2026-06-30.export", "three")]));
}

// spec: BKP#staging-retention
#[tokio::test]
async fn a_removal_during_a_run_leaves_what_it_snapshots_whole() {
    let h = Harness::new(Held::NotEnrolled).await;
    h.staging
        .stage_now(&[entry(app("demo"), "2026-06-20T00:00:00Z", "old")])
        .unwrap();
    let into = tempfile::tempdir().unwrap();
    h.staging.seal(into.path()).unwrap();
    h.staging.retain().unwrap();
    assert_eq!(
        h.staging.status().oldest_entry,
        None,
        "removed from staging"
    );
    assert_eq!(
        messages(into.path()),
        files(&[("apps/demo/2026-06-20.export", "old")])
    );
}

// spec: BKP#staging-retention
#[tokio::test]
async fn the_age_limit_follows_the_hosts_standing_with_canopy() {
    for (held, limit_days) in [
        (Held::NotEnrolled, 3),
        (Held::Enrolled, 30),
        (Held::Unreadable, 30),
    ] {
        let h = Harness::new(held).await;
        let now: Timestamp = NOW.parse().unwrap();
        let at = |days: i64, secs: i64| {
            (now - SignedDuration::from_hours(days * 24) + SignedDuration::from_secs(secs))
                .to_string()
        };
        h.staging
            .stage_now(&[
                entry(app("demo"), &at(limit_days + 2, 0), "expired"),
                entry(app("demo"), &at(limit_days, -1), "just-expired"),
                entry(app("demo"), &at(limit_days, 1), "just-kept"),
                entry(app("demo"), &at(1, 0), "recent"),
            ])
            .unwrap();
        h.staging.retain().unwrap();
        let (_, sealed) = h.seal();
        let kept: Vec<&str> = sealed.values().flat_map(|v| v.split(',')).collect();
        assert_eq!(kept, ["just-kept", "recent"], "{limit_days} days");
        assert!(
            h.faults(faults::LOGS_CULLED).is_empty(),
            "age removal files no fault"
        );
    }
}

// spec: BKP#staging-retention
#[tokio::test]
async fn pressure_removes_the_oldest_days_first_down_to_the_floor_and_files_the_loss() {
    let h = Harness::new(Held::Enrolled).await;
    h.free.store(50, std::sync::atomic::Ordering::SeqCst);
    h.staging
        .stage_now(&[
            entry(app("demo"), "2026-06-20T10:00:00Z", "ten-days"),
            entry(app("other"), "2026-06-21T10:00:00Z", "nine-days"),
            entry(
                app("demo"),
                "2026-06-23T11:00:00Z",
                "seven-days-and-an-hour",
            ),
            entry(app("demo"), "2026-06-23T13:00:00Z", "under-seven-days"),
            entry(app("demo"), "2026-06-29T10:00:00Z", "one-day"),
        ])
        .unwrap();
    h.staging.retain().unwrap();
    let (_, sealed) = h.seal();
    let kept: Vec<&str> = sealed.values().flat_map(|v| v.split(',')).collect();
    assert_eq!(kept, ["under-seven-days", "one-day"]);

    let culled = h.faults(faults::LOGS_CULLED);
    assert_eq!(culled.len(), 1);
    assert!(culled[0].contains("2026-06-20T10:00:00Z"), "{}", culled[0]);
    assert!(culled[0].contains("2026-06-23T11:00:00Z"), "{}", culled[0]);
}

// spec: BKP#staging-retention
#[tokio::test]
async fn pressure_stops_once_relieved() {
    let h = Harness::new(Held::Enrolled).await;
    h.free.store(50, std::sync::atomic::Ordering::SeqCst);
    h.staging
        .stage_now(&[
            entry(app("demo"), "2026-06-10T10:00:00Z", "first"),
            entry(app("demo"), "2026-06-11T10:00:00Z", "second"),
        ])
        .unwrap();
    let free = Arc::clone(&h.free);
    let staging = JournalStaging::new(
        h.db.clone(),
        Arc::clone(&h.link),
        Arc::clone(&h.source) as _,
        h.root(),
        Arc::new(move |_| {
            // Relieved once one day has gone.
            let available = free.fetch_add(100, std::sync::atomic::Ordering::SeqCst);
            Ok(Space {
                available,
                total: 1000,
            })
        }),
        Arc::new(|| NOW.parse().unwrap()),
    );
    staging.retain().unwrap();
    let into = tempfile::tempdir().unwrap();
    staging.seal(into.path()).unwrap();
    assert_eq!(
        messages(into.path()),
        files(&[("apps/demo/2026-06-11.export", "second")])
    );
}

// spec: BKPM#status
#[tokio::test]
async fn the_status_names_the_oldest_unsent_entry_and_the_bytes_staged() {
    let h = Harness::new(Held::Enrolled).await;
    assert_eq!(
        h.staging.status(),
        Staging {
            oldest_entry: None,
            bytes: 0,
            error: None
        }
    );
    let entries = [
        entry(app("demo"), "2026-06-29T08:00:00Z", "b"),
        entry(
            Owner::Infra(InfraComponent::Proxy),
            "2026-06-29T07:00:00Z",
            "a",
        ),
        entry(app("demo"), "2026-06-30T08:00:00Z", "c"),
    ];
    h.staging.stage_now(&entries).unwrap();
    let status = h.staging.status();
    assert_eq!(
        status.oldest_entry,
        Some("2026-06-29T07:00:00Z".parse().unwrap())
    );
    let bytes: usize = entries.iter().map(|e| e.data.len()).sum();
    assert_eq!(status.bytes, bytes as u64);
}

/// Wait, with time paused, for `done` to hold.
async fn until(why: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{why}");
}

// spec: BKP#journal-log-files
// spec: FLT#reporting-faults
#[tokio::test(start_paused = true)]
async fn a_journal_that_dropped_the_resume_point_files_the_gap() {
    let h = Harness::new(Held::Enrolled).await;
    h.staging
        .stage_now(&[entry(app("demo"), "2026-06-30T01:00:00Z", "before")])
        .unwrap();
    h.source.attempts.lock().push_back(Ok(vec![
        Followed::Gap,
        Followed::Entry(entry(app("demo"), "2026-06-30T05:00:00Z", "after")),
    ]));
    let task = h.staging.spawn();
    until("the gap was not filed", || {
        !h.faults(faults::LOGS_CULLED).is_empty()
    })
    .await;
    task.abort();
    let culled = h.faults(faults::LOGS_CULLED);
    assert!(
        culled[0].contains("2026-06-30T01:00:00Z") && culled[0].contains("2026-06-30T05:00:00Z"),
        "{}",
        culled[0]
    );
    assert_eq!(
        h.source.afters.lock()[0],
        Some(entry(app("demo"), "2026-06-30T01:00:00Z", "before").cursor)
    );
}

// spec: BKP#journal-log-files
// spec: FLT#reporting-faults
#[tokio::test(start_paused = true)]
async fn a_failure_is_held_until_an_attempt_succeeds_and_resumes_from_the_committed_cursor() {
    let h = Harness::new(Held::Enrolled).await;
    let staged = entry(app("demo"), "2026-06-30T01:00:00Z", "one");
    h.source.attempts.lock().extend([
        Ok(vec![
            Followed::Entry(staged.clone()),
            Followed::Failed("the journal went away".into()),
        ]),
        Err("still away".into()),
        Ok(Vec::new()),
    ]);
    let task = h.staging.spawn();
    until("the failure was not held", || {
        !h.faults(faults::LOG_STAGING_FAILED).is_empty()
    })
    .await;
    assert!(h.staging.status().error.is_some());
    until("the failure was not cleared", || {
        h.faults(faults::LOG_STAGING_FAILED).is_empty()
    })
    .await;
    task.abort();
    assert_eq!(h.staging.status().error, None);
    let afters = h.source.afters.lock().clone();
    assert_eq!(afters[0], None, "a first start reads from the oldest entry");
    assert_eq!(afters[1], Some(staged.cursor.clone()));
    assert_eq!(afters[2], Some(staged.cursor));
}

// spec: BKP#journal-log-files
// spec: FLT#reporting-faults
#[tokio::test(start_paused = true)]
async fn a_failure_held_before_a_restart_clears_on_a_quiet_success() {
    let h = Harness::new(Held::Enrolled).await;
    h.db.call(|db| faults::hold_log_staging_failed(db, "the journal went away"));
    let restarted = h.restarted();
    let task = restarted.spawn();
    until("the failure was not cleared", || {
        h.faults(faults::LOG_STAGING_FAILED).is_empty()
    })
    .await;
    task.abort();
}

// spec: BKP#journal-log-files
#[tokio::test]
async fn a_seal_after_a_failed_run_merges_the_sealed_segments() {
    let h = Harness::new(Held::Enrolled).await;
    h.staging
        .stage_now(&[entry(app("demo"), "2026-06-30T00:00:01Z", "one")])
        .unwrap();
    // A run that failed: what it sealed is not released.
    h.seal();
    h.staging
        .stage_now(&[
            entry(app("demo"), "2026-06-30T00:00:02Z", "two"),
            entry(app("other"), "2026-06-30T00:00:03Z", "three"),
        ])
        .unwrap();
    let expected = files(&[
        ("apps/demo/2026-06-30.export", "one,two"),
        ("apps/other/2026-06-30.export", "three"),
    ]);
    let (_, sealed) = h.seal();
    assert_eq!(sealed, expected);

    let mut segments: Vec<String> = std::fs::read_dir(h.root().join("segments"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    segments.sort();
    assert_eq!(segments, ["0"], "the later sealed segment is merged");

    let restarted = h.restarted();
    let into = tempfile::tempdir().unwrap();
    restarted.seal(into.path()).unwrap();
    assert_eq!(messages(into.path()), expected);
}
