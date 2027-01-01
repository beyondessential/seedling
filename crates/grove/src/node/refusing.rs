//! What a stream is refused with, and what its other end makes of that.

use std::{
    io,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use noq::{ReadError, RecvStream, SendStream, VarInt, WriteError};
use tokio::time::{Instant, sleep_until};

use super::{
    Connection,
    streams::{encode_kind, kind},
};

/// Why a stream is refused or reset.
// spec: MWIR#streams
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    Other,
    /// It is of a kind not known here.
    UnknownKind,
    /// What came on it can't be decoded, or lacks something it has to have.
    Undecodable,
}

impl Why {
    pub(super) const fn code(self) -> VarInt {
        VarInt::from_u32(match self {
            Self::Other => 0,
            Self::UnknownKind => 1,
            Self::Undecodable => 2,
        })
    }

    /// Why a stream that began with this is not acted on.
    pub(super) fn for_kind(begun: Option<u64>) -> Self {
        match begun {
            Some(kind) if kind::ALL.contains(&kind) => Self::Other,
            Some(_) => Self::UnknownKind,
            None => Self::Undecodable,
        }
    }

    /// Why one that reading failed on is refused.
    pub(super) fn of(error: &io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => Self::Undecodable,
            _ => Self::Other,
        }
    }
}

/// The code that the other end refused or reset a stream with, where that is
/// what an error comes of.
fn refused_with(error: &io::Error) -> Option<VarInt> {
    let source = error.get_ref()?;
    if let Some(WriteError::Stopped(code)) = source.downcast_ref() {
        return Some(*code);
    }
    match source.downcast_ref() {
        Some(ReadError::Reset(code)) => Some(*code),
        _ => None,
    }
}

pub(super) fn is_refusal(error: &io::Error) -> bool {
    refused_with(error).is_some()
}

/// The kinds of stream that the other end of a connection doesn't know.
#[derive(Default)]
pub(super) struct UnknownKinds(AtomicU64);

impl UnknownKinds {
    fn note(&self, kind: u64, code: VarInt) {
        if code == Why::UnknownKind.code() {
            self.0.fetch_or(1 << kind, Ordering::Relaxed);
        }
    }

    fn has(&self, kind: u64) -> bool {
        self.0.load(Ordering::Relaxed) & (1 << kind) != 0
    }
}

impl Connection {
    /// Open a stream of one direction, and begin it with its kind.
    // spec: MWIR#streams
    pub(super) async fn open(&self, kind: u64) -> io::Result<SendStream> {
        self.knows(kind)?;
        let mut stream = self.quic().open_uni().await?;
        self.watch(kind, &stream);
        stream.write_all(&encode_kind(kind)).await?;
        Ok(stream)
    }

    /// Open a stream of both directions, for the kind to be the first thing
    /// written to it.
    // spec: MWIR#streams
    pub(super) async fn open_two_way(&self, kind: u64) -> io::Result<(SendStream, RecvStream)> {
        self.knows(kind)?;
        let (send, receive) = self.quic().open_bi().await?;
        self.watch(kind, &send);
        Ok((send, receive))
    }

    fn knows(&self, kind: u64) -> io::Result<()> {
        match self.unknown_kinds().has(kind) {
            true => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the other end knows no stream of this kind",
            )),
            false => Ok(()),
        }
    }

    fn watch(&self, kind: u64, stream: &SendStream) {
        let (stopped, connection) = (stream.stopped(), self.downgrade());
        tokio::spawn(async move {
            if let Ok(Some(code)) = stopped.await
                && let Some(connection) = connection.upgrade()
            {
                connection.unknown_kinds().note(kind, code);
            }
        });
    }

    /// Learn from a stream having failed once all that it was to say had been
    /// received.
    // spec: MWIR#streams
    pub(super) fn note_refusal(&self, kind: u64, error: &io::Error) {
        if let Some(code) = refused_with(error) {
            self.unknown_kinds().note(kind, code);
        }
    }
}

/// The wait before a stream that was refused is followed by another.
// spec: MWIR#streams
pub(super) struct Again {
    wait: Duration,
    opened: Instant,
    until: Option<Instant>,
}

impl Again {
    const FIRST: Duration = Duration::from_secs(1);
    const LONGEST: Duration = Duration::from_secs(60);

    pub(super) fn new() -> Self {
        Self {
            wait: Self::FIRST,
            opened: Instant::now(),
            until: None,
        }
    }

    pub(super) fn opened(&mut self) {
        self.opened = Instant::now();
        self.until = None;
    }

    /// A refusal long after the stream was opened is the first of a run, and
    /// waits no longer than any first one.
    pub(super) fn refused(&mut self) {
        if self.opened.elapsed() > Self::LONGEST {
            self.wait = Self::FIRST;
        }
        self.until = Some(Instant::now() + self.wait);
        self.wait = Self::LONGEST.min(self.wait * 2);
    }

    /// Wait until another can be opened, which is at once where none has been
    /// refused since the last.
    pub(super) async fn wait(&self) {
        if let Some(until) = self.until {
            sleep_until(until).await;
        }
    }
}
