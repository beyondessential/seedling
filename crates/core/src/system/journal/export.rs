//! The serialisation journal entries are staged in: every field of an entry,
//! one per line, as `NAME=value`, or as the name, a newline, the value's
//! length as a little-endian 64-bit integer, the value and a newline where the
//! value is not printable text on one line. An empty line ends an entry.

use winnow::{
    Parser,
    binary::{le_u64, length_take},
    combinator::{alt, repeat, terminated},
    token::{literal, take_till, take_while},
};

/// The field holding when the journal recorded an entry, in microseconds
/// since the Unix epoch.
pub const REALTIME_FIELD: &str = "__REALTIME_TIMESTAMP";

/// Append the field `name` with `value` to the entry being written to `out`.
pub fn write_field(out: &mut Vec<u8>, name: &[u8], value: &[u8]) {
    out.extend_from_slice(name);
    if is_text(value) {
        out.push(b'=');
        out.extend_from_slice(value);
    } else {
        out.push(b'\n');
        out.extend_from_slice(&(value.len() as u64).to_le_bytes());
        out.extend_from_slice(value);
    }
    out.push(b'\n');
}

/// End the entry being written to `out`.
pub fn end_entry(out: &mut Vec<u8>) {
    out.push(b'\n');
}

/// Whether `value` can be written as text: valid UTF-8 with no control
/// characters other than tab.
fn is_text(value: &[u8]) -> bool {
    std::str::from_utf8(value).is_ok_and(|s| !s.chars().any(|c| c.is_control() && c != '\t'))
}

/// Where one entry lies in a serialised file, and when the journal recorded
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntrySpan {
    /// The offset of the entry's first byte.
    pub start: usize,
    /// The offset just past the empty line that ends it.
    pub end: usize,
    /// When the journal recorded it, in microseconds since the Unix epoch.
    pub realtime_us: u64,
}

/// One field as read: its name and value.
type Field<'a> = (&'a [u8], &'a [u8]);

/// Read the entries `data` holds, in order, or say where it stops being the
/// serialisation. An entry without a recorded time is an error, as staged
/// entries always carry one.
pub fn entries(data: &[u8]) -> Result<Vec<EntrySpan>, String> {
    let mut input = data;
    let mut spans = Vec::new();
    while !input.is_empty() {
        let start = data.len() - input.len();
        let fields = entry
            .parse_next(&mut input)
            .map_err(|_| format!("not a journal export entry at byte {start}"))?;
        let realtime_us = fields
            .iter()
            .find(|(name, _)| *name == REALTIME_FIELD.as_bytes())
            .and_then(|(_, value)| std::str::from_utf8(value).ok())
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| {
                format!("the journal export entry at byte {start} has no recorded time")
            })?;
        spans.push(EntrySpan {
            start,
            end: data.len() - input.len(),
            realtime_us,
        });
    }
    Ok(spans)
}

/// When the journal recorded the first entry `data` begins with, or `None`
/// where `data` ends before that entry does.
pub fn first_recorded(data: &[u8]) -> Option<Result<u64, String>> {
    let mut input = data;
    let fields = entry.parse_next(&mut input).ok()?;
    Some(
        fields
            .iter()
            .find(|(name, _)| *name == REALTIME_FIELD.as_bytes())
            .and_then(|(_, value)| std::str::from_utf8(value).ok())
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| "the first journal export entry has no recorded time".to_owned()),
    )
}

fn entry<'a>(input: &mut &'a [u8]) -> winnow::Result<Vec<Field<'a>>> {
    terminated(repeat(1.., field), literal(b"\n")).parse_next(input)
}

fn field<'a>(input: &mut &'a [u8]) -> winnow::Result<Field<'a>> {
    let name = take_while(1.., |b: u8| b != b'=' && b != b'\n').parse_next(input)?;
    let value = alt((
        (b'=', take_till(0.., b'\n'), b'\n').map(|(_, value, _)| value),
        (b'\n', length_take(le_u64), b'\n').map(|(_, value, _)| value),
    ))
    .parse_next(input)?;
    Ok((name, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn serialise(entries: &[&[(&str, &[u8])]]) -> Vec<u8> {
        let mut out = Vec::new();
        for fields in entries {
            for (name, value) in *fields {
                write_field(&mut out, name.as_bytes(), value);
            }
            end_entry(&mut out);
        }
        out
    }

    // spec: LINUX#logs
    #[test]
    fn text_values_are_written_on_one_line() {
        let out = serialise(&[&[(REALTIME_FIELD, b"5"), ("MESSAGE", b"hello\tthere")]]);
        assert_eq!(out, b"__REALTIME_TIMESTAMP=5\nMESSAGE=hello\tthere\n\n");
    }

    // spec: LINUX#logs
    #[test]
    fn values_with_newlines_or_binary_are_length_prefixed() {
        let out = serialise(&[&[("MESSAGE", b"a\nb")]]);
        let mut expected = b"MESSAGE\n".to_vec();
        expected.extend_from_slice(&3u64.to_le_bytes());
        expected.extend_from_slice(b"a\nb\n\n");
        assert_eq!(out, expected);
        assert!(!is_text(&[0xff, 0xfe]));
        assert!(!is_text(b"bell\x07"));
    }

    // spec: BKP#journal-log-files
    #[test]
    fn entries_are_read_back_with_their_spans_and_times() {
        let out = serialise(&[
            &[(REALTIME_FIELD, b"10"), ("MESSAGE", b"one\n\ntwo")],
            &[("MESSAGE", b"three"), (REALTIME_FIELD, b"20")],
        ]);
        let spans = entries(&out).unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[0].end, spans[1].start);
        assert_eq!(spans[1].end, out.len());
        assert_eq!((spans[0].realtime_us, spans[1].realtime_us), (10, 20));
    }

    #[test]
    fn the_first_entry_is_read_from_the_start_alone() {
        let out = serialise(&[
            &[(REALTIME_FIELD, b"10"), ("MESSAGE", b"one")],
            &[(REALTIME_FIELD, b"20")],
        ]);
        assert_eq!(first_recorded(&out), Some(Ok(10)));
        assert_eq!(first_recorded(&out[..10]), None);
    }

    #[test]
    fn a_cut_entry_is_an_error() {
        let out = serialise(&[&[(REALTIME_FIELD, b"10"), ("MESSAGE", b"one")]]);
        assert!(entries(&out[..out.len() - 1]).is_err());
        assert!(entries(b"MESSAGE=no time\n\n").is_err());
        assert_eq!(entries(b"").unwrap(), Vec::new());
    }
}
