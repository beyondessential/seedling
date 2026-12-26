//! Running one backup against Canopy's repository.
//!
//! The run driver bestool's own agent files its snapshots with is a library
//! the runtime uses as it is, so a group's repository reads the same whichever
//! agent a machine runs. It is behind [`Runner`] so that the code around it,
//! which decides when a run starts and what it means, is tested without kopia
//! and an S3 bucket to run it against.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use bestool_canopy::{
    CanopyClient, async_trait,
    schema::{BackupPurpose, ReportArgs, RunOutcome},
};
use bestool_kopia::{
    RunAs,
    canopy::{
        BackupRun, ProgressLines, RotationRetry, RunIdentity, SnapshotResult, Source, trim_error,
    },
    progress::parse_progress,
};
use jiff::Timestamp;
use parking_lot::Mutex;
use seedling_protocol::backups::Progress;
use uuid::Uuid;

use super::BackupSource;
use crate::runtime::canopy::link::Session;

#[cfg(test)]
pub(crate) mod testing;

/// Whose run it is.
#[derive(Debug, Clone)]
pub struct Identity {
    pub source: BackupSource,
    pub server_id: String,
    pub device_id: String,
    pub run_id: Uuid,
}

/// What starting a run came to.
pub enum Start {
    /// The target was fetched and the run is under way.
    Started(Box<dyn Running>),
    /// Canopy has nowhere to put the backup, for the reason it gave.
    Dormant(String),
}

/// A snapshot that was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub id: Option<String>,
    pub bytes_uploaded: Option<i64>,
}

/// Starts runs under a Canopy registration.
#[async_trait]
pub trait Runner: Send + Sync {
    /// Fetch the backup target and get ready to snapshot into it.
    ///
    /// The error says why that could not be done, other than Canopy having
    /// nowhere to put the backup.
    async fn start(&self, session: Session, identity: Identity) -> Result<Start, String>;
}

/// A run under way.
#[async_trait]
pub trait Running: Send {
    /// Record the moment what is snapshotted was frozen.
    fn set_taken_at(&self, at: Timestamp);

    /// Snapshot `source`, keeping `progress` as far as the upload has got.
    async fn snapshot(
        &mut self,
        source: &Path,
        progress: Arc<Mutex<Progress>>,
    ) -> Result<Snapshot, String>;

    /// Stop the run and build the report of its outcome, without sending it.
    async fn report(self: Box<Self>, outcome: Result<Snapshot, String>) -> ReportArgs;
}

/// The report of a run that failed before it could be started.
pub fn failure_report(run_id: Uuid, source: &BackupSource, error: &str) -> ReportArgs {
    ReportArgs::builder()
        .run_id(run_id)
        .type_(source.backup_type().to_owned())
        .maybe_instance(source.instance().map(str::to_owned))
        .purpose(BackupPurpose::Backup)
        .outcome(RunOutcome::Failure)
        .error(error.to_owned())
        .build()
}

/// A failure, as the driver wants it handed to it.
#[derive(Debug)]
struct RunError(String);

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RunError {}

/// Runs backups through kopia, as bestool's agent does.
pub struct KopiaRunner;

#[async_trait]
impl Runner for KopiaRunner {
    // spec: BKP#running-a-backup
    // spec: BKP#snapshot-identity
    async fn start(&self, session: Session, identity: Identity) -> Result<Start, String> {
        let client = Arc::new(CanopyClient::new(session));
        let started = BackupRun::start(
            client,
            RunIdentity {
                backup_type: identity.source.backup_type(),
                instance: identity.source.instance(),
                server_id: &identity.server_id,
                device_id: Some(&identity.device_id),
                run_id: identity.run_id,
                // spec: BKP#skipped-runs
                rotation_retry: RotationRetry::default(),
            },
        )
        .await
        .map_err(|e| trim_error(&e))?;
        Ok(match started {
            bestool_kopia::canopy::Start::Started(run) => {
                Start::Started(Box::new(KopiaRun { run }))
            }
            bestool_kopia::canopy::Start::Dormant(dormant) => Start::Dormant(dormant.to_string()),
        })
    }
}

struct KopiaRun {
    run: BackupRun<Session>,
}

#[async_trait]
impl Running for KopiaRun {
    fn set_taken_at(&self, at: Timestamp) {
        // bestool is on another release of jiff than the runtime is.
        match cronexpr::jiff::Timestamp::from_nanosecond(at.as_nanosecond()) {
            Ok(at) => self.run.set_taken_at(at),
            Err(e) => tracing::warn!("cannot pass the snapshot moment to the backup run: {e}"),
        }
    }

    // spec: BKP#progress
    async fn snapshot(
        &mut self,
        source: &Path,
        progress: Arc<Mutex<Progress>>,
    ) -> Result<Snapshot, String> {
        let lines: ProgressLines = Arc::new(move |line| {
            if let Some(parsed) = parse_progress(line) {
                *progress.lock() = Progress {
                    bytes_uploaded: u64::try_from(parsed.uploaded_bytes).ok(),
                    bytes_estimated: parsed.estimated_bytes.and_then(|b| u64::try_from(b).ok()),
                };
            }
        });
        let snapshot = self
            .run
            .snapshot(
                Source {
                    path: source,
                    tags: &BTreeMap::new(),
                    ignore: &[],
                    // The staged folder is readable by the daemon's account
                    // alone, the audit log's directory by it and no other
                    // account that has to exist, and an app's volumes by
                    // whichever accounts its containers run as.
                    run_as: RunAs::CurrentUser,
                },
                Some(lines),
            )
            .await
            .map_err(|e| trim_error(&e))?;
        Ok(Snapshot {
            id: snapshot.id,
            bytes_uploaded: snapshot.bytes_uploaded,
        })
    }

    async fn report(self: Box<Self>, outcome: Result<Snapshot, String>) -> ReportArgs {
        match &outcome {
            Ok(snapshot) => {
                let result = SnapshotResult {
                    id: snapshot.id.clone(),
                    bytes_uploaded: snapshot.bytes_uploaded,
                };
                self.run.into_report::<RunError>(Ok(&result)).await
            }
            Err(error) => {
                let error = RunError(error.clone());
                self.run.into_report(Err(&error)).await
            }
        }
    }
}
