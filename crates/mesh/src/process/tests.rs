use std::net::{IpAddr, UdpSocket};

use grove::{
    node::{JoinError, Sought},
    state::{Change, State as _},
    statement::{Admission, Content, Environment, Membership, Signed},
    trust::NodeType,
};
use seedling_core::runtime::mesh::control::{
    Request, Standing, TELL, Taken, WATCH, WatchParams, Watched,
};
use seedling_linux::mesh_networks::HeldAddress;
use seedling_protocol::{
    actor::Actor,
    error::{ErrorCode, OiError},
    events::mesh::MeshChange,
    mesh,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::{
    connections::system_clock,
    files::tests::Fake,
    link::tests::{over, wire},
};

mod long;
mod services;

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
    /// The containers' side of the device.
    containers: Link,
    arriving: mpsc::Receiver<Arrived>,
}

impl Host {
    async fn new() -> Self {
        let host = Self::untold().await;
        host.tell(json!({"sealed": false, "begun": false})).await;
        host
    }

    async fn untold() -> Self {
        Self::on(TempDir::new().unwrap())
    }

    fn on(directory: TempDir) -> Self {
        Self::holding(directory, Held::default())
    }

    /// A process on a host whose interfaces hold these.
    fn holding(directory: TempDir, held: Held) -> Self {
        let (_, held) = watch::channel(Some(held));
        Self::following(directory, held)
    }

    fn following(directory: TempDir, held: watch::Receiver<Option<Held>>) -> Self {
        // Free a moment ago, and taken by nothing else that runs here.
        let port = UdpSocket::bind("[::]:0").unwrap().local_addr().unwrap();
        let (device, other) = wire();
        let (link, clients) = over(device);
        let (containers, arriving) = over(other);
        let directory_of = files(&directory);
        let log = ConnectionLog::start(directory_of.connection_log(), system_clock()).unwrap();
        let process = Process::new(
            directory_of,
            Port::new(port.port()),
            held,
            watch::Sender::default(),
            link,
            log,
        );
        tokio::spawn(process.clone().run(clients));
        Self {
            process,
            directory,
            port: port.port(),
            containers,
            arriving,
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
        let listed: mesh::NodesResult = self.ask("/mesh/nodes/list", Value::Null).await;
        assert_eq!(listed.unlisted, 0);
        listed.nodes
    }

    async fn removals(&self) -> Vec<mesh::Removal> {
        let listed: mesh::RemovalsResult = self.ask("/mesh/removals/list", Value::Null).await;
        assert_eq!(listed.unlisted, 0);
        listed.removals
    }

    async fn ticket(&self, ip: IpAddr, node_type: &str) -> String {
        let place = SocketAddr::new(ip, self.port).to_string();
        let issued: mesh::IssuedInvite = self
            .ask(
                "/mesh/invites/issue",
                json!({"addresses": [place], "node_type": node_type}),
            )
            .await;
        issued.ticket.0
    }

    async fn join(&self, ticket: &str) -> mesh::JoinResult {
        self.ask("/mesh/join", json!({"ticket": ticket})).await
    }

    async fn watched(&self) -> Watched {
        self.ask(WATCH, json!({})).await
    }

    async fn happened(&self) -> Vec<MeshChange> {
        let reports = self.watched().await.reports;
        reports
            .into_iter()
            .map(|report| report.what.unwrap())
            .collect()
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

fn files(directory: &TempDir) -> Directory {
    Directory::new(directory.path().join("mesh"), Box::new(Fake(None))).unwrap()
}

fn operator() -> Actor {
    Actor {
        kind: Some("ctl".into()),
        id: Some("someone".into()),
        ..Actor::default()
    }
}

// spec: MPRC#network-changes
#[tokio::test]
async fn a_change_that_no_node_was_there_for_reaches_it_with_the_next() {
    let at = |ip: &str| {
        let mut held = Held::default();
        held.networks.addresses.push(HeldAddress {
            interface: 2,
            ip: ip.parse().unwrap(),
            prefix: 24,
        });
        held
    };
    let (held, follows) = watch::channel(Some(at("192.0.2.1")));
    let host = Host::following(TempDir::new().unwrap(), follows);
    host.tell(json!({"sealed": false, "begun": false})).await;
    let State::Running(live) = host.process.state() else {
        panic!("no node is running");
    };
    // The node has no way to read its networks back, so what it announces shows
    // that the change reached it.
    let announces = |ip: &str| {
        let said = live.node.announced(live.node.identities()[0]);
        let ip: IpAddr = ip.parse().unwrap();
        said.is_some_and(|said| said.addresses.iter().any(|one| one.ip() == ip))
    };
    let settle = || tokio::time::sleep(Duration::from_millis(50));
    settle().await;

    host.process.become_(State::Waiting);
    held.send_replace(Some(at("192.0.2.2")));
    settle().await;
    assert!(announces("192.0.2.1"));
    assert!(!announces("192.0.2.2"));
    host.process.become_(State::Running(live.clone()));

    // What changes next is only what is excluded.
    let mut next = at("192.0.2.2");
    let tailnet = "100.64.0.1".parse().unwrap();
    let excluded = &mut next.networks.excluded.addresses;
    excluded.insert(tailnet, ExcludedNetwork::Tailscale);
    held.send_replace(Some(next));
    host.until("the node is given the address that is held", async |_| {
        announces("192.0.2.2")
    })
    .await;
}

// spec: MPRC#network-changes
#[tokio::test]
async fn a_change_that_could_not_be_saved_is_tried_again() {
    let at = |ip: &str| {
        let mut held = Held::default();
        held.networks.addresses.push(HeldAddress {
            interface: 2,
            ip: ip.parse().unwrap(),
            prefix: 24,
        });
        held
    };
    let directory = TempDir::new().unwrap();
    drop(files(&directory).begin(false).unwrap());
    // The disk is full for a while, from a time that leaves the node to start.
    let now = SystemTime::UNIX_EPOCH.elapsed().unwrap();
    let (full, room) = (now + Duration::from_secs(2), now + Duration::from_secs(4));
    change(
        &directory,
        &format!(
            "CREATE TRIGGER full BEFORE INSERT ON announcement
             WHEN unixepoch('subsec') BETWEEN {} AND {}
             BEGIN SELECT RAISE(ABORT, 'the disk is full'); END;",
            full.as_secs_f64(),
            room.as_secs_f64(),
        ),
    );
    let (held, follows) = watch::channel(Some(at("192.0.2.1")));
    let host = Host::following(directory, follows);
    host.tell(json!({"sealed": false, "begun": true})).await;
    let announces = |host: &Host, ip: &str| {
        let State::Running(live) = host.process.state() else {
            panic!("no node is running");
        };
        let said = live.node.announced(live.node.identities()[0]);
        let ip: IpAddr = ip.parse().unwrap();
        said.is_some_and(|said| said.addresses.iter().any(|one| one.ip() == ip))
    };
    assert!(announces(&host, "192.0.2.1"));

    let into = full + Duration::from_millis(500);
    let now = SystemTime::UNIX_EPOCH.elapsed().unwrap();
    tokio::time::sleep(into.saturating_sub(now)).await;
    held.send_replace(Some(at("192.0.2.2")));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!announces(&host, "192.0.2.2"), "the disk was not full");
    host.until("the address is announced", async |host| {
        announces(host, "192.0.2.2")
    })
    .await;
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
    assert_eq!(status.problem.unwrap(), "mesh.db: it is missing");
    let refused = host.try_to::<Value>("/mesh/leave", Value::Null).await;
    let refused = refused.unwrap_err();
    assert_eq!(refused.code, unavailable);
    let said = "the mesh process cannot read mesh.db: it is missing";
    assert_eq!(refused.message, said);
    assert!(!host.process.port.is_open());

    // spec: MSHM#discarding-an-unreadable-node
    host.ask::<Value>("/mesh/discard", Value::Null).await;
    assert_eq!(host.status().await.alone, Some(true));
    let reports = host.watched().await.reports;
    assert!(matches!(
        &reports[0].what,
        Some(MeshChange::Left {
            previous_node_id: None,
            ..
        })
    ));
    assert_eq!(reports[0].actor, Some(operator()));
    let invalid = ErrorCode::RequirementsInvalid;
    assert_eq!(host.refuses("/mesh/discard", Value::Null).await, invalid);
}

/// A host whose state is that of a node, with no record of the migrations that
/// made it, so that they run again and fail. Gives what puts it right too.
fn unusable() -> (TempDir, String, &'static str) {
    let directory = TempDir::new().unwrap();
    let begun = files(&directory).begin(false).unwrap();
    let id = begun.keys[0].node_id().to_string();
    drop(begun);
    change(&directory, "ALTER TABLE migrations RENAME TO aside;");
    let right = "DROP TABLE IF EXISTS migrations; ALTER TABLE aside RENAME TO migrations;";
    (directory, id, right)
}

fn change(directory: &TempDir, sql: &str) {
    let state = directory.path().join("mesh/mesh.db");
    let connection = rusqlite::Connection::open(state).unwrap();
    connection.busy_timeout(Duration::from_secs(20)).unwrap();
    connection.execute_batch(sql).unwrap();
}

fn kept(directory: &TempDir) -> Vec<(String, Vec<u8>)> {
    let entries = std::fs::read_dir(directory.path().join("mesh")).unwrap();
    let files = entries.map(|entry| {
        let entry = entry.unwrap();
        (entry.file_name().into_string().unwrap(), entry.path())
    });
    // What SQLite puts beside a database can go before it is read.
    let mut files: Vec<_> = files
        .filter(|(name, _)| !name.starts_with("mesh.db-") && !name.starts_with("connections.db"))
        .map(|(name, path)| (name, std::fs::read(path).unwrap()))
        .collect();
    files.sort();
    files
}

// spec: MPRC#mesh-state-migrations
#[tokio::test]
async fn an_unusable_state_is_kept_until_it_can_be_used() {
    let (directory, id, right) = unusable();
    let before = kept(&directory);
    let host = Host::on(directory);
    host.tell(json!({"sealed": false, "begun": true})).await;

    let Standing::Unusable { problem } = host.watched().await.standing else {
        panic!("took an unusable state for something else");
    };
    let failed = "mesh-state failed, and the database was left as it was";
    assert!(problem.contains(failed), "{problem}");
    let status = host.status().await;
    assert_eq!(status.state, mesh::MeshState::Unusable);
    assert_eq!(status.problem.unwrap(), format!("mesh.db: {problem}"));
    let refused = host.try_to::<Value>("/mesh/nodes/list", Value::Null).await;
    let refused = refused.unwrap_err();
    assert_eq!(refused.code, ErrorCode::MeshUnavailable);
    let said = "the mesh process cannot use mesh.db: ";
    assert!(refused.message.starts_with(said), "{}", refused.message);
    assert!(!host.process.port.is_open());

    // spec: MSHM#discarding-an-unreadable-node
    let invalid = ErrorCode::RequirementsInvalid;
    assert_eq!(host.refuses("/mesh/discard", Value::Null).await, invalid);
    assert_eq!(kept(&host.directory), before);

    change(&host.directory, right);
    // It looks again of itself too, only later.
    host.tell(json!({"sealed": false, "begun": true})).await;
    assert_eq!(host.id().await, id);
}

// spec: MPRC#mesh-state-migrations
// spec: MPRC#unreadable-state
#[tokio::test]
async fn an_unusable_state_moved_aside_is_missing_and_can_be_discarded() {
    let (directory, id, _) = unusable();
    let host = Host::on(directory);
    host.tell(json!({"sealed": false, "begun": true})).await;
    assert_eq!(host.status().await.state, mesh::MeshState::Unusable);

    let state = host.directory.path().join("mesh/mesh.db");
    std::fs::rename(&state, host.directory.path().join("aside")).unwrap();
    host.tell(json!({"sealed": false, "begun": true})).await;
    assert_eq!(host.status().await.state, mesh::MeshState::Unreadable);
    host.ask::<Value>("/mesh/discard", Value::Null).await;
    assert_ne!(host.id().await, id);
}

// spec: MJN#meshes-of-one
#[tokio::test]
async fn a_host_alone_listens_only_while_it_has_an_invite_out() {
    let host = Host::new().await;
    assert!(!host.process.port.is_open());
    let ticket = json!({"addresses": ["192.0.2.7"]});
    let issued: mesh::IssuedInvite = host.ask("/mesh/invites/issue", ticket).await;
    assert!(host.process.port.is_open());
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
            MeshChange::InviteIssued { .. },
            MeshChange::InviteCancelled { .. }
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
        ("/mesh/relaying/set", json!({})),
        ("/mesh/relaying/set", json!({"limit": 0})),
        ("/mesh/relaying/set", json!({"limit": -1})),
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
        ("/mesh/join", json!({"ticket": "", "confirmed": "nonsense"})),
        ("/mesh/join", json!("nonsense")),
        ("/mesh/identities/add", json!("nonsense")),
        ("/mesh/removals/review", json!({})),
        ("/mesh/removals/review", json!({"node": own})),
        ("/mesh/removals/dismiss", json!({"node": "nonsense"})),
        ("/mesh/removals/dismiss", json!({"node": own})),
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
        ("/mesh/removals/review", json!({"node": unknown})),
        ("/mesh/removals/dismiss", json!({"node": unknown})),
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
#[test]
fn a_ticket_nobody_answers_says_what_was_tried() {
    let sought = |tried: &[&str], left_out: &[(&str, u32)]| Sought {
        tried: tried.iter().map(|place| place.parse().unwrap()).collect(),
        left_out: left_out
            .iter()
            .map(|(at, by)| (at.parse().unwrap(), *by))
            .collect(),
    };
    let network_of = |by| match by {
        3 => Some(ExcludedNetwork::Containers),
        7 => Some(ExcludedNetwork::Tailscale),
        _ => None,
    };
    let no_answer = |sought| refusals::of_join(JoinError::NoAnswer { sought }, network_of);
    let refused = no_answer(sought(&["192.0.2.7", "clinic.example"], &[]));
    assert_eq!(refused.code, ErrorCode::MeshUnreachable);
    for said in [
        "nothing answered at 192.0.2.7:6374, clinic.example:6374.",
        "UDP port 6374",
        "expired",
    ] {
        assert!(refused.message.contains(said), "{}", refused.message);
    }
    assert!(!refused.message.contains("another route"));

    let left_out = &[("192.0.2.7:6374", 7)];
    let some_left_out = sought(&["clinic.example"], left_out);
    let unanswered = no_answer(some_left_out.clone()).message;
    let cut_off = JoinError::CutOff {
        sought: some_left_out,
    };
    let cut_off = refusals::of_join(cut_off, network_of).message;
    for (message, what) in [
        (unanswered, "nothing answered at"),
        (cut_off, "cut off with the server at"),
    ] {
        let tried = format!("{what} clinic.example:6374.");
        for said in [
            &tried,
            "did not try 192.0.2.7:6374, which it reaches over Tailscale.",
            "another route",
            "expired",
        ] {
            assert!(message.contains(said), "{message}");
        }
    }

    let message = no_answer(sought(&[], left_out)).message;
    assert!(
        message.starts_with("This server did not try 192.0.2.7:6374,"),
        "{message}"
    );

    let several = &[
        ("192.0.2.7:6374", 7),
        ("10.89.0.2:6374", 3),
        ("192.0.2.9:6374", 8),
        ("100.64.0.2:6374", 7),
    ];
    let message = no_answer(sought(&[], several)).message;
    for said in [
        "did not try 100.64.0.2:6374, 192.0.2.7:6374, which it reaches over Tailscale.",
        "did not try 10.89.0.2:6374, which leads to its own containers.",
        "did not try 192.0.2.9:6374, since its networks were changing.",
    ] {
        assert!(message.contains(said), "{message}");
    }
    assert_eq!(message.matches("another route").count(), 1);
}

// spec: MSHM#shared-forms
// spec: MSHM#issuing-an-invite
#[tokio::test]
async fn an_address_the_mesh_does_not_use_is_refused_for_what_it_is() {
    let mut held = Held::default();
    let excluded = &mut held.networks.excluded;
    for (interface, address, network) in [
        (7, "100.64.0.1", ExcludedNetwork::Tailscale),
        (3, "10.89.0.1", ExcludedNetwork::Containers),
    ] {
        excluded.interfaces.insert(interface, network);
        excluded.addresses.insert(address.parse().unwrap(), network);
    }
    let host = Host::holding(TempDir::new().unwrap(), held);
    host.tell(json!({"sealed": false, "begun": false})).await;
    for (addresses, said) in [
        (
            json!(["192.0.2.7", "::ffff:100.64.0.1"]),
            "\"::ffff:100.64.0.1\" is this server's own Tailscale address",
        ),
        (
            json!(["10.89.0.1"]),
            "\"10.89.0.1\" is this server's own address on its containers' network",
        ),
        (
            json!(["192.0.2.7", "[fe80::1]:7000"]),
            "\"[fe80::1]:7000\" means nothing to another host",
        ),
        (
            json!(["192.0.2.7", "clinic example"]),
            "\"clinic example\" is not an IP address or a DNS name",
        ),
        (json!([]), "announce a DNS name"),
    ] {
        let issue = json!({"addresses": addresses});
        let issued = host.try_to::<Value>("/mesh/invites/issue", issue).await;
        let refused = issued.unwrap_err();
        assert_eq!(refused.code, ErrorCode::RequirementsInvalid);
        assert!(refused.message.contains(said), "{}", refused.message);
    }

    // spec: MSHM#listing-nodes
    let left_out = [
        ("100.64.0.1:6374", 7),
        ("100.64.0.2:6374", 7),
        ("[2001:db8::2]:7000", 7),
        ("[fe80::2%7]:6374", 7),
        ("10.89.0.2:6374", 3),
        // Its interface is excluded no longer.
        ("192.0.2.9:6374", 8),
    ];
    let left_out = left_out.map(|(address, by)| (address.parse().unwrap(), by));
    let left_out = host.process.left_out(left_out.into());
    let left_out: Vec<_> = left_out
        .iter()
        .map(|at| (at.address.as_str(), at.network))
        .collect();
    assert_eq!(
        left_out,
        [
            ("10.89.0.2", ExcludedNetwork::Containers),
            ("100.64.0.2", ExcludedNetwork::Tailscale),
            ("[2001:db8::2]:7000", ExcludedNetwork::Tailscale),
        ]
    );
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
    assert!(joined.hosts.is_empty() && joined.removed.is_empty());
    assert_eq!(status.canopy_nodes, Some(vec![]));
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
    assert_eq!(listed.admitted_by.node_id, one.id().await);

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
    ] {
        assert_eq!(two.refuses(method, params).await, refused, "{method}");
    }

    // spec: MPRC#reports
    let watched = two.watched().await;
    let [report] = &watched.reports[..] else {
        panic!("{:?}", watched.reports);
    };
    assert!(matches!(&report.what, Some(MeshChange::Joined { .. })));
    assert_eq!(report.actor, Some(operator()));
    let other_series = Taken {
        series: watched.series ^ 1,
        number: report.number,
    };
    let taken = |taken| {
        serde_json::to_value(WatchParams {
            taken: Some(taken),
            discards_taken: None,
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

/// Three hosts that all trust each other, and are all connected.
async fn three_hosts(ip: IpAddr) -> [Host; 3] {
    let (one, two, three) = tokio::join!(Host::new(), Host::new(), Host::new());
    two.join(&one.ticket(ip, "host_signer").await).await;
    three.join(&two.ticket(ip, "host_signer").await).await;
    let (first, third) = (one.id().await, three.id().await);
    let knows_both = async |host: &Host| host.nodes().await.len() == 2;
    one.until("all three are known", knows_both).await;
    three.until("all three are known", knows_both).await;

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
    [one, two, three]
}

// spec: MSHM#reviewing-a-removal
// spec: MSHM#removing-a-node
// spec: MSHM#listing-removals
#[tokio::test]
async fn a_removal_is_reviewed_and_then_made() {
    let Some(ip) = own_address() else {
        eprintln!("skipped, since this machine has no network");
        return;
    };
    let [one, two, three] = three_hosts(ip).await;
    let (first, second, third) = (one.id().await, two.id().await, three.id().await);

    let missing = one.try_to::<Value>("/mesh/removals/review", json!({"node": second}));
    let missing = missing.await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::RequirementsInvalid);
    // spec: UI#mesh
    for said in ["mesh.internal", "replaced or returned", "lost or stolen"] {
        assert!(missing.message.contains(said), "{}", missing.message);
    }
    let mut params = json!({"node": second, "reason": "revoked"});
    let review: mesh::Review = one.ask("/mesh/removals/review", params.clone()).await;
    assert_eq!(review.admitted.len(), 1);
    assert_eq!(review.admitted[0].node.node_id, third);
    assert_eq!(review.admitted[0].admitted_by.node_id, second);
    assert!(!review.admitted[0].kept);

    // It was reviewed with other choices.
    params["review"] = json!(review.review);
    params["keep"] = json!([third]);
    let stale = one.refuses("/mesh/removals/add", params.clone()).await;
    assert_eq!(stale, ErrorCode::RequirementsInvalid);
    let review: mesh::Review = one.ask("/mesh/removals/review", params.clone()).await;
    assert!(review.admitted[0].kept);
    params["review"] = json!(review.review);
    one.ask::<Value>("/mesh/removals/add", params.clone()).await;
    let again = one.refuses("/mesh/removals/review", params).await;
    assert_eq!(again, ErrorCode::RequirementsInvalid);
    let nodes = one.nodes().await;
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].node.node_id, third);
    let held = one.removals().await;
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].node.node_id, second);
    assert_eq!(held[0].state, mesh::RemovalState::Removed);
    assert_eq!(held[0].reason, Some(mesh::Reason::Revoked));

    // spec: FLT#mesh-faults
    three
        .until("it awaits its operator", async |host| {
            !host.watched().await.conditions.pending.is_empty()
        })
        .await;
    two.until("it hears that it is removed", async |host| {
        !host.watched().await.conditions.removed.is_empty()
    })
    .await;
    let own = &two.watched().await.conditions.removed[0];
    assert_eq!(own.node.node_id, second);
    let pending = &three.watched().await.conditions.pending[0];
    assert_eq!(pending.node.node_id, second);
    assert_eq!(pending.signers[0].node_id, first);

    // spec: MSHM#dismissing-a-removal
    let node = json!({"node": pending.node.mesh_name});
    let dismiss = "/mesh/removals/dismiss";
    three.ask::<Value>(dismiss, node.clone()).await;
    assert!(three.watched().await.conditions.pending.is_empty());
    let again = three.refuses(dismiss, node).await;
    assert_eq!(again, ErrorCode::RequirementsInvalid);
    let held = three.removals().await;
    assert_eq!(held[0].state, mesh::RemovalState::Dismissed);

    // It is confirmed as any node is removed, from the choices it came with.
    let mut confirm = json!({
        "node": second,
        "reason": held[0].reason,
        "keep": held[0].keep,
        "undo": held[0].undo,
    });
    let review: mesh::Review = three.ask("/mesh/removals/review", confirm.clone()).await;
    confirm["review"] = json!(review.review);
    three.ask::<Value>("/mesh/removals/add", confirm).await;
    let nodes = three.nodes().await;
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].node.node_id, first);
    let happened = three.happened().await;
    let [
        MeshChange::Joined { .. },
        MeshChange::RemovalPending {
            node_id: awaited, ..
        },
        MeshChange::RemovalDismissed { .. },
        MeshChange::NodeRemoved {
            node_id, signer, ..
        },
    ] = &happened[..]
    else {
        panic!("{happened:?}");
    };
    assert_eq!((awaited, node_id, signer), (&second, &second, &third));
}

// spec: MSHM#joining
#[tokio::test]
async fn an_operator_agrees_to_the_hosts_that_come_with_another() {
    let Some(ip) = own_address() else {
        eprintln!("skipped, since this machine has no network");
        return;
    };
    let hosts = tokio::join!(Host::new(), Host::new(), Host::new(), Host::new());
    let (one, two, three, four) = hosts;
    two.join(&one.ticket(ip, "host_signer").await).await;
    four.join(&three.ticket(ip, "host_signer").await).await;
    two.tell(json!({"sealed": false, "begun": true, "description": "Clinic"}))
        .await;
    one.until("the description arrives", async |host| {
        host.nodes().await[0].node.description.is_some()
    })
    .await;

    let ticket = one.ticket(ip, "host_signer").await;
    let shown = three.join(&ticket).await;
    assert_eq!(shown.outcome, mesh::JoinOutcome::Unconfirmed);
    assert_eq!(three.nodes().await.len(), 1);
    assert_eq!(shown.node.node_id, one.id().await);
    let other = shown
        .hosts
        .iter()
        .find(|host| host.node_id != shown.node.node_id);
    let other = other.unwrap();
    assert_eq!(other.node_id, two.id().await);
    assert_eq!(other.description.as_deref(), Some("Clinic"));

    // spec: MSHM#shared-forms
    let confirmed: Vec<_> = shown.hosts.iter().map(|host| &host.mesh_name).collect();
    let params = json!({"ticket": ticket, "confirmed": confirmed});
    let joined: mesh::JoinResult = three.ask("/mesh/join", params).await;
    assert_eq!(joined.outcome, mesh::JoinOutcome::Joined);
    three
        .until("all four are known", async |host| {
            host.nodes().await.len() == 3
        })
        .await;
}

// spec: FLT#mesh-faults
// spec: MSHM#status
#[tokio::test]
async fn canopy_nodes_of_two_environments_are_told_of() {
    let directory = TempDir::new().unwrap();
    let kept = files(&directory).begin(false).unwrap();
    let canopy = [1, 2].map(|seed| IdentityKey::from_seed(&[seed; 32]));
    let mut admits = Membership::default();
    admits.admits = canopy
        .iter()
        .map(|node| Admission {
            node: node.node_id(),
            node_type: NodeType::HOST_SIGNER,
            invited_by: None,
        })
        .collect();
    let mut said = vec![(&kept.keys[0], admits)];
    for (node, name) in canopy.iter().zip(["production", "staging"]) {
        let mut of = Membership::default();
        of.environment = Environment::from_bytes(name.as_bytes());
        said.push((node, of));
    }
    for (by, content) in said {
        let signed = Signed::by(by, Content::Membership(content));
        kept.store.save(&[Change::Statement(signed)], None).unwrap();
    }
    drop(kept);

    let host = Host::on(directory);
    host.tell(json!({"sealed": false, "begun": true})).await;
    let mut expected = canopy.map(|node| node.node_id().to_string());
    expected.sort();
    let ids = |nodes: Vec<mesh::NodeSummary>| -> Vec<_> {
        nodes.into_iter().map(|node| node.node_id).collect()
    };
    assert_eq!(ids(host.status().await.canopy_nodes.unwrap()), expected);
    assert_eq!(ids(host.watched().await.conditions.mixed), expected);
}

// spec: MSHM#identities
// spec: MSHM#rotating-the-stealth-secret
#[tokio::test]
async fn a_host_changes_its_identities_and_secret() {
    let host = Host::new().await;
    let first = host.id().await;
    let added: mesh::IdentityRef = host.ask("/mesh/identities/add", json!({})).await;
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
    // spec: MSHM#status
    let changed_before = status.secret_changed_at.unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    host.ask::<Value>("/mesh/secret/rotate", Value::Null).await;
    assert!(host.status().await.secret_changed_at.unwrap() > changed_before);
    let happened = host.happened().await;
    assert!(
        matches!(
            &happened[..],
            [
                MeshChange::NodeAdmitted {
                    invite_id: None,
                    ..
                },
                MeshChange::PrimaryIdentityChanged { .. },
                MeshChange::IdentityGivenUp { .. },
                MeshChange::SecretRotated,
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
                discards_taken: None,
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

// spec: MSHM#refusals
// spec: MSHM#setting-how-the-host-relays
#[tokio::test]
async fn how_the_host_relays_stays_as_it_is_while_the_host_leaves() {
    let host = Host::new().await;
    let off = json!({"enabled": false});
    let leaving = host.process.changing.write().await;
    let refused = host
        .try_to::<Value>("/mesh/relaying/set", off.clone())
        .await;
    let refused = refused.unwrap_err();
    assert_eq!(refused.code, ErrorCode::MeshRefused);
    assert!(refused.message.contains("leaving"), "{}", refused.message);
    let pairs: Vec<mesh::RelayedPair> = host.ask("/mesh/relaying/list", Value::Null).await;
    assert!(pairs.is_empty());
    drop(leaving);
    // The runtime keeps it, so it's given back as it was asked for.
    assert_eq!(
        host.ask::<Value>("/mesh/relaying/set", off.clone()).await,
        off
    );
}
