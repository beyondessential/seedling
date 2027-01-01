//! The text by which one host admits another.

use std::{fmt, net::SocketAddr, str::FromStr};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::Rng;
use snafu::{OptionExt, Snafu, ensure};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::{
    address::{NamedPort, can_be_announced},
    cbor,
    fields::{Fields, Unread, encode_addresses, encode_names},
    id::NodeId,
    secret::StealthSecret,
};

/// What shows that a joining node was given an invite.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, ZeroizeOnDrop)]
pub struct Token([u8; Token::LEN]);

impl Token {
    pub const LEN: usize = 32;

    // spec: MWIR#tickets
    pub(crate) fn generate() -> Self {
        let mut bytes = [0; Self::LEN];
        rand::rng().fill_bytes(&mut bytes);
        Self(bytes)
    }

    pub const fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; Self::LEN] {
        &self.0
    }

    /// Compared without telling by the time it takes how much of it is right.
    pub(crate) fn is(&self, other: &[u8]) -> bool {
        aws_lc_rs::constant_time::verify_slices_are_equal(&self.0, other).is_ok()
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

/// An invite for one host, as an operator copies it from one to another.
// spec: MJN#ticket
#[derive(Clone, PartialEq, Eq)]
pub struct Ticket {
    /// The signer at which it is redeemed.
    pub node: NodeId,
    pub addresses: Vec<SocketAddr>,
    pub names: Vec<NamedPort>,
    pub token: Token,
    /// The stealth secret made for this invite alone.
    pub secret: StealthSecret,
}

/// Shows whose ticket it is and not what is in it, so that one never ends up in
/// a log.
// spec: MSHM#events
impl fmt::Debug for Ticket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ticket")
            .field("node", &self.node)
            .finish_non_exhaustive()
    }
}

/// Why text is not a ticket that can be redeemed here.
#[derive(Clone, Copy, Debug, Snafu, PartialEq, Eq)]
pub enum ParseTicketError {
    #[snafu(display("it does not begin as a ticket does"))]
    Prefix,
    #[snafu(display("it is cut short or altered"))]
    Contents,
    /// It is of a later form, or has something in it that this version can't
    /// read or doesn't know.
    // spec: MSHM#joining
    #[snafu(display("this server has to be upgraded before it can join by it"))]
    TooNew,
    #[snafu(display("it gives nowhere to reach the host that issued it"))]
    NowhereToGo,
}

// spec: MWIR#tickets
const PREFIX: &str = "seedling-ticket-1.";

/// What a ticket of any version begins with, ahead of its number and a full
/// stop.
const ANY_PREFIX: &str = "seedling-ticket-";

/// Whether this begins as a ticket of a later version does.
// spec: MSHM#joining
fn is_later(text: &str) -> bool {
    let number = text
        .strip_prefix(ANY_PREFIX)
        .and_then(|rest| rest.split_once('.'))
        .map(|(number, _)| number);
    number.is_some_and(|number| {
        number.bytes().all(|byte| byte.is_ascii_digit())
            && !number.starts_with('0')
            && number != "1"
            && !number.is_empty()
    })
}

// spec: MWIR#tickets
mod field {
    pub(super) const NODE: i64 = 1;
    pub(super) const ADDRESSES: i64 = 2;
    pub(super) const TOKEN: i64 = 3;
    pub(super) const SECRET: i64 = 4;
    pub(super) const NAMES: i64 = 5;
}

impl Ticket {
    /// The text to give an operator. It is a secret, so nothing but a person
    /// asking for it is to be shown it.
    // spec: MWIR#tickets
    pub fn to_text(&self) -> Zeroizing<String> {
        let map = Zeroizing::new(cbor::encode(|out| {
            out.map(5)?;
            out.i64(field::NODE)?.bytes(self.node.as_bytes())?;
            encode_addresses(out.i64(field::ADDRESSES)?, &self.addresses)?;
            out.i64(field::TOKEN)?.bytes(self.token.as_bytes())?;
            out.i64(field::SECRET)?.bytes(self.secret.as_bytes())?;
            encode_names(out.i64(field::NAMES)?, &self.names)
        }));
        let mut text = Zeroizing::new(PREFIX.to_owned());
        URL_SAFE_NO_PAD.encode_string(&*map, &mut text);
        text
    }

    /// Read the map that is inside the text.
    pub(crate) fn decode(map: &[u8]) -> Result<Self, ParseTicketError> {
        let fields = Fields::decode(map).map_err(|unread| match unread {
            Unread::Limited => ParseTicketError::TooNew,
            Unread::Undecodable => ParseTicketError::Contents,
        })?;
        let ticket = || {
            Ok::<_, crate::statement::Invalid>(Ticket {
                node: fields.node(field::NODE)?,
                addresses: fields
                    .addresses(field::ADDRESSES, usize::MAX)?
                    .into_iter()
                    .filter(|address| can_be_announced(address.ip()))
                    .collect(),
                names: fields.names(field::NAMES, usize::MAX)?,
                token: Token::from_bytes(fields.array(field::TOKEN)?),
                secret: StealthSecret::from_bytes(fields.array(field::SECRET)?),
            })
        };
        let ticket = ticket().ok().context(ContentsSnafu)?;
        if ticket.addresses.is_empty() && ticket.names.is_empty() {
            // spec: MSHM#joining
            let is_known = fields.can_read_every_address(field::ADDRESSES)
                && fields.can_read_every_name(field::NAMES);
            ensure!(is_known, TooNewSnafu);
            return NowhereToGoSnafu.fail();
        }
        Ok(ticket)
    }
}

impl FromStr for Ticket {
    type Err = ParseTicketError;

    // spec: MWIR#tickets
    fn from_str(text: &str) -> Result<Self, ParseTicketError> {
        let text = text.chars().filter(|c| !c.is_whitespace());
        let text = Zeroizing::new(text.collect::<String>());
        ensure!(!is_later(&text), TooNewSnafu);
        let encoded = text.strip_prefix(PREFIX).context(PrefixSnafu)?;
        let mut map = URL_SAFE_NO_PAD
            .decode(encoded)
            .ok()
            .context(ContentsSnafu)?;
        let read = Self::decode(&map);
        map.zeroize();
        read
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket() -> Ticket {
        Ticket {
            node: NodeId::from_bytes([1; 32]),
            addresses: vec!["192.0.2.1:6374".parse().unwrap()],
            names: vec![NamedPort {
                name: "central.example.org".parse().unwrap(),
                port: 6374,
            }],
            token: Token::from_bytes([0xab; 32]),
            secret: StealthSecret::from_bytes([0xab; 32]),
        }
    }

    fn text_of(map: &[u8]) -> String {
        format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(map))
    }

    // spec: MWIR#tickets
    #[test]
    fn a_ticket_reads_back_from_its_text_however_it_was_wrapped() {
        let text = ticket().to_text();
        assert!(text.starts_with("seedling-ticket-1."));
        assert_eq!(text.parse(), Ok(ticket()));
        let wrapped: Vec<_> = text
            .as_bytes()
            .chunks(40)
            .map(String::from_utf8_lossy)
            .collect();
        assert_eq!(
            format!("  {}\r\n", wrapped.join("\n\t ")).parse(),
            Ok(ticket())
        );
    }

    // The map is written out by hand from the table in the spec.
    // spec: MWIR#tickets
    #[test]
    fn a_ticket_is_in_the_form_the_spec_gives() {
        let mut map = vec![0xa5, 0x01, 0x58, 0x20];
        map.extend([1; 32]);
        map.extend([0x02, 0x81, 0x82, 0x44, 192, 0, 2, 1, 0x19, 0x18, 0xe6]);
        map.extend([0x03, 0x58, 0x20]);
        map.extend([0xab; 32]);
        map.extend([0x04, 0x58, 0x20]);
        map.extend([0xab; 32]);
        map.extend([0x05, 0x81, 0x82, 0x73]);
        map.extend(b"central.example.org");
        map.extend([0x19, 0x18, 0xe6]);
        assert_eq!(*ticket().to_text(), text_of(&map));
    }

    // spec: MWIR#tickets
    #[test]
    fn text_that_is_no_ticket_is_refused() {
        let text = ticket().to_text();
        for other in [
            "",
            "seedling-ticket-.AA",
            "seedling-ticket-01.AA",
            "hello",
            &text[1..],
        ] {
            assert_eq!(other.parse::<Ticket>(), Err(ParseTicketError::Prefix));
        }
        for later in ["seedling-ticket-2.AA", "seedling-ticket-10.not base64"] {
            assert_eq!(later.parse::<Ticket>(), Err(ParseTicketError::TooNew));
        }
        for cut in [&text[..text.len() - 5], PREFIX, &format!("{}!", *text)] {
            assert_eq!(cut.parse::<Ticket>(), Err(ParseTicketError::Contents));
        }
    }

    // spec: MWIR#tickets
    #[test]
    fn a_field_not_known_here_is_ignored_or_refused_by_its_sign() {
        let with = |key: i64| {
            let ticket = ticket();
            let map = cbor::encode(|out| {
                out.map(6)?;
                out.i64(1)?.bytes(ticket.node.as_bytes())?;
                encode_addresses(out.i64(2)?, &ticket.addresses)?;
                out.i64(3)?.bytes(ticket.token.as_bytes())?;
                out.i64(4)?.bytes(ticket.secret.as_bytes())?;
                encode_names(out.i64(5)?, &ticket.names)?;
                out.i64(key)?.bool(true)?;
                Ok(())
            });
            text_of(&map).parse::<Ticket>()
        };
        assert_eq!(with(6), Ok(ticket()));
        assert_eq!(with(-1), Err(ParseTicketError::TooNew));
    }

    // spec: MWIR#tickets
    #[test]
    fn a_ticket_that_leads_nowhere_is_refused() {
        let local = Ticket {
            addresses: vec!["127.0.0.1:6374".parse().unwrap()],
            names: vec![],
            ..ticket()
        };
        assert_eq!(
            local.to_text().parse::<Ticket>(),
            Err(ParseTicketError::NowhereToGo)
        );
    }

    // spec: MWIR#unknown-items
    // spec: MSHM#joining
    #[test]
    fn an_address_that_cannot_be_read_is_passed_over_where_there_is_another() {
        let with = |more: &[SocketAddr]| {
            let ticket = ticket();
            let map = cbor::encode(|out| {
                out.map(5)?;
                out.i64(1)?.bytes(ticket.node.as_bytes())?;
                out.i64(2)?.array(1 + more.len() as u64)?;
                out.array(3)?.bytes(&[192, 0, 2, 9])?.u16(6374)?.u8(1)?;
                for address in more {
                    let SocketAddr::V4(address) = address else {
                        unreachable!("only these are given here")
                    };
                    let octets = address.ip().octets();
                    out.array(2)?.bytes(&octets)?.u16(address.port())?;
                }
                out.i64(3)?.bytes(ticket.token.as_bytes())?;
                out.i64(4)?.bytes(ticket.secret.as_bytes())?;
                encode_names(out.i64(5)?, &[])
            });
            text_of(&map).parse::<Ticket>()
        };
        let good = ticket().addresses;
        assert_eq!(with(&good).unwrap().addresses, good);
        assert_eq!(with(&[]), Err(ParseTicketError::TooNew));
    }

    // spec: MWIR#unknown-items
    // spec: MSHM#joining
    #[test]
    fn a_ticket_with_only_names_that_cannot_be_read_is_too_new() {
        let with = |name: &dyn Fn(&mut cbor::Writer<'_>) -> cbor::Encoding| {
            let ticket = ticket();
            let map = cbor::encode(|out| {
                out.map(5)?;
                out.i64(1)?.bytes(ticket.node.as_bytes())?;
                encode_addresses(out.i64(2)?, &[])?;
                out.i64(3)?.bytes(ticket.token.as_bytes())?;
                out.i64(4)?.bytes(ticket.secret.as_bytes())?;
                name(out.i64(5)?.array(1)?)
            });
            text_of(&map).parse::<Ticket>()
        };
        let later = with(&|out| {
            let name = out.array(3)?.str("central.example.org")?;
            name.u16(6374)?.u8(1).map(drop)
        });
        assert_eq!(later, Err(ParseTicketError::TooNew));
        let no_name = with(&|out| out.array(2)?.str("not a name")?.u16(6374).map(drop));
        assert_eq!(no_name, Err(ParseTicketError::NowhereToGo));
    }

    // spec: MSHM#events
    #[test]
    fn a_ticket_stays_out_of_debug_output() {
        let shown = format!("{:?} {:?}", ticket(), ticket().token);
        assert!(!shown.contains("171"), "{shown}");
        assert!(!shown.contains("abab"), "{shown}");
        assert!(!shown.contains("192.0.2.1"), "{shown}");
    }
}
