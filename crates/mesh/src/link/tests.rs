use std::sync::atomic::{AtomicUsize, Ordering};

use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

use super::*;

const PEER: &str = "[fd6d:6573:6800:0:1:2:3:4]:443";
const SOON: Duration = Duration::from_secs(5);

fn at(address: &str) -> SocketAddrV6 {
    address.parse().unwrap()
}

/// Two devices, each of which gets what is sent on the other.
pub(crate) fn wire() -> (OwnedFd, OwnedFd) {
    let kind = SocketType::SEQPACKET;
    socketpair(AddressFamily::UNIX, kind, SocketFlags::CLOEXEC, None).unwrap()
}

/// A link over a device that never goes away.
pub(crate) fn over(device: OwnedFd) -> (Link, mpsc::Receiver<Arrived>) {
    let mut device = Some(device);
    Link::start(move || device.take().ok_or(io::ErrorKind::NotFound.into())).unwrap()
}

struct Ends {
    app: Link,
    mesh: Link,
    arrived: mpsc::Receiver<Arrived>,
}

/// An app's end, and one that has the peer's service linked.
async fn joined() -> Ends {
    let (one, other) = wire();
    let (app, _) = over(one);
    let (mesh, arrived) = over(other);
    for link in [&app, &mesh] {
        let mut problem = link.problem();
        timeout(SOON, problem.wait_for(Option::is_none))
            .await
            .unwrap()
            .unwrap();
    }
    mesh.lead_to([(at(PEER), Protocol::Tcp), (at(PEER), Protocol::Udp)].into());
    Ends { app, mesh, arrived }
}

const APP: Ipv6Addr = Ipv6Addr::new(0xfd5e, 0, 0, 1, 0, 0, 0, 2);

impl Ends {
    async fn asked(&mut self) -> Asked {
        match timeout(SOON, self.arrived.recv()).await.unwrap() {
            Some(Arrived::Tcp(asked)) => asked,
            _ => panic!("not TCP"),
        }
    }

    async fn open(&mut self) -> (LinkStream, LinkStream) {
        let app = self.app.connect(APP, at(PEER));
        let mesh = async { self.arrived.recv().await };
        let (app, mesh) = timeout(SOON, async {
            tokio::join!(app, async {
                match mesh.await {
                    Some(Arrived::Tcp(asked)) => asked.accept(),
                    _ => panic!("not TCP"),
                }
            })
        })
        .await
        .unwrap();
        (app.unwrap(), mesh)
    }
}

// spec: MSVC#traffic
#[tokio::test]
async fn a_client_is_connected_only_once_it_is_accepted() {
    let mut ends = joined().await;
    let app = ends.app.clone();
    let connecting = app.connect(APP, at(PEER));
    tokio::pin!(connecting);
    // Long enough to have asked again.
    let waited = timeout(Duration::from_millis(1500), &mut connecting).await;
    assert!(waited.is_err(), "nothing has accepted");
    let asked = ends.asked().await;
    assert_eq!(asked.to(), at(PEER));
    let mut mesh = asked.accept();
    mesh.write_all(b"first").await.unwrap();
    let mut app = timeout(SOON, connecting).await.unwrap().unwrap();
    let mut heard = [0; 5];
    app.read_exact(&mut heard).await.unwrap();
    assert_eq!(&heard, b"first");
    assert!(ends.arrived.try_recv().is_err(), "it asked once");
}

// spec: MSVC#traffic
#[tokio::test]
async fn a_client_is_refused_at_once() {
    let mut ends = joined().await;
    for to in [
        "[fd6d:6573:6800:0:1:2:3:4]:80",
        "[fd6d:6573:6800:0:1:2:3:5]:443",
    ] {
        let refused = timeout(SOON, ends.app.connect(APP, at(to))).await.unwrap();
        assert!(refused.is_err(), "there is no link there");
    }
    let connecting = ends.app.connect(APP, at(PEER));
    let arrived = &mut ends.arrived;
    let refusing = async { drop(arrived.recv().await.unwrap()) };
    let (refused, ()) = timeout(SOON, async { tokio::join!(connecting, refusing) })
        .await
        .unwrap();
    assert!(refused.is_err());

    // One that is turned down can come again.
    ends.open().await;
}

// spec: MSVC#traffic
#[tokio::test]
async fn a_port_that_is_taken_is_drawn_again() {
    let mut ends = joined().await;
    let ports = [40_000, 40_000];
    ends.app.0.next_ports.lock().unwrap().extend(ports);
    let _first = ends.open().await;
    let _second = ends.open().await;
    assert!(ends.app.0.next_ports.lock().unwrap().is_empty());
}

// spec: MSVC#traffic
#[tokio::test]
async fn each_direction_carries_everything_and_ends_by_itself() {
    let mut ends = joined().await;
    let (mut app, mut mesh) = ends.open().await;
    let was_reset = mesh.was_reset();
    app.write_all(b"question").await.unwrap();
    app.shutdown().await.unwrap();
    let mut heard = Vec::new();
    mesh.read_to_end(&mut heard).await.unwrap();
    assert_eq!(heard, b"question");

    let answer: Vec<u8> = (0..3_000_000u32).map(|n| (n >> 7) as u8).collect();
    let sending = async {
        mesh.write_all(&answer).await.unwrap();
        mesh.shutdown().await.unwrap();
    };
    let mut heard = Vec::new();
    let reading = app.read_to_end(&mut heard);
    let ((), read) = timeout(SOON, async { tokio::join!(sending, reading) })
        .await
        .unwrap();
    read.unwrap();
    assert!(heard == answer);
    let reset = timeout(Duration::from_millis(200), was_reset).await;
    assert!(reset.is_err(), "it finished");
}

// spec: MSVC#traffic
#[tokio::test]
async fn a_reset_reaches_the_other_end() {
    let mut ends = joined().await;
    let (app, mut mesh) = ends.open().await;
    let was_reset = mesh.was_reset();
    // Even one that has stopped reading, with something still to be sent to it.
    let _ = timeout(Duration::from_millis(200), mesh.write_all(&[7; 1 << 20])).await;
    app.reset();
    timeout(SOON, was_reset).await.unwrap();
    assert!(mesh.write_all(b"more").await.is_err());

    let (mut app, mesh) = ends.open().await;
    drop(mesh);
    let read = timeout(SOON, app.read(&mut [0])).await.unwrap();
    assert_eq!(read.unwrap_err().kind(), io::ErrorKind::ConnectionReset);
}

// spec: MWIR#udp-connections
#[tokio::test]
async fn a_udp_client_is_known_by_its_first_packet() {
    let mut ends = joined().await;
    let mut app = ends.app.talk(APP, at(PEER));
    app.send(b"first");
    app.send(&[7; 20_000]);
    let Some(Arrived::Udp(mut mesh)) = timeout(SOON, ends.arrived.recv()).await.unwrap() else {
        panic!("not UDP");
    };
    assert_eq!(mesh.to(), at(PEER));
    assert_eq!(timeout(SOON, mesh.receive()).await.unwrap(), &b"first"[..]);
    assert_eq!(
        timeout(SOON, mesh.receive()).await.unwrap(),
        &[7; 20_000][..]
    );
    mesh.send(b"answer");
    assert_eq!(timeout(SOON, app.receive()).await.unwrap(), &b"answer"[..]);

    // Once it is let go of, the client's next packet is another first one.
    drop(mesh);
    app.send(b"again");
    let again = timeout(SOON, ends.arrived.recv()).await.unwrap();
    assert!(matches!(again, Some(Arrived::Udp(_))));

    let elsewhere = ends.app.talk(APP, at("[fd6d:6573:6800:0:1:2:3:4]:80"));
    elsewhere.send(b"no link there");
    let none = timeout(Duration::from_millis(200), ends.arrived.recv()).await;
    assert!(none.is_err());
}

// spec: INFRA#mesh-link-endpoint
#[tokio::test]
async fn the_link_endpoint_accepts_and_closes_and_says_nothing() {
    let ends = joined().await;
    ends.mesh.lead_to(Links::new());
    let mut app = timeout(SOON, ends.app.connect(APP, LINK_ENDPOINT))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(timeout(SOON, app.read(&mut [0])).await.unwrap().unwrap(), 0);
}

#[tokio::test]
async fn a_device_that_goes_away_is_attached_to_again() {
    let (sender, devices) = std::sync::mpsc::channel::<OwnedFd>();
    let (one, other) = wire();
    sender.send(one).unwrap();
    let tries = Arc::new(AtomicUsize::new(0));
    let counted = tries.clone();
    let (link, _arrived) = Link::start(move || {
        counted.fetch_add(1, Ordering::Relaxed);
        devices
            .try_recv()
            .map_err(|_| io::ErrorKind::NotFound.into())
    })
    .unwrap();
    let mut problem = link.problem();
    timeout(SOON, problem.wait_for(Option::is_none))
        .await
        .unwrap()
        .unwrap();

    let connecting = link.connect(APP, at(PEER));
    let losing = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(other);
    };
    let (lost, ()) = timeout(SOON, async { tokio::join!(connecting, losing) })
        .await
        .unwrap();
    assert!(lost.is_err());
    timeout(SOON, problem.wait_for(Option::is_some))
        .await
        .unwrap()
        .unwrap();
    let (another, _held) = wire();
    sender.send(another).unwrap();
    timeout(SOON, problem.wait_for(Option::is_none))
        .await
        .unwrap()
        .unwrap();
    assert!(tries.load(Ordering::Relaxed) >= 2);
}

// spec: MADR#mesh-addresses
#[test]
fn the_runtime_routes_the_addresses_that_nodes_have() {
    let node = grove::id::NodeId::from_bytes([0xff; 32]);
    let address = grove::address::mesh_address(node);
    assert!(seedling_core::system::mesh_link::MESH_PREFIX.contains(&address));
    assert!(seedling_core::system::mesh_link::MESH_PREFIX.contains(LINK_ENDPOINT.ip()));
}
