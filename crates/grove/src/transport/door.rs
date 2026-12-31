#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use noq::{
    ConnectionId,
    crypto::{self, Keys, Session, UnsupportedVersion},
};
use noq_proto::transport_parameters::TransportParameters;
use tokio::{
    sync::{mpsc, watch},
    time::Instant,
};

use super::{Closing, Openings, initial, session::initial_keys, socket::Arrived};
use crate::{
    id::NodeId,
    secret::{SecretMark, StealthSecret},
};

/// One node's place on a port. No two have the same while the port is open.
pub(super) type Seat = u64;

/// A connection that someone is opening, and the secret it is under.
pub(super) type Knock = (noq::Incoming, StealthSecret);

/// Who is let in at a port: the nodes there, the secrets each accepts, and which
/// of them each connection now being opened is for.
///
/// `noq` asks for the keys of a first packet by its connection ID alone, so the
/// socket works out the secret beforehand and leaves it here.
#[derive(Default)]
pub(super) struct Door {
    seated: RwLock<Seated>,
    opening: Mutex<Recent>,
    /// How many times a packet has been decrypted to see what it is under.
    #[cfg(test)]
    pub(super) decrypted: AtomicUsize,
}

#[derive(Default)]
struct Seated {
    so_far: Seat,
    is_closed: bool,
    nodes: BTreeMap<Seat, Sitting>,
}

/// What the door has of a node that runs here.
pub(super) struct Place {
    pub(super) knocks: mpsc::Sender<Knock>,
    pub(super) beacons: mpsc::Sender<Arrived>,
    pub(super) openings: Arc<Openings>,
}

/// What it has of one that runs elsewhere, and is to run here should whoever
/// opens a connection have no answer.
struct Watch {
    /// How long somebody goes on trying before that is so.
    patience: Duration,
    openers: Mutex<Openers>,
    wanted: watch::Sender<()>,
}

enum Holder {
    Node { place: Place, hears_beacons: bool },
    StandingBy(Watch),
}

struct Sitting {
    identities: Vec<NodeId>,
    accepted: Vec<Accepted>,
    holder: Holder,
}

impl Sitting {
    fn node(&self) -> Option<&Place> {
        match &self.holder {
            Holder::Node { place, .. } => Some(place),
            Holder::StandingBy(_) => None,
        }
    }
}

struct Accepted {
    secret: StealthSecret,
    mark: SecretMark,
}

impl Accepted {
    fn of(secrets: Vec<StealthSecret>) -> Vec<Self> {
        let accepted = secrets.into_iter().map(|secret| Self {
            mark: secret.secret_mark(),
            secret,
        });
        accepted.collect()
    }
}

/// The connections that lately were to be opened with a node standing by, and
/// when each was first heard of.
#[derive(Default)]
struct Openers(VecDeque<(ConnectionId, Instant)>);

impl Openers {
    const LIMIT: usize = 256;

    /// Note a first packet, and say for how long whoever sent it has been trying.
    fn heard(&mut self, id: ConnectionId) -> Duration {
        if let Some((_, first)) = self.0.iter().find(|(known, _)| *known == id) {
            return first.elapsed();
        }
        if self.0.len() >= Self::LIMIT {
            self.0.pop_front();
        }
        self.0.push_back((id, Instant::now()));
        Duration::ZERO
    }
}

/// Why a node has no place at a port.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NoPlace {
    /// Another node there has this identity.
    Taken(NodeId),
    Closed,
}

impl Seated {
    /// Whether these identities are free of any of the others that count.
    fn is_free(
        &self,
        identities: &[NodeId],
        counts: impl Fn(&Sitting) -> bool,
    ) -> Result<(), NoPlace> {
        if self.is_closed {
            return Err(NoPlace::Closed);
        }
        let others = self.nodes.values().filter(|other| counts(other));
        let mut taken = others.flat_map(|other| &other.identities);
        match taken.find(|node| identities.contains(node)) {
            Some(taken) => Err(NoPlace::Taken(*taken)),
            None => Ok(()),
        }
    }

    fn add(&mut self, sitting: Sitting) -> Seat {
        self.so_far += 1;
        self.nodes.insert(self.so_far, sitting);
        self.so_far
    }
}

impl Door {
    /// Give a node a place, where it accepts no secret yet and hears no beacon.
    /// It takes over from any with its identities that is standing by.
    pub(super) fn seat(&self, identities: Vec<NodeId>, place: Place) -> Result<Seat, NoPlace> {
        let seated = &mut *self.seated.write().unwrap();
        seated.is_free(&identities, |other| other.node().is_some())?;
        seated.nodes.retain(|_, other| {
            other.node().is_some()
                || !other
                    .identities
                    .iter()
                    .any(|node| identities.contains(node))
        });
        Ok(seated.add(Sitting {
            identities,
            accepted: Vec::new(),
            holder: Holder::Node {
                place,
                hears_beacons: false,
            },
        }))
    }

    /// Have a node stand by, and say when somebody has been trying to open a
    /// connection with it for this long.
    pub(super) fn stand_by(
        &self,
        identities: Vec<NodeId>,
        secrets: Vec<StealthSecret>,
        patience: Duration,
    ) -> Result<(Seat, watch::Receiver<()>), NoPlace> {
        let seated = &mut *self.seated.write().unwrap();
        seated.is_free(&identities, |_| true)?;
        let (wanted, is_wanted) = watch::channel(());
        let seat = seated.add(Sitting {
            identities,
            accepted: Accepted::of(secrets),
            holder: Holder::StandingBy(Watch {
                patience,
                openers: Mutex::default(),
                wanted,
            }),
        });
        Ok((seat, is_wanted))
    }

    pub(super) fn leave(&self, seat: Seat) {
        self.seated.write().unwrap().nodes.remove(&seat);
        self.opening.lock().unwrap().forget(seat);
    }

    /// Send every node away, and let no other in.
    pub(super) fn close(&self, closing: Closing) {
        let nodes = {
            let seated = &mut *self.seated.write().unwrap();
            seated.is_closed = true;
            std::mem::take(&mut seated.nodes)
        };
        for sitting in nodes.into_values() {
            if let Some(place) = sitting.node() {
                place.openings.close(closing);
            }
        }
    }

    /// Have a node answer as these identities, under these secrets.
    pub(super) fn accept(&self, seat: Seat, identities: Vec<NodeId>, secrets: Vec<StealthSecret>) {
        let accepted = Accepted::of(secrets);
        if let Some(sitting) = self.seated.write().unwrap().nodes.get_mut(&seat) {
            sitting.identities = identities;
            sitting.accepted = accepted;
        }
    }

    pub(super) fn hear_beacons(&self, seat: Seat, hears: bool) {
        if let Some(sitting) = self.seated.write().unwrap().nodes.get_mut(&seat)
            && let Holder::Node { hears_beacons, .. } = &mut sitting.holder
        {
            *hears_beacons = hears;
        }
    }

    /// Hand a beacon to every node that is on a local network. Where they come
    /// faster than they're looked at, the sender sends another.
    pub(super) fn beacon(&self, arrived: &Arrived) {
        let seated = self.seated.read().unwrap();
        for sitting in seated.nodes.values() {
            if let Holder::Node {
                place,
                hears_beacons: true,
            } = &sitting.holder
            {
                let _ = place.beacons.try_send(arrived.clone());
            }
        }
    }

    /// Note what a datagram opens, if it opens a connection. One that came over
    /// a path through relays can only be for the node whose path that is. Says
    /// whether to go on with it, which is not so where the node is standing by.
    ///
    /// Whatever anyone sends comes through here, so what costs least is looked
    /// at first. Only a packet with the mark of a secret is worth decrypting,
    /// and only one that is under that secret has its node looked for.
    // spec: MWIR#first-packets
    pub(super) fn inspect(&self, datagram: &[u8], over: Option<Seat>) -> bool {
        let Some(packet) = initial::Packet::decode(datagram) else {
            return true;
        };
        let seated = self.seated.read().unwrap();
        let mut marked: Vec<_> = seated
            .nodes
            .iter()
            .filter(|(seat, _)| over.is_none_or(|over| over == **seat))
            .flat_map(|(seat, sitting)| sitting.accepted.iter().map(move |one| (seat, one)))
            .filter(|(_, accepted)| accepted.mark.is_on(packet.connection_id))
            .collect();
        while let Some((_, Accepted { secret, .. })) = marked.first() {
            #[cfg(test)]
            self.decrypted.fetch_add(1, Ordering::Relaxed);
            if !packet.authenticates_under(secret) {
                marked.retain(|(_, other)| other.secret != *secret);
                continue;
            }
            // Several nodes can hold it, and the tag says which is meant. One
            // that is for none of them is for whichever is first to answer, which
            // one that is standing by won't.
            marked.retain(|(_, other)| other.secret == *secret);
            let is_meant = |seat: &Seat| {
                let mut identities = seated.nodes[seat].identities.iter();
                identities.any(|node| secret.connection_id_is_for(packet.connection_id, *node))
            };
            let meant = match &marked[..] {
                [(only, _)] => *only,
                several => {
                    let runs = |seat: &Seat| seated.nodes[seat].node().is_some();
                    let mut several = several.iter().map(|(seat, _)| *seat);
                    let first = several.clone().find(|seat| runs(seat));
                    let meant = several.clone().find(|seat| is_meant(seat)).or(first);
                    meant.or(several.next()).expect("there are several")
                }
            };
            let id = ConnectionId::new(packet.connection_id);
            if let Holder::StandingBy(watch) = &seated.nodes[meant].holder {
                if watch.openers.lock().unwrap().heard(id) >= watch.patience {
                    watch.wanted.send_replace(());
                }
                return false;
            }
            let mut opening = self.opening.lock().unwrap();
            opening.insert(id, *meant, secret.clone());
            return true;
        }
        true
    }

    /// Hand a connection that someone is opening to the node it is for. Where
    /// that has as many waiting as it can take, the opener tries again.
    pub(super) fn hand_over(&self, incoming: noq::Incoming, over: Option<Seat>) {
        let opened = self.take(&incoming.orig_dst_cid());
        let Some((seat, secret)) = opened.filter(|(seat, _)| over.is_none_or(|over| over == *seat))
        else {
            return incoming.ignore();
        };
        let unwanted = {
            let seated = self.seated.read().unwrap();
            match seated.nodes.get(&seat).and_then(Sitting::node) {
                Some(place) => {
                    let handed = place.knocks.try_send((incoming, secret));
                    handed.err().map(|refused| refused.into_inner().0)
                }
                None => Some(incoming),
            }
        };
        if let Some(unwanted) = unwanted {
            unwanted.ignore();
        }
    }

    fn take(&self, id: &ConnectionId) -> Option<(Seat, StealthSecret)> {
        self.opening.lock().unwrap().remove(id)
    }
}

impl crypto::ServerConfig for Door {
    fn initial_keys(&self, _: u32, id: ConnectionId) -> Result<Keys, UnsupportedVersion> {
        // spec: MWIR#first-packets
        // Refused as an unsupported version is how `noq` drops a packet here
        // without making an answer to it.
        let secret = self
            .opening
            .lock()
            .unwrap()
            .get(&id)
            .ok_or(UnsupportedVersion)?;
        Ok(initial_keys(&secret, id, noq::Side::Server))
    }

    // spec: MWIR#unsent-packets
    fn retry_tag(&self, _: u32, _: ConnectionId, _: &[u8]) -> [u8; 16] {
        unreachable!("nothing asks for a retry packet")
    }

    fn start_session(&self, _: u32, _: &TransportParameters) -> Box<dyn Session> {
        unreachable!("each connection is accepted with a configuration of its own")
    }
}

/// The connections most recently opened: which node each is for, and under which
/// of its secrets.
///
/// A packet sent again for a connection already taken up is noted once more and
/// never asked after, so the oldest of the same node make way.
#[derive(Default)]
struct Recent {
    opened: HashMap<ConnectionId, (Seat, StealthSecret)>,
    order: HashMap<Seat, VecDeque<ConnectionId>>,
}

impl Recent {
    /// For each node, so that nobody under the secret of one mesh can push out
    /// what is opened under another's.
    const LIMIT: usize = 1024;

    fn insert(&mut self, id: ConnectionId, seat: Seat, secret: StealthSecret) {
        if self.opened.contains_key(&id) {
            return;
        }
        let order = self.order.entry(seat).or_default();
        while order.len() >= Self::LIMIT {
            if let Some(oldest) = order.pop_front() {
                self.opened.remove(&oldest);
            }
        }
        order.push_back(id);
        self.opened.insert(id, (seat, secret));
    }

    fn get(&self, id: &ConnectionId) -> Option<StealthSecret> {
        self.opened.get(id).map(|(_, secret)| secret.clone())
    }

    fn remove(&mut self, id: &ConnectionId) -> Option<(Seat, StealthSecret)> {
        let (seat, secret) = self.opened.remove(id)?;
        if let Some(order) = self.order.get_mut(&seat) {
            order.retain(|other| other != id);
        }
        Some((seat, secret))
    }

    fn forget(&mut self, seat: Seat) {
        for id in self.order.remove(&seat).into_iter().flatten() {
            self.opened.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn an_opener_is_known_by_what_it_sends_again() {
        let id = |n: usize| ConnectionId::new(&n.to_be_bytes());
        let mut openers = Openers::default();
        let second = Duration::from_secs(1);
        assert_eq!(openers.heard(id(0)), Duration::ZERO);
        tokio::time::sleep(second).await;
        assert_eq!(openers.heard(id(1)), Duration::ZERO);
        tokio::time::sleep(second).await;
        assert_eq!([0, 1].map(|n| openers.heard(id(n))), [second * 2, second]);
        for n in 2..=Openers::LIMIT {
            openers.heard(id(n));
        }
        assert_eq!(openers.0.len(), Openers::LIMIT);
        assert_eq!(openers.heard(id(1)), second);
        assert_eq!(openers.heard(id(0)), Duration::ZERO, "the oldest made way");
    }

    #[test]
    fn the_oldest_of_the_same_node_make_way() {
        let id = |n: usize| ConnectionId::new(&n.to_be_bytes());
        let mut recent = Recent::default();
        let other = id(usize::MAX);
        recent.insert(other, 2, StealthSecret::generate());
        for n in 0..=Recent::LIMIT {
            recent.insert(id(n), 1, StealthSecret::generate());
        }
        assert!(recent.get(&id(0)).is_none());
        assert!(recent.get(&id(1)).is_some());
        assert!(recent.get(&other).is_some());
        assert!(recent.remove(&id(Recent::LIMIT)).is_some());
        assert_eq!(recent.opened.len(), Recent::LIMIT);
        assert_eq!(recent.order[&1].len(), Recent::LIMIT - 1);
        recent.forget(1);
        assert_eq!(recent.opened.len(), 1);
        assert!(recent.get(&other).is_some());
    }
}
