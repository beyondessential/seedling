use std::time::{Duration, Instant};

use rusqlite::types::ValueRef;
use seedling_protocol::{
    error::ErrorCode,
    events::{EventReceiver, OiEvent},
    mesh::{IssuedInvite, JoinResult, MeshState, Node, Review, StatusResult},
};
use serde_json::json;

use crate::{
    oi::test_support::TestOi,
    runtime::mesh::{control::Standing, stub::TICKET},
};

use super::*;

/// Every method that waits on the mesh process.
const THROUGH_IT: [&str; 19] = [
    "/mesh/nodes/list",
    "/mesh/describe",
    "/mesh/names",
    "/mesh/nodes/addresses",
    "/mesh/invites/issue",
    "/mesh/invites/list",
    "/mesh/invites/cancel",
    "/mesh/join",
    "/mesh/removals/review",
    "/mesh/removals/add",
    "/mesh/removals/list",
    "/mesh/removals/dismiss",
    "/mesh/leave",
    "/mesh/secret/rotate",
    "/mesh/secret/end-former",
    "/mesh/identities/add",
    "/mesh/identities/make-primary",
    "/mesh/identities/give-up",
    "/mesh/discard",
];

fn code(refused: Result<Value, (String, String)>) -> String {
    refused.expect_err("a refusal").0
}

fn status(oi: &TestOi) -> StatusResult {
    serde_json::from_value(oi.call("/mesh/status", Value::Null).unwrap()).unwrap()
}

/// The next event named `kind`.
fn next(oi: &TestOi, events: &mut EventReceiver, kind: &str) -> (Value, OiEvent) {
    oi.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let event = events.recv().await.unwrap();
                let shown = serde_json::to_value(&event).unwrap();
                if matches!(event, OiEvent::Mesh(_)) && shown["type"] == kind {
                    return (shown, event);
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {kind}"))
    })
}

// spec: MSHM#refusals
// spec: MSHM#status
#[test]
fn without_a_mesh_process_only_the_status_is_answered() {
    let oi = TestOi::new();
    for method in THROUGH_IT {
        assert_eq!(code(oi.call(method, json!({}))), "mesh_unavailable");
    }
    let status = status(&oi);
    assert_eq!(status.state, MeshState::Unavailable);
    assert!(status.problem.is_some() && status.identities.is_none());
    assert_eq!(code(oi.call("/mesh/nothing", json!({}))), "not_found");
}

// spec: MSHM#refusals
// spec: MSHM#discarding-an-unreadable-node
#[test]
fn an_unreadable_node_can_only_be_discarded_or_replaced() {
    let oi = TestOi::with_mesh();
    assert_eq!(
        code(oi.call("/mesh/discard", json!({}))),
        "requirements_invalid"
    );
    oi.mesh_process.change(|so| {
        so.standing = Standing::Unreadable {
            file: "mesh.db".into(),
            problem: "it is damaged".into(),
        };
    });
    for method in THROUGH_IT.into_iter().filter(|m| *m != "/mesh/discard") {
        assert_eq!(code(oi.call(method, json!({}))), "mesh_unavailable");
    }
    let unreadable = status(&oi);
    assert_eq!(unreadable.state, MeshState::Unreadable);
    assert!(unreadable.problem.unwrap().contains("mesh.db"));
    oi.call("/mesh/discard", json!({})).unwrap();
    assert_eq!(status(&oi).state, MeshState::Running);
}

// spec: MSHM#refusals
// spec: MSHM#discarding-an-unreadable-node
#[test]
fn an_unusable_node_can_only_be_replaced() {
    let oi = TestOi::with_mesh();
    oi.mesh_process.change(|so| {
        so.standing = Standing::Unusable {
            problem: "a later version wrote it".into(),
        };
    });
    for method in THROUGH_IT {
        let expected = match method {
            "/mesh/discard" => "requirements_invalid",
            _ => "mesh_unavailable",
        };
        assert_eq!(code(oi.call(method, json!({}))), expected, "{method}");
    }
    let unusable = status(&oi);
    assert_eq!(unusable.state, MeshState::Unusable);
    assert!(unusable.problem.unwrap().contains("a later version"));
}

// spec: MSHM#refusals
#[test]
fn what_the_mesh_process_refuses_is_refused_as_it_says() {
    let oi = TestOi::with_mesh();
    for (method, params, expected) in [
        (
            "/mesh/invites/issue",
            json!({ "days": 31 }),
            ErrorCode::RequirementsInvalid,
        ),
        (
            "/mesh/removals/review",
            json!({ "node": "ab".repeat(32) }),
            ErrorCode::NotFound,
        ),
    ] {
        assert_eq!(json!(code(oi.call(method, params))), json!(expected));
    }
    oi.call("/mesh/join", json!({ "ticket": TICKET })).unwrap();
}

// spec: WIRE#control-requests
#[test]
fn a_request_without_the_params_its_method_takes_is_refused() {
    let oi = TestOi::with_mesh();
    let refused = code(oi.call("/mesh/invites/issue", Value::Null));
    assert_eq!(refused, "requirements_invalid");
    oi.call("/mesh/invites/issue", json!({})).unwrap();
}

// spec: MSHM#setting-the-description
// spec: MSHM#setting-the-names-the-host-announces
// spec: MSHM#setting-a-peers-addresses
#[test]
fn what_the_runtime_keeps_is_shown_once_set() {
    let oi = TestOi::with_mesh();
    let mut events = oi.state.event_tx.subscribe();
    oi.call("/mesh/describe", json!({ "description": "Clinic" }))
        .unwrap();
    let (_, described) = next(&oi, &mut events, "MeshDescriptionChanged");
    let OiEvent::Mesh(described) = described else {
        unreachable!("only the mesh's are looked for");
    };
    assert_eq!(described.actor.unwrap().id.as_deref(), Some("test-suite"));
    oi.call("/mesh/names", json!({ "names": ["clinic.example"] }))
        .unwrap();
    let shown = status(&oi);
    assert_eq!(shown.description.as_deref(), Some("Clinic"));
    assert_eq!(shown.names.unwrap(), ["clinic.example"]);

    oi.call("/mesh/join", json!({ "ticket": TICKET })).unwrap();
    let nodes = || -> Vec<Node> {
        serde_json::from_value(oi.call("/mesh/nodes/list", Value::Null).unwrap()).unwrap()
    };
    let peer = nodes()[0].node.clone();
    let given = json!({ "node": peer.mesh_name, "addresses": ["192.0.2.9"] });
    oi.call("/mesh/nodes/addresses", given).unwrap();
    assert_eq!(nodes()[0].addresses, ["192.0.2.9"]);
}

// spec: MSHM#removing-a-node
#[test]
fn a_node_is_removed_as_it_was_reviewed() {
    let oi = TestOi::with_mesh();
    oi.call("/mesh/join", json!({ "ticket": TICKET })).unwrap();
    let nodes = oi.call("/mesh/nodes/list", Value::Null).unwrap();
    let node = nodes[0]["node_id"].clone();
    let review = oi
        .call(
            "/mesh/removals/review",
            json!({ "node": node, "reason": "retired" }),
        )
        .unwrap();
    let review: Review = serde_json::from_value(review).unwrap();
    let mut stale = json!({ "node": node, "reason": "retired", "review": "another" });
    let refused = oi.call("/mesh/removals/add", stale.clone());
    assert_eq!(code(refused), "requirements_invalid");
    stale["review"] = json!(review.review);
    oi.call("/mesh/removals/add", stale).unwrap();
    let left = oi.call("/mesh/nodes/list", Value::Null).unwrap();
    assert!(
        left.as_array()
            .unwrap()
            .iter()
            .all(|n| n["node_id"] != node)
    );
}

// spec: MSHM#joining
// spec: EVT#mesh-events
#[test]
fn a_ticket_can_be_redeemed_with_no_operator_asking() {
    let oi = TestOi::with_mesh();
    let mut events = oi.state.event_tx.subscribe();
    let params = json!({ "ticket": TICKET });
    let joined = oi
        .block_on(oi.state.mesh.ask("/mesh/join", params, None))
        .unwrap();
    let joined: JoinResult = serde_json::from_value(joined).unwrap();
    let (shown, _) = next(&oi, &mut events, "MeshJoined");
    assert_eq!(shown["node_id"], joined.node.node_id);
    assert!(shown["actor"].is_null());
}

// spec: MSHM#events
#[test]
fn a_ticket_is_given_once_and_told_to_nobody_else() {
    let oi = TestOi::with_mesh();
    let mut events = oi.state.event_tx.subscribe();
    let issued = oi.call("/mesh/invites/issue", json!({})).unwrap();
    let issued: IssuedInvite = serde_json::from_value(issued).unwrap();
    assert!(issued.ticket.0.starts_with(TICKET));
    assert!(!format!("{issued:?}").contains(TICKET));
    let mut told = vec![next(&oi, &mut events, "MeshInviteIssued")];
    let ticket = json!({ "ticket": issued.ticket });
    oi.call("/mesh/join", ticket.clone()).unwrap();
    told.push(next(&oi, &mut events, "MeshJoined"));
    let again = oi.call("/mesh/join", ticket).unwrap();
    let invites = oi.call("/mesh/invites/list", Value::Null).unwrap();

    let kept = oi.state.db.call(everything_kept);
    assert!(
        kept.contains("MeshJoined"),
        "the event history is looked at"
    );
    for said in [again.to_string(), invites.to_string(), kept] {
        assert!(!said.contains(TICKET), "{said}");
    }
    for (shown, _) in told {
        assert!(!shown.to_string().contains(TICKET), "{shown}");
    }
}

/// Every value of every table of the database.
fn everything_kept(db: &crate::runtime::db::Db) -> String {
    let mut tables = db
        .conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap();
    let tables: Vec<String> = tables
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut kept = String::new();
    for table in tables {
        let mut rows = db
            .conn
            .prepare(&format!("SELECT * FROM \"{table}\""))
            .unwrap();
        let columns = rows.column_count();
        let mut rows = rows.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for column in 0..columns {
                if let ValueRef::Text(held) | ValueRef::Blob(held) = row.get_ref(column).unwrap() {
                    kept.push_str(&String::from_utf8_lossy(held));
                    kept.push('\n');
                }
            }
        }
    }
    kept
}

// spec: MSHM#replacing-the-mesh-process
#[test]
fn the_mesh_process_is_replaced_with_the_installed_one() {
    let oi = TestOi::with_mesh();
    oi.mesh_process.change(|so| so.installed.0 = "9.9.9".into());
    let before = Instant::now();
    let replaced = oi.call("/mesh/process/replace", Value::Null).unwrap();
    assert_eq!(replaced, json!({ "version": "9.9.9" }));
    assert!(before.elapsed() < Duration::from_secs(30));
}
