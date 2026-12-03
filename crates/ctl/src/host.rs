//! The host facts and checks, as the runtime last determined them.

use std::io::{self, Write};

use seedling_protocol::{
    client::OiClient,
    host::{HealthCheck, HostFacts, HostResult},
};
use serde_json::json;

use super::forward::format_bytes;

/// Shown for a fact the runtime has not determined.
const ABSENT: &str = "-";

// spec: CLI#host-checks
pub(super) async fn show(client: &OiClient) {
    let host = client
        .request("/server/host", json!({}))
        .await
        .map_err(|e| e.to_string())
        .and_then(|value| {
            serde_json::from_value::<HostResult>(value)
                .map_err(|e| format!("unreadable host checks from the server: {e}"))
        })
        .unwrap_or_else(|e| {
            tracing::error!("{e}");
            std::process::exit(1);
        });
    if let Err(e) = render(&host, &mut io::stdout()) {
        tracing::error!("writing the host checks: {e}");
        std::process::exit(1);
    }
}

// spec: CLI#host-checks
fn render(host: &HostResult, out: &mut impl Write) -> io::Result<()> {
    let Some(checked_at) = host.checked_at else {
        return writeln!(out, "The host checks have not run yet.");
    };
    writeln!(out, "Checks last ran {checked_at}")?;
    writeln!(out)?;
    table(
        out,
        ["CHECK", "RESULT", "SUMMARY"],
        &check_rows(&host.checks),
    )?;
    writeln!(out)?;
    table(out, ["FACT", "VALUE", ""], &fact_rows(&host.facts))
}

fn check_rows(checks: &[HealthCheck]) -> Vec<[String; 3]> {
    let mut rows = Vec::new();
    for check in checks {
        let result = check.graded().map_or(ABSENT, |r| r.as_str()).to_owned();
        let Some(instances) = &check.instances else {
            let summary = check.detail_str("summary").unwrap_or_default();
            let summary = match check.detail_str("reason") {
                Some(reason) if !reason.is_empty() && reason != summary => {
                    format!("{summary} ({reason})")
                }
                _ => summary.to_owned(),
            };
            rows.push([check.check.clone(), result, summary]);
            continue;
        };
        let count = match instances.len() {
            1 => "1 instance".to_owned(),
            n => format!("{n} instances"),
        };
        rows.push([check.check.clone(), result, count]);
        for (key, instance) in instances {
            let name = match &instance.label {
                Some(label) => format!("  {key} ({label})"),
                None => format!("  {key}"),
            };
            let why = ["reason", "error"]
                .iter()
                .find_map(|member| instance.detail.get(*member)?.as_str())
                .unwrap_or_default();
            rows.push([name, instance.result.as_str().to_owned(), why.to_owned()]);
        }
    }
    rows
}

fn fact_rows(facts: &HostFacts) -> Vec<[String; 3]> {
    fn yes_no(value: Option<bool>) -> Option<String> {
        value.map(|v| if v { "yes" } else { "no" }.to_owned())
    }
    fn joined(items: impl IntoIterator<Item = String>) -> String {
        let items: Vec<_> = items.into_iter().collect();
        if items.is_empty() {
            "none".to_owned()
        } else {
            items.join(", ")
        }
    }

    let facts = [
        ("Hostname", facts.hostname.clone()),
        ("OS kind", facts.os_kind.clone()),
        ("OS name", facts.os_name.clone()),
        ("OS version", facts.os_version.clone()),
        ("Kernel", facts.kernel.clone()),
        ("Architecture", facts.arch.clone()),
        ("Processors", facts.cpu_cores.map(|n| n.to_string())),
        ("Memory", facts.total_memory_bytes.map(format_bytes)),
        ("Time zone", facts.os_timezone.clone()),
        ("Virtualised", yes_no(facts.virtualised)),
        ("Virtualisation", facts.virtualisation.clone()),
        ("Host up", facts.uptime_secs.map(format_uptime)),
        (
            "Filesystems",
            facts.filesystems.as_ref().map(|filesystems| {
                joined(
                    filesystems
                        .iter()
                        .map(|fs| format!("{} {}", fs.mountpoint, fs.fs_type)),
                )
            }),
        ),
        ("IPv4 egress", yes_no(facts.ipv4)),
        ("IPv6 egress", yes_no(facts.ipv6)),
        ("Network NAT64", yes_no(facts.nat64)),
        (
            "LAN addresses",
            facts
                .lan_ips
                .as_ref()
                .map(|ips| joined(ips.iter().map(ToString::to_string))),
        ),
        ("Public IPv4", facts.wan_ipv4.map(|a| a.to_string())),
        ("Public IPv6", facts.wan_ipv6.map(|a| a.to_string())),
        (
            "Instance tags",
            facts
                .instance_tags
                .as_ref()
                .map(|tags| joined(tags.iter().map(|(key, value)| format!("{key}={value}")))),
        ),
        ("Munin", yes_no(facts.munin)),
        ("Metrics URL", facts.metrics_url.clone()),
    ];
    facts
        .into_iter()
        .map(|(label, value)| {
            [
                label.to_owned(),
                value.unwrap_or_else(|| ABSENT.to_owned()),
                String::new(),
            ]
        })
        .collect()
}

/// Whole seconds as their two largest units.
fn format_uptime(secs: u64) -> String {
    let (days, hours, minutes) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m")
    } else {
        format!("{secs}s")
    }
}

/// Rows under a header, each column padded to its widest cell.
fn table(out: &mut impl Write, header: [&str; 3], rows: &[[String; 3]]) -> io::Result<()> {
    let mut widths = header.map(str::len);
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let line = |out: &mut dyn Write, cells: [&str; 3]| {
        let text = format!(
            "{:w0$}  {:w1$}  {}",
            cells[0],
            cells[1],
            cells[2],
            w0 = widths[0],
            w1 = widths[1],
        );
        writeln!(out, "{}", text.trim_end())
    };
    line(out, header)?;
    for row in rows {
        line(out, [&row[0], &row[1], &row[2]])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        net::{IpAddr, Ipv4Addr},
    };

    use seedling_protocol::host::{CheckInstance, CheckResult, HostFilesystem};
    use serde_json::{Map, Value};

    use super::*;

    fn detail(members: Value) -> Map<String, Value> {
        members.as_object().unwrap().clone()
    }

    fn rendered(host: &HostResult) -> String {
        let mut out = Vec::new();
        render(host, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn line_of<'a>(text: &'a str, start: &str) -> &'a str {
        text.lines()
            .find(|line| line.starts_with(start))
            .unwrap_or_else(|| panic!("no line starting {start:?} in\n{text}"))
    }

    fn host() -> HostResult {
        HostResult {
            checked_at: Some("2026-11-28T02:33:02Z".parse().unwrap()),
            facts: HostFacts {
                hostname: Some("host-01".into()),
                cpu_cores: Some(8),
                total_memory_bytes: Some(32 << 30),
                ipv4: Some(true),
                ipv6: Some(false),
                filesystems: Some(vec![HostFilesystem {
                    mountpoint: "/".into(),
                    fs_type: "ext4".into(),
                }]),
                lan_ips: Some(vec![IpAddr::V4(Ipv4Addr::new(192, 168, 20, 14))]),
                ..HostFacts::default()
            },
            checks: vec![
                HealthCheck {
                    check: "disk_free".into(),
                    result: None,
                    detail: Map::new(),
                    instances: Some(BTreeMap::from([
                        (
                            "/".to_owned(),
                            CheckInstance {
                                result: CheckResult::Passed,
                                label: None,
                                detail: detail(json!({ "percent_used": 42 })),
                            },
                        ),
                        (
                            "/var/lib/seedling".to_owned(),
                            CheckInstance {
                                result: CheckResult::Warning,
                                label: None,
                                detail: detail(json!({ "reason": "at or above 80% used" })),
                            },
                        ),
                    ])),
                },
                HealthCheck {
                    check: "memory".into(),
                    result: Some(CheckResult::Passed),
                    detail: detail(json!({ "summary": "61% used" })),
                    instances: None,
                },
                HealthCheck {
                    check: "time_sync".into(),
                    result: Some(CheckResult::Failed),
                    detail: detail(json!({
                        "summary": "clock not synchronised",
                        "reason": "no time source",
                    })),
                    instances: None,
                },
            ],
        }
    }

    // spec: CLI#host-checks
    #[test]
    fn shows_when_the_checks_last_ran_and_each_checks_result() {
        let text = rendered(&host());
        assert!(
            text.starts_with("Checks last ran 2026-11-28T02:33:02Z\n"),
            "{text}"
        );
        assert_eq!(
            line_of(&text, "memory")
                .split_whitespace()
                .collect::<Vec<_>>(),
            ["memory", "passed", "61%", "used"]
        );
        let time_sync = line_of(&text, "time_sync");
        assert!(time_sync.contains("failed"), "{time_sync}");
        assert!(time_sync.contains("(no time source)"), "{time_sync}");
    }

    // spec: CLI#host-checks
    #[test]
    fn shows_each_instances_key_and_result_under_its_check() {
        let text = rendered(&host());
        let disk_free = line_of(&text, "disk_free");
        assert!(disk_free.contains("warning"), "{disk_free}");
        assert!(disk_free.contains("2 instances"), "{disk_free}");
        assert!(line_of(&text, "  / ").contains("passed"), "{text}");
        let data = line_of(&text, "  /var/lib/seedling");
        assert!(data.contains("warning"), "{data}");
        assert!(data.contains("at or above 80% used"), "{data}");
    }

    // spec: CLI#host-checks
    // spec: HOST#host-facts
    #[test]
    fn an_undetermined_fact_is_shown_as_absent_not_as_no_or_zero() {
        let text = rendered(&host());
        assert_eq!(
            line_of(&text, "IPv6 egress").split_whitespace().last(),
            Some("no")
        );
        for absent in ["Network NAT64", "Munin", "Time zone", "Host up"] {
            assert_eq!(
                line_of(&text, absent).split_whitespace().last(),
                Some(ABSENT),
                "{absent}"
            );
        }
        assert!(line_of(&text, "Processors").ends_with(" 8"), "{text}");
        assert!(line_of(&text, "Memory").ends_with("32.0 GiB"), "{text}");
        assert!(line_of(&text, "Filesystems").ends_with("/ ext4"), "{text}");
        assert!(
            line_of(&text, "LAN addresses").ends_with("192.168.20.14"),
            "{text}"
        );
    }

    // spec: CLI#host-checks
    #[test]
    fn before_the_checks_first_run_says_so() {
        assert_eq!(
            rendered(&HostResult::default()),
            "The host checks have not run yet.\n"
        );
    }

    #[test]
    fn formats_uptime_to_its_two_largest_units() {
        assert_eq!(format_uptime(42), "42s");
        assert_eq!(format_uptime(125), "2m");
        assert_eq!(format_uptime(3 * 3600 + 5 * 60), "3h 5m");
        assert_eq!(format_uptime(2 * 86400 + 3600), "2d 1h");
    }
}
