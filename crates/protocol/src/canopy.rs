//! Params and results of the Canopy management methods.
//!
//! The runtime enrols its host in Canopy and makes every Canopy request itself;
//! these are the shapes an operator's client exchanges with it to enrol,
//! unenrol, move a registration between hosts, and observe the host's Canopy
//! state.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

// spec: CNPM#enrolling
/// Params of `/canopy/enrol`.
#[derive(Clone, Serialize, Deserialize)]
pub struct EnrolParams {
    /// The enrolment ticket, as Canopy gives it in base64.
    pub ticket: String,
    /// The ticket's passphrase.
    pub passphrase: String,
}

impl std::fmt::Debug for EnrolParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnrolParams")
            .field("ticket", &self.ticket)
            .field("passphrase", &"<redacted>")
            .finish()
    }
}

// spec: CNPM#enrolling
// spec: CNPM#importing
/// Result of `/canopy/enrol` and `/canopy/import`: the server identifier the
/// host is now enrolled as.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnrolledResult {
    pub server_id: String,
}

// spec: CNPM#exporting
/// Result of `/canopy/export`.
#[derive(Clone, Serialize, Deserialize)]
pub struct ExportResult {
    /// The registration, encrypted under `passphrase` and encoded in base64.
    pub export: String,
    /// The passphrase generated for this export alone.
    pub passphrase: String,
}

impl std::fmt::Debug for ExportResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExportResult")
            .field("export", &self.export)
            .field("passphrase", &"<redacted>")
            .finish()
    }
}

// spec: CNPM#importing
/// Params of `/canopy/import`.
#[derive(Clone, Serialize, Deserialize)]
pub struct ImportParams {
    /// The export, as `/canopy/export` gives it.
    pub export: String,
    /// The passphrase given with it.
    pub passphrase: String,
}

impl std::fmt::Debug for ImportParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportParams")
            .field("export", &self.export)
            .field("passphrase", &"<redacted>")
            .finish()
    }
}

// spec: CNPM#status
/// Result of `/canopy/status`.
///
/// Every member describing the registration is `None` unless the host is
/// enrolled. The device key is never part of it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusResult {
    pub state: RegistrationState,
    pub server_id: Option<String>,
    pub device_id: Option<String>,
    pub api_url: Option<String>,
    pub enrolled_at: Option<Timestamp>,
    /// When the runtime last made contact with Canopy under the registration,
    /// or `None` when it has made none.
    pub last_contact: Option<Timestamp>,
    /// The outcomes of the latest status reports under the registration.
    pub last_reports: Option<LastReports>,
    /// The apps relying on Canopy, ordered by app name.
    pub applications: Vec<Application>,
}

// spec: CNPM#status
/// Whether the host is enrolled in Canopy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistrationState {
    Enrolled,
    NotEnrolled,
    /// The runtime holds a registration it cannot read, so the host is neither
    /// enrolled nor not.
    Unreadable,
}

// spec: CNPM#status
/// The outcome of the latest report of each kind, each `None` when none has
/// been attempted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastReports {
    pub seedling: Option<ReportOutcome>,
    pub host: Option<ReportOutcome>,
}

// spec: CNPM#status
/// The outcome of a status report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportOutcome {
    pub at: Timestamp,
    pub ok: bool,
    /// The failure, present exactly when `ok` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// spec: CNPM#status
/// An app relying on Canopy, and its Canopy application type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Application {
    pub app: String,
    #[serde(rename = "type")]
    pub canopy_type: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    // spec: CNPM#status
    #[test]
    fn a_status_with_nothing_enrolled_carries_every_member_as_null() {
        let status = StatusResult {
            state: RegistrationState::NotEnrolled,
            server_id: None,
            device_id: None,
            api_url: None,
            enrolled_at: None,
            last_contact: None,
            last_reports: None,
            applications: vec![],
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            json!({
                "state": "not_enrolled",
                "server_id": null,
                "device_id": null,
                "api_url": null,
                "enrolled_at": null,
                "last_contact": null,
                "last_reports": null,
                "applications": [],
            })
        );
    }

    // spec: CNPM#status
    #[test]
    fn a_report_outcome_carries_an_error_only_when_it_failed() {
        let at: Timestamp = "2026-01-02T03:04:05Z".parse().unwrap();
        let ok = ReportOutcome {
            at,
            ok: true,
            error: None,
        };
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            json!({ "at": "2026-01-02T03:04:05Z", "ok": true })
        );
        let failed = ReportOutcome {
            at,
            ok: false,
            error: Some("canopy answered 500".into()),
        };
        assert_eq!(
            serde_json::to_value(&failed).unwrap()["error"],
            "canopy answered 500"
        );
    }

    // spec: CNPM#status
    #[test]
    fn last_reports_carries_each_kind_null_until_attempted() {
        let at: Timestamp = "2026-01-02T03:04:05Z".parse().unwrap();
        let reports = LastReports {
            seedling: Some(ReportOutcome {
                at,
                ok: true,
                error: None,
            }),
            host: None,
        };
        assert_eq!(
            serde_json::to_value(&reports).unwrap(),
            json!({
                "seedling": { "at": "2026-01-02T03:04:05Z", "ok": true },
                "host": null,
            })
        );
    }

    // spec: CNPM#status
    #[test]
    fn an_application_names_its_type_as_type() {
        let app = Application {
            app: "central".into(),
            canopy_type: "tamanu-central".into(),
        };
        assert_eq!(
            serde_json::to_value(&app).unwrap(),
            json!({ "app": "central", "type": "tamanu-central" })
        );
    }

    #[test]
    fn passphrases_stay_out_of_debug_output() {
        let params = EnrolParams {
            ticket: "ticket".into(),
            passphrase: "hunter2".into(),
        };
        assert!(!format!("{params:?}").contains("hunter2"));
        let params = ImportParams {
            export: "export".into(),
            passphrase: "hunter2".into(),
        };
        assert!(!format!("{params:?}").contains("hunter2"));
        let result = ExportResult {
            export: "export".into(),
            passphrase: "hunter2".into(),
        };
        assert!(!format!("{result:?}").contains("hunter2"));
    }
}
