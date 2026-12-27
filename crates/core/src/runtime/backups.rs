//! Backing up the runtime's own state through Canopy.
//!
//! The runtime registers two backup types of its own, `seedling-config` and
//! `seedling-logs`, with Canopy, and runs them when Canopy lists them to back
//! up now, when an operator asks, and, for the configuration, once a change to
//! it has settled. A run fetches its target and credentials from Canopy over
//! the runtime's own [link](crate::runtime::canopy::link), has kopia snapshot
//! a staged copy of what the type holds into the group's repository, and
//! reports the outcome.
//!
//! - [`store`] keeps the latest run of each type, the reports not yet sent and
//!   where the configuration stands, durably.
//! - [`config`] and [`logs`] put what each type holds where kopia can read it.
//! - [`runner`] is the run driver bestool shares with its own agent, behind a
//!   trait so the rest is tested without kopia or an S3 bucket.
//! - [`Backups`] starts runs, one of each type at a time, and keeps the
//!   registrations, the settling of changes and the back-offs.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use jiff::{SignedDuration, Timestamp};
use parking_lot::Mutex;
use seedling_protocol::{
    actor::Actor,
    backups::{Outcome, Progress, Running, StatusResult, Trigger, TypeStatus},
    events::EventSender,
};
use tokio::{sync::Notify, time::Instant};

use self::{journal::JournalStaging, runner::Runner};
use crate::runtime::{
    canopy::link::{CanopyLink, Session, Standing},
    db::DbHandle,
    mesh::Mesh,
    retry::RetryGate,
    secrets::Cipher,
};

pub mod config;
mod connections;
pub mod journal;
pub mod logs;
mod run;
pub mod runner;
mod schedule;
mod staging;
pub mod store;

/// The fault held against `seedling` while the latest run of a backup type
/// has failed.
// spec: FLT#reporting-faults
pub const BACKUP_FAILED: &str = "backup_failed";

// spec: BKP#configuration-changes
/// How long the configuration must go unchanged before a run is started for
/// a change.
pub const SETTLE: Duration = Duration::from_secs(5 * 60);

// spec: BKP#starting-a-run
/// The back-off after a first failure, which doubles with each further one.
const BACKOFF_BASE: Duration = Duration::from_secs(60);

// spec: BKP#starting-a-run
/// The longest a back-off grows to.
const BACKOFF_CAP: Duration = Duration::from_secs(60 * 60);

/// How often the task that starts runs for changes and registers the types
/// looks at what has to be done.
const POLL: Duration = Duration::from_secs(5);

/// How recently Canopy must have been contacted for a change to be started on
/// as one that can be backed up: a few report intervals, since a report goes
/// out every one.
const REACHABLE_WITHIN: Duration = Duration::from_secs(3 * 60);

// spec: BKP#starting-a-run
/// How long to wait after `failures` consecutive failures of a type, for a
/// back-off to end.
pub fn backoff(failures: u32) -> SignedDuration {
    let steps = failures.saturating_sub(1).min(31);
    let wait = BACKOFF_BASE.saturating_mul(2u32.saturating_pow(steps));
    SignedDuration::try_from(wait.min(BACKOFF_CAP)).expect("a back-off fits a duration")
}

// spec: BKP#own-backup-type
/// A backup type the runtime registers for its own state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OwnType {
    /// The host's configuration.
    Config,
    /// The audit log and the journal logs.
    Logs,
}

impl OwnType {
    /// Every own type, ordered by name.
    pub const ALL: [Self; 2] = [Self::Config, Self::Logs];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Config => "seedling-config",
            Self::Logs => "seedling-logs",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == name)
    }
}

/// Where the runtime puts what it backs up.
#[derive(Debug, Clone)]
pub struct Paths {
    /// Where what a type holds is staged for a run.
    pub staging: PathBuf,
    /// The audit log's configured path.
    pub audit_log: PathBuf,
}

/// The wall clock, replaceable so back-offs are tested without waiting.
pub type Clock = Arc<dyn Fn() -> Timestamp + Send + Sync>;

/// A run in progress.
struct LiveRun {
    run_id: String,
    started_at: Timestamp,
    trigger: Trigger,
    progress: Arc<Mutex<Progress>>,
}

/// A change to the configuration waiting to settle.
struct Settle {
    seq: i64,
    registration: String,
    since: Instant,
}

/// What the runtime holds in memory about its backups.
struct Live {
    runs: BTreeMap<OwnType, LiveRun>,
    /// How many runs of each type have ended, so a start that read the
    /// back-off without the lock can tell whether a run ended meanwhile.
    ended: BTreeMap<OwnType, u64>,
    /// Runs that ended with an outcome since the runtime started, by type and
    /// outcome.
    outcomes: BTreeMap<(OwnType, &'static str), u64>,
    /// Bytes successful runs uploaded since the runtime started, by type.
    uploaded: BTreeMap<OwnType, u64>,
    /// The registration the types were last registered with Canopy under.
    registered: Option<String>,
    registration_gate: RetryGate,
    settle: Option<Settle>,
}

/// Each outcome a run can end with, and its name as a metric label.
const OUTCOMES: [(Outcome, &str); 3] = [
    (Outcome::Success, "success"),
    (Outcome::Failure, "failure"),
    (Outcome::Skipped, "skipped"),
];

fn outcome_label(outcome: Outcome) -> &'static str {
    OUTCOMES
        .into_iter()
        .find_map(|(o, label)| (o == outcome).then_some(label))
        .expect("every outcome has a label")
}

/// One own type's figures for the metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct Figures {
    pub backup_type: &'static str,
    /// Runs that ended with each outcome since the runtime started.
    pub runs: [(&'static str, u64); 3],
    /// Bytes successful runs uploaded since the runtime started.
    pub uploaded_bytes: u64,
    /// Seconds since the latest successful run ended, if one has.
    pub last_success_age: Option<f64>,
    /// Seconds the latest run to end took, if one has.
    pub last_duration: Option<f64>,
}

/// Why a run Canopy or a change asked for was not started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The store cannot be read.
    Unavailable(String),
    /// A run of the type is in progress.
    InProgress { run_id: String },
    /// A back-off is in force for the type.
    BackingOff,
}

/// Why an operator's run was not started. A back-off holds none back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperatorRefusal {
    /// The type is not an own backup type.
    UnknownType(String),
    /// The host is not enrolled.
    NotEnrolled,
    /// The registration cannot be read, or the store cannot be.
    Unavailable(String),
    /// A run of the type is in progress.
    InProgress { run_id: String },
}

/// The runtime's own backups.
pub struct Backups {
    db: DbHandle,
    link: Arc<CanopyLink>,
    cipher: Arc<Cipher>,
    events: EventSender,
    runner: Arc<dyn Runner>,
    paths: Paths,
    journal: Arc<JournalStaging>,
    mesh: Arc<Mesh>,
    clock: Clock,
    live: Mutex<Live>,
    wake: Notify,
    /// Held while the reports kept for later are being sent.
    resending: tokio::sync::Mutex<()>,
    /// Held while a kept report is being sent.
    delivering: tokio::sync::Mutex<()>,
}

impl Backups {
    /// Backups that run kopia as bestool's agent does.
    pub fn new(
        db: DbHandle,
        link: Arc<CanopyLink>,
        cipher: Arc<Cipher>,
        events: EventSender,
        paths: Paths,
        journal: Arc<JournalStaging>,
        mesh: Arc<Mesh>,
    ) -> Arc<Self> {
        Self::with_runner(
            db,
            link,
            cipher,
            events,
            paths,
            journal,
            mesh,
            Arc::new(runner::KopiaRunner),
            Arc::new(Timestamp::now),
        )
    }

    /// Backups that run through `runner` and read the time from `clock`.
    #[expect(
        clippy::too_many_arguments,
        reason = "each is a separate collaborator the backups are built over"
    )]
    pub fn with_runner(
        db: DbHandle,
        link: Arc<CanopyLink>,
        cipher: Arc<Cipher>,
        events: EventSender,
        paths: Paths,
        journal: Arc<JournalStaging>,
        mesh: Arc<Mesh>,
        runner: Arc<dyn Runner>,
        clock: Clock,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            link,
            cipher,
            events,
            runner,
            paths,
            journal,
            mesh,
            clock,
            live: Mutex::new(Live {
                runs: BTreeMap::new(),
                ended: BTreeMap::new(),
                outcomes: BTreeMap::new(),
                uploaded: BTreeMap::new(),
                registered: None,
                registration_gate: RetryGate::new(Duration::from_secs(5), Duration::from_secs(300)),
                settle: None,
            }),
            wake: Notify::new(),
            resending: tokio::sync::Mutex::new(()),
            delivering: tokio::sync::Mutex::new(()),
        })
    }

    fn now(&self) -> Timestamp {
        (self.clock)()
    }

    // spec: BKPM#status
    /// Each own type's latest run, the run in progress, and what holds the
    /// next one back.
    pub fn status(&self) -> rusqlite::Result<StatusResult> {
        let standing = self.link.standing();
        let (records, config) = self.db.call(|db| {
            let mut records = Vec::new();
            for ty in OwnType::ALL {
                records.push(store::load(db, ty.as_str())?);
            }
            Ok::<_, rusqlite::Error>((records, store::config_state(db)?))
        })?;
        let pending = config.pending_while(match &standing {
            Standing::Enrolled(active) => store::Held::Registration(active.registration_id()),
            Standing::NotEnrolled => store::Held::Nothing,
            Standing::Unreadable(_) => store::Held::Unreadable,
        });
        // spec: BKPM#status
        let staging = self.journal.status();
        let live = self.live.lock();
        let types = OwnType::ALL
            .into_iter()
            .zip(records)
            .map(|(ty, record)| TypeStatus {
                backup_type: ty.as_str().to_owned(),
                running: live.runs.get(&ty).map(|run| Running {
                    run_id: run.run_id.clone(),
                    started_at: run.started_at,
                    trigger: run.trigger,
                    progress: *run.progress.lock(),
                }),
                last_run: record
                    .last_run
                    .map(|run| seedling_protocol::backups::LastRun {
                        run_id: run.run_id,
                        started_at: run.started_at,
                        ended_at: run.ended_at,
                        trigger: run.trigger,
                        outcome: run.outcome,
                        snapshot_id: run.snapshot_id,
                        snapshot_taken_at: run.snapshot_taken_at,
                        error: run.error,
                    }),
                last_success: record.last_success,
                retry_after: record.retry_after.filter(|after| *after > self.now()),
                change_pending: if ty == OwnType::Config { pending } else { None },
                staging: (ty == OwnType::Logs).then(|| staging.clone()),
            })
            .collect();
        Ok(StatusResult { types })
    }

    // spec: MTR#seedling-metrics
    /// Each own type's figures for the metrics, as far as they can be read.
    pub fn figures(&self) -> Vec<Figures> {
        let now = self.now();
        let (outcomes, uploaded) = {
            let live = self.live.lock();
            (live.outcomes.clone(), live.uploaded.clone())
        };
        OwnType::ALL
            .into_iter()
            .map(|ty| {
                let record = self
                    .db
                    .call(move |db| store::load(db, ty.as_str()))
                    .inspect_err(|e| {
                        tracing::warn!(
                            backup_type = ty.as_str(),
                            "cannot read the backup record for the metrics: {e}"
                        )
                    })
                    .ok();
                Figures {
                    backup_type: ty.as_str(),
                    runs: OUTCOMES.map(|(_, label)| {
                        (label, outcomes.get(&(ty, label)).copied().unwrap_or(0))
                    }),
                    uploaded_bytes: uploaded.get(&ty).copied().unwrap_or(0),
                    last_success_age: record
                        .as_ref()
                        .and_then(|r| r.last_success)
                        .map(|at| now.duration_since(at).as_secs_f64().max(0.0)),
                    last_duration: record.and_then(|r| r.last_run).map(|run| {
                        run.ended_at
                            .duration_since(run.started_at)
                            .as_secs_f64()
                            .max(0.0)
                    }),
                }
            })
            .collect()
    }

    // spec: BKPM#running-a-backup
    /// Start a run for an operator, whatever back-off is in force, and return
    /// its identifier without waiting for it to end.
    pub fn run_now(
        self: &Arc<Self>,
        backup_type: &str,
        actor: Option<Arc<Actor>>,
    ) -> Result<String, OperatorRefusal> {
        let ty = OwnType::parse(backup_type)
            .ok_or_else(|| OperatorRefusal::UnknownType(backup_type.into()))?;
        let session = match self.link.session() {
            Ok(session) => session,
            Err(crate::runtime::canopy::link::CanopyError::NotEnrolled) => {
                return Err(OperatorRefusal::NotEnrolled);
            }
            Err(e) => return Err(OperatorRefusal::Unavailable(e.to_string())),
        };
        self.start(ty, Trigger::Operator, session, actor)
            .map_err(|refusal| match refusal {
                Refusal::Unavailable(why) => OperatorRefusal::Unavailable(why),
                Refusal::InProgress { run_id } => OperatorRefusal::InProgress { run_id },
                Refusal::BackingOff => {
                    unreachable!("a back-off holds back no run an operator starts")
                }
            })
    }

    // spec: BKP#starting-a-run
    // spec: BKP#outcome
    /// Act on the response to a host report: start a run of each own type it
    /// lists to back up now, ignoring any other, and send what could not be
    /// sent before, since Canopy has just been reached. A type that is running
    /// or backing off is left alone.
    pub fn host_reported(self: &Arc<Self>, session: &Session, listed: &[String]) {
        for name in listed {
            let Some(ty) = OwnType::parse(name) else {
                continue;
            };
            match self.start(ty, Trigger::Canopy, session.clone(), None) {
                Ok(run_id) => {
                    tracing::info!(backup_type = ty.as_str(), %run_id, "Canopy asked for a backup")
                }
                Err(Refusal::InProgress { .. } | Refusal::BackingOff) => {}
                Err(refusal) => {
                    tracing::warn!(
                        backup_type = ty.as_str(),
                        ?refusal,
                        "a backup Canopy asked for was not started"
                    )
                }
            }
        }
        let this = Arc::clone(self);
        let session = session.clone();
        tokio::spawn(async move { this.resend_unsent(&session).await });
    }
}

#[cfg(test)]
mod tests;
