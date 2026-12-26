//! What nodes, statements, invites and stealth secrets are named by.

use std::{fmt, str::FromStr};

use snafu::Snafu;

/// Text that is not an ID in the one form an ID is written in.
#[derive(Debug, Snafu, PartialEq, Eq)]
#[snafu(display("not {digits} lowercase hexadecimal digits"))]
pub struct ParseIdError {
    digits: usize,
}

macro_rules! id {
    ($(#[$doc:meta])* $name:ident, $len:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name([u8; $len]);

        impl $name {
            pub const LEN: usize = $len;

            pub const fn from_bytes(bytes: [u8; $len]) -> Self {
                Self(bytes)
            }

            pub const fn as_bytes(&self) -> &[u8; $len] {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({self})", stringify!($name))
            }
        }

        impl FromStr for $name {
            type Err = ParseIdError;

            fn from_str(text: &str) -> Result<Self, ParseIdError> {
                parse_hex(text).map(Self)
            }
        }
    };
}

// spec: MWIR#keys-and-identifiers
id!(
    /// Which node a node is: the SHA-256 digest of its public identity key.
    NodeId,
    32
);

// spec: MWIR#keys-and-identifiers
id!(
    /// Which signed statement a statement is: the SHA-256 digest of its body.
    StatementId,
    32
);

// spec: MSHM#listing-invites
id!(
    /// Names an invite, and tells nothing of what is in it.
    InviteId,
    16
);

// spec: MWIR#keys-and-identifiers
id!(
    /// Names a stealth secret without disclosing it.
    SecretId,
    16
);

impl StatementId {
    /// As much of the ID as two nodes name a statement by when they compare
    /// what they hold.
    // spec: MWIR#held-statements
    pub(crate) fn prefix(&self) -> [u8; 16] {
        *self
            .0
            .first_chunk()
            .expect("an ID is longer than its prefix")
    }
}

fn parse_hex<const N: usize>(text: &str) -> Result<[u8; N], ParseIdError> {
    let error = ParseIdError { digits: N * 2 };
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    if text.len() != N * 2 {
        return Err(error);
    }
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
        let (Some(high), Some(low)) = (digit(pair[0]), digit(pair[1])) else {
            return Err(error);
        };
        *byte = high << 4 | low;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: MWIR#keys-and-identifiers
    #[test]
    fn an_id_reads_back_from_its_text() {
        let id = InviteId::from_bytes(
            *b"\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\xab\xcd\xef\xfe\xdc\xba",
        );
        assert_eq!(id.to_string(), "00010203040506070809abcdeffedcba");
        assert_eq!(id.to_string().parse(), Ok(id));
    }

    // spec: MWIR#keys-and-identifiers
    #[test]
    fn text_in_any_other_form_is_refused() {
        for text in [
            "",
            "00010203040506070809abcdeffedcb",
            "00010203040506070809abcdeffedcba0",
            "00010203040506070809ABCDEFFEDCBA",
            "00010203040506070809abcdeffedcbg",
            "00010203040506070809abcdeffedc\u{e9}",
        ] {
            assert!(text.parse::<InviteId>().is_err(), "{text}");
        }
    }
}
