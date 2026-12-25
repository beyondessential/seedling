//! Whether the isolation rules are installed, and when to try installing them
//! again while they are not.
//!
//! Until they are installed, no workload container and no shell session may
//! start: a container on a pod network without them could reach every other
//! pod and the host. The first install of a run also removes the mount
//! translations held for shell sessions of an earlier run, which could
//! otherwise match a prefix given to a new pod and grant it that session's
//! mounts. The runtime's own endpoints, whose access the rules limit, do not
//! listen until then either.
//!
//! Once installed, the rules are applied again on each reconciliation pass,
//! so rules something else on the host removed (a hand flush of the ruleset,
//! a firewall manager reloading its own) are restored, and a failure to
//! restore them puts the rules back to missing.

use std::time::{Duration, Instant};

use crate::{
    runtime::retry::Backoff,
    system::{DataPlane, SessionTable},
};

/// The delay after the first failed install.
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(5);

/// The longest delay between installs. Installing goes on at this spacing for
/// as long as it keeps failing.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(300);

/// Why the isolation rules are not installed: an install failed, or none has
/// been tried yet.
#[derive(Debug, Clone)]
pub struct IsolationMissing(String);

impl std::fmt::Display for IsolationMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the isolation rules are not installed: {}", self.0)
    }
}

impl std::error::Error for IsolationMissing {}

enum Standing {
    Installed,
    Missing {
        reason: String,
        /// The earliest the next install may run.
        next_attempt: Instant,
    },
}

/// Whether the isolation rules are installed.
pub struct Isolation {
    // Held across an install, so concurrent callers wait for its outcome
    // rather than starting another.
    state: tokio::sync::Mutex<State>,
    /// Whether an install has succeeded in this run.
    installed: tokio::sync::watch::Sender<bool>,
}

struct State {
    standing: Standing,
    /// The spacing between failed installs.
    backoff: Backoff,
    /// Whether the mount translations of an earlier run's shell sessions have
    /// been removed. That happens once per run: after the first install, the
    /// translations held are those of live sessions.
    earlier_sessions_removed: bool,
}

impl Default for Isolation {
    fn default() -> Self {
        Self {
            state: tokio::sync::Mutex::new(State {
                standing: Standing::Missing {
                    reason: "no install has been tried yet".to_owned(),
                    next_attempt: Instant::now(),
                },
                backoff: Backoff::new(FIRST_RETRY_DELAY, MAX_RETRY_DELAY),
                earlier_sessions_removed: false,
            }),
            installed: tokio::sync::watch::Sender::new(false),
        }
    }
}

impl Isolation {
    /// Install the rules through `data_plane`, unless they are installed or
    /// the delay since the last failed install has yet to pass. The first
    /// install of a run also removes every shell session's mount
    /// translations. No session can register translations before it
    /// succeeds, so none of those removed is live.
    ///
    /// Each failed install doubles the delay up to a fixed maximum, at which
    /// it stays, so installing goes on for as long as it fails.
    pub(crate) async fn ensure(&self, data_plane: &dyn DataPlane) -> Result<(), IsolationMissing> {
        self.install(data_plane, false).await
    }

    /// As [`Self::ensure`], except that rules already installed are applied
    /// again, so rules something else on the host removed or altered are
    /// restored. A failed apply counts as a failed install: the rules are
    /// missing until an install succeeds.
    // spec: INFRA#pod-network-sources
    // spec: INFRA#forwarding-policy
    // spec: INFRA#pod-traffic-to-the-host
    // spec: INFRA#access-to-runtime-endpoints
    pub(crate) async fn reassert(
        &self,
        data_plane: &dyn DataPlane,
    ) -> Result<(), IsolationMissing> {
        self.install(data_plane, true).await
    }

    /// Wait until an install has succeeded in this run. What the rules guard
    /// starts listening only then.
    // spec: INFRA#access-to-runtime-endpoints
    pub async fn first_installed(&self) {
        // The sender is held here, so the wait ends only when the value is
        // true.
        let _ = self.installed.subscribe().wait_for(|done| *done).await;
    }

    async fn install(
        &self,
        data_plane: &dyn DataPlane,
        reapply: bool,
    ) -> Result<(), IsolationMissing> {
        let mut state = self.state.lock().await;
        match &state.standing {
            Standing::Installed if !reapply => return Ok(()),
            Standing::Installed => {}
            Standing::Missing {
                reason,
                next_attempt,
            } => {
                if Instant::now() < *next_attempt {
                    return Err(IsolationMissing(reason.clone()));
                }
            }
        }
        let was_installed = matches!(state.standing, Standing::Installed);
        let installed = match data_plane.ensure_isolation().await {
            Ok(()) if state.earlier_sessions_removed => Ok(()),
            Ok(()) => data_plane
                .write_sessions(&SessionTable::new())
                .await
                .map_err(|e| {
                    format!("removing the mount translations of earlier shell sessions failed: {e}")
                        .into()
                }),
            Err(e) => Err(e),
        };
        match installed {
            Ok(()) => {
                state.standing = Standing::Installed;
                state.backoff.reset();
                state.earlier_sessions_removed = true;
                self.installed.send_replace(true);
                if !was_installed {
                    tracing::info!("the isolation rules are installed");
                }
                Ok(())
            }
            Err(e) => {
                let reason = e.to_string();
                let delay = state.backoff.failed();
                tracing::error!(
                    error = %reason,
                    retry_in = ?delay,
                    "installing the isolation rules failed; no workload or shell session \
                     starts until they are installed"
                );
                state.standing = Standing::Missing {
                    reason: reason.clone(),
                    next_attempt: Instant::now() + delay,
                };
                Err(IsolationMissing(reason))
            }
        }
    }

    /// Let the next install run at once, whatever the delay.
    #[cfg(test)]
    pub(crate) async fn retry_now(&self) {
        if let Standing::Missing { next_attempt, .. } = &mut self.state.lock().await.standing {
            *next_attempt = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::stub::StubDataPlane;

    // spec: INFRA#access-to-runtime-endpoints
    #[tokio::test]
    async fn what_the_rules_guard_waits_for_the_first_install_and_no_later_one() {
        let plane = StubDataPlane::default();
        let isolation = Isolation::default();
        plane.refuse_isolation(true);
        assert!(isolation.ensure(&plane).await.is_err());
        let mut waiting = std::pin::pin!(isolation.first_installed());
        assert!(
            futures_util::poll!(&mut waiting).is_pending(),
            "a failed install lets nothing listen"
        );

        plane.refuse_isolation(false);
        isolation.retry_now().await;
        assert!(isolation.ensure(&plane).await.is_ok());
        waiting.await;

        plane.refuse_isolation(true);
        assert!(isolation.reassert(&plane).await.is_err());
        isolation.first_installed().await;
    }

    // spec: INFRA#pod-network-sources
    #[tokio::test]
    async fn a_failed_install_is_retried_after_a_growing_delay_and_stops_once_installed() {
        let plane = StubDataPlane::default();
        let isolation = Isolation::default();

        plane.refuse_isolation(true);
        assert!(isolation.ensure(&plane).await.is_err());
        assert!(
            isolation.ensure(&plane).await.is_err(),
            "still missing while the delay runs"
        );
        assert_eq!(plane.isolation_installs(), 1, "no install inside the delay");

        let delay = |isolation: &Isolation| isolation.state.try_lock().unwrap().backoff.delay();
        assert_eq!(delay(&isolation), FIRST_RETRY_DELAY * 2);
        for _ in 0..10 {
            isolation.retry_now().await;
            assert!(isolation.ensure(&plane).await.is_err());
        }
        assert_eq!(
            delay(&isolation),
            MAX_RETRY_DELAY,
            "the delay stays at the cap"
        );

        plane.refuse_isolation(false);
        isolation.retry_now().await;
        assert!(isolation.ensure(&plane).await.is_ok());
        let installs = plane.isolation_installs();
        assert!(isolation.ensure(&plane).await.is_ok());
        assert_eq!(plane.isolation_installs(), installs, "installed once");
    }

    // spec: INFRA#pod-network-sources
    #[tokio::test]
    async fn installed_rules_are_reapplied_and_missing_again_when_that_fails() {
        let plane = StubDataPlane::default();
        let isolation = Isolation::default();

        assert!(isolation.reassert(&plane).await.is_ok());
        assert!(isolation.reassert(&plane).await.is_ok());
        assert_eq!(plane.isolation_installs(), 2, "applied on every reassert");

        plane.refuse_isolation(true);
        assert!(isolation.reassert(&plane).await.is_err());
        assert!(
            isolation.ensure(&plane).await.is_err(),
            "missing until an install succeeds"
        );
        assert_eq!(plane.isolation_installs(), 3, "no install inside the delay");

        plane.refuse_isolation(false);
        isolation.retry_now().await;
        assert!(isolation.ensure(&plane).await.is_ok());
        assert_eq!(
            plane.session_writes(),
            [SessionTable::new()],
            "live sessions' translations are kept when the rules are restored"
        );
    }

    // spec: INFRA#mount-endpoint-addressing
    #[tokio::test]
    async fn the_rules_are_not_installed_until_earlier_session_translations_are_removed() {
        let plane = StubDataPlane::default();
        let isolation = Isolation::default();

        plane.refuse_sessions(true);
        let Err(missing) = isolation.ensure(&plane).await else {
            panic!("installed with earlier session translations left");
        };
        assert!(
            missing.to_string().contains("earlier shell sessions"),
            "{missing}"
        );

        plane.refuse_sessions(false);
        isolation.retry_now().await;
        assert!(isolation.ensure(&plane).await.is_ok());
    }
}
