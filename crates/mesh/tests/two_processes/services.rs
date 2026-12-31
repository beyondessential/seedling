//! Services between the two, with programs that know nothing of the mesh.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    process::{Child, ChildStdin, ChildStdout, Stdio},
    time::Duration,
};

use seedling_protocol::mesh::services::ConnectionsResult;
use serde_json::{Value, json};

use super::{Host, Link, joined};

/// Has this test's own program be one end of a connection, on the network of a
/// host.
const PART: &str = "SEEDLING_TEST_PART";
const WAIT: Option<Duration> = Some(Duration::from_secs(10));

/// Something at one end of a connection that does as it is told, a line at a
/// time.
struct Part {
    program: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Part {
    fn new(link: &Link, host: &str, part: &str, at: &str) -> Self {
        let mut program = link
            .within(host)
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "services::a_part_that_is_played", "--nocapture"])
            .env(PART, format!("{part} {at}"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = program.stdin.take().unwrap();
        let output = BufReader::new(program.stdout.take().unwrap());
        let mut part = Self {
            program,
            input,
            output,
        };
        while part.hears() != "playing" {}
        part
    }

    fn hears(&mut self) -> String {
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        assert!(!line.is_empty(), "it stopped");
        line.trim().rsplit(' ').next().unwrap().to_owned()
    }

    fn begins(&mut self, what: &str) {
        writeln!(self.input, "{what}").unwrap();
    }

    fn does(&mut self, what: &str) -> String {
        self.begins(what);
        self.hears()
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

/// Not a test, but what [`Part`] runs.
#[test]
fn a_part_that_is_played() {
    let Ok(part) = std::env::var(PART) else {
        return;
    };
    let (part, at) = part.split_once(' ').unwrap();
    let at: SocketAddr = at.parse().unwrap();
    match part {
        "serve" => {
            let (tcp, udp) = (TcpListener::bind(at).unwrap(), UdpSocket::bind(at).unwrap());
            std::thread::spawn(move || {
                let mut packet = vec![0; 65_536];
                while let Ok((len, from)) = udp.recv_from(&mut packet) {
                    udp.send_to(&packet[..len], from).unwrap();
                }
            });
            say("playing");
            for client in tcp.incoming() {
                let mut client = client.unwrap();
                say(&client.peer_addr().unwrap().ip().to_string());
                std::thread::spawn(move || {
                    let mut copy = client.try_clone().unwrap();
                    std::io::copy(&mut client, &mut copy)
                });
            }
        }
        "connect" => {
            say("playing");
            let mut stream = None;
            for asked in std::io::stdin().lines() {
                let said = match asked.unwrap().as_str() {
                    "connect" => TcpStream::connect_timeout(&at, WAIT.unwrap()).map(|new| {
                        new.set_read_timeout(WAIT).unwrap();
                        stream = Some(new);
                    }),
                    len => {
                        let sent = vec![7; len.parse().unwrap()];
                        let mut heard = vec![0; sent.len()];
                        let stream: &mut TcpStream = stream.as_mut().unwrap();
                        let mut writes = stream.try_clone().unwrap();
                        let writing = std::thread::spawn(move || writes.write_all(&sent));
                        let read = stream.read_exact(&mut heard);
                        read.and(writing.join().unwrap())
                    }
                };
                say(&said.map_or_else(|error| format!("{:?}", error.kind()), |()| "ok".into()));
            }
        }
        "send" => {
            let any: SocketAddr = "[::]:0".parse().unwrap();
            let socket = UdpSocket::bind(any).unwrap();
            socket.connect(at).unwrap();
            socket.set_read_timeout(WAIT).unwrap();
            say("playing");
            let mut packet = vec![0; 65_536];
            for len in std::io::stdin().lines() {
                let len = len.unwrap().parse().unwrap();
                socket.send(&packet[..len]).unwrap();
                let heard = socket.recv(&mut packet);
                say(&heard
                    .map_or_else(|error| format!("{:?}", error.kind()), |len| len.to_string()));
            }
        }
        other => panic!("{other}"),
    }
}

fn say(what: &str) {
    println!("{what}");
    std::io::stdout().flush().unwrap();
}

async fn told(host: &Host<'_>, services: Value, links: Value) {
    let told = json!({"sealed": false, "begun": true, "services": services, "links": links});
    host.ask::<Value>("/process/tell", told).await;
}

async fn address(host: &Host<'_>) -> String {
    host.until_read().await;
    host.status().await.identities.unwrap()[0]
        .mesh_address
        .clone()
}

/// Have `a` offer what is at an address of its own on `a`, and `b` link it.
async fn linked(a: &Host<'_>, b: &Host<'_>, at: &str) -> String {
    let service = |name: &str, protocol: &str| {
        json!({
            "name": name, "port": 7000, "protocol": protocol, "tags": [], "access": "hosts",
            "nodes": [], "compression": true, "to": [at], "outside": false,
        })
    };
    told(
        a,
        json!([service("web", "tcp"), service("names", "udp")]),
        json!([]),
    )
    .await;
    let node = a.id().await;
    let link = |protocol: &str| json!({"node": node, "port": 7000, "protocol": protocol});
    told(b, json!([]), json!([link("tcp"), link("udp")])).await;
    format!("[{}]:7000", address(a).await)
}

// spec: MSVC#traffic
// spec: MPRC#direction
// spec: MESH#mesh-process-lifetime
#[tokio::test]
async fn programs_on_two_hosts_reach_each_other() {
    let Some(link) = Link::new() else { return };
    let (mut a, mut b) = joined(&link).await;
    let at = "[fd5e::1]:5432";
    let to = linked(&a, &b, at).await;
    let mut early = Part::new(&link, "b", "connect", &to);
    assert_eq!(
        early.does("connect"),
        "ConnectionRefused",
        "nothing listens yet"
    );

    let mut server = Part::new(&link, "a", "serve", at);
    assert_eq!(early.does("connect"), "ok");
    assert_eq!(server.hears(), address(&b).await);
    assert_eq!(early.does("20000000"), "ok");
    let mut packets = Part::new(&link, "b", "send", &to);
    for len in ["1", "1200", "1452", "1453", "9000", "65000"] {
        assert_eq!(packets.does(len), len);
    }

    // Nobody tells either of them anything while the daemon is away, and a new
    // one says the same again.
    let again = linked(&a, &b, at).await;
    assert_eq!(again, to);
    assert_eq!(early.does("1000"), "ok");

    // A process that stops cuts its connections, and goes by what it was last
    // told when it is back.
    b.stop("TERM");
    let cut = early.does("1000");
    assert_ne!(cut, "ok");
    b.start().await;
    b.until_connected().await;
    assert_eq!(early.does("connect"), "ok");
    a.stop("KILL");
    // Its peer goes on holding the mesh connection from before, which is no sign
    // of whether it is back.
    early.begins("connect");
    a.start().await;
    a.until_connected().await;
    assert_eq!(early.hears(), "ok", "begun while it was away");
    assert_eq!(early.does("1000"), "ok");
    assert_eq!(early.does("connect"), "ok", "begun once it was back");
    assert_eq!(early.does("1000"), "ok");

    // The one that was killed said nothing, so its peer finds out in time.
    for (host, expected) in [
        (&b, ["open", "closed", "closed", "closed", "refused"]),
        (&a, ["open", "closed", "lost", "closed", "refused"]),
    ] {
        host.until("the log has what came of each connection", async |host| {
            let web = json!({"service": "web"});
            let listed: ConnectionsResult = host.ask("/mesh/connections/list", web).await;
            let states = listed.connections.iter().map(|entry| entry.state.as_str());
            states.eq(expected)
        })
        .await;
    }
}
