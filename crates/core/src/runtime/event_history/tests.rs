use std::time::Duration;

use seedling_protocol::events::event_channel;
use serde_json::json;

use super::*;

/// Microseconds since the Unix epoch.
const START: u64 = 1_700_000_000_000_000;

fn event(id: u64, members: Value) -> Entry {
    let mut event = json!({
        "event_id": id,
        "timestamp": jiff::Timestamp::from_microsecond(id as i64).unwrap().to_string(),
        "type": "FaultFiled",
    });
    for (member, value) in members.as_object().unwrap() {
        event[member] = value.clone();
    }
    Entry {
        event_id: id,
        recorded: false,
        event: Ok(event),
    }
}

fn plain(id: u64) -> Entry {
    event(id, json!({}))
}

fn db() -> DbHandle {
    DbHandle::open_in_memory().unwrap()
}

/// Every event recorded, oldest first.
fn recorded(db: &DbHandle) -> Vec<Value> {
    let mut events = listed(db, Filter::default());
    events.reverse();
    events
}

fn listed(db: &DbHandle, filter: Filter) -> Vec<Value> {
    db.call(move |db| scan(db, &filter, None, SCAN_BATCH, usize::MAX))
        .unwrap()
        .events
        .into_iter()
        .map(|(id, event)| {
            let event: Value = serde_json::from_str(&event).unwrap();
            assert_eq!(event["event_id"], id);
            event
        })
        .collect()
}

fn ids(events: &[Value]) -> Vec<u64> {
    events
        .iter()
        .map(|e| e["event_id"].as_u64().unwrap())
        .collect()
}

/// The description of the active `event_history_unavailable` fault.
fn fault(db: &DbHandle) -> Option<String> {
    db.call(|db| faults::list_active_faults(db, Some(&AppName::new_unchecked("seedling"))))
        .unwrap()
        .into_iter()
        .find(|f| f.kind == "event_history_unavailable")
        .map(|f| f.description)
}

/// Make every write to the event history fail, or let them succeed again.
fn refuse_writes(db: &DbHandle, refuse: bool) {
    db.call(move |db| {
        db.conn.execute_batch(if refuse {
            "CREATE TRIGGER refuse BEFORE INSERT ON event_history
             BEGIN SELECT RAISE(ABORT, 'no room'); END"
        } else {
            "DROP TRIGGER refuse"
        })
    })
    .unwrap();
}

// spec: HIST#published-events
#[tokio::test(flavor = "multi_thread")]
async fn each_event_published_is_recorded_as_the_feed_carries_it() {
    let db = db();
    let tx = event_channel(16, 0);
    let mut feed = tx.subscribe();
    let recorder = spawn_recorder(tx.subscribe(), db.clone(), |event| {
        serde_json::to_value(event).map_err(|e| e.to_string())
    });
    for n in 0..3 {
        tx.server_busy(&n.to_string());
    }
    drop(tx);
    recorder.await.unwrap();

    let mut carried = Vec::new();
    while let Ok(event) = feed.try_recv_published() {
        carried.push(serde_json::to_value(event).unwrap());
    }
    assert_eq!(carried.len(), 3);
    assert_eq!(recorded(&db), carried);
}

// spec: HIST#published-events
#[test]
fn a_failed_write_holds_the_fault_and_the_next_success_marks_the_gap() {
    let db = db();
    let mut recorder = Recorder::new(&db);
    recorder.record(vec![plain(START)], &db);
    assert_eq!(fault(&db), None);

    refuse_writes(&db, true);
    recorder.record(vec![plain(START + 10), plain(START + 20)], &db);
    assert!(
        fault(&db)
            .unwrap()
            .contains("2 events have gone unrecorded")
    );
    recorder.record(vec![plain(START + 30)], &db);
    let described = fault(&db).unwrap();
    assert!(described.contains("no room"), "{described}");
    assert!(described.contains("3 events have gone unrecorded"));

    refuse_writes(&db, false);
    recorder.record(vec![plain(START + 40)], &db);
    assert_eq!(fault(&db), None);
    let events = recorded(&db);
    assert_eq!(ids(&events), [START, START + 39, START + 40]);
    assert_eq!(events[1]["type"], GAP);
    assert_eq!(events[1]["skipped"], 3);
    assert_eq!(events[1]["timestamp"], events[2]["timestamp"]);
}

// spec: HIST#published-events
#[test]
fn an_event_that_cannot_be_masked_goes_unrecorded_and_leaves_a_gap() {
    let db = db();
    let mut recorder = Recorder::new(&db);
    let unreadable = |id| Entry {
        event: Err("cannot read the sensitive values".to_owned()),
        ..plain(id)
    };
    recorder.record(vec![plain(START), unreadable(START + 10)], &db);
    assert!(fault(&db).unwrap().contains("sensitive values"));

    recorder.record(
        vec![unreadable(START + 20), plain(START + 30), plain(START + 40)],
        &db,
    );
    assert_eq!(fault(&db), None);
    let events = recorded(&db);
    assert_eq!(ids(&events), [START, START + 29, START + 30, START + 40]);
    assert_eq!(events[1]["skipped"], 2);
}

// spec: HIST#published-events
#[test]
fn an_event_that_was_recorded_before_it_was_published_is_there_once() {
    let db = db();
    let mut recorder = Recorder::new(&db);
    recorder.record(vec![plain(START)], &db);
    recorder.lagged(1, &db);
    let event = plain(START + 10).event.unwrap();
    db.call(move |db| {
        let row = Row {
            event_id: START + 10,
            event,
        };
        row.insert(db)
    })
    .unwrap();

    let there = Entry {
        recorded: true,
        ..plain(START + 10)
    };
    recorder.record(vec![there, plain(START + 20)], &db);
    assert_eq!(fault(&db), None);
    let events = recorded(&db);
    assert_eq!(ids(&events), [START, START + 9, START + 10, START + 20]);
}

// spec: HIST#published-events
#[test]
fn falling_behind_the_feed_holds_the_fault_until_the_gap_is_marked() {
    let db = db();
    let mut recorder = Recorder::new(&db);
    recorder.record(vec![plain(START)], &db);
    recorder.lagged(7, &db);
    assert!(
        fault(&db)
            .unwrap()
            .contains("7 events have gone unrecorded")
    );
    recorder.record(vec![plain(START + 10)], &db);
    assert_eq!(fault(&db), None);
    assert_eq!(recorded(&db)[1]["skipped"], 7);
}

// spec: HIST#published-events
#[test]
fn a_gap_that_outlasts_the_daemon_is_marked_without_a_number() {
    let db = db();
    {
        let mut before = Recorder::new(&db);
        before.record(vec![plain(START)], &db);
        before.lagged(7, &db);
    }

    let mut after = Recorder::new(&db);
    after.record(vec![plain(START + 10)], &db);
    assert_eq!(fault(&db), None);
    let events = recorded(&db);
    assert_eq!(events.len(), 3);
    assert_eq!(events[1]["type"], GAP);
    assert_eq!(events[1].get("skipped").and_then(Value::as_u64), None);
}

fn history(entries: Vec<Entry>) -> DbHandle {
    let db = db();
    Recorder::new(&db).record(entries, &db);
    db
}

fn varied() -> DbHandle {
    let person = json!({ "kind": "web", "id": "u1", "display": "Ari" });
    history(vec![
        event(START, json!({ "app": "alpha", "actor": person })),
        event(
            START + 1000,
            json!({ "app": "beta", "type": "AppInstalled" }),
        ),
        event(START + 2000, json!({ "type": GAP, "skipped": 4 })),
        event(
            START + 3000,
            json!({ "app": "alpha", "type": "AppInstalled",
                    "actor": { "kind": "oi-key", "id": "u1" } }),
        ),
        event(
            START + 4000,
            json!({ "app": "beta", "actor": { "kind": "web" } }),
        ),
    ])
}

// spec: EVT#event-history
#[test]
fn a_listing_holds_events_that_meet_every_condition_and_every_gap() {
    let db = varied();
    let found = |filter| -> Vec<u64> {
        ids(&listed(&db, filter))
            .into_iter()
            .map(|id| id - START)
            .collect()
    };
    let types = |types: &[&str]| Some(types.iter().map(|t| (*t).to_owned()).collect());
    let actor = |kind: &str, id: &str| Some((kind.to_owned(), id.to_owned()));

    assert_eq!(found(Filter::default()), [4000, 3000, 2000, 1000, 0]);
    assert_eq!(
        found(Filter {
            app: Some("alpha".into()),
            ..Filter::default()
        }),
        [3000, 2000, 0]
    );
    assert_eq!(
        found(Filter {
            types: types(&["AppInstalled", "NoSuchType"]),
            ..Filter::default()
        }),
        [3000, 2000, 1000]
    );
    assert_eq!(
        found(Filter {
            types: types(&[GAP]),
            ..Filter::default()
        }),
        [2000]
    );
    assert_eq!(
        found(Filter {
            types: types(&[]),
            ..Filter::default()
        }),
        [2000]
    );
    assert_eq!(
        found(Filter {
            actor: actor("web", "u1"),
            ..Filter::default()
        }),
        [2000, 0]
    );
    assert_eq!(
        found(Filter {
            app: Some("alpha".into()),
            types: types(&["AppInstalled"]),
            actor: actor("web", "u1"),
            ..Filter::default()
        }),
        [2000]
    );
}

// spec: EVT#event-history
#[test]
fn a_listing_of_more_types_than_the_index_is_read_for_holds_the_same_events() {
    let db = varied();
    let mut types: Vec<String> = (0..MAX_TYPE_DRIVERS)
        .map(|n| format!("NoSuchType{n}"))
        .collect();
    types.push("AppInstalled".to_owned());
    assert!(types.len() > MAX_TYPE_DRIVERS);
    let found = ids(&listed(
        &db,
        Filter {
            types: Some(types),
            ..Filter::default()
        },
    ));
    // The gap is listed whatever the types named, as it is by the type index.
    assert_eq!(found, [START + 3000, START + 2000, START + 1000]);
}

// spec: EVT#event-history
#[test]
fn a_listing_starts_at_from_and_ends_before_to() {
    let db = varied();
    let found = |from: Option<u64>, to: Option<u64>| -> Vec<u64> {
        let at = |t: Option<u64>| t.map(|t| (START + t) as i64);
        let filter = Filter {
            from: at(from),
            to: at(to),
            ..Filter::default()
        };
        ids(&listed(&db, filter))
            .into_iter()
            .map(|id| id - START)
            .collect()
    };
    assert_eq!(found(Some(1000), None), [4000, 3000, 2000, 1000]);
    assert_eq!(found(None, Some(3000)), [2000, 1000, 0]);
    assert_eq!(found(Some(2000), Some(2001)), [2000]);
    assert!(found(Some(2001), Some(3000)).is_empty());
}

// spec: EVT#event-history
#[test]
fn a_gap_is_listed_with_the_event_it_comes_before() {
    let db = db();
    let mut recorder = Recorder::new(&db);
    recorder.lagged(2, &db);
    recorder.record(vec![plain(START)], &db);
    let from_then = Filter {
        from: Some(START as i64),
        ..Filter::default()
    };
    assert_eq!(ids(&listed(&db, from_then)), [START, START - 1]);
}

// spec: EVT#event-history
#[test]
fn a_listing_is_read_in_steps_that_miss_and_repeat_nothing() {
    let entries = (0..50)
        .map(|n| {
            let app = if n % 3 == 0 { "alpha" } else { "beta" };
            event(START + n * 10, json!({ "app": app }))
        })
        .collect();
    let db = history(entries);
    let expected: Vec<u64> = (0..50)
        .rev()
        .filter(|n| n % 3 == 0)
        .map(|n| START + n * 10)
        .collect();

    for (batch, want) in [(1, 9), (4, 9), (7, 3), (50, 1), (17, 17), (100, 100)] {
        let mut found = Vec::new();
        let mut before = None;
        loop {
            let filter = Filter {
                app: Some("alpha".into()),
                ..Filter::default()
            };
            let step = db
                .call(move |db| scan(db, &filter, before, batch, want))
                .unwrap();
            assert!(step.events.len() <= want.min(batch));
            found.extend(step.events.into_iter().map(|(id, _)| id));
            match step.next {
                Some(next) => before = Some(next),
                None => break,
            }
        }
        assert_eq!(found, expected, "in steps of {batch} for {want}");
    }
}

// spec: EVT#event-filters
#[test]
fn the_filters_are_each_app_and_each_whole_actor_once() {
    let named = |id: &str, display: &str| json!({ "kind": "web", "id": id, "display": display });
    let db = history(vec![
        event(
            START,
            json!({ "app": "beta", "actor": named("u2", "Old name") }),
        ),
        event(
            START + 10,
            json!({ "app": "alpha", "actor": named("u2", "New name") }),
        ),
        event(
            START + 20,
            json!({ "app": "beta", "actor": { "kind": "web", "id": "u2" } }),
        ),
        event(
            START + 30,
            json!({ "actor": { "kind": "oi-key", "id": "u2" } }),
        ),
        event(START + 40, json!({ "actor": { "kind": "web" } })),
        plain(START + 50),
    ]);
    assert_eq!(db.call(apps).unwrap(), ["alpha", "beta"]);
    let actor = |kind: &str, display: Option<&str>| RecordedActor {
        kind: kind.into(),
        id: "u2".into(),
        display: display.map(Into::into),
    };
    assert_eq!(
        db.call(actors).unwrap(),
        [actor("oi-key", None), actor("web", Some("New name"))]
    );
}

/// The ids left once a history of events `ages` seconds old is collected in
/// steps of `batch`.
fn left_of(ages: &[u64], retention: Retention, batch: usize) -> Vec<u64> {
    let now = jiff::Timestamp::now().as_microsecond() as u64;
    let db = history(
        ages.iter()
            .map(|age| plain(now - age * 1_000_000))
            .collect(),
    );
    // As the collector prunes: counted once, then taken from by each step.
    let mut excess = db.call(move |db| excess(db, retention)).unwrap();
    loop {
        let deleted = db
            .call(move |db| collect(db, retention.age, excess, batch))
            .unwrap();
        if deleted == 0 {
            break;
        }
        excess = excess.saturating_sub(deleted as i64);
    }
    ids(&recorded(&db))
        .into_iter()
        .map(|id| (now - id) / 1_000_000)
        .collect()
}

// spec: GC#retention
#[test]
fn collection_keeps_events_by_age_and_then_by_number() {
    let ages = [500, 400, 300, 200, 100];
    let keep = |secs, events| Retention {
        age: Duration::from_secs(secs),
        events,
    };
    for batch in [1, 2, 100] {
        assert_eq!(left_of(&ages, keep(1000, 10), batch), ages);
        assert_eq!(left_of(&ages, keep(250, 10), batch), [200, 100]);
        assert_eq!(left_of(&ages, keep(1000, 4), batch), [400, 300, 200, 100]);
        assert_eq!(left_of(&ages, keep(350, 1), batch), [100]);
        assert!(left_of(&ages, keep(1000, 0), batch).is_empty());
    }
}

// spec: EVT#event-objects
#[test]
fn the_last_identifier_is_the_greatest_recorded() {
    assert_eq!(db().call(last_id).unwrap(), 0);
    let db = history(vec![plain(START), plain(START + 7)]);
    assert_eq!(db.call(last_id).unwrap(), START + 7);
}
