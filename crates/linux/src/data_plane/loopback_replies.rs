//! The proxy's replies to the host's own loopback addresses.
//!
//! A connection the host makes to an ingress port on `::1` or `127.0.0.1` is
//! redirected to the proxy, and its loopback source masqueraded. When the
//! proxy replies, conntrack restores the loopback address as the reply's
//! destination, on a packet that arrived on the proxy bridge. The kernel
//! refuses such a packet, each family for a reason of its own:
//!
//! - over IPv6, it looks a loopback destination up only among routes through
//!   the interface the packet arrived on, and `::1` is routed through `lo`. A
//!   local route to it through the proxy bridge is found instead. Its metric
//!   leaves the kernel's own route preferred for everything else.
//! - over IPv4, it takes no loopback address on an interface other than `lo`,
//!   nor sends one out of it, unless the interface's `route_localnet` is set.
//!
//! The second also has the host take what a container on the proxy network
//! addresses to `127.0.0.0/8`, which the isolation table drops.
//!
//! Both belong to the bridge, and go when it does.

use std::net::Ipv6Addr;

use futures_util::TryStreamExt;
use rtnetlink::{
    Handle, RouteMessageBuilder,
    packet_route::route::{RouteProtocol, RouteScope, RouteType},
};
use seedling_core::system::PROXY_BRIDGE;
use snafu::{OptionExt, ResultExt, Snafu};

/// Worse than the kernel's own route to `::1`, whose metric is 0.
const METRIC: u32 = 4096;

#[derive(Debug, Snafu)]
pub enum EnsureError {
    #[snafu(display("finding the {PROXY_BRIDGE} interface failed: {source}"))]
    Link { source: rtnetlink::Error },
    #[snafu(display("the {PROXY_BRIDGE} interface is missing"))]
    NoInterface,
    #[snafu(display("routing ::1 through the {PROXY_BRIDGE} interface failed: {source}"))]
    Route { source: rtnetlink::Error },
    #[snafu(display("reading or setting {path} failed: {source}"))]
    RouteLocalnet {
        path: String,
        source: std::io::Error,
    },
}

// spec: INFRA#host-originated-traffic
pub(super) async fn ensure(handle: &Handle) -> Result<(), EnsureError> {
    let index = handle
        .link()
        .get()
        .match_name(PROXY_BRIDGE.to_owned())
        .execute()
        .try_next()
        .await
        .context(LinkSnafu)?
        .context(NoInterfaceSnafu)?
        .header
        .index;

    let route = RouteMessageBuilder::<Ipv6Addr>::new()
        .destination_prefix(Ipv6Addr::LOCALHOST, 128)
        .output_interface(index)
        .table_id(libc::RT_TABLE_LOCAL.into())
        .kind(RouteType::Local)
        .scope(RouteScope::Host)
        .protocol(RouteProtocol::Static)
        .priority(METRIC)
        .build();
    handle
        .route()
        .add(route)
        .replace()
        .execute()
        .await
        .context(RouteSnafu)?;

    let path = format!("/proc/sys/net/ipv4/conf/{PROXY_BRIDGE}/route_localnet");
    allow_loopback(&path)
        .await
        .context(RouteLocalnetSnafu { path })
}

/// Setting it flushes the host's route cache, so it is set only where it is
/// not already.
async fn allow_loopback(path: &str) -> std::io::Result<()> {
    if tokio::fs::read_to_string(path).await?.trim() == "1" {
        return Ok(());
    }
    tokio::fs::write(path, "1").await
}

#[cfg(test)]
mod tests {
    use std::{
        io::{self, Read as _, Write as _},
        net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket},
        process::Command,
        sync::mpsc,
        time::Duration,
    };

    use ipnet::Ipv6Net;
    use rustix::thread::{UnshareFlags, gettid, unshare_unsafe};
    use seedling_core::system::{
        proxy_bridge_gateway,
        types::{DataPlaneRules, ForwardProto, IngressRule},
    };

    use super::{
        super::{
            apply_batch, host_addresses::set_elements, isolation::isolation_batch,
            translation_batch,
        },
        *,
    };

    const PORT: u16 = 8080;
    /// A port only the host's own loopback listener is at.
    const HOST_PORT: u16 = 9999;
    const PATIENCE: Duration = Duration::from_secs(1);

    /// Put the calling thread in a network of its own.
    fn own_network() {
        // SAFETY: only the network namespace is unshared, which leaves the
        // thread's file descriptors and memory shared as they were.
        unsafe { unshare_unsafe(UnshareFlags::NEWNET) }.unwrap();
    }

    fn ip(args: &str) {
        let status = Command::new("ip").args(args.split(' ')).status().unwrap();
        assert!(status.success(), "ip {args}");
    }

    /// Answer every connection and datagram at `addr` with `name`.
    fn answer(addr: SocketAddr, name: &'static str) {
        let tcp = TcpListener::bind(addr).unwrap();
        let udp = UdpSocket::bind(addr).unwrap();
        std::thread::spawn(move || {
            for conn in tcp.incoming() {
                let _ = conn.unwrap().write_all(name.as_bytes());
            }
        });
        std::thread::spawn(move || {
            loop {
                let (_, from) = udp.recv_from(&mut [0; 8]).unwrap();
                udp.send_to(name.as_bytes(), from).unwrap();
            }
        });
    }

    fn ask_tcp(addr: SocketAddr) -> io::Result<String> {
        let mut conn = TcpStream::connect_timeout(&addr, PATIENCE)?;
        conn.set_read_timeout(Some(PATIENCE))?;
        let mut answer = String::new();
        conn.read_to_string(&mut answer)?;
        Ok(answer)
    }

    fn ask_udp(addr: SocketAddr) -> io::Result<String> {
        let any: IpAddr = match addr {
            SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        let socket = UdpSocket::bind((any, 0))?;
        socket.set_read_timeout(Some(PATIENCE))?;
        socket.connect(addr)?;
        socket.send(b"?")?;
        let mut buf = [0; 32];
        let len = socket.recv(&mut buf)?;
        Ok(String::from_utf8_lossy(&buf[..len]).into_owned())
    }

    /// A proxy network as the container network backend makes it, with a
    /// proxy answering on it, in networks of the test's own.
    ///
    /// Only a real kernel shows whether it takes the replies, and that it
    /// takes nothing more from the proxy network once they are let through.
    // spec: INFRA#host-originated-traffic
    #[test]
    #[ignore = "needs root in the user namespace, as `podman unshare` gives"]
    fn the_host_reaches_an_ingress_at_each_of_its_addresses_and_the_proxy_not_its_loopback() {
        let prefix: Ipv6Net = "fd5e:1234:5678::/48".parse().unwrap();
        let gateway_v6 = proxy_bridge_gateway(&prefix);
        let proxy_v6: Ipv6Addr = "fd5e:1234:5678:ff00::2".parse().unwrap();
        let proxy_v4 = Ipv4Addr::new(10, 89, 255, 2);
        let host_loopback = SocketAddr::from((Ipv4Addr::LOCALHOST, HOST_PORT));

        own_network();
        ip("link set lo up");
        ip(&format!("link add {PROXY_BRIDGE} type bridge"));
        ip(&format!("addr add 10.89.255.1/24 dev {PROXY_BRIDGE}"));
        ip(&format!(
            "addr add {gateway_v6}/64 dev {PROXY_BRIDGE} nodad"
        ));
        ip(&format!("link set {PROXY_BRIDGE} up"));
        ip("link add uplink type dummy");
        ip("addr add 192.0.2.7/24 dev uplink");
        ip("addr add 2001:db8::7/64 dev uplink nodad");
        ip("link set uplink up");
        answer(host_loopback, "host");
        answer(
            SocketAddr::from((Ipv4Addr::new(127, 0, 0, 53), PORT)),
            "host",
        );

        // The proxy's side: a thread in a network of its own, which then asks
        // for the host's loopback listener each time it is told to.
        let (joined, thread_id) = mpsc::channel();
        let (ask, asked) = mpsc::channel::<()>();
        let (tell, told) = mpsc::channel();
        std::thread::spawn(move || {
            own_network();
            joined.send(gettid()).unwrap();
            asked.recv().unwrap();
            ip(&format!("addr add {proxy_v4}/24 dev eth0"));
            ip(&format!("addr add {proxy_v6}/64 dev eth0 nodad"));
            ip("link set eth0 up");
            ip("route add default via 10.89.255.1");
            ip(&format!("route add default via {gateway_v6}"));
            // Loopback addresses leave for the host, as a container that sets
            // out to reach them has them do.
            std::fs::write("/proc/sys/net/ipv4/conf/eth0/route_localnet", "1").unwrap();
            ip(&format!(
                "route add 127.0.0.0/8 via 10.89.255.1 src {proxy_v4}"
            ));
            answer(SocketAddr::from((proxy_v4, PORT)), "proxy");
            answer(SocketAddr::from((proxy_v6, PORT)), "proxy");
            tell.send(None).unwrap();
            while asked.recv().is_ok() {
                tell.send(Some(ask_tcp(host_loopback))).unwrap();
            }
        });
        let proxy = thread_id.recv().unwrap().as_raw_nonzero();
        ip(&format!(
            "link add veth0 type veth peer name eth0 netns {proxy}"
        ));
        ip(&format!("link set veth0 master {PROXY_BRIDGE} up"));
        ask.send(()).unwrap();
        assert!(told.recv().unwrap().is_none(), "the proxy is up");
        let from_proxy = || {
            ask.send(()).unwrap();
            told.recv().unwrap().unwrap()
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let rules = DataPlaneRules {
            ingress: vec![IngressRule {
                external_port: PORT,
                proto: ForwardProto::Both,
                caddy_v6: SocketAddr::from((proxy_v6, PORT)),
                caddy_v4: SocketAddrV4::new(proxy_v4, PORT),
            }],
            ..Default::default()
        };
        runtime.block_on(async {
            let (connection, handle, _) = rtnetlink::new_connection().unwrap();
            tokio::spawn(connection);
            apply_batch(translation_batch(&prefix, &rules, &set_elements([])))
                .await
                .unwrap();
            ensure(&handle).await.unwrap();
            ensure(&handle).await.expect("again, with both in place");
        });

        assert_eq!(
            from_proxy().expect("nothing keeps the proxy from it yet"),
            "host"
        );
        runtime
            .block_on(apply_batch(isolation_batch(&prefix)))
            .unwrap();
        assert!(from_proxy().is_err(), "the isolation rules keep it from it");

        for addr in ["::1", "127.0.0.1", "192.0.2.7", "2001:db8::7"] {
            let addr = SocketAddr::new(addr.parse().unwrap(), PORT);
            assert_eq!(ask_tcp(addr).unwrap(), "proxy", "TCP to {addr}");
            assert_eq!(ask_udp(addr).unwrap(), "proxy", "UDP to {addr}");
        }
        let resolver = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 53), PORT));
        assert_eq!(ask_tcp(resolver).unwrap(), "host");
        assert_eq!(ask_udp(resolver).unwrap(), "host");
    }
}
