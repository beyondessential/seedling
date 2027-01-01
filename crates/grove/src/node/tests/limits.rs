//! How much a peer, or a stranger, can have a node hold.

use tokio::time::timeout;

use super::*;
use crate::node::{
    LimitsError,
    held::{Asks, Holdings, decode_buckets},
    streams::{kind, read_kind},
};

const SHORT: Duration = Duration::from_millis(500);

/// Send on a stream for as long as anything goes, and say how much did.
async fn fill(stream: &mut noq::SendStream, begun: Vec<u8>) -> usize {
    let mut sent = 0;
    let mut next = begun;
    while sent < MOST
        && let Ok(Ok(len)) = timeout(SHORT, stream.write(&next)).await
    {
        sent += len;
        next = vec![0; (64 << 10).min(MOST - sent)];
    }
    sent
}

/// What keeps a [long statement](long_statement) from being the whole of one.
const MOST: usize = 1_048_000;

/// The start of a statement stream, up to within a statement as long as any can
/// be.
fn long_statement() -> Vec<u8> {
    let mut begun = vec![kind::STATEMENTS as u8, 0x82, 0xf6, 0x5a];
    begun.extend((1_048_576_u32 - 16).to_be_bytes());
    begun
}

// spec: MWIR#untrusted-nodes
#[tokio::test(start_paused = true)]
async fn a_stranger_can_have_only_so_much_wait() {
    let mesh = Mesh::new(&[HOST_SIGNER]);
    let (one, stranger) = (mesh.node(1), mesh.stranger(9));
    let connection = open_with(&stranger, &one, Handshake::client).await.unwrap();

    let summary = Holdings::new(std::iter::empty()).summary(Asks::Both);
    let compared = [vec![kind::HELD_STATEMENTS as u8], summary.encode()].concat();
    let (mut streams, mut sent) = (Vec::new(), 0);
    for begun in std::iter::repeat([long_statement(), compared]).flatten() {
        let Ok(stream) = timeout(SHORT, connection.open_uni()).await else {
            break;
        };
        let mut stream = stream.unwrap();
        // What a statement stream holds is read, up to the longest there is.
        sent += fill(&mut stream, begun).await;
        streams.push(stream);
    }
    while let Ok(stream) = timeout(SHORT, connection.open_bi()).await {
        let (mut stream, receive) = stream.unwrap();
        sent += fill(&mut stream, vec![kind::TCP as u8]).await;
        streams.push(stream);
        drop(receive);
    }
    assert!(connection.close_reason().is_none());
    assert!(streams.len() <= 16, "{} streams", streams.len());
    assert!(sent <= 7 << 20, "{sent} bytes");
}

// spec: MWIR#statement-streams
#[tokio::test(start_paused = true)]
async fn streams_past_the_limit_for_their_kind_wait_and_are_read() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let connection = two.reach(&one).await.unwrap();
    settle().await;

    let mut open = Vec::new();
    for _ in 0..10 {
        open.push(send_stream(&connection, &[vec![kind::STATEMENTS as u8]]).await);
    }
    let key = identity(2).public().clone();
    let good = signed_secret(2, 1);
    let passed = encode_passed(Some(key.encoded()), good.encoded());
    let mut last = send_stream(&connection, &[vec![kind::STATEMENTS as u8], passed]).await;
    settle().await;
    assert_eq!(one.holds(), 1, "it waits its turn");

    for stream in &mut open {
        stream.finish().unwrap();
    }
    last.finish().unwrap();
    settle().await;
    assert_eq!(one.holds(), 2);
    assert!(!connection.is_closed());
}

// spec: MWIR#what-is-sent
#[tokio::test(start_paused = true)]
async fn a_summary_that_is_too_long_is_taken_as_unreadable_before_its_end() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
    let (one, two) = (mesh.node(1), mesh.node(2));
    let connection = open_with(&two, &one, Handshake::client).await.unwrap();
    // It says that the hashes of its main set take a megabyte, and stops there.
    let mut stream = connection.open_uni().await.unwrap();
    let said = [kind::HELD_STATEMENTS as u8, 0x83, 2, 0x5a, 0, 0x10, 0, 0];
    stream.write_all(&said).await.unwrap();

    let listed = async {
        loop {
            let stream = connection.accept_uni().await.unwrap();
            let (begun, mut stream) = read_kind(stream).await.unwrap();
            if begun == Some(kind::HELD_STATEMENTS) {
                let _summary = cbor::read_item(&mut stream, 10_000).await.unwrap();
                break cbor::read_item(&mut stream, 10_000).await.unwrap();
            }
        }
    };
    let listed = timeout(Duration::from_secs(5), listed).await.unwrap();
    let every: BTreeSet<_> = (0..=u8::MAX).collect();
    assert_eq!(decode_buckets(listed.as_deref()), [every.clone(), every]);
    let refused = timeout(Duration::from_secs(5), stream.stopped()).await;
    assert!(matches!(refused, Ok(Ok(Some(_)))));
}

// spec: MWIR#paths-through-relays
#[test]
fn limits_have_to_leave_room_for_paths() {
    let limits = Limits {
        streams: 512,
        ..Limits::default()
    };
    assert_eq!(
        limits.check(),
        Err(LimitsError::TooFewStreams {
            streams: 512,
            paths_each: 512
        })
    );
    let fewer = Limits {
        paths_each: 128,
        ..limits
    };
    assert_eq!(fewer.check(), Ok(()));
    let none = Limits {
        connections: 0,
        ..fewer
    };
    assert!(matches!(none.check(), Err(LimitsError::OutOfRange { .. })));
}

#[tokio::test(start_paused = true)]
async fn a_node_has_only_so_many_connections_and_no_peer_has_them_all() {
    let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER, HOST_SIGNER]);
    let mut setup = mesh.setup(1);
    setup.limits.connections = 3;
    setup.limits.connections_each = 2;
    let one = mesh.start(setup);
    let (two, three) = (mesh.node(2), mesh.node(3));
    let mut opened = Vec::new();
    for _ in 0..4 {
        opened.push(two.reach(&one).await.unwrap());
        settle().await;
    }
    let open = |of: &[Connection]| of.iter().filter(|one| !one.is_closed()).count();
    assert_eq!(open(&opened), 2);
    assert!(!opened[3].is_closed(), "the latest goes on");

    let first = three.reach(&one).await.unwrap();
    let unanswered = three.reach(&one).await.unwrap_err();
    assert!(matches!(unanswered, ConnectError::NoAnswer), "{unanswered}");
    two.node.close().await;
    settle().await;
    three.reach(&one).await.unwrap();
    assert!(!first.is_closed());
}

// spec: MWIR#connections-over-several-paths
#[tokio::test(start_paused = true)]
async fn the_connection_closed_for_being_one_too_many_has_the_oldest_counters() {
    for (limited, other) in [(1, 2), (2, 1)] {
        let mesh = Mesh::new(&[HOST_SIGNER, HOST_SIGNER]);
        let mut setup = mesh.setup(limited);
        setup.limits.connections_each = 2;
        let (one, two) = (mesh.start(setup), mesh.node(other));
        let oldest = one.reach(&two).await.unwrap();
        settle().await;
        two.node.inner.renew_mesh_keys().unwrap();
        let newer = [two.reach(&one).await.unwrap(), {
            settle().await;
            two.reach(&one).await.unwrap()
        }];
        settle().await;
        assert!(oldest.is_closed());
        assert!(newer.iter().all(|connection| !connection.is_closed()));
    }
}
