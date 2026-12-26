//! Params and results of the backup methods, and the vocabulary the backup
//! events share with them.
//!
//! The runtime backs up its own state and apps' volumes through Canopy and
//! makes every request that involves Canopy itself; these are the shapes an operator's client
//! exchanges with it to observe the backups and start one.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::names::AppName;

// spec: BKPM#status
/// What started a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    /// Canopy listed the backup source to back up now.
    Canopy,
    /// The configuration changed and then settled.
    Change,
    /// An operator asked for it.
    Operator,
}

impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Canopy => "canopy",
            Self::Change => "change",
            Self::Operator => "operator",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "canopy" => Some(Self::Canopy),
            "change" => Some(Self::Change),
            "operator" => Some(Self::Operator),
            _ => None,
        }
    }
}

// spec: BKPM#status
/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Failure,
    /// Canopy had nowhere to put the backup yet.
    Skipped,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Skipped => "skipped",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "success" => Some(Self::Success),
            "failure" => Some(Self::Failure),
            "skipped" => Some(Self::Skipped),
            _ => None,
        }
    }
}

// spec: BKPM#run-events
/// How a run ended, as `BackupEnded` announces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    Success,
    Failure,
    Skipped,
    /// Cut short by a deregistration, recording no outcome.
    Cancelled,
}

impl From<Outcome> for Ending {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Success => Self::Success,
            Outcome::Failure => Self::Failure,
            Outcome::Skipped => Self::Skipped,
        }
    }
}

// spec: BKPM#status
/// Result of `/backups/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusResult {
    /// One entry per own backup type, ordered by type.
    pub types: Vec<TypeStatus>,
    /// One entry per app backup, ordered by app and then by type.
    pub apps: Vec<AppStatus>,
}

// spec: BKPM#status
/// What the runtime reports of one backup type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeStatus {
    #[serde(rename = "type")]
    pub backup_type: String,
    /// The run in progress.
    pub running: Option<Running>,
    /// The latest run to have ended.
    pub last_run: Option<LastRun>,
    /// When the latest successful run ended.
    pub last_success: Option<Timestamp>,
    /// When the back-off in force for the type ends.
    pub retry_after: Option<Timestamp>,
    /// For `seedling-config`, whether a configuration change is waiting for a
    /// run; `None` for any other type.
    pub change_pending: Option<bool>,
    /// For `seedling-logs`, the state of the journal log staging; `None` for
    /// any other type.
    // spec: BKPM#status
    pub staging: Option<Staging>,
}

// spec: BKPM#status
/// What the runtime reports of one backup an app declares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppStatus {
    pub app: AppName,
    #[serde(rename = "type")]
    pub backup_type: String,
    /// The run in progress.
    pub running: Option<Running>,
    /// The latest run to have ended.
    pub last_run: Option<LastRun>,
    /// When the latest successful run ended.
    pub last_success: Option<Timestamp>,
    /// When the back-off in force for the backup ends.
    pub retry_after: Option<Timestamp>,
}

/// The state of the journal log staging.
// spec: BKPM#status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Staging {
    /// When the journal recorded the oldest staged entry no successful run's
    /// snapshot holds.
    pub oldest_entry: Option<Timestamp>,
    /// The bytes the staging directory holds.
    pub bytes: u64,
    /// The latest staging failure, while staging is failing.
    pub error: Option<String>,
}

// spec: BKPM#status
/// A run in progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    pub run_id: String,
    pub started_at: Timestamp,
    pub trigger: Trigger,
    /// Whether the run is waiting its turn, as the host carries out one at a
    /// time.
    #[serde(default)]
    pub waiting: bool,
    /// For a run that is waiting, the source of the run being carried out
    /// meanwhile, if one is.
    #[serde(default)]
    pub waiting_for: Option<Source>,
    pub progress: Progress,
}

// spec: BKPM#status
/// A backup source, as it is registered with Canopy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    #[serde(rename = "type")]
    pub backup_type: String,
    /// What tells the source from others of its type, `None` for one of the
    /// runtime's own types.
    pub instance: Option<String>,
}

// spec: BKPM#status
/// How far a run's upload has got, each member `None` until it is measured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub bytes_uploaded: Option<u64>,
    pub bytes_estimated: Option<u64>,
}

// spec: BKPM#status
/// A run that has ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastRun {
    pub run_id: String,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
    pub trigger: Trigger,
    pub outcome: Outcome,
    /// For a successful run, the snapshot it made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    /// For a successful run, the moment it froze what it backed up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_taken_at: Option<Timestamp>,
    /// For a failed run, the failure, and for a skipped one, Canopy's reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// spec: BKPM#running-a-backup
/// Params of `/backups/run`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunParams {
    /// The backup type to run.
    #[serde(rename = "type")]
    pub backup_type: String,
    /// The app whose backup of the type to run, absent for an own type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<AppName>,
}

// spec: BKPM#running-a-backup
/// Result of `/backups/run`: the run started.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunResult {
    pub run_id: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    // spec: BKPM#status
    #[test]
    fn a_type_with_no_runs_carries_each_member_as_null() {
        let status = TypeStatus {
            backup_type: "seedling-logs".into(),
            running: None,
            last_run: None,
            last_success: None,
            retry_after: None,
            change_pending: None,
            staging: None,
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            json!({
                "type": "seedling-logs",
                "running": null,
                "last_run": null,
                "last_success": null,
                "retry_after": null,
                "change_pending": null,
                "staging": null,
            })
        );
    }

    // spec: BKPM#status
    #[test]
    fn staging_carries_its_oldest_entry_size_and_error() {
        let staging = Staging {
            oldest_entry: Some("2026-01-02T03:04:05Z".parse().unwrap()),
            bytes: 42,
            error: None,
        };
        assert_eq!(
            serde_json::to_value(&staging).unwrap(),
            json!({ "oldest_entry": "2026-01-02T03:04:05Z", "bytes": 42, "error": null })
        );
    }

    // spec: BKPM#status
    #[test]
    fn an_ended_run_carries_what_its_outcome_gives_it() {
        let at: Timestamp = "2026-01-02T03:04:05Z".parse().unwrap();
        let success = LastRun {
            run_id: "r".into(),
            started_at: at,
            ended_at: at,
            trigger: Trigger::Change,
            outcome: Outcome::Success,
            snapshot_id: Some("k1".into()),
            snapshot_taken_at: Some(at),
            error: None,
        };
        assert_eq!(
            serde_json::to_value(&success).unwrap(),
            json!({
                "run_id": "r",
                "started_at": "2026-01-02T03:04:05Z",
                "ended_at": "2026-01-02T03:04:05Z",
                "trigger": "change",
                "outcome": "success",
                "snapshot_id": "k1",
                "snapshot_taken_at": "2026-01-02T03:04:05Z",
            })
        );
        let skipped = LastRun {
            outcome: Outcome::Skipped,
            snapshot_id: None,
            snapshot_taken_at: None,
            error: Some("canopy answered 409".into()),
            ..success
        };
        let value = serde_json::to_value(&skipped).unwrap();
        assert_eq!(value["outcome"], "skipped");
        assert_eq!(value["error"], "canopy answered 409");
        assert!(value.get("snapshot_id").is_none());
    }

    // spec: BKPM#status
    #[test]
    fn a_run_in_progress_says_whether_it_is_waiting_its_turn() {
        let running = Running {
            run_id: "r".into(),
            started_at: "2026-01-02T03:04:05Z".parse().unwrap(),
            trigger: Trigger::Canopy,
            waiting: true,
            waiting_for: Some(Source {
                backup_type: "media".into(),
                instance: Some("clinic".into()),
            }),
            progress: Progress::default(),
        };
        let mut value = serde_json::to_value(&running).unwrap();
        assert_eq!(
            value,
            json!({
                "run_id": "r",
                "started_at": "2026-01-02T03:04:05Z",
                "trigger": "canopy",
                "waiting": true,
                "waiting_for": { "type": "media", "instance": "clinic" },
                "progress": { "bytes_uploaded": null, "bytes_estimated": null },
            })
        );

        // As a daemon from before runs waited answers.
        value.as_object_mut().unwrap().remove("waiting");
        value.as_object_mut().unwrap().remove("waiting_for");
        let earlier = serde_json::from_value::<Running>(value).unwrap();
        assert!(!earlier.waiting);
        assert_eq!(earlier.waiting_for, None);
    }

    // spec: BKPM#status
    #[test]
    fn what_a_run_waits_for_is_null_where_there_is_none() {
        let own = Source {
            backup_type: "seedling-logs".into(),
            instance: None,
        };
        assert_eq!(
            serde_json::to_value(&own).unwrap(),
            json!({ "type": "seedling-logs", "instance": null })
        );
        let running = Running {
            run_id: "r".into(),
            started_at: "2026-01-02T03:04:05Z".parse().unwrap(),
            trigger: Trigger::Canopy,
            waiting: false,
            waiting_for: None,
            progress: Progress::default(),
        };
        let value = serde_json::to_value(&running).unwrap();
        assert_eq!(value.get("waiting_for"), Some(&serde_json::Value::Null));
    }

    // spec: BKPM#status
    #[test]
    fn progress_is_null_until_measured() {
        assert_eq!(
            serde_json::to_value(Progress::default()).unwrap(),
            json!({ "bytes_uploaded": null, "bytes_estimated": null })
        );
    }
}
