use clap::Parser;
use seedling_protocol::mesh::services::RefusedFor;
use serde_json::json;

use super::*;
use crate::output::written;

#[derive(Parser)]
struct TestCli {
    #[command(subcommand)]
    command: ConnectionsCommand,
}

fn logged() -> Vec<LoggedConnection> {
    let entries = include_str!("../../../../protocol/fixtures/connections.json");
    serde_json::from_str(entries).unwrap()
}

/// The console is held to the same file.
// spec: MSHM#connection-log-export
#[test]
fn an_export_is_csv_that_no_spreadsheet_runs() {
    let mut exported = HEADING.to_owned();
    for entry in logged() {
        exported.push_str(&line(&entry));
    }
    let expected = include_str!("../../../../protocol/fixtures/connections.csv");
    assert_eq!(exported, expected);
}

// spec: CLI#mesh
#[test]
fn the_conditions_are_those_of_the_method() {
    let parse = |args: &str| {
        TestCli::try_parse_from(["t"].into_iter().chain(args.split_whitespace()))
            .map(|cli| cli.command)
    };
    let args = "export --node n --service s --direction in --state lost \
                --from 2026-12-01T00:00:00Z --to 2026-12-02T00:00:00Z";
    let Ok(ConnectionsCommand::Export { which }) = parse(args) else {
        panic!("it parses");
    };
    let params = serde_json::to_value(ConnectionsParams::from(which)).unwrap();
    let expected = json!({
        "node": "n", "service": "s", "direction": "in", "state": "lost",
        "from": "2026-12-01T00:00:00Z", "to": "2026-12-02T00:00:00Z",
    });
    assert_eq!(params, expected);
    for wrong in [
        "list --direction up",
        "list --state gone",
        "list --from today",
    ] {
        assert!(parse(wrong).is_err(), "{wrong}");
    }
}

// spec: MSHM#listing-connections
#[test]
fn a_list_says_what_came_of_each_and_how_to_see_more() {
    let page = |connections, more| ConnectionsResult { connections, more };
    let shown = written(|out| list(&page(logged(), true), out));
    assert!(shown.contains("to Central (lusab"), "{shown}");
    assert!(shown.contains("48213004 bytes sent, 0 received"), "{shown}");
    assert!(shown.contains("refused 14 times"), "{shown}");
    assert!(shown.contains("undetermined bytes sent"), "{shown}");
    assert!(!shown.contains("-1\nlines"), "{shown}");
    assert!(shown.ends_with("--before 3\n"), "{shown}");
    let shown = written(|out| list(&page(Vec::new(), false), out));
    assert_eq!(shown, "No connections.\n");
}

// spec: CLI#mesh
#[test]
fn a_request_not_understood_is_laid_to_the_server_that_has_the_service() {
    let mut entry = logged().remove(0);
    entry.state = ConnectionState::Refused;
    entry.reason = Some(RefusedFor::NotUnderstood);
    entry.count = 1;
    entry.direction = Direction::In;
    assert_eq!(
        ended(&entry),
        "refused, this server's version does not know what was asked for"
    );
    entry.direction = Direction::Out;
    assert_eq!(
        ended(&entry),
        "refused, its version does not know what was asked for"
    );
}
