//! The result of `/server/host`: the host facts and checks as the runtime last
//! determined them.
//!
//! The facts and checks keep the host report's own member names, camelCase for
//! the facts and snake_case for the checks' detail members, so one reading of
//! them serves both the operator and Canopy.

use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Result of `/server/host`.
// spec: STS#host-checks
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HostResult {
    /// When the latest report tick's checks finished, `None` before they first
    /// have.
    pub checked_at: Option<Timestamp>,
    /// Empty before the facts are first determined.
    pub facts: HostFacts,
    /// Empty before the checks first have run.
    pub checks: Vec<HealthCheck>,
}

/// One filesystem mounted on the host from a storage device.
// spec: HOST#host-facts
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostFilesystem {
    pub mountpoint: String,
    pub fs_type: String,
}

/// The host facts, each `None` while it is not determined and then left out
/// of what is reported, rather than reported as empty, zero or `false`.
// spec: HOST#host-facts
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostFacts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uptime_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_cores: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtualised: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtualisation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesystems: Option<Vec<HostFilesystem>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ipv4: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ipv6: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nat64: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_ips: Option<Vec<IpAddr>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wan_ipv4: Option<Ipv4Addr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wan_ipv6: Option<Ipv6Addr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_tags: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub munin: Option<bool>,
    /// The URL of the console's host page, the console address followed by
    /// `/host`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics_url: Option<String>,
}

/// A check's or an instance's result, as Canopy names it.
// spec: HOST#host-checks
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckResult {
    Passed,
    Warning,
    Failed,
    Broken,
    Skipped,
}

impl CheckResult {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Warning => "warning",
            Self::Failed => "failed",
            Self::Broken => "broken",
            Self::Skipped => "skipped",
        }
    }

    fn urgency(self) -> u8 {
        match self {
            Self::Skipped => 0,
            Self::Passed => 1,
            Self::Warning => 2,
            Self::Broken => 3,
            Self::Failed => 4,
        }
    }
}

/// One host check, as the host report carries it: a single `result`, or
/// `instances` in its place.
// spec: HOST#host-checks
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthCheck {
    pub check: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<CheckResult>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub detail: Map<String, Value>,
    /// Keyed by the instance's key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instances: Option<BTreeMap<String, CheckInstance>>,
}

impl HealthCheck {
    /// The check's own result, or for a check graded across instances, the
    /// result Canopy grades it by: the most urgent among the instances not
    /// skipped, `skipped` when every one is, and `passed` when there are none.
    /// `None` for a check carrying neither.
    pub fn graded(&self) -> Option<CheckResult> {
        if let Some(result) = self.result {
            return Some(result);
        }
        let instances = self.instances.as_ref()?;
        if instances.is_empty() {
            return Some(CheckResult::Passed);
        }
        Some(
            instances
                .values()
                .map(|i| i.result)
                .filter(|r| *r != CheckResult::Skipped)
                .max_by_key(|r| r.urgency())
                .unwrap_or(CheckResult::Skipped),
        )
    }

    /// A member of the check's detail, as a string.
    pub fn detail_str(&self, member: &str) -> Option<&str> {
        self.detail.get(member).and_then(Value::as_str)
    }
}

/// One instance of a check graded across instances.
// spec: HOST#host-checks
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckInstance {
    pub result: CheckResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub detail: Map<String, Value>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    // spec: STS#host-checks
    #[test]
    fn before_the_first_tick_nothing_is_reported() {
        assert_eq!(
            serde_json::to_value(HostResult::default()).unwrap(),
            json!({ "checked_at": null, "facts": {}, "checks": [] })
        );
    }

    // spec: HOST#host-facts
    #[test]
    fn an_undetermined_fact_is_left_out() {
        let facts = HostFacts {
            ipv4: Some(false),
            cpu_cores: Some(0),
            ..HostFacts::default()
        };
        assert_eq!(
            serde_json::to_value(&facts).unwrap(),
            json!({ "ipv4": false, "cpuCores": 0 })
        );
        let read: HostFacts = serde_json::from_value(json!({ "ipv4": false })).unwrap();
        assert_eq!(read.ipv4, Some(false));
        assert_eq!(read.ipv6, None);
    }

    // spec: HOST#host-facts
    #[test]
    fn the_metrics_url_is_named_metrics_url_and_left_out_while_absent() {
        let facts = HostFacts {
            metrics_url: Some("https://host.tailnet.ts.net:443/host".to_owned()),
            ..HostFacts::default()
        };
        assert_eq!(
            serde_json::to_value(&facts).unwrap(),
            json!({ "metricsUrl": "https://host.tailnet.ts.net:443/host" })
        );
        assert_eq!(
            serde_json::to_value(HostFacts::default()).unwrap(),
            json!({})
        );
    }

    fn instance(result: CheckResult) -> CheckInstance {
        CheckInstance {
            result,
            label: None,
            detail: Map::new(),
        }
    }

    fn instanced(results: &[CheckResult]) -> HealthCheck {
        HealthCheck {
            check: "disk_free".into(),
            result: None,
            detail: Map::new(),
            instances: Some(
                results
                    .iter()
                    .enumerate()
                    .map(|(i, r)| (format!("/{i}"), instance(*r)))
                    .collect(),
            ),
        }
    }

    // spec: HOST#host-checks
    #[test]
    fn a_check_graded_across_instances_takes_its_most_urgent_instance_not_skipped() {
        use CheckResult::*;
        assert_eq!(instanced(&[Passed, Warning]).graded(), Some(Warning));
        assert_eq!(instanced(&[Failed, Warning]).graded(), Some(Failed));
        assert_eq!(instanced(&[Skipped, Passed]).graded(), Some(Passed));
        assert_eq!(instanced(&[Skipped, Skipped]).graded(), Some(Skipped));
        assert_eq!(instanced(&[]).graded(), Some(Passed));
        let neither = HealthCheck {
            instances: None,
            ..instanced(&[])
        };
        assert_eq!(neither.graded(), None);
    }

    // spec: HOST#host-checks
    #[test]
    fn a_check_keeps_the_reports_member_names() {
        let check = HealthCheck {
            check: "memory".into(),
            result: Some(CheckResult::Warning),
            detail: json!({ "summary": "91% used", "reason": "at least 90% used" })
                .as_object()
                .unwrap()
                .clone(),
            instances: None,
        };
        assert_eq!(
            serde_json::to_value(&check).unwrap(),
            json!({
                "check": "memory",
                "result": "warning",
                "detail": { "summary": "91% used", "reason": "at least 90% used" },
            })
        );
        let mut graded = instanced(&[CheckResult::Passed]);
        graded
            .instances
            .as_mut()
            .unwrap()
            .get_mut("/0")
            .unwrap()
            .label = Some("root".into());
        assert_eq!(
            serde_json::to_value(&graded).unwrap(),
            json!({
                "check": "disk_free",
                "instances": { "/0": { "result": "passed", "label": "root" } },
            })
        );
    }
}
