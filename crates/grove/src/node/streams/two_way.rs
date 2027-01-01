//! A stream that both ends of a connection say something on.

use std::io;

use futures_util::FutureExt;
use noq::{SendStream, VarInt, WriteError};
use tokio::io::BufReader;

use super::{Connection, Reader, Why, encode_kind};
use crate::cbor;

/// A stream of both directions, each of them reset when this is dropped before
/// it has finished.
pub(in crate::node) struct TwoWay {
    pub(in crate::node) send: SendStream,
    pub(in crate::node) receive: Reader,
    /// What this end opened it on, and its kind. Nothing where the other end
    /// opened it.
    opened: Option<(Connection, u64)>,
}

impl TwoWay {
    /// Open one, and begin it with its kind.
    // spec: MWIR#streams
    pub(in crate::node) async fn open(connection: &Connection, kind: u64) -> io::Result<Self> {
        connection.knows(kind)?;
        let (send, receive) = connection.quic().open_bi().await?;
        let mut stream = Self {
            send,
            receive: BufReader::new(receive),
            opened: Some((connection.clone(), kind)),
        };
        stream.write(&encode_kind(kind)).await?;
        Ok(stream)
    }

    /// One that the other end opened, from after its kind.
    pub(in crate::node) fn accepted(send: SendStream, receive: Reader) -> Self {
        Self {
            send,
            receive,
            opened: None,
        }
    }

    // spec: MWIR#udp-connections
    // spec: MWIR#paths-through-relays
    pub(in crate::node) fn number(&self) -> u64 {
        VarInt::from(self.send.id()).into_inner()
    }

    pub(in crate::node) async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.send.write_all(bytes).await?;
        Ok(())
    }

    /// Read the next item, resetting both directions where there can be none.
    pub(in crate::node) async fn item(&mut self, limit: usize) -> io::Result<Option<Vec<u8>>> {
        let item = next_item(&mut self.receive, limit).await;
        item.inspect_err(|error| self.cut_as(Why::of(error)))
    }

    /// Finish sending, and wait for the other end to have it all.
    pub(in crate::node) async fn finish(&mut self) -> io::Result<()> {
        let finished = finish(&mut self.send).await;
        if let Err(WriteError::Stopped(code)) = finished {
            self.note(code);
        }
        Ok(finished?)
    }

    /// Reset both directions, where this is why. Only the first to do so says
    /// anything to the other end.
    // spec: MWIR#streams
    pub(in crate::node) fn cut_as(&mut self, why: Why) {
        if let Some(code) = self.refused_with() {
            self.note(code);
        }
        let _ = self.send.reset(why.code());
        let _ = self.receive.get_mut().stop(why.code());
    }

    /// What the other end has refused or reset either direction with so far,
    /// which can no longer be learnt once this end has reset both.
    ///
    /// A write of nothing says so at once. In `noq` 1.7.0, waiting on `stopped`
    /// never ends for a stream that is reset at this end, and each call of it
    /// for one leaves a little behind until the connection closes.
    fn refused_with(&mut self) -> Option<VarInt> {
        if let Some(Err(WriteError::Stopped(code))) = self.send.write(&[]).now_or_never() {
            return Some(code);
        }
        let reset = self.receive.get_mut().received_reset().now_or_never();
        reset?.ok()?
    }

    // spec: MWIR#streams
    fn note(&self, code: VarInt) {
        if let Some((connection, kind)) = &self.opened {
            connection.unknown_kinds().note(*kind, code);
        }
    }
}

impl Drop for TwoWay {
    fn drop(&mut self) {
        // This does nothing to a direction that is done with.
        self.cut_as(Why::Other);
    }
}

/// Read the next item of a stream that has nothing but items in deterministic
/// encoding.
pub(in crate::node) async fn next_item(
    receive: &mut Reader,
    limit: usize,
) -> io::Result<Option<Vec<u8>>> {
    let item = cbor::read_item(receive, limit).await?;
    match item.as_deref().is_none_or(cbor::is_deterministic) {
        true => Ok(item),
        false => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// Finish sending, and wait for the other end to have it all.
pub(in crate::node) async fn finish(send: &mut SendStream) -> Result<(), WriteError> {
    let _ = send.finish();
    match send.stopped().await? {
        None => Ok(()),
        Some(code) => Err(WriteError::Stopped(code)),
    }
}
