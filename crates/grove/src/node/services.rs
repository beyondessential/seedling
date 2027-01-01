//! Offering services to peers, and connecting to theirs.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt, io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use noq::SendStream;
use tokio::{
    io::{AsyncRead, AsyncReadExt, BufReader},
    sync::{Semaphore, mpsc, watch},
    time::{Instant, timeout},
};
use tracing::debug;

use self::traffic::Streams;
pub use self::traffic::{Local, TcpTraffic, UdpSender, UdpTraffic, Volume};
use super::{
    Connection, Event, Inner, Node,
    refusing::Why,
    streams::{Reader, encode_kind, kind, refuse},
};
use crate::{
    book::ConnectionNumber,
    cbor,
    id::NodeId,
    service::{
        ANSWER_LIMIT, Answer, Asked, Datagram, Exposed, Format, MAX_OFFERED, MAX_PACKET,
        MAX_REQUEST, NotAsked, Offered, Protocol, Query, Refusal, ServiceName, Wanted, choose,
        decode_offered, encode_offered,
    },
};

pub(super) mod icmp;
mod traffic;

/// How long to leave a node that could not be reached, before trying again for
/// whoever is waiting to use it.
const REDIAL: Duration = Duration::from_secs(2);

/// What a stream is reset with. The other end learns nothing more from it.

/// Whatever else a node sends goes ahead of the traffic of services.
const PRIORITY: i32 = -1;

/// The services this node offers, and the connections to them.
#[derive(Default)]
pub(super) struct Services {
    exposed: Vec<Arc<Exposed>>,
    using: HashMap<u64, Using>,
    uses_so_far: u64,
    /// The nodes being connected to for something that waits to use them.
    dialling: HashSet<NodeId>,
}

/// A connection to a service of this node's, or a request for one.
struct Using {
    peer: NodeId,
    service: Arc<Exposed>,
    is_open: bool,
    /// Goes off when the peer may no longer use the service.
    stop: Arc<watch::Sender<bool>>,
}

impl Services {
    fn find(&self, protocol: Protocol, port: u64) -> Option<&Arc<Exposed>> {
        self.exposed
            .iter()
            .find(|service| service.protocol == protocol && u64::from(service.port) == port)
    }
}

/// Keeps a connection to a service on the books for as long as it lasts.
struct Use {
    inner: Arc<Inner>,
    number: u64,
}

impl Drop for Use {
    fn drop(&mut self) {
        let mut services = self.inner.services.lock().unwrap();
        services.using.remove(&self.number);
    }
}

/// Keeps a mesh connection from being closed for having another beside it.
// spec: MCON#open-connections
pub(super) struct Carrying {
    inner: Arc<Inner>,
    connection: Connection,
}

impl Carrying {
    pub(super) fn on(inner: &Arc<Inner>, connection: &Connection) -> Self {
        connection.carries().fetch_add(1, Ordering::Relaxed);
        Self {
            inner: inner.clone(),
            connection: connection.clone(),
        }
    }
}

impl Drop for Carrying {
    fn drop(&mut self) {
        if self.connection.carries().fetch_sub(1, Ordering::Relaxed) == 1 {
            self.inner.stir();
        }
    }
}

/// An open connection to a service.
pub enum Open {
    Tcp(TcpTraffic),
    Udp(UdpTraffic),
}

/// What came of asking for a connection to a peer's service.
pub struct Connected {
    /// What the peer calls the service, where it said.
    pub service: Option<ServiceName>,
    pub open: Open,
}

/// Why a peer's service was not connected to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotConnected {
    pub service: Option<ServiceName>,
    pub why: Refusal,
}

/// A peer that asked for a service it can't use, or that there isn't.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnedAway {
    pub peer: NodeId,
    /// Nothing where this node has none there.
    pub service: Option<ServiceName>,
    /// Up to 65,535 for one that an app could link to.
    // spec: MSVC#built-in-services
    pub port: u32,
    pub protocol: Protocol,
    pub why: Refusal,
}

/// A peer's request for a connection to a service it may use, which waits for
/// the target to be connected to.
pub struct Request {
    service: Arc<Exposed>,
    connection: Connection,
    streams: Streams,
    format: Option<Format>,
    stop: watch::Receiver<bool>,
    in_use: Use,
    carrying: Carrying,
}

impl Request {
    pub fn peer(&self) -> NodeId {
        self.connection.peer()
    }

    pub fn service(&self) -> &Arc<Exposed> {
        &self.service
    }

    /// Wait until the peer gives up, or may no longer use the service.
    // spec: MWIR#connection-requests
    pub async fn withdrawn(&mut self) {
        tokio::select! {
            () = self.streams.cut() => {}
            _ = self.stop.wait_for(|stop| *stop) => {}
        }
    }

    /// Tell the peer that the target has accepted.
    // spec: MWIR#connection-requests
    pub async fn accept(mut self) -> io::Result<Open> {
        {
            let mut services = self.in_use.inner.services.lock().unwrap();
            if let Some(using) = services.using.get_mut(&self.in_use.number) {
                using.is_open = true;
            }
        }
        // It has to be known by its number before the first packet comes.
        let protocol = self.service.protocol;
        let number = self.streams.number();
        let packets = (protocol == Protocol::Udp).then(|| self.connection.take_packets(number));
        let answer = Answer {
            result: Ok(()),
            name: Some(self.service.name.clone()),
            format: self.format,
        };
        self.streams.write(&answer.encode()).await?;
        let stop = Some((self.stop, self.in_use));
        Ok(match packets {
            None => Open::Tcp(TcpTraffic::new(
                self.streams,
                self.format,
                stop,
                self.carrying,
            )),
            Some(packets) => Open::Udp(UdpTraffic::new(
                self.connection,
                self.streams,
                packets,
                stop,
                self.carrying,
            )),
        })
    }

    /// Tell the peer that the target did not accept, or that there is none.
    // spec: MWIR#connection-requests
    pub async fn refuse(self, why: Refusal) -> io::Result<()> {
        let Self {
            service, streams, ..
        } = self;
        answer_no(streams, why, Some(service.name.clone())).await
    }
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Request({} from {})", self.service.name, self.peer())
    }
}

// spec: MWIR#connection-requests
async fn answer_no(
    mut streams: Streams,
    why: Refusal,
    name: Option<ServiceName>,
) -> io::Result<()> {
    let answer = Answer {
        result: Err(why),
        name,
        format: None,
    };
    streams.write(&answer.encode()).await?;
    streams.finish().await
}

/// Why a stream that was asked something on said nothing.
pub(super) enum Silent {
    /// The mesh connection was lost, or closed, before an answer came.
    Lost,
    /// The peer has opened or taken another since, under a higher counter.
    Outdone,
    Refused,
}

impl Node {
    /// Offer these services in place of any before, and say how many open
    /// connections to each that this closed.
    // spec: MSVC#access
    pub fn offer(&self, services: Vec<Exposed>) -> BTreeMap<ServiceName, usize> {
        {
            let mut held = self.inner.services.lock().unwrap();
            held.exposed = services.into_iter().map(Arc::new).collect();
        }
        self.inner.close_disallowed()
    }

    /// Connect to a peer's service, or find within [`ANSWER_LIMIT`] that it
    /// can't be. Dropping this gives up.
    // spec: MSVC#traffic
    pub async fn connect_service(
        &self,
        node: NodeId,
        port: u16,
        protocol: Protocol,
    ) -> Result<Connected, NotConnected> {
        let unreachable = NotConnected {
            service: None,
            why: Refusal::NodeUnreachable,
        };
        let asking = async {
            let mut lost = HashSet::new();
            loop {
                let connection = self
                    .inner
                    .connection_to(node, &lost, WhileSought::Wait)
                    .await;
                let Some(connection) = connection else {
                    return Err(unreachable.clone());
                };
                let asking = self.inner.request(&connection, port, protocol);
                match self.inner.until_outdone(&connection, asking).await {
                    // spec: MCON#open-connections
                    Err(Silent::Lost) => {
                        lost.insert(connection.number());
                    }
                    Err(Silent::Outdone) => {}
                    // spec: MWIR#connection-requests
                    Err(Silent::Refused) => {
                        return Err(NotConnected {
                            service: None,
                            why: Refusal::TargetUnreachable,
                        });
                    }
                    Ok(answered) => return answered,
                }
            }
        };
        match timeout(ANSWER_LIMIT, asking).await {
            Ok(answered) => answered,
            Err(_) => Err(unreachable),
        }
    }

    /// Ask a peer which services this node can use there. Nothing where it is
    /// not to be reached, or makes no sense; it is for the caller to say how long
    /// to wait.
    // spec: MSVC#discovery
    pub async fn services_of(&self, node: NodeId) -> Option<Vec<Offered>> {
        let anything = Wanted::default();
        self.inner
            .offered_by(node, &anything, WhileSought::Wait)
            .await
    }
}

/// Read what a peer offers, or nothing where that makes no sense. The peer can
/// have ignored whatever narrows the query.
// spec: MWIR#service-queries
pub(super) async fn read_offered(
    stream: &mut (impl AsyncRead + Unpin),
    query: &Query<'_>,
) -> io::Result<Option<Vec<Offered>>> {
    let answer = cbor::read_item(stream, MAX_OFFERED).await?;
    let offered = answer.and_then(|answer| decode_offered(&answer));
    Ok(offered.map(|mut offered| {
        offered.retain(|one| query.finds(&one.name, one.protocol, &one.tags));
        offered
    }))
}

/// What to do about a node that there is no connection with, and that this one
/// is trying to reach already.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WhileSought {
    Wait,
    GiveUp,
}

fn silence(connection: &Connection, error: &io::Error) -> Silent {
    debug!(peer = %connection.peer(), "a stream came to nothing: {error}");
    match connection.is_closed() {
        true => Silent::Lost,
        false => Silent::Refused,
    }
}

impl Inner {
    /// Ask a peer which of these services this node can use there. Nothing
    /// where it could not be asked, or makes no sense.
    pub(super) async fn offered_by(
        self: &Arc<Self>,
        node: NodeId,
        wanted: &Wanted,
        while_sought: WhileSought,
    ) -> Option<Vec<Offered>> {
        let mut lost = HashSet::new();
        loop {
            let connection = self.connection_to(node, &lost, while_sought).await?;
            let asking = self.query(&connection, wanted);
            match self.until_outdone(&connection, asking).await {
                Ok(offered) => return Some(offered),
                Err(Silent::Lost) => {
                    lost.insert(connection.number());
                }
                Err(Silent::Outdone) => {}
                Err(Silent::Refused) => return None,
            }
        }
    }

    /// Wait for the answer to something asked on a connection, for as long as
    /// that is the one to ask it on. A peer that was killed and is back answers
    /// nothing on the connections from before.
    // spec: MWIR#connections-over-several-paths
    pub(super) async fn until_outdone<T>(
        &self,
        connection: &Connection,
        asking: impl Future<Output = Result<T, Silent>>,
    ) -> Result<T, Silent> {
        let mut raised = connection.outdone();
        let outdone = async {
            loop {
                raised.borrow_and_update();
                let is_outdone = {
                    let changing = self.changing.lock().unwrap();
                    let first = changing.first_with(connection.peer(), |_| true);
                    first.is_some_and(|first| first.peer_counter() > connection.peer_counter())
                };
                if is_outdone {
                    return;
                }
                let raised = raised.changed().await;
                raised.expect("it goes when the connection does");
            }
        };
        tokio::select! {
            biased;
            answered = asking => answered,
            () = outdone => Err(Silent::Outdone),
        }
    }

    // spec: MWIR#service-queries
    async fn query(
        self: &Arc<Self>,
        connection: &Connection,
        wanted: &Wanted,
    ) -> Result<Vec<Offered>, Silent> {
        // spec: MCON#open-connections
        let _carrying = Carrying::on(self, connection);
        let query = wanted.query();
        let ask = async {
            let (mut send, receive) = connection.open_two_way(kind::SERVICE_QUERY).await?;
            send.write_all(&encode_kind(kind::SERVICE_QUERY)).await?;
            send.write_all(&query.encode()).await?;
            let _ = send.finish();
            read_offered(&mut BufReader::new(receive), &query).await
        };
        match ask.await {
            Ok(Some(offered)) => Ok(offered),
            Ok(None) => Err(Silent::Refused),
            Err(error) => {
                connection.note_refusal(kind::SERVICE_QUERY, &error);
                Err(silence(connection, &error))
            }
        }
    }

    /// The connection to begin something on with a node, as soon as there is
    /// one, or nothing where the node isn't trusted.
    async fn connection_to(
        self: &Arc<Self>,
        node: NodeId,
        lost: &HashSet<ConnectionNumber>,
        while_sought: WhileSought,
    ) -> Option<Connection> {
        let mut stirred = self.stirred.subscribe();
        loop {
            stirred.borrow_and_update();
            let is_sought = {
                let changing = self.changing.lock().unwrap();
                let node_type = changing.book.standing(node).trusted()?;
                let first =
                    changing.first_with(node, |connection| !lost.contains(&connection.number()));
                if let Some(first) = first {
                    return Some(first.clone());
                }
                // spec: MCON#open-connections
                self.finds_hosts
                    && node_type.host
                    && !changing.book.contact(node).is_some_and(|last| last.idle)
            };
            match (is_sought, while_sought) {
                (false, _) => self.dial_for_use(node),
                (true, WhileSought::Wait) => {}
                (true, WhileSought::GiveUp) => return None,
            }
            stirred.changed().await.ok()?;
        }
    }

    /// Connect to a node that nothing else is going to keep trying.
    // spec: MCON#open-connections
    fn dial_for_use(self: &Arc<Self>, node: NodeId) {
        if !self.services.lock().unwrap().dialling.insert(node) {
            return;
        }
        let inner = self.clone();
        self.spawn(async move {
            match inner.connect_any_way(node).await {
                Ok(connection) => inner.tell(Event::Connected(connection)).await,
                Err(error) => {
                    debug!(%node, "could not connect for a service: {error}");
                    inner.note_unreached(node);
                    tokio::time::sleep(REDIAL).await;
                }
            }
            inner.services.lock().unwrap().dialling.remove(&node);
            inner.stir();
        });
    }

    /// Ask for a connection to a service, on a stream of its own.
    // spec: MWIR#connection-requests
    async fn request(
        self: &Arc<Self>,
        connection: &Connection,
        port: u16,
        protocol: Protocol,
    ) -> Result<Result<Connected, NotConnected>, Silent> {
        let carrying = Carrying::on(self, connection);
        let failed = |error: io::Error| silence(connection, &error);
        let kind = match protocol {
            Protocol::Tcp => kind::TCP,
            Protocol::Udp => kind::UDP,
        };
        let (send, receive) = connection.open_two_way(kind).await.map_err(failed)?;
        let mut streams = Streams::new(send, BufReader::new(receive));
        // Its packets can come ahead of the answer.
        let number = streams.number();
        let packets = (protocol == Protocol::Udp).then(|| connection.take_packets(number));
        let asked = [encode_kind(kind), Asked::encode(port, protocol)].concat();
        streams.write(&asked).await.map_err(failed)?;
        let answer = streams.item(MAX_REQUEST).await.map_err(failed)?;
        let answer = answer.and_then(|answer| Answer::decode(&answer, protocol));
        let Some(Answer {
            result,
            name: service,
            format,
        }) = answer
        else {
            streams.cut_as(Why::Undecodable);
            return Err(Silent::Refused);
        };
        if let Err(why) = result {
            let _ = streams.finish().await;
            return Ok(Err(NotConnected { service, why }));
        }
        let open = match packets {
            None => Open::Tcp(TcpTraffic::new(streams, format, None, carrying)),
            Some(packets) => Open::Udp(UdpTraffic::new(
                connection.clone(),
                streams,
                packets,
                None,
                carrying,
            )),
        };
        Ok(Ok(Connected { service, open }))
    }

    /// Close every connection to a service whose node may no longer use it, and
    /// say how many that was for each.
    // spec: MSVC#access
    pub(super) fn close_disallowed(&self) -> BTreeMap<ServiceName, usize> {
        let changing = self.changing.lock().unwrap();
        let own = changing.own_type();
        let services = &*self.services.lock().unwrap();
        let mut closed = BTreeMap::new();
        for using in services.using.values() {
            let Using { peer, service, .. } = using;
            let node_type = changing.book.standing(*peer).trusted();
            let is_allowed = services
                .find(service.protocol, service.port.into())
                .filter(|now| now.name == service.name)
                .zip(own.zip(node_type))
                .is_some_and(|(now, (own, node_type))| now.allows(own, *peer, node_type));
            if !is_allowed && !using.stop.send_replace(true) && using.is_open {
                *closed.entry(service.name.clone()).or_default() += 1;
            }
        }
        closed
    }

    /// Act on a stream that asks something of this node's services.
    pub(super) async fn receive_service(
        self: Arc<Self>,
        connection: &Connection,
        kind: u64,
        send: SendStream,
        receive: Reader,
    ) {
        let mut streams = Streams::new(send, receive);
        let served = match kind {
            kind::TCP => self.serve(connection, streams, Protocol::Tcp).await,
            kind::UDP => self.serve(connection, streams, Protocol::Udp).await,
            kind::SERVICE_QUERY => self.answer_query(connection, &mut streams).await,
            // Only the kinds above come here. Dropping both directions resets
            // them, as a stream of a kind that is not acted on is.
            // spec: MWIR#streams
            _ => return,
        };
        if let Err(error) = served {
            debug!(peer = %connection.peer(), "a request came to nothing: {error}");
        }
    }

    // spec: MWIR#connection-requests
    async fn serve(
        self: Arc<Self>,
        connection: &Connection,
        mut streams: Streams,
        protocol: Protocol,
    ) -> io::Result<()> {
        let carrying = Carrying::on(&self, connection);
        let asked = streams.item(MAX_REQUEST).await?;
        let asked = match asked.map(|asked| Asked::decode(&asked, protocol)) {
            Some(Ok(asked)) => asked,
            // spec: MWIR#unknown-fields
            Some(Err(NotAsked::Limited(port))) => {
                let why = Refusal::NotUnderstood;
                self.note_turned_away(connection, port, protocol, why).await;
                return answer_no(streams, why, None).await;
            }
            Some(Err(NotAsked::Undecodable)) | None => {
                streams.cut_as(Why::Undecodable);
                return Err(io::ErrorKind::InvalidData.into());
            }
        };
        let peer = connection.peer();
        let found = {
            let changing = self.changing.lock().unwrap();
            let own = changing.own_type();
            let node_type = changing.book.standing(peer).trusted();
            let services = &mut *self.services.lock().unwrap();
            let service = services.find(protocol, asked.port).cloned();
            let allowed = service.filter(|service| {
                own.zip(node_type)
                    .is_some_and(|(own, node_type)| service.allows(own, peer, node_type))
            });
            match allowed {
                Some(service) => {
                    let number = services.uses_so_far;
                    services.uses_so_far += 1;
                    let (stop, stopped) = watch::channel(false);
                    services.using.insert(
                        number,
                        Using {
                            peer,
                            service: service.clone(),
                            is_open: false,
                            stop: Arc::new(stop),
                        },
                    );
                    Ok((service, number, stopped))
                }
                None => Err(()),
            }
        };
        match found {
            Ok((service, number, stop)) => {
                let format = (protocol == Protocol::Tcp && service.compression)
                    .then(|| choose(&asked.formats))
                    .flatten();
                let in_use = Use {
                    inner: self.clone(),
                    number,
                };
                self.tell(Event::Requested(Request {
                    service,
                    connection: connection.clone(),
                    streams,
                    format,
                    stop,
                    in_use,
                    carrying,
                }))
                .await;
                Ok(())
            }
            Err(()) => {
                let why = Refusal::NotOffered;
                self.note_turned_away(connection, Some(asked.port), protocol, why)
                    .await;
                answer_no(streams, why, None).await
            }
        }
    }

    /// Tell the program of a request that was turned away, unless it was for no
    /// port that a service could have.
    async fn note_turned_away(
        &self,
        connection: &Connection,
        port: Option<u64>,
        protocol: Protocol,
        why: Refusal,
    ) {
        let Some(port) = port.and_then(|port| u32::try_from(port).ok()) else {
            return;
        };
        let service = {
            let services = self.services.lock().unwrap();
            services
                .find(protocol, port.into())
                .map(|service| service.name.clone())
        };
        self.tell(Event::TurnedAway(TurnedAway {
            peer: connection.peer(),
            service,
            port,
            protocol,
            why,
        }))
        .await;
    }

    // spec: MWIR#service-queries
    // spec: MSVC#discovery
    async fn answer_query(
        self: &Arc<Self>,
        connection: &Connection,
        streams: &mut Streams,
    ) -> io::Result<()> {
        // spec: MCON#open-connections
        let _carrying = Carrying::on(self, connection);
        let asked = streams.item(MAX_REQUEST).await?;
        let Some(query) = asked.as_deref().and_then(Query::decode) else {
            streams.cut_as(Why::Undecodable);
            return Err(io::ErrorKind::InvalidData.into());
        };
        let peer = connection.peer();
        let offered = {
            let changing = self.changing.lock().unwrap();
            let types = changing
                .own_type()
                .zip(changing.book.standing(peer).trusted());
            let services = self.services.lock().unwrap();
            let offered: Vec<_> = services
                .exposed
                .iter()
                .map(Arc::as_ref)
                .filter(|service| {
                    types.is_some_and(|(own, node_type)| service.allows(own, peer, node_type))
                })
                .filter(|service| query.finds(&service.name, service.protocol, &service.tags))
                .collect();
            encode_offered(offered.into_iter())
        };
        streams.write(&offered).await?;
        streams.finish().await
    }
}

/// Take in a UDP packet that is on a stream for being too large for a datagram.
// spec: MWIR#udp-connections
pub(super) async fn receive_packet(connection: &Connection, mut stream: Reader) {
    let read = async {
        if !connection.trusted().await {
            return io::Result::Ok(None);
        }
        let number = cbor::read_item(&mut stream, 9).await?;
        let number = number
            .filter(|number| cbor::is_deterministic(number))
            .and_then(|number| minicbor::Decoder::new(&number).u64().ok());
        let mut payload = Vec::new();
        let limit = MAX_PACKET as u64 + 1;
        (&mut stream).take(limit).read_to_end(&mut payload).await?;
        Ok(number.zip(Some(payload)))
    };
    match read.await {
        Ok(Some((number, payload))) if payload.len() <= MAX_PACKET => {
            connection.pass_packet(number, payload.into());
        }
        Ok(Some(_)) => refuse(stream, Why::Other),
        Ok(None) => refuse(stream, Why::Undecodable),
        Err(error) => {
            debug!(peer = %connection.peer(), "lost a packet: {error}");
            refuse(stream, Why::of(&error));
        }
    }
}

/// Where the packets of each UDP connection go, by its number.
pub(super) type Packets = Mutex<HashMap<u64, mpsc::Sender<Bytes>>>;

/// How many packets of a UDP connection wait to be delivered.
const PACKETS: usize = 256;

/// Takes the packets of one UDP connection, for as long as it is held.
struct TakesPackets {
    connection: Connection,
    number: u64,
    packets: mpsc::Receiver<Bytes>,
}

impl Drop for TakesPackets {
    fn drop(&mut self) {
        let mut packets = self.connection.packets().lock().unwrap();
        packets.remove(&self.number);
    }
}

impl Connection {
    fn take_packets(&self, number: u64) -> TakesPackets {
        let (sender, packets) = mpsc::channel(PACKETS);
        self.packets().lock().unwrap().insert(number, sender);
        TakesPackets {
            connection: self.clone(),
            number,
            packets,
        }
    }

    // spec: MWIR#udp-connections
    pub(super) fn pass_packet(&self, number: u64, payload: Bytes) {
        let packets = self.packets().lock().unwrap();
        if let Some(takes) = packets.get(&number) {
            // One that is read too slowly loses packets, as any other would.
            let _ = takes.try_send(payload);
        }
    }

    /// Send a UDP packet, which can be lost on the way as any can.
    // spec: MWIR#udp-connections
    fn send_packet(&self, number: u64, payload: &[u8]) {
        if payload.len() > MAX_PACKET {
            return;
        }
        let datagram = Datagram::Packet(number, payload).encode();
        let fits = self.quic().max_datagram_size();
        if fits.is_some_and(|size| datagram.len() <= size) {
            let _ = self.quic().send_datagram(datagram.into());
            return;
        }
        // As the stream has it after its kind.
        let packet = datagram[1..].to_vec();
        let connection = self.clone();
        self.large_packets().send(async move {
            let send = async {
                let mut stream = connection.open(kind::LARGE_PACKET).await?;
                let _ = stream.set_priority(PRIORITY);
                stream.write_all(&packet).await?;
                let _ = stream.finish();
                io::Result::Ok(())
            };
            if let Err(error) = send.await {
                debug!("could not send a packet: {error}");
            }
        });
    }
}

/// How many packets too large for a datagram are on their way at once over a
/// connection, each on a stream of its own.
pub(super) const LARGE_PACKETS: usize = 64;

pub(super) struct LargePackets(Arc<Semaphore>);

impl Default for LargePackets {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(LARGE_PACKETS)))
    }
}

impl LargePackets {
    /// Send a packet, or drop it where too many are still being sent.
    fn send(&self, send: impl Future<Output = ()> + Send + 'static) {
        let Ok(place) = self.0.clone().try_acquire_owned() else {
            return;
        };
        tokio::spawn(async move {
            send.await;
            drop(place);
        });
    }
}

/// When a UDP connection last had a packet.
pub(super) type LastUsed = Arc<Mutex<Instant>>;

#[derive(Default)]
struct Counted(AtomicU64);

impl Counted {
    fn add(&self, bytes: usize) {
        self.0.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::oneshot;

    use super::*;

    /// Begin a send that lasts until it is told to finish, and say whether it
    /// was taken on.
    fn begin(large: &LargePackets) -> (bool, oneshot::Sender<()>) {
        let (finish, finished) = oneshot::channel();
        large.send(async move {
            let _ = finished.await;
        });
        // One that is dropped drops what would have told it to finish.
        (!finish.is_closed(), finish)
    }

    // spec: MWIR#udp-connections
    #[tokio::test]
    async fn only_so_many_large_packets_are_on_their_way_at_once() {
        let large = LargePackets::default();
        let mut sending: Vec<_> = (0..LARGE_PACKETS)
            .map(|_| {
                let (taken, finish) = begin(&large);
                assert!(taken);
                finish
            })
            .collect();
        assert!(!begin(&large).0, "there is no room for another");

        let _ = sending.pop().unwrap().send(());
        let room = timeout(Duration::from_secs(5), async {
            loop {
                let (taken, finish) = begin(&large);
                if taken {
                    break finish;
                }
                tokio::task::yield_now().await;
            }
        });
        let _one = room.await.unwrap();
        assert!(!begin(&large).0);
    }
}
