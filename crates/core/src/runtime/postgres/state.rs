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

/// What the runtime observed of a cluster, each part either read or failed.
pub struct Observation {
    /// The phase of the cluster's app, `None` where it has no registry entry.
    pub phase: Option<AppPhase>,
    /// Whether the cluster's app holds a `crash_loop` fault, or why that could
    /// not be read.
    pub crash_looping: Result<bool, String>,
    /// What connecting to the cluster found; `None` where it was not tried.
    pub reach: Option<Reach>,
}

/// The state `observation` puts the cluster in.
///
/// Any part of the observation that failed makes the state `unknown`: no
/// earlier observation, and no default, stands in for it.
// spec: PGCL#cluster-states
pub fn state_of(observation: &Observation) -> ClusterState {
    let Some(phase) = &observation.phase else {
        return ClusterState::Unknown;
    };
    match phase {
        AppPhase::Uninstalling | AppPhase::NotInstalled => return ClusterState::Stopped,
        AppPhase::Installed => {}
    }
    match &observation.crash_looping {
        Err(_) => return ClusterState::Unknown,
        Ok(true) => return ClusterState::Failed,
        Ok(false) => {}
    }
    match &observation.reach {
        Some(Reach::Accepting { .. }) => ClusterState::Running,
        Some(Reach::NotAccepting) => ClusterState::Starting,
        Some(Reach::Failed(_)) | None => ClusterState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(crash_looping: Result<bool, String>, reach: Option<Reach>) -> Observation {
        Observation {
            phase: Some(AppPhase::Installed),
            crash_looping,
            reach,
        }
    }

    fn accepting() -> Option<Reach> {
        Some(Reach::Accepting {
            version: "18.1".to_owned(),
            started_at: "2026-12-12 00:00:00+00".to_owned(),
        })
    }

    // spec: PGCL#cluster-states
    #[test]
    fn a_cluster_accepting_connections_is_running() {
        assert_eq!(
            state_of(&installed(Ok(false), accepting())),
            ClusterState::Running
        );
    }

    // spec: PGCL#cluster-states
    #[test]
    fn a_cluster_not_yet_accepting_is_starting() {
        assert_eq!(
            state_of(&installed(Ok(false), Some(Reach::NotAccepting))),
            ClusterState::Starting
        );
    }

    // spec: PGCL#cluster-states
    #[test]
    fn a_crash_looping_cluster_is_failed_even_while_it_answers() {
        assert_eq!(
            state_of(&installed(Ok(true), accepting())),
            ClusterState::Failed
        );
    }

    // spec: PGCL#cluster-states
    #[test]
    fn a_cluster_being_deleted_is_stopped() {
        let observation = Observation {
            phase: Some(AppPhase::Uninstalling),
            crash_looping: Ok(false),
            reach: None,
        };
        assert_eq!(state_of(&observation), ClusterState::Stopped);
    }

    // spec: PGCL#cluster-states
    #[test]
    fn a_failed_observation_is_unknown() {
        for observation in [
            Observation {
                phase: None,
                crash_looping: Ok(false),
                reach: accepting(),
            },
            installed(Err("unreadable".to_owned()), accepting()),
            installed(Ok(false), Some(Reach::Failed("timed out".to_owned()))),
            installed(Ok(false), None),
        ] {
            assert_eq!(state_of(&observation), ClusterState::Unknown);
        }
    }
}
