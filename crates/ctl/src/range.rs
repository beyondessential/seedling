//! A range of time, given as a duration back from now or as its two ends.

use std::str::FromStr;

use jiff::{SignedDuration, Span, SpanRelativeTo, Timestamp};

/// Where a range starts and ends, the end being open where it was not given.
pub(super) type Range = (Timestamp, Option<Timestamp>);

pub(super) fn duration(text: &str) -> Result<SignedDuration, String> {
    let span = Span::from_str(text).map_err(|e| format!("{text:?} is not a duration: {e}"))?;
    span.to_duration(SpanRelativeTo::days_are_24_hours())
        .map_err(|e| format!("{text:?} is not a duration: {e}"))
}

fn timestamp(text: &str) -> Result<Timestamp, String> {
    Timestamp::from_str(text).map_err(|e| format!("{text:?} is not an RFC 3339 timestamp: {e}"))
}

/// The range `--since`, or `--from` and `--to`, give, if any of them was.
// spec: CLI#metrics
pub(super) fn range(
    since: Option<&str>,
    from: Option<&str>,
    to: Option<&str>,
    now: Timestamp,
) -> Result<Option<Range>, String> {
    match (since, from, to) {
        (Some(_), Some(_), _) => Err("pass either --since or --from, not both".to_owned()),
        (Some(_), None, Some(_)) => Err("--to goes with --from, not --since".to_owned()),
        (Some(since), None, None) => {
            let from = now
                .checked_sub(duration(since)?)
                .map_err(|e| format!("the range reaches too far back: {e}"))?;
            Ok(Some((from, Some(now))))
        }
        (None, Some(from), to) => Ok(Some((timestamp(from)?, to.map(timestamp).transpose()?))),
        (None, None, Some(_)) => Err("--to goes with --from".to_owned()),
        (None, None, None) => Ok(None),
    }
}
