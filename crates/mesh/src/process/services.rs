//! The services that the runtime has this host expose, and its links to those of
//! its peers.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv6Addr,
    sync::Arc,
    time::Duration,
};

use grove::{
    address::mesh_address,
    id::NodeId,
    node::{Connected, NotConnected, Open, Request, TurnedAway},
    service::{Access, Exposed, Protocol, Refusal, UDP_REFUSED_FOR},
};
use seedling_core::runtime::mesh::control::{RefusedLink, ToldService};
use seedling_protocol::mesh::services::{self, Direction, RefusedFor};
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};
use tracing::{debug, error, info, warn};

use super::{Live, Process, State};
use crate::{
    connections::Subject,
    forms,
    link::{Arrived, Asked, Flow, Links},
    store::LinkTo,
    targets::{Packets, TcpTarget},
};

/// How often to ask a peer that refuses a link whether it still does, and how
/// long to wait for the answer.
// spec: MSVC#links
const ASK_EVERY: Duration = Duration::from_secs(4 * 60);
const TO_ANSWER: Duration = Duration::from_secs(10);

/// What is wrong with a service, for the runtime.
type Problem = String;

fn exposed(told: &ToldService) -> Result<Exposed, Problem> {
    let name = told.name.parse().map_err(|error| format!("{error}"))?;
    let tags = told.tags.iter().map(|tag| tag.parse());
    let tags = tags.collect::<Result<_, _>>();
    Ok(Exposed {
        name,
        port: told.port,
        protocol: forms::protocol(told.protocol),
        tags: tags.map_err(|error| format!("{error}"))?,
        access: match told.access {
            services::Access::All => Access::Everyone,
            services::Access::Hosts => Access::Hosts,
            // spec: MSVC#access
            services::Access::Nodes => {
                let nodes = told.nodes.iter().map(|node| node.parse());
                let nodes = nodes.collect::<Result<_, _>>();
                Access::Nodes(nodes.map_err(|_| "it lists what is not a node ID".to_owned())?)
            }
        },
        compression: told.compression,
    })
}

/// The type of a node doesn't tell, since an unread node can have one that is
/// known here, and a removed one keeps its own.
// spec: MTRU#trusted-nodes
fn is_trusted(live: &Live, node: NodeId) -> bool {
    live.node.standing(node).trusted().is_some()
}

impl Process {
    /// Have the node expose what the runtime last said. Gives how many
    /// connections that closed to each service.
    // spec: MSVC#exposed-services
    // spec: MSVC#access
    pub(super) fn offer(&self, live: &Live) -> BTreeMap<String, usize> {
        // spec: MJN#leaving
        // What access was given to in one mesh is not for the next.
        let has_left = live.store.store.left_untold().unwrap_or_else(|error| {
            error!("exposing nothing, as the state of the mesh cannot be read: {error}");
            true
        });
        let told = match has_left {
            true => Vec::new(),
            false => self.told().unwrap_or_default().services,
        };
        let exposed = told.iter().filter_map(|service| {
            exposed(service)
                .inspect_err(|problem| {
                    error!(service = service.name, "cannot expose a service: {problem}");
                })
                .ok()
        });
        let closed = live.node.offer(exposed.collect());
        for (service, connections) in closed.iter().filter(|(_, count)| **count > 0) {
            info!(%service, connections, "closed connections that are no longer allowed");
        }
        let closed = closed.into_iter();
        closed
            .map(|(name, count)| (name.to_string(), count))
            .collect()
    }

    fn links(&self) -> Vec<LinkTo> {
        let told = self.told.lock().unwrap();
        let links = told.iter().flat_map(|told| &told.links);
        links
            .filter_map(|link| {
                Some(LinkTo {
                    node: link.node.parse().ok()?,
                    port: link.port,
                    protocol: forms::protocol(link.protocol),
                })
            })
            .collect()
    }

    /// Take traffic from containers to the links that the runtime last said.
    // spec: MSVC#links
    pub(super) fn lead(&self) {
        let links = self.links().into_iter().map(|link| {
            let to = std::net::SocketAddrV6::new(mesh_address(link.node), link.port, 0, 0);
            (to, link.protocol)
        });
        self.link.lead_to(links.collect::<Links>());
    }

    fn link_to(&self, to: std::net::SocketAddrV6, protocol: Protocol) -> Option<LinkTo> {
        self.links().into_iter().find(|link| {
            link.port == to.port()
                && link.protocol == protocol
                && mesh_address(link.node) == *to.ip()
        })
    }

    fn subject(
        live: &Live,
        direction: Direction,
        peer: NodeId,
        service: Option<String>,
        (port, protocol): (u32, Protocol),
    ) -> Subject {
        let about = live.node.about(peer);
        Subject {
            direction,
            node: peer,
            description: about.description.map(|text| text.to_string()),
            service,
            port,
            protocol: forms::protocol_name(protocol),
        }
    }

    // spec: MSVC#connection-log
    pub(super) fn turned_away(&self, live: &Live, turned_away: TurnedAway) {
        let TurnedAway {
            peer,
            service,
            port,
            protocol,
            why,
        } = turned_away;
        let service = service.map(|service| service.to_string());
        let subject = Self::subject(live, Direction::In, peer, service, (port, protocol));
        self.log.refused(subject, forms::refused_for(why));
    }

    /// Connect a peer to a service of this host.
    // spec: MSVC#traffic
    pub(super) async fn serve(self: Arc<Self>, live: Arc<Live>, mut request: Request) {
        let (peer, service) = (request.peer(), request.service().clone());
        let subject = Self::subject(
            &live,
            Direction::In,
            peer,
            Some(service.name.to_string()),
            (service.port.into(), service.protocol),
        );
        let told = self.told().unwrap_or_default().services;
        let told = told
            .into_iter()
            .find(|told| told.name == service.name.as_str());
        let (to, outside) = told.map_or_else(Default::default, |told| (told.to, told.outside));
        let client: Ipv6Addr = mesh_address(peer);
        enum Target {
            Tcp(TcpTarget),
            Udp(Packets),
        }
        let connecting = async {
            let (link, turns) = (&self.link, &self.turns);
            match service.protocol {
                Protocol::Tcp => TcpTarget::connect(link, client, &to, outside, turns)
                    .await
                    .map(Target::Tcp),
                Protocol::Udp => Packets::to_target(link, client, &to, outside, turns)
                    .await
                    .map(Target::Udp),
            }
        };
        // spec: MWIR#connection-requests
        let connected = tokio::select! {
            connected = connecting => connected,
            () = request.withdrawn() => {
                return self.log.refused(subject, RefusedFor::GivenUp);
            }
        };
        let target = match connected {
            Ok(target) => target,
            Err(why) => {
                debug!(service = %service.name, ?why, "a service's target did not accept");
                self.log.refused(subject, forms::refused_for(why));
                let _ = request.refuse(why).await;
                return;
            }
        };
        match (request.accept().await, target) {
            (Ok(Open::Tcp(traffic)), Target::Tcp(target)) => {
                let _recorded = self.log.opened(subject, traffic.volume());
                target.carry(traffic).await;
            }
            (Ok(Open::Udp(traffic)), Target::Udp(target)) => {
                let _recorded = self.log.opened(subject, traffic.volume());
                target.carry(traffic).await;
            }
            (_, target) => {
                if let Target::Tcp(target) = target {
                    target.reset();
                }
                self.log.refused(subject, RefusedFor::GivenUp);
            }
        }
    }

    /// Take up the clients in containers, for as long as the program runs.
    pub(super) async fn take_clients(self: &Arc<Self>, mut arrived: mpsc::Receiver<Arrived>) {
        while let Some(client) = arrived.recv().await {
            let own = self.clone();
            tokio::spawn(async move {
                match client {
                    Arrived::Tcp(asked) => own.connect(asked).await,
                    Arrived::Udp(flow) => own.talk(flow).await,
                }
            });
        }
    }

    /// Ask a peer for its service, and record it where that fails.
    // spec: MSVC#links
    async fn ask(&self, live: &Live, link: LinkTo) -> Option<(Subject, Open)> {
        let LinkTo {
            node,
            port,
            protocol,
        } = link;
        let subject = |service: Option<grove::service::ServiceName>| {
            let service = service.map(|name| name.to_string());
            let to = (port.into(), protocol);
            Self::subject(live, Direction::Out, node, service, to)
        };
        match live.node.connect_service(node, port, protocol).await {
            Ok(Connected { service, open }) => {
                self.note_link(live, link, false);
                Some((subject(service), open))
            }
            Err(NotConnected { service, why }) => {
                match why {
                    Refusal::NotOffered => self.note_link(live, link, true),
                    // The peer answered that it has the service.
                    Refusal::TargetRefused | Refusal::TargetUnreachable if service.is_some() => {
                        self.note_link(live, link, false);
                    }
                    Refusal::TargetRefused
                    | Refusal::TargetUnreachable
                    | Refusal::NodeUnreachable
                    | Refusal::NotUnderstood => {}
                }
                self.log.refused(subject(service), forms::refused_for(why));
                None
            }
        }
    }

    // spec: MSVC#traffic
    async fn connect(&self, mut asked: Asked) {
        let State::Running(live) = self.state() else {
            return;
        };
        let Some(link) = self.link_to(asked.to(), Protocol::Tcp) else {
            return;
        };
        let answered = tokio::select! {
            answered = self.ask(&live, link) => answered,
            () = asked.withdrawn() => {
                let to = (link.port.into(), link.protocol);
                let subject = Self::subject(&live, Direction::Out, link.node, None, to);
                return self.log.refused(subject, RefusedFor::GivenUp);
            }
        };
        if let Some((subject, Open::Tcp(traffic))) = answered {
            let _recorded = self.log.opened(subject, traffic.volume());
            traffic.carry(asked.accept()).await;
        }
    }

    async fn talk(&self, flow: Flow) {
        let State::Running(live) = self.state() else {
            return;
        };
        let Some(link) = self.link_to(flow.to(), Protocol::Udp) else {
            return;
        };
        match self.ask(&live, link).await {
            Some((subject, Open::Udp(traffic))) => {
                let _recorded = self.log.opened(subject, traffic.volume());
                Packets::Link(flow).carry(traffic).await;
            }
            // What the client sends until then is lost with the first packet.
            // spec: MWIR#udp-connections
            Some(_) | None => sleep(UDP_REFUSED_FOR).await,
        }
    }

    // spec: MSVC#links
    fn note_link(&self, live: &Live, link: LinkTo, is_refused: bool) {
        let mut refused = self.refused.lock().unwrap();
        if refused.contains(&link) == is_refused {
            return;
        }
        if let Err(error) = live.store.store.note_link(link, is_refused) {
            error!("cannot note whether a link is refused: {error}");
        }
        let LinkTo {
            node,
            port,
            protocol,
        } = link;
        if is_refused {
            warn!(%node, port, %protocol, "a peer exposes no such service to this host");
            refused.insert(link);
        } else {
            info!(%node, port, %protocol, "a peer no longer refuses a link");
            refused.remove(&link);
        }
        drop(refused);
        self.stir();
    }

    /// The refused links that there still are, to nodes that are still trusted.
    // spec: MSVC#links
    pub(super) fn refused_links(&self, live: &Live) -> Vec<RefusedLink> {
        let links = self.links();
        let refused = self.refused.lock().unwrap();
        let still = refused.iter().filter(|link| links.contains(link));
        still
            .filter(|link| is_trusted(live, link.node))
            .map(|link| RefusedLink {
                node: forms::summary(&live.node, link.node),
                port: link.port,
                protocol: forms::protocol_name(link.protocol),
            })
            .collect()
    }

    /// The nodes with a link that this host does not trust.
    // spec: SITE#endpoint-addressing
    pub(super) fn untrusted_links(&self, live: &Live) -> BTreeSet<String> {
        let nodes = self.links().into_iter().map(|link| link.node);
        nodes
            .filter(|node| !is_trusted(live, *node))
            .map(|node| node.to_string())
            .collect()
    }

    /// Forget that a link was refused, once there is no such link.
    pub(super) fn forget_links(&self, live: &Live) {
        let links = self.links();
        self.refused.lock().unwrap().retain(|link| {
            let is_there = links.contains(link);
            if !is_there && let Err(error) = live.store.store.note_link(*link, false) {
                error!("cannot forget a link that is no more: {error}");
            }
            is_there
        });
    }

    /// Ask the peers that refuse links whether they still do, so that it is
    /// known even when no app is trying.
    // spec: MSVC#links
    pub(super) async fn ask_again(&self) {
        loop {
            sleep(ASK_EVERY).await;
            if let State::Running(live) = self.state() {
                self.ask_refusing(&live).await;
            }
        }
    }

    pub(super) async fn ask_refusing(&self, live: &Live) {
        let refused = self.refused.lock().unwrap().clone();
        let mut by_node: BTreeMap<NodeId, Vec<LinkTo>> = BTreeMap::new();
        for link in refused {
            by_node.entry(link.node).or_default().push(link);
        }
        for (node, links) in by_node {
            let offered = timeout(TO_ANSWER, live.node.services_of(node)).await;
            // A peer that can't be asked has not said anything.
            let Ok(Some(offered)) = offered else { continue };
            for link in links {
                let is_offered = offered
                    .iter()
                    .any(|service| service.port == link.port && service.protocol == link.protocol);
                if is_offered {
                    self.note_link(live, link, false);
                }
            }
        }
    }

    /// Tell the runtime when the device or the log comes to work, or stops.
    pub(super) async fn follow_traffic(&self) {
        let (mut device, mut log) = (self.link.problem(), self.log.standing());
        loop {
            tokio::select! {
                Ok(()) = device.changed() => {}
                Ok(()) = log.changed() => {}
                else => return,
            }
            self.stir();
        }
    }
}
