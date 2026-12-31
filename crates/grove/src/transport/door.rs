#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, RwLock},
};

use noq::{
    ConnectionId,
    crypto::{self, Keys, Session, UnsupportedVersion},
};
use noq_proto::transport_parameters::TransportParameters;

use super::{MAX_WAITING, initial, session::initial_keys};
use crate::secret::{SecretMark, StealthSecret};

/// What a node lets in: the secrets it accepts, and which of them each
/// connection now being opened is under.
///
/// `noq` asks for the keys of a first packet by its connection ID alone, so the
/// socket works out the secret beforehand and leaves it here.
#[derive(Default)]
pub(super) struct Door {
    accepted: RwLock<Vec<Accepted>>,
    opening: Mutex<Recent>,
    /// How many times a packet has been decrypted to see what it is under.
    #[cfg(test)]
    pub(super) decrypted: AtomicUsize,
}

struct Accepted {
    secret: StealthSecret,
    mark: SecretMark,
}

impl Door {
    pub(super) fn accept(&self, secrets: Vec<StealthSecret>) {
        let accepted = secrets.into_iter().map(|secret| Accepted {
            mark: secret.secret_mark(),
            secret,
        });
        let accepted = accepted.collect();
        *self.accepted.write().unwrap() = accepted;
    }

    /// Note what a datagram opens, if it opens a connection.
    ///
    /// Whatever anyone sends comes through here, so what costs least is looked
    /// at first. Only a packet with the mark of a secret is worth decrypting.
    // spec: MWIR#first-packets
    pub(super) fn inspect(&self, datagram: &[u8]) {
        let Some(packet) = initial::Packet::decode(datagram) else {
            return;
        };
        let accepted = self.accepted.read().unwrap();
        let mut marked = accepted
            .iter()
            .filter(|accepted| accepted.mark.is_on(packet.connection_id));
        if let Some(Accepted { secret, .. }) = marked.find(|accepted| {
            #[cfg(test)]
            self.decrypted.fetch_add(1, Ordering::Relaxed);
            packet.authenticates_under(&accepted.secret)
        }) {
            self.opening
                .lock()
                .unwrap()
                .insert(ConnectionId::new(packet.connection_id), secret.clone());
        }
    }

    pub(super) fn take(&self, id: &ConnectionId) -> Option<StealthSecret> {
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

/// The secrets of the connections most recently opened.
///
/// A packet sent again for a connection already taken up is noted once more and
/// never asked after, so the oldest make way.
#[derive(Default)]
struct Recent {
    secrets: HashMap<ConnectionId, StealthSecret>,
    order: VecDeque<ConnectionId>,
}

impl Recent {
    const LIMIT: usize = MAX_WAITING * 4;

    fn insert(&mut self, id: ConnectionId, secret: StealthSecret) {
        if self.secrets.contains_key(&id) {
            return;
        }
        while self.order.len() >= Self::LIMIT {
            if let Some(oldest) = self.order.pop_front() {
                self.secrets.remove(&oldest);
            }
        }
        self.order.push_back(id);
        self.secrets.insert(id, secret);
    }

    fn get(&self, id: &ConnectionId) -> Option<StealthSecret> {
        self.secrets.get(id).cloned()
    }

    fn remove(&mut self, id: &ConnectionId) -> Option<StealthSecret> {
        let secret = self.secrets.remove(id)?;
        self.order.retain(|other| other != id);
        Some(secret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_make_way() {
        let id = |n: usize| ConnectionId::new(&n.to_be_bytes());
        let mut recent = Recent::default();
        for n in 0..=Recent::LIMIT {
            recent.insert(id(n), StealthSecret::generate());
        }
        assert!(recent.get(&id(0)).is_none());
        assert!(recent.get(&id(1)).is_some());
        assert!(recent.remove(&id(Recent::LIMIT)).is_some());
        assert_eq!(recent.secrets.len(), Recent::LIMIT - 1);
        assert_eq!(recent.order.len(), Recent::LIMIT - 1);
    }
}
