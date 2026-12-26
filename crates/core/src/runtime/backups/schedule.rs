//! The task that registers the backup sources with Canopy, settles what is held
//! of app backups that have gone, starts a run of the configuration once a
//! change to it has settled, and tries again to take away the [views](super::views)
//! runs left.
//!
//! Runs that Canopy or an operator asks for do not wait on it: they are
//! started where the request is made.
//!
//! - **Back-off sources.** Registering waits between failed attempts with the
//!   crate's own pacing, from 5 seconds to 5 minutes, and never stops trying.
//!   A run's back-off is its source's stored one.
//! - **Transient or fatal.** Every failure of a registration is transient,
//!   including Canopy refusing it, since an operator may fix what it refused
//!   it for; each is logged.
//! - **Exit reporting.** The loop has no exit; a failure of the store is
//!   logged and the next pass tries again.

use std::{collections::BTreeSet, sync::Arc};

use bestool_canopy::{CanopyClient, schema::BackupCapabilitiesArgs};
use tokio::time::Instant;

use super::{
    BackupSource, Backups, OwnType, POLL, REACHABLE_WITHIN, Refusal, SETTLE, Settle, store,
};
use crate::runtime::canopy::{
    link::{Active, Session, Standing},
    unreachable::Quiet,
};
use seedling_protocol::backups::Trigger;

/// Whether Canopy has been in contact recently enough for a run to be worth
/// starting, rather than one that would fail for want of it.
pub(super) fn reachable(quiet: &Quiet, now: jiff::Timestamp) -> bool {
    quiet.quiet_for(now) < REACHABLE_WITHIN
}

impl Backups {
    /// Run the task until the process ends. What an earlier process left staged
    /// has to be [swept](Self::sweep_staging) before any run starts.
    pub fn spawn(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                this.tick().await;
                tokio::select! {
                    () = tokio::time::sleep(POLL) => {}
                    () = this.wake.notified() => {}
                }
            }
        })
    }

    /// One pass: try again to take away the views runs left, let go of what is
    /// held of app backups that have gone, register the sources if they are
    /// not, and start a run of the configuration if a change has settled.
    pub(super) async fn tick(self: &Arc<Self>) {
        // Whether or not the host is still enrolled.
        self.retry_views_left().await;
        let sources = self.current_sources();
        let active = match self.link.standing() {
            Standing::Enrolled(active) => active,
            standing => {
                let mut live = self.live.lock();
                live.registered = None;
                live.settle = None;
                // The failures were of a registration that is gone, and say
                // nothing of the next. One that cannot be read may be the same.
                if matches!(standing, Standing::NotEnrolled) {
                    live.registration_gate.record_success();
                }
                return;
            }
        };
        let Ok(session) = self.link.session() else {
            return;
        };
        // spec: BKP#registration
        // Registering without the sources that cannot be read would have
        // Canopy take them as gone.
        if let Some(sources) = sources {
            self.register(&session, sources).await;
        }
        self.settle(&session, &active);
    }

    // spec: BKP#failure-fault
    /// The host's sources, with the faults and figures of those no longer
    /// among them let go, or `None`, with nothing let go, where they cannot be
    /// read.
    fn current_sources(&self) -> Option<BTreeSet<BackupSource>> {
        let read = self.db.call(|db| {
            db.atomically(|db| {
                let sources = super::sources(db)?;
                store::clear_faults_of_gone(db, &sources)?;
                Ok(sources)
            })
        });
        match read {
            Ok(sources) => {
                // spec: MTR#seedling-metrics
                let mut live = self.live.lock();
                live.outcomes.retain(|source, _| sources.contains(source));
                live.uploaded.retain(|source, _| sources.contains(source));
                Some(sources)
            }
            Err(e) => {
                tracing::error!("cannot read what the host backs up: {e}");
                None
            }
        }
    }

    // spec: BKP#registration
    /// Register `sources` with Canopy, unless they are the ones registered
    /// under this registration already.
    async fn register(&self, session: &Session, sources: BTreeSet<BackupSource>) {
        let registration = session.active().registration_id().to_owned();
        {
            let mut live = self.live.lock();
            if live
                .registered
                .as_ref()
                .is_some_and(|(under, held)| *under == registration && *held == sources)
            {
                return;
            }
            if !live
                .registration_gate
                .should_attempt(Instant::now().into_std())
            {
                return;
            }
            // A request whose answer is lost may still have been applied, so
            // while one is out nothing is believed registered: what the next
            // pass finds is sent, however it compares to what was sent here.
            live.registered = None;
        }
        // Named as sources alone: `types` would add nothing to them.
        let args = BackupCapabilitiesArgs::builder()
            .types(Vec::new())
            .sources(sources.iter().map(BackupSource::to_ref).collect())
            .build();
        let client = CanopyClient::new(session.clone());
        let result = client.backup_capabilities(&args).await;
        let mut live = self.live.lock();
        match result {
            Ok(()) => {
                live.registration_gate.record_success();
                live.registered = Some((registration, sources));
                tracing::info!("registered the backup sources with Canopy");
            }
            Err(e) => {
                live.registration_gate
                    .record_failure(Instant::now().into_std());
                tracing::warn!(
                    "cannot register the backup sources with Canopy, and will try again in {:?}: {e}",
                    live.registration_gate.delay()
                );
            }
        }
    }

    // spec: BKP#configuration-changes
    fn settle(self: &Arc<Self>, session: &Session, active: &Arc<Active>) {
        let id = active.registration_id().to_owned();
        let state = match self.db.call(store::config_state) {
            Ok(state) => state,
            Err(e) => {
                tracing::error!("cannot read whether the configuration has changed: {e}");
                return;
            }
        };
        let since = {
            let mut live = self.live.lock();
            if !state.pending(&id) {
                live.settle = None;
                return;
            }
            match &live.settle {
                Some(s) if s.seq == state.change_seq && s.registration == id => s.since,
                _ => {
                    let since = Instant::now();
                    live.settle = Some(Settle {
                        seq: state.change_seq,
                        registration: id,
                        since,
                    });
                    since
                }
            }
        };
        if since.elapsed() < SETTLE {
            return;
        }
        // A change waits for Canopy, rather than starting a run that fails.
        if !reachable(&self.link.quiet_of(active), self.now()) {
            return;
        }
        match self.start(
            OwnType::Config.into(),
            Trigger::Change,
            session.clone(),
            None,
        ) {
            Ok(run_id) => {
                tracing::info!(%run_id, "the configuration changed, and a backup of it has started")
            }
            Err(Refusal::InProgress { .. } | Refusal::BackingOff) => {}
            Err(refusal) => {
                tracing::warn!(
                    ?refusal,
                    "a backup of the changed configuration was not started"
                )
            }
        }
    }
}
