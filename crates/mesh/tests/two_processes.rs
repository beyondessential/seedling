//! Mesh processes as they are run, each on a network of its own with one or two
//! others, stopped and killed at awkward moments.
//!
//! The networks are made in namespaces, which takes no privilege on most
//! machines. Where it does, these tests are skipped.

use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    time::Duration,
};

use seedling_core::runtime::mesh::control::{AskError, Request, WATCH, Watched};
use seedling_linux::mesh_control::ask;
use seedling_protocol::{events::mesh::MeshChange, mesh};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tempfile::TempDir;

#[path = "two_processes/services.rs"]
mod services;

#[path = "two_processes/relaying.rs"]
mod relaying;

/// How to make a host with the device that containers' traffic goes over, as
/// the daemon makes it, and how to give one an address on a link.
const MAKE: &str = "
set -e
mount -t tmpfs none /run
host() {
    ip netns add $1
    ip -n $1 link set lo up
    ip -n $1 addr add fd5e::$2/128 dev lo
    ip -n $1 tuntap add dev sdl-mesh mode tun
    ip -n $1 link set sdl-mesh up
    ip -n $1 route add fd6d:6573:6800::/64 dev sdl-mesh
}
joins() {
    ip -n $1 addr add $3/24 dev $2
    ip -n $1 link set $2 up
}
";

/// Two hosts, `a` and `b`, that share a link with addresses made by nobody but
/// themselves.
const LINKED: &str = "
host a 1
host b 2
ip -n a link add mesh0 type veth peer name mesh0 netns b
joins a mesh0 192.0.2.1
joins b mesh0 192.0.2.2
";

/// Those two with no way to each other, and `c` with a link to each.
const APART: &str = "
host a 1
host b 2
host c 3
ip -n a link add mesh0 type veth peer name mesh0 netns c
ip -n b link add mesh0 type veth peer name mesh1 netns c
joins a mesh0 192.0.2.1
joins c mesh0 192.0.2.3
joins b mesh0 198.51.100.2
joins c mesh1 198.51.100.3
";

/// The hosts' networks, which go when this does.
struct Link {
    holder: Child,
    _input: ChildStdin,
}

impl Link {
    fn new() -> Option<Self> {
        Self::made(LINKED)
    }

    fn made(hosts: &str) -> Option<Self> {
        let mut holder = Command::new("unshare")
            .args([
                "--user",
                "--map-root-user",
                "--net",
                "--mount",
                "sh",
                "-c",
                &format!("{MAKE}{hosts}echo ready\nexec cat\n"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let input = holder.stdin.take()?;
        let mut said = String::new();
        let mut output = BufReader::new(holder.stdout.take()?);
        output.read_line(&mut said).ok()?;
        if said.trim() != "ready" {
            let _ = holder.wait();
            eprintln!("skipped, since this machine does not let its users make networks");
            return None;
        }
        Some(Self {
            holder,
            _input: input,
        })
    }

    /// Something to run within the namespace of one host.
    fn within(&self, host: &str) -> Command {
        let mut command = Command::new("nsenter");
        command
            .args(["--target", &self.holder.id().to_string()])
            .args(["--user", "--net", "--mount", "--preserve-credentials"])
            .args(["ip", "netns", "exec", host]);
        command
    }

    fn address(&self, host: &str, change: &str, address: &str) {
        let mut command = self.within(host);
        command.args(["ip", "address", change, address, "dev", "mesh0"]);
        assert!(command.status().unwrap().success());
    }

    /// Give the two hosts a second link, as a tailnet they are both on.
    fn tailnet(&self) {
        let make = "
            set -e
            ip link add tail0 type veth peer name tail0 netns b
            for of in 'a 1' 'b 2'; do
                set -- $of
                ip -n $1 addr add 100.64.0.$2/24 dev tail0
                ip -n $1 link set tail0 up
            done
        ";
        let mut command = self.within("a");
        assert!(command.args(["sh", "-c", make]).status().unwrap().success());
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.holder.kill();
        let _ = self.holder.wait();
    }
}

struct Host<'a> {
    link: &'a Link,
    name: &'static str,
    directory: TempDir,
    running: Option<Child>,
}

impl<'a> Host<'a> {
    async fn new(link: &'a Link, name: &'static str) -> Self {
        let mut host = Self {
            link,
            name,
            directory: TempDir::new().unwrap(),
            running: None,
        };
        host.start().await;
        let told = json!({"sealed": false, "begun": false});
        host.ask::<Value>("/process/tell", told).await;
        host
    }

    async fn start(&mut self) {
        let mut command = self.link.within(self.name);
        command
            .arg(env!("CARGO_BIN_EXE_seedling-mesh"))
            .arg("--data-dir")
            .arg(self.directory.path());
        self.running = Some(command.spawn().unwrap());
        self.until("it is up", async |host| {
            host.try_to(WATCH, json!({})).await.is_ok()
        })
        .await;
    }

    /// Stop the process, by the signal that systemd stops it with or by one
    /// that it can do nothing about.
    fn stop(&mut self, signal: &str) {
        let mut running = self.running.take().unwrap();
        // It has taken the place of the commands that led to it.
        let pid = running.id().to_string();
        let sent = Command::new("kill").args(["-s", signal, &pid]).status();
        assert!(sent.unwrap().success());
        let ended = running.wait().unwrap();
        assert_eq!(ended.success(), signal == "TERM", "{ended}");
    }

    fn socket(&self) -> std::path::PathBuf {
        self.directory.path().join("mesh/mesh.sock")
    }

    async fn try_to(&self, method: &str, params: Value) -> Result<Value, AskError> {
        ask(&self.socket(), &request(method, params)).await
    }

    async fn ask<T: DeserializeOwned>(&self, method: &str, params: Value) -> T {
        let answer = self.try_to(method, params).await;
        let answer = answer.unwrap_or_else(|error| panic!("{} {method}: {error}", self.name));
        serde_json::from_value(answer).unwrap()
    }

    async fn status(&self) -> mesh::StatusResult {
        self.ask("/mesh/status", Value::Null).await
    }

    async fn id(&self) -> String {
        self.until_read().await;
        self.status().await.identities.unwrap()[0].node_id.clone()
    }

    async fn nodes(&self) -> Vec<mesh::Node> {
        self.until_read().await;
        self.ask("/mesh/nodes/list", Value::Null).await
    }

    async fn happened(&self) -> Vec<MeshChange> {
        let watched: Watched = self.ask(WATCH, json!({})).await;
        watched
            .reports
            .into_iter()
            .map(|report| report.what.unwrap())
            .collect()
    }

    async fn until(&self, what: &str, is_so: impl AsyncFn(&Self) -> bool) {
        let waited = async {
            while !is_so(self).await {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(40), waited).await;
        waited.unwrap_or_else(|_| panic!("{}: it never came to be that {what}", self.name));
    }

    /// Wait for it to have read what it keeps, since its socket answers before
    /// that.
    async fn until_read(&self) {
        self.until("it has read its state", async |host| {
            host.status().await.state == mesh::MeshState::Running
        })
        .await;
    }

    async fn until_connected(&self) {
        self.until("it is connected", async |host| {
            let nodes = host.nodes().await;
            nodes
                .first()
                .is_some_and(|node| node.route == mesh::Route::Direct)
        })
        .await;
    }
}

impl Drop for Host<'_> {
    fn drop(&mut self) {
        if let Some(running) = &mut self.running {
            let _ = running.kill();
            let _ = running.wait();
        }
    }
}

fn request(method: &str, params: Value) -> Request {
    Request {
        method: method.into(),
        actor: None,
        params,
    }
}

/// The addresses a host announces that nobody told it of.
async fn own_addresses(host: &Host<'_>) -> Vec<String> {
    let addresses = host.status().await.addresses.unwrap().into_iter();
    let own = addresses.filter(|held| !held.learned);
    own.map(|held| held.address).collect()
}

/// Have a host take another into its mesh.
async fn admit(host: &Host<'_>, other: &Host<'_>) {
    // Its own addresses are in the ticket without being given.
    let issued: mesh::IssuedInvite = host.ask("/mesh/invites/issue", json!({})).await;
    let join = json!({"ticket": issued.ticket});
    let joined: mesh::JoinResult = other.ask("/mesh/join", join).await;
    assert_eq!(joined.outcome, mesh::JoinOutcome::Joined);
}

async fn joined(link: &Link) -> (Host<'_>, Host<'_>) {
    let (a, b) = tokio::join!(Host::new(link, "a"), Host::new(link, "b"));
    admit(&a, &b).await;
    a.until_connected().await;
    b.until_connected().await;
    (a, b)
}

fn closed_to_others(directory: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(directory.join("mesh"))
        .unwrap()
        .permissions();
    mode.mode() & 0o077 == 0
}

// spec: MJN#joining-two-hosts
// spec: MPRC#mesh-directory-contents
#[tokio::test]
async fn a_mesh_outlives_its_processes() {
    let Some(link) = Link::new() else { return };
    let (mut a, mut b) = joined(&link).await;
    let (first, second) = (a.status().await, b.status().await);
    let announced = first.addresses.as_ref().unwrap();
    assert!(
        announced.iter().any(|held| held.address == "192.0.2.1"),
        "{announced:?}"
    );
    assert!(closed_to_others(a.directory.path()));

    // Nobody tells either of them anything this time.
    a.stop("TERM");
    b.until("the other is out of reach", async |host| {
        host.nodes().await[0].route == mesh::Route::None
    })
    .await;
    a.start().await;
    b.until_connected().await;
    b.stop("KILL");
    b.start().await;
    b.until_connected().await;
    a.until_connected().await;
    assert_eq!(a.status().await.identities, first.identities);
    assert_eq!(b.status().await.identities, second.identities);
    assert!(matches!(
        &b.happened().await[..],
        [MeshChange::Joined { .. }]
    ));
}

// spec: MPRC#network-changes
#[tokio::test]
async fn a_change_of_network_is_followed() {
    let Some(link) = Link::new() else { return };
    let (a, b) = joined(&link).await;
    link.address("a", "add", "198.51.100.1/24");
    a.until("it announces the new address", async |host| {
        own_addresses(host).await.len() == 2
    })
    .await;
    assert_eq!(a.nodes().await[0].route, mesh::Route::Direct);

    // The two now have only a network that they weren't on before.
    link.address("b", "add", "198.51.100.2/24");
    b.until("it announces the new address", async |host| {
        own_addresses(host).await.len() == 2
    })
    .await;
    link.address("a", "del", "192.0.2.1/24");
    link.address("b", "del", "192.0.2.2/24");
    a.until("it announces only the new address", async |host| {
        own_addresses(host).await == ["198.51.100.1"]
    })
    .await;
    let told = json!({"sealed": false, "begun": true, "description": "Moved"});
    a.ask::<Value>("/process/tell", told).await;
    b.until("it hears from the other on the new network", async |host| {
        host.nodes().await[0].node.description.as_deref() == Some("Moved")
    })
    .await;
}

// spec: MPRC#excluded-interfaces
// spec: MPRC#excluded-connection
#[tokio::test]
async fn an_excluded_network_is_used_only_once_it_is_asked_for() {
    let Some(link) = Link::new() else { return };
    let (a, b) = joined(&link).await;
    let tell = async |host: &Host<'_>, of: Value| {
        let mut told = json!({"sealed": false, "begun": true});
        told.as_object_mut()
            .unwrap()
            .extend(of.as_object().unwrap().clone());
        host.ask::<Value>("/process/tell", told).await;
    };
    let excluded = json!({"excluded_networks": ["100.64.0.1/32"]});
    tell(&a, excluded.clone()).await;
    link.tailnet();
    b.until("it announces its address there", async |host| {
        own_addresses(host).await.len() == 2
    })
    .await;
    assert_eq!(own_addresses(&a).await, ["192.0.2.1"]);

    // The two are left with that network alone, while neither excludes it.
    tell(&a, json!({})).await;
    a.until("it announces its address there", async |host| {
        own_addresses(host).await.len() == 2
    })
    .await;
    link.address("a", "del", "192.0.2.1/24");
    link.address("b", "del", "192.0.2.2/24");
    tell(&a, json!({"description": "Moved"})).await;
    b.until("it hears from the other there", async |host| {
        host.nodes().await[0].node.description.as_deref() == Some("Moved")
    })
    .await;
    assert!(!a.nodes().await[0].route_excluded);

    let conditions = async |host: &Host<'_>| {
        let watched: Watched = host.ask(WATCH, json!({})).await;
        watched.conditions.excluded
    };
    tell(&a, excluded.clone()).await;
    a.until("it says so of the connection", async |host| {
        !conditions(host).await.is_empty()
    })
    .await;
    let second = b.id().await;
    let [only] = &conditions(&a).await[..] else {
        panic!("expected one excluded connection");
    };
    assert_eq!(only.node.node_id, second);
    assert_eq!(only.address, "100.64.0.2:6374");
    let node = &a.nodes().await[0];
    assert!(node.route_excluded && node.route == mesh::Route::Direct);
    assert_eq!(own_addresses(&a).await, Vec::<String>::new());

    // spec: MSHM#setting-a-peers-addresses
    let give = async |address: &str| {
        let params = json!({"node": second, "addresses": [address]});
        a.try_to("/mesh/nodes/addresses", params).await
    };
    assert!(give("100.64.0.1").await.is_err());
    let taken = give("100.64.0.2").await.unwrap();
    let mut given = excluded;
    given["addresses"] = json!({second.as_str(): taken["addresses"]});
    tell(&a, given).await;
    a.until("the connection is as was asked for", async |host| {
        conditions(host).await.is_empty()
    })
    .await;
    assert_eq!(a.nodes().await[0].route, mesh::Route::Direct);
}

/// Kill a process as it answers a request to leave, each time a little later
/// than the last.
// spec: MPRC#mesh-directory-contents
// spec: MSHM#leaving
#[tokio::test]
async fn a_departure_cut_off_is_seen_through() {
    let Some(link) = Link::new() else { return };
    let (a, mut b) = tokio::join!(Host::new(&link, "a"), Host::new(&link, "b"));
    let mut left = 0;
    for after in [0, 1, 2, 4, 6, 8, 12, 20] {
        let issued: mesh::IssuedInvite = a.ask("/mesh/invites/issue", json!({})).await;
        let join = json!({"ticket": issued.ticket});
        b.ask::<Value>("/mesh/join", join).await;
        b.until_connected().await;
        let former = b.id().await;

        let socket = b.socket();
        let leave = async move { ask(&socket, &request("/mesh/leave", Value::Null)).await };
        let leaving = tokio::spawn(leave);
        tokio::time::sleep(Duration::from_millis(after)).await;
        b.stop("KILL");
        let answered = leaving.await.unwrap().is_ok();
        // What was asked for is written down before anything is done about it.
        let state = rusqlite::Connection::open(b.directory.path().join("mesh/mesh.db")).unwrap();
        let count = |table| {
            let count = format!("SELECT count(*) FROM {table}");
            state
                .query_row(&count, [], |row| row.get::<_, u32>(0))
                .unwrap()
        };
        let was_begun = count("departing") > 0;
        let reports = "report WHERE json_extract(what, '$.type') = 'MeshLeft'";
        let was_done = count(reports) > left;
        assert!(was_done || !answered);
        drop(state);
        eprintln!("killed after {after} ms: begun {was_begun}, done {was_done}");

        b.start().await;
        if !was_begun && !was_done {
            assert_eq!(b.id().await, former);
            b.until_connected().await;
            b.ask::<Value>("/mesh/leave", Value::Null).await;
        }
        b.until("it has left", async |host| host.id().await != former)
            .await;
        left += 1;
        assert_eq!(b.status().await.alone, Some(true));
        let happened = b.happened().await;
        let lefts = happened
            .iter()
            .filter(|what| matches!(what, MeshChange::Left { .. }));
        assert_eq!(lefts.count(), left as usize);
        a.until("the departure is known", async |host| {
            host.nodes().await.is_empty()
        })
        .await;
        let keys = std::fs::read_dir(b.directory.path().join("mesh")).unwrap();
        let keys = keys.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let keys = keys.filter(|name| name.ends_with(".key") && name != "mesh.db.key");
        assert_eq!(keys.collect::<Vec<_>>(), [format!("{}.key", b.id().await)]);
    }
}
