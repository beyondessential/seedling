use std::{collections::HashMap, net::Ipv6Addr};

use parking_lot::Mutex;

use super::*;
use crate::system::{
    backends::Backends,
    stub::{StubContainerRuntime, StubNetworkProxy, StubProcessManager},
};

fn prefix() -> Ipv6Net {
    "fd5e:1234:5678::/48".parse().unwrap()
}

fn refused(protocol: Protocol) -> Failure {
    Failure {
        protocol,
        reason: "failed: refused".to_owned(),
    }
}

/// A host whose endpoints answer as the test says.
struct FakeProbe {
    /// `None` is a listing that fails.
    users: Mutex<Option<Vec<String>>>,
    from_containers: Mutex<HashMap<String, Probed>>,
    from_host: Mutex<Probed>,
    mesh_listens: Mutex<Probed>,
}

impl FakeProbe {
    fn answering(from_container: Probed) -> Self {
        Self {
            users: Mutex::new(Some(vec!["one".to_owned()])),
            from_containers: Mutex::new([("one".to_owned(), from_container)].into()),
            from_host: Mutex::new(Probed::Reachable),
            mesh_listens: Mutex::new(Probed::Reachable),
        }
    }

    fn set(&self, from_container: Probed) {
        self.from_containers
            .lock()
            .insert("one".to_owned(), from_container);
    }
}

impl Probe for FakeProbe {
    fn users(&self, _: Endpoint) -> BoxFuture<'_, Result<Vec<String>, BoxError>> {
        let users = self.users.lock().clone();
        Box::pin(async move { users.ok_or_else(|| "no listing".into()) })
    }

    fn connect<'a>(
        &'a self,
        from: Origin<'a>,
        _: SocketAddr,
        _: &'a [Protocol],
    ) -> BoxFuture<'a, Probed> {
        let answer = match from {
            Origin::Host => self.from_host.lock().clone(),
            Origin::Container(name) => self.from_containers.lock()[name].clone(),
        };
        Box::pin(async move { answer })
    }

    fn mesh_listens(&self) -> Probed {
        self.mesh_listens.lock().clone()
    }
}

fn blocked() -> Probed {
    Probed::Unreachable(vec![refused(Protocol::Tcp)])
}

/// The active faults, as their subjects and descriptions.
fn faults(db: &DbHandle) -> Vec<(String, String)> {
    db.call(|db| faults::list_active_faults(db, None).unwrap())
        .into_iter()
        .map(|f| {
            assert_eq!(f.app.as_str(), "_system");
            assert_eq!(f.kind, "runtime_endpoint_unreachable");
            (f.subject, f.description)
        })
        .collect()
}

fn subjects(db: &DbHandle) -> Vec<String> {
    faults(db).into_iter().map(|(subject, _)| subject).collect()
}

async fn steps(watch: &mut Watch, probe: &FakeProbe, db: &DbHandle, times: usize) {
    for _ in 0..times {
        watch.step(probe, db).await;
    }
}

// spec: INFRA#runtime-endpoint-checks
// spec: FLT#host-faults
#[tokio::test]
async fn the_third_failure_in_a_row_files_the_fault_and_one_success_clears_it() {
    let db = DbHandle::open_in_memory().unwrap();
    let probe = FakeProbe::answering(blocked());
    let mut watch = Watch::new(Endpoint::Certificates, &prefix());

    steps(&mut watch, &probe, &db, 2).await;
    assert!(subjects(&db).is_empty());
    probe.set(Probed::Reachable);
    steps(&mut watch, &probe, &db, 1).await;
    probe.set(blocked());
    steps(&mut watch, &probe, &db, 2).await;
    assert!(subjects(&db).is_empty(), "a success restarts the count");

    steps(&mut watch, &probe, &db, 1).await;
    assert_eq!(subjects(&db), ["certificates"]);
    steps(&mut watch, &probe, &db, 2).await;
    assert_eq!(subjects(&db), ["certificates"], "filed once");

    probe.set(Probed::Reachable);
    steps(&mut watch, &probe, &db, 1).await;
    assert!(subjects(&db).is_empty());

    probe.set(blocked());
    steps(&mut watch, &probe, &db, 3).await;
    assert_eq!(subjects(&db), ["certificates"], "filed again");
}

// spec: INFRA#runtime-endpoint-checks
#[tokio::test]
async fn a_check_that_cannot_be_carried_out_changes_neither_the_count_nor_the_fault() {
    let db = DbHandle::open_in_memory().unwrap();
    let probe = FakeProbe::answering(blocked());
    let mut watch = Watch::new(Endpoint::Certificates, &prefix());
    let undetermined = || Probed::Undetermined("it is not running".to_owned());

    steps(&mut watch, &probe, &db, 2).await;
    probe.set(undetermined());
    steps(&mut watch, &probe, &db, 5).await;
    assert!(subjects(&db).is_empty());
    probe.set(blocked());
    steps(&mut watch, &probe, &db, 1).await;
    assert_eq!(subjects(&db), ["certificates"], "the count was kept");

    probe.set(undetermined());
    steps(&mut watch, &probe, &db, 5).await;
    *probe.users.lock() = None;
    steps(&mut watch, &probe, &db, 5).await;
    assert_eq!(
        subjects(&db),
        ["certificates"],
        "a listing that fails is not an endpoint out of use"
    );
}

// spec: INFRA#runtime-endpoint-checks
#[tokio::test(start_paused = true)]
async fn a_check_that_never_ends_is_one_that_could_not_be_carried_out() {
    struct Hung;
    impl Probe for Hung {
        fn users(&self, _: Endpoint) -> BoxFuture<'_, Result<Vec<String>, BoxError>> {
            Box::pin(std::future::pending())
        }
        fn connect<'a>(
            &'a self,
            _: Origin<'a>,
            _: SocketAddr,
            _: &'a [Protocol],
        ) -> BoxFuture<'a, Probed> {
            Box::pin(std::future::pending())
        }
        fn mesh_listens(&self) -> Probed {
            Probed::Reachable
        }
    }
    let db = DbHandle::open_in_memory().unwrap();
    let mut watch = Watch::new(Endpoint::Dns, &prefix());
    watch.step(&Hung, &db).await;
    assert_eq!((watch.failures, watch.undetermined), (0, 1));
}

// spec: FLT#host-faults
#[tokio::test]
async fn an_endpoint_out_of_use_has_no_fault() {
    let db = DbHandle::open_in_memory().unwrap();
    let probe = FakeProbe::answering(blocked());
    let mut watch = Watch::new(Endpoint::Dns, &prefix());
    steps(&mut watch, &probe, &db, 3).await;
    assert_eq!(subjects(&db), ["dns"]);
    *probe.users.lock() = Some(vec![]);
    steps(&mut watch, &probe, &db, 1).await;
    assert!(subjects(&db).is_empty());
}

// spec: FLT#host-faults
#[tokio::test]
async fn a_fault_left_by_an_earlier_run_is_cleared_and_another_endpoints_is_not() {
    let db = DbHandle::open_in_memory().unwrap();
    let probe = FakeProbe::answering(blocked());
    for endpoint in Endpoint::ALL {
        steps(&mut Watch::new(endpoint, &prefix()), &probe, &db, 3).await;
    }

    let mut watch = Watch::new(Endpoint::Dns, &prefix());
    steps(&mut watch, &probe, &db, 1).await;
    assert_eq!(subjects(&db).len(), 4, "one failure clears nothing");
    probe.set(Probed::Reachable);
    steps(&mut watch, &probe, &db, 1).await;
    let mut left = subjects(&db);
    left.sort();
    assert_eq!(left, ["certificates", "mesh", "metadata"]);
}

// spec: FLT#host-faults
#[tokio::test]
async fn the_fault_says_what_fails_what_it_stops_and_the_likely_cause() {
    let db = DbHandle::open_in_memory().unwrap();
    let probe = FakeProbe::answering(blocked());
    let mut watch = Watch::new(Endpoint::Certificates, &prefix());
    steps(&mut watch, &probe, &db, 3).await;
    let description = || faults(&db).remove(0).1;
    assert_eq!(
        description(),
        "the proxy cannot reach the certificate endpoint at [fd5e:1234:5678:ff00::1]:7892 \
         through the host interface sdl-proxy (TCP failed: refused); until it can be reached, \
         apps do not answer over HTTPS unless the proxy already holds their certificate. The \
         runtime is listening there, so the host's firewall is likely to be dropping what arrives on sdl-proxy."
    );

    // The text follows a cause that changes while the fault stays active.
    *probe.from_host.lock() = blocked();
    steps(&mut watch, &probe, &db, 1).await;
    assert!(description().ends_with("The runtime is not listening there."));
    *probe.from_host.lock() = Probed::Undetermined("no sockets".to_owned());
    steps(&mut watch, &probe, &db, 1).await;
    assert!(description().ends_with("listening there is not known: no sockets."));
}

// spec: FLT#host-faults
#[test]
fn the_dns_fault_tells_its_protocols_apart() {
    let watch = Watch::new(Endpoint::Dns, &prefix());
    let both = [refused(Protocol::Tcp), refused(Protocol::Udp)];
    let description = watch.describe(&both, &Probed::Unreachable(vec![refused(Protocol::Udp)]));
    assert!(description.contains("[fd5e:1234:5678:fd00::1]:53"));
    assert!(description.contains("(TCP failed: refused, UDP failed: refused)"));
    assert!(description.contains(
        "The runtime is not listening there over UDP. The runtime is listening there over TCP, \
         so the host's firewall"
    ));
    let description = watch.describe(&both, &Probed::Unreachable(both.to_vec()));
    assert!(description.ends_with("The runtime is not listening there."));
}

// The metadata endpoint refuses the host's own connections, so one says nothing
// about whether the runtime is listening.
// spec: FLT#host-faults
#[tokio::test]
async fn the_metadata_fault_does_not_ask_the_host() {
    let probe = FakeProbe::answering(blocked());
    *probe.from_host.lock() = blocked();
    let watch = Watch::new(Endpoint::Metadata, &prefix());
    let Checked::Unreachable(description) = watch.check(&probe).await else {
        panic!("the endpoint is blocked");
    };
    assert!(description.contains("[fd5e:1234:5678:fffe::2]:80"));
    assert!(description.contains("The runtime is listening there"));
}

// Nor does the mesh link endpoint take one, so the mesh process is asked.
// spec: FLT#host-faults
#[tokio::test]
async fn the_mesh_fault_says_what_the_mesh_process_does() {
    let probe = FakeProbe::answering(blocked());
    *probe.from_host.lock() = blocked();
    let watch = Watch::new(Endpoint::MeshLink, &prefix());
    let description = async || match watch.check(&probe).await {
        Checked::Unreachable(description) => description,
        other => panic!("the endpoint is blocked: {other:?}"),
    };
    let said = description().await;
    assert!(said.contains("[fd6d:6573:6800::1]:7895"), "{said}");
    assert!(said.contains("The mesh process is listening there, so the host's firewall"));
    *probe.mesh_listens.lock() = blocked();
    let said = description().await;
    assert!(
        said.ends_with("The mesh process is not listening there."),
        "{said}"
    );
    *probe.mesh_listens.lock() = Probed::Undetermined("it has yet to say".to_owned());
    let said = description().await;
    assert!(
        said.ends_with(
            "Whether the mesh process is listening there is not known: it has yet to say."
        ),
        "{said}"
    );
}

// spec: INFRA#runtime-endpoint-checks
#[tokio::test]
async fn an_undetermined_check_gives_the_reason_of_every_container_it_tried() {
    let probe = FakeProbe::answering(Probed::Reachable);
    let names: Vec<String> = (0..MAX_CONTAINERS + 2).map(|i| format!("c{i}")).collect();
    for (i, name) in names.iter().enumerate() {
        probe
            .from_containers
            .lock()
            .insert(name.clone(), Probed::Undetermined(format!("reason {i}")));
    }
    *probe.users.lock() = Some(names);

    let watch = Watch::new(Endpoint::Metadata, &prefix());
    let Checked::Undetermined(why) = watch.check(&probe).await else {
        panic!("no container could be connected from");
    };
    for i in 0..MAX_CONTAINERS {
        assert!(why.contains(&format!("c{i}: reason {i}")), "{why}");
    }
    assert!(!why.contains("c5"), "only the first few are tried: {why}");
    assert!(why.contains("2 further containers were not tried"), "{why}");
}

// spec: INFRA#runtime-endpoint-checks
#[test]
fn an_attempt_that_could_not_be_made_over_either_protocol_keeps_both_reasons() {
    let reason = |s: &str| Err(s.to_owned());
    assert_eq!(
        outcome([reason("no socket"), reason("no address")]),
        Probed::Undetermined("no socket; no address".to_owned())
    );
    // A failure is what the check reports, whether or not the other protocol
    // could be tried at all.
    assert_eq!(
        outcome([Ok(Some(refused(Protocol::Tcp))), reason("no address")]),
        Probed::Unreachable(vec![refused(Protocol::Tcp)])
    );
    assert_eq!(outcome([Ok(None), Ok(None)]), Probed::Reachable);
}

#[tokio::test]
async fn a_container_that_cannot_be_connected_from_is_passed_over() {
    let probe = FakeProbe::answering(Probed::Undetermined("it is not running".to_owned()));
    *probe.users.lock() = Some(vec!["one".to_owned(), "two".to_owned()]);
    probe
        .from_containers
        .lock()
        .insert("two".to_owned(), Probed::Reachable);
    let watch = Watch::new(Endpoint::Metadata, &prefix());
    assert_eq!(watch.check(&probe).await, Checked::Reachable);
}

/// Hands out the test's own network as every container's.
#[derive(Default)]
struct SharedNetwork {
    /// The container to replace, under a new process, as its network is joined.
    restarts: Option<(Arc<StubContainerRuntime>, &'static str)>,
}

impl ContainerNetworks for SharedNetwork {
    fn sockets(&self, _: u32) -> BoxFuture<'_, Result<NetworkSockets, BoxError>> {
        if let Some((containers, name)) = &self.restarts {
            containers.seed_container_on(name, PROXY_NETWORK, &[]);
        }
        Box::pin(async { Ok(NetworkSockets::create()?) })
    }
}

fn mesh() -> Arc<Mesh> {
    let db = DbHandle::open_in_memory().unwrap();
    let events = seedling_protocol::events::new_event_channel();
    let process = Arc::new(crate::runtime::mesh::stub::StubMesh::default());
    Mesh::new(
        process,
        crate::runtime::mesh::Around::for_tests(&db, events),
    )
}

/// A system on stubs, and the container runtime under it.
fn host(dir: &std::path::Path) -> (Arc<System>, Arc<StubContainerRuntime>) {
    let containers = Arc::new(StubContainerRuntime::new(dir.join("volumes")));
    let process = Arc::new(StubProcessManager::new(Arc::clone(&containers)));
    let system = System::for_tests(
        Backends::working(Arc::clone(&containers) as _, process),
        Arc::new(StubNetworkProxy),
        dir,
    );
    (Arc::new(system), containers)
}

// spec: INFRA#runtime-endpoint-checks
#[tokio::test]
async fn an_endpoint_is_in_use_while_a_container_that_connects_to_it_runs() {
    let dir = tempfile::tempdir().unwrap();
    let (system, containers) = host(dir.path());
    let mesh = mesh();
    let mut probe = HostProbe {
        system: Arc::clone(&system),
        networks: Arc::new(SharedNetwork::default()),
        relays_dns: true,
        mesh: Arc::clone(&mesh),
    };
    for endpoint in Endpoint::ALL {
        assert!(probe.users(endpoint).await.unwrap().is_empty());
    }

    containers.seed_container_on("proxy", PROXY_NETWORK, &[]);
    containers.seed_container_on("resolver", RESOLVER_NETWORK, &[]);
    containers.seed_container_on("app", "seedling-app", &[(INSTANCE_LABEL, "1")]);
    assert_eq!(
        probe.users(Endpoint::Certificates).await.unwrap(),
        ["proxy"]
    );
    assert_eq!(probe.users(Endpoint::Dns).await.unwrap(), ["resolver"]);
    assert!(
        probe.users(Endpoint::Metadata).await.unwrap().is_empty(),
        "the runtime does not serve it yet"
    );
    system.metadata.ensure(&*system.data_plane).await.unwrap();
    assert_eq!(probe.users(Endpoint::Metadata).await.unwrap(), ["app"]);

    containers.seed_container_on("linked", "seedling-linked", &[(INSTANCE_LABEL, "2")]);
    mesh.note_pods_with_links(["2".to_owned()].into());
    let users = async || probe.users(Endpoint::MeshLink).await.unwrap();
    assert!(
        users().await.is_empty(),
        "there is no mesh process to be reached"
    );
    let following = tokio::spawn(Arc::clone(&mesh).keep_running());
    while mesh.found().is_none() {
        time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(users().await, ["linked"]);
    assert_eq!(probe.mesh_listens(), Probed::Reachable);
    mesh.note_pods_with_links(Default::default());
    assert!(users().await.is_empty());
    following.abort();

    probe.relays_dns = false;
    assert!(probe.users(Endpoint::Dns).await.unwrap().is_empty());
}

// spec: INFRA#runtime-endpoint-checks
#[tokio::test]
async fn a_container_that_restarts_during_the_check_is_not_connected_from() {
    let dir = tempfile::tempdir().unwrap();
    let (system, containers) = host(dir.path());
    containers.seed_container_on("proxy", PROXY_NETWORK, &[]);
    let listener = tokio::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let probe = |restarts| HostProbe {
        system: Arc::clone(&system),
        networks: Arc::new(SharedNetwork { restarts }),
        relays_dns: true,
        mesh: mesh(),
    };
    let from = Origin::Container("proxy");
    let tcp = &[Protocol::Tcp];
    assert_eq!(
        probe(None).connect(from, addr, tcp).await,
        Probed::Reachable
    );
    let restarting = probe(Some((Arc::clone(&containers), "proxy")));
    assert!(matches!(
        restarting.connect(from, addr, tcp).await,
        Probed::Undetermined(_)
    ));
    assert!(matches!(
        probe(None)
            .connect(Origin::Container("gone"), addr, tcp)
            .await,
        Probed::Undetermined(_)
    ));
}

/// The protocols that failed.
async fn failed(addr: SocketAddr, protocols: &[Protocol]) -> Vec<Protocol> {
    match connect(NetworkSockets::create().unwrap(), addr, protocols).await {
        Probed::Reachable => vec![],
        Probed::Unreachable(failures) => failures.iter().map(|f| f.protocol).collect(),
        Probed::Undetermined(reason) => panic!("undetermined: {reason}"),
    }
}

// spec: INFRA#runtime-endpoint-checks
#[tokio::test]
async fn both_protocols_of_the_dns_relay_have_to_answer() {
    let both = Endpoint::Dns.protocols();
    let udp = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = udp.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0; 64];
        loop {
            let (n, from) = udp.recv_from(&mut buf).await.unwrap();
            udp.send_to(&buf[..n], from).await.unwrap();
        }
    });
    assert_eq!(failed(addr, both).await, [Protocol::Tcp]);
    let tcp = tokio::net::TcpListener::bind(addr).await.unwrap();
    assert_eq!(failed(addr, both).await, []);

    let tcp_only = tokio::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = tcp_only.local_addr().unwrap();
    assert_eq!(failed(addr, both).await, [Protocol::Udp]);
    assert_eq!(failed(addr, &[Protocol::Tcp]).await, []);
    drop(tcp);
}

// spec: INFRA#runtime-endpoint-checks
#[tokio::test]
async fn an_endpoint_that_gives_no_answer_is_unreachable_and_nothing_is_sent_over_tcp() {
    // Takes datagrams and never answers.
    let silent = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = silent.local_addr().unwrap();
    assert_eq!(failed(addr, &[Protocol::Udp]).await, [Protocol::Udp]);

    let listener = tokio::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    assert_eq!(failed(addr, &[Protocol::Tcp]).await, []);
    let (mut connection, _) = listener.accept().await.unwrap();
    let mut sent = vec![];
    tokio::io::AsyncReadExt::read_to_end(&mut connection, &mut sent)
        .await
        .unwrap();
    assert!(sent.is_empty());
}
