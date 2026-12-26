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

use super::{Identity, Runner, Running, Snapshot, Start, Upload};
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
    line: Option<String>,
    uploading: Option<Arc<Upload>>,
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

    /// Kopia prints `line` as every snapshot starts.
    pub fn printing(&self, line: &str) -> &Self {
        self.state.lock().line = Some(line.to_owned());
        self
    }

    /// Kopia prints `line` during the latest snapshot.
    pub fn print(&self, line: &str) {
        let uploading = self.state.lock().uploading.clone();
        uploading.expect("a snapshot is being made").line(line);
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
    taken_at: Mutex<Option<Timestamp>>,
}

#[async_trait]
impl Running for FakeRun {
    fn set_taken_at(&self, at: Timestamp) {
        // Write-once, as the driver keeps it.
        self.taken_at.lock().get_or_insert(at);
    }

    async fn snapshot(&mut self, source: &Path, upload: Arc<Upload>) -> Result<Snapshot, String> {
        let (inspect, line, held, next, count) = {
            let mut state = self.runner.state.lock();
            state.sources.push(source.to_path_buf());
            state.count += 1;
            state.uploading = Some(Arc::clone(&upload));
            (
                state.inspect.clone(),
                state.line.clone(),
                state.held,
                state.snapshots.pop_front(),
                state.count,
            )
        };
        if let Some(inspect) = inspect {
            inspect(source);
        }
        if let Some(line) = line {
            upload.line(&line);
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
            .type_(self.identity.source.backup_type().to_owned())
            .maybe_instance(self.identity.source.instance().map(str::to_owned))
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
