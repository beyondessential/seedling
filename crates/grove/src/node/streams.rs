//! What the two ends of a connection say on its streams.

use std::{collections::HashMap, io};

use noq::{RecvStream, VarInt};
use tokio::io::BufReader;
use tracing::{debug, warn};

use std::collections::BTreeSet;
use std::sync::Arc;

use super::{
    Inner,
    connection::{Connection, Reception},
};
use crate::{
    cbor,
    id::NodeId,
    key::{PublicKey, Usage},
    secret::SecretId,
    statement::{Signed, Statement, Unverified, decode_passed, encode_passed},
};

// spec: MWIR#streams
mod kind {
    pub(super) const COUNTER_REFUSAL: u64 = 1;
    pub(super) const STATEMENTS: u64 = 2;
    pub(super) const RETIRED_SECRETS: u64 = 3;
}

// spec: MWIR#counter-refusals
// spec: MWIR#retired-secrets
const MAX_MESSAGE: usize = 65_536;

// spec: MWIR#statement-streams
const MAX_PASSED: usize = 1_048_576;
const MAX_SIGNERS: usize = 10_000;

/// What a stream is refused with. The other end can make nothing of it.
const UNREAD: VarInt = VarInt::from_u32(0);

fn encode_kind(kind: u64) -> Vec<u8> {
    cbor::encode(|out| out.u64(kind).map(drop))
}

type Reader = BufReader<RecvStream>;

/// Read the kind that a stream begins with.
///
/// Reading by chunks from here on, and never with `noq`'s `read_to_end`: in
/// 1.7.0 that fails on a stream whose end an earlier read has reached.
// spec: MWIR#streams
async fn read_kind(stream: RecvStream) -> io::Result<(Option<u64>, Reader)> {
    let mut stream = BufReader::new(stream);
    let item = cbor::read_item(&mut stream, 9).await?;
    let kind = item
        .filter(|item| cbor::is_deterministic(item))
        .and_then(|item| minicbor::Decoder::new(&item).u64().ok());
    Ok((kind, stream))
}

fn refuse(stream: Reader) {
    let _ = stream.into_inner().stop(UNREAD);
}

/// Send a refusal, and wait until the other end has all of it.
// spec: MWIR#counter-refusals
pub(super) async fn send_refusal(quic: &noq::Connection, highest: &Statement) -> io::Result<()> {
    let mut stream = quic.open_uni().await?;
    stream
        .write_all(&encode_kind(kind::COUNTER_REFUSAL))
        .await?;
    stream.write_all(highest.encoded()).await?;
    let _ = stream.finish();
    stream.stopped().await.map_err(io::Error::other)?;
    Ok(())
}

/// The statement in a refusal, on a connection where nothing else is acted on.
pub(super) async fn receive_refusal(quic: &noq::Connection) -> Option<Vec<u8>> {
    let stream = quic.accept_uni().await.ok()?;
    match read_kind(stream).await.ok()? {
        (Some(kind::COUNTER_REFUSAL), mut stream) => {
            cbor::read_item(&mut stream, MAX_MESSAGE).await.ok()?
        }
        _ => None,
    }
}

// spec: MWIR#retired-secrets
fn encode_retired(retired: &BTreeSet<SecretId>) -> Vec<u8> {
    cbor::encode(|out| {
        out.array(retired.len() as u64)?;
        for id in retired {
            out.bytes(id.as_bytes())?;
        }
        Ok(())
    })
}

pub(crate) fn decode_retired(encoded: &[u8]) -> Option<Vec<SecretId>> {
    if !cbor::is_deterministic(encoded) {
        return None;
    }
    let mut decoder = minicbor::Decoder::new(encoded);
    let len = decoder.array().ok()??;
    (0..len)
        .map(|_| Some(SecretId::from_bytes(decoder.bytes().ok()?.try_into().ok()?)))
        .collect()
}

/// The signers that have appeared on a statement stream.
#[derive(Default)]
pub(crate) struct Signers(HashMap<NodeId, PublicKey>);

/// Why the rest of a statement stream is not read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Undecodable;

impl Signers {
    /// Read one array of the stream, which gives nothing where it holds a
    /// statement to disregard.
    // spec: MWIR#statement-streams
    pub(crate) fn read(&mut self, passed: &[u8]) -> Result<Option<Signed>, Undecodable> {
        let (key, statement) = decode_passed(passed).ok_or(Undecodable)?;
        let Ok(statement) = Unverified::decode(statement) else {
            return Ok(None);
        };
        let signer = statement.signer();
        if let Some(key) = key {
            match PublicKey::decode(Usage::Identity, key) {
                Ok(key) if key.node_id() == signer => {
                    self.0.insert(signer, key);
                }
                _ => return Ok(None),
            }
            if self.0.len() > MAX_SIGNERS {
                return Err(Undecodable);
            }
        }
        let Some(key) = self.0.get(&signer) else {
            return Ok(None);
        };
        Ok(statement.verify(key).ok().map(|statement| Signed {
            key: key.clone(),
            statement,
        }))
    }
}

impl Inner {
    /// Send what this node holds, and then what it comes to hold.
    // spec: MWIR#statement-streams
    pub(super) async fn send_statements(&self, connection: &Connection) {
        if let Err(error) = self.try_send_statements(connection).await {
            debug!(peer = %connection.peer(), "stopped passing on statements: {error}");
        }
    }

    async fn try_send_statements(&self, connection: &Connection) -> io::Result<()> {
        let mut stream = connection.quic().open_uni().await?;
        stream.write_all(&encode_kind(kind::STATEMENTS)).await?;

        let mut changes = self.revision.subscribe();
        let mut named = BTreeSet::new();
        let mut sent = 0;
        let mut told = BTreeSet::new();
        loop {
            changes.borrow_and_update();
            let (revision, passing, retired) = {
                let book = &self.changing.lock().unwrap().book;
                (
                    book.revision(),
                    book.passing_since(sent, connection.number()),
                    book.retired().clone(),
                )
            };
            for signed in passing {
                let first = named.insert(signed.statement.signer());
                let key = first.then_some(&signed.key);
                stream
                    .write_all(&encode_passed(key, &signed.statement))
                    .await?;
            }
            sent = revision;

            // spec: MWIR#retired-secrets
            let to_member = !connection.peer_type().signer;
            if retired != told && to_member && matches!(self.is_signer(), Ok(true)) {
                let mut stream = connection.quic().open_uni().await?;
                stream
                    .write_all(&encode_kind(kind::RETIRED_SECRETS))
                    .await?;
                stream.write_all(&encode_retired(&retired)).await?;
                let _ = stream.finish();
                told = retired;
            }

            if changes.changed().await.is_err() {
                return Ok(());
            }
        }
    }

    pub(super) async fn receive_streams(self: &Arc<Self>, connection: &Connection) {
        let mut streams = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                stream = connection.quic().accept_uni() => {
                    let Ok(stream) = stream else { break };
                    let inner = self.clone();
                    let connection = connection.clone();
                    streams.spawn(async move { inner.receive(&connection, stream).await });
                }
                // spec: MWIR#streams
                stream = connection.quic().accept_bi() => {
                    let Ok((mut send, mut receive)) = stream else { break };
                    let _ = send.reset(UNREAD);
                    let _ = receive.stop(UNREAD);
                }
                Some(_) = streams.join_next() => {}
            }
        }
    }

    async fn receive(self: Arc<Self>, connection: &Connection, stream: RecvStream) {
        let (kind, mut stream) = match read_kind(stream).await {
            Ok(begun) => begun,
            Err(error) => {
                debug!(peer = %connection.peer(), "a stream did not begin: {error}");
                return;
            }
        };
        match kind {
            Some(kind::COUNTER_REFUSAL) => {
                let refusal = cbor::read_item(&mut stream, MAX_MESSAGE).await;
                if let Ok(Some(statement)) = refusal
                    && self.hear_refusal(connection.local(), &statement).await
                {
                    connection.received(Reception::CounterRefused);
                    // The end that opened the connection opens it again.
                    if connection.quic().side().is_server() {
                        tokio::spawn(
                            self.clone()
                                .reconnect(connection.peer(), connection.remote_address()),
                        );
                    }
                }
                connection.close();
            }
            Some(kind::STATEMENTS) => {
                connection.received(Reception::Welcome);
                self.receive_statements(connection, stream).await;
            }
            Some(kind::RETIRED_SECRETS) => {
                match cbor::read_item(&mut stream, MAX_MESSAGE).await {
                    Ok(Some(listed)) => {
                        if let Some(listed) = decode_retired(&listed) {
                            self.hear_retired(connection.peer(), &listed);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        debug!(peer = %connection.peer(), "disregarded a list of retired secrets: {error}");
                    }
                }
                refuse(stream);
            }
            // spec: MWIR#streams
            _ => refuse(stream),
        }
    }

    // spec: MWIR#statement-streams
    async fn receive_statements(&self, connection: &Connection, mut stream: Reader) {
        let mut signers = Signers::default();
        loop {
            match cbor::read_item(&mut stream, MAX_PASSED).await {
                Ok(Some(passed)) => match signers.read(&passed) {
                    Ok(Some(signed)) => self.hear(signed, connection.number()),
                    Ok(None) => {}
                    Err(Undecodable) => {
                        warn!(peer = %connection.peer(), "refused the rest of a statement stream");
                        break;
                    }
                },
                Ok(None) => return,
                Err(error) => {
                    debug!(peer = %connection.peer(), "a statement stream ended: {error}");
                    break;
                }
            }
        }
        refuse(stream);
    }
}
