use std::net::{Ipv6Addr, SocketAddrV6};

use grove::{address::mesh_address, service::Protocol, statement::Removal};
use seedling_core::runtime::mesh::control::{
    CONNECTIONS_UNMARKED, RESOLVE, Resolved, ToldResult, Unmarked,
};
use seedling_protocol::mesh::services::{
    ConnectionState, ConnectionsResult, FindResult, LoggedConnection, OfferedResult, RefusedFor,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket as Socket},
    time::timeout,
};

use super::*;
use crate::{
    link::LinkStream,
    store::{
        LinkTo,
        tests::{byte_string, signed_as},
    },
};

const SOON: Duration = Duration::from_secs(10);
const APP: Ipv6Addr = Ipv6Addr::new(0xfd5e, 0, 0, 1, 0, 0, 0, 2);

impl Host {
    async fn node(&self) -> NodeId {
        self.id().await.parse().unwrap()
    }

    /// Say everything the runtime does, with these services and links.
    async fn told(&self, services: Value, links: Value) -> ToldResult {
        let told = json!({
            "sealed": false, "begun": true, "services": services, "links": links,
        });
        self.ask(TELL, told).await
    }

    /// Connect as an app does that uses a link.
    async fn connect(&self, to: SocketAddrV6) -> io::Result<LinkStream> {
        let connecting = self.containers.connect(APP, to);
        timeout(SOON, connecting).await.unwrap()
    }

    async fn connections(&self, asked: Value) -> Vec<LoggedConnection> {
        let listed: ConnectionsResult = self.ask("/mesh/connections/list", asked).await;
        listed.connections
    }
}

fn exposed(name: &str, port: u16, to: impl ToString) -> Value {
    json!({
        "name": name, "port": port, "protocol": "tcp", "tags": ["postgres"],
        "access": "hosts", "nodes": [], "compression": true,
        "to": [to.to_string()], "outside": true,
    })
}

async fn linked(host: &Host, port: u16, protocol: &str) -> (Value, SocketAddrV6) {
    let link = json!({"node": host.id().await, "port": port, "protocol": protocol});
    let to = SocketAddrV6::new(mesh_address(host.node().await), port, 0, 0);
    (link, to)
}

/// Two hosts in a mesh, or nothing on a machine with no network.
async fn joined() -> Option<(Host, Host)> {
    let Some(ip) = own_address() else {
        eprintln!("skipped, since this machine has no network");
        return None;
    };
    let (one, two) = tokio::join!(Host::new(), Host::new());
    two.join(&one.ticket(ip, "host_signer").await).await;
    Some((one, two))
}

/// Send back whatever comes, to each that connects.
async fn echo() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = client.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    address
}

async fn is_echoed(stream: &mut LinkStream, sent: &[u8]) {
    let mut heard = vec![0; sent.len()];
    stream.write_all(sent).await.unwrap();
    let read = timeout(SOON, stream.read_exact(&mut heard)).await;
    read.unwrap().unwrap();
    assert!(heard == sent);
}

// spec: MSVC#traffic
// spec: MSVC#access
// spec: MSVC#connection-log
#[tokio::test]
async fn an_app_reaches_a_service_outside_a_peer() {
    let Some((one, two)) = joined().await else {
        return;
    };
    let service = exposed("data", 5432, echo().await);
    one.told(json!([service]), json!([])).await;
    let (link, to) = linked(&one, 5432, "tcp").await;
    let nowhere = two.connect(to).await;
    assert!(nowhere.is_err(), "there is no link yet");
    two.told(json!([]), json!([link])).await;
    let mut stream = two.connect(to).await.unwrap();
    is_echoed(&mut stream, &[7; 100_000]).await;

    let (inward, outward) = (
        one.connections(json!({})).await,
        two.connections(json!({})).await,
    );
    let ([inward], [outward]) = (&inward[..], &outward[..]) else {
        panic!("{inward:?} {outward:?}");
    };
    assert_eq!(inward.node_id, two.id().await);
    assert_eq!(outward.node_id, one.id().await);
    for entry in [inward, outward] {
        assert_eq!(entry.service.as_deref(), Some("data"));
        assert_eq!(entry.state, ConnectionState::Open);
        assert_eq!(
            (entry.bytes_sent, entry.bytes_received),
            (Some(100_000), Some(100_000))
        );
    }
    // Something else about the service leaves the connection open.
    let mut changed = service.clone();
    changed["tags"] = json!([]);
    changed["compression"] = json!(false);
    assert!(
        one.told(json!([changed]), json!([]))
            .await
            .closed
            .values()
            .all(|closed| *closed == 0)
    );
    is_echoed(&mut stream, b"still").await;
    let mut taken = service.clone();
    taken["access"] = json!("nodes");
    taken["nodes"] = json!([one.id().await]);
    let closed = one.told(json!([taken]), json!([])).await.closed;
    assert_eq!(closed["data"], 1);
    let ended = timeout(SOON, stream.read(&mut [0])).await.unwrap();
    assert_eq!(ended.unwrap_err().kind(), io::ErrorKind::ConnectionReset);
    for host in [&one, &two] {
        host.until("the connection is closed in the log", async |host| {
            host.connections(json!({"state": "closed"})).await.len() == 1
        })
        .await;
    }

    // spec: MSVC#links
    // It is refused from then on, and the runtime hears of it.
    assert!(two.connect(to).await.is_err());
    let refused = two.watched().await.conditions.refused;
    let [refused] = &refused[..] else {
        panic!("{refused:?}");
    };
    assert_eq!(
        (refused.node.node_id.clone(), refused.port),
        (one.id().await, 5432)
    );
    let not_offered = Some(RefusedFor::NotOffered);
    for host in [&one, &two] {
        let entry = host
            .connections(json!({"state": "refused"}))
            .await
            .remove(0);
        assert_eq!(entry.reason, not_offered);
    }
    one.told(json!([service]), json!([])).await;
    two.connect(to).await.unwrap();
    assert!(two.watched().await.conditions.refused.is_empty());

    // With no app trying, the peer is asked.
    one.told(json!([]), json!([])).await;
    assert!(two.connect(to).await.is_err());
    let State::Running(live) = two.process.state() else {
        panic!("the node is not running");
    };
    two.process.ask_refusing(&live).await;
    assert_eq!(two.watched().await.conditions.refused.len(), 1);
    one.told(json!([service]), json!([])).await;
    two.process.ask_refusing(&live).await;
    assert!(two.watched().await.conditions.refused.is_empty());

    // Whatever the peer refused is of no matter without the link.
    one.told(json!([]), json!([])).await;
    assert!(two.connect(to).await.is_err());
    assert_eq!(two.watched().await.conditions.refused.len(), 1);
    two.told(json!([]), json!([])).await;
    assert!(two.watched().await.conditions.refused.is_empty());
}

// spec: SITE#endpoint-addressing
// spec: MSVC#links
#[tokio::test]
async fn a_link_to_a_node_that_is_not_trusted_is_told_of_whatever_its_type() {
    let directory = TempDir::new().unwrap();
    let begun = files(&directory).begin(false).unwrap();
    let [signer, unread, removed] = [1, 2, 3].map(|seed| IdentityKey::from_seed(&[seed; 32]));
    let mut says = Membership::default();
    for (node, node_type) in [
        (&signer, NodeType::HOST_SIGNER),
        (&removed, NodeType::HOST_MEMBER),
    ] {
        says.admits.push(Admission::new(node.node_id(), node_type));
    }
    let mut removes = Membership::default();
    let removal = Removal::new(removed.node_id(), NodeType::HOST_MEMBER);
    removes.removes.push(removal);
    // An admission as a host member that is limited in a way not known here.
    let node = [&[1][..], &byte_string(unread.node_id().as_bytes())].concat();
    let admits = [&[4, 0x81, 0xa3][..], &node, &[2, 2, 0x20, 0]].concat();
    let limited = signed_as(1, 4, &[admits, vec![5, 0x80]]);
    let own = |said| Signed::by(&begun.keys[0], Content::Membership(said));
    let said = [own(says), own(removes), Signed::decode(&limited).unwrap()];
    begun
        .store
        .save(&said.map(Change::Statement), None)
        .unwrap();
    let ids = [&signer, &unread, &removed].map(|key| key.node_id().to_string());
    for node in [&unread, &removed] {
        let link = LinkTo {
            node: node.node_id(),
            port: 5432,
            protocol: Protocol::Tcp,
        };
        begun.store.store.note_link(link, true).unwrap();
    }
    drop(begun);

    let host = Host::on(directory);
    let link = |node: &String| json!({"node": node, "port": 5432, "protocol": "tcp"});
    let links: Vec<_> = ids.iter().map(link).collect();
    host.told(json!([]), json!(links)).await;
    let State::Running(live) = host.process.state() else {
        panic!("the node is not running");
    };
    for node in [&unread, &removed] {
        let node_type = live.node.about(node.node_id()).node_type;
        assert_eq!(node_type, Some(NodeType::HOST_MEMBER));
    }
    let conditions = host.watched().await.conditions;
    assert_eq!(conditions.untrusted, ids[1..].iter().cloned().collect());
    assert_eq!(conditions.refused, []);
}

// spec: MSVC#traffic
#[tokio::test]
async fn an_app_service_sees_the_node_that_connects() {
    let Some((mut one, two)) = joined().await else {
        return;
    };
    let app: SocketAddrV6 = "[fd5e:0:0:1::7]:5432".parse().unwrap();
    let both = [Protocol::Tcp, Protocol::Udp].map(|protocol| (app, protocol));
    one.containers.lead_to(both.into());
    let mut service = exposed("data", 5432, app);
    service["outside"] = json!(false);
    let mut other = service.clone();
    other["name"] = json!("names");
    other["protocol"] = json!("udp");
    one.told(json!([service, other]), json!([])).await;
    let (tcp, to) = linked(&one, 5432, "tcp").await;
    let (udp, _) = linked(&one, 5432, "udp").await;
    two.told(json!([]), json!([tcp, udp])).await;
    let client = mesh_address(two.node().await);

    let accepting = async {
        match one.arriving.recv().await {
            Some(Arrived::Tcp(asked)) => {
                assert_eq!((*asked.from().ip(), asked.to()), (client, app));
                asked.accept()
            }
            _ => panic!("not TCP"),
        }
    };
    let (stream, mut accepted) = tokio::join!(two.connect(to), accepting);
    let mut stream = stream.unwrap();
    accepted.write_all(b"hello").await.unwrap();
    accepted.shutdown().await.unwrap();
    let mut heard = Vec::new();
    timeout(SOON, stream.read_to_end(&mut heard))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(heard, b"hello");

    let mut asking = two.containers.talk(APP, to);
    asking.send(&[7; 5000]);
    let answering = timeout(SOON, one.arriving.recv()).await.unwrap();
    let Some(Arrived::Udp(mut answering)) = answering else {
        panic!("not UDP");
    };
    assert_eq!(*answering.from().ip(), client);
    assert_eq!(
        timeout(SOON, answering.receive()).await.unwrap(),
        &[7; 5000][..]
    );
    answering.send(b"answer");
    assert_eq!(
        timeout(SOON, asking.receive()).await.unwrap(),
        &b"answer"[..]
    );

    // One that turns the connection down does so to the client.
    let refusing = async { drop(one.arriving.recv().await) };
    let (refused, ()) = tokio::join!(two.connect(to), refusing);
    assert!(refused.is_err());
    let entry = two.connections(json!({"state": "refused"})).await.remove(0);
    assert_eq!(entry.reason, Some(RefusedFor::TargetRefused));
    assert!(two.watched().await.conditions.refused.is_empty());
}

// spec: MSVC#exposed-services
// spec: MSVC#traffic
#[tokio::test]
async fn a_service_with_nowhere_to_go_is_there_and_out_of_reach() {
    let Some((one, two)) = joined().await else {
        return;
    };
    let mut service = exposed("data", 5432, "192.0.2.1:1");
    service["to"] = json!([]);
    // Nothing listens on a port that was just given up.
    let free = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    one.told(json!([service, exposed("shut", 80, free)]), json!([]))
        .await;
    let (db, to_db) = linked(&one, 5432, "tcp").await;
    let (shut, to_shut) = linked(&one, 80, "tcp").await;
    two.told(json!([]), json!([db, shut])).await;
    for (to, reason) in [
        (to_db, RefusedFor::TargetUnreachable),
        (to_shut, RefusedFor::TargetRefused),
    ] {
        assert!(two.connect(to).await.is_err());
        for host in [&one, &two] {
            let entry = host.connections(json!({"limit": 1})).await.remove(0);
            assert_eq!(entry.reason, Some(reason));
        }
    }
    assert!(two.watched().await.conditions.refused.is_empty());
}

// spec: MSVC#traffic
#[tokio::test]
async fn packets_go_both_ways_to_a_service_outside_a_peer() {
    let Some((one, two)) = joined().await else {
        return;
    };
    let target = Socket::bind("127.0.0.1:0").await.unwrap();
    let mut service = exposed("names", 53, target.local_addr().unwrap());
    service["protocol"] = json!("udp");
    let (link, to) = linked(&one, 53, "udp").await;
    two.told(json!([]), json!([link])).await;
    let mut client = two.containers.talk(APP, to);
    client.send(b"too soon");
    two.until("it is refused", async |host| {
        !host
            .connections(json!({"state": "refused"}))
            .await
            .is_empty()
    })
    .await;
    one.told(json!([service]), json!([])).await;
    let mut packet = [0; 100];
    // It asks for the same client again only after a while.
    let (len, from) = timeout(SOON, async {
        loop {
            client.send(b"ask");
            let heard = target.recv_from(&mut packet);
            if let Ok(heard) = timeout(Duration::from_millis(200), heard).await {
                return heard.unwrap();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(&packet[..len], b"ask");
    target.send_to(b"answer", from).await.unwrap();
    assert_eq!(
        timeout(SOON, client.receive()).await.unwrap(),
        &b"answer"[..]
    );
}

// spec: MSHM#services-a-peer-offers
// spec: MSHM#shared-forms
#[tokio::test]
async fn a_peer_says_what_it_offers() {
    let Some((one, two)) = joined().await else {
        return;
    };
    let mut hidden = exposed("hidden", 80, "192.0.2.1:80");
    hidden["access"] = json!("nodes");
    let services = json!([
        exposed("web", 443, "192.0.2.1:443"),
        hidden,
        exposed("data", 5432, "192.0.2.1:1")
    ]);
    one.told(services, json!([])).await;
    let id = one.id().await;
    let offered: OfferedResult = two.ask("/mesh/services/offered", json!({"node": id})).await;
    assert_eq!(offered.unlisted, 0);
    let offered = offered.services;
    let names: Vec<_> = offered
        .iter()
        .map(|service| service.name.as_str())
        .collect();
    assert_eq!(names, ["data", "web"]);
    assert_eq!(
        (offered[0].port, &offered[0].tags[..]),
        (5432, &["postgres".to_owned()][..])
    );

    let own = two.id().await;
    let unknown = NodeId::from_bytes([7; NodeId::LEN]).to_string();
    let refuses = async |node: &str| {
        two.refuses("/mesh/services/offered", json!({"node": node}))
            .await
    };
    assert_eq!(refuses(&own).await, ErrorCode::RequirementsInvalid);
    assert_eq!(refuses(&unknown).await, ErrorCode::NotFound);

    let name = one.status().await.identities.unwrap()[0].mesh_name.clone();
    let asked = json!({"nodes": [name, own, unknown, "no node"]});
    let resolved: Vec<Resolved> = two.ask(RESOLVE, asked).await;
    let ids = resolved
        .iter()
        .map(|of| Some(of.node.as_ref()?.node_id.clone()));
    assert_eq!(
        ids.collect::<Vec<_>>(),
        [Some(id), Some(own), Some(unknown), None]
    );
    let owned: Vec<_> = resolved.iter().map(|of| of.own).collect();
    assert_eq!(owned, [false, true, false, false]);
    let known: Vec<_> = resolved.iter().map(|of| of.problem.is_none()).collect();
    assert_eq!(known, [true, true, false, false]);
}

// spec: MSHM#finding-services
#[tokio::test]
async fn services_are_found_across_the_mesh() {
    let Some((one, two)) = joined().await else {
        return;
    };
    let mut over_udp = exposed("time", 123, "192.0.2.1:123");
    over_udp["protocol"] = json!("udp");
    over_udp["tags"] = json!([]);
    let services = json!([
        exposed("web", 443, "192.0.2.1:443"),
        exposed("seedling-journal", 90, "192.0.2.1:90"),
        exposed("data", 5432, "192.0.2.1:1"),
        over_udp,
    ]);
    one.told(services, json!([])).await;
    let find = async |asked: Value| -> FindResult { two.ask("/mesh/services/find", asked).await };
    let names = |found: &FindResult| -> Vec<String> {
        let services = found.services.iter();
        services.map(|found| found.service.name.clone()).collect()
    };

    // The two connect afresh once they have joined.
    let route = async |two: &Host| two.nodes().await[0].route;
    two.until("the hosts are connected", async |two| {
        route(two).await == mesh::Route::Direct
    })
    .await;
    let found = find(json!({})).await;
    assert!(found.not_asked.is_empty() && !found.devices);
    assert_eq!(names(&found), ["data", "time", "web"]);
    assert_eq!(found.services[0].node.node_id, one.id().await);
    assert_eq!(found.services[0].service.port, 5432);
    for (asked, finds) in [
        (json!({"name": "web"}), &["web"][..]),
        (json!({"tags": ["postgres"]}), &["data", "web"]),
        (json!({"protocol": "udp"}), &["time"]),
        (json!({"tags": ["postgres"], "protocol": "udp"}), &[]),
        (json!({"name": "seedling-journal"}), &[]),
    ] {
        assert_eq!(names(&find(asked.clone()).await), finds, "{asked}");
    }
    assert!(find(json!({"devices": true})).await.devices);

    let many = vec!["tag"; 17];
    for wrong in [
        json!({"name": "no"}),
        json!({"tags": ["two words"]}),
        json!({"tags": many}),
        json!({"protocol": "sctp"}),
    ] {
        let refused = two.refuses("/mesh/services/find", wrong.clone()).await;
        assert_eq!(refused, ErrorCode::RequirementsInvalid, "{wrong}");
    }

    let away = one.id().await;
    one.process.stop().await;
    two.until("the other host is known to be away", async |two| {
        route(two).await == mesh::Route::None
    })
    .await;
    let found = find(json!({})).await;
    assert!(found.services.is_empty());
    assert_eq!(found.not_asked.len(), 1);
    assert_eq!(found.not_asked[0].node_id, away);
}

// spec: MJN#leaving
// spec: MPRC#direction
#[tokio::test]
async fn nothing_stays_exposed_once_the_host_has_left() {
    let Some((one, two)) = joined().await else {
        return;
    };
    let services = json!([exposed("web", 443, echo().await)]);
    two.told(services.clone(), json!([])).await;
    let (link, to) = linked(&two, 443, "tcp").await;
    one.told(json!([]), json!([link])).await;
    one.connect(to).await.unwrap();
    two.ask::<Value>("/mesh/leave", Value::Null).await;

    // The runtime goes on saying what it did until it has heard.
    let ip = own_address().unwrap();
    two.join(&one.ticket(ip, "host_signer").await).await;
    let offered = async || -> OfferedResult {
        let node = two.id().await;
        one.ask("/mesh/services/offered", json!({"node": node}))
            .await
    };
    assert!(offered().await.services.is_empty());
    let Watched {
        series, reports, ..
    } = two.watched().await;
    let number = reports.last().unwrap().number;
    let taken = json!({"taken": {"series": series, "number": number}});
    two.ask::<Value>(WATCH, taken).await;
    two.told(json!([]), json!([])).await;
    two.told(services, json!([])).await;
    assert_eq!(offered().await.services.len(), 1);
}

// spec: MPRC#direction
#[tokio::test]
async fn what_it_was_told_that_makes_no_sense_opens_nothing() {
    let host = Host::new().await;
    for (member, wrong) in [
        ("access", json!("everybody")),
        ("protocol", json!("sctp")),
        ("to", json!(["db.example:5432"])),
        ("port", json!(65_536)),
    ] {
        let mut service = exposed("data", 5432, "192.0.2.1:1");
        service[member] = wrong;
        let told = json!({"sealed": false, "begun": true, "services": [service]});
        let refused = host.refuses(TELL, told).await;
        assert_eq!(refused, ErrorCode::RequirementsInvalid, "{member}");
    }
    assert!(host.process.told().unwrap().services.is_empty());
}

// spec: MSHM#refusals
// spec: MPRC#connection-log-storage
#[tokio::test]
async fn the_log_is_there_whether_or_not_the_node_is() {
    let host = Host::untold().await;
    host.tell(json!({"sealed": false, "begun": true})).await;
    assert_eq!(host.status().await.state, mesh::MeshState::Unreadable);
    assert!(host.connections(json!({})).await.is_empty());
    let unmarked: Unmarked = host.ask(CONNECTIONS_UNMARKED, json!({"limit": 10})).await;
    let discards = host.watched().await.discards.unwrap();
    assert_eq!(discards.series, unmarked.series);
}

/// The runtime works a node's address out from its ID by itself.
// spec: MADR#mesh-addresses
#[test]
fn the_runtime_and_grove_give_a_node_the_same_address() {
    use seedling_core::system::mesh_link::address_of;

    for byte in [0x00, 0x7f, 0xff] {
        let id: Vec<u8> = (0..32).map(|n| byte ^ n).collect();
        let node = grove::id::NodeId::from_bytes(id.try_into().unwrap());
        assert_eq!(
            address_of(&node.to_string()),
            Some(grove::address::mesh_address(node))
        );
    }
    for not_an_id in ["", "7f00", &"g".repeat(64), &"é".repeat(32)] {
        assert_eq!(address_of(not_an_id), None);
    }
}
