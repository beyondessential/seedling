//! One run: starting it, carrying it out, telling Canopy and recording what
//! came of it.

use std::{future::ready, panic::AssertUnwindSafe, sync::Arc};

use bestool_canopy::{CanopyClient, schema::ReportArgs};
use futures_util::{FutureExt as _, future::BoxFuture};
use jiff::Timestamp;
use parking_lot::MutexGuard;
use seedling_protocol::{
    actor::Actor,
    backups::{Ending, Outcome, Trigger},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use super::{
    BackupSource, Backups, LiveRun, Refusal, Turn,
    runner::{self, Identity, Snapshot, Upload},
    staging::Stage,
    store::{self, Claim},
};
use crate::runtime::canopy::link::{Session, write_if_current};

/// How a run ended, with what has to be recorded and reported of it.
struct Finished {
    outcome: Outcome,
    error: Option<String>,
    snapshot_id: Option<String>,
    snapshot_taken_at: Option<Timestamp>,
    /// For a successful run of the configuration, the state of the
    /// configuration it backed up.
    config_seq: Option<i64>,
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

/// Holds the source's one run slot for as long as the run has it, and gives it
/// back however the run ends, an unwind included: a slot left behind would
/// refuse every later run of the source as one already in progress, until the
/// daemon restarted.
struct Slot {
    backups: Arc<Backups>,
    source: BackupSource,
}

impl Drop for Slot {
    // spec: BKP#starting-a-run
    fn drop(&mut self) {
        let mut live = self.backups.live.lock();
        live.runs.remove(&self.source);
        *live.ended.entry(self.source.clone()).or_default() += 1;
    }
}

/// The host's one turn at carrying out a run, which is given back when this is
/// dropped.
type Permit = OwnedSemaphorePermit;

/// The run of a source having the host's turn, for as long as it does.
struct TurnTaken<'a> {
    backups: &'a Backups,
    source: &'a BackupSource,
    _permit: Permit,
}

impl Drop for TurnTaken<'_> {
    /// Before the permit goes, so that no two runs are ever said to have the
    /// turn.
    fn drop(&mut self) {
        self.backups.turn_over(self.source);
    }
}

// spec: BKP#starting-a-run
/// Join the queue for the host's turn, and say whether there is a wait for it.
///
/// The place in the queue is taken here and not when the future is awaited, so
/// turns come in the order this is called in, whichever run's task gets going
/// first. Dropping the future gives the place up.
pub(super) fn queue_for(turn: &Arc<Semaphore>) -> (BoxFuture<'static, Permit>, bool) {
    // Unconstrained, as a task that has used up its share of the executor
    // would otherwise be told to wait without having joined the queue.
    let mut place = tokio::task::unconstrained(Arc::clone(turn).acquire_owned())
        .map(|permit| permit.expect("the host's turn is never closed"))
        .boxed();
    match (&mut place).now_or_never() {
        Some(permit) => (ready(permit).boxed(), false),
        None => (place, true),
    }
}

/// A run that has been started.
struct Run {
    source: BackupSource,
    claim: Claim,
    run_id: Uuid,
    trigger: Trigger,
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
    /// Start a run of `source`, unless one is in progress or a back-off is in
    /// force for it, which an operator's run is not held back by. Returns the
    /// run's identifier without waiting for it to end.
    pub(super) fn start(
        self: &Arc<Self>,
        source: BackupSource,
        trigger: Trigger,
        session: Session,
        actor: Option<Arc<Actor>>,
    ) -> Result<String, Refusal> {
        // spec: BKP#starting-a-run
        // An operator's run starts whatever back-off is in force.
        let respect_backoff = trigger != Trigger::Operator;
        let run_id = Uuid::new_v4();
        let started_at = self.now();
        let upload = Arc::new(Upload::default());
        let (claim, place) = {
            let mut live = self.live.lock();
            let claim = loop {
                if let Some(run) = live.runs.get(&source) {
                    return Err(Refusal::InProgress {
                        run_id: run.run_id.clone(),
                    });
                }
                // The source is claimed, and its back-off read, without the
                // lock, so that the database thread being busy holds up
                // nothing else that needs it. A run records its outcome before
                // it gives its source back, so if no run of the source ended
                // while the read was under way, the read saw the outcome of
                // every run that had.
                let seen = live.ended.get(&source).copied().unwrap_or_default();
                let claim = MutexGuard::unlocked(&mut live, || {
                    let source = source.clone();
                    self.db.call(move |db| store::claim(db, &source))
                })
                .map_err(|e| Refusal::Unavailable(format!("cannot read the back-off: {e}")))?
                .ok_or(Refusal::NotASource)?;
                // A run started or ended while the lock was let go: look again.
                if live.runs.contains_key(&source)
                    || live.ended.get(&source).copied().unwrap_or_default() != seen
                {
                    continue;
                }
                if respect_backoff
                    && claim
                        .record
                        .retry_after
                        .is_some_and(|after| after > started_at)
                {
                    return Err(Refusal::BackingOff);
                }
                break claim;
            };
            // spec: BKP#starting-a-run
            // With the source claimed and before the lock is let go, so that
            // runs take their turns in the order they were started.
            let (place, waiting) = queue_for(&self.turn);
            live.runs.insert(
                source.clone(),
                LiveRun {
                    run_id: run_id.to_string(),
                    started_at,
                    trigger,
                    turn: if waiting { Turn::Waiting } else { Turn::Taken },
                    upload: Arc::clone(&upload),
                },
            );
            (claim, place)
        };
        self.events.backup_started(
            source.backup_type(),
            source.instance(),
            &run_id.to_string(),
            trigger,
            actor,
        );
        let this = Arc::clone(self);
        let run = Run {
            source,
            claim,
            run_id,
            trigger,
        };
        tokio::spawn(async move { this.execute(run, place, session, upload).await });
        Ok(run_id.to_string())
    }

    async fn execute(
        self: Arc<Self>,
        run: Run,
        mut place: BoxFuture<'static, Permit>,
        session: Session,
        upload: Arc<Upload>,
    ) {
        let Run {
            source,
            claim,
            run_id,
            trigger,
        } = run;
        let slot = Slot {
            backups: Arc::clone(&self),
            source: source.clone(),
        };
        let token = session.active().token().clone();
        // spec: BKP#starting-a-run
        // A run cancelled while it waits gives its place up, having fetched
        // and frozen nothing.
        let permit = tokio::select! {
            biased;
            () = token.cancelled() => None,
            permit = &mut place => Some(permit),
        };
        let finished = match permit {
            Some(permit) => {
                let (turn, started_at) = self.take_turn(&source, permit);
                self.carry_out(turn, &source, &claim, &session, run_id, upload)
                    .await
                    .map(|finished| (started_at, finished))
            }
            None => {
                // The place can already hold the turn, so as in `TurnTaken`.
                self.turn_over(&source);
                None
            }
        };
        drop(place);
        let run = run_id.to_string();

        // spec: BKP#outcome
        // A run under a registration that was discarded is not recorded, nor
        // reported, nor faulted: everything held for it went with it.
        let Some((started_at, finished)) = finished else {
            tracing::info!(backup_type = source.backup_type(), instance = source.instance(), run_id = %run, "the backup was cancelled as the Canopy registration was discarded");
            drop(slot);
            self.events.backup_ended(
                source.backup_type(),
                source.instance(),
                &run,
                Ending::Cancelled,
            );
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
                tracing::info!(backup_type = source.backup_type(), instance = source.instance(), run_id = %run, "the backup succeeded")
            }
            // spec: BKP#failure-fault
            Outcome::Failure => {
                tracing::error!(backup_type = source.backup_type(), instance = source.instance(), run_id = %run, "the backup failed: {}", ended.error.as_deref().unwrap_or("for no reason given"))
            }
            Outcome::Skipped => {
                tracing::warn!(backup_type = source.backup_type(), instance = source.instance(), run_id = %run, "the backup was skipped: {}", ended.error.as_deref().unwrap_or("for no reason given"))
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
        let recorded = write_if_current(&self.db, token.clone(), {
            let ended = ended.clone();
            let source = source.clone();
            move |db| {
                db.atomically(|db| {
                    let recorded = store::record_outcome(db, claim.row, &source, &ended)?;
                    if let (Outcome::Success, Some(seq)) = (ended.outcome, config_seq) {
                        store::mark_config_synced(db, seq, &registration)?;
                    }
                    let dropped = match &keep {
                        Some(report) => store::keep_unsent(db, &ended.run_id, report)?,
                        None => Vec::new(),
                    };
                    Ok((recorded.is_some(), dropped))
                })
            }
        });
        // Whether the run counts towards its source's figures, which it does
        // unless the source it was a run of has been forgotten.
        let mut counts = true;
        let kept = match recorded {
            Some(Ok((held, dropped))) => {
                counts = held;
                // spec: BKP#outcome
                for dropped in dropped {
                    tracing::warn!(run_id = %dropped, "a backup report waiting to be sent was dropped to keep a newer one, so Canopy will not hear of that run");
                }
                Some(keeping)
            }
            Some(Err(e)) => {
                tracing::error!(backup_type = source.backup_type(), instance = source.instance(), run_id = %run, "cannot record the outcome of the backup: {e}");
                Some(false)
            }
            None => {
                counts = false;
                tracing::info!(backup_type = source.backup_type(), instance = source.instance(), run_id = %run, "the backup is not reported, as the Canopy registration was discarded");
                None
            }
        };
        // spec: MTR#seedling-metrics
        // A run that was cancelled ended with no outcome, so is not counted.
        if counts {
            let mut live = self.live.lock();
            *live
                .outcomes
                .entry(source.clone())
                .or_default()
                .entry(super::outcome_label(finished.outcome))
                .or_default() += 1;
            if let (Outcome::Success, Some(bytes)) = (finished.outcome, finished.bytes_uploaded) {
                *live.uploaded.entry(source.clone()).or_default() +=
                    u64::try_from(bytes).unwrap_or(0);
            }
        }
        match (kept, &finished.report) {
            (Some(true), Some(report)) => {
                self.send_kept(&session, &run, report).await;
            }
            (Some(false), Some(report)) => {
                if let Delivery::Keep = self.deliver(&session, report).await {
                    tracing::error!(backup_type = source.backup_type(), instance = source.instance(), run_id = %run, "a backup report that could not be sent cannot be kept either, and is lost");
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
        self.events
            .backup_ended(source.backup_type(), source.instance(), &run, ending);
        self.wake.notify_one();
    }

    /// Have the run in progress of `source` take the host's turn, which has
    /// come at the moment returned.
    fn take_turn<'a>(
        &'a self,
        source: &'a BackupSource,
        permit: Permit,
    ) -> (TurnTaken<'a>, Timestamp) {
        // spec: BKPM#status
        // The wait is no part of how long the run took.
        let started_at = self.now();
        if let Some(run) = self.live.lock().runs.get_mut(source) {
            run.turn = Turn::Taken;
            run.started_at = started_at;
        }
        let turn = TurnTaken {
            backups: self,
            source,
            _permit: permit,
        };
        (turn, started_at)
    }

    /// Note that the run in progress of `source` has given the turn back, or
    /// its place in the queue for it up.
    fn turn_over(&self, source: &BackupSource) {
        if let Some(run) = self.live.lock().runs.get_mut(source) {
            run.turn = Turn::Over;
        }
    }

    // spec: BKP#starting-a-run
    /// Have the run whose turn it is, and give the turn back once nothing of
    /// the run's is left staged: before its report is sent, so that a send that
    /// is slow holds up no other run. `None` for a run that was cancelled.
    async fn carry_out(
        &self,
        _turn: TurnTaken<'_>,
        source: &BackupSource,
        claim: &Claim,
        session: &Session,
        run_id: Uuid,
        upload: Arc<Upload>,
    ) -> Option<Finished> {
        self.views_settled(source).await;
        let stage = Stage::new(&self.paths.staging, source);
        let token = session.active().token().clone();
        // spec: BKP#outcome
        // A run that panics has still been started, so it fails like any
        // other rather than vanishing with nothing recorded or held back.
        let performed =
            AssertUnwindSafe(self.perform(source, claim, &stage, session, run_id, upload))
                .catch_unwind()
                .map(|performed| {
                    performed.unwrap_or_else(|panic| {
                        let error = format!("the backup run panicked: {}", panic_message(&*panic));
                        let report = runner::failure_report(run_id, source, &error);
                        Finished::failed(error, report)
                    })
                });
        let finished = tokio::select! {
            biased;
            () = token.cancelled() => None,
            finished = performed => Some(finished),
        };
        // spec: BKP#freezing-app-volumes
        // However the run ended, and before its source is given back, so the
        // next run finds nothing of this one's. A run cut short leaves kopia
        // going, since the driver does not stop it, so its view can be one
        // that is still in use and has to be tried again later.
        self.clear_stage(&stage).await;
        finished
    }

    // spec: BKP#starting-a-run
    /// Fail where `source` is a backup of an app that has been deregistered
    /// since the run claimed it, or where that cannot be told.
    fn still_registered(&self, source: &BackupSource, claim: &Claim) -> Result<(), String> {
        let BackupSource::App { app, .. } = source else {
            return Ok(());
        };
        let claim = claim.clone();
        match self.db.call(move |db| store::is_held(db, &claim)) {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!(
                "the app {app} was deregistered while the backup waited its turn"
            )),
            Err(e) => Err(format!(
                "cannot tell whether the app {app} was deregistered while the backup waited its turn: {e}"
            )),
        }
    }

    /// Carry out the run, from fetching its target to building its report.
    async fn perform(
        &self,
        source: &BackupSource,
        claim: &Claim,
        stage: &Stage,
        session: &Session,
        run_id: Uuid,
        upload: Arc<Upload>,
    ) -> Finished {
        // spec: BKP#starting-a-run
        if let Err(error) = self.still_registered(source, claim) {
            let report = runner::failure_report(run_id, source, &error);
            return Finished::failed(error, report);
        }
        let registration = session.active().registration();
        let identity = Identity {
            source: source.clone(),
            server_id: registration.server_id.clone(),
            device_id: registration.device_id.clone(),
            run_id,
        };
        let mut run = match self.runner.start(session.clone(), identity).await {
            Ok(runner::Start::Started(run)) => run,
            // spec: BKP#skipped-runs
            Ok(runner::Start::Dormant(reason)) => return Finished::skipped(reason),
            Err(error) => {
                let report = runner::failure_report(run_id, source, &error);
                return Finished::failed(error, report);
            }
        };

        let mut taken_at = None;
        let mut config_seq = None;
        let mut seal = None;
        let outcome: Result<Snapshot, String> = match self
            .stage(source, claim.covers.as_ref(), stage)
            .await
        {
            Ok(staged) => {
                // spec: BKP#freezing-app-volumes
                // Volumes read live have no moment to give.
                if let Some(at) = staged.taken_at {
                    run.set_taken_at(at);
                }
                taken_at = staged.taken_at;
                config_seq = staged.config_seq;
                seal = staged.seal;
                // spec: BKP#stalled-runs
                let snapshot = tokio::select! {
                    biased;
                    snapshot = run.snapshot(&staged.source, Arc::clone(&upload)) => snapshot,
                    () = upload.stalled() => Err(
                        "the backup stopped making progress: nothing more was read, hashed or uploaded for an hour".to_owned(),
                    ),
                };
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
