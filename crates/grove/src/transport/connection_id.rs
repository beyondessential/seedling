use std::{
    fmt,
    net::{IpAddr, SocketAddr},
    ops::RangeInclusive,
    sync::Arc,
    time::Duration,
};

use bytes::Bytes;
use noq::{ConnectionId, ConnectionIdGenerator, InvalidCid, udp::EcnCodepoint};
use rand::Rng;
use tokio::sync::mpsc;

use super::QUIC_VERSION;
use crate::secret::OPENING_ID;

/// How long the connection IDs that a port gives out can be. The one that an
/// opener makes up is longer, which tells it from them.
pub(super) const ISSUED: RangeInclusive<usize> = 8..=OPENING_ID - 1;

/// Whose a connection ID is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whose {
    /// This process made it.
    Ours,
    /// Another process that has the same address made it.
    Another,
    /// No process did, so the packet it came on is dropped.
    Nobodys,
}

/// Makes the connection IDs that a port gives out, for a program that has
/// several processes at one address.
///
/// Every packet after the first of a connection names an ID that the port it is
/// for has given out. A port that is given a maker reads it back from each
/// packet, and passes on what is for another process.
///
/// That leaves the packets that open a connection, which name an ID that the
/// opener made up. An opener sends more than one before it has an answer, so
/// whatever shares the address out has to send all of those from one address and
/// port to the same process.
///
/// Nothing in an ID may let anyone recognise the node or its mesh, or tell that
/// two IDs were made by one process. So whatever says which process made one has
/// to be encrypted, along with something that differs each time, under a key
/// that only the processes hold.
// spec: MWIR#packets
pub trait ConnectionIds: fmt::Debug + Send + Sync {
    /// How many bytes every ID has, from 8 to 19. It is the same for all the
    /// processes at an address, and never changes.
    fn bytes(&self) -> usize;

    /// Fill in a new ID, which has to differ from every other that is in use.
    fn make(&self, id: &mut [u8]);

    /// Say whose an ID is, for one of the right length. Anyone can send
    /// anything, so this is asked of rubbish too.
    fn whose(&self, id: &[u8]) -> Whose;
}

/// Random IDs, for a process that has its address to itself.
#[derive(Debug)]
pub(super) struct Unshared;

impl ConnectionIds for Unshared {
    fn bytes(&self) -> usize {
        8
    }

    fn make(&self, id: &mut [u8]) {
        rand::rng().fill_bytes(id);
    }

    fn whose(&self, _: &[u8]) -> Whose {
        Whose::Ours
    }
}

/// A packet that came to one process and is for another at the same address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stray {
    pub packet: Bytes,
    /// The address it came from, as the socket gave it.
    pub from: SocketAddr,
    /// The address of this machine that it came to, where the system says.
    pub to: Option<IpAddr>,
    /// The mark that the network put on it for congestion.
    pub congestion: Option<EcnCodepoint>,
}

impl Stray {
    /// The connection ID that says which process it is for, where they are this
    /// many bytes long.
    pub fn connection_id(&self, bytes: usize) -> Option<&[u8]> {
        match named(&self.packet, bytes)? {
            Named::Issued(id) => Some(id),
            Named::Opening => None,
        }
    }
}

/// How a port shares its address with other processes.
#[derive(Clone, Debug)]
pub struct SharedAddress {
    pub connection_ids: Arc<dyn ConnectionIds>,
    /// Takes the packets that are for the others. One is lost where this is
    /// full, as it would be at a full socket.
    pub strays: mpsc::Sender<Stray>,
}

/// What a packet names as its connection.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Named<'a> {
    /// One that the packet is to open, or lately has.
    Opening,
    /// One by an ID that a port gave out.
    Issued(&'a [u8]),
}

/// Read what the first packet in a datagram names, where those that a port gives
/// out are `len` bytes long. Nothing where no packet of the mesh could be so.
pub(super) fn named(datagram: &[u8], len: usize) -> Option<Named<'_>> {
    let (first, rest) = datagram.split_first()?;
    let is_long = first & 0x80 != 0;
    if !is_long {
        return rest.get(..len).map(Named::Issued);
    }
    let (version, rest) = rest.split_first_chunk()?;
    if u32::from_be_bytes(*version) != QUIC_VERSION {
        return None;
    }
    let (id_len, rest) = rest.split_first()?;
    let id = rest.get(..usize::from(*id_len))?;
    let is_initial = first & 0x30 == 0;
    match id.len() {
        OPENING_ID if is_initial => Some(Named::Opening),
        id_len if id_len == len => Some(Named::Issued(id)),
        _ => None,
    }
}

/// Connection IDs that are never owned up to.
///
/// `noq` sends a stateless reset to whoever names a connection ID that this
/// says it might have made, once no connection has it.
// spec: MWIR#unsent-packets
#[derive(Debug)]
pub(super) struct UnansweredConnectionIds(pub(super) Arc<dyn ConnectionIds>);

impl ConnectionIdGenerator for UnansweredConnectionIds {
    fn generate_cid(&mut self) -> ConnectionId {
        let mut id = [0; OPENING_ID];
        let id = &mut id[..self.0.bytes()];
        self.0.make(id);
        ConnectionId::new(id)
    }

    fn validate(&self, _: ConnectionId) -> Result<(), InvalidCid> {
        Err(InvalidCid)
    }

    fn cid_len(&self) -> usize {
        self.0.bytes()
    }

    fn cid_lifetime(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// The IDs of the processes numbered from 0, with a mark that would do for
    /// nothing but a test.
    #[derive(Debug)]
    pub(crate) struct Marked(pub(crate) u8);

    impl ConnectionIds for Marked {
        fn bytes(&self) -> usize {
            10
        }

        fn make(&self, id: &mut [u8]) {
            let (random, mark) = id.split_at_mut(8);
            rand::rng().fill_bytes(random);
            let sum = random
                .iter()
                .fold(7, |sum: u8, byte| sum.wrapping_add(*byte));
            mark.copy_from_slice(&[sum ^ self.0, sum]);
        }

        fn whose(&self, id: &[u8]) -> Whose {
            let (random, mark) = id.split_at(8);
            let sum = random
                .iter()
                .fold(7, |sum: u8, byte| sum.wrapping_add(*byte));
            match mark[0] ^ sum {
                _ if mark[1] != sum => Whose::Nobodys,
                process if process == self.0 => Whose::Ours,
                _ => Whose::Another,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long(first: u8, version: u32, id: &[u8]) -> Vec<u8> {
        let mut packet = vec![first];
        packet.extend(version.to_be_bytes());
        packet.push(id.len() as u8);
        packet.extend(id);
        packet.extend([0; 30]);
        packet
    }

    // spec: MWIR#first-packets
    #[test]
    fn a_packet_names_an_id_that_its_opener_made_or_that_a_port_gave_out() {
        let given = [4; 10];
        let short = [&[0x40][..], &given, &[0; 30]].concat();
        assert_eq!(named(&short, 10), Some(Named::Issued(&given)));
        for first in [0xc0, 0xe0] {
            let packet = long(first, 1, &given);
            assert_eq!(named(&packet, 10), Some(Named::Issued(&given)));
        }
        assert_eq!(named(&long(0xc0, 1, &[4; 20]), 10), Some(Named::Opening));

        for nothing in [
            vec![],
            vec![0x40],
            short[..10].to_vec(),
            long(0xe0, 1, &[4; 20]),
            long(0xc0, 1, &[4; 9]),
            long(0xc0, 1, &[]),
            long(0xc0, 0, &given),
            long(0xc0, 1, &given)[..15].to_vec(),
        ] {
            assert_eq!(named(&nothing, 10), None, "{nothing:?}");
        }
    }
}
