//! How a pod reaches an HTTP service it mounts, which the proxy serves, on a
//! real kernel.

use std::{
    io::Write as _,
    net::{Ipv6Addr, SocketAddr, TcpListener},
    process::Command,
};

use ipnet::Ipv6Net;
use seedling_core::system::{
    PROXY_BRIDGE, proxy_bridge_gateway,
    types::{DataPlaneRules, ForwardProto, MountRule},
};

use super::{
    apply_batch,
    host_addresses::set_elements,
    isolation::isolation_batch,
    test_network::{Peer, ip, own_network},
    translation_batch,
};

const LISTENER: u16 = 61000;

/// Only a real kernel shows which source a connection leaves with, where the
/// container network backend's own masquerade is there to change it.
// spec: INFRA#forwarding-policy
// spec: INFRA#mount-endpoint-addressing
// spec: PRX#http-service-serving
#[test]
#[ignore = "needs root in the user namespace, as `podman unshare` gives"]
fn a_mounting_pod_reaches_the_proxy_as_itself_and_no_other_reaches_it() {
    let prefix: Ipv6Net = "fd5e:1234:5678::/48".parse().unwrap();
    let addr = |s: &str| -> Ipv6Addr { format!("fd5e:1234:5678:{s}").parse().unwrap() };
    let proxy_v6 = addr("ff00::2");
    let gateway = proxy_bridge_gateway(&prefix);
    let mounting = ("sdp-mounting", addr("1::1"), addr("1::2"));
    let other = ("sdp-other", addr("2::1"), addr("2::2"));
    let mount = addr("1::1000");

    own_network();
    ip("link set lo up");
    std::fs::write("/proc/sys/net/ipv6/conf/all/forwarding", "1").unwrap();
    for (bridge, at) in [
        (PROXY_BRIDGE, gateway),
        (mounting.0, mounting.1),
        (other.0, other.1),
    ] {
        ip(&format!("link add {bridge} type bridge"));
        ip(&format!("addr add {at}/64 dev {bridge} nodad"));
        ip(&format!("link set {bridge} up"));
    }
    ip(&format!("addr add {mount}/64 dev {} nodad", mounting.0));

    // The proxy answers each connection with where it came from.
    let _proxy = Peer::new(PROXY_BRIDGE, proxy_v6, gateway, move || {
        let listener = TcpListener::bind((proxy_v6, LISTENER)).unwrap();
        std::thread::spawn(move || {
            loop {
                let (mut conn, from) = listener.accept().unwrap();
                let _ = write!(conn, "{}", from.ip());
            }
        });
    });
    let peer = |(bridge, gateway, at)| Peer::new(bridge, at, gateway, || ());
    let mounting_pod = peer(mounting);
    let other_pod = peer(other);

    let masquerade = Command::new("nft")
        .arg(format!(
            "add table inet netavark; \
             add chain inet netavark postrouting \
             {{ type nat hook postrouting priority srcnat; }}; \
             add rule inet netavark postrouting \
             ip6 saddr {prefix} ip6 daddr != ff00::/8 masquerade"
        ))
        .status()
        .unwrap();
    assert!(masquerade.success());

    let rules = DataPlaneRules {
        mounts: vec![MountRule {
            pod_prefix: "fd5e:1234:5678:1::/64".parse().unwrap(),
            mount_addr: mount,
            mount_port: 80,
            backends: vec![(proxy_v6, LISTENER)],
            proto: ForwardProto::Tcp,
        }],
        ..Default::default()
    };
    let listener = SocketAddr::from((proxy_v6, LISTENER));
    let mount = SocketAddr::from((mount, 80));
    assert_eq!(
        other_pod.ask(listener).expect("nothing keeps it out yet"),
        gateway.to_string(),
        "and it is masqueraded"
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            apply_batch(translation_batch(&prefix, &rules, &set_elements([])))
                .await
                .unwrap();
            apply_batch(isolation_batch(&prefix)).await.unwrap();
        });

    assert_eq!(mounting_pod.ask(mount).unwrap(), mounting.2.to_string());
    for (pod, to) in [
        (&mounting_pod, listener),
        (&other_pod, listener),
        (&other_pod, mount),
    ] {
        assert!(pod.ask(to).is_err(), "only by the mount, not to {to}");
    }
}
