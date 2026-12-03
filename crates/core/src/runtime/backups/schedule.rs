//! The task that registers the own types with Canopy and starts a run of the
//! configuration once a change to it has settled.
//!
//! Runs that Canopy or an operator asks for do not wait on it: they are
//! started where the request is made.
//!
//! - **Back-off sources.** Registering waits between failed attempts with the
//!   crate's own pacing, from 5 seconds to 5 minutes, and never stops trying.
//!   A run's back-off is its type's stored one.
//! - **Transient or fatal.** Every failure of a registration is transient,
//!   including Canopy refusing it, since an operator may fix what it refused
//!   it for; each is logged.
//! - **Exit reporting.** The loop has no exit; a failure of the store is
//!   logged and the next pass tries again.

use std::sync::Arc;

use bestool_canopy::{CanopyClient, schema::BackupCapabilitiesArgs};
use tokio::time::Instant;

use super::{Backups, OwnType, POLL, REACHABLE_WITHIN, Refusal, SETTLE, Settle, store};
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
    /// Run the task until the process ends, after removing whatever a run
    /// that did not get to end left behind.
    pub fn spawn(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        self.sweep_staging();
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

    /// One pass: register the types if they are not, and start a run of the
    /// configuration if a change has settled.
    pub(super) async fn tick(self: &Arc<Self>) {
        let Standing::Enrolled(active) = self.link.standing() else {
            let mut live = self.live.lock();
            live.registered = None;
            live.settle = None;
            return;
        };
        let Ok(session) = self.link.session() else {
            return;
        };
        self.register(&session).await;
        self.settle(&session, &active);
    }

    // spec: BKP#registration
    async fn register(&self, session: &Session) {
        let registration = session.active().registration_id().to_owned();
        {
            let live = self.live.lock();
            if live.registered.as_deref() == Some(registration.as_str()) {
                return;
            }
            if !live
                .registration_gate
                .should_attempt(Instant::now().into_std())
            {
                return;
            }
        }
        let types = OwnType::ALL.map(|t| t.as_str().to_owned()).to_vec();
        let client = CanopyClient::new(session.clone());
        let result = client
            .backup_capabilities(&BackupCapabilitiesArgs::builder().types(types).build())
            .await;
        let mut live = self.live.lock();
        match result {
            Ok(()) => {
                live.registration_gate.record_success();
                live.registered = Some(registration);
                tracing::info!("registered the backup types with Canopy");
            }
            Err(e) => {
                live.registration_gate
                    .record_failure(Instant::now().into_std());
                tracing::warn!(
                    "cannot register the backup types with Canopy, and will try again in {:?}: {e}",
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
            OwnType::Config,
            Trigger::Change,
            session.clone(),
            None,
            true,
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
