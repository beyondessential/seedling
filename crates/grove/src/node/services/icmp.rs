//! Answering a peer that tests whether it can reach this node.

use std::net::Ipv6Addr;

const ECHO_REQUEST: u8 = 128;
const ECHO_REPLY: u8 = 129;
const NEXT_HEADER: u32 = 58;

/// The reply to an echo request, and nothing for any other message or one that
/// was not made for this node.
// spec: MWIR#service-datagrams
pub(in crate::node) fn answer(message: &[u8], from: Ipv6Addr, to: Ipv6Addr) -> Option<Vec<u8>> {
    let is_whole = message.len() >= 8 && checksum(message, from, to) == 0;
    if !is_whole || message[..2] != [ECHO_REQUEST, 0] {
        return None;
    }
    let mut reply = message.to_vec();
    reply[..4].copy_from_slice(&[ECHO_REPLY, 0, 0, 0]);
    let sum = checksum(&reply, to, from);
    reply[2..4].copy_from_slice(&sum.to_be_bytes());
    Some(reply)
}

/// The checksum of a message as it is, which is nothing where the message holds
/// its own.
// spec: MWIR#service-datagrams
pub(in crate::node) fn checksum(message: &[u8], from: Ipv6Addr, to: Ipv6Addr) -> u16 {
    let addresses = [from.octets(), to.octets()].concat();
    let words = |bytes: &[u8]| -> u32 {
        let pairs = bytes.chunks(2);
        pairs
            .map(|pair| u32::from_be_bytes([0, 0, pair[0], pair.get(1).copied().unwrap_or(0)]))
            .sum()
    };
    let mut sum = words(&addresses) + words(message) + message.len() as u32 + NEXT_HEADER;
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: MWIR#service-datagrams
    #[test]
    fn an_echo_request_is_answered_from_the_address_it_was_for() {
        let (from, to) = ("fd00::1".parse().unwrap(), "fd00::2".parse().unwrap());
        let mut request = b"\x80\0\0\0\0\x07\0\x01hello".to_vec();
        let sum = checksum(&request, from, to);
        request[2..4].copy_from_slice(&sum.to_be_bytes());
        let reply = answer(&request, from, to).unwrap();
        assert_eq!(reply[0], ECHO_REPLY);
        assert_eq!(reply[4..], request[4..]);
        assert_eq!(checksum(&reply, to, from), 0);

        assert_eq!(answer(&reply, to, from), None, "a reply");
        assert_eq!(answer(&request, from, from), None, "one for another");
        assert_eq!(answer(&request[..7], from, to), None, "one cut short");
    }
}
