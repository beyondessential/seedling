//! A runner that makes no snapshots, for tests of everything around one.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Arc,
};

use bestool_canopy::{
    async_trait,
    schema::{BackupPurpose, ReportArgs, RunOutcome},
};
use jiff::Timestamp;
use parking_lot::Mutex;
use seedling_protocol::backups::Progress;

use super::{Identity, Runner, Running, Snapshot, Start};
use crate::runtime::canopy::link::Session;

/// How starting a run comes out.
#[derive(Debug, Clone)]
pub enum Starting {
    Started,
    Dormant(String),
    Failed(String),
}

/// Looks at what is staged when it is snapshotted.
pub type Inspect = Arc<dyn Fn(&Path) + Send + Sync>;

#[derive(Default)]
struct State {
    starting: VecDeque<Starting>,
    snapshots: VecDeque<Result<Snapshot, String>>,
    progress: Option<Progress>,
    inspect: Option<Inspect>,
    held: bool,
    started: Vec<Identity>,
    sources: Vec<PathBuf>,
    count: usize,
}

/// Starts runs that snapshot nothing, as it is told to.
///
/// Each of its answers is taken from a queue of what it was told, and is a
/// success once the queue is empty.
#[derive(Clone)]
pub struct FakeRunner {
    state: Arc<Mutex<State>>,
    release: Arc<tokio::sync::Semaphore>,
    entered: Arc<tokio::sync::Semaphore>,
}

impl FakeRunner {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Arc::default(),
            release: Arc::new(tokio::sync::Semaphore::new(0)),
            entered: Arc::new(tokio::sync::Semaphore::new(0)),
        })
    }

    /// The next start comes out as `starting`.
    pub fn then_start(&self, starting: Starting) -> &Self {
        self.state.lock().starting.push_back(starting);
        self
    }

    /// The next snapshot comes out as `snapshot`.
    pub fn then_snapshot(&self, snapshot: Result<Snapshot, String>) -> &Self {
        self.state.lock().snapshots.push_back(snapshot);
        self
    }

    /// Every snapshot reports `progress` while it is being made.
    pub fn with_progress(&self, progress: Progress) -> &Self {
        self.state.lock().progress = Some(progress);
        self
    }

    /// Every snapshot calls `inspect` with what it was asked to snapshot,
    /// while it is still there.
    pub fn inspecting(&self, inspect: impl Fn(&Path) + Send + Sync + 'static) -> &Self {
        self.state.lock().inspect = Some(Arc::new(inspect));
        self
    }

    /// Every snapshot waits to be let go by [`Self::release`].
    pub fn holding(&self) -> &Self {
        self.state.lock().held = true;
        self
    }

    /// Let one held snapshot finish.
    pub fn release(&self) {
        self.release.add_permits(1);
    }

    /// Wait until a snapshot is held.
    pub async fn held(&self) {
        self.entered.acquire().await.unwrap().forget();
    }

    /// The identity of every run started, in order.
    pub fn started(&self) -> Vec<Identity> {
        self.state.lock().started.clone()
    }

    /// What each snapshot was asked to snapshot, in order.
    pub fn sources(&self) -> Vec<PathBuf> {
        self.state.lock().sources.clone()
    }
}

#[async_trait]
impl Runner for FakeRunner {
    async fn start(&self, _session: Session, identity: Identity) -> Result<Start, String> {
        let starting = {
            let mut state = self.state.lock();
            state.started.push(identity.clone());
            state.starting.pop_front().unwrap_or(Starting::Started)
        };
        match starting {
            Starting::Started => Ok(Start::Started(Box::new(FakeRun {
                runner: self.clone(),
                identity,
                taken_at: Mutex::new(None),
            }))),
            Starting::Dormant(reason) => Ok(Start::Dormant(reason)),
            Starting::Failed(error) => Err(error),
        }
    }
}

struct FakeRun {
    runner: FakeRunner,
    identity: Identity,
    taken_at: Mutex<Option<cronexpr::jiff::Timestamp>>,
}

#[async_trait]
impl Running for FakeRun {
    fn set_taken_at(&self, at: Timestamp) {
        let at = cronexpr::jiff::Timestamp::from_nanosecond(at.as_nanosecond())
            .expect("a moment the driver's clock holds");
        // Write-once, as the driver keeps it.
        self.taken_at.lock().get_or_insert(at);
    }

    async fn snapshot(
        &mut self,
        source: &Path,
        progress: Arc<Mutex<Progress>>,
    ) -> Result<Snapshot, String> {
        let (inspect, reported, held, next, count) = {
            let mut state = self.runner.state.lock();
            state.sources.push(source.to_path_buf());
            state.count += 1;
            (
                state.inspect.clone(),
                state.progress,
                state.held,
                state.snapshots.pop_front(),
                state.count,
            )
        };
        if let Some(inspect) = inspect {
            inspect(source);
        }
        if let Some(reported) = reported {
            *progress.lock() = reported;
        }
        if held {
            self.runner.entered.add_permits(1);
            self.runner.release.acquire().await.unwrap().forget();
        }
        next.unwrap_or_else(|| {
            Ok(Snapshot {
                id: Some(format!("snapshot-{count}")),
                bytes_uploaded: Some(1234),
            })
        })
    }

    async fn report(self: Box<Self>, outcome: Result<Snapshot, String>) -> ReportArgs {
        let builder = ReportArgs::builder()
            .run_id(self.identity.run_id)
            .type_(self.identity.backup_type.clone())
            .purpose(BackupPurpose::Backup)
            .maybe_snapshot_taken_at(*self.taken_at.lock());
        match outcome {
            Ok(snapshot) => builder
                .outcome(RunOutcome::Success)
                .maybe_snapshot_id(snapshot.id)
                .maybe_bytes_uploaded(snapshot.bytes_uploaded)
                .build(),
            Err(error) => builder.outcome(RunOutcome::Failure).error(error).build(),
        }
    }
}
