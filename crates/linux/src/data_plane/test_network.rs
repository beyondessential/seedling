//! Networks of a test's own, on a real kernel.
//!
//! Making one takes root in the user namespace, as `podman unshare` gives.

use std::{
    io::{self, Read as _, Write as _},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    process::Command,
    sync::mpsc,
    time::Duration,
};

use rustix::thread::{UnshareFlags, gettid, unshare_unsafe};

const PATIENCE: Duration = Duration::from_secs(1);

/// Put the calling thread in a network of its own.
pub fn own_network() {
    // SAFETY: only the network namespace is unshared, which leaves the
    // thread's file descriptors and memory shared as they were.
    unsafe { unshare_unsafe(UnshareFlags::NEWNET) }.unwrap();
}

pub fn ip(args: &str) {
    let status = Command::new("ip").args(args.split(' ')).status().unwrap();
    assert!(status.success(), "ip {args}");
}

/// Answer every connection and datagram at `addr` with `name`.
pub fn answer(addr: SocketAddr, name: &'static str) {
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

pub fn ask_tcp(addr: SocketAddr) -> io::Result<String> {
    let mut conn = TcpStream::connect_timeout(&addr, PATIENCE)?;
    conn.set_read_timeout(Some(PATIENCE))?;
    let mut answer = String::new();
    conn.read_to_string(&mut answer)?;
    Ok(answer)
}

pub fn ask_udp(addr: SocketAddr) -> io::Result<String> {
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

/// Something with a network of its own, joined to a bridge of the caller's.
pub struct Peer {
    ask: mpsc::Sender<SocketAddr>,
    told: mpsc::Receiver<io::Result<String>>,
}

impl Peer {
    /// Join `bridge` at `addr`, going by `gateway`, and run `start` there.
    pub fn new(
        bridge: &str,
        addr: Ipv6Addr,
        gateway: Ipv6Addr,
        start: impl FnOnce() + Send + 'static,
    ) -> Self {
        let (joined, thread_id) = mpsc::channel();
        let (plug, plugged) = mpsc::channel::<()>();
        let (up, is_up) = mpsc::channel();
        let (ask, asked) = mpsc::channel();
        let (tell, told) = mpsc::channel();
        std::thread::spawn(move || {
            own_network();
            joined.send(gettid()).unwrap();
            plugged.recv().unwrap();
            ip(&format!("addr add {addr}/64 dev eth0 nodad"));
            ip("link set eth0 up");
            ip(&format!("route add default via {gateway}"));
            start();
            up.send(()).unwrap();
            for addr in asked {
                tell.send(ask_tcp(addr)).unwrap();
            }
        });
        let thread = thread_id.recv().unwrap().as_raw_nonzero();
        ip(&format!(
            "link add v{thread} type veth peer name eth0 netns {thread}"
        ));
        ip(&format!("link set v{thread} master {bridge} up"));
        plug.send(()).unwrap();
        is_up.recv().expect("the peer is up");
        Self { ask, told }
    }

    /// What a connection from there to `addr` is answered with.
    pub fn ask(&self, addr: SocketAddr) -> io::Result<String> {
        self.ask.send(addr).unwrap();
        self.told.recv().unwrap()
    }
}
