//! What one report tick may spend on requests to Canopy.

/// The most hostnames one tick asks Canopy about.
///
/// Requests are made one after another so that a burst of them cannot be what
/// makes Canopy slow. A tick that reaches its fill leaves the rest to the next
/// one, which decides again from what is recorded.
// spec: TCAN#requests
// spec: CDNS#schedule
pub(crate) const MOST_ASKED_PER_TICK: usize = 8;

/// The longest a tick spends before it stops starting new requests.
///
/// The count alone does not bound the time: a request may take its whole
/// timeout, so eight of them could hold the reporting loop for that eight times
/// over. The loop's other work (the app statuses, the enrolment faults, the
/// certificate faults) waits behind it, so no request is started once this has
/// passed. One already in flight is let finish, since stopping it between
/// Canopy's answer and the recording of it could lose the order it opened, so a
/// tick holds the loop for at most this and one request's timeout.
const LONGEST_ASKING: std::time::Duration = std::time::Duration::from_secs(20);

/// What one tick may still spend on requests to Canopy.
///
/// One budget for the whole tick: the replacements for revoked certificates,
/// the ordinary asking and the name registrations draw on the same count and
/// the same clock, since any of them can be what holds the reporting loop.
/// What is left unasked is decided again on the next tick from what is
/// recorded.
pub(crate) struct Budget {
    started: std::time::Instant,
    pub(crate) asked: usize,
}

impl Budget {
    pub(crate) fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
            asked: 0,
        }
    }

    pub(crate) fn spent(&self) -> bool {
        self.asked >= MOST_ASKED_PER_TICK || self.started.elapsed() >= LONGEST_ASKING
    }
}
