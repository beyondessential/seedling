//! Services carried from one node to another.

use std::{
    pin::{Pin, pin},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    task::{Context, Poll, Wake, Waker},
};

use rand::RngExt;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, duplex},
    task::JoinHandle,
    time::Instant,
};

use super::{
    super::services::{Silent, read_offered},
    finding::{HOUR, minutes, reached},
    streams::Far,
    *,
};
use crate::address::mesh_address;
use crate::service::{
    ANSWER_LIMIT, Access, Datagram, Exposed, Protocol, QUIET_LIMIT, Refusal, ServiceName, Wanted,
    decode_offered, encode_offered,
};
use crate::testing::Link;

pub(super) const SYNC: u16 = 443;
pub(super) const TIME: u16 = 123;

pub(super) fn called(name: &str) -> ServiceName {
    name.parse().unwrap()
}

pub(super) fn sync() -> Exposed {
    Exposed {
        name: called("tamanu-sync"),
        port: SYNC,
        protocol: Protocol::Tcp,
        tags: vec![called("central")],
        access: Access::Everyone,
        compression: false,
    }
}

pub(super) fn time() -> Exposed {
    Exposed {
        name: called("time"),
        port: TIME,
        protocol: Protocol::Udp,
        tags: vec![],
        ..sync()
    }
}

/// What an app has of a connection.
pub(super) struct App {
    pub(super) stream: DuplexStream,
    was_reset: Arc<AtomicBool>,
}

struct Pipe {
    stream: DuplexStream,
    was_reset: Arc<AtomicBool>,
}

fn app() -> (App, Pipe) {
    let (near, far) = duplex(4096);
    let was_reset = Arc::new(AtomicBool::new(false));
    let app = App {
        stream: near,
        was_reset: was_reset.clone(),
    };
    let pipe = Pipe {
        stream: far,
        was_reset,
    };
    (app, pipe)
}

impl App {
    pub(super) async fn is_reset(&mut self) -> bool {
        let mut rest = Vec::new();
        let _ = self.stream.read_to_end(&mut rest).await;
        self.was_reset.load(Ordering::Relaxed)
    }

    /// Say something, and hear it from the other app.
    pub(super) async fn says(&mut self, words: &[u8], to: &mut App) {
        self.stream.write_all(words).await.unwrap();
        let mut heard = vec![0; words.len()];
        to.stream.read_exact(&mut heard).await.unwrap();
        assert!(heard == words);
    }
}

impl Local for Pipe {
    fn reset(self) {
        self.was_reset.store(true, Ordering::Relaxed);
    }
}

impl AsyncRead for Pipe {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Pipe {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

pub(super) type Asking = JoinHandle<Result<Connected, NotConnected>>;

impl Running {
    pub(super) fn asks(&self, of: &Running, port: u16, protocol: Protocol) -> Asking {
        let (node, of) = (self.node.clone(), of.id());
        tokio::spawn(async move { node.connect_service(of, port, protocol).await })
    }

    pub(super) async fn requested(&mut self) -> Request {
        loop {
            match self.events.recv().await {
                Some(Event::Requested(request)) => return request,
                Some(Event::Connected(_)) => {}
                other => panic!("expected a request, not {other:?}"),
            }
        }
    }

    async fn offered(&self, by: &Running) -> Vec<String> {
        let offered = self.node.services_of(by.id()).await.unwrap();
        offered.iter().map(|one| one.name.to_string()).collect()
    }
}

/// A client's app and a target, with a connection between them.
pub(super) async fn joined(client: &Running, server: &mut Running) -> (App, App, [Arc<Volume>; 2]) {
    let asking = client.asks(server, SYNC, Protocol::Tcp);
    let accepted = server.requested().await.accept().await.unwrap();
    let (Open::Tcp(far), Open::Tcp(near)) = (accepted, asking.await.unwrap().unwrap().open) else {
        panic!("not TCP");
    };
    let volumes = [near.volume(), far.volume()];
    let ((one, near_pipe), (two, far_pipe)) = (app(), app());
    tokio::spawn(near.carry(near_pipe));
    tokio::spawn(far.carry(far_pipe));
    (one, two, volumes)
}

pub(super) async fn joined_for_udp(client: &Running, server: &mut Running) -> [UdpTraffic; 2] {
    let asking = client.asks(server, TIME, Protocol::Udp);
    let accepted = server.requested().await.accept().await.unwrap();
    match (asking.await.unwrap().unwrap().open, accepted) {
        (Open::Udp(near), Open::Udp(far)) => [near, far],
        _ => panic!("not UDP"),
    }
}

fn refused(why: Refusal, service: Option<&str>) -> NotConnected {
    let service = service.map(called);
    NotConnected { service, why }
}

fn why_not(answered: Result<Connected, NotConnected>) -> NotConnected {
    answered.err().expect("this was not to connect")
}

/// Two hosts with a connection between them, the second with services.
async fn pair(services: Vec<Exposed>) -> (Mesh, Running, Running) {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    one.reach(&two).await.unwrap();
    two.node.offer(services);
    (mesh, one, two)
}

// spec: MWIR#connection-requests
// spec: MSVC#traffic
#[tokio::test(start_paused = true)]
async fn a_client_is_answered_once_the_target_has() {
    let (_mesh, one, mut two) = pair(vec![sync()]).await;
    let asking = one.asks(&two, SYNC, Protocol::Tcp);
    let request = two.requested().await;
    assert_eq!(request.peer(), one.id());
    assert_eq!(request.service().name, called("tamanu-sync"));
    settle().await;
    assert!(!asking.is_finished(), "nothing has accepted");
    let _open = request.accept().await.unwrap();
    let connected = asking.await.unwrap().unwrap();
    assert_eq!(connected.service, Some(called("tamanu-sync")));

    for why in [Refusal::TargetRefused, Refusal::TargetUnreachable] {
        let asking = one.asks(&two, SYNC, Protocol::Tcp);
        two.requested().await.refuse(why).await.unwrap();
        let answered = why_not(asking.await.unwrap());
        assert_eq!(answered, refused(why, Some("tamanu-sync")));
    }

    let asking = one.asks(&two, SYNC, Protocol::Tcp);
    drop(two.requested().await);
    let answered = why_not(asking.await.unwrap());
    assert_eq!(answered, refused(Refusal::TargetUnreachable, None));
}

// spec: MWIR#connection-requests
// spec: MSVC#access
#[tokio::test(start_paused = true)]
async fn no_service_and_no_access_look_the_same_to_whoever_asks() {
    let mesh = Mesh::new(&[HOST_SIGNER, DEVICE_MEMBER, DEVICE_MEMBER]);
    let (one, mut two, mut three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    two.reach(&one).await.unwrap();
    two.reach(&three).await.unwrap();
    two.told();
    let only = |access| Exposed { access, ..sync() };
    let refusal = refused(Refusal::NotOffered, None);

    one.node.offer(vec![time()]);
    let answered = two.asks(&one, SYNC, Protocol::Tcp).await.unwrap();
    assert_eq!(why_not(answered), refusal);
    for access in [Access::Hosts, Access::Nodes([three.id()].into())] {
        one.node.offer(vec![only(access)]);
        let answered = two.asks(&one, SYNC, Protocol::Tcp).await.unwrap();
        assert_eq!(why_not(answered), refusal);
        assert!(two.offered(&one).await.is_empty());
    }

    // Two devices never use each other's, whatever the access says.
    three.node.offer(vec![only(Access::Everyone)]);
    let answered = two.asks(&three, SYNC, Protocol::Tcp).await.unwrap();
    assert_eq!(why_not(answered), refusal);
    three.node.offer(vec![only(Access::Nodes([id(2)].into()))]);
    assert!(two.offered(&three).await.is_empty());

    let turned_away = |service: Option<&str>| TurnedAway {
        peer: two.id(),
        service: service.map(called),
        port: SYNC.into(),
        protocol: Protocol::Tcp,
        why: Refusal::NotOffered,
    };
    let told: Vec<_> = { one }
        .told()
        .into_iter()
        .filter_map(|event| match event {
            Event::TurnedAway(turned_away) => Some(turned_away),
            _ => None,
        })
        .collect();
    let expected = [None, Some("tamanu-sync"), Some("tamanu-sync")].map(turned_away);
    assert_eq!(told, expected, "the operator is told which it was");
    assert_eq!(three.told().len(), 2, "a connection and a refusal");
}

// spec: MWIR#tcp-connections
// spec: MWIR#compressed-traffic
#[tokio::test(start_paused = true)]
async fn each_direction_of_a_tcp_connection_ends_by_itself() {
    for compression in [false, true] {
        let service = Exposed {
            compression,
            ..sync()
        };
        let (_mesh, one, mut two) = pair(vec![service]).await;
        let (mut client, mut target, volumes) = joined(&one, &mut two).await;

        client.says(b"a question", &mut target).await;
        client.stream.shutdown().await.unwrap();
        assert_eq!(target.stream.read(&mut [0]).await.unwrap(), 0);

        settle().await;
        let mut answer = b"the same thing over and over ".repeat(20_000);
        let noise: Vec<u8> = (0..150_000).map(|_| rand::rng().random()).collect();
        answer.extend(noise);
        target.says(&answer, &mut client).await;
        target.stream.shutdown().await.unwrap();
        assert!(!client.is_reset().await);
        assert!(!target.was_reset.load(Ordering::Relaxed));

        let [near, far] = volumes;
        let len = answer.len() as u64;
        assert_eq!([near.sent(), near.received()], [10, len]);
        assert_eq!([far.sent(), far.received()], [len, 10]);
        settle().await;
        for connection in [&one, &two].map(|end| end.node.connections().remove(0)) {
            assert_eq!(connection.carries().load(Ordering::Relaxed), 0);
        }
    }
}

// spec: MWIR#compressed-traffic
#[tokio::test(start_paused = true)]
async fn a_service_with_compression_sends_less() {
    let mut sent = Vec::new();
    for compression in [false, true] {
        let service = Exposed {
            compression,
            ..sync()
        };
        let (mesh, one, mut two) = pair(vec![service]).await;
        let (mut client, mut target, _) = joined(&one, &mut two).await;
        mesh.network.forget();
        let records = br#"{"id":1,"name":"a thing","seen":true},"#.repeat(5_000);
        client.says(&records, &mut target).await;
        let datagrams = mesh.network.sent_by(address(1));
        sent.push(datagrams.iter().map(|sent| sent.bytes.len()).sum::<usize>());
    }
    assert!(sent[1] * 5 < sent[0], "{sent:?}");
}

// spec: MWIR#tcp-connections
// spec: MSVC#traffic
#[tokio::test(start_paused = true)]
async fn a_connection_reset_at_one_end_is_reset_at_the_other() {
    let (_mesh, one, mut two) = pair(vec![sync()]).await;

    let (client, mut target, _) = joined(&one, &mut two).await;
    drop(client);
    // It is only gone, as far as this end can tell, once something is for it.
    target.stream.write_all(b"anyone?").await.unwrap();
    assert!(target.is_reset().await);

    let (mut client, target, _) = joined(&one, &mut two).await;
    drop(target);
    client.stream.write_all(b"anyone?").await.unwrap();
    assert!(client.is_reset().await);

    // One that is lost while its target reads nothing.
    let (mut client, mut target, _) = joined(&one, &mut two).await;
    client.stream.write_all(&[7; 4096]).await.unwrap();
    client.stream.write_all(&[7; 4096]).await.unwrap();
    client.stream.shutdown().await.unwrap();
    settle().await;
    for connection in one.node.connections() {
        connection.close();
    }
    settle().await;
    assert!(target.is_reset().await);
    assert!(client.is_reset().await);
}

// spec: MWIR#connection-requests
// spec: MSVC#traffic
#[tokio::test(start_paused = true)]
async fn a_client_that_gives_up_stops_the_other_node() {
    let (_mesh, one, mut two) = pair(vec![sync()]).await;
    let asking = one.asks(&two, SYNC, Protocol::Tcp);
    let mut request = two.requested().await;
    asking.abort();
    request.withdrawn().await;

    let began = Instant::now();
    let asking = one.asks(&two, SYNC, Protocol::Tcp);
    let mut request = two.requested().await;
    request.withdrawn().await;
    let answered = why_not(asking.await.unwrap());
    assert_eq!(answered, refused(Refusal::NodeUnreachable, None));
    let took = began.elapsed();
    assert!(took >= ANSWER_LIMIT && took < ANSWER_LIMIT + Duration::from_secs(1));
}

// spec: MSVC#access
#[tokio::test(start_paused = true)]
async fn whoever_loses_access_loses_its_connections() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let (mut one, two, three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    two.reach(&one).await.unwrap();
    three.reach(&one).await.unwrap();
    let nodes = |seeds: &[u8]| Exposed {
        access: Access::Nodes(seeds.iter().copied().map(id).collect()),
        ..sync()
    };
    let name = called("tamanu-sync");

    one.node.offer(vec![nodes(&[2, 3])]);
    let (mut client, mut target, _) = joined(&two, &mut one).await;
    let (mut kept, mut kept_target, _) = joined(&three, &mut one).await;
    let waiting = two.asks(&one, SYNC, Protocol::Tcp);
    let mut request = one.requested().await;

    let closed = one.node.offer(vec![nodes(&[3])]);
    assert_eq!(closed, [(name.clone(), 1)].into(), "less one still asking");
    request.withdrawn().await;
    drop(request);
    assert!(waiting.await.unwrap().is_err());
    assert!(client.is_reset().await);
    assert!(target.is_reset().await);
    kept.says(b"still here", &mut kept_target).await;

    // Another service in the same place is not the one that was asked for.
    let renamed = Exposed {
        name: called("another"),
        ..nodes(&[3])
    };
    assert_eq!(one.node.offer(vec![renamed]), [(name.clone(), 1)].into());
    assert!(kept.is_reset().await);

    one.node.offer(vec![nodes(&[3])]);
    let (mut client, mut target, _) = joined(&three, &mut one).await;
    one.remove(3);
    assert!(client.is_reset().await);
    assert!(target.is_reset().await);
    assert_eq!(one.node.offer(vec![]), [].into());
}

// spec: MWIR#udp-connections
#[tokio::test(start_paused = true)]
async fn packets_go_both_ways_however_large() {
    let (_mesh, one, mut two) = pair(vec![time()]).await;
    let [mut near, mut far] = joined_for_udp(&one, &mut two).await;
    for len in [0, 1, 1000, 1500, 9000, 65_527] {
        let packet: Vec<u8> = (0..len).map(|_| rand::rng().random()).collect();
        near.sender().send(&packet);
        assert_eq!(far.receive().await.unwrap(), packet);
        far.sender().send(&packet);
        assert_eq!(near.receive().await.unwrap(), packet);
    }
    near.sender().send(&vec![0; 65_528]);
    near.sender().send(b"next");
    assert_eq!(far.receive().await.unwrap(), &b"next"[..], "none so large");

    let [mut other, mut other_far] = joined_for_udp(&one, &mut two).await;
    other.sender().send(b"for the other");
    assert_eq!(other_far.receive().await.unwrap(), &b"for the other"[..]);
    drop(other_far);
    assert_eq!(other.receive().await, None);
    near.sender().send(b"still open");
    assert_eq!(far.receive().await.unwrap(), &b"still open"[..]);
}

// spec: MWIR#streams
#[tokio::test(start_paused = true)]
async fn nothing_goes_on_for_a_stream_that_is_over() {
    let (_mesh, one, mut two) = pair(vec![sync(), time()]).await;
    settle().await;
    let tasks = || {
        tokio::runtime::Handle::current()
            .metrics()
            .num_alive_tasks()
    };
    let before = tasks();
    for _ in 0..20 {
        let [near, mut far] = joined_for_udp(&one, &mut two).await;
        near.sender().send(&[7; 9000]);
        assert_eq!(far.receive().await.unwrap().len(), 9000);
        drop([near, far]);
        // One that is given up before it is answered.
        let asking = one.asks(&two, SYNC, Protocol::Tcp);
        let mut request = two.requested().await;
        asking.abort();
        request.withdrawn().await;
        drop(request);
        one.node.services_of(two.id()).await.unwrap();
    }
    settle().await;
    assert_eq!(tasks(), before);
}

// spec: MWIR#udp-connections
#[tokio::test(start_paused = true)]
async fn what_follows_the_answer_to_a_udp_request_is_passed_over() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let far = Far::connect(&two, &one).await;
    settle().await;
    let asking = one.asks(&two, TIME, Protocol::Udp);
    let (mut answers, _asked) = far.quic.accept_bi().await.unwrap();
    let more = hex::decode("a20100026474696d65a118c80105").unwrap();
    answers.write_all(&more).await.unwrap();
    let Open::Udp(mut near) = asking.await.unwrap().unwrap().open else {
        panic!("not UDP");
    };
    let number = noq::VarInt::from(answers.id()).into_inner();
    for packet in [&b"first"[..], b"second"] {
        let datagram = Datagram::Packet(number, packet).encode();
        far.quic.send_datagram(datagram.into()).unwrap();
        assert_eq!(near.receive().await.unwrap(), packet);
        answers.write_all(&[0xa0]).await.unwrap();
        settle().await;
    }
    answers.finish().unwrap();
    assert_eq!(near.receive().await, None);
}

// spec: MWIR#connection-requests
// spec: MWIR#unknown-fields
#[tokio::test(start_paused = true)]
async fn a_request_with_a_limit_not_known_here_is_answered_and_told_of() {
    let (_mesh, one, mut two) = pair(vec![sync()]).await;
    let connection = one.node.connections().remove(0);
    two.told();
    // To a service there is, to one there isn't, and to no port at all.
    for request in ["06a2011901bb2000", "07a201182a2000", "06a12000"] {
        let (mut send, mut receive) = connection.quic().open_bi().await.unwrap();
        send.write_all(&hex::decode(request).unwrap())
            .await
            .unwrap();
        let answer = receive.read_to_end(100).await.unwrap();
        assert_eq!(hex::encode(answer), "a10104", "{request}");
    }
    let told = two.told().into_iter().filter_map(|event| match event {
        Event::TurnedAway(TurnedAway { port, why, .. }) => Some((port, why)),
        _ => None,
    });
    let why = Refusal::NotUnderstood;
    assert_eq!(told.collect::<Vec<_>>(), [(443, why), (42, why)]);
    assert!(!connection.is_closed());
}

// spec: MWIR#first-packets
#[tokio::test(start_paused = true)]
async fn a_transfer_goes_on_through_a_rotation() {
    let (_mesh, one, mut two) = pair(vec![time()]).await;
    let [near, mut far] = joined_for_udp(&one, &mut two).await;
    let opened_under = one.node.connections()[0].opened_under();
    let sender = near.sender();
    let sending = tokio::spawn(async move {
        for n in 0..200u8 {
            sender.send(&[n; 1000]);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    for n in 0..200u8 {
        if n == 50 {
            two.node.rotate_secret(&Asker::NOBODY).unwrap();
        }
        assert_eq!(far.receive().await.unwrap()[..], [n; 1000]);
    }
    sending.await.unwrap();
    assert_eq!([one.holds(), two.holds()], [1, 1]);
    assert_ne!(two.node.accepted_secrets(), [opened_under]);
}

// spec: MSVC#traffic
#[tokio::test(start_paused = true)]
async fn a_udp_connection_closes_once_it_has_been_quiet() {
    let (_mesh, one, mut two) = pair(vec![time()]).await;
    let [mut near, mut far] = joined_for_udp(&one, &mut two).await;
    let almost = QUIET_LIMIT - Duration::from_secs(1);
    let target = tokio::spawn(async move {
        while let Some(packet) = far.receive().await {
            far.sender().send(&packet);
        }
        Instant::now()
    });
    for _ in 0..3 {
        tokio::time::sleep(almost).await;
        near.sender().send(b"tick");
        near.receive().await.unwrap();
    }
    let last = Instant::now();
    assert_eq!(near.receive().await, None);
    drop(near);
    let ends = [Instant::now(), target.await.unwrap()].map(|end| end - last);
    for took in ends {
        assert!(took >= almost && took < QUIET_LIMIT + Duration::from_secs(1));
    }
}

// spec: MWIR#service-queries
// spec: MSVC#discovery
#[tokio::test(start_paused = true)]
async fn a_node_is_told_only_of_what_it_can_use() {
    let hidden = Exposed {
        name: called("hidden"),
        port: 9,
        access: Access::Nodes([id(7)].into()),
        ..sync()
    };
    let (_mesh, one, two) = pair(vec![time(), hidden, sync()]).await;
    let offered = one.node.services_of(two.id()).await.unwrap();
    assert_eq!(offered.len(), 2);
    assert_eq!(offered[0].name, called("tamanu-sync"));
    assert_eq!(offered[0].port, SYNC);
    assert_eq!(offered[0].protocol, Protocol::Tcp);
    assert_eq!(offered[0].tags, [called("central")]);
    assert_eq!(offered[1].protocol, Protocol::Udp);
    assert!(two.offered(&one).await.is_empty());
    assert_eq!(one.node.services_of(id(9)).await, None, "nobody known");

    // What narrows a query does so at the node that answers, and shows nothing
    // more of what is there.
    let connection = one.node.connections().pop().unwrap();
    for (wanted, names) in [("time", &["time"][..]), ("hidden", &[])] {
        let wanted = Wanted {
            name: Some(called(wanted)),
            ..Wanted::default()
        };
        let (mut send, mut receive) = connection.quic().open_bi().await.unwrap();
        let asked = [vec![9], wanted.query().encode()].concat();
        send.write_all(&asked).await.unwrap();
        let answer = receive.read_to_end(1000).await.unwrap();
        let offered = decode_offered(&answer).unwrap();
        let offered: Vec<_> = offered.iter().map(|one| one.name.as_str()).collect();
        assert_eq!(offered, names);
    }
}

// spec: MWIR#service-queries
#[tokio::test]
async fn a_peer_that_ignores_what_narrows_a_query_is_narrowed_here() {
    let wanted = Wanted {
        protocol: Some(Protocol::Udp),
        ..Wanted::default()
    };
    let all = encode_offered([&sync(), &time()].into_iter());
    let read = read_offered(&all, &wanted.query());
    let names: Vec<_> = read.unwrap().into_iter().map(|one| one.name).collect();
    assert_eq!(names, [called("time")]);
}

// spec: MCON#open-connections
#[tokio::test(start_paused = true)]
async fn a_connection_is_in_use_until_a_query_on_it_is_answered() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let near = one.reach(&two).await.unwrap();
    settle().await;
    let far = two.node.connections().pop().unwrap();
    let slow = Link {
        delay: Duration::from_secs(1),
        ..Link::default()
    };
    mesh.network.link(address(1), address(2), slow);
    let carried = || [&near, &far].map(|end| end.carries().load(Ordering::Relaxed));

    let asking = tokio::spawn({
        let (node, of) = (one.node.clone(), two.id());
        async move { node.services_of(of).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(carried(), [1, 0], "asked and not yet heard");
    assert!(asking.await.unwrap().unwrap().is_empty());
    settle().await;
    assert_eq!(carried(), [0, 0]);

    // One that is half asked is in use at the end that is to answer.
    let (mut send, _receive) = near.quic().open_bi().await.unwrap();
    send.write_all(&[9]).await.unwrap();
    settle().await;
    assert_eq!(carried(), [0, 1]);
    send.write_all(&[0xa0]).await.unwrap();
    settle().await;
    assert_eq!(carried(), [0, 0]);
}

// spec: MCON#open-connections
#[tokio::test(start_paused = true)]
async fn a_host_connects_to_a_device_that_it_has_a_use_for() {
    let mesh = Mesh::new(&[HOST_SIGNER, DEVICE_MEMBER]);
    let one = mesh.start(mesh.finder(1).knowing([reached(2, address(2), false)]));
    minutes(5).await;
    let asking = tokio::spawn({
        let node = one.node.clone();
        async move { node.services_of(id(2)).await }
    });
    // It isn't there the first time, and is tried again.
    minutes(1).await;
    let two = mesh.node(2);
    two.node.offer(vec![sync()]);
    let offered = asking.await.unwrap().unwrap();
    assert_eq!(offered[0].name, called("tamanu-sync"));
}

// spec: MWIR#streams
// spec: MWIR#connection-requests
#[tokio::test(start_paused = true)]
async fn nonsense_costs_only_the_stream_it_came_on() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let connection = one.reach(&two).await.unwrap();
    two.node.offer(vec![sync()]);
    let too_long = [&[6, 0x5a, 0, 1, 0, 1][..], &[0; 70_000]].concat();
    for sent in [
        &[6, 0x80][..],
        &[7, 0x01],
        &[9, 0x01],
        &[9, 0xa1, 0x01, 0x01],
        &[77, 0xa0],
        &too_long,
    ] {
        let (mut send, mut receive) = connection.quic().open_bi().await.unwrap();
        let _ = send.write_all(sent).await;
        let read = receive.read(&mut [0]).await;
        assert!(matches!(read, Err(noq::ReadError::Reset(_))), "{read:?}");
    }
    // What narrows a query is ignored where it isn't known.
    let (mut send, mut receive) = connection.quic().open_bi().await.unwrap();
    send.write_all(&[9, 0xa1, 0x18, 0x63, 0x01]).await.unwrap();
    let answer = receive.read_to_end(1000).await.unwrap();
    assert_eq!(answer[0], 0x81);
    assert!(!connection.is_closed());
}

// spec: MWIR#service-datagrams
#[tokio::test(start_paused = true)]
async fn an_echo_request_is_answered_and_nothing_else_is() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let connection = one.reach(&two).await.unwrap();
    let answers = || connection.quic().stats().frame_rx.datagram;
    let (from, to) = (mesh_address(one.id()), mesh_address(two.id()));
    let mut request = b"\x80\0\0\0\0\x01\0\x01".to_vec();
    let sum = crate::node::services::icmp::checksum(&request, from, to);
    request[2..4].copy_from_slice(&sum.to_be_bytes());
    let request = [&[2], &request[..]].concat();
    connection.quic().send_datagram(request.into()).unwrap();
    settle().await;
    assert_eq!(answers(), 1);
    for stray in [&[99, 1][..], &[1, 0, 7], &[2, 128, 0], &[]] {
        let stray = stray.to_vec().into();
        connection.quic().send_datagram(stray).unwrap();
    }
    settle().await;
    assert_eq!(answers(), 1);
    assert!(!connection.is_closed());
}

// spec: MCON#open-connections
#[tokio::test(start_paused = true)]
async fn a_node_with_no_connection_opens_one_for_a_service() {
    let mesh = Mesh::new(&[HOST_SIGNER, DEVICE_MEMBER]);
    let mut one = mesh.node(1);
    one.node.offer(vec![sync()]);
    let two = mesh.start(mesh.setup(2).knowing([reached(1, address(1), false)]));

    // Several at once are over one connection.
    let asking = [0, 1, 2].map(|_| two.asks(&one, SYNC, Protocol::Tcp));
    let mut open = Vec::new();
    for _ in &asking {
        open.push(one.requested().await.accept().await.unwrap());
    }
    for asking in asking {
        assert!(asking.await.unwrap().is_ok());
    }
    assert_eq!(two.node.connections().len(), 1);

    let began = Instant::now();
    mesh.network.rule(|_| Fate::Drop);
    for connection in two.node.connections() {
        connection.close();
    }
    let answered = two.asks(&one, SYNC, Protocol::Tcp).await.unwrap();
    assert_eq!(why_not(answered), refused(Refusal::NodeUnreachable, None));
    assert_eq!(began.elapsed(), ANSWER_LIMIT);

    let stranger = two.node.connect_service(id(9), SYNC, Protocol::Tcp).await;
    assert_eq!(why_not(stranger), refused(Refusal::NodeUnreachable, None));
}

// spec: MCON#open-connections
#[tokio::test(start_paused = true)]
async fn a_request_goes_over_the_next_connection_where_one_is_lost() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, mut two) = (mesh.node(1), mesh.node(2));
    two.node.offer(vec![sync()]);
    one.reach(&two).await.unwrap();
    settle().await;
    let newest = one.reach(&two).await.unwrap();

    let asking = one.asks(&two, SYNC, Protocol::Tcp);
    let mut request = two.requested().await;
    newest.close();
    request.withdrawn().await;
    let _open = two.requested().await.accept().await.unwrap();
    assert!(asking.await.unwrap().is_ok());
}

/// A host with a connection to another that has been killed since, by whether
/// it opened that itself, and what is left of the other.
async fn left_by_a_killed_host(
    mesh: &Mesh,
    [stays, killed]: [u8; 2],
    opens: bool,
) -> (Running, Connection, Setup) {
    let (one, two) = (mesh.node(stays), mesh.node(killed));
    match opens {
        true => one.reach(&two).await.unwrap(),
        false => two.reach(&one).await.unwrap(),
    };
    settle().await;
    let old = one.node.connections().pop().unwrap();
    // Nothing that it says as it goes gets anywhere.
    let ends = [stays, killed].map(address);
    mesh.network.cut(ends[0], ends[1]);
    let state = two.state.clone();
    drop(two);
    tokio::time::sleep(Duration::from_secs(1)).await;
    mesh.network.link(ends[0], ends[1], Link::default());
    let setup = mesh.setup(killed);
    (one, old, Setup { state, ..setup })
}

/// The next request, which is to come long before the old connection times out.
async fn asked_soon(node: &mut Running) -> Request {
    let asked = tokio::time::timeout(Duration::from_secs(1), node.requested());
    asked.await.expect("it was asked")
}

const KILLED: [([u8; 2], bool); 4] = [
    ([1, 2], true),
    ([1, 2], false),
    ([2, 1], true),
    ([2, 1], false),
];

// spec: MWIR#connections-over-several-paths
#[tokio::test(start_paused = true)]
async fn a_request_goes_to_a_host_that_was_killed_as_soon_as_it_is_back() {
    for (ends, opens) in KILLED {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
        let (one, old, setup) = left_by_a_killed_host(&mesh, ends, opens).await;
        let mut two = mesh.start(setup);
        two.node.offer(vec![sync()]);
        two.reach(&one).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;

        let asking = one.asks(&two, SYNC, Protocol::Tcp);
        let request = asked_soon(&mut two).await;
        let _open = request.accept().await.unwrap();
        assert!(asking.await.unwrap().is_ok());
        assert_eq!(one.offered(&two).await, ["tamanu-sync"]);
        assert!(!old.is_closed(), "nobody knows that it is dead");
    }
}

// spec: MWIR#connections-over-several-paths
#[tokio::test(start_paused = true)]
async fn what_waits_on_a_host_that_was_killed_is_asked_again_once_it_is_back() {
    for (ends, opens) in KILLED {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
        let (one, old, setup) = left_by_a_killed_host(&mesh, ends, opens).await;
        let (node, killed) = (one.node.clone(), id(ends[1]));
        let asking =
            tokio::spawn(async move { node.connect_service(killed, SYNC, Protocol::Tcp).await });
        let node = one.node.clone();
        let querying = tokio::spawn(async move { node.services_of(killed).await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(old.carries().load(Ordering::Relaxed), 2);

        let mut two = mesh.start(setup);
        two.node.offer(vec![sync()]);
        two.reach(&one).await.unwrap();
        let request = asked_soon(&mut two).await;
        let _open = request.accept().await.unwrap();
        assert!(asking.await.unwrap().is_ok());
        assert_eq!(querying.await.unwrap().unwrap().len(), 1);
        assert!(!old.is_closed(), "nobody knows that it is dead");
    }
}

// spec: MWIR#connections-over-several-paths
#[tokio::test(start_paused = true)]
async fn a_request_stays_where_it_is_when_only_this_end_has_new_mesh_keys() {
    let (_mesh, one, mut two) = pair(vec![sync()]).await;
    let asking = one.asks(&two, SYNC, Protocol::Tcp);
    let mut request = two.requested().await;
    one.node.inner.renew_mesh_keys().unwrap();
    one.reach(&two).await.unwrap();
    let withdrawn = tokio::time::timeout(Duration::from_secs(5), request.withdrawn());
    assert!(withdrawn.await.is_err());
    let _open = request.accept().await.unwrap();
    assert!(asking.await.unwrap().is_ok());
}

#[derive(Default)]
struct Wakes(AtomicUsize);

impl Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

// spec: MWIR#connections-over-several-paths
#[tokio::test(start_paused = true)]
async fn what_waits_for_an_answer_is_woken_only_by_the_peer_it_waits_on() {
    let mesh = Mesh::new(&[HOST_SIGNER; 3]);
    let (one, two, three) = (mesh.node(1), mesh.node(2), mesh.node(3));
    let connection = one.reach(&two).await.unwrap();
    one.reach(&three).await.unwrap();
    settle().await;

    let wakes = Arc::new(Wakes::default());
    let waker = Waker::from(wakes.clone());
    let context = &mut Context::from_waker(&waker);
    let asking = std::future::pending::<Result<(), Silent>>();
    let mut waiting = pin!(one.node.inner.until_outdone(&connection, asking));
    assert!(waiting.as_mut().poll(context).is_pending());

    // Another peer being back, or this one connecting again, is nothing to it.
    three.node.inner.renew_mesh_keys().unwrap();
    three.reach(&one).await.unwrap();
    two.reach(&one).await.unwrap();
    settle().await;
    assert_eq!(wakes.0.load(Ordering::Relaxed), 0);

    two.node.inner.renew_mesh_keys().unwrap();
    two.reach(&one).await.unwrap();
    settle().await;
    assert!(wakes.0.load(Ordering::Relaxed) > 0);
    let outdone = waiting.as_mut().poll(context);
    assert!(matches!(outdone, Poll::Ready(Err(Silent::Outdone))));
}

// spec: MCON#open-connections
#[tokio::test(start_paused = true)]
async fn a_connection_that_carries_a_service_is_not_closed_for_having_another() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.start(mesh.finder(1));
    let mut two = mesh.start(mesh.finder(2));
    two.node.offer(vec![sync()]);
    one.reach(&two).await.unwrap();
    let (mut client, mut target, _) = joined(&one, &mut two).await;
    let mut open = one.node.connections();
    open.retain(|connection| connection.carries().load(Ordering::Relaxed) > 0);
    let older = open.pop().unwrap();
    settle().await;
    one.reach(&two).await.unwrap();

    tokio::time::sleep(HOUR).await;
    assert!(!older.is_closed());
    assert_eq!(one.node.connections().len(), 2);
    client.says(b"still here", &mut target).await;

    client.stream.shutdown().await.unwrap();
    target.stream.shutdown().await.unwrap();
    settle().await;
    assert!(older.is_closed());
    assert_eq!(one.node.connections().len(), 1);
}

// spec: MSVC#traffic
#[tokio::test(start_paused = true)]
async fn targets_that_have_stalled_hold_up_nothing_else() {
    let (_mesh, one, mut two) = pair(vec![sync()]).await;
    let mut stalled = Vec::new();
    for _ in 0..200 {
        let (client, target, _) = joined(&one, &mut two).await;
        let App { mut stream, .. } = client;
        tokio::spawn(async move { stream.write_all(&vec![7; 1 << 16]).await });
        stalled.push(target);
    }
    settle().await;
    let (mut client, mut target, _) = joined(&one, &mut two).await;
    client.says(&[1; 500_000], &mut target).await;

    let addresses = vec![address(77)];
    let announces = Announces {
        addresses: addresses.clone(),
        ..Announces::default()
    };
    one.node.announce(announces).unwrap();
    settle().await;
    let announced = two.node.announced(one.id()).unwrap();
    assert_eq!(announced.addresses, addresses, "statements go ahead");
}
