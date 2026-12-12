//! The state a cluster is reported in.

use super::probe::Reach;
use crate::runtime::apps::AppPhase;

/// A cluster's state, as the Postgres methods report it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterState {
    Starting,
    Running,
    Stopped,
    Failed,
    Unknown,
}

impl ClusterState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }
}

/// A cluster's state, and its server's version where it answered.
pub struct Observed {
    pub state: ClusterState,
    pub version: Option<String>,
}

/// The state a cluster with app `phase` (`None` where it has no registry
/// entry) and `crash_looping` is in, calling `reach` to connect where neither
/// decides it.
///
/// Any part of the observation that failed makes the state `unknown`: no
/// earlier observation, and no default, stands in for it.
// spec: PGCL#cluster-states
pub fn observe(
    phase: Option<AppPhase>,
    crash_looping: Result<bool, String>,
    reach: impl FnOnce() -> Reach,
) -> Observed {
    let (state, version) = match (phase, crash_looping) {
        (None, _) | (Some(AppPhase::Installed), Err(_)) => (ClusterState::Unknown, None),
        (Some(AppPhase::Uninstalling | AppPhase::NotInstalled), _) => (ClusterState::Stopped, None),
        (Some(AppPhase::Installed), Ok(true)) => (ClusterState::Failed, None),
        (Some(AppPhase::Installed), Ok(false)) => match reach() {
            Reach::Accepting { version, .. } => (ClusterState::Running, Some(version)),
            Reach::NotAccepting => (ClusterState::Starting, None),
            Reach::Failed(reason) => {
                tracing::debug!(%reason, "could not tell whether a cluster accepts connections");
                (ClusterState::Unknown, None)
            }
        },
    };
    Observed { state, version }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepting() -> Reach {
        Reach::Accepting {
            version: "18.1".to_owned(),
            started_at: "2026-12-12 00:00:00+00".to_owned(),
        }
    }

    fn unreachable() -> Reach {
        panic!("no connection is tried once the phase or faults decide the state")
    }

    // spec: PGCL#cluster-states
    #[test]
    fn a_cluster_accepting_connections_is_running() {
        let observed = observe(Some(AppPhase::Installed), Ok(false), accepting);
        assert_eq!(observed.state, ClusterState::Running);
        assert_eq!(observed.version.as_deref(), Some("18.1"));
    }

    // spec: PGCL#cluster-states
    #[test]
    fn a_cluster_not_yet_accepting_is_starting() {
        let observed = observe(Some(AppPhase::Installed), Ok(false), || Reach::NotAccepting);
        assert_eq!(observed.state, ClusterState::Starting);
    }

    // spec: PGCL#cluster-states
    #[test]
    fn a_crash_looping_cluster_is_failed_without_a_connection() {
        assert_eq!(
            observe(Some(AppPhase::Installed), Ok(true), unreachable).state,
            ClusterState::Failed
        );
    }

    // spec: PGCL#cluster-states
    #[test]
    fn a_cluster_being_deleted_is_stopped() {
        assert_eq!(
            observe(Some(AppPhase::Uninstalling), Ok(false), unreachable).state,
            ClusterState::Stopped
        );
    }

    // spec: PGCL#cluster-states
    #[test]
    fn a_failed_observation_is_unknown() {
        for observed in [
            observe(None, Ok(false), unreachable),
            observe(
                Some(AppPhase::Installed),
                Err("unreadable".to_owned()),
                unreachable,
            ),
            observe(Some(AppPhase::Installed), Ok(false), || {
                Reach::Failed("timed out".to_owned())
            }),
        ] {
            assert_eq!(observed.state, ClusterState::Unknown);
            assert_eq!(observed.version, None);
        }
    }
}
