//! The IPv6 packets that pass over the device, as far as there is a use for
//! what they hold.

use std::{
    collections::{BTreeMap, HashMap},
    net::{Ipv6Addr, SocketAddrV6},
    time::Duration,
};

use bytes::Bytes;
use seedling_linux::mesh_link::MTU;
use tokio::time::Instant;

const HEADER: usize = 40;
const UDP_HEADER: usize = 8;
const FRAGMENT_HEADER: usize = 8;

const TCP: u8 = 6;
const UDP: u8 = 17;
const FRAGMENT: u8 = 44;

/// The most of a packet that goes in one fragment, which has to be a multiple
/// of 8.
const FRAGMENT_LEN: usize = (MTU - HEADER - FRAGMENT_HEADER) / 8 * 8;

/// How long to wait for the rest of a packet, and how much to hold meanwhile.
const FRAGMENTS_FOR: Duration = Duration::from_secs(10);
const MAX_FRAGMENTS: usize = 4 << 20;

/// The two ends of a connection, as this process sees them: `there` is on the
/// other side of the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Ends {
    pub(super) there: SocketAddrV6,
    pub(super) here: SocketAddrV6,
}

pub(super) enum Packet<'a> {
    Tcp {
        ends: Ends,
        /// Whether it asks for a new connection.
        opens: bool,
        resets: bool,
    },
    Udp(Ends, &'a [u8]),
    /// Part of a packet, for [`Fragments`].
    Fragment(Fragment<'a>),
}

#[derive(Clone, Copy)]
pub(super) struct Fragment<'a> {
    from: Ipv6Addr,
    to: Ipv6Addr,
    id: u32,
    offset: usize,
    is_last: bool,
    data: &'a [u8],
}

fn two(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

impl<'a> Packet<'a> {
    /// Nothing for a packet that nothing here has a use for.
    pub(super) fn parse(packet: &'a [u8]) -> Option<Self> {
        let (header, rest) = packet.split_at_checked(HEADER)?;
        if header[0] >> 4 != 6 {
            return None;
        }
        let rest = rest.get(..usize::from(two(&header[4..])))?;
        let (from, to) = header[8..].split_first_chunk::<16>()?;
        let (from, to) = (
            Ipv6Addr::from(*from),
            Ipv6Addr::from(<[u8; 16]>::try_from(to).ok()?),
        );
        match header[6] {
            TCP => {
                let flags = *rest.get(13)?;
                let has = |flag: u8| flags & flag != 0;
                Some(Self::Tcp {
                    ends: ends(from, to, rest),
                    opens: has(0x02) && !has(0x10),
                    resets: has(0x04),
                })
            }
            UDP => parse_udp(from, to, rest).map(|(ends, payload)| Self::Udp(ends, payload)),
            FRAGMENT => {
                let (header, data) = rest.split_at_checked(FRAGMENT_HEADER)?;
                let at = two(&header[2..]);
                (header[0] == UDP).then_some(Self::Fragment(Fragment {
                    from,
                    to,
                    id: u32::from_be_bytes([header[4], header[5], header[6], header[7]]),
                    offset: usize::from(at & !7),
                    is_last: at & 1 == 0,
                    data,
                }))
            }
            _ => None,
        }
    }
}

fn ends(from: Ipv6Addr, to: Ipv6Addr, ports: &[u8]) -> Ends {
    Ends {
        there: SocketAddrV6::new(from, two(ports), 0, 0),
        here: SocketAddrV6::new(to, two(&ports[2..]), 0, 0),
    }
}

fn parse_udp(from: Ipv6Addr, to: Ipv6Addr, udp: &[u8]) -> Option<(Ends, &[u8])> {
    let len = usize::from(two(udp.get(4..6)?));
    let whole = udp.get(..len).filter(|udp| udp.len() >= UDP_HEADER)?;
    (checksum(from, to, whole) == 0).then(|| (ends(from, to, whole), &whole[UDP_HEADER..]))
}

/// The checksum of a UDP packet as it is, which is nothing where the packet
/// holds its own.
fn checksum(from: Ipv6Addr, to: Ipv6Addr, udp: &[u8]) -> u16 {
    let words = |bytes: &[u8]| -> u64 {
        let (pairs, last) = bytes.as_chunks::<2>();
        let sum: u64 = pairs
            .iter()
            .map(|pair| u64::from(u16::from_be_bytes(*pair)))
            .sum();
        sum + last.first().map_or(0, |last| u64::from(*last) << 8)
    };
    let ends = words(&from.octets()) + words(&to.octets());
    let mut sum = ends + words(udp) + udp.len() as u64 + u64::from(UDP);
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn header(from: Ipv6Addr, to: Ipv6Addr, next: u8, len: usize) -> Vec<u8> {
    let mut packet = Vec::with_capacity(HEADER + len);
    packet.extend([0x60, 0, 0, 0]);
    packet.extend((len as u16).to_be_bytes());
    packet.extend([next, 64]);
    packet.extend(from.octets());
    packet.extend(to.octets());
    packet
}

/// The packets that carry one UDP packet, whose payload is short enough to be
/// one's. `id` is to be different from that of any other between the two hosts
/// for as long as they may be on their way.
pub(super) fn udp(ends: Ends, payload: &[u8], id: u32) -> Vec<Vec<u8>> {
    let (from, to) = (*ends.here.ip(), *ends.there.ip());
    let len = UDP_HEADER + payload.len();
    let mut udp = Vec::with_capacity(len);
    udp.extend(ends.here.port().to_be_bytes());
    udp.extend(ends.there.port().to_be_bytes());
    udp.extend((len as u16).to_be_bytes());
    udp.extend([0, 0]);
    udp.extend(payload);
    // One that comes to nothing would say that there is none.
    let sum = match checksum(from, to, &udp) {
        0 => 0xffff,
        sum => sum,
    };
    udp[6..8].copy_from_slice(&sum.to_be_bytes());

    if HEADER + len <= MTU {
        let mut packet = header(from, to, UDP, len);
        packet.extend(udp);
        return vec![packet];
    }
    let parts = udp.chunks(FRAGMENT_LEN).enumerate();
    parts
        .map(|(nth, part)| {
            let offset = nth * FRAGMENT_LEN;
            let is_last = offset + part.len() == len;
            let mut packet = header(from, to, FRAGMENT, FRAGMENT_HEADER + part.len());
            packet.extend([UDP, 0]);
            packet.extend((offset as u16 | u16::from(!is_last)).to_be_bytes());
            packet.extend(id.to_be_bytes());
            packet.extend(part);
            packet
        })
        .collect()
}

/// UDP packets that have come in part.
#[derive(Default)]
pub(super) struct Fragments {
    partial: HashMap<(Ipv6Addr, Ipv6Addr, u32), Partial>,
    held: usize,
}

struct Partial {
    since: Instant,
    parts: BTreeMap<usize, Bytes>,
    len: Option<usize>,
}

impl Partial {
    fn held(&self) -> usize {
        self.parts.values().map(Bytes::len).sum()
    }

    /// Take a part, unless it does not fit with the others.
    fn put(&mut self, part: Fragment<'_>) -> bool {
        let end = part.offset + part.data.len();
        let before = self.parts.range(..part.offset).next_back();
        let after = self.parts.range(part.offset..).next();
        let fits = end <= usize::from(u16::MAX)
            && !part.data.is_empty()
            && (part.is_last || part.data.len().is_multiple_of(8))
            && before.is_none_or(|(at, data)| at + data.len() <= part.offset)
            && after.is_none_or(|(at, _)| end <= *at)
            && self.len.is_none_or(|len| !part.is_last && end <= len)
            && (!part.is_last || after.is_none());
        if fits {
            let data = Bytes::copy_from_slice(part.data);
            self.parts.insert(part.offset, data);
            if part.is_last {
                self.len = Some(end);
            }
        }
        fits
    }
}

impl Fragments {
    /// Take in part of a packet, and give the ends and payload of the whole
    /// where that was the last of it.
    pub(super) fn put(&mut self, part: Fragment<'_>) -> Option<(Ends, Bytes)> {
        let now = Instant::now();
        self.forget(|partial| now.duration_since(partial.since) >= FRAGMENTS_FOR);
        let key = (part.from, part.to, part.id);
        let partial = self.partial.entry(key).or_insert_with(|| Partial {
            since: now,
            parts: BTreeMap::new(),
            len: None,
        });
        let before = partial.held();
        let fits = partial.put(part);
        let after = partial.held();
        let is_whole = partial.len == Some(after);
        self.held += after - before;
        if !fits || is_whole {
            let partial = self.partial.remove(&key)?;
            self.held -= after;
            let parts: Vec<_> = partial.parts.into_values().collect();
            let whole = Bytes::from(parts.concat());
            let (ends, payload) = parse_udp(part.from, part.to, &whole).filter(|_| fits)?;
            return Some((ends, whole.slice_ref(payload)));
        }
        while self.held > MAX_FRAGMENTS {
            let oldest = self.partial.values().map(|partial| partial.since).min()?;
            self.forget(|partial| partial.since == oldest);
        }
        None
    }

    fn forget(&mut self, is_over: impl Fn(&Partial) -> bool) {
        self.partial.retain(|_, partial| {
            let is_over = is_over(partial);
            if is_over {
                self.held -= partial.held();
            }
            !is_over
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some_ends() -> Ends {
        Ends {
            there: "[fd5e::2]:5000".parse().unwrap(),
            here: "[fd6d:6573:6800::7]:53".parse().unwrap(),
        }
    }

    fn swapped(ends: Ends) -> Ends {
        Ends {
            there: ends.here,
            here: ends.there,
        }
    }

    fn parts(packets: &[Vec<u8>]) -> Vec<Fragment<'_>> {
        let parts = packets.iter().map(|packet| match Packet::parse(packet) {
            Some(Packet::Fragment(part)) => part,
            _ => panic!("not a fragment"),
        });
        parts.collect()
    }

    // spec: MSVC#traffic
    #[tokio::test]
    async fn a_udp_packet_of_any_length_comes_back_as_it_was_sent() {
        for len in [0, 1, 1452, 1453, 3000, 65_527] {
            let payload: Vec<u8> = (0..len).map(|n| n as u8).collect();
            let packets = udp(some_ends(), &payload, 7);
            assert!(packets.iter().all(|packet| packet.len() <= MTU));
            assert_eq!(packets.len() > 1, len > 1452, "{len}");
            if let [packet] = &packets[..] {
                let Some(Packet::Udp(ends, read)) = Packet::parse(packet) else {
                    panic!("not UDP");
                };
                assert!(ends == swapped(some_ends()) && read == payload);
                continue;
            }
            for backwards in [false, true] {
                let mut fragments = Fragments::default();
                let mut parts = parts(&packets);
                if backwards {
                    parts.reverse();
                }
                let last = parts.pop().unwrap();
                for part in parts {
                    assert!(fragments.put(part).is_none());
                }
                let (ends, read) = fragments.put(last).unwrap();
                assert!(ends == swapped(some_ends()) && read == payload);
                assert!(fragments.held == 0 && fragments.partial.is_empty());
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn parts_that_do_not_fit_together_make_nothing() {
        let packets = udp(some_ends(), &[7; 4000], 7);
        let parts = parts(&packets);
        let [first, second, last] = parts[..] else {
            panic!("{} parts", parts.len());
        };
        let mut fragments = Fragments::default();
        let overlapping = Fragment {
            offset: second.offset - 8,
            ..second
        };
        for (one, other) in [(first, first), (first, overlapping), (last, last)] {
            assert!(fragments.put(one).is_none());
            assert!(fragments.put(other).is_none());
            assert!(fragments.held == 0 && fragments.partial.is_empty());
        }

        // Each is kept only for so long, and only so much of them.
        assert!(fragments.put(first).is_none());
        tokio::time::advance(FRAGMENTS_FOR).await;
        assert!(fragments.put(second).is_none());
        assert_eq!(fragments.held, second.data.len());
        for id in 0..10_000 {
            tokio::time::advance(Duration::from_micros(1)).await;
            assert!(fragments.put(Fragment { id, ..first }).is_none());
        }
        assert!(fragments.held <= MAX_FRAGMENTS);
        let held: usize = fragments.partial.values().map(Partial::held).sum();
        assert_eq!(held, fragments.held);
        assert!(!fragments.partial.contains_key(&(first.from, first.to, 0)));
    }

    #[test]
    fn what_is_cut_short_or_changed_is_nothing() {
        let packet = udp(some_ends(), b"hello", 7).remove(0);
        for len in 0..packet.len() {
            assert!(Packet::parse(&packet[..len]).is_none());
        }
        for at in 0..packet.len() {
            let mut packet = packet.clone();
            packet[at] ^= 1;
            let read = Packet::parse(&packet);
            // Neither of the first bytes nor the hop limit is anything here.
            assert!(read.is_none() || (at < 4 || at == 7), "{at}");
        }
    }
}
