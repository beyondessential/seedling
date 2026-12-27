//! What the kernel does with packets of the mesh under the rules, on a host
//! with one pod and one machine outside it.

use std::{
    fs::File,
    net::{SocketAddr, SocketAddrV6, UdpSocket},
    os::fd::AsFd,
    process::Command,
    time::{Duration, Instant},
};

use rustix::thread::{LinkNameSpaceType, move_into_link_name_space};
use seedling_core::system::{
    DataPlane,
    mesh_link::{LINK_ENDPOINT, MESH_LINK},
    types::{DataPlaneRules, ForwardProto, MountRule, ServiceDnatRule, ServiceRoute},
};

use crate::{data_plane::NftablesDataPlane, mesh_link::attach};

/// Set where the test is run again, on networks of its own.
const WITHIN: &str = "SEEDLING_TEST_WITHIN";

const NETWORKS: &str = "
set -e
mount -t tmpfs none /run
echo 1 > /proc/sys/net/ipv6/conf/all/forwarding
ip link set lo up
ip netns add pod
ip netns add outside
ip link add sdp-0001 type bridge
ip link add pod0 type veth peer name eth0 netns pod
ip link set pod0 master sdp-0001
ip link set pod0 up
ip link set sdp-0001 up
ip addr add fd5e:1:2:1::1/64 dev sdp-0001 nodad
ip addr add fd5e:1:2:1::1000/64 dev sdp-0001 nodad
ip link add out0 type veth peer name eth0 netns outside
ip addr add 2001:db8::1/64 dev out0 nodad
ip link set out0 up
ip -n pod addr add fd5e:1:2:1::2/64 dev eth0 nodad
ip -n outside addr add 2001:db8::2/64 dev eth0 nodad
for of in pod outside; do
    ip -n $of link set lo up
    ip -n $of link set eth0 up
done
ip -n pod route add default via fd5e:1:2:1::1
ip -n outside addr add fd6d:6573:6800::bad/128 dev eth0 nodad
ip -n outside addr add fd6d:6573:6800:0:1:2:3:4/128 dev eth0 nodad
ip -n outside route add default via 2001:db8::1
ip route add default via 2001:db8::2
exec \"$0\" \"$@\"
";

const PEER: &str = "[fd6d:6573:6800:0:1:2:3:4]:443";
const MOUNT: &str = "[fd5e:1:2:1::1000]:5432";
const SERVICE: &str = "[fd5e:1:2:aa::7]:53";
const POD: &str = "[fd5e:1:2:1::2]:5353";

fn at(address: &str) -> SocketAddrV6 {
    address.parse().unwrap()
}

/// A socket of a machine other than the host.
fn socket_in(network: &'static str, address: &'static str) -> UdpSocket {
    let opening = std::thread::spawn(move || {
        let network = File::open(format!("/run/netns/{network}")).unwrap();
        move_into_link_name_space(network.as_fd(), Some(LinkNameSpaceType::Network)).unwrap();
        UdpSocket::bind(address).unwrap()
    });
    let socket = opening.join().unwrap();
    let wait = Some(Duration::from_millis(300));
    socket.set_read_timeout(wait).unwrap();
    socket
}

fn heard(socket: &UdpSocket) -> Option<(Vec<u8>, SocketAddr)> {
    let mut payload = [0; 100];
    let (len, from) = socket.recv_from(&mut payload).ok()?;
    Some((payload[..len].to_vec(), from))
}

/// The mesh process's end of its device.
struct Device(File);

const NEXT_UDP: u8 = 17;
const NEXT_TCP: u8 = 6;

impl Device {
    /// The next packet of a connection that the kernel sends there: what it
    /// carries, and its ends.
    fn next(&self) -> Option<(u8, SocketAddrV6, SocketAddrV6)> {
        let until = Instant::now() + Duration::from_millis(300);
        let mut packet = [0; 1500];
        while Instant::now() < until {
            match rustix::io::read(&self.0, &mut packet) {
                Ok(48..) if [NEXT_UDP, NEXT_TCP].contains(&packet[6]) => {
                    let ip = |at: usize| -> [u8; 16] { packet[at..at + 16].try_into().unwrap() };
                    let port = |at: usize| u16::from_be_bytes([packet[at], packet[at + 1]]);
                    let end = |ip: [u8; 16], port| SocketAddrV6::new(ip.into(), port, 0, 0);
                    return Some((packet[6], end(ip(8), port(40)), end(ip(24), port(42))));
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        None
    }

    fn send(&self, from: SocketAddrV6, to: SocketAddrV6, payload: &[u8]) {
        let len = (8 + payload.len()) as u16;
        let mut udp = [from.port(), to.port(), len, 0]
            .map(u16::to_be_bytes)
            .concat();
        udp.extend(payload);
        let summed = [
            &from.ip().octets()[..],
            &to.ip().octets(),
            &[0, 0, 0, NEXT_UDP],
            &len.to_be_bytes(),
            &udp,
        ]
        .concat();
        let words = summed.chunks(2);
        let mut sum: u32 = words
            .map(|pair| u32::from(pair[0]) << 8 | u32::from(*pair.get(1).unwrap_or(&0)))
            .sum();
        while sum > 0xffff {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        udp[6..8].copy_from_slice(&(!(sum as u16)).to_be_bytes());
        let packet = [
            &[0x60, 0, 0, 0][..],
            &len.to_be_bytes(),
            &[NEXT_UDP, 64],
            &from.ip().octets(),
            &to.ip().octets(),
            &udp,
        ]
        .concat();
        assert_eq!(rustix::io::write(&self.0, &packet), Ok(packet.len()));
    }
}

fn run(command: &str) {
    let mut words = command.split(' ');
    let program = words.next().unwrap();
    assert!(
        Command::new(program)
            .args(words)
            .status()
            .unwrap()
            .success()
    );
}

/// Run this same test on networks of its own, and say whether it was.
fn went_within(test: &str) -> bool {
    if std::env::var_os(WITHIN).is_some() {
        return false;
    }
    let unshare = |script: &[&str]| {
        let mut command = Command::new("unshare");
        command.args(["--user", "--map-root-user", "--net", "--mount", "sh", "-c"]);
        command.args(script);
        command
    };
    let can = unshare(&["mount -t tmpfs none /run && nft list tables"]).output();
    if !can.is_ok_and(|can| can.status.success()) {
        eprintln!("skipped, since this machine does not let its users make networks");
        return true;
    }
    let program = std::env::current_exe().unwrap();
    let mut again = unshare(&[NETWORKS, program.to_str().unwrap()]);
    again
        .args([test, "--exact", "--nocapture"])
        .env(WITHIN, "1");
    assert!(again.status().unwrap().success());
    true
}

// spec: INFRA#mesh-addresses
// spec: INFRA#service-translation
// spec: LINUX#network-interfaces
#[tokio::test]
async fn the_kernel_passes_mesh_packets_only_through_a_link_or_an_exposed_service() {
    if went_within(
        "data_plane::tests::mesh_packets::the_kernel_passes_mesh_packets_only_through_a_link_or_an_exposed_service",
    ) {
        return;
    }
    let plane = NftablesDataPlane::new("fd5e:1:2::/48".parse().unwrap()).unwrap();
    plane.ensure_isolation().await.unwrap();
    let rules = DataPlaneRules {
        mounts: vec![MountRule {
            pod_prefix: "fd5e:1:2:1::/64".parse().unwrap(),
            mount_addr: *at(MOUNT).ip(),
            mount_port: at(MOUNT).port(),
            backends: vec![(*at(PEER).ip(), at(PEER).port())],
            proto: ForwardProto::Both,
        }],
        service_dnat: vec![ServiceDnatRule {
            service_ip: *at(SERVICE).ip(),
            service_port: at(SERVICE).port(),
            backends: vec![(*at(POD).ip(), at(POD).port())],
            proto: ForwardProto::Both,
        }],
        ..DataPlaneRules::default()
    };
    plane.apply_rules(&rules).await.unwrap();
    let routes = [
        ServiceRoute {
            service_ip: *at(SERVICE).ip(),
            backends: vec![*at(POD).ip()],
        },
        ServiceRoute {
            service_ip: "fd5e:1:2:aa::8".parse().unwrap(),
            backends: vec![*at(PEER).ip()],
        },
    ];
    plane.apply_routes(&routes).await.unwrap();

    let device: File = attach().unwrap().into();
    rustix::io::ioctl_fionbio(&device, true).unwrap();
    let device = Device(device);
    // What is as it should be is left alone, whoever is using it.
    plane.apply_routes(&routes).await.unwrap();
    assert!(attach().is_err(), "one at a time");

    let pod = socket_in("pod", POD);
    let outside = socket_in("outside", "[::]:443");
    let forged = socket_in("outside", "[fd6d:6573:6800::bad]:444");
    let host = UdpSocket::bind("[::]:0").unwrap();

    // Through a link, and back.
    pod.send_to(b"ask", MOUNT).unwrap();
    assert_eq!(device.next(), Some((NEXT_UDP, at(POD), at(PEER))));
    device.send(at(PEER), at(POD), b"answer");
    assert_eq!(heard(&pod), Some((b"answer".to_vec(), at(MOUNT).into())));

    // Past any link.
    for from in [&pod, &host] {
        from.send_to(b"direct", PEER).unwrap_or(0);
    }
    for from in [&forged, &outside] {
        from.send_to(b"direct", "[fd6d:6573:6800:0:1:2:3:5]:443")
            .unwrap();
    }
    pod.send_to(b"direct", LINK_ENDPOINT).unwrap();
    assert_eq!(device.next(), None);
    let connecting = std::thread::spawn(|| {
        let network = File::open("/run/netns/pod").unwrap();
        move_into_link_name_space(network.as_fd(), Some(LinkNameSpaceType::Network)).unwrap();
        let wait = Duration::from_millis(100);
        std::net::TcpStream::connect_timeout(&LINK_ENDPOINT.into(), wait)
    });
    let (carries, _, to) = device.next().expect("the link endpoint is let through");
    assert_eq!((carries, to), (NEXT_TCP, LINK_ENDPOINT));
    assert!(connecting.join().unwrap().is_err(), "nothing answers here");
    while device.next().is_some() {}

    // To an exposed service, and back.
    let client = at("[fd6d:6573:6800:0:1:2:3:4]:5000");
    device.send(client, at(SERVICE), b"ask");
    assert_eq!(heard(&pod), Some((b"ask".to_vec(), client.into())));
    pod.send_to(b"answer", client).unwrap();
    assert_eq!(device.next(), Some((NEXT_UDP, at(SERVICE), client)));

    // Anywhere else, or as anyone else.
    let listening = UdpSocket::bind("[2001:db8::1]:7000").unwrap();
    let wait = Some(Duration::from_millis(100));
    listening.set_read_timeout(wait).unwrap();
    let another = at("[fd6d:6573:6800:0:1:2:3:4]:5001");
    device.send(another, at(POD), b"past the service");
    device.send(another, at("[2001:db8::1]:7000"), b"to the host");
    device.send(another, at("[2001:db8::2]:443"), b"beyond the host");
    device.send(at("[2001:db8::9]:5001"), at(SERVICE), b"as another");
    device.send(at("[fd5e:1:2:1::3]:5001"), at(SERVICE), b"as a pod");
    forged.send_to(b"forged", SERVICE).unwrap();
    forged.send_to(b"forged", POD).unwrap();
    assert_eq!(heard(&pod), None);
    assert_eq!(heard(&listening), None);
    assert_eq!(heard(&outside), None);

    // Without the device, nothing goes out by the default route.
    drop(device);
    run(&format!("ip link delete {MESH_LINK}"));
    let another = socket_in("pod", "[fd5e:1:2:1::2]:5354");
    another.send_to(b"ask", MOUNT).unwrap();
    assert_eq!(heard(&outside), None);
    plane.apply_routes(&routes).await.unwrap();
    let device: File = attach().unwrap().into();
    rustix::io::ioctl_fionbio(&device, true).unwrap();
    let device = Device(device);
    // The kernel takes a moment to find that something is attached.
    let passes = (0..10).any(|_| {
        another.send_to(b"ask", MOUNT).unwrap();
        device.next().is_some()
    });
    assert!(passes, "it is made again");
}
