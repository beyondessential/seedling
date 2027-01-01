use std::time::{Duration, Instant};

use rusqlite::types::ValueRef;
use seedling_protocol::{
    error::ErrorCode,
    events::{EventReceiver, OiEvent},
    mesh::{
        IssuedInvite, JoinResult, MeshState, Node, NodesResult, PathUse, RelaySettings,
        RelayedPair, Review, StatusResult,
    },
};
use serde_json::json;

use crate::{
    oi::test_support::TestOi,
    runtime::mesh::{control::Standing, stub::TICKET},
};

use super::*;

const LOG: &str = "/mesh/connections/list";

/// Every method that waits on the mesh process.
const THROUGH_IT: [&str; 28] = [
    "/mesh/nodes/list",
    "/mesh/describe",
    "/mesh/names",
    "/mesh/nodes/addresses",
    "/mesh/relaying/set",
    "/mesh/relaying/list",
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
    "/mesh/services/list",
    "/mesh/services/expose",
    "/mesh/services/change",
    "/mesh/services/unexpose",
    "/mesh/services/offered",
    "/mesh/services/find",
    LOG,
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
    // The log is no part of what cannot be read.
    oi.call(LOG, json!({})).unwrap();
    for method in THROUGH_IT {
        if method != "/mesh/discard" && method != LOG {
            assert_eq!(code(oi.call(method, json!({}))), "mesh_unavailable");
        }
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
    oi.call(LOG, json!({})).unwrap();
    for method in THROUGH_IT.into_iter().filter(|method| *method != LOG) {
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
        let listed = oi.call("/mesh/nodes/list", Value::Null).unwrap();
        serde_json::from_value::<NodesResult>(listed).unwrap().nodes
    };
    let peer = nodes()[0].node.clone();
    let given = json!({ "node": peer.mesh_name, "addresses": ["192.0.2.9"] });
    oi.call("/mesh/nodes/addresses", given).unwrap();
    assert_eq!(nodes()[0].addresses, ["192.0.2.9"]);
}

// spec: MSHM#setting-how-the-host-relays
// spec: EVT#mesh-events
// spec: MPRC#direction
#[test]
fn how_the_host_relays_is_set_a_member_at_a_time() {
    let oi = TestOi::with_mesh();
    let mut events = oi.state.event_tx.subscribe();
    let held = || status(&oi).relaying.unwrap().settings;
    let relays = |enabled, limit| RelaySettings { enabled, limit };
    assert_eq!(held(), relays(true, None), "as a host does at first");
    for (given, after) in [
        (
            json!({ "limit": 10_000_000 }),
            relays(true, Some(10_000_000)),
        ),
        (json!({ "enabled": false }), relays(false, Some(10_000_000))),
        (json!({ "enabled": true }), relays(true, Some(10_000_000))),
        (json!({ "limit": null }), relays(true, None)),
        (
            json!({ "enabled": false, "limit": 1 }),
            relays(false, Some(1)),
        ),
    ] {
        let result = oi.call("/mesh/relaying/set", given).unwrap();
        assert_eq!(result, json!({}));
        assert_eq!(held(), after);
        assert_eq!(told(&oi).relaying, after);
        let (shown, event) = next(&oi, &mut events, "MeshRelayingChanged");
        assert_eq!(shown["enabled"], after.enabled);
        // It's there though it is null.
        assert_eq!(shown.get("limit"), Some(&json!(after.limit)));
        let OiEvent::Mesh(event) = event else {
            unreachable!("only the mesh's are looked for");
        };
        assert_eq!(event.actor.unwrap().id.as_deref(), Some("test-suite"));
    }
    for wrong in [
        json!({}),
        Value::Null,
        json!({ "limit": 0 }),
        json!({ "limit": -5 }),
        json!({ "enabled": true, "limit": 0 }),
        json!({ "enabled": null }),
    ] {
        let refused = code(oi.call("/mesh/relaying/set", wrong));
        assert_eq!(refused, "requirements_invalid");
    }
    assert_eq!(held(), relays(false, Some(1)));

    // A mesh process that takes the place of another is told it again.
    oi.call("/mesh/process/replace", Value::Null).unwrap();
    assert_eq!(held(), relays(false, Some(1)));
}

// spec: MSHM#listing-what-is-relayed
#[test]
fn what_is_relayed_is_listed_while_the_host_relays() {
    let oi = TestOi::with_mesh();
    let pairs = || -> Vec<RelayedPair> {
        serde_json::from_value(oi.call("/mesh/relaying/list", Value::Null).unwrap()).unwrap()
    };
    assert!(pairs().is_empty());
    oi.call("/mesh/join", json!({ "ticket": TICKET })).unwrap();
    let relayed = pairs();
    let uses: Vec<_> = relayed.iter().map(|pair| pair.usage).collect();
    assert_eq!(uses, [PathUse::InUse, PathUse::Backup]);
    let rate = status(&oi).relaying.unwrap().rate;
    assert_eq!(rate, relayed.iter().map(|pair| pair.rate).sum::<u64>());
    oi.call("/mesh/relaying/set", json!({ "enabled": false }))
        .unwrap();
    assert!(pairs().is_empty());
}

// spec: MSHM#removing-a-node
#[test]
fn a_node_is_removed_as_it_was_reviewed() {
    let oi = TestOi::with_mesh();
    oi.call("/mesh/join", json!({ "ticket": TICKET })).unwrap();
    let nodes = oi.call("/mesh/nodes/list", Value::Null).unwrap();
    let node = nodes["nodes"][0]["node_id"].clone();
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
        left["nodes"]
            .as_array()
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

const SHOP: &str = r#"
    let web = app.service("web").exported().http(80);
    app.service("inner").http(81);
    app.deployment("web")
        .image("docker.io/library/nginx:1.29")
        .http(80, web.route("/"));
"#;

/// A host with an app and a site service, in a mesh with a few others, and the
/// first of those.
fn in_a_mesh() -> (TestOi, Node) {
    let oi = TestOi::with_mesh();
    oi.call("/apps/create", json!({ "app": "shop", "script": SHOP }))
        .unwrap();
    let endpoint = json!({
        "service_port": 80, "protocol": "tcp", "remote_host": "192.0.2.4", "remote_port": 8080,
    });
    let site = json!({ "name": "files", "endpoints": [endpoint] });
    oi.call("/services/site/create", site).unwrap();
    oi.call("/mesh/join", json!({ "ticket": TICKET })).unwrap();
    let nodes = oi.call("/mesh/nodes/list", Value::Null).unwrap();
    let listed: NodesResult = serde_json::from_value(nodes).unwrap();
    (oi, listed.nodes[0].clone())
}

fn message(refused: Result<Value, (String, String)>) -> String {
    let (code, message) = refused.expect_err("a refusal");
    assert_eq!(code, "requirements_invalid", "{message}");
    message
}

/// What the mesh process goes by.
fn told(oi: &TestOi) -> crate::runtime::mesh::control::Told {
    oi.mesh_process.now().told.unwrap()
}

// spec: MSHM#exposing-a-service
// spec: MSHM#listing-exposed-services
// spec: EVT#mesh-events
#[test]
fn an_exposed_service_is_in_force_once_it_is_answered() {
    let (oi, peer) = in_a_mesh();
    let mut events = oi.state.event_tx.subscribe();
    let params = json!({
        "name": "shop", "port": 8080, "protocol": "tcp", "tags": ["web"],
        "target": { "kind": "app", "app": "shop", "service": "web" }, "target_port": 80,
        "nodes": [peer.node.mesh_name],
    });
    oi.call("/mesh/services/expose", params.clone()).unwrap();

    let services = told(&oi).services;
    let [service] = &services[..] else {
        panic!("{services:?}");
    };
    assert_eq!(service.nodes, std::slice::from_ref(&peer.node.node_id));
    assert!(service.compression && !service.outside);
    assert_eq!(service.to.len(), 1);
    assert_eq!(service.to[0].port(), 80);

    let (shown, _) = next(&oi, &mut events, "MeshServiceExposed");
    assert_eq!(shown["nodes"], json!([peer.node.node_id]));
    assert_eq!(shown["actor"]["id"], "test-suite");

    let listed = oi.call("/mesh/services/list", Value::Null).unwrap();
    assert_eq!(listed[0]["nodes"][0]["node_id"], peer.node.node_id);
    assert_eq!(listed[0]["compression"], true);
    assert_eq!(listed[0]["target_missing"], false);
    message(oi.call("/mesh/services/expose", params));
}

// spec: MSHM#exposing-a-service
// spec: IDN#reserved-names
#[test]
fn a_service_that_cannot_be_exposed_leaves_nothing_behind() {
    let (oi, peer) = in_a_mesh();
    let own = status(&oi).identities.unwrap()[0].node_id.clone();
    for (change, says) in [
        (json!({ "name": "seedling-shop" }), "seedling-"),
        (json!({ "port": 0 }), "port"),
        (json!({ "nodes": [own] }), "this server itself"),
        (json!({ "nodes": ["nobody"] }), "nobody"),
        (
            json!({ "access": "all", "nodes": [peer.node.node_id] }),
            "nodes",
        ),
        (
            json!({ "target": { "kind": "app", "app": "shop", "service": "inner" } }),
            "does not export",
        ),
        (
            json!({ "target": { "kind": "app", "app": "gone", "service": "web" } }),
            "no app gone",
        ),
        (json!({ "target_port": 81 }), "port 81"),
        (json!({ "protocol": "udp" }), "udp"),
        (
            json!({ "target": { "kind": "site", "name": "gone" } }),
            "no site service gone",
        ),
    ] {
        let mut params = json!({
            "name": "shop", "port": 80, "protocol": "tcp",
            "target": { "kind": "app", "app": "shop", "service": "web" },
        });
        let change = change.as_object().unwrap().clone();
        params.as_object_mut().unwrap().extend(change);
        let refused = message(oi.call("/mesh/services/expose", params));
        assert!(refused.contains(says), "{says}: {refused}");
    }
    assert_eq!(
        oi.call("/mesh/services/list", Value::Null).unwrap(),
        json!([])
    );
    assert!(told(&oi).services.is_empty());
}

// spec: MSHM#changing-an-exposed-service
// spec: MSHM#stopping-exposing-a-service
#[test]
fn an_exposed_service_is_changed_in_what_is_given_and_then_stopped() {
    let (oi, peer) = in_a_mesh();
    let nodes = json!([peer.node.node_id]);
    let expose = json!({
        "name": "tamanu-sync", "port": 8080, "protocol": "tcp", "nodes": nodes,
        "target": { "kind": "site", "name": "files" }, "target_port": 80,
    });
    oi.call("/mesh/services/expose", expose).unwrap();
    let change = |mut params: Value| {
        params["name"] = "tamanu-sync".into();
        oi.call("/mesh/services/change", params)
    };
    let listed = || oi.call("/mesh/services/list", Value::Null).unwrap()[0].clone();
    let mut events = oi.state.event_tx.subscribe();

    change(json!({ "compression": false })).unwrap();
    assert_eq!(listed()["compression"], false);
    assert_eq!(listed()["nodes"][0]["node_id"], peer.node.node_id);
    next(&oi, &mut events, "MeshServiceChanged");
    message(change(json!({ "nodes": nodes })));
    // One that the mesh no longer has keeps the access it was given.
    oi.mesh_process.change(|so| so.forget(&peer.node.node_id));
    change(json!({ "access": "nodes", "nodes": nodes, "tags": ["sync"] })).unwrap();
    change(json!({ "access": "hosts" })).unwrap();
    assert_eq!(listed()["nodes"], json!([]));
    assert_eq!(listed()["tags"], json!(["sync"]));
    message(change(json!({ "access": "nodes", "nodes": nodes })));
    assert_eq!(
        code(oi.call("/mesh/services/change", json!({ "name": "gone" }))),
        "not_found"
    );

    // spec: SVCM#site-service-deletion
    let site = json!({ "name": "files" });
    let refused = message(oi.call("/services/site/delete", site.clone()));
    assert!(refused.contains("tamanu-sync"), "{refused}");

    oi.mesh_process.change(|so| so.connect_in("tamanu-sync"));
    let stop = json!({ "name": "tamanu-sync" });
    let stopped = oi.call("/mesh/services/unexpose", stop.clone()).unwrap();
    assert_eq!(stopped, json!({ "closed": 1 }));
    assert!(told(&oi).services.is_empty());
    next(&oi, &mut events, "MeshServiceUnexposed");
    assert_eq!(code(oi.call("/mesh/services/unexpose", stop)), "not_found");
    oi.call("/services/site/delete", site).unwrap();
}

// spec: MJN#leaving
#[test]
fn a_host_that_leaves_its_mesh_exposes_nothing() {
    let (oi, _) = in_a_mesh();
    let expose = json!({
        "name": "files", "port": 80, "protocol": "tcp", "access": "hosts",
        "target": { "kind": "site", "name": "files" },
    });
    oi.call("/mesh/services/expose", expose).unwrap();
    let mut events = oi.state.event_tx.subscribe();
    oi.call("/mesh/leave", Value::Null).unwrap();
    let (gone, _) = next(&oi, &mut events, "MeshServiceUnexposed");
    assert_eq!(gone["name"], "files");
    next(&oi, &mut events, "MeshLeft");
    assert_eq!(
        oi.call("/mesh/services/list", Value::Null).unwrap(),
        json!([])
    );
}

// spec: SVCM#endpoint-objects
// spec: SITE#mesh-endpoints
#[test]
fn a_link_is_kept_with_the_node_it_goes_to() {
    let (oi, peer) = in_a_mesh();
    let own = status(&oi).identities.unwrap()[0].mesh_name.clone();
    let link = |host: &str, protocol: &str| {
        json!({
            "name": "files", "service_port": 81, "protocol": protocol,
            "remote_host": host, "remote_port": 8080,
        })
    };
    let add = |params| oi.call("/services/site/endpoint/add", params);
    for (host, protocol, says) in [
        (
            "babab-babab-babab-babab.mesh.internal",
            "tcp",
            "no such node",
        ),
        (own.as_str(), "tcp", "this server itself"),
        (peer.node.mesh_name.as_str(), "http", "protocol"),
        ("fd6d:6573:6800::7", "tcp", "mesh address"),
    ] {
        let refused = message(add(link(host, protocol)));
        assert!(refused.contains(says), "{says}: {refused}");
    }
    add(link(&peer.node.mesh_name, "tcp")).unwrap();
    message(add(link(&peer.node.mesh_name, "tcp")));
    let listed = oi.call("/services/site/list", Value::Null).unwrap();
    let endpoints = &listed[0]["endpoints"];
    assert!(endpoints[0].get("node_id").is_none());
    assert_eq!(endpoints[1]["node_id"], peer.node.node_id);

    // spec: MSVC#exposed-services
    let expose = json!({
        "name": "files", "port": 80, "protocol": "tcp", "access": "hosts",
        "target": { "kind": "site", "name": "files" },
    });
    message(oi.call("/mesh/services/expose", expose.clone()));
    let link = link(&peer.node.mesh_name, "tcp");
    oi.call("/services/site/endpoint/remove", link.clone())
        .unwrap();
    oi.call("/mesh/services/expose", expose).unwrap();
    message(oi.call("/services/site/endpoint/add", link));

    // spec: SVCM#site-service-creation
    let mut endpoint = json!({
        "service_port": 81, "protocol": "udp", "remote_port": 53,
        "remote_host": peer.node.mesh_name,
    });
    let create = json!({ "name": "far", "endpoints": [endpoint.clone()] });
    oi.call("/services/site/create", create).unwrap();
    let listed = oi.call("/services/site/list", Value::Null).unwrap();
    assert_eq!(
        listed[0]["endpoints"][0]["node_id"], peer.node.node_id,
        "{listed}"
    );
    endpoint["remote_host"] = own.into();
    let create = json!({ "name": "near", "endpoints": [endpoint] });
    message(oi.call("/services/site/create", create));
}

// spec: SVCM#endpoint-objects
#[test]
fn a_link_waits_for_a_mesh_process_and_nothing_else_does() {
    let oi = TestOi::new();
    let site = |name: &str, host: &str| {
        let endpoint = json!({
            "service_port": 80, "protocol": "tcp", "remote_host": host, "remote_port": 8080,
        });
        json!({ "name": name, "endpoints": [endpoint] })
    };
    let far = site("far", "babab-babab-babab-babab.mesh.internal");
    let refused = oi.call("/services/site/create", far);
    assert_eq!(code(refused), "mesh_unavailable");
    oi.call("/services/site/create", site("near", "files.example"))
        .unwrap();
}
