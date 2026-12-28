//! Params and results of the Canopy management methods.
//!
//! The runtime enrols its host in Canopy and makes every Canopy request itself;
//! these are the shapes an operator's client exchanges with it to enrol,
//! unenrol, move a registration between hosts, observe the host's Canopy
//! state, and set how it publishes DNS names through Canopy.

use std::collections::BTreeMap;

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
    /// The outcome of the latest report for each source one is due for, by
    /// source.
    #[serde(default)]
    pub sources: BTreeMap<String, ReportOutcome>,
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
/// A Canopy application of an app relying on Canopy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Application {
    pub app: String,
    #[serde(rename = "type")]
    pub canopy_type: String,
    /// The key the application is reported under.
    pub key: String,
}

// spec: CNPM#dns-status
/// Result of `/canopy/dns/status`, and of the DNS methods that change it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsStatus {
    /// Whether DNS publishing is on.
    pub enabled: bool,
    /// The DNS addresses, in order.
    pub addresses: Vec<DnsAddress>,
    /// When the settings were last changed, `None` when they never have been.
    pub updated_at: Option<Timestamp>,
    /// Each hostname that is a candidate or an accepted name, by hostname.
    pub names: Vec<DnsName>,
}

// spec: CNPM#dns-status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsAddress {
    pub address: String,
    /// Whether the runtime reports the address as mismatched.
    pub mismatched: bool,
}

// spec: CNPM#dns-status
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsName {
    pub hostname: String,
    /// The apps that make the hostname a candidate, by name.
    pub apps: Vec<String>,
    /// The site ingresses that make the hostname a candidate, by name.
    pub site_ingresses: Vec<String>,
    pub state: DnsNameState,
    /// Whether the hostname is an accepted name or counts as one: a
    /// registration naming addresses went unanswered.
    pub held: bool,
    pub accepted: Option<DnsAccepted>,
    pub last_attempt: Option<DnsAttempt>,
    /// The earliest the runtime asks again after a refusal.
    pub next_attempt: Option<Timestamp>,
}

// spec: CNPM#dns-status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DnsNameState {
    Off,
    Withdrawing,
    Refused,
    Unavailable,
    Pending,
    Publishing,
    Published,
}

// spec: CNPM#dns-status
/// An accepted name's record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsAccepted {
    pub addresses: Vec<String>,
    pub application_type: Option<String>,
    pub at: Timestamp,
    pub published: bool,
}

// spec: CNPM#dns-status
/// The latest request about a hostname.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsAttempt {
    pub at: Timestamp,
    pub withdrawal: bool,
    pub outcome: DnsOutcome,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DnsOutcome {
    Accepted,
    Refused,
    Unavailable,
}

// spec: CNPM#changing-dns-settings
/// Params of `/canopy/dns/set`; a member left out is left unchanged.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DnsSetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

// spec: CNPM#retrying-a-dns-name
/// Params of `/canopy/dns/retry`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DnsRetryParams {
    pub hostname: String,
}

// spec: CNPM#dns-address-suggestions
/// Result of `/canopy/dns/suggest`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsSuggestions {
    /// The host's public addresses, IPv4 before IPv6.
    pub public: Vec<String>,
    /// The host's local addresses.
    pub local: Vec<String>,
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
            sources: [(
                "tamanu-sync".to_owned(),
                ReportOutcome {
                    at,
                    ok: false,
                    error: Some("refused".into()),
                },
            )]
            .into(),
        };
        assert_eq!(
            serde_json::to_value(&reports).unwrap(),
            json!({
                "seedling": { "at": "2026-01-02T03:04:05Z", "ok": true },
                "host": null,
                "sources": {
                    "tamanu-sync": { "at": "2026-01-02T03:04:05Z", "ok": false, "error": "refused" },
                },
            })
        );
    }

    // spec: CNPM#status
    #[test]
    fn an_application_names_its_type_as_type() {
        let app = Application {
            app: "central".into(),
            canopy_type: "tamanu-central".into(),
            key: "central".into(),
        };
        assert_eq!(
            serde_json::to_value(&app).unwrap(),
            json!({ "app": "central", "type": "tamanu-central", "key": "central" })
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
