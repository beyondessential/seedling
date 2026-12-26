//! Backing up the runtime's own state, and the volumes apps declare, through
//! Canopy.
//!
//! What the runtime backs up it registers with Canopy as backup sources: two
//! types of its own, `seedling-config` and `seedling-logs`, and each backup an
//! installed app declares, of the type the app gives it with the app's name as
//! its instance. It runs a source when Canopy lists it to back up now, when an
//! operator asks, and, for the configuration, once a change to it has settled.
//! A run fetches its target and credentials from Canopy over the runtime's own
//! [link](crate::runtime::canopy::link), has kopia snapshot what the source
//! holds into the group's repository, and reports the outcome.
//!
//! - [`store`] keeps the latest run of each source, the reports not yet sent
//!   and where the configuration stands, durably.
//! - [`declared`] keeps the backups apps declare, durably.
//! - [`config`] and [`logs`] put what each own type holds where kopia can read
//!   it, and [`freeze`] does so for apps' volumes, which [`views`] sees taken
//!   away again.
//! - [`runner`] is the run driver bestool shares with its own agent, behind a
//!   trait so the rest is tested without kopia or an S3 bucket.
//! - [`Backups`] starts runs, one of each source at a time and the rest waiting
//!   their turn while one is carried out, and keeps the registrations, the
//!   settling of changes and the back-offs.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use bestool_canopy::schema::BackupSourceRef;
use jiff::{SignedDuration, Timestamp};
use parking_lot::Mutex;
use seedling_protocol::{
    actor::Actor,
    backups::{AppStatus, LastRun, Outcome, Running, StatusResult, Trigger, TypeStatus},
    events::EventSender,
    names::AppName,
};
use tokio::{
    sync::{Notify, Semaphore},
    time::Instant,
};

pub use self::source::{BackupSource, OwnType, POSTGRES_TYPE};
use self::{
    journal::JournalStaging,
    runner::{Runner, Upload},
    store::SourceRecord,
    views::Left,
};
use crate::{
    runtime::{
        canopy::link::{CanopyError, CanopyLink, Session, Standing},
        db::{Db, DbHandle},
        retry::RetryGate,
        secrets::Cipher,
    },
    system::volume_store::VolumeStore,
};

pub mod config;
pub mod declared;
mod freeze;
pub mod journal;
pub mod logs;
mod run;
pub mod runner;
mod schedule;
mod source;
mod staging;
pub mod store;
mod views;

/// The fault held while the latest run of a backup source has failed: against
/// the app for an app backup, and against `seedling` for an own type.
// spec: FLT#reporting-faults
// spec: FLT#app-faults
pub const BACKUP_FAILED: &str = "backup_failed";

// spec: BKP#configuration-changes
/// How long the configuration must go unchanged before a run is started for
/// a change.
pub const SETTLE: Duration = Duration::from_secs(5 * 60);

// spec: BKP#starting-a-run
// spec: BKP#freezing-app-volumes
/// The back-off after a first failure, which doubles with each further one.
const BACKOFF_BASE: Duration = Duration::from_secs(60);

// spec: BKP#starting-a-run
// spec: BKP#freezing-app-volumes
/// The longest a back-off grows to.
const BACKOFF_CAP: Duration = Duration::from_secs(60 * 60);

// spec: BKP#stalled-runs
/// How long an upload may go without reading, hashing or uploading any more
/// before its run is ended as stalled.
const STALLED_AFTER: Duration = Duration::from_secs(60 * 60);

/// How often the task that starts runs for changes and registers the sources
/// looks at what has to be done.
const POLL: Duration = Duration::from_secs(5);

/// How recently Canopy must have been contacted for a change to be started on
/// as one that can be backed up: a few report intervals, since a report goes
/// out every one.
const REACHABLE_WITHIN: Duration = Duration::from_secs(3 * 60);

// spec: BKP#starting-a-run
/// How long to wait after `failures` consecutive failures of a source, for a
/// back-off to end.
pub fn backoff(failures: u32) -> SignedDuration {
    let steps = failures.saturating_sub(1).min(31);
    let wait = BACKOFF_BASE.saturating_mul(2u32.saturating_pow(steps));
    SignedDuration::try_from(wait.min(BACKOFF_CAP)).expect("a back-off fits a duration")
}

/// Where the runtime puts what it backs up.
#[derive(Debug, Clone)]
pub struct Paths {
    /// Where what a source holds is staged for a run.
    pub staging: PathBuf,
    /// The audit log's configured path.
    pub audit_log: PathBuf,
}

/// The wall clock, replaceable so back-offs are tested without waiting.
pub type Clock = Arc<dyn Fn() -> Timestamp + Send + Sync>;

/// Where a run in progress stands with the host's one turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    Waiting,
    Taken,
    /// Given back, with the run's report still to be sent.
    Over,
}

/// A run in progress.
struct LiveRun {
    run_id: String,
    // spec: BKPM#status
    /// When the run's turn came, or until it does, when the run was started.
    started_at: Timestamp,
    trigger: Trigger,
    turn: Turn,
    upload: Arc<Upload>,
}

/// A change to the configuration waiting to settle.
struct Settle {
    seq: i64,
    registration: String,
    since: Instant,
}

/// What the runtime holds in memory about its backups.
struct Live {
    runs: BTreeMap<BackupSource, LiveRun>,
    /// The app backups whose views of volumes could not be taken away.
    left: BTreeMap<BackupSource, Left>,
    /// How many runs of each source have ended, so a start that read the
    /// back-off without the lock can tell whether a run ended meanwhile.
    ended: BTreeMap<BackupSource, u64>,
    /// Runs that ended with an outcome since the runtime started, by source
    /// and outcome.
    outcomes: BTreeMap<BackupSource, BTreeMap<&'static str, u64>>,
    /// Bytes successful runs uploaded since the runtime started, by source.
    uploaded: BTreeMap<BackupSource, u64>,
    /// The sources last registered with Canopy, and the registration they were
    /// registered under.
    registered: Option<(String, BTreeSet<BackupSource>)>,
    /// The pacing of attempts to register, and the registration they were
    /// made under.
    registration_gate: Option<(String, RetryGate)>,
    settle: Option<Settle>,
}

impl Live {
    // spec: BKPM#status
    /// The source whose run is being carried out, whether or not it is still
    /// one of the host's.
    fn carried_out(&self) -> Option<&BackupSource> {
        self.runs
            .iter()
            .find_map(|(source, run)| (run.turn == Turn::Taken).then_some(source))
    }

    // spec: BKP#registration
    /// The pacing of attempts to register under `registration`, which starts
    /// afresh for each: failures under one that is gone say nothing of the
    /// next.
    fn registration_gate(&mut self, registration: &str) -> &mut RetryGate {
        let held = self
            .registration_gate
            .take()
            .filter(|(under, _)| under == registration);
        let (_, gate) = self.registration_gate.insert(held.unwrap_or_else(|| {
            let gate = RetryGate::new(Duration::from_secs(5), Duration::from_secs(300));
            (registration.to_owned(), gate)
        }));
        gate
    }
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

/// One source's figures for the metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct Figures {
    pub source: BackupSource,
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
    /// The source is not one of the host's.
    NotASource,
    /// A run of the source is in progress.
    InProgress { run_id: String },
    /// A back-off is in force for the source.
    BackingOff,
}

/// Why an operator's run was not started. A back-off holds none back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperatorRefusal {
    /// The type is not an own backup type.
    UnknownType(String),
    /// The app has no app backup of the type.
    NotAnAppBackup,
    /// The host is not enrolled.
    NotEnrolled,
    /// The registration cannot be read, or the store cannot be.
    Unavailable(String),
    /// A run of the source is in progress.
    InProgress { run_id: String },
}

/// The host's backups.
pub struct Backups {
    db: DbHandle,
    link: Arc<CanopyLink>,
    cipher: Arc<Cipher>,
    events: EventSender,
    runner: Arc<dyn Runner>,
    paths: Paths,
    journal: Arc<JournalStaging>,
    volumes: Arc<VolumeStore>,
    clock: Clock,
    live: Mutex<Live>,
    // spec: BKP#starting-a-run
    /// The host's one turn at carrying out a run, which is given to those
    /// waiting for it in the order they asked.
    turn: Arc<Semaphore>,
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
        volumes: Arc<VolumeStore>,
    ) -> Arc<Self> {
        Self::with_runner(
            db,
            link,
            cipher,
            events,
            paths,
            journal,
            volumes,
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
        volumes: Arc<VolumeStore>,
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
            volumes,
            clock,
            live: Mutex::new(Live {
                runs: BTreeMap::new(),
                left: BTreeMap::new(),
                ended: BTreeMap::new(),
                outcomes: BTreeMap::new(),
                uploaded: BTreeMap::new(),
                registered: None,
                registration_gate: None,
                settle: None,
            }),
            turn: Arc::new(Semaphore::new(1)),
            wake: Notify::new(),
            resending: tokio::sync::Mutex::new(()),
            delivering: tokio::sync::Mutex::new(()),
        })
    }

    fn now(&self) -> Timestamp {
        (self.clock)()
    }

    // spec: BKPM#status
    /// Each source's latest run, the run in progress, and what holds the next
    /// one back.
    pub fn status(&self) -> rusqlite::Result<StatusResult> {
        let standing = self.link.standing();
        let (records, config) = self.db.call(|db| {
            let mut records = BTreeMap::new();
            for source in sources(db)? {
                let record = store::load(db, &source)?;
                records.insert(source, record);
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
        let now = self.now();
        let live = self.live.lock();
        let carried_out = live.carried_out().map(BackupSource::to_status);
        let mut status = StatusResult {
            types: Vec::new(),
            apps: Vec::new(),
        };
        for (source, record) in records {
            let running = live.runs.get(&source).map(|run| Running {
                run_id: run.run_id.clone(),
                started_at: run.started_at,
                trigger: run.trigger,
                waiting: run.turn == Turn::Waiting,
                // spec: BKPM#status
                waiting_for: match run.turn {
                    Turn::Waiting => carried_out.clone(),
                    Turn::Taken | Turn::Over => None,
                },
                progress: run.upload.progress(),
            });
            let SourceRecord {
                last_run,
                last_success,
                retry_after,
                ..
            } = record;
            let last_run = last_run.map(LastRun::from);
            let retry_after = retry_after.filter(|after| *after > now);
            match source {
                BackupSource::Own(ty) => status.types.push(TypeStatus {
                    backup_type: ty.as_str().to_owned(),
                    running,
                    last_run,
                    last_success,
                    retry_after,
                    change_pending: if ty == OwnType::Config { pending } else { None },
                    staging: (ty == OwnType::Logs).then(|| staging.clone()),
                }),
                BackupSource::App { app, backup_type } => status.apps.push(AppStatus {
                    app,
                    backup_type,
                    running,
                    last_run,
                    last_success,
                    retry_after,
                }),
            }
        }
        Ok(status)
    }

    // spec: MTR#seedling-metrics
    /// Each source's figures for the metrics, as far as they can be read.
    pub fn figures(&self) -> Vec<Figures> {
        let now = self.now();
        let records: Vec<_> = self.db.call(|db| {
            let sources = sources(db).unwrap_or_else(|e| {
                tracing::warn!("cannot read the app backups for the metrics: {e}");
                own_sources().collect()
            });
            sources
                .into_iter()
                .map(|source| {
                    let record = store::load(db, &source)
                        .inspect_err(|e| {
                            tracing::warn!(
                                backup_type = source.backup_type(),
                                instance = source.instance(),
                                "cannot read the backup record for the metrics: {e}"
                            )
                        })
                        .ok();
                    (source, record)
                })
                .collect()
        });
        records
            .into_iter()
            .map(|(source, record)| {
                let live = self.live.lock();
                let outcomes = live.outcomes.get(&source);
                Figures {
                    runs: OUTCOMES.map(|(_, label)| {
                        let count = outcomes.and_then(|o| o.get(label)).copied();
                        (label, count.unwrap_or(0))
                    }),
                    uploaded_bytes: live.uploaded.get(&source).copied().unwrap_or(0),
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
                    source,
                }
            })
            .collect()
    }

    // spec: BKPM#running-a-backup
    /// Start a run for an operator, of `app`'s backup of `backup_type` or of
    /// the own type it names, whatever back-off is in force, and return its
    /// identifier without waiting for it to end.
    pub fn run_now(
        self: &Arc<Self>,
        backup_type: &str,
        app: Option<&AppName>,
        actor: Option<Arc<Actor>>,
    ) -> Result<String, OperatorRefusal> {
        let source = match app {
            None => OwnType::parse(backup_type)
                .map(BackupSource::Own)
                .ok_or_else(|| OperatorRefusal::UnknownType(backup_type.into()))?,
            Some(app) => {
                let source = BackupSource::App {
                    app: app.clone(),
                    backup_type: backup_type.to_owned(),
                };
                let (app, backup_type) = (app.clone(), backup_type.to_owned());
                self.db
                    .call(move |db| declared::get(db, &app, &backup_type))
                    .map_err(|e| {
                        OperatorRefusal::Unavailable(format!("cannot read the app backups: {e}"))
                    })?
                    .ok_or(OperatorRefusal::NotAnAppBackup)?;
                source
            }
        };
        let session = match self.link.session() {
            Ok(session) => session,
            Err(CanopyError::NotEnrolled) => return Err(OperatorRefusal::NotEnrolled),
            Err(e) => return Err(OperatorRefusal::Unavailable(e.to_string())),
        };
        self.start(source, Trigger::Operator, session, actor)
            .map_err(|refusal| match refusal {
                Refusal::Unavailable(why) => OperatorRefusal::Unavailable(why),
                Refusal::NotASource => OperatorRefusal::NotAnAppBackup,
                Refusal::InProgress { run_id } => OperatorRefusal::InProgress { run_id },
                Refusal::BackingOff => {
                    unreachable!("a back-off holds back no run an operator starts")
                }
            })
    }

    // spec: BKP#starting-a-run
    // spec: BKP#outcome
    /// Act on the response to a host report: start a run of each of the host's
    /// sources it lists to back up now, ignoring any other, and send what could
    /// not be sent before, since Canopy has just been reached. A source that is
    /// running or backing off is left alone.
    pub fn host_reported(self: &Arc<Self>, session: &Session, listed: &[BackupSourceRef]) {
        // Only a source the host has is started, so with those unknown none is.
        let sources = self.db.call(sources).unwrap_or_else(|e| {
            tracing::error!(
                "cannot read what the host backs up, so no backup Canopy asked for was started: {e}"
            );
            BTreeSet::new()
        });
        let asked_for = sources
            .into_iter()
            .filter(|source| listed.iter().any(|named| source.is_named_by(named)));
        for source in asked_for {
            match self.start(source.clone(), Trigger::Canopy, session.clone(), None) {
                Ok(run_id) => {
                    tracing::info!(backup_type = source.backup_type(), instance = source.instance(), %run_id, "Canopy asked for a backup")
                }
                Err(Refusal::NotASource | Refusal::InProgress { .. } | Refusal::BackingOff) => {}
                Err(refusal @ Refusal::Unavailable(_)) => {
                    tracing::warn!(
                        backup_type = source.backup_type(),
                        instance = source.instance(),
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

fn own_sources() -> impl Iterator<Item = BackupSource> {
    OwnType::ALL.into_iter().map(BackupSource::Own)
}

// spec: BKP#backup-sources
/// Every backup source of the host, or an error where the app backups cannot
/// be read, so that none is taken to have gone.
fn sources(db: &Db) -> rusqlite::Result<BTreeSet<BackupSource>> {
    Ok(own_sources().chain(declared::list(db)?).collect())
}

#[cfg(test)]
mod tests;
