//! Whether the isolation rules are installed, and when to try installing them
//! again while they are not.
//!
//! Until they are installed, no workload container and no shell session may
//! start: a container on a pod network without them could reach every other
//! pod and the host. The first install of a run also removes the mount
//! translations held for shell sessions of an earlier run, which could
//! otherwise match a prefix given to a new pod and grant it that session's
//! mounts.
//!
//! Once installed, the rules are applied again on each reconciliation pass,
//! so rules something else on the host removed (a hand flush of the ruleset,
//! a firewall manager reloading its own) are restored, and a failure to
//! restore them puts the rules back to missing.

use std::time::{Duration, Instant};

use crate::system::{DataPlane, SessionTable};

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
        /// The delay after the next failed install.
        delay: Duration,
        /// The earliest the next install may run.
        next_attempt: Instant,
    },
}

/// Whether the isolation rules are installed.
pub struct Isolation {
    // Held across an install, so concurrent callers wait for its outcome
    // rather than starting another.
    state: tokio::sync::Mutex<State>,
}

struct State {
    standing: Standing,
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
                    delay: FIRST_RETRY_DELAY,
                    next_attempt: Instant::now(),
                },
                earlier_sessions_removed: false,
            }),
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
    pub(crate) async fn reassert(
        &self,
        data_plane: &dyn DataPlane,
    ) -> Result<(), IsolationMissing> {
        self.install(data_plane, true).await
    }

    async fn install(
        &self,
        data_plane: &dyn DataPlane,
        reapply: bool,
    ) -> Result<(), IsolationMissing> {
        let mut state = self.state.lock().await;
        let delay = match &state.standing {
            Standing::Installed if !reapply => return Ok(()),
            Standing::Installed => FIRST_RETRY_DELAY,
            Standing::Missing {
                reason,
                delay,
                next_attempt,
            } => {
                if Instant::now() < *next_attempt {
                    return Err(IsolationMissing(reason.clone()));
                }
                *delay
            }
        };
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
                state.earlier_sessions_removed = true;
                if !was_installed {
                    tracing::info!("the isolation rules are installed");
                }
                Ok(())
            }
            Err(e) => {
                let reason = e.to_string();
                tracing::error!(
                    error = %reason,
                    retry_in = ?delay,
                    "installing the isolation rules failed; no workload or shell session \
                     starts until they are installed"
                );
                state.standing = Standing::Missing {
                    reason: reason.clone(),
                    delay: (delay * 2).min(MAX_RETRY_DELAY),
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

        let delay = |isolation: &Isolation| match &isolation.state.try_lock().unwrap().standing {
            Standing::Missing { delay, .. } => *delay,
            Standing::Installed => panic!("not installed"),
        };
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
