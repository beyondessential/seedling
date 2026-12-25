use serde_json::{Value, json};

use crate::{
    oi::{handler::events::MAX_LIMIT, test_support::TestOi},
    runtime::event_history::{GAP, SCAN_BATCH},
};

const START: i64 = 1_700_000_000_000_000;

/// Put `events` in the history, a second apart, the first with id [`START`].
fn seed(oi: &TestOi, events: Vec<Value>) {
    oi.state
        .db
        .call(move |db| {
            let tx = db.conn.unchecked_transaction()?;
            for (n, mut event) in events.into_iter().enumerate() {
                let id = START + n as i64 * 1_000_000;
                let at = jiff::Timestamp::from_microsecond(id).unwrap();
                event["event_id"] = id.into();
                event["timestamp"] = at.to_string().into();
                let text = |v: &Value| v.as_str().map(str::to_owned);
                db.conn.execute(
                    "INSERT INTO event_history
                         (event_id, occurred_at, type, app,
                          actor_kind, actor_id, actor_display, event)
                     VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    rusqlite::params![
                        id,
                        text(&event["type"]),
                        text(&event["app"]),
                        text(&event["actor"]["kind"]),
                        text(&event["actor"]["id"]),
                        text(&event["actor"]["display"]),
                        event.to_string(),
                    ],
                )?;
            }
            tx.commit()
        })
        .unwrap();
}

/// Which of the seeded events a listing gives, by their place in the seed, and
/// whether there are more.
fn places(oi: &TestOi, params: Value) -> (Vec<i64>, bool) {
    let page = oi.call("/events/list", params).expect("listed");
    let places = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["event_id"].as_i64().unwrap() - START) / 1_000_000)
        .collect();
    (places, page["more"].as_bool().unwrap())
}

fn filed(description: &str) -> Value {
    json!({ "type": "FaultFiled", "app": "alpha", "description": description })
}

// spec: EVT#event-history
#[test]
fn a_page_holds_the_latest_events_and_says_whether_there_are_more() {
    let oi = TestOi::new();
    assert_eq!(places(&oi, json!({})), (vec![], false));
    seed(&oi, (0..5).map(|n| filed(&n.to_string())).collect());
    assert_eq!(places(&oi, json!({})), (vec![4, 3, 2, 1, 0], false));
    assert_eq!(
        places(&oi, json!({ "limit": 5 })),
        (vec![4, 3, 2, 1, 0], false)
    );
    assert_eq!(places(&oi, json!({ "limit": 2 })), (vec![4, 3], true));
    assert_eq!(places(&oi, json!({ "limit": 0 })), (vec![4], true));
    let before = START + 3 * 1_000_000;
    assert_eq!(
        places(&oi, json!({ "limit": 3, "before": before })),
        (vec![2, 1, 0], false)
    );
}

// spec: EVT#event-history
#[test]
fn a_limit_over_the_most_is_taken_as_the_most() {
    let oi = TestOi::new();
    seed(
        &oi,
        (0..=MAX_LIMIT).map(|n| filed(&n.to_string())).collect(),
    );
    let (found, more) = places(&oi, json!({ "limit": MAX_LIMIT + 50 }));
    assert_eq!(found.len() as i64, MAX_LIMIT);
    assert!(more);
    assert_eq!(places(&oi, json!({})).0.len(), 100);
}

// spec: EVT#event-history
#[test]
fn text_is_found_at_any_depth_whatever_its_case_with_every_gap() {
    let oi = TestOi::new();
    seed(
        &oi,
        vec![
            filed("The Volume is full"),
            filed("something else"),
            json!({ "type": GAP, "skipped": 2 }),
            json!({ "type": "BackupEnded", "steps": [{ "of": { "name": "VOLUME-1" } }] }),
            json!({ "type": "BackupEnded", "volume": 1 }),
        ],
    );
    assert_eq!(
        places(&oi, json!({ "text": "volume" })),
        (vec![3, 2, 0], false)
    );
    assert_eq!(places(&oi, json!({ "text": "" })).0.len(), 5);
    assert_eq!(
        places(&oi, json!({ "text": "volume", "types": ["FaultFiled"] })),
        (vec![2, 0], false)
    );
}

// spec: EVT#event-history
#[test]
fn text_is_looked_for_past_the_first_step() {
    let oi = TestOi::new();
    let mut events = vec![filed("needle"), filed("needle")];
    events.extend((0..SCAN_BATCH + 10).map(|_| filed("hay")));
    seed(&oi, events);
    assert_eq!(
        places(&oi, json!({ "text": "needle" })),
        (vec![1, 0], false)
    );
    assert_eq!(
        places(&oi, json!({ "text": "needle", "limit": 1 })),
        (vec![1], true)
    );
}

// spec: EVT#event-history
// spec: SEC#responses-and-events
#[test]
fn a_sensitive_value_is_neither_shown_nor_found() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "alpha", "script": crate::oi::test_support::PARAMS_SCRIPT }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "alpha", "params": { "api-key": "hunter2-hunter2" } }),
    )
    .unwrap();
    // As one recorded before the value became sensitive.
    seed(&oi, vec![filed("refused hunter2-hunter2 at the door")]);

    assert_eq!(places(&oi, json!({ "text": "at the door" })).0, [0]);
    assert_eq!(places(&oi, json!({ "text": "hunter2" })).0, [] as [i64; 0]);
    let page = oi.call("/events/list", json!({})).unwrap();
    assert!(!page.to_string().contains("hunter2"));
}

// spec: EVT#event-history
#[test]
fn an_event_whose_app_cannot_be_read_is_left_out_of_a_page_it_still_gives() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "alpha", "script": crate::oi::test_support::PARAMS_SCRIPT }),
    )
    .unwrap();
    seed(
        &oi,
        vec![
            filed("the door is ajar"),
            json!({ "type": "FaultFiled", "app": "beta", "description": "the gate is ajar" }),
        ],
    );
    // As an app whose sensitive values cannot be read: alpha's are stored.
    oi.state
        .db
        .call(|db| db.conn.execute_batch("DROP TABLE params"))
        .unwrap();

    assert_eq!(places(&oi, json!({})).0, [1]);
}

// spec: EVT#event-history
#[test]
fn conditions_that_cannot_be_read_are_refused() {
    let oi = TestOi::new();
    for params in [
        json!({ "from": "yesterday" }),
        json!({ "to": 12 }),
        json!({ "actor": { "kind": "web" } }),
        json!({ "actor": { "id": "u1" } }),
    ] {
        let (code, _) = oi.call("/events/list", params.clone()).unwrap_err();
        assert_eq!(code, "requirements_invalid", "{params}");
    }
}

// spec: EVT#event-history
#[test]
fn an_app_and_a_type_nobody_knows_are_accepted() {
    let oi = TestOi::new();
    seed(&oi, vec![json!({ "type": "Later", "app": "gone" })]);
    assert_eq!(places(&oi, json!({ "app": "gone" })).0, [0]);
    assert_eq!(places(&oi, json!({ "types": ["Later"] })).0, [0]);
    assert_eq!(places(&oi, json!({ "types": ["Never"] })).0, [] as [i64; 0]);
}

// spec: EVT#event-filters
#[test]
fn the_filters_name_the_apps_and_actors_of_the_history() {
    let oi = TestOi::new();
    assert_eq!(
        oi.call("/events/filters", json!({})).unwrap(),
        json!({ "apps": [], "actors": [] })
    );
    seed(
        &oi,
        vec![json!({ "type": "AppInstalled", "app": "alpha",
                     "actor": { "kind": "web", "id": "u1", "display": "Ari" } })],
    );
    assert_eq!(
        oi.call("/events/filters", json!({})).unwrap(),
        json!({ "apps": ["alpha"],
                "actors": [{ "kind": "web", "id": "u1", "display": "Ari" }] })
    );
}
