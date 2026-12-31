#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex, RwLock},
};

use noq::{
    ConnectionId,
    crypto::{self, Keys, Session, UnsupportedVersion},
};
use noq_proto::transport_parameters::TransportParameters;
use tokio::sync::mpsc;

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

/// What the door knows of one node.
pub(super) struct Place {
    pub(super) identities: Vec<NodeId>,
    pub(super) knocks: mpsc::Sender<Knock>,
    pub(super) beacons: mpsc::Sender<Arrived>,
    pub(super) openings: Arc<Openings>,
}

struct Accepted {
    secret: StealthSecret,
    mark: SecretMark,
}

/// Why a node has no place at a port.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NoPlace {
    /// Another node there has this identity.
    Taken(NodeId),
    Closed,
}

impl Door {
    /// Give a node a place, where it accepts no secret yet and hears no beacon.
    pub(super) fn seat(&self, place: Place) -> Result<Seat, NoPlace> {
        let seated = &mut *self.seated.write().unwrap();
        if seated.is_closed {
            return Err(NoPlace::Closed);
        }
        let mut others = seated
            .nodes
            .values()
            .flat_map(|other| &other.place.identities);
        if let Some(taken) = others.find(|node| place.identities.contains(node)) {
            return Err(NoPlace::Taken(*taken));
        }
        seated.so_far += 1;
        let sitting = Sitting {
            place,
            accepted: Vec::new(),
            hears_beacons: false,
        };
        seated.nodes.insert(seated.so_far, sitting);
        Ok(seated.so_far)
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
            sitting.place.openings.close(closing);
        }
    }

    /// Have a node answer as these identities, under these secrets.
    pub(super) fn accept(&self, seat: Seat, identities: Vec<NodeId>, secrets: Vec<StealthSecret>) {
        let accepted = secrets.into_iter().map(|secret| Accepted {
            mark: secret.secret_mark(),
            secret,
        });
        let accepted = accepted.collect();
        if let Some(sitting) = self.seated.write().unwrap().nodes.get_mut(&seat) {
            sitting.place.identities = identities;
            sitting.accepted = accepted;
        }
    }

    pub(super) fn hear_beacons(&self, seat: Seat, hears: bool) {
        if let Some(sitting) = self.seated.write().unwrap().nodes.get_mut(&seat) {
            sitting.hears_beacons = hears;
        }
    }

    /// Hand a beacon to every node that is on a local network. Where they come
    /// faster than they're looked at, the sender sends another.
    pub(super) fn beacon(&self, arrived: &Arrived) {
        let seated = self.seated.read().unwrap();
        for sitting in seated.nodes.values().filter(|other| other.hears_beacons) {
            let _ = sitting.place.beacons.try_send(arrived.clone());
        }
    }

    /// Note what a datagram opens, if it opens a connection. One that came over
    /// a path through relays can only be for the node whose path that is.
    ///
    /// Whatever anyone sends comes through here, so what costs least is looked
    /// at first. Only a packet with the mark of a secret is worth decrypting,
    /// and only one that is under that secret has its node looked for.
    // spec: MWIR#first-packets
    pub(super) fn inspect(&self, datagram: &[u8], over: Option<Seat>) {
        let Some(packet) = initial::Packet::decode(datagram) else {
            return;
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
            // that is for none of them is for whichever is first to answer.
            marked.retain(|(_, other)| other.secret == *secret);
            let is_meant = |seat: &Seat| {
                let mut identities = seated.nodes[seat].place.identities.iter();
                identities.any(|node| secret.connection_id_is_for(packet.connection_id, *node))
            };
            let meant = match &marked[..] {
                [(only, _)] => *only,
                several => {
                    let meant = several.iter().find(|(seat, _)| is_meant(seat));
                    meant.unwrap_or(&several[0]).0
                }
            };
            let id = ConnectionId::new(packet.connection_id);
            let mut opening = self.opening.lock().unwrap();
            opening.insert(id, *meant, secret.clone());
            return;
        }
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
            match seated.nodes.get(&seat) {
                Some(sitting) => {
                    let handed = sitting.place.knocks.try_send((incoming, secret));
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

struct Sitting {
    place: Place,
    accepted: Vec<Accepted>,
    hears_beacons: bool,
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
