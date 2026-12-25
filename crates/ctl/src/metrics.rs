//! The metrics the server samples: what there is, and a metric's series over a
//! range.

use std::{
    collections::BTreeMap,
    io::{self, Write},
};

use clap::{Args, Subcommand};
use jiff::Timestamp;
use seedling_protocol::{
    client::OiClient,
    metrics::{MetricsList, MetricsQuery, MetricsResult},
};
use serde_json::json;

use super::{range, request};

#[derive(Subcommand)]
pub(super) enum MetricsCommand {
    /// List the metrics the server samples
    List,
    /// Show a metric's series over a range
    Query(QueryArgs),
}

#[derive(Args)]
pub(super) struct QueryArgs {
    /// The metric to read
    metric: String,
    /// The range, ending now, as a duration such as `90m` or `7d`
    #[arg(long, conflicts_with_all = ["from", "to"], required_unless_present = "from")]
    since: Option<String>,
    /// The start of the range, as an RFC 3339 timestamp
    #[arg(long)]
    from: Option<String>,
    /// The end of the range, as an RFC 3339 timestamp; now when absent
    #[arg(long, requires = "from")]
    to: Option<String>,
    /// Only series with this label value, as `key=value`; repeatable
    #[arg(long = "label", value_name = "KEY=VALUE")]
    labels: Vec<String>,
    /// The interval between points, as a duration such as `5m`
    #[arg(long)]
    step: Option<String>,
}

pub(super) async fn dispatch(client: &OiClient, command: MetricsCommand) -> Result<(), String> {
    match command {
        MetricsCommand::List => {
            let list: MetricsList = request(client, "/metrics/list", json!({})).await?;
            render_list(&list, &mut io::stdout())
        }
        MetricsCommand::Query(args) => {
            let query = build_query(&args, Timestamp::now())?;
            let result: MetricsResult = request(client, "/metrics/query", json!(query)).await?;
            render(&result, &mut io::stdout())
        }
    }
    .map_err(|e| e.to_string())
}

// spec: CLI#metrics
fn build_query(args: &QueryArgs, now: Timestamp) -> Result<MetricsQuery, String> {
    let (from, to) = range::range(
        args.since.as_deref(),
        args.from.as_deref(),
        args.to.as_deref(),
        now,
    )?
    .ok_or("pass --since, or --from")?;
    let mut labels = BTreeMap::new();
    for label in &args.labels {
        let (key, value) = label
            .split_once('=')
            .ok_or_else(|| format!("{label:?} is not a label as key=value"))?;
        labels.insert(key.to_owned(), value.to_owned());
    }
    let step = match &args.step {
        Some(step) => {
            let step = range::duration(step)?;
            let seconds = step.as_secs();
            Some(u64::try_from(seconds).map_err(|_| "--step must not be negative".to_owned())?)
        }
        None => None,
    };
    Ok(MetricsQuery {
        metric: args.metric.clone(),
        labels,
        from,
        to,
        step,
    })
}

fn number(value: f64) -> String {
    let text = format!("{value:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

// spec: CLI#metrics
fn render_list(list: &MetricsList, out: &mut impl Write) -> io::Result<()> {
    let width = list.metrics.iter().map(|m| m.name.len()).max().unwrap_or(0);
    for metric in &list.metrics {
        let labels = if metric.labels.is_empty() {
            String::new()
        } else {
            format!(" [{}]", metric.labels.join(", "))
        };
        writeln!(
            out,
            "{:width$}  {:7}  {}{labels}",
            metric.name, metric.kind, metric.description
        )?;
    }
    Ok(())
}

// spec: CLI#metrics
fn render(result: &MetricsResult, out: &mut impl Write) -> io::Result<()> {
    writeln!(
        out,
        "{} ({}), a point each {} s",
        result.metric, result.kind, result.step
    )?;
    if result.series.is_empty() {
        return writeln!(out, "\nNo series.");
    }
    for series in &result.series {
        writeln!(out)?;
        if series.labels.is_empty() {
            writeln!(out, "(no labels)")?;
        } else {
            let labels: Vec<_> = series
                .labels
                .iter()
                .map(|(key, value)| format!("{key}={value:?}"))
                .collect();
            writeln!(out, "{}", labels.join(" "))?;
        }
        if series.points.is_empty() {
            writeln!(out, "  no points")?;
            continue;
        }
        writeln!(
            out,
            "  {:20}  {:>14}  {:>14}  {:>14}",
            "TIME", "MIN", "MAX", "AVG"
        )?;
        for point in &series.points {
            writeln!(
                out,
                "  {:20}  {:>14}  {:>14}  {:>14}",
                point.at.strftime("%Y-%m-%dT%H:%M:%SZ"),
                number(point.min),
                number(point.max),
                number(point.avg)
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use seedling_protocol::metrics::{MetricInfo, MetricPoint, MetricSeries};

    use super::*;

    fn args() -> QueryArgs {
        QueryArgs {
            metric: "host_load".to_owned(),
            since: None,
            from: None,
            to: None,
            labels: Vec::new(),
            step: None,
        }
    }

    fn now() -> Timestamp {
        "2026-12-03T12:00:00Z".parse().unwrap()
    }

    // spec: CLI#metrics
    #[test]
    fn since_ends_the_range_at_the_time_of_the_query() {
        let query = build_query(
            &QueryArgs {
                since: Some("90m".to_owned()),
                ..args()
            },
            now(),
        )
        .unwrap();
        assert_eq!(query.from.to_string(), "2026-12-03T10:30:00Z");
        assert_eq!(query.to, Some(now()));
        let days = build_query(
            &QueryArgs {
                since: Some("7d".to_owned()),
                ..args()
            },
            now(),
        )
        .unwrap();
        assert_eq!(days.from.to_string(), "2026-11-26T12:00:00Z");
    }

    // spec: CLI#metrics
    #[test]
    fn from_and_to_give_an_explicit_range_and_to_may_be_left_off() {
        let query = build_query(
            &QueryArgs {
                from: Some("2026-12-01T00:00:00Z".to_owned()),
                to: Some("2026-12-02T00:00:00Z".to_owned()),
                ..args()
            },
            now(),
        )
        .unwrap();
        assert_eq!(query.to.unwrap().to_string(), "2026-12-02T00:00:00Z");
        let open = build_query(
            &QueryArgs {
                from: Some("2026-12-01T00:00:00Z".to_owned()),
                ..args()
            },
            now(),
        )
        .unwrap();
        assert_eq!(open.to, None);
    }

    // spec: CLI#metrics
    #[test]
    fn both_forms_of_range_are_refused() {
        let both = QueryArgs {
            since: Some("1h".to_owned()),
            from: Some("2026-12-01T00:00:00Z".to_owned()),
            ..args()
        };
        assert!(build_query(&both, now()).is_err());
        assert!(build_query(&args(), now()).is_err());
    }

    // spec: CLI#metrics
    #[test]
    fn the_clap_parser_refuses_both_forms_and_a_to_without_a_from() {
        use clap::Parser;

        #[derive(Parser)]
        struct Wrapper {
            #[command(flatten)]
            args: QueryArgs,
        }
        assert!(Wrapper::try_parse_from(["x", "m", "--since", "1h"]).is_ok());
        assert!(
            Wrapper::try_parse_from(["x", "m", "--since", "1h", "--from", "2026-12-01T00:00:00Z"])
                .is_err()
        );
        assert!(
            Wrapper::try_parse_from(["x", "m", "--since", "1h", "--to", "2026-12-01T00:00:00Z"])
                .is_err()
        );
        assert!(Wrapper::try_parse_from(["x", "m", "--to", "2026-12-01T00:00:00Z"]).is_err());
        assert!(Wrapper::try_parse_from(["x", "m"]).is_err());
    }

    // spec: CLI#metrics
    #[test]
    fn labels_and_the_step_are_taken_as_given() {
        let query = build_query(
            &QueryArgs {
                since: Some("1h".to_owned()),
                labels: vec!["mode=user".to_owned(), "app=a=b".to_owned()],
                step: Some("5m".to_owned()),
                ..args()
            },
            now(),
        )
        .unwrap();
        assert_eq!(query.labels["mode"], "user");
        assert_eq!(query.labels["app"], "a=b");
        assert_eq!(query.step, Some(300));
        let bad = QueryArgs {
            since: Some("1h".to_owned()),
            labels: vec!["nokey".to_owned()],
            ..args()
        };
        assert!(build_query(&bad, now()).is_err());
    }

    // spec: CLI#metrics
    #[test]
    fn each_series_is_shown_apart_under_its_labels_with_min_max_and_average() {
        let result = MetricsResult {
            metric: "host_load".to_owned(),
            kind: "gauge".to_owned(),
            step: 60,
            series: vec![
                MetricSeries {
                    labels: BTreeMap::from([("period".to_owned(), "1m".to_owned())]),
                    points: vec![MetricPoint {
                        at: "2026-12-03T12:00:00Z".parse().unwrap(),
                        min: 0.5,
                        max: 2.0,
                        avg: 1.25,
                    }],
                },
                MetricSeries {
                    labels: BTreeMap::from([("period".to_owned(), "5m".to_owned())]),
                    points: vec![],
                },
            ],
        };
        let mut out = Vec::new();
        render(&result, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("period=\"1m\""), "{text}");
        assert!(text.contains("period=\"5m\""), "{text}");
        assert!(text.contains("2026-12-03T12:00:00Z"), "{text}");
        assert!(text.contains("1.25"), "{text}");
        assert!(text.contains("no points"), "{text}");
    }

    // spec: CLI#metrics
    #[test]
    fn the_listing_shows_name_kind_description_and_labels() {
        let list = MetricsList {
            metrics: vec![MetricInfo {
                name: "host_load".to_owned(),
                kind: "gauge".to_owned(),
                description: "The load average".to_owned(),
                labels: vec!["period".to_owned()],
            }],
        };
        let mut out = Vec::new();
        render_list(&list, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("host_load") && text.contains("gauge") && text.contains("[period]"));
    }
}
