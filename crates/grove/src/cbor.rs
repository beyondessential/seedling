//! CBOR in its deterministic encoding, the only one the mesh writes or takes.

use std::io;

use minicbor::{Decoder, Encoder};
use tokio::io::{AsyncRead, AsyncReadExt};
use winnow::{
    Parser, Result,
    binary::{be_u8, be_u16, be_u32, be_u64},
    combinator::fail,
    error::ContextError,
    token::take,
};

/// How many arrays, maps and tags can be within one another.
// spec: MWIR#signed-statements
const MAX_DEPTH: usize = 16;

mod major {
    pub(super) const BYTES: u8 = 2;
    pub(super) const TEXT: u8 = 3;
    pub(super) const ARRAY: u8 = 4;
    pub(super) const MAP: u8 = 5;
    pub(super) const TAG: u8 = 6;
    pub(super) const SIMPLE: u8 = 7;
}

/// What begins every item: its major type and the number that goes with it.
struct Head {
    major: u8,
    /// How the number is written: itself when under 24, and otherwise 24 to 27
    /// for one, two, four or eight bytes after the first.
    form: u8,
    argument: u64,
}

fn head(input: &mut &[u8]) -> Result<Head> {
    let first = be_u8(input)?;
    let form = first & 0x1f;
    let argument = match form {
        0..24 => u64::from(form),
        24 => be_u8(input)?.into(),
        25 => be_u16(input)?.into(),
        26 => be_u32(input)?.into(),
        27 => be_u64(input)?,
        _ => return fail(input),
    };
    Ok(Head {
        major: first >> 5,
        form,
        argument,
    })
}

impl Head {
    /// Whether the number is in the fewest bytes that hold it.
    fn is_shortest(&self) -> bool {
        let least = match self.form {
            24 => 24,
            25 => 1 << 8,
            26 => 1 << 16,
            27 => 1 << 32,
            _ => 0,
        };
        match (self.major, self.form) {
            // A simple value under 32 has no two-byte form.
            (major::SIMPLE, 24) => self.argument >= 32,
            (major::SIMPLE, 25) => true,
            (major::SIMPLE, 26) => !fits_half(f32::from_bits(self.argument as u32)),
            (major::SIMPLE, 27) => {
                let value = f64::from_bits(self.argument);
                f64::from(value as f32).to_bits() != value.to_bits()
            }
            _ => self.argument >= least,
        }
    }
}

/// Whether half precision holds `value` with no bit lost.
fn fits_half(value: f32) -> bool {
    let bits = value.to_bits();
    let fraction = bits & 0x007f_ffff;
    match (bits >> 23 & 0xff) as i32 - 127 {
        -127 => fraction == 0,
        exponent @ -24..=-15 => fraction.trailing_zeros() as i32 >= -1 - exponent,
        -14..=15 | 128 => fraction & 0x1fff == 0,
        _ => false,
    }
}

fn checked_item(depth: usize) -> impl FnMut(&mut &[u8]) -> Result<()> {
    move |input| {
        let head = head.verify(Head::is_shortest).parse_next(input)?;
        let len = usize::try_from(head.argument).unwrap_or(usize::MAX);
        let nested = depth.checked_sub(1);
        match (head.major, nested) {
            (major::BYTES, _) => take(len).void().parse_next(input),
            (major::TEXT, _) => take(len)
                .verify(|text: &[u8]| std::str::from_utf8(text).is_ok())
                .void()
                .parse_next(input),
            (major::ARRAY, Some(nested)) => {
                for _ in 0..len {
                    checked_item(nested)(input)?;
                }
                Ok(())
            }
            (major::MAP, Some(nested)) => {
                let mut last: &[u8] = &[];
                for _ in 0..len {
                    let key = checked_item(nested).take().parse_next(input)?;
                    if key <= last {
                        return fail(input);
                    }
                    last = key;
                    checked_item(nested)(input)?;
                }
                Ok(())
            }
            (major::TAG, Some(nested)) => checked_item(nested)(input),
            (major::ARRAY | major::MAP | major::TAG, None) => fail(input),
            _ => Ok(()),
        }
    }
}

/// Whether `bytes` are one item in deterministic encoding, with nothing after.
pub(crate) fn is_deterministic(bytes: &[u8]) -> bool {
    checked_item(MAX_DEPTH).parse(bytes).is_ok()
}

/// Begin to read an array that is all of `encoded`, and say how many items it
/// has. Nothing where that isn't one in deterministic encoding.
pub(crate) fn array(encoded: &[u8]) -> Option<(Decoder<'_>, u64)> {
    let mut decoder = Decoder::new(encoded);
    let len = decoder.array().ok()??;
    is_deterministic(encoded).then_some((decoder, len))
}

/// The items of an array that is all of `encoded`, each still encoded. Nothing
/// where that isn't one in deterministic encoding.
pub(crate) fn items(encoded: &[u8]) -> Option<Vec<&[u8]>> {
    let (mut decoder, len) = array(encoded)?;
    (0..len).map(|_| raw(&mut decoder)).collect()
}

/// The bytes of the item that `decoder` is at.
pub(crate) fn raw<'a>(decoder: &mut Decoder<'a>) -> Option<&'a [u8]> {
    let start = decoder.position();
    decoder.skip().ok()?;
    decoder.input().get(start..decoder.position())
}

pub(crate) type Writer<'a> = Encoder<&'a mut Vec<u8>>;
pub(crate) type Encoding = Result<(), minicbor::encode::Error<std::convert::Infallible>>;

pub(crate) fn encode(write: impl FnOnce(&mut Writer<'_>) -> Encoding) -> Vec<u8> {
    let mut bytes = Vec::new();
    write(&mut Encoder::new(&mut bytes)).expect("writing to memory cannot fail");
    bytes
}

/// Read the next item of a stream, of up to `limit` bytes, or nothing where the
/// stream ends before one begins. Its encoding is not checked.
pub(crate) async fn read_item(
    stream: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> io::Result<Option<Vec<u8>>> {
    let refused = |what| io::Error::new(io::ErrorKind::InvalidData, what);

    let mut item = Vec::new();
    let mut expected: u64 = 1;
    while expected > 0 {
        expected -= 1;
        let start = item.len();
        match stream.read_u8().await {
            Ok(first) => item.push(first),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof && item.is_empty() => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
        let more = match item[start] & 0x1f {
            form @ 24..=27 => 1 << (form - 24),
            _ => 0,
        };
        item.resize(start + 1 + more, 0);
        stream.read_exact(&mut item[start + 1..]).await?;
        let head = head
            .parse(&item[start..])
            .map_err(|_: winnow::error::ParseError<_, ContextError>| refused("not CBOR"))?;

        let left = (limit as u64)
            .checked_sub(item.len() as u64)
            .ok_or_else(|| refused("too long"))?;
        let items = match head.major {
            major::BYTES | major::TEXT => {
                if head.argument > left {
                    return Err(refused("too long"));
                }
                let start = item.len();
                item.resize(start + head.argument as usize, 0);
                stream.read_exact(&mut item[start..]).await?;
                0
            }
            major::ARRAY => head.argument,
            major::MAP => head.argument.saturating_mul(2),
            major::TAG => 1,
            _ => 0,
        };
        // Each item still to come takes a byte at least.
        expected = expected.saturating_add(items);
        if expected > limit as u64 - item.len() as u64 {
            return Err(refused("too long"));
        }
    }
    Ok(Some(item))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        hex::decode(text).unwrap()
    }

    // The first of these are from RFC 8949 appendix A.
    // spec: MWIR#signed-statements
    #[test]
    fn deterministic_encoding_is_taken() {
        for text in [
            "00",
            "17",
            "1818",
            "1903e8",
            "1a000f4240",
            "1b000000e8d4a51000",
            "1bffffffffffffffff",
            "20",
            "3903e7",
            "f90000",
            "f98000",
            "f93c00",
            "fb3ff199999999999a",
            "f97bff",
            "fa47c35000",
            "fa7f7fffff",
            "fb7e37e43c8800759c",
            "f90001",
            "f90400",
            "f9c400",
            "f97c00",
            "f97e00",
            "f4",
            "f5",
            "f6",
            "f7",
            "f0",
            "f8ff",
            "c11a514b67b0",
            "40",
            "4401020304",
            "60",
            "62c3bc",
            "80",
            "83010203",
            "a0",
            "a201020304",
            "a26161016162820203",
            "a3010120022103",
        ] {
            assert!(is_deterministic(&hex(text)), "{text}");
        }
    }

    // spec: MWIR#signed-statements
    #[test]
    fn any_other_encoding_is_refused() {
        for (text, why) in [
            ("", "nothing"),
            ("0000", "more after the end"),
            ("1817", "a longer number than needed"),
            ("1900ff", "a longer number than needed"),
            ("1a0000ffff", "a longer number than needed"),
            ("1b00000000ffffffff", "a longer number than needed"),
            ("5801ff", "a longer length than needed"),
            ("5fff", "an indefinite length"),
            ("9fff", "an indefinite length"),
            ("bfff", "an indefinite length"),
            ("1c", "a reserved form"),
            ("ff", "a break by itself"),
            ("4201", "cut short"),
            ("8201", "cut short"),
            ("61ff", "text that isn't UTF-8"),
            ("a202000100", "keys out of order"),
            ("a201000100", "a key twice"),
            ("f818", "a simple value in the wrong form"),
            ("fa3fc00000", "a float that half precision holds"),
            ("fa33800000", "a float that half precision holds"),
            ("fa7fc00000", "a float that half precision holds"),
            ("fb3ff8000000000000", "a float that single precision holds"),
            ("9bffffffffffffffff", "more items than there are bytes"),
        ] {
            assert!(!is_deterministic(&hex(text)), "{text}: {why}");
        }
    }

    // spec: MWIR#signed-statements
    #[test]
    fn nesting_has_a_limit() {
        let nested = |depth| [vec![0x81; depth], vec![0]].concat();
        assert!(is_deterministic(&nested(MAX_DEPTH)));
        assert!(!is_deterministic(&nested(MAX_DEPTH + 1)));
        assert!(!is_deterministic(&nested(1_000_000)));
    }

    #[tokio::test]
    async fn items_are_read_from_a_stream_one_at_a_time() {
        let items = [
            "83010203",
            "a201820304056161",
            "c105",
            "f6",
            "4401020304",
            "1903e8",
        ];
        let bytes = hex(&items.concat());
        let mut stream = &bytes[..];
        for item in items {
            let read = read_item(&mut stream, 100).await.unwrap().unwrap();
            assert_eq!(hex::encode(read), item);
        }
        assert!(read_item(&mut stream, 100).await.unwrap().is_none());
    }

    // spec: MWIR#statement-streams
    #[tokio::test]
    async fn an_item_that_is_too_long_or_cut_short_is_refused() {
        for (text, limit) in [
            ("4401020304", 4),
            ("83010203", 3),
            ("5bffffffffffffffff", 100),
            ("9bffffffffffffffff", 100),
            ("bbffffffffffffffff", 100),
            ("1903e8", 2),
            ("44010203", 100),
            ("8301", 100),
            ("19", 100),
            ("9fff", 100),
        ] {
            assert!(
                read_item(&mut &hex(text)[..], limit).await.is_err(),
                "{text}"
            );
        }
        assert!(read_item(&mut &hex("4401020304")[..], 5).await.is_ok());
    }
}
