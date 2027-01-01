//! What a node does about the streams that are refused, with its peer played by
//! the test.

use noq::VarInt;
use tokio::time::timeout;

use super::{
    services::{SYNC, TIME},
    *,
};
use crate::{
    cbor::read_item,
    node::streams::{
        Reader, Signers, accept_admission, encode_kind, kind, read_kind, receive_refusal,
    },
    service::{Datagram, Protocol},
    testing::Link,
};

const OTHER: VarInt = VarInt::from_u32(0);
const UNKNOWN_KIND: VarInt = VarInt::from_u32(1);
const UNDECODABLE: VarInt = VarInt::from_u32(2);

/// The far end of a connection, which says nothing of its own accord.
pub(super) struct Far {
    pub(super) quic: noq::Connection,
    /// The streams that have been opened to it and not been asked for.
    others: Vec<(u64, Reader)>,
}

impl Far {
    pub(super) async fn connect(from: &Running, to: &Running) -> Self {
        let inner = &from.node.inner;
        let tls = inner.handshake(from.id(), None).client();
        let connecting = inner
            .transport
            .connect(address(to.host), first_secret(), None, tls);
        Self {
            quic: connecting.unwrap().await.unwrap(),
            others: Vec::new(),
        }
    }

    /// The next stream of a kind, and how long it was in coming.
    async fn next(&mut self, wanted: u64) -> Option<(Reader, Duration)> {
        let begun = Instant::now();
        loop {
            if let Some(at) = self.others.iter().position(|(kind, _)| *kind == wanted) {
                return Some((self.others.remove(at).1, begun.elapsed()));
            }
            let stream = timeout(Duration::from_secs(150), self.quic.accept_uni()).await;
            let (kind, stream) = read_kind(stream.ok()?.unwrap()).await.unwrap();
            self.others.push((kind.unwrap(), stream));
        }
    }

    /// Say that it holds the same, so that nothing is sent for the comparison
    /// to have found.
    async fn holds_the_same(&mut self) {
        let (mut theirs, _) = self.next(kind::HELD_STATEMENTS).await.unwrap();
        let summary = read_item(&mut theirs, 70_000).await.unwrap().unwrap();
        let mut held = self.quic.open_uni().await.unwrap();
        let none = cbor::encode(|out| out.array(2)?.bytes(&[])?.bytes(&[]).map(drop));
        let said = [encode_kind(kind::HELD_STATEMENTS), summary, none].concat();
        held.write_all(&said).await.unwrap();
    }

    /// Have a node connect to a UDP service here, and give what it then has with
    /// the stream that it was answered on.
    async fn opens_udp(&self, node: &Running, here: &Running) -> (UdpTraffic, noq::SendStream) {
        let asking = node.asks(here, TIME, Protocol::Udp);
        let (mut answers, _asked) = self.quic.accept_bi().await.unwrap();
        let open = hex::decode("a20100026474696d65").unwrap();
        answers.write_all(&open).await.unwrap();
        match asking.await.unwrap().unwrap().open {
            Open::Udp(near) => (near, answers),
            _ => panic!("not UDP"),
        }
    }
}

fn by_one(statement: Statement) -> Signed {
    Signed {
        key: identity(1).public().clone().into(),
        statement,
    }
}

/// The statements that come on a stream until nothing more does.
async fn read_all(stream: &mut Reader) -> Vec<Signed> {
    let mut signers = Signers::default();
    let mut read = Vec::new();
    while let Ok(Ok(Some(passed))) =
        timeout(Duration::from_millis(500), read_item(stream, 1 << 20)).await
    {
        // Each signer's key has to have come on this same stream.
        read.push(signers.read(&passed).unwrap().expect("a statement"));
    }
    read
}

// spec: MWIR#streams
// spec: MWIR#statement-streams
#[tokio::test(start_paused = true)]
async fn a_refused_statement_stream_is_followed_by_another() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let mut far = Far::connect(&two, &one).await;
    far.holds_the_same().await;
    let (mut stream, _) = far.next(kind::STATEMENTS).await.unwrap();

    let mut waits = Vec::new();
    for number in 1..=2 {
        let said = by_one(signed_secret(1, number));
        one.takes_in(said.clone());
        one.node.inner.changed();
        assert_eq!(read_all(&mut stream).await, [said]);
        stream.into_inner().stop(OTHER).unwrap();
        // It is followed by another whether or not there is anything to send.
        let (next, waited) = far.next(kind::STATEMENTS).await.unwrap();
        stream = next;
        waits.push(waited.as_secs());
    }
    assert_eq!(waits, [1, 2]);

    // One refused for its kind is followed by none.
    stream.into_inner().stop(UNKNOWN_KIND).unwrap();
    one.takes_in(by_one(signed_secret(1, 3)));
    one.node.inner.changed();
    assert!(far.next(kind::STATEMENTS).await.is_none());
    assert!(far.quic.close_reason().is_none());
}

// spec: MWIR#streams
// spec: MWIR#routes
#[tokio::test(start_paused = true)]
async fn a_stream_of_routes_refused_for_its_kind_is_followed_by_none() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let mut far = Far::connect(&two, &one).await;
    let (stream, _) = far.next(kind::ROUTES).await.unwrap();
    stream.into_inner().stop(OTHER).unwrap();
    let (stream, waited) = far.next(kind::ROUTES).await.unwrap();
    assert_eq!(waited.as_secs(), 1);
    stream.into_inner().stop(UNKNOWN_KIND).unwrap();
    assert!(far.next(kind::ROUTES).await.is_none());
}

// spec: MWIR#statement-streams
#[tokio::test(start_paused = true)]
async fn more_signers_than_a_stream_may_name_go_on_another() {
    // A test node names twelve on each.
    let mesh = Mesh::new(&[HOST_SIGNER; 30]);
    let said: Vec<_> = (3..=30)
        .map(|seed| Signed {
            key: identity(seed).public().clone().into(),
            statement: signed_secret(seed, 1),
        })
        .collect();
    let changes = said.iter().cloned().map(Change::Statement);
    let one = mesh.start(mesh.setup(1).knowing(changes));
    let two = mesh.node(2);
    let mut far = Far::connect(&two, &one).await;
    let mut signers = Vec::new();
    for named in [12, 12, 6] {
        let (mut stream, _) = far.next(kind::STATEMENTS).await.unwrap();
        // Nothing comes before the comparison has been given up.
        tokio::time::sleep(Duration::from_secs(31)).await;
        let on_this: BTreeSet<_> = read_all(&mut stream)
            .await
            .iter()
            .map(|signed| signed.statement.signer())
            .collect();
        assert_eq!(on_this.len(), named);
        signers.extend(on_this);
    }
    assert_eq!(signers.len(), 30, "none is named twice");
}

// spec: MWIR#closing-connections
#[tokio::test(start_paused = true)]
async fn what_had_arrived_when_a_connection_closed_is_still_acted_on() {
    // Which of two things a node sees to first can be left to chance.
    for _ in 0..12 {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
        let (one, two) = (mesh.node(1), mesh.node(2));
        let far = Far::connect(&two, &one).await;
        settle().await;

        // What is sent over the slow link holds up what comes after it, so that
        // the two arrive together.
        let between = |delay| {
            let link = Link {
                delay: Duration::from_millis(delay),
                ..Link::default()
            };
            mesh.network.link(address(1), address(2), link);
        };
        between(50);
        let departure = Membership::departure(id(2), HOST_SIGNER);
        let departure = Signed::by(&identity(2), Content::Membership(departure));
        let passed = encode_passed(Some(departure.key.encoded()), departure.statement.encoded());
        let mut stream = far.quic.open_uni().await.unwrap();
        let said = [encode_kind(kind::STATEMENTS), passed].concat();
        stream.write_all(&said).await.unwrap();
        stream.finish().unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        between(0);
        far.quic.close(VarInt::from_u32(3), b"");
        settle().await;
        assert_eq!(one.node.standing(id(2)), Standing::Departed);
    }
}

// spec: MWIR#closing-connections
// spec: MSHM#leaving
#[tokio::test(start_paused = true)]
async fn a_peer_has_time_to_read_a_departure_before_the_connection_goes() {
    for closes in [true, false] {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
        let (one, two) = (mesh.node(1), mesh.node(2));
        let mut far = Far::connect(&two, &one).await;
        // The stream that stays open, which waits for the comparison.
        let _passing = far.next(kind::STATEMENTS).await.unwrap();

        let begun = Instant::now();
        let hears = async {
            tokio::time::sleep(Duration::from_millis(700)).await;
            assert!(far.quic.close_reason().is_none());
            let (mut stream, _) = far.next(kind::STATEMENTS).await.unwrap();
            let heard = read_item(&mut stream, 1 << 20).await.unwrap().unwrap();
            let heard = Signers::default().read(&heard).unwrap().unwrap();
            let departure = Membership::departure(id(1), HOST_SIGNER);
            assert_eq!(heard.statement.membership(), Some(&departure));
            if closes {
                far.quic.close(Closing::Refused.code(), b"");
            }
        };
        let leaves = async {
            let left = one.node.leave(id(20), true, &Asker::NOBODY).await;
            assert_eq!(left.unwrap().told, Some(vec![id(2)]));
            begun.elapsed()
        };
        let (waited, ()) = tokio::join!(leaves, hears);
        // One that has acted on it is waited for no longer.
        let expected = if closes { 700..900 } else { 1_000..1_200 };
        assert!(expected.contains(&waited.as_millis()), "{waited:?}");
    }
}

// spec: MWIR#streams
#[tokio::test(start_paused = true)]
async fn what_cannot_be_read_ahead_of_a_refusal_or_an_admission_is_refused() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let far = Far::connect(&two, &one).await;
    settle().await;
    let connection = one.node.connections().remove(0);

    let refusals = async {
        for begun in [&[0x6a][..], &[0xff], &[0x01, 0xff]] {
            let mut stream = connection.quic().open_uni().await.unwrap();
            stream.write_all(begun).await.unwrap();
            let stopped = timeout(Duration::from_secs(5), stream.stopped()).await;
            assert_eq!(stopped.unwrap().unwrap(), Some(UNDECODABLE), "{begun:x?}");
        }
        let mut stream = connection.quic().open_uni().await.unwrap();
        stream.write_all(&[0x01, 0x41, 7]).await.unwrap();
        stream
    };
    let (statement, _stream) = tokio::join!(receive_refusal(&far.quic), refusals);
    assert_eq!(statement, [0x41, 7]);

    let admissions = async {
        let (mut send, mut receive) = connection.quic().open_bi().await.unwrap();
        send.write_all(&[0x6a]).await.unwrap();
        let stopped = timeout(Duration::from_secs(5), send.stopped()).await;
        assert_eq!(stopped.unwrap().unwrap(), Some(UNDECODABLE));
        let reset = receive.received_reset().await.unwrap();
        assert_eq!(reset, Some(UNDECODABLE));
        let (mut send, receive) = connection.quic().open_bi().await.unwrap();
        send.write_all(&encode_kind(kind::ADMISSION)).await.unwrap();
        (send, receive)
    };
    let (accepted, _stream) = tokio::join!(accept_admission(&far.quic), admissions);
    accepted.unwrap();
}

// spec: MWIR#streams
#[tokio::test(start_paused = true)]
async fn a_query_refused_for_its_kind_is_not_asked_again_there() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let far = Far::connect(&two, &one).await;
    settle().await;
    let asks = async || one.node.services_of(two.id()).await;
    let answers = async {
        let (mut send, receive) = far.quic.accept_bi().await.unwrap();
        let (begun, _receive) = read_kind(receive).await.unwrap();
        assert_eq!(begun, Some(kind::SERVICE_QUERY));
        send.reset(UNKNOWN_KIND).unwrap();
    };
    let (asked, ()) = tokio::join!(asks(), answers);
    assert_eq!(asked, None);
    assert_eq!(asks().await, None);
    let again = timeout(Duration::from_secs(5), far.quic.accept_bi()).await;
    assert!(again.is_err());
}

// spec: MWIR#streams
#[tokio::test(start_paused = true)]
async fn a_kind_refused_in_one_direction_alone_is_not_opened_again() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let far = Far::connect(&two, &one).await;
    settle().await;
    let ask = |wanted| {
        let (node, of) = (one.node.clone(), two.id());
        let asked = async move {
            match wanted {
                kind::TCP => node.connect_service(of, SYNC, Protocol::Tcp).await.is_ok(),
                kind::UDP => node.connect_service(of, TIME, Protocol::Udp).await.is_ok(),
                _ => node.inner.open_path(id(9), &[of]).await.is_ok(),
            }
        };
        tokio::spawn(timeout(Duration::from_secs(20), asked))
    };
    for wanted in [kind::TCP, kind::UDP, kind::PATH] {
        let asking = ask(wanted);
        let (_send, receive) = far.quic.accept_bi().await.unwrap();
        let (begun, receive) = read_kind(receive).await.unwrap();
        assert_eq!(begun, Some(wanted));
        // Nothing is said in the other direction.
        receive.into_inner().stop(UNKNOWN_KIND).unwrap();
        assert_ne!(asking.await.unwrap(), Ok(true));
        let again = ask(wanted);
        let opened = timeout(Duration::from_secs(30), far.quic.accept_bi()).await;
        assert!(opened.is_err(), "{wanted}");
        assert_eq!(again.await.unwrap(), Ok(false));
    }
}

// spec: MWIR#streams
// spec: MWIR#udp-connections
#[tokio::test(start_paused = true)]
async fn no_more_large_packets_are_sent_to_an_end_that_knows_none() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let mut far = Far::connect(&two, &one).await;
    settle().await;
    let (near, answers) = far.opens_udp(&one, &two).await;
    // All of it is written at once, and it is refused before the rest comes.
    let slow = Link {
        rate: Some(1_000_000),
        ..Link::default()
    };
    mesh.network.link(address(1), address(2), slow);
    near.sender().send(&[7; 60_000]);
    let (stream, _) = far.next(kind::LARGE_PACKET).await.unwrap();
    stream.into_inner().stop(UNKNOWN_KIND).unwrap();
    settle().await;
    near.sender().send(&[7; 2000]);
    assert!(far.next(kind::LARGE_PACKET).await.is_none());
    near.sender().send(b"small");
    let packet = far.quic.read_datagram().await.unwrap();
    let number = noq::VarInt::from(answers.id()).into_inner();
    assert_eq!(packet, Datagram::Packet(number, b"small").encode());
}

// spec: MWIR#streams
// spec: MWIR#udp-connections
#[tokio::test(start_paused = true)]
async fn a_large_packet_refused_before_all_of_it_is_written_is_the_last() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let one = mesh.node(1);
    // The second has room for its start alone while the first is not read.
    let mut setup = mesh.setup(2);
    setup.limits.stream_waiting = 1 << 16;
    setup.limits.waiting = 1 << 16;
    let two = mesh.start(setup);
    let mut far = Far::connect(&two, &one).await;
    settle().await;
    let (near, _answers) = far.opens_udp(&one, &two).await;
    near.sender().send(&[7; 50_000]);
    near.sender().send(&[7; 60_000]);
    let (_first, _) = far.next(kind::LARGE_PACKET).await.unwrap();
    let (second, _) = far.next(kind::LARGE_PACKET).await.unwrap();
    second.into_inner().stop(UNKNOWN_KIND).unwrap();
    settle().await;
    near.sender().send(&[7; 2000]);
    assert!(far.next(kind::LARGE_PACKET).await.is_none());
}
