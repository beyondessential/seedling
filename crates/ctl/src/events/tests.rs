use clap::Parser;
use seedling_protocol::event_history::RecordedActor;

use super::*;

fn now() -> Timestamp {
    "2026-12-03T12:00:00Z".parse().unwrap()
}

#[derive(Parser)]
struct Wrapper {
    #[command(flatten)]
    args: ListArgs,
}

fn query(args: &[&str]) -> Result<EventsQuery, String> {
    let args = ["events-list"].iter().chain(args);
    let wrapper = Wrapper::try_parse_from(args).map_err(|e| e.to_string())?;
    build_query(&wrapper.args, now())
}

// spec: CLI#event-history
#[test]
fn each_condition_is_passed_on() {
    assert_eq!(query(&[]).unwrap(), EventsQuery::default());
    let given = query(&[
        "-n",
        "20",
        "--from",
        "2026-12-01T00:00:00Z",
        "--to",
        "2026-12-02T00:00:00Z",
        "--type",
        "FaultFiled",
        "--type",
        "FaultCleared",
        "--app",
        "demo",
        "--actor",
        "oi-key:a:b",
        "--text",
        "volume",
    ])
    .unwrap();
    assert_eq!(
        given,
        EventsQuery {
            limit: Some(20),
            before: None,
            from: Some("2026-12-01T00:00:00Z".parse().unwrap()),
            to: Some("2026-12-02T00:00:00Z".parse().unwrap()),
            types: Some(vec!["FaultFiled".into(), "FaultCleared".into()]),
            app: Some("demo".into()),
            actor: Some(ActorRef {
                kind: "oi-key".into(),
                id: "a:b".into()
            }),
            text: Some("volume".into()),
        }
    );
}

// spec: CLI#event-history
#[test]
fn since_reaches_back_from_now() {
    let since = query(&["--since", "90m"]).unwrap();
    assert_eq!(since.from, Some("2026-12-03T10:30:00Z".parse().unwrap()));
    assert_eq!(since.to, Some(now()));
}

// spec: CLI#event-history
#[test]
fn a_range_in_both_forms_and_an_actor_without_an_id_are_refused() {
    let from = "2026-12-01T00:00:00Z";
    assert!(query(&["--since", "1h", "--from", from]).is_err());
    assert!(query(&["--since", "1h", "--to", from]).is_err());
    assert!(query(&["--to", from]).is_err());
    assert!(query(&["--from", "yesterday"]).is_err());
    assert!(query(&["--actor", "web"]).is_err());
}

fn text(render: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> String {
    let mut out = Vec::new();
    render(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

// spec: CLI#event-history
#[test]
fn an_event_is_shown_with_its_head_and_other_members() {
    let mut page = EventsPage {
        events: vec![json!({
            "event_id": 1,
            "timestamp": "2026-12-03T12:00:00Z",
            "type": "FaultFiled",
            "app": "demo",
            "actor": { "kind": "web", "id": "u1", "display": "Ari" },
            "description": "two\nlines \u{1b}[31m",
            "count": 3,
        })],
        more: false,
    };
    let shown = text(|out| render(&page, out));
    assert!(
        shown.starts_with("2026-12-03T12:00:00Z  FaultFiled  app demo  by Ari (web)\n"),
        "{shown}"
    );
    assert!(shown.contains("    count: 3\n"), "{shown}");
    assert!(shown.contains(r"two\nlines \u{1b}[31m"), "{shown}");
    assert!(!shown.contains("older events"), "{shown}");

    page.more = true;
    let shown = text(|out| render(&page, out));
    assert!(shown.contains("older events than these 1"), "{shown}");
}

// spec: CLI#event-history
#[test]
fn an_actor_is_listed_as_the_condition_takes_it() {
    let filters = EventFilters {
        apps: vec!["demo".into()],
        actors: vec![
            RecordedActor {
                kind: "web".into(),
                id: "u1".into(),
                display: Some("Ari".into()),
            },
            RecordedActor {
                kind: "ctl".into(),
                id: "u2".into(),
                display: None,
            },
        ],
    };
    let shown = text(|out| render_filters(&filters, out));
    assert_eq!(shown, "Apps:\n  demo\n\nActors:\n  web:u1  Ari\n  ctl:u2\n");
}
