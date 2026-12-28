//! One run: starting it, carrying it out, telling Canopy and recording what
//! came of it.

use std::{panic::AssertUnwindSafe, sync::Arc};

use bestool_canopy::{CanopyClient, schema::ReportArgs};
use futures_util::FutureExt as _;
use jiff::Timestamp;
use parking_lot::{Mutex, MutexGuard};
use seedling_protocol::{
    actor::Actor,
    backups::{Ending, Outcome, Progress, Trigger},
};
use uuid::Uuid;

use super::{
    Backups, LiveRun, OwnType, Refusal,
    connections::Holds,
    runner::{self, Identity, Snapshot},
    store,
};
use crate::runtime::{
    canopy::link::{Session, write_if_current},
    mesh,
};

/// How a run ended, with what has to be recorded and reported of it.
struct Finished {
    outcome: Outcome,
    error: Option<String>,
    snapshot_id: Option<String>,
    snapshot_taken_at: Option<Timestamp>,
    /// For a successful run of the configuration, the state of the
    /// configuration it backed up.
    config_seq: Option<i64>,
    /// For a successful run of the logs, the entries of the mesh connection
    /// log it backed up.
    connections: Option<Holds>,
    /// What to tell Canopy, which a skipped run has none of.
    report: Option<ReportArgs>,
    /// What a successful run uploaded, as it reported it.
    bytes_uploaded: Option<i64>,
}

impl Finished {
    fn skipped(reason: String) -> Self {
        Self {
            outcome: Outcome::Skipped,
            error: Some(reason),
            snapshot_id: None,
            snapshot_taken_at: None,
            config_seq: None,
            connections: None,
            report: None,
            bytes_uploaded: None,
        }
    }

    fn failed(error: String, report: ReportArgs) -> Self {
        Self {
            outcome: Outcome::Failure,
            error: Some(error),
            snapshot_id: None,
            snapshot_taken_at: None,
            config_seq: None,
            connections: None,
            report: Some(report),
            bytes_uploaded: None,
        }
    }
}

/// What a panic said, where it said anything.
fn panic_message(panic: &(dyn std::any::Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("for no reason given")
}

/// Holds the type's one run slot for as long as the run has it, and gives it
/// back however the run ends, an unwind included: a slot left behind would
/// refuse every later run of the type as one already in progress, until the
/// daemon restarted.
struct Slot {
    backups: Arc<Backups>,
    ty: OwnType,
}

impl Drop for Slot {
    // spec: BKP#starting-a-run
    fn drop(&mut self) {
        let mut live = self.backups.live.lock();
        live.runs.remove(&self.ty);
        *live.ended.entry(self.ty).or_default() += 1;
    }
}

/// What came of sending a report.
enum Delivery {
    Sent,
    /// Canopy could not be reached, or could not take it just now.
    Keep,
    /// Canopy answered and refused it, which sending it again will not change.
    Refused,
}

/// Whether a failure to send says nothing about the report itself: Canopy was
/// not reached, or answered that it was in no state to take it.
fn transient(error: &bestool_canopy::Error) -> bool {
    match error.http() {
        None => true,
        Some(http) => {
            http.status.is_server_error()
                || http.status == bestool_canopy::http::StatusCode::TOO_MANY_REQUESTS
                || http.status == bestool_canopy::http::StatusCode::REQUEST_TIMEOUT
        }
    }
}

impl Backups {
    // spec: BKP#starting-a-run
    // spec: BKP#running-a-backup
    /// Start a run of `ty`, unless one is in progress or a back-off is in
    /// force for it, which an operator's run is not held back by. Returns the
    /// run's identifier without waiting for it to end.
    pub(super) fn start(
        self: &Arc<Self>,
        ty: OwnType,
        trigger: Trigger,
        session: Session,
        actor: Option<Arc<Actor>>,
    ) -> Result<String, Refusal> {
        // spec: BKP#starting-a-run
        // An operator's run starts whatever back-off is in force.
        let respect_backoff = trigger != Trigger::Operator;
        let run_id = Uuid::new_v4();
        let started_at = self.now();
        let progress = Arc::new(Mutex::new(Progress::default()));
        {
            let mut live = self.live.lock();
            loop {
                if let Some(run) = live.runs.get(&ty) {
                    return Err(Refusal::InProgress {
                        run_id: run.run_id.clone(),
                    });
                }
                if !respect_backoff {
                    break;
                }
                // The back-off is read without the lock, so that the database
                // thread being busy holds up nothing else that needs it. A run
                // records its outcome before it gives its type back, so if no
                // run of the type ended while the read was under way, the read
                // saw the outcome of every run that had.
                let seen = live.ended.get(&ty).copied().unwrap_or_default();
                let record = MutexGuard::unlocked(&mut live, || {
                    self.db.call(move |db| store::load(db, ty.as_str()))
                })
                .map_err(|e| Refusal::Unavailable(format!("cannot read the back-off: {e}")))?;
                // A run started or ended while the lock was let go: look again.
                if live.runs.contains_key(&ty)
                    || live.ended.get(&ty).copied().unwrap_or_default() != seen
                {
                    continue;
                }
                if record.retry_after.is_some_and(|after| after > started_at) {
                    return Err(Refusal::BackingOff);
                }
                break;
            }
            live.runs.insert(
                ty,
                LiveRun {
                    run_id: run_id.to_string(),
                    started_at,
                    trigger,
                    progress: Arc::clone(&progress),
                },
            );
        }
        self.events
            .backup_started(ty.as_str(), &run_id.to_string(), trigger, actor);
        let this = Arc::clone(self);
        tokio::spawn(async move {
            this.execute(ty, session, run_id, started_at, trigger, progress)
                .await;
        });
        Ok(run_id.to_string())
    }

    async fn execute(
        self: Arc<Self>,
        ty: OwnType,
        session: Session,
        run_id: Uuid,
        started_at: Timestamp,
        trigger: Trigger,
        progress: Arc<Mutex<Progress>>,
    ) {
        let slot = Slot {
            backups: Arc::clone(&self),
            ty,
        };
        let token = session.active().token().clone();
        // spec: BKP#outcome
        // A run that panics has still been started, so it fails like any
        // other rather than vanishing with nothing recorded or held back.
        let performed = AssertUnwindSafe(self.perform(ty, &session, run_id, progress))
            .catch_unwind()
            .map(|performed| {
                performed.unwrap_or_else(|panic| {
                    let error = format!("the backup run panicked: {}", panic_message(&*panic));
                    let report = runner::failure_report(run_id, ty.as_str(), &error);
                    Finished::failed(error, report)
                })
            });
        let finished = tokio::select! {
            biased;
            () = token.cancelled() => None,
            finished = performed => Some(finished),
        };
        let run = run_id.to_string();

        // spec: BKP#outcome
        // A run under a registration that was discarded is not recorded, nor
        // reported, nor faulted: everything held for it went with it.
        let Some(finished) = finished else {
            tracing::info!(backup_type = ty.as_str(), run_id = %run, "the backup was cancelled as the Canopy registration was discarded");
            drop(slot);
            self.events
                .backup_ended(ty.as_str(), &run, Ending::Cancelled);
            return;
        };

        let ended = store::Ended {
            run_id: run.clone(),
            started_at,
            ended_at: self.now(),
            trigger,
            outcome: finished.outcome,
            snapshot_id: finished.snapshot_id,
            snapshot_taken_at: finished.snapshot_taken_at,
            error: finished.error,
        };
        match finished.outcome {
            Outcome::Success => {
                tracing::info!(backup_type = ty.as_str(), run_id = %run, "the backup succeeded")
            }
            // spec: BKP#failure-fault
            Outcome::Failure => {
                tracing::error!(backup_type = ty.as_str(), run_id = %run, "the backup failed: {}", ended.error.as_deref().unwrap_or("for no reason given"))
            }
            Outcome::Skipped => {
                tracing::warn!(backup_type = ty.as_str(), run_id = %run, "the backup was skipped: {}", ended.error.as_deref().unwrap_or("for no reason given"))
            }
        }
        // spec: BKP#outcome
        // The outcome is recorded, and its report kept, before the report is
        // sent, so that neither is lost to the daemon stopping while it is
        // sent. The report is forgotten once Canopy has taken or refused it.
        let keep = finished
            .report
            .as_ref()
            .map(|report| serde_json::to_string(report).expect("a backup report serialises"));
        let keeping = keep.is_some();
        let registration = session.active().registration_id().to_owned();
        let config_seq = finished.config_seq;
        let connections = finished.connections;
        let holds_connections = connections.is_some();
        let recorded = write_if_current(&self.db, token.clone(), {
            let ended = ended.clone();
            move |db| {
                db.atomically(|db| {
                    // spec: BKP#connection-log-files
                    if let Some(Holds { series, held }) = &connections {
                        mesh::store::keep_marks(db, *series, held)?;
                    }
                    store::record_outcome(db, ty.as_str(), &ended)?;
                    if let (Outcome::Success, Some(seq)) = (ended.outcome, config_seq) {
                        store::mark_config_synced(db, seq, &registration)?;
                    }
                    match &keep {
                        Some(report) => store::keep_unsent(db, &ended.run_id, report),
                        None => Ok(Vec::new()),
                    }
                })
            }
        });
        let kept = match recorded {
            Some(Ok(dropped)) => {
                // spec: BKP#outcome
                for dropped in dropped {
                    tracing::warn!(run_id = %dropped, "a backup report waiting to be sent was dropped to keep a newer one, so Canopy will not hear of that run");
                }
                if holds_connections {
                    self.mesh.marks_were_kept();
                }
                Some(keeping)
            }
            Some(Err(e)) => {
                tracing::error!(backup_type = ty.as_str(), run_id = %run, "cannot record the outcome of the backup: {e}");
                Some(false)
            }
            None => {
                tracing::info!(backup_type = ty.as_str(), run_id = %run, "the backup is not reported, as the Canopy registration was discarded");
                None
            }
        };
        // spec: MTR#seedling-metrics
        // A run that was cancelled ended with no outcome, so is not counted.
        if kept.is_some() {
            let mut live = self.live.lock();
            *live
                .outcomes
                .entry((ty, super::outcome_label(finished.outcome)))
                .or_default() += 1;
            if let (Outcome::Success, Some(bytes)) = (finished.outcome, finished.bytes_uploaded) {
                *live.uploaded.entry(ty).or_default() += u64::try_from(bytes).unwrap_or(0);
            }
        }
        match (kept, &finished.report) {
            (Some(true), Some(report)) => {
                self.send_kept(&session, &run, report).await;
            }
            (Some(false), Some(report)) => {
                if let Delivery::Keep = self.deliver(&session, report).await {
                    tracing::error!(backup_type = ty.as_str(), run_id = %run, "a backup report that could not be sent cannot be kept either, and is lost");
                }
            }
            _ => {}
        }

        drop(slot);
        // spec: BKPM#run-events
        // A deregistration that landed before the outcome was written left
        // nothing recorded, so the run is announced as the cancelled run it is.
        let ending = match kept {
            Some(_) => finished.outcome.into(),
            None => Ending::Cancelled,
        };
        self.events.backup_ended(ty.as_str(), &run, ending);
        self.wake.notify_one();
    }

    /// Carry out the run, from fetching its target to building its report.
    async fn perform(
        &self,
        ty: OwnType,
        session: &Session,
        run_id: Uuid,
        progress: Arc<Mutex<Progress>>,
    ) -> Finished {
        let registration = session.active().registration();
        let identity = Identity {
            backup_type: ty.as_str().to_owned(),
            server_id: registration.server_id.clone(),
            device_id: registration.device_id.clone(),
            run_id,
        };
        let mut run = match self.runner.start(session.clone(), identity).await {
            Ok(runner::Start::Started(run)) => run,
            // spec: BKP#skipped-runs
            Ok(runner::Start::Dormant(reason)) => return Finished::skipped(reason),
            Err(error) => {
                let report = runner::failure_report(run_id, ty.as_str(), &error);
                return Finished::failed(error, report);
            }
        };

        let mut taken_at = None;
        let mut config_seq = None;
        let mut seal = None;
        let mut connections = None;
        let outcome: Result<Snapshot, String> = match self.stage(ty).await {
            Ok(mut staged) => {
                run.set_taken_at(staged.taken_at);
                taken_at = Some(staged.taken_at);
                config_seq = staged.config_seq;
                seal = staged.seal;
                connections = staged.connections.take();
                let snapshot = run.snapshot(&staged.source, progress).await;
                // The staged copy goes as soon as it has been read.
                drop(staged);
                snapshot.and_then(|snapshot| match snapshot.id {
                    Some(_) => Ok(snapshot),
                    None => Err("kopia did not report the snapshot it made".to_owned()),
                })
            }
            Err(error) => Err(error),
        };
        // spec: BKP#staging-retention
        // The journal logs the snapshot holds are no longer kept on the host.
        if let (Ok(_), Some(seal)) = (&outcome, seal) {
            let journal = Arc::clone(&self.journal);
            if let Err(e) = tokio::task::spawn_blocking(move || journal.release(seal)).await {
                tracing::error!("releasing the backed-up journal logs stopped: {e}");
            }
        }
        let report = run.report(outcome.clone()).await;
        match outcome {
            Ok(snapshot) => Finished {
                outcome: Outcome::Success,
                error: None,
                snapshot_id: snapshot.id,
                snapshot_taken_at: taken_at,
                config_seq,
                connections,
                report: Some(report),
                bytes_uploaded: snapshot.bytes_uploaded,
            },
            Err(error) => Finished::failed(error, report),
        }
    }

    // spec: BKP#outcome
    /// Send a report, and say whether it has to be kept to be sent again.
    async fn deliver(&self, session: &Session, report: &ReportArgs) -> Delivery {
        let client = CanopyClient::new(session.clone());
        match client.backup_report(report).await {
            Ok(()) => Delivery::Sent,
            Err(e) if transient(&e) => {
                tracing::warn!("a backup report could not be sent, and is kept to send later: {e}");
                Delivery::Keep
            }
            Err(e) => {
                tracing::error!("Canopy refused a backup report, which is dropped: {e}");
                Delivery::Refused
            }
        }
    }

    // spec: BKP#outcome
    /// Send the kept report of `run_id`, unless another sender has already
    /// dealt with it, and forget it once Canopy has taken or refused it.
    /// Whether the report is no longer waiting to be sent.
    async fn send_kept(&self, session: &Session, run_id: &str, report: &ReportArgs) -> bool {
        // One report at a time, so a run and the resend never both send one.
        let _delivering = self.delivering.lock().await;
        let token = session.active().token().clone();
        match self.db.call({
            let run_id = run_id.to_owned();
            move |db| store::is_unsent(db, &run_id)
        }) {
            Ok(true) => {}
            Ok(false) => return true,
            Err(e) => {
                tracing::error!(
                    run_id,
                    "cannot tell whether a backup report is still waiting to be sent: {e}"
                );
                return false;
            }
        }
        match self.deliver(session, report).await {
            Delivery::Keep => false,
            Delivery::Sent | Delivery::Refused => {
                let forget = run_id.to_owned();
                match write_if_current(&self.db, token, move |db| store::drop_unsent(db, &forget)) {
                    Some(Err(e)) => {
                        tracing::error!(run_id, "cannot forget a backup report that was sent: {e}");
                        false
                    }
                    Some(Ok(())) | None => true,
                }
            }
        }
    }

    // spec: BKP#outcome
    /// Send the reports kept from runs whose outcome Canopy has not heard,
    /// oldest first, until one cannot be sent.
    pub(super) async fn resend_unsent(&self, session: &Session) {
        let Ok(_only_one) = self.resending.try_lock() else {
            return;
        };
        // A page at a time, so a backlog Canopy will not take yet is not
        // read in full to send none of it.
        const PAGE: i64 = 32;
        let token = session.active().token().clone();
        let mut after = 0;
        loop {
            let page = match self.db.call(move |db| store::unsent_after(db, after, PAGE)) {
                Ok(page) => page,
                Err(e) => {
                    tracing::error!("cannot read the backup reports waiting to be sent: {e}");
                    return;
                }
            };
            let Some(last) = page.last() else {
                return;
            };
            after = last.seq;
            for unsent in page {
                let report: ReportArgs = match serde_json::from_str(&unsent.report) {
                    Ok(report) => report,
                    Err(e) => {
                        tracing::error!(run_id = %unsent.run_id, "a kept backup report cannot be read, and is dropped: {e}");
                        let run_id = unsent.run_id.clone();
                        write_if_current(&self.db, token.clone(), move |db| {
                            store::drop_unsent(db, &run_id)
                        });
                        continue;
                    }
                };
                if !self.send_kept(session, &unsent.run_id, &report).await {
                    return;
                }
            }
        }
    }
}
