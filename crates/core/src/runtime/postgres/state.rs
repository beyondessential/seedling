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

/// What a cluster's app phase and crash-loop answer settle on their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The state stands without connecting to the cluster.
    Settled(ClusterState),
    /// Only connecting to the cluster can tell its state.
    Connect,
}

/// What a cluster with app `phase` (`None` where it has no registry entry)
/// and `crash_looping` is in before any connection is tried.
///
/// This is the one decision of which clusters are connected to: [`observe`]
/// is defined in terms of it, and a caller gathering connections ahead of
/// time asks it through [`warrants_connection`], so the two cannot disagree.
// spec: PGCL#cluster-states
pub fn decide(phase: Option<AppPhase>, crash_looping: &Result<bool, String>) -> Decision {
    match (phase, crash_looping) {
        (None, _) | (Some(AppPhase::Installed), Err(_)) => Decision::Settled(ClusterState::Unknown),
        (Some(AppPhase::Uninstalling | AppPhase::NotInstalled), _) => {
            Decision::Settled(ClusterState::Stopped)
        }
        (Some(AppPhase::Installed), Ok(true)) => Decision::Settled(ClusterState::Failed),
        (Some(AppPhase::Installed), Ok(false)) => Decision::Connect,
    }
}

/// Whether a cluster in this phase, with this crash-loop answer, is one
/// [`observe`] would connect to.
// spec: PGCL#cluster-states
pub fn warrants_connection(phase: Option<AppPhase>, crash_looping: &Result<bool, String>) -> bool {
    decide(phase, crash_looping) == Decision::Connect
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
    let (state, version) = match decide(phase, &crash_looping) {
        Decision::Settled(state) => (state, None),
        Decision::Connect => match reach() {
            Reach::Accepting { version, .. } => (ClusterState::Running, Some(version)),
            Reach::NotAccepting => (ClusterState::Starting, None),
            Reach::Failed(_) => (ClusterState::Unknown, None),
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

    /// Every phase and crash-loop answer a cluster can be observed under.
    fn every_input() -> Vec<(Option<AppPhase>, Result<bool, String>)> {
        let mut inputs = vec![(None, Ok(false)), (None, Err("unreadable".to_owned()))];
        for phase in [
            AppPhase::Installed,
            AppPhase::Uninstalling,
            AppPhase::NotInstalled,
        ] {
            for crash_looping in [Ok(false), Ok(true), Err("unreadable".to_owned())] {
                inputs.push((Some(phase.clone()), crash_looping));
            }
        }
        inputs
    }

    // spec: PGCL#cluster-states
    #[test]
    fn only_an_installed_cluster_with_no_crash_loop_is_connected_to() {
        for (phase, crash_looping) in every_input() {
            let expected = matches!(
                (&phase, &crash_looping),
                (Some(AppPhase::Installed), Ok(false))
            );
            assert_eq!(
                warrants_connection(phase.clone(), &crash_looping),
                expected,
                "{phase:?} {crash_looping:?}"
            );
        }
    }

    /// The predicate the caller asks and the decision `observe` makes are the
    /// one decision: nothing `warrants_connection` refuses is connected to,
    /// and nothing it admits is settled without a connection.
    // spec: PGCL#cluster-states
    #[test]
    fn the_connection_predicate_and_observe_agree() {
        for (phase, crash_looping) in every_input() {
            let mut connected = false;
            let observed = observe(phase.clone(), crash_looping.clone(), || {
                connected = true;
                Reach::NotAccepting
            });
            assert_eq!(
                connected,
                warrants_connection(phase.clone(), &crash_looping),
                "{phase:?} {crash_looping:?}"
            );
            if !connected {
                assert_eq!(
                    Decision::Settled(observed.state),
                    decide(phase, &crash_looping)
                );
            }
        }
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
