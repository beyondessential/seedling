//! Checks that containers can reach the addresses at which the runtime itself
//! listens, and that the proxy can reach apps, and the fault for one that
//! cannot be reached.
//!
//! These connections end at the host or are forwarded by it, so a host firewall
//! can drop them whatever the runtime's own packet rules accept, and nothing
//! else notices: the proxy waits for a certificate, lookups time out. A
//! connection made on the host meets none of those rules, so a check connects
//! from inside a container's network.
//!
//! The checks have a task of their own, so they take no time from the
//! reconciler, and they hold nothing back.
//
// spec: INFRA#runtime-endpoint-checks

use std::{
    cell::Cell,
    fmt,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use ipnet::Ipv6Net;
use parking_lot::Mutex;
use seedling_protocol::names::AppName;
use tokio::{net::UdpSocket, task::JoinHandle, time};

use super::{
    BoxError, BoxFuture, CERTIFICATE_ENDPOINT_PORT, ContainerFilter, ContainerNetworks,
    ContainerStatus, NetworkSockets, POD_BRIDGE_PREFIX, PROXY_BRIDGE, RESOLVER_BRIDGE, System,
    caddy::PROXY_NETWORK,
    metadata_endpoint, proxy_bridge_gateway,
    resolver::{DNS_RELAY_PORT, RESOLVER_NETWORK, resolver_gateway_addr},
    types::{
        DataPlaneRules, ForwardProto, INSTANCE_LABEL, L4Proto, ProxyConfig, ProxyRouteHandler,
    },
};
use crate::runtime::{
    db::DbHandle,
    faults::{self, FaultKey, FaultMeta},
};

const FAULT_KIND: &str = "runtime_endpoint_unreachable";

/// The time between checks. Three make a fault, so one is filed about a minute
/// after an endpoint is cut off.
const INTERVAL: Duration = Duration::from_secs(20);

/// How many checks in a row fail before the fault is filed.
const FAULT_AFTER_FAILURES: u32 = 3;

/// How long an endpoint has to answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// How long an unanswered datagram waits before it is sent again.
const RESEND_AFTER: Duration = Duration::from_secs(1);

/// How long a whole check may take, the container runtime's answers included.
/// With [`INTERVAL`] it keeps checks less than a minute apart.
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

/// How many containers are tried before a check is given up as one that could
/// not be carried out.
const MAX_CONTAINERS: usize = 5;

/// How many apps' addresses are tried before a check is given up as one that
/// could not be carried out. Each may take [`ANSWER_TIMEOUT`], and together they
/// have to fit in [`CHECK_TIMEOUT`].
const MAX_APP_ADDRS: usize = 3;

/// What is sent to the DNS relay, which answers a datagram too short for a DNS
/// query by sending it back.
const DATAGRAM: &[u8] = b"seedling";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    Certificates,
    Dns,
    Metadata,
    /// The pods the proxy sends traffic to, rather than an address of the
    /// runtime's.
    Apps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Protocol {
    Tcp,
    Udp,
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Tcp => "TCP",
            Self::Udp => "UDP",
        })
    }
}

impl Endpoint {
    const ALL: [Self; 4] = [Self::Certificates, Self::Dns, Self::Metadata, Self::Apps];

    // spec: FLT#host-faults
    fn subject(self) -> &'static str {
        match self {
            Self::Certificates => "certificates",
            Self::Dns => "dns",
            Self::Metadata => "metadata",
            Self::Apps => "apps",
        }
    }

    /// Where it is, but for apps, whose pods come and go.
    // spec: INFRA#runtime-endpoints
    fn addr(self, node_prefix: &Ipv6Net) -> Option<SocketAddr> {
        Some(match self {
            Self::Certificates => SocketAddr::new(
                IpAddr::V6(proxy_bridge_gateway(node_prefix)),
                CERTIFICATE_ENDPOINT_PORT,
            ),
            Self::Dns => SocketAddr::new(
                IpAddr::V6(resolver_gateway_addr(node_prefix)),
                DNS_RELAY_PORT,
            ),
            Self::Metadata => metadata_endpoint::endpoint_addr(node_prefix).into(),
            Self::Apps => return None,
        })
    }

    fn protocols(self) -> &'static [Protocol] {
        match self {
            Self::Certificates | Self::Metadata | Self::Apps => &[Protocol::Tcp],
            Self::Dns => &[Protocol::Tcp, Protocol::Udp],
        }
    }

    /// The endpoint, and the containers that connect to it.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Certificates => ("certificate endpoint", "the proxy"),
            Self::Dns => ("DNS relay", "the resolver"),
            Self::Metadata => ("metadata endpoint", "pods"),
            Self::Apps => ("app", "the proxy"),
        }
    }

    /// What listens at it.
    fn listener(self) -> &'static str {
        match self {
            Self::Certificates | Self::Dns | Self::Metadata => "The runtime",
            Self::Apps => "The app",
        }
    }

    /// The host interface its connections arrive on.
    fn interface(self) -> String {
        match self {
            Self::Certificates | Self::Apps => PROXY_BRIDGE.to_owned(),
            Self::Dns => RESOLVER_BRIDGE.to_owned(),
            Self::Metadata => format!("{POD_BRIDGE_PREFIX}*"),
        }
    }

    fn effect(self) -> &'static str {
        match self {
            Self::Certificates => {
                "apps do not answer over HTTPS unless the proxy already holds their certificate"
            }
            Self::Dns => "containers cannot resolve names outside the host",
            Self::Metadata => "apps cannot use the metadata endpoint",
            Self::Apps => "the proxy cannot pass requests on to any app",
        }
    }
}

/// Where a connection is made from.
#[derive(Debug, Clone, Copy)]
enum Origin<'a> {
    Host,
    /// The network of the container with this name.
    Container(&'a str),
}

/// A protocol the endpoint did not answer over, and what came instead.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failure {
    protocol: Protocol,
    reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Probed {
    Reachable,
    /// At least one failure.
    Unreachable(Vec<Failure>),
    /// The connection could not be attempted, which says nothing about the
    /// endpoint.
    Undetermined(String),
}

#[derive(Debug, PartialEq, Eq)]
enum Checked {
    /// No running container uses the endpoint.
    NotInUse,
    Reachable,
    /// The fault's description.
    Unreachable(String),
    Undetermined(String),
}

/// What a check asks of the host.
trait Probe: Send + Sync + 'static {
    /// The running containers that use `endpoint`, none when it is not in use.
    /// An `Err` is a listing that could not be read, never an endpoint out of
    /// use.
    fn users(&self, endpoint: Endpoint) -> BoxFuture<'_, Result<Vec<String>, BoxError>>;

    fn connect<'a>(
        &'a self,
        from: Origin<'a>,
        addr: SocketAddr,
        protocols: &'a [Protocol],
    ) -> BoxFuture<'a, Probed>;

    /// Where the proxy sends apps' traffic, or `None` while that is not known.
    fn app_addrs(&self) -> Option<Vec<SocketAddr>>;
}

/// The addresses the proxy sends apps' traffic to over TCP, by the
/// configuration and rules last applied.
// spec: INFRA#runtime-endpoint-checks
#[derive(Debug, Default)]
pub struct AppAddrs(Mutex<Option<Vec<SocketAddr>>>);

impl AppAddrs {
    /// Take the addresses from a configuration and rules just applied.
    // spec: INFRA#runtime-endpoint-checks
    pub(crate) fn follow(&self, config: &ProxyConfig, rules: &DataPlaneRules) {
        let unreadable = Cell::new(false);
        let read = |upstream: &str, addr: Option<&str>| {
            let addr: Option<SocketAddr> = addr.and_then(|addr| addr.parse().ok());
            if addr.is_none() {
                unreadable.set(true);
                tracing::warn!(upstream, "could not read where the proxy sends traffic");
            }
            addr
        };
        let routes = config
            .virtual_hosts
            .iter()
            .flat_map(|host| &host.routes)
            .chain(config.service_listeners.iter().flat_map(|l| &l.routes))
            .filter_map(|route| match &route.handler {
                ProxyRouteHandler::ReverseProxy { upstreams, .. } => Some(upstreams),
                _ => None,
            })
            .flatten()
            .filter_map(|upstream| read(upstream, upstream.strip_prefix("http://")));
        // The proxy gives a service's address for these, which the rules
        // translate to its pods. One pod is always the same to a check, where
        // the service's address may lead to a different one each time.
        let translated = config
            .l4_routes
            .iter()
            .filter(|route| route.proto == L4Proto::Tcp && route.http_service.is_none())
            .flat_map(|route| &route.upstreams)
            .filter_map(|upstream| read(upstream, Some(upstream)))
            .flat_map(|service| {
                rules.service_dnat.iter().filter(move |rule| {
                    rule.proto != ForwardProto::Udp
                        && SocketAddr::from((rule.service_ip, rule.service_port)) == service
                })
            })
            .flat_map(|rule| &rule.backends)
            .map(|backend| SocketAddr::from(*backend));
        let mut addrs = Vec::new();
        for addr in routes.chain(translated) {
            if !addrs.contains(&addr) {
                addrs.push(addr);
            }
        }
        // An empty list says the proxy serves no app, which an upstream that
        // could not be read does not show.
        *self.0.lock() = (!addrs.is_empty() || !unreadable.get()).then_some(addrs);
    }
}

/// The checks of every runtime endpoint.
pub struct EndpointChecks {
    pub system: Arc<System>,
    pub networks: Arc<dyn ContainerNetworks>,
    pub db: DbHandle,
    pub node_prefix: Ipv6Net,
    /// Whether the resolver forwards to the host's own, through the DNS relay.
    pub relays_dns: bool,
}

impl EndpointChecks {
    /// Check each endpoint now and at every interval, for as long as the
    /// runtime runs.
    pub fn spawn(self) -> JoinHandle<()> {
        let db = self.db.clone();
        let node_prefix = self.node_prefix;
        let probe = HostProbe {
            system: self.system,
            networks: self.networks,
            relays_dns: self.relays_dns,
        };
        tokio::spawn(async move {
            let mut watches = Endpoint::ALL.map(|endpoint| Watch::new(endpoint, &node_prefix));
            let mut ticks = time::interval(INTERVAL);
            ticks.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
            loop {
                ticks.tick().await;
                futures_util::future::join_all(
                    watches.iter_mut().map(|watch| watch.step(&probe, &db)),
                )
                .await;
            }
        })
    }
}

/// How the checks of one endpoint have gone.
struct Watch {
    endpoint: Endpoint,
    /// See [`Endpoint::addr`].
    addr: Option<SocketAddr>,
    /// Failures since the last success.
    failures: u32,
    /// Checks in a row that could not be carried out.
    undetermined: u32,
    /// Whether the endpoint's fault is known not to be active. A new run does
    /// not know: an earlier one may have left it.
    clear: bool,
}

impl Watch {
    fn new(endpoint: Endpoint, node_prefix: &Ipv6Net) -> Self {
        Self {
            endpoint,
            addr: endpoint.addr(node_prefix),
            failures: 0,
            undetermined: 0,
            clear: false,
        }
    }

    async fn step(&mut self, probe: &dyn Probe, db: &DbHandle) {
        let checked = time::timeout(CHECK_TIMEOUT, self.check(probe))
            .await
            .unwrap_or_else(|_| {
                Checked::Undetermined(format!("it took more than {}s", CHECK_TIMEOUT.as_secs()))
            });
        self.settle(checked, db);
    }

    async fn check(&self, probe: &dyn Probe) -> Checked {
        let users = match probe.users(self.endpoint).await {
            Ok(users) if users.is_empty() => return Checked::NotInUse,
            Ok(users) => users,
            Err(e) => {
                return Checked::Undetermined(format!("the containers could not be listed: {e}"));
            }
        };
        let Some(addr) = self.addr else {
            return self.check_apps(probe, &users).await;
        };
        match self.reach(probe, &users, addr).await {
            Probed::Reachable => Checked::Reachable,
            Probed::Unreachable(failures) => {
                let listening = self.listening(probe, addr, &failures).await;
                Checked::Unreachable(self.describe(addr, &failures, &listening))
            }
            Probed::Undetermined(reason) => Checked::Undetermined(reason),
        }
    }

    /// Whether the proxy, running as any of `proxies`, reaches an app. The
    /// first that answers the host itself settles it: one that does not is down,
    /// and says nothing of the way there.
    // spec: INFRA#runtime-endpoint-checks
    async fn check_apps(&self, probe: &dyn Probe, proxies: &[String]) -> Checked {
        let addrs = match probe.app_addrs() {
            Some(addrs) if addrs.is_empty() => return Checked::NotInUse,
            Some(addrs) => addrs,
            None => {
                return Checked::Undetermined(
                    "where the proxy sends traffic is not known: its configuration and the packet \
                     rules are not applied yet, or an upstream in them cannot be read"
                        .to_owned(),
                );
            }
        };
        let mut why = Vec::new();
        for &addr in addrs.iter().take(MAX_APP_ADDRS) {
            // Both at once, so that an app that starts or stops answering is
            // not met by one before and the other after.
            let (from_proxy, from_host) = tokio::join!(
                self.reach(probe, proxies, addr),
                probe.connect(Origin::Host, addr, self.endpoint.protocols()),
            );
            match (from_proxy, &from_host) {
                (Probed::Reachable, _) => return Checked::Reachable,
                (Probed::Unreachable(failures), Probed::Reachable) => {
                    return Checked::Unreachable(self.describe(addr, &failures, &from_host));
                }
                (Probed::Unreachable(_), Probed::Unreachable(_)) => {
                    why.push(format!("{addr} does not answer the host either"));
                }
                (Probed::Unreachable(_), Probed::Undetermined(reason)) => {
                    why.push(format!(
                        "{addr} could not be connected to from the host: {reason}"
                    ));
                }
                (Probed::Undetermined(reason), _) => return Checked::Undetermined(reason),
            }
        }
        Checked::Undetermined(why.join(", "))
    }

    /// Connect to `addr` from the network of the first of `users` that has one.
    async fn reach(&self, probe: &dyn Probe, users: &[String], addr: SocketAddr) -> Probed {
        // One that is just starting or ending may have no network to connect
        // from, so the next is tried.
        let mut why = Vec::new();
        for name in users.iter().take(MAX_CONTAINERS) {
            let from = Origin::Container(name);
            match probe.connect(from, addr, self.endpoint.protocols()).await {
                // Every container's reason. The last one tried stands for
                // itself alone, and which it was is the listing's order.
                Probed::Undetermined(reason) => why.push(format!("{name}: {reason}")),
                answered => return answered,
            }
        }
        let mut undetermined = format!("could not connect from {}", why.join(", "));
        let untried = users.len().saturating_sub(MAX_CONTAINERS);
        if untried > 0 {
            undetermined.push_str(&format!(
                ", and {untried} further containers were not tried"
            ));
        }
        Probed::Undetermined(undetermined)
    }

    /// Whether the runtime listens at the endpoint over each protocol that
    /// failed, found by connecting from the host itself.
    async fn listening(&self, probe: &dyn Probe, addr: SocketAddr, failures: &[Failure]) -> Probed {
        // The metadata endpoint takes no connection from the host. It is only
        // checked while the runtime serves it.
        if self.endpoint == Endpoint::Metadata {
            return Probed::Reachable;
        }
        let protocols: Vec<Protocol> = failures.iter().map(|f| f.protocol).collect();
        probe.connect(Origin::Host, addr, &protocols).await
    }

    // spec: FLT#host-faults
    fn describe(&self, addr: SocketAddr, failures: &[Failure], listening: &Probed) -> String {
        let (endpoint, containers) = self.endpoint.names();
        let interface = self.endpoint.interface();
        let effect = self.endpoint.effect();
        let listener = self.endpoint.listener();
        let failed = failures
            .iter()
            .map(|f| format!("{} {}", f.protocol, f.reason))
            .collect::<Vec<_>>()
            .join(", ");
        let cause = |over: &str| {
            format!(
                "{listener} is listening there{over}, so the host's firewall is likely to be \
                 dropping what arrives on {interface}."
            )
        };
        let not_listening = |over: &str| format!("{listener} is not listening there{over}.");
        let standing = match listening {
            Probed::Reachable => cause(""),
            Probed::Unreachable(silent) => {
                let is_silent = |p: Protocol| silent.iter().any(|f| f.protocol == p);
                let (without, with): (Vec<Protocol>, Vec<Protocol>) = failures
                    .iter()
                    .map(|f| f.protocol)
                    .partition(|p| is_silent(*p));
                match (without.as_slice(), with.as_slice()) {
                    ([without], [with]) => format!(
                        "{} {}",
                        not_listening(&format!(" over {without}")),
                        cause(&format!(" over {with}"))
                    ),
                    _ => not_listening(""),
                }
            }
            Probed::Undetermined(reason) => {
                let listener = listener.to_lowercase();
                format!("Whether {listener} is listening there is not known: {reason}.")
            }
        };
        format!(
            "{containers} cannot reach the {endpoint} at {addr} through the host interface \
             {interface} ({failed}); until it can be reached, {effect}. {standing}"
        )
    }

    /// Count the check, and file or clear the fault accordingly.
    fn settle(&mut self, checked: Checked, db: &DbHandle) {
        let subject = self.endpoint.subject();
        if let Checked::Undetermined(reason) = checked {
            self.undetermined = self.undetermined.saturating_add(1);
            if self.undetermined == FAULT_AFTER_FAILURES {
                tracing::warn!(
                    endpoint = subject,
                    reason,
                    "the last checks of a runtime endpoint could not be carried out"
                );
            }
            return;
        }
        self.undetermined = 0;
        let key = FaultKey::new(&AppName::new_unchecked("_system"), FAULT_KIND, subject);
        match checked {
            Checked::Undetermined(_) => {}
            // spec: FLT#host-faults
            Checked::NotInUse | Checked::Reachable => {
                self.failures = 0;
                if self.clear {
                    return;
                }
                match db.call(move |db| faults::clear_fault_by_key(db, &key)) {
                    Ok(_) => self.clear = true,
                    Err(e) => tracing::error!(
                        endpoint = subject,
                        error = %e,
                        "could not clear the fault of a runtime endpoint; trying again at the \
                         next check"
                    ),
                }
            }
            Checked::Unreachable(description) => {
                self.failures = self.failures.saturating_add(1);
                if self.failures < FAULT_AFTER_FAILURES {
                    return;
                }
                self.clear = false;
                // Filing an active fault again brings its description up to date.
                let filed = db.call(move |db| {
                    faults::file_once(db, &key, &FaultMeta::default(), &description)
                });
                if let Err(e) = filed {
                    tracing::error!(
                        endpoint = subject,
                        error = %e,
                        "could not file the fault of a runtime endpoint; trying again at the next \
                         check"
                    );
                }
            }
        }
    }
}

/// Probes the host the runtime is on.
struct HostProbe {
    system: Arc<System>,
    networks: Arc<dyn ContainerNetworks>,
    relays_dns: bool,
}

impl HostProbe {
    /// Sockets in the network of the container `name`.
    async fn container_sockets(&self, name: &str) -> Result<NetworkSockets, BoxError> {
        let pid = async || {
            let state = self.system.container.inspect(name).await?;
            state
                .filter(|s| s.status == ContainerStatus::Running)
                .and_then(|s| s.pid)
                .filter(|pid| *pid != 0)
                .ok_or_else(|| BoxError::from("it is not running"))
        };
        let before = pid().await?;
        let sockets = self.networks.sockets(before).await?;
        // The process may have ended before its network was joined, and its ID
        // been given to another.
        if pid().await? != before {
            return Err("it restarted meanwhile".into());
        }
        Ok(sockets)
    }
}

impl Probe for HostProbe {
    fn users(&self, endpoint: Endpoint) -> BoxFuture<'_, Result<Vec<String>, BoxError>> {
        Box::pin(async move {
            let filter = match endpoint {
                Endpoint::Certificates | Endpoint::Apps => ContainerFilter {
                    network: Some(PROXY_NETWORK),
                    running: true,
                    ..Default::default()
                },
                Endpoint::Dns if self.relays_dns => ContainerFilter {
                    network: Some(RESOLVER_NETWORK),
                    running: true,
                    ..Default::default()
                },
                Endpoint::Metadata if self.system.metadata.is_served().await => ContainerFilter {
                    label_key: Some(INSTANCE_LABEL),
                    running: true,
                    ..Default::default()
                },
                Endpoint::Dns | Endpoint::Metadata => return Ok(vec![]),
            };
            let containers = self.system.container.list(filter).await?;
            Ok(containers
                .into_iter()
                // The filter narrows what the runtime sends; the status is
                // checked again so a runtime that does not apply it cannot put
                // a stopped container in front of the probe.
                .filter(|c| c.status == ContainerStatus::Running)
                .map(|c| c.name)
                .collect())
        })
    }

    fn connect<'a>(
        &'a self,
        from: Origin<'a>,
        addr: SocketAddr,
        protocols: &'a [Protocol],
    ) -> BoxFuture<'a, Probed> {
        Box::pin(async move {
            let sockets = match from {
                Origin::Host => NetworkSockets::create().map_err(BoxError::from),
                Origin::Container(name) => self.container_sockets(name).await,
            };
            match sockets {
                Ok(sockets) => connect(sockets, addr, protocols).await,
                Err(e) => Probed::Undetermined(e.to_string()),
            }
        })
    }

    fn app_addrs(&self) -> Option<Vec<SocketAddr>> {
        self.system.app_addrs.0.lock().clone()
    }
}

/// Whether `addr` answers over every one of `protocols`.
async fn connect(sockets: NetworkSockets, addr: SocketAddr, protocols: &[Protocol]) -> Probed {
    let NetworkSockets { tcp, udp } = sockets;
    let within = async |protocol, answer: BoxFuture<'_, std::io::Result<()>>| {
        if !protocols.contains(&protocol) {
            return Ok(None);
        }
        let reason = match time::timeout(ANSWER_TIMEOUT, answer).await {
            Ok(Ok(())) => return Ok(None),
            Ok(Err(e)) if says_unreachable(&e) => format!("failed: {e}"),
            Ok(Err(e)) => return Err(e.to_string()),
            Err(_) => format!("got no answer within {}s", ANSWER_TIMEOUT.as_secs()),
        };
        Ok(Some(Failure { protocol, reason }))
    };
    let (tcp, udp) = tokio::join!(
        // Closed as soon as it is open. For the metadata endpoint a request
        // would be taken for the app's.
        within(
            Protocol::Tcp,
            Box::pin(async { tcp.connect(addr).await.map(drop) })
        ),
        within(Protocol::Udp, Box::pin(echo(udp, addr))),
    );
    outcome([tcp, udp])
}

/// What the attempt over each protocol says together: every failure, or, where
/// an attempt could not be made at all, every reason it could not.
fn outcome(attempts: [Result<Option<Failure>, String>; 2]) -> Probed {
    let mut failures = vec![];
    let mut undetermined: Option<String> = None;
    for attempt in attempts {
        match attempt {
            Ok(failure) => failures.extend(failure),
            // Both protocols' reasons: either on its own leaves out why the
            // other could not be tried.
            Err(reason) => {
                undetermined = Some(match undetermined {
                    Some(first) => format!("{first}; {reason}"),
                    None => reason,
                });
            }
        }
    }
    match undetermined {
        _ if !failures.is_empty() => Probed::Unreachable(failures),
        Some(reason) => Probed::Undetermined(reason),
        None => Probed::Reachable,
    }
}

/// Send a datagram until it comes back.
async fn echo(socket: std::net::UdpSocket, addr: SocketAddr) -> std::io::Result<()> {
    let socket = UdpSocket::from_std(socket)?;
    socket.connect(addr).await?;
    let mut buf = [0; DATAGRAM.len() + 1];
    loop {
        socket.send(DATAGRAM).await?;
        if let Ok(received) = time::timeout(RESEND_AFTER, socket.recv(&mut buf)).await
            && &buf[..received?] == DATAGRAM
        {
            return Ok(());
        }
    }
}

/// Whether `e` is the network or the far end turning the connection away, as
/// opposed to the attempt itself going wrong. A firewall that rejects rather
/// than drops gives one of these.
fn says_unreachable(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::*;
    matches!(
        e.kind(),
        ConnectionRefused
            | ConnectionReset
            | ConnectionAborted
            | HostUnreachable
            | NetworkUnreachable
            | PermissionDenied
            | TimedOut
    )
}

#[cfg(test)]
mod tests;
