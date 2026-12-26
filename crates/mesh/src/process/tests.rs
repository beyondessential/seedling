use std::net::{IpAddr, UdpSocket};

use grove::node::JoinError;
use seedling_core::runtime::{
    mesh::control::{Happened, Request, Standing, TELL, Taken, WATCH, WatchParams, Watched},
    secrets::key_file::{KeyStoreProbe, KeyStoreProvider},
};
use seedling_protocol::{
    actor::Actor,
    error::{ErrorCode, OiError},
    mesh,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;

struct NoKeyStore;

impl KeyStoreProvider for NoKeyStore {
    fn opt_out(&self) -> &'static str {
        "--unsealed"
    }

    fn probe(&self) -> KeyStoreProbe {
        KeyStoreProbe::Absent
    }
}

/// An address of this machine that can go in a ticket, or nothing on a machine
/// with no network. Nothing is sent to find it.
fn own_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    grove::address::can_be_announced(ip).then_some(ip)
}

struct Host {
    process: Arc<Process>,
    directory: TempDir,
    port: u16,
}

impl Host {
    async fn new() -> Self {
        let host = Self::untold().await;
        host.tell(json!({"sealed": false, "begun": false})).await;
        host
    }

    async fn untold() -> Self {
        let directory = TempDir::new().unwrap();
        // Free a moment ago, and taken by nothing else that runs here.
        let port = UdpSocket::bind("[::]:0").unwrap().local_addr().unwrap();
        let held = Held::default();
        let (_, held) = watch::channel(Some(held));
        let process = Process::new(
            Directory::new(directory.path().join("mesh"), Box::new(NoKeyStore)).unwrap(),
            Port::new(port.port()),
            held,
            watch::Sender::default(),
        );
        tokio::spawn(process.clone().run());
        Self {
            process,
            directory,
            port: port.port(),
        }
    }

    async fn try_to<T: DeserializeOwned>(&self, method: &str, params: Value) -> Result<T, OiError> {
        let request = Request {
            method: method.into(),
            actor: Some(operator()),
            params,
        };
        let answer = self.process.clone().answer(request).await?;
        Ok(serde_json::from_value(answer).unwrap())
    }

    async fn ask<T: DeserializeOwned>(&self, method: &str, params: Value) -> T {
        let answer = self.try_to(method, params).await;
        answer.unwrap_or_else(|error| panic!("{method}: {error:?}"))
    }

    async fn refuses(&self, method: &str, params: Value) -> ErrorCode {
        self.try_to::<Value>(method, params).await.unwrap_err().code
    }

    async fn tell(&self, told: Value) {
        self.ask::<Value>(TELL, told).await;
    }

    async fn status(&self) -> mesh::StatusResult {
        self.ask("/mesh/status", Value::Null).await
    }

    async fn id(&self) -> String {
        self.status().await.identities.unwrap()[0].node_id.clone()
    }

    async fn nodes(&self) -> Vec<mesh::Node> {
        self.ask("/mesh/nodes/list", Value::Null).await
    }

    async fn ticket(&self, ip: IpAddr, node_type: &str) -> String {
        let place = SocketAddr::new(ip, self.port).to_string();
        let issued: mesh::IssuedInvite = self
            .ask(
                "/mesh/invites/issue",
                json!({"addresses": [place], "node_type": node_type}),
            )
            .await;
        issued.ticket
    }

    async fn join(&self, ticket: &str) -> mesh::JoinResult {
        self.ask("/mesh/join", json!({"ticket": ticket})).await
    }

    async fn watched(&self) -> Watched {
        self.ask(WATCH, Value::Null).await
    }

    async fn happened(&self) -> Vec<Happened> {
        let reports = self.watched().await.reports;
        reports.into_iter().map(|report| report.what).collect()
    }

    async fn until(&self, what: &str, is_so: impl AsyncFn(&Self) -> bool) {
        let waited = async {
            while !is_so(self).await {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(20), waited).await;
        waited.unwrap_or_else(|_| panic!("it never came to be that {what}"));
    }
}

fn operator() -> Actor {
    Actor {
        kind: Some("ctl".into()),
        id: Some("someone".into()),
        ..Actor::default()
    }
}

// spec: MPRC#unreadable-state
#[tokio::test]
async fn a_mesh_is_begun_only_where_none_was() {
    let host = Host::untold().await;
    assert_eq!(host.watched().await.standing, Standing::Waiting);
    let unavailable = ErrorCode::MeshUnavailable;
    assert_eq!(
        host.refuses("/mesh/nodes/list", Value::Null).await,
        unavailable
    );

    host.tell(json!({"sealed": false, "begun": true})).await;
    let Standing::Unreadable { file, .. } = host.watched().await.standing else {
        panic!("took the loss of its state for a first start");
    };
    assert_eq!(file, "mesh.db");
    let status = host.status().await;
    assert_eq!(status.state, mesh::MeshState::Unreadable);
    assert!(status.problem.unwrap().contains("mesh.db"));
    assert_eq!(host.refuses("/mesh/leave", Value::Null).await, unavailable);
    assert!(!host.process.port.is_open());

    // spec: MSHM#discarding-an-unreadable-node
    host.ask::<Value>("/mesh/discard", Value::Null).await;
    assert_eq!(host.status().await.alone, Some(true));
    let reports = host.watched().await.reports;
    assert!(matches!(
        &reports[0].what,
        Happened::Left {
            previous_mesh_id: None,
            ..
        }
    ));
    assert_eq!(reports[0].actor, Some(operator()));
    let invalid = ErrorCode::RequirementsInvalid;
    assert_eq!(host.refuses("/mesh/discard", Value::Null).await, invalid);
}

// spec: MJN#meshes-of-one
#[tokio::test]
async fn a_host_alone_listens_only_while_it_has_an_invite_out() {
    let host = Host::new().await;
    assert!(!host.process.port.is_open());
    let ticket = json!({"addresses": ["192.0.2.7"]});
    let issued: mesh::IssuedInvite = host.ask("/mesh/invites/issue", ticket).await;
    assert!(issued.may_move && host.process.port.is_open());
    let listed: Vec<mesh::Invite> = host.ask("/mesh/invites/list", Value::Null).await;
    assert_eq!(listed, std::slice::from_ref(&issued.invite));

    let cancel = json!({"invite_id": issued.invite.invite_id});
    host.ask::<Value>("/mesh/invites/cancel", cancel.clone())
        .await;
    host.until("the port is closed", async |host| {
        !host.process.port.is_open()
    })
    .await;
    assert_eq!(
        host.refuses("/mesh/invites/cancel", cancel).await,
        ErrorCode::NotFound
    );
    assert!(matches!(
        &host.happened().await[..],
        [
            Happened::InviteIssued { .. },
            Happened::InviteCancelled { .. }
        ]
    ));
}

// spec: MSHM#shared-forms
// spec: MSHM#issuing-an-invite
#[tokio::test]
async fn what_makes_no_sense_is_refused() {
    let host = Host::new().await;
    let own = host.id().await;
    let place = json!(["192.0.2.7"]);
    for (method, params) in [
        (
            "/mesh/invites/issue",
            json!({"addresses": place, "days": 0}),
        ),
        (
            "/mesh/invites/issue",
            json!({"addresses": place, "days": 31}),
        ),
        (
            "/mesh/invites/issue",
            json!({"addresses": place, "node_type": "device_member"}),
        ),
        ("/mesh/invites/issue", json!({})),
        ("/mesh/invites/issue", json!({"addresses": ["127.0.0.1"]})),
        ("/mesh/describe", json!({"description": ""})),
        ("/mesh/describe", json!({"description": "a\nb"})),
        ("/mesh/names", json!({"names": ["192.0.2.7"]})),
        (
            "/mesh/names",
            json!({"names": (0..9).map(|n| format!("n{n}.example")).collect::<Vec<_>>()}),
        ),
        (
            "/mesh/nodes/addresses",
            json!({"node": own, "addresses": []}),
        ),
        (
            "/mesh/nodes/addresses",
            json!({"node": "nonsense", "addresses": []}),
        ),
        (
            "/mesh/join",
            json!({"ticket": "seedling-ticket-1.nonsense"}),
        ),
        ("/mesh/join", json!({"ticket": "", "admit_as": "nonsense"})),
        ("/mesh/join", json!("nonsense")),
        ("/mesh/identities/add", json!("nonsense")),
        ("/mesh/distrust/review", json!({})),
        ("/mesh/distrust/review", json!({"node": own})),
        (
            "/mesh/statements/dismiss",
            json!({"statement_id": "nonsense"}),
        ),
        ("/mesh/secret/end-former", json!({})),
        (
            "/mesh/identities/add",
            json!({"ticket": "seedling-ticket-1.nonsense"}),
        ),
        ("/mesh/identities/give-up", json!({"node_id": own})),
        ("/mesh/leave", json!({})),
        ("/mesh/discard", json!({})),
    ] {
        let refused = host.try_to::<Value>(method, params.clone()).await;
        let refused = refused.expect_err(&format!("{method} took {params}"));
        assert_eq!(
            refused.code,
            ErrorCode::RequirementsInvalid,
            "{method} {params}: {refused:?}"
        );
        let takes_ticket = ["/mesh/join", "/mesh/identities/add"].contains(&method);
        assert!(!takes_ticket || !refused.message.contains("nonsense"));
    }
    let unknown = "ab".repeat(32);
    for (method, params) in [
        (
            "/mesh/nodes/addresses",
            json!({"node": unknown, "addresses": []}),
        ),
        ("/mesh/distrust/review", json!({"node": unknown})),
        ("/mesh/distrust/review", json!({"statement_id": unknown})),
        ("/mesh/statements/dismiss", json!({"statement_id": unknown})),
        ("/mesh/identities/make-primary", json!({"node_id": unknown})),
        ("/mesh/invites/cancel", json!({"invite_id": "nonsense"})),
    ] {
        assert_eq!(
            host.refuses(method, params.clone()).await,
            ErrorCode::NotFound,
            "{method} {params}"
        );
    }
    assert!(host.happened().await.is_empty());
}

// spec: MSHM#joining
#[tokio::test]
async fn a_ticket_nobody_answers_says_what_was_tried() {
    let host = Host::new().await;
    let issued: mesh::IssuedInvite = host
        .ask(
            "/mesh/invites/issue",
            json!({"addresses": ["192.0.2.7", "clinic.example"]}),
        )
        .await;
    let refused = answers::of_join(JoinError::NoAnswer, &issued.ticket.parse().unwrap());
    assert_eq!(refused.code, ErrorCode::MeshUnreachable);
    for said in [
        "192.0.2.7:6374",
        "clinic.example",
        "UDP port 6374",
        "expired",
    ] {
        assert!(refused.message.contains(said), "{}", refused.message);
    }
    assert!(!refused.message.contains(&issued.ticket));
}

#[tokio::test]
async fn hosts_join_and_leave() {
    let Some(ip) = own_address() else {
        eprintln!("skipped, since this machine has no network");
        return;
    };
    let (one, two) = (Host::new().await, Host::new().await);
    let own_ticket = one.ticket(ip, "host_signer").await;
    let taken = one
        .refuses("/mesh/join", json!({"ticket": own_ticket}))
        .await;
    assert_eq!(taken, ErrorCode::RequirementsInvalid);

    // spec: MSHM#joining
    let ticket = one.ticket(ip, "host_member").await;
    let joined = two.join(&ticket).await;
    assert_eq!(joined.outcome, mesh::JoinOutcome::Joined);
    assert_eq!(joined.node.node_id, one.id().await);
    let status = two.status().await;
    assert_eq!(status.mesh_id.as_ref(), Some(&joined.mesh_id));
    assert_eq!(status.node_type, Some(mesh::NodeType::HostMember));
    assert_eq!(status.alone, Some(false));

    // spec: MSHM#listing-nodes
    let connected = async |host: &Host| {
        let nodes = host.nodes().await;
        nodes
            .first()
            .is_some_and(|node| node.route == mesh::Route::Direct)
    };
    one.until("the two are connected", connected).await;
    two.until("the two are connected", connected).await;
    let listed = &one.nodes().await[0];
    assert_eq!(listed.node.node_id, two.id().await);
    assert_eq!(listed.admitted_by.as_ref().unwrap().node_id, one.id().await);

    // spec: MADR#descriptions
    let told = json!({
        "sealed": false,
        "begun": true,
        "description": "Clinic",
        "names": ["clinic.example"],
        "addresses": {one.id().await: ["192.0.2.9"]},
    });
    two.tell(told).await;
    one.until("the description arrives", async |host| {
        host.nodes().await[0].node.description.as_deref() == Some("Clinic")
    })
    .await;
    assert_eq!(two.nodes().await[0].addresses, ["192.0.2.9"]);
    assert_eq!(two.status().await.names.unwrap(), ["clinic.example"]);

    // spec: MSHM#refusals
    let refused = ErrorCode::MeshRefused;
    for (method, params) in [
        ("/mesh/invites/issue", json!({"addresses": ["192.0.2.7"]})),
        ("/mesh/secret/rotate", json!({})),
        ("/mesh/secret/end-former", json!({})),
        ("/mesh/distrust/review", json!({"node": one.id().await})),
    ] {
        assert_eq!(two.refuses(method, params).await, refused, "{method}");
    }

    // spec: MPRC#reports
    let watched = two.watched().await;
    let [report] = &watched.reports[..] else {
        panic!("{:?}", watched.reports);
    };
    assert!(matches!(&report.what, Happened::Joined { .. }));
    assert_eq!(report.actor, Some(operator()));
    let other_series = Taken {
        series: watched.series ^ 1,
        number: report.number,
    };
    let taken = |taken| {
        serde_json::to_value(WatchParams {
            taken: Some(taken),
            seen: None,
        })
        .unwrap()
    };
    let after: Watched = two.ask(WATCH, taken(other_series)).await;
    assert_eq!(after.reports, watched.reports);
    let ours = Taken {
        series: watched.series,
        ..other_series
    };
    let after: Watched = two.ask(WATCH, taken(ours)).await;
    assert!(after.reports.is_empty() && after.seen != watched.seen);

    // spec: MSHM#leaving
    let former = two.id().await;
    let left: mesh::LeaveResult = two.ask("/mesh/leave", Value::Null).await;
    let told = left.told.unwrap();
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].node_id, one.id().await);
    let status = two.status().await;
    assert_eq!(status.alone, Some(true));
    assert_ne!(two.id().await, former);
    one.until("the departure is known", async |host| {
        host.nodes().await.is_empty()
    })
    .await;
    two.until("the port is closed", async |host| {
        !host.process.port.is_open()
    })
    .await;
    let kept: Vec<_> = std::fs::read_dir(two.directory.path().join("mesh"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.contains(&former))
        .collect();
    assert!(kept.is_empty(), "{kept:?}");
}

// spec: MSHM#reviewing-a-removal
// spec: MSHM#distrusting-a-node
// spec: MSHM#confirming-and-dismissing
#[tokio::test]
async fn a_removal_is_reviewed_and_then_made() {
    let Some(ip) = own_address() else {
        eprintln!("skipped, since this machine has no network");
        return;
    };
    let (one, two, three) = tokio::join!(Host::new(), Host::new(), Host::new());
    two.join(&one.ticket(ip, "host_signer").await).await;
    three.join(&two.ticket(ip, "host_signer").await).await;
    let (first, second, third) = (one.id().await, two.id().await, three.id().await);
    one.until("all three are known", async |host| {
        host.nodes().await.len() == 2
    })
    .await;
    three
        .until("all three are known", async |host| {
            host.nodes().await.len() == 2
        })
        .await;

    // Neither announces an address, so each is told where the other is.
    for (host, other, port) in [(&one, &third, three.port), (&three, &first, one.port)] {
        let place = SocketAddr::new(ip, port).to_string();
        let told = json!({"sealed": false, "begun": true, "addresses": {other: [place]}});
        host.tell(told).await;
        host.until("the first and third are connected", async |host| {
            let nodes = host.nodes().await;
            let node = nodes.iter().find(|node| node.node.node_id == *other);
            node.is_some_and(|node| node.route == mesh::Route::Direct)
        })
        .await;
    }

    let review: mesh::Review = one
        .ask("/mesh/distrust/review", json!({"node": second}))
        .await;
    assert_eq!(review.let_in.len(), 1);
    assert_eq!(review.let_in[0].node.node_id, third);
    // It may have been approved by the first host as the two met.
    let choices = match review.let_in[0].may_approve {
        true => json!([third]),
        false => json!([]),
    };
    let params = json!({"node": second, "review": review.review, "approve": choices});
    if review.let_in[0].may_approve {
        let stale = one.refuses("/mesh/distrust/add", params).await;
        assert_eq!(stale, ErrorCode::RequirementsInvalid);
    }
    let review: mesh::Review = one
        .ask(
            "/mesh/distrust/review",
            json!({"node": second, "approve": choices}),
        )
        .await;
    assert!(review.let_in[0].trusted_after);
    let params = json!({"node": second, "review": review.review, "approve": choices});
    let made: mesh::StatementRef = one.ask("/mesh/distrust/add", params).await;
    let entries: Vec<mesh::Statement> = one.ask("/mesh/statements/list", Value::Null).await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].statement_id, made.statement_id);
    assert_eq!(entries[0].state, mesh::StatementState::Applied);

    // spec: FLT#mesh-faults
    three
        .until("it awaits its operator", async |host| {
            !host.watched().await.conditions.pending.is_empty()
        })
        .await;
    two.until("it hears that it is distrusted", async |host| {
        !host.watched().await.conditions.distrusted.is_empty()
    })
    .await;
    let pending = three.watched().await.conditions.pending;
    assert_eq!(
        (&pending[0].node.node_id, &pending[0].signer.node_id),
        (&second, &first)
    );

    let entry = &pending[0].statement_id;
    three
        .ask::<Value>("/mesh/statements/dismiss", json!({"statement_id": entry}))
        .await;
    let again = three
        .refuses("/mesh/statements/dismiss", json!({"statement_id": entry}))
        .await;
    assert_eq!(again, ErrorCode::RequirementsInvalid);
    let review: mesh::Review = three
        .ask("/mesh/distrust/review", json!({"statement_id": entry}))
        .await;
    let confirm = json!({"statement_id": entry, "review": review.review});
    three
        .ask::<Value>("/mesh/statements/confirm", confirm)
        .await;
    assert!(three.watched().await.conditions.pending.is_empty());
    let nodes = three.nodes().await;
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].node.node_id, first);
}

// spec: MSHM#identities
// spec: MSHM#rotating-the-stealth-secret
#[tokio::test]
async fn a_host_changes_its_identities_and_secret() {
    let host = Host::new().await;
    let first = host.id().await;
    let added: mesh::IdentityRef = host.ask("/mesh/identities/add", Value::Null).await;
    let second = json!({"node_id": added.node_id});
    host.ask::<Value>("/mesh/identities/make-primary", second.clone())
        .await;
    assert_eq!(host.id().await, added.node_id);
    let spare = host.refuses("/mesh/identities/give-up", second).await;
    assert_eq!(spare, ErrorCode::RequirementsInvalid);
    let left: mesh::LeaveResult = host
        .ask("/mesh/identities/give-up", json!({"node_id": first}))
        .await;
    assert_eq!(left.told, Some(vec![]));
    let status = host.status().await;
    assert_eq!(status.identities.unwrap().len(), 1);
    assert_eq!(status.alone, Some(true));
    host.ask::<Value>("/mesh/secret/rotate", Value::Null).await;
    let happened = host.happened().await;
    assert!(
        matches!(
            &happened[..],
            [
                Happened::NodeAdmitted {
                    invite_id: None,
                    ..
                },
                Happened::PrimaryChanged { .. },
                Happened::IdentityGivenUp { .. },
                Happened::SecretRotated,
            ]
        ),
        "{happened:?}"
    );
}

// spec: MIDN#shared-identities
#[tokio::test]
async fn an_identity_seen_elsewhere_is_told_of_for_a_day() {
    let host = Host::new().await;
    let State::Running(live) = host.process.state() else {
        panic!("not running");
    };
    let node = live.node.identities()[0];
    let ago = |hours: u64| SystemTime::now() - Duration::from_secs(hours * 60 * 60);
    live.store.store.note_shared(node, ago(23)).unwrap();
    let shared = host.watched().await.conditions.shared;
    assert_eq!(shared[0].node_id, node.to_string());
    live.store.store.note_shared(node, ago(25)).unwrap();
    assert!(host.watched().await.conditions.shared.is_empty());
}

// spec: MPRC#direction
#[tokio::test]
async fn a_watch_waits_for_something_new() {
    let host = Host::new().await;
    let seen = host.watched().await.seen;
    let process = host.process.clone();
    let waiting = tokio::spawn(async move {
        process
            .watch(WatchParams {
                taken: None,
                seen: Some(seen),
            })
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished());
    let ticket = json!({"addresses": ["192.0.2.7"]});
    host.ask::<Value>("/mesh/invites/issue", ticket).await;
    let watched = tokio::time::timeout(Duration::from_secs(5), waiting).await;
    assert_eq!(watched.unwrap().unwrap().reports.len(), 1);
}
