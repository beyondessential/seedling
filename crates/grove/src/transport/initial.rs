use noq::Side;
use rustls::quic::{HeaderProtectionKey as _, PacketKey as _, Version};
use winnow::{
    Parser, Result,
    binary::{be_u8, be_u32},
    combinator::fail,
    token::take,
};

use super::{QUIC_VERSION, session::suite};
use crate::secret::StealthSecret;

/// The packet that opens a connection, as far as it can be read without a
/// secret.
pub(super) struct Packet<'a> {
    pub(super) connection_id: &'a [u8],
    /// Up to the packet number, whose length is protected.
    header_len: usize,
    /// The header, packet number and payload, without what follows them in the
    /// datagram.
    bytes: &'a [u8],
}

/// The longest a connection ID is in version 1.
const MAX_CONNECTION_ID: usize = 20;
const MIN_CONNECTION_ID: usize = 8;
const MIN_DATAGRAM: usize = 1200;
const SAMPLE_OFFSET: usize = 4;
const SAMPLE_LEN: usize = 16;

fn variable_length_integer(input: &mut &[u8]) -> Result<u64> {
    let first = be_u8(input)?;
    let more = take((1usize << (first >> 6)) - 1).parse_next(input)?;
    Ok(more
        .iter()
        .fold(u64::from(first & 0x3f), |n, byte| n << 8 | u64::from(*byte)))
}

fn connection_id<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = be_u8
        .verify(|len| usize::from(*len) <= MAX_CONNECTION_ID)
        .parse_next(input)?;
    take(len).parse_next(input)
}

fn prefixed<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = variable_length_integer(input)?;
    match usize::try_from(len) {
        Ok(len) if len <= input.len() => take(len).parse_next(input),
        _ => fail(input),
    }
}

impl<'a> Packet<'a> {
    // spec: MWIR#first-packets
    pub(super) fn decode(datagram: &'a [u8]) -> Option<Self> {
        if datagram.len() < MIN_DATAGRAM {
            return None;
        }
        let mut input = datagram;
        // A long header with the QUIC bit set, of the initial type.
        be_u8::<_, winnow::error::ContextError>
            .verify(|first| first & 0xf0 == 0xc0)
            .parse_next(&mut input)
            .ok()?;
        be_u32::<_, winnow::error::ContextError>
            .verify(|version| *version == QUIC_VERSION)
            .parse_next(&mut input)
            .ok()?;
        let chosen = connection_id(&mut input).ok()?;
        if chosen.len() < MIN_CONNECTION_ID {
            return None;
        }
        connection_id(&mut input).ok()?;
        prefixed(&mut input).ok()?;
        let protected = prefixed(&mut input).ok()?;
        if protected.len() < SAMPLE_OFFSET + SAMPLE_LEN {
            return None;
        }
        let end = datagram.len() - input.len();
        Some(Self {
            connection_id: chosen,
            header_len: end - protected.len(),
            bytes: &datagram[..end],
        })
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.bytes.len()
    }

    pub(super) fn authenticates_under(&self, secret: &StealthSecret) -> bool {
        self.authenticates_with(&secret.initial_connection_id(self.connection_id))
    }

    /// Whether the packet is protected with the keys that QUIC makes from a
    /// connection ID.
    pub(super) fn authenticates_with(&self, connection_id: &[u8]) -> bool {
        let keys = suite()
            .keys(connection_id, Side::Server.into(), Version::V1)
            .remote;

        let mut bytes = self.bytes.to_vec();
        let (header, protected) = bytes.split_at_mut(self.header_len);
        let (number, sampled) = protected.split_at_mut(SAMPLE_OFFSET);
        if keys
            .header
            .decrypt_in_place(&sampled[..SAMPLE_LEN], &mut header[0], number)
            .is_err()
        {
            return false;
        }
        let number_len = usize::from(header[0] & 0b11) + 1;
        let (header, payload) = bytes.split_at_mut(self.header_len + number_len);
        // The first packets of a connection are numbered from 0, so what is
        // left of the number is all of it.
        let number = header[self.header_len..]
            .iter()
            .fold(0, |n, byte| n << 8 | u64::from(*byte));
        keys.packet
            .decrypt_in_place(number, header, payload)
            .is_ok()
    }
}
