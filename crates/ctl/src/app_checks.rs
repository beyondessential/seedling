//! The checks an app's pods report, as the runtime sends them to Canopy.

use std::io::{self, Write};

use seedling_protocol::{client::OiClient, names::AppName};
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// What `/apps/checks` answers.
#[derive(Debug, Deserialize)]
struct Checks {
    applications: Vec<Application>,
    reporters: Vec<Reporter>,
}

#[derive(Debug, Deserialize)]
struct Application {
    #[serde(rename = "type")]
    canopy_type: String,
    status: String,
    checks: Vec<Check>,
}

#[derive(Debug, Deserialize)]
struct Check {
    source: String,
    check: String,
    result: Option<String>,
    instances: Option<Map<String, Value>>,
    pod: PodName,
    reported_at: String,
    expired: bool,
}

#[derive(Debug, Deserialize)]
struct PodName {
    name: String,
}

#[derive(Debug, Deserialize)]
struct Reporter {
    name: String,
    declared: bool,
    reported_at: Option<String>,
    expires_at: Option<String>,
}

// spec: CLI#reported-checks
pub(super) async fn show(client: &OiClient, app: &AppName) {
    let checks = client
        .request("/apps/checks", json!({ "app": app }))
        .await
        .map_err(|e| e.to_string())
        .and_then(|value| {
            serde_json::from_value::<Checks>(value)
                .map_err(|e| format!("unreadable reported checks from the server: {e}"))
        })
        .unwrap_or_else(|e| {
            tracing::error!("{e}");
            std::process::exit(1);
        });
    if let Err(e) = render(&checks, &mut io::stdout()) {
        tracing::error!("writing the reported checks: {e}");
        std::process::exit(1);
    }
}

/// The result column of a check: its result, or the worst of its instances'.
fn result_of(check: &Check) -> String {
    if let Some(result) = &check.result {
        return result.clone();
    }
    let rank = |result: &str| match result {
        "failed" => 3,
        "warning" => 2,
        "passed" => 1,
        _ => 0,
    };
    check
        .instances
        .iter()
        .flat_map(|instances| instances.values())
        .filter_map(|instance| instance["result"].as_str())
        .max_by_key(|result| rank(result))
        .unwrap_or("-")
        .to_owned()
}

// spec: CLI#reported-checks
fn render(checks: &Checks, out: &mut impl Write) -> io::Result<()> {
    if checks.applications.is_empty() {
        writeln!(out, "The app relies on no Canopy application.")?;
    }
    for application in &checks.applications {
        writeln!(out, "{} ({})", application.canopy_type, application.status)?;
        if application.checks.is_empty() {
            writeln!(out, "  no reported checks")?;
        }
        let rows: Vec<[String; 5]> = application
            .checks
            .iter()
            .map(|check| {
                let mut result = result_of(check);
                if check.expired {
                    result.push_str(" (expired)");
                }
                [
                    check.source.clone(),
                    check.check.clone(),
                    result,
                    check.pod.name.clone(),
                    check.reported_at.clone(),
                ]
            })
            .collect();
        table(out, ["SOURCE", "CHECK", "RESULT", "POD", "REPORTED"], &rows)?;
        writeln!(out)?;
    }
    writeln!(out, "Reporting pods")?;
    let rows: Vec<[String; 5]> = checks
        .reporters
        .iter()
        .map(|reporter| {
            let reported = match &reporter.reported_at {
                Some(at) => at.clone(),
                None if reporter.declared => "no report held".to_owned(),
                None => "-".to_owned(),
            };
            [
                reporter.name.clone(),
                if reporter.declared {
                    "declared"
                } else {
                    "not declared"
                }
                .to_owned(),
                reported,
                reporter
                    .expires_at
                    .clone()
                    .unwrap_or_else(|| "-".to_owned()),
                String::new(),
            ]
        })
        .collect();
    table(out, ["POD", "DECLARES", "REPORTED", "EXPIRES", ""], &rows)
}

/// Rows under a header, each column padded to its widest cell.
fn table(out: &mut impl Write, header: [&str; 5], rows: &[[String; 5]]) -> io::Result<()> {
    let mut widths = header.map(str::len);
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let line = |out: &mut dyn Write, cells: [&str; 5]| {
        let mut text = String::new();
        for (cell, width) in cells.iter().zip(widths) {
            text.push_str(&format!("{cell:width$}  "));
        }
        writeln!(out, "  {}", text.trim_end())
    };
    line(out, header)?;
    for row in rows {
        line(out, [&row[0], &row[1], &row[2], &row[3], &row[4]])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(value: Value) -> Checks {
        serde_json::from_value(value).unwrap()
    }

    fn rendered(checks: &Checks) -> String {
        let mut out = Vec::new();
        render(checks, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    // spec: CLI#reported-checks
    #[test]
    fn checks_are_grouped_by_application_with_their_reporters_and_marks() {
        let text = rendered(&parsed(json!({
            "applications": [
                {
                    "type": "tamanu", "key": "central", "status": "running",
                    "checks": [
                        {
                            "source": "alertd", "check": "sync", "result": "passed",
                            "detail": {}, "pod": { "type": "deployment", "name": "web" },
                            "reported_at": "2026-12-08T00:00:00Z", "expired": false,
                        },
                        {
                            "source": "alertd", "check": "fhir",
                            "instances": { "a": { "result": "passed" }, "b": { "result": "failed" } },
                            "detail": {}, "pod": { "type": "deployment", "name": "web" },
                            "reported_at": "2026-12-08T00:00:00Z", "expired": false,
                        },
                    ],
                },
                {
                    "type": "postgres", "key": "central/postgres", "status": "degraded",
                    "checks": [{
                        "source": "alertd", "check": "wal", "result": "broken",
                        "detail": {}, "pod": { "type": "deployment", "name": "web" },
                        "reported_at": "2026-12-07T00:00:00Z", "expired": true,
                    }],
                },
            ],
            "reporters": [
                {
                    "type": "deployment", "name": "web", "anonymous": false, "declared": true,
                    "reported_at": "2026-12-08T00:00:00Z", "expires_at": "2026-12-08T00:10:00Z",
                },
                {
                    "type": "deployment", "name": "worker", "anonymous": false, "declared": true,
                    "reported_at": null, "expires_at": null,
                },
            ],
        })));
        assert!(text.contains("tamanu (running)"), "{text}");
        assert!(text.contains("postgres (degraded)"), "{text}");
        assert!(text.contains("broken (expired)"), "{text}");
        let fhir = text.lines().find(|l| l.contains("fhir")).unwrap();
        assert!(fhir.contains("failed"), "{fhir}");
        let worker = text.lines().find(|l| l.contains("worker")).unwrap();
        assert!(worker.contains("no report held"), "{worker}");
        let web = text
            .lines()
            .find(|l| l.contains("web") && l.contains("declared"))
            .unwrap();
        assert!(web.contains("2026-12-08T00:10:00Z"), "{web}");
    }

    // spec: CLI#reported-checks
    #[test]
    fn an_app_relying_on_no_application_says_so() {
        let text = rendered(&parsed(json!({ "applications": [], "reporters": [] })));
        assert!(text.contains("relies on no Canopy application"), "{text}");
    }
}
