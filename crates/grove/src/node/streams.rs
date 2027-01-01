//! What the two ends of a connection say on its streams.

use std::{
    collections::{BTreeSet, HashMap},
    io,
    sync::Arc,
    time::Duration,
};

use noq::{RecvStream, SendStream, WriteError};
use tokio::{
    io::BufReader,
    sync::{Semaphore, SemaphorePermit, mpsc},
    time::{Instant, timeout, timeout_at},
};
use tracing::{debug, error, warn};

use super::{
    End, Inner,
    connection::{Connection, Reception},
    held::{
        Asks, Buckets, Holdings, Named, Summary, decode_buckets, decode_named, encode_buckets,
        is_lacking,
    },
    refusing::{Again, Why, is_refusal},
    services::{self, LARGE_PACKETS},
};
use crate::{
    book::{Set, ToPass},
    cbor,
    id::NodeId,
    key::{SignerKey, node_id_of},
    secret::SecretId,
    statement::{Signed, Statement, Unverified, decode_streamed, encode_passed},
    transport::Closing,
};

mod two_way;

pub(super) use self::two_way::{TwoWay, finish, next_item};

// spec: MWIR#streams
pub(super) mod kind {
    pub(in super::super) const COUNTER_REFUSAL: u64 = 1;
    pub(in super::super) const STATEMENTS: u64 = 2;
    pub(super) const RETIRED_SECRETS: u64 = 3;
    pub(in super::super) const HELD_STATEMENTS: u64 = 4;
    pub(in super::super) const ADMISSION: u64 = 5;
    pub(in super::super) const TCP: u64 = 6;
    pub(in super::super) const UDP: u64 = 7;
    pub(in super::super) const LARGE_PACKET: u64 = 8;
    pub(in super::super) const SERVICE_QUERY: u64 = 9;
    pub(in super::super) const PATH: u64 = 10;
    pub(in super::super) const ROUTES: u64 = 11;
    pub(in super::super) const ALL: std::ops::RangeInclusive<u64> = COUNTER_REFUSAL..=ROUTES;
}

// spec: MWIR#counter-refusals
// spec: MWIR#retired-secrets
const MAX_MESSAGE: usize = 65_536;

// spec: MWIR#statement-streams
const MAX_PASSED: usize = 1_048_576;
const MAX_SIGNERS: usize = 10_000;

/// How many signers to name on one stream before going on in another.
// spec: MWIR#statement-streams
const SIGNERS_NAMED: usize = if cfg!(test) { 12 } else { MAX_SIGNERS };

// spec: MWIR#what-is-sent
const MAX_COMPARED: usize = 16_777_216;

/// How long a summary is at the most. One of this version is never over 8,203
/// bytes, and a later one can say more.
// spec: MWIR#what-is-sent
const MAX_SUMMARY: usize = 65_536;

/// How many streams of one kind of the node's own to read at once on each
/// connection. The formats have a use for two or three of any, and the rest wait
/// for one of these to end.
const READ_AT_ONCE: usize = 4;

/// How long to wait for the other end to say what it holds, before sending it
/// everything.
// spec: MWIR#statement-streams
const COMPARING_LIMIT: Duration = Duration::from_secs(30);

/// How long to wait for the other end to have received something.
// spec: MWIR#untrusted-nodes
// spec: MSHM#leaving
const RECEIVING_LIMIT: Duration = Duration::from_secs(30);

/// How long the other end gets to read something that has reached it. That it
/// has arrived says nothing of whether the other node has read it, and the
/// closing of the connection can take from it what it has not.
// spec: MWIR#closing-connections
const READING_LIMIT: Duration = Duration::from_secs(1);

/// How many statements to take in together, so that they cost one write to disk
/// between them.
const BATCH: usize = 256;

/// How many statements to read from storage together, to be sent.
pub(super) const READ_TOGETHER: usize = 32;

/// How long to wait before trying again to read statements from storage,
/// doubling with each failure up to the longest.
const READ_AGAIN: Duration = Duration::from_secs(1);
const READ_AGAIN_AT_MOST: Duration = Duration::from_secs(5 * 60);

pub(super) fn encode_kind(kind: u64) -> Vec<u8> {
    cbor::encode(|out| out.u64(kind).map(drop))
}

/// Open a stream of one direction on a connection that is not in use yet, and
/// begin it with its kind.
// spec: MWIR#streams
pub(super) async fn open(quic: &noq::Connection, kind: u64) -> io::Result<SendStream> {
    let mut stream = quic.open_uni().await?;
    stream.write_all(&encode_kind(kind)).await?;
    Ok(stream)
}

pub(super) type Reader = BufReader<RecvStream>;

/// Read the kind that a stream begins with, refusing one where that fails.
///
/// Reading by chunks from here on, and never with `noq`'s `read_to_end`: in
/// 1.7.0 that fails on a stream whose end an earlier read has reached.
// spec: MWIR#streams
pub(super) async fn read_kind(stream: RecvStream) -> io::Result<(Option<u64>, Reader)> {
    let mut stream = BufReader::new(stream);
    let item = match cbor::read_item(&mut stream, 9).await {
        Ok(item) => item,
        Err(error) => {
            refuse(stream, Why::of(&error));
            return Err(error);
        }
    };
    let kind = item
        .filter(|item| cbor::is_deterministic(item))
        .and_then(|item| minicbor::Decoder::new(&item).u64().ok());
    Ok((kind, stream))
}

/// [Read the kind](read_kind) of a stream of both directions, refusing the two
/// of them where that fails.
// spec: MWIR#streams
async fn read_two_way_kind(
    send: &mut SendStream,
    receive: RecvStream,
) -> io::Result<(Option<u64>, Reader)> {
    read_kind(receive).await.inspect_err(|error| {
        let _ = send.reset(Why::of(error).code());
    })
}

pub(super) fn refuse(stream: Reader, why: Why) {
    let _ = stream.into_inner().stop(why.code());
}

/// Wait for the other end to have read what has reached it, as far as can be
/// told. One that acts on it by closing the connection is waited for no longer.
// spec: MWIR#closing-connections
async fn until_read(quic: &noq::Connection) {
    let _ = timeout(READING_LIMIT, quic.closed()).await;
}

/// Send a refusal, and wait until the other end has had time to read it.
// spec: MWIR#counter-refusals
pub(super) async fn send_refusal(quic: &noq::Connection, highest: &Statement) -> io::Result<()> {
    let mut stream = open(quic, kind::COUNTER_REFUSAL).await?;
    stream.write_all(highest.encoded()).await?;
    let _ = stream.finish();
    stream.stopped().await.map_err(io::Error::other)?;
    until_read(quic).await;
    Ok(())
}

/// The statement in a refusal, on a connection where no other stream of one
/// direction is acted on. This never ends where there is none.
pub(super) async fn receive_refusal(quic: &noq::Connection) -> Vec<u8> {
    while let Ok(stream) = quic.accept_uni().await {
        match read_kind(stream).await {
            Ok((Some(kind::COUNTER_REFUSAL), mut stream)) => {
                match cbor::read_item(&mut stream, MAX_MESSAGE).await {
                    Ok(Some(statement)) => return statement,
                    Ok(None) => refuse(stream, Why::Undecodable),
                    Err(error) => refuse(stream, Why::of(&error)),
                }
            }
            Ok((kind, stream)) => refuse(stream, Why::for_kind(kind)),
            Err(error) => debug!("a stream did not begin: {error}"),
        }
    }
    std::future::pending().await
}

// spec: MWIR#admission
pub(super) async fn open_admission(quic: &noq::Connection) -> io::Result<(Passed, Reader)> {
    let (mut send, receive) = quic.open_bi().await?;
    send.write_all(&encode_kind(kind::ADMISSION)).await?;
    Ok((Passed::on(send), BufReader::new(receive)))
}

// spec: MWIR#admission
pub(super) async fn accept_admission(quic: &noq::Connection) -> io::Result<(Passed, Reader)> {
    loop {
        let (mut send, receive) = quic.accept_bi().await?;
        match read_two_way_kind(&mut send, receive).await {
            Ok((Some(kind::ADMISSION), receive)) => return Ok((Passed::on(send), receive)),
            Ok((kind, receive)) => TwoWay::accepted(send, receive).cut_as(Why::for_kind(kind)),
            Err(error) => debug!("a stream did not begin: {error}"),
        }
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
    let listed = cbor::items(encoded)?.into_iter();
    Some(
        listed
            .filter_map(|id| minicbor::Decoder::new(id).bytes().ok()?.try_into().ok())
            .map(SecretId::from_bytes)
            .collect(),
    )
}

/// The signers that have appeared on a statement stream, by the key of each. One
/// whose key can't be used has none.
#[derive(Default)]
pub(crate) struct Signers(HashMap<NodeId, Option<SignerKey>>);

impl Signers {
    /// Read one array of the stream, which gives nothing where it holds a
    /// statement to disregard, or say why the rest of the stream is refused.
    // spec: MWIR#statement-streams
    pub(crate) fn read(&mut self, passed: &[u8]) -> Result<Option<Signed>, Why> {
        if !cbor::is_deterministic(passed) {
            return Err(Why::Undecodable);
        }
        let Some((key, statement)) = decode_streamed(passed) else {
            return Ok(None);
        };
        // It is gone by for the rest of the stream, whatever becomes of the
        // statement beside it.
        if let Some(key) = key {
            self.0.insert(node_id_of(key), SignerKey::decode(key));
            if self.0.len() > MAX_SIGNERS {
                return Err(Why::Other);
            }
        }
        let Ok(statement) = Unverified::decode(statement) else {
            return Ok(None);
        };
        let Some(Some(key)) = self.0.get(&statement.signer()) else {
            return Ok(None);
        };
        Ok(statement.signed_by(key).ok())
    }

    /// Read the next statement of a stream, or nothing at its end.
    pub(super) async fn next(&mut self, stream: &mut Reader) -> Result<Option<Heard>, Unheard> {
        match cbor::read_item(stream, MAX_PASSED).await {
            Ok(Some(passed)) => self.read(&passed).map(Some).map_err(Unheard::Refused),
            Ok(None) => Ok(None),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                Err(Unheard::Refused(Why::Undecodable))
            }
            Err(error) => Err(Unheard::Lost(error)),
        }
    }
}

/// How a statement stream came to be read no further.
pub(super) enum Unheard {
    /// For what it held.
    Refused(Why),
    /// It was reset, or broke off.
    Lost(io::Error),
}

/// A statement of a stream, or nothing for one to disregard.
type Heard = Option<Signed>;

/// A statement stream being written.
pub(super) struct Passed {
    stream: SendStream,
    named: BTreeSet<NodeId>,
}

impl Passed {
    // spec: MWIR#statement-streams
    async fn open(connection: &Connection) -> io::Result<Self> {
        Ok(Self::on(connection.open(kind::STATEMENTS).await?))
    }

    fn on(stream: SendStream) -> Self {
        Self {
            stream,
            named: BTreeSet::new(),
        }
    }

    pub(super) async fn write_raw(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.write_all(bytes).await?;
        Ok(())
    }

    pub(super) fn finish(&mut self) {
        let _ = self.stream.finish();
    }

    /// Whether the other end will read a statement by this node here.
    // spec: MWIR#statement-streams
    fn has_room_for(&self, signer: NodeId) -> bool {
        self.named.len() < SIGNERS_NAMED || self.named.contains(&signer)
    }

    pub(super) async fn write(&mut self, signed: &Signed) -> io::Result<()> {
        let first = self.named.insert(signed.statement.signer());
        let key = first.then(|| signed.key.encoded());
        let passed = encode_passed(key, signed.statement.encoded());
        self.stream.write_all(&passed).await?;
        Ok(())
    }
}

/// The statement stream on which everything is passed on over a connection, with
/// another in its place where it is refused.
// spec: MWIR#streams
// spec: MWIR#statement-streams
struct Passing<'a> {
    connection: &'a Connection,
    open: Option<Passed>,
    again: Again,
}

impl<'a> Passing<'a> {
    fn new(connection: &'a Connection) -> Self {
        Self {
            connection,
            open: None,
            again: Again::new(),
        }
    }

    /// The stream, opened where there is none.
    async fn open(&mut self) -> io::Result<&mut Passed> {
        if self.open.is_none() {
            self.again.wait().await;
            self.open = Some(Passed::open(self.connection).await?);
            self.again.opened();
        }
        Ok(self.open.as_mut().expect("it has just been opened"))
    }

    fn refused(&mut self) {
        debug!(peer = %self.connection.peer(), "a statement stream was refused");
        self.open = None;
        self.again.refused();
    }

    async fn write(&mut self, signed: &Signed) -> io::Result<()> {
        loop {
            let passed = self.open().await?;
            if !passed.has_room_for(signed.statement.signer()) {
                // Each stream is read by itself, and what is on the next can
                // count for nothing without what is on this one.
                passed.finish();
                match passed.stream.stopped().await? {
                    Some(_) => self.refused(),
                    None => self.open = None,
                }
                continue;
            }
            match passed.write(signed).await {
                Err(error) if is_refusal(&error) => self.refused(),
                written => {
                    #[cfg(test)]
                    self.connection.note_passed_on();
                    return written;
                }
            }
        }
    }

    /// Open another stream whenever the one there is gets refused, which ends
    /// only where no other can be.
    async fn stay_open(&mut self) -> io::Result<()> {
        loop {
            let passed = self.open().await?;
            passed.stream.stopped().await?;
            self.refused();
        }
    }
}

/// Go on where the other end has read as much of a stream as it cares to.
fn unless_lost(written: Result<(), WriteError>) -> io::Result<()> {
    match written {
        Err(WriteError::Stopped(_)) => Ok(()),
        written => Ok(written?),
    }
}

/// Send statements by themselves, and say whether the other end received them.
/// The connection can be closed after this without taking them from it.
// spec: MWIR#statement-streams
pub(super) async fn hand_over(connection: &Connection, statements: &[Signed]) -> bool {
    let send = async {
        let mut passed = Passed::open(connection).await?;
        for signed in statements {
            passed.write(signed).await?;
        }
        passed.finish();
        passed.stream.stopped().await.map_err(io::Error::other)
    };
    let limit = Instant::now() + RECEIVING_LIMIT;
    match timeout_at(limit, send).await {
        Ok(Ok(None)) => {
            let _ = timeout_at(limit, until_read(connection.quic())).await;
            true
        }
        Ok(Ok(Some(_))) => false,
        // It can act on what it receives by refusing this node, ahead of saying
        // that it has it.
        Ok(Err(_)) => connection.is_closed() && connection.closed().await == End::Refused,
        Err(_) => false,
    }
}

/// Lets only so many streams of each kind be read at once on one connection,
/// where reading one holds what has been read of it.
struct Turns {
    own: [Semaphore; 5],
    large_packets: Semaphore,
}

impl Turns {
    fn new() -> Self {
        Self {
            own: std::array::from_fn(|_| Semaphore::new(READ_AT_ONCE)),
            large_packets: Semaphore::new(LARGE_PACKETS),
        }
    }

    /// Wait for a stream's turn, and give what has to be held while it is read.
    /// Any other kind is limited along with what it is a stream of.
    async fn wait_for(&self, kind: Option<u64>) -> Option<SemaphorePermit<'_>> {
        let turns = match kind? {
            kind::COUNTER_REFUSAL => &self.own[0],
            kind::STATEMENTS => &self.own[1],
            kind::RETIRED_SECRETS => &self.own[2],
            kind::HELD_STATEMENTS => &self.own[3],
            kind::ROUTES => &self.own[4],
            kind::LARGE_PACKET => &self.large_packets,
            _ => return None,
        };
        turns.acquire().await.ok()
    }
}

/// What to pass on over one connection once the two ends have compared.
struct Wanted {
    listed: Buckets,
    named: Arc<Named>,
    /// Whether the other end keeps the admissions of members.
    // spec: MWIR#what-is-sent
    members: bool,
}

impl Inner {
    /// Send what the other end lacks, and then what this node comes to hold.
    // spec: MWIR#statement-streams
    pub(super) async fn send_statements(&self, connection: &Connection) {
        if let Err(error) = self.try_send_statements(connection).await {
            debug!(peer = %connection.peer(), "stopped passing on statements: {error}");
        }
    }

    async fn try_send_statements(&self, connection: &Connection) -> io::Result<()> {
        let mut passed = Passing::new(connection);
        let mut showed_admissions = false;
        if !connection.is_trusted() {
            showed_admissions = self.wait_for_admissions(connection, &mut passed).await?;
        }
        if !connection.trusted().await {
            return Ok(());
        }
        passed.open().await?;

        let mut changes = self.revision.subscribe();
        changes.borrow_and_update();
        let ends = connection.ends();
        let (mut sent, holdings) = {
            let book = &self.changing.lock().unwrap().book;
            (book.revision(), Holdings::new(book.held(ends)))
        };
        let wanted = self
            .compare(connection, &holdings, &mut passed, &mut showed_admissions)
            .await?;
        let pass = |held: &ToPass| wanted.members || Set::of(held, ends) == Set::Main;
        let lacking = {
            let book = &self.changing.lock().unwrap().book;
            let mut lacking = book.passing_between(0, sent, Some(connection.number()));
            lacking.retain(|held| {
                let set = Set::of(held, ends);
                pass(held) && is_lacking(set, held.id(), &wanted.listed, &wanted.named)
            });
            lacking
        };
        self.pass(&lacking, &mut passed).await?;
        drop(lacking);

        let mut told = BTreeSet::new();
        loop {
            let (revision, mut passing, retired, is_signer) = {
                let changing = self.changing.lock().unwrap();
                let book = &changing.book;
                (
                    book.revision(),
                    book.passing_between(sent, u64::MAX, Some(connection.number())),
                    book.retired().clone(),
                    changing.own_type().is_some_and(|own| own.signer),
                )
            };
            passing.retain(pass);
            self.pass(&passing, &mut passed).await?;
            sent = revision;

            // spec: MWIR#retired-secrets
            if retired != told && is_signer && !connection.peer_type().signer {
                match connection.open(kind::RETIRED_SECRETS).await {
                    Ok(mut stream) => {
                        unless_lost(stream.write_all(&encode_retired(&retired)).await)?;
                        let _ = stream.finish();
                    }
                    Err(error) if connection.is_closed() => return Err(error),
                    Err(error) => {
                        debug!(peer = %connection.peer(), "could not tell of retired secrets: {error}");
                    }
                }
                told = retired;
            }

            tokio::select! {
                changed = changes.changed() => if changed.is_err() {
                    return Ok(());
                },
                over = passed.stay_open() => return over,
            }
        }
    }

    /// Ask the other end for its admissions until they have this node trust it,
    /// and give this node's own meanwhile if it asks and may have them, saying
    /// whether that was so.
    // spec: MWIR#untrusted-nodes
    async fn wait_for_admissions(
        &self,
        connection: &Connection,
        passed: &mut Passing<'_>,
    ) -> io::Result<bool> {
        let mut ask = connection.open(kind::HELD_STATEMENTS).await?;
        let summary = Holdings::new(std::iter::empty()).summary(Asks::Admissions);
        unless_lost(ask.write_all(&summary.encode()).await)?;
        let _ = ask.finish();

        if !connection.is_opener() {
            return Ok(false);
        }
        let mut compared = connection.compared();
        tokio::select! {
            _ = connection.trusted() => return Ok(false),
            asked = compared.wait_for(|compared| compared.asked_alone) => {
                if asked.is_err() {
                    return Ok(false);
                }
            }
        }
        self.show_admissions(connection, passed).await?;
        Ok(true)
    }

    /// Send the admissions that have a node trust this one.
    // spec: MWIR#untrusted-nodes
    async fn show_admissions(
        &self,
        connection: &Connection,
        passed: &mut Passing<'_>,
    ) -> io::Result<()> {
        let admissions = {
            let book = &self.changing.lock().unwrap().book;
            book.admissions_of(connection.local())
        };
        self.pass(&admissions, passed).await
    }

    /// Send these statements, reading each only as there is room for it. One
    /// that has been dropped meanwhile is passed over, and one that can't be
    /// read has nothing sent past it until it can.
    async fn pass(&self, statements: &[ToPass], passed: &mut Passing<'_>) -> io::Result<()> {
        for some in statements.chunks(READ_TOGETHER) {
            let mut wait = READ_AGAIN;
            let read = loop {
                match self.read(some) {
                    Ok(read) => break read,
                    Err(error) => error!("could not read what to pass on to a peer: {error}"),
                }
                tokio::time::sleep(wait).await;
                wait = READ_AGAIN_AT_MOST.min(wait * 2);
            };
            for signed in &read {
                passed.write(signed).await?;
            }
        }
        Ok(())
    }

    /// Find out with the other end what only one of the two holds.
    // spec: MWIR#held-statements
    async fn compare(
        &self,
        connection: &Connection,
        holdings: &Holdings,
        passed: &mut Passing<'_>,
        showed_admissions: &mut bool,
    ) -> io::Result<Wanted> {
        let mut compared = connection.compared();
        let gone = || io::Error::from(io::ErrorKind::NotConnected);
        let mut deadline = Instant::now() + COMPARING_LIMIT;

        let mut stream = connection.open(kind::HELD_STATEMENTS).await?;
        let asks = self.asks(connection);
        unless_lost(stream.write_all(&holdings.summary(asks).encode()).await)?;

        let theirs = loop {
            let asked = compared.borrow().asked_alone;
            if asked && !*showed_admissions {
                self.show_admissions(connection, passed).await?;
                *showed_admissions = true;
            }
            let shown = *showed_admissions;
            let heard =
                compared.wait_for(|now| now.summary.is_some() || (now.asked_alone && !shown));
            // One that asked for admissions alone is sent nothing else until it
            // says what it holds.
            let heard = match asked {
                true => Ok(heard.await),
                false => timeout_at(deadline, heard).await,
            };
            match heard {
                Ok(heard) => {
                    if let Some(summary) = &heard.map_err(|_| gone())?.summary {
                        break summary.clone();
                    }
                }
                Err(_) => break Arc::new(Summary::UNREADABLE),
            }
        };
        if *showed_admissions {
            deadline = Instant::now() + COMPARING_LIMIT;
        }

        let listed = holdings.differing(asks, &theirs);
        let members = theirs.asks == Asks::Both;
        unless_lost(stream.write_all(&encode_buckets(&listed)).await)?;
        let rest = async {
            let theirs = compared.wait_for(|now| now.listed.is_some()).await;
            let theirs = theirs.map_err(|_| gone())?.listed.clone();
            let within = theirs.map(|theirs| holdings.encode_within(&theirs));
            unless_lost(stream.write_all(&within.unwrap_or_default()).await)?;
            let _ = stream.finish();
            // spec: MWIR#statement-streams
            if listed.iter().all(BTreeSet::is_empty) {
                return Ok(None);
            }
            let named = compared.wait_for(|now| now.named.is_some()).await;
            io::Result::Ok(named.map_err(|_| gone())?.named.clone())
        };
        let named = match timeout_at(deadline, rest).await {
            Ok(named) => named?.unwrap_or_default(),
            Err(_) => Arc::default(),
        };
        Ok(Wanted {
            listed,
            named,
            members,
        })
    }

    pub(super) async fn receive_streams(self: &Arc<Self>, connection: &Connection) {
        let turns = Arc::new(Turns::new());
        let mut streams = tokio::task::JoinSet::new();
        // What had arrived when the connection ended is still to be had from it,
        // and ends the loop only once there is no more.
        // spec: MWIR#closing-connections
        loop {
            tokio::select! {
                stream = connection.quic().accept_uni() => {
                    let Ok(stream) = stream else { break };
                    let (inner, turns) = (self.clone(), turns.clone());
                    let connection = connection.clone();
                    streams.spawn(async move { inner.receive(&connection, stream, &turns).await });
                }
                // spec: MWIR#streams
                Ok((send, receive)) = connection.quic().accept_bi() => {
                    let inner = self.clone();
                    let connection = connection.clone();
                    streams.spawn(async move {
                        inner.receive_two_way(&connection, send, receive).await;
                    });
                }
                Some(_) = streams.join_next() => {}
            }
        }
        while streams.join_next().await.is_some() {}
    }

    /// Act on a stream of both directions that a peer opened.
    // spec: MWIR#streams
    async fn receive_two_way(
        self: Arc<Self>,
        connection: &Connection,
        mut send: SendStream,
        receive: RecvStream,
    ) {
        let (kind, receive) = match read_two_way_kind(&mut send, receive).await {
            Ok(begun) => begun,
            Err(error) => {
                debug!(peer = %connection.peer(), "a stream did not begin: {error}");
                return;
            }
        };
        let mut stream = TwoWay::accepted(send, receive);
        // spec: MWIR#untrusted-nodes
        if !connection.trusted().await {
            return stream.cut_as(Why::for_kind(kind));
        }
        match kind {
            Some(kind::PATH) => self.answer_path(connection, stream).await,
            Some(kind @ (kind::TCP | kind::UDP | kind::SERVICE_QUERY)) => {
                self.receive_service(connection, kind, stream).await;
            }
            _ => stream.cut_as(Why::for_kind(kind)),
        }
    }

    async fn receive(self: Arc<Self>, connection: &Connection, stream: RecvStream, turns: &Turns) {
        let (kind, mut stream) = match read_kind(stream).await {
            Ok(begun) => begun,
            Err(error) => {
                debug!(peer = %connection.peer(), "a stream did not begin: {error}");
                return;
            }
        };
        let _turn = turns.wait_for(kind).await;
        match kind {
            Some(kind::COUNTER_REFUSAL) => {
                let refusal = cbor::read_item(&mut stream, MAX_MESSAGE).await;
                if let Ok(Some(statement)) = refusal
                    && self.hear_refusal(connection.local(), &statement).await
                {
                    connection.received(Reception::CounterRefused);
                    // The end that opened the connection opens it again.
                    if !connection.is_opener() {
                        let (peer, address) = (connection.peer(), connection.remote_address());
                        self.spawn(self.clone().reconnect(peer, address));
                    }
                }
                connection.close_as(Closing::Refused);
            }
            Some(kind::STATEMENTS) => {
                connection.received(Reception::Welcome);
                // spec: MWIR#versions-that-do-not-work-together
                self.note_versions(connection.peer(), true);
                self.receive_statements(connection, stream).await;
            }
            Some(kind::HELD_STATEMENTS) => self.receive_held(connection, stream).await,
            Some(kind::RETIRED_SECRETS) => {
                let listed = cbor::read_item(&mut stream, MAX_MESSAGE).await;
                match listed.map(|listed| decode_retired(&listed?)) {
                    Ok(Some(listed)) => {
                        refuse(stream, Why::Other);
                        // spec: MWIR#untrusted-nodes
                        if connection.trusted().await {
                            self.hear_retired(connection.peer(), &listed);
                        }
                    }
                    Ok(None) => refuse(stream, Why::Undecodable),
                    Err(error) => {
                        debug!(peer = %connection.peer(), "disregarded a list of retired secrets: {error}");
                        refuse(stream, Why::of(&error));
                    }
                }
            }
            Some(kind::ROUTES) => self.hear_routes(connection, stream).await,
            Some(kind::LARGE_PACKET) => services::receive_packet(connection, stream).await,
            // spec: MWIR#streams
            _ => refuse(stream, Why::for_kind(kind)),
        }
    }

    // spec: MWIR#held-statements
    async fn receive_held(&self, connection: &Connection, mut stream: Reader) {
        let mut left = MAX_COMPARED;
        let mut why = Why::Other;
        let mut next = async |most: usize| {
            if left == 0 {
                return None;
            }
            let item = cbor::read_item(&mut stream, most.min(left)).await;
            let item = item.unwrap_or_else(|error| {
                why = Why::of(&error);
                None
            });
            // Whatever follows something that can't be read can't be either.
            left = item.as_ref().map_or(0, |item| left - item.len());
            item
        };
        let summary = Summary::decode(&next(MAX_SUMMARY).await.unwrap_or_default());
        if summary.asks == Asks::Admissions {
            connection.compare(|compared| compared.asked_alone = true);
            return refuse(stream, Why::Other);
        }
        // spec: MWIR#untrusted-nodes
        if !connection.trusted().await || connection.compared().borrow().summary.is_some() {
            return refuse(stream, Why::Other);
        }
        connection.compare(|compared| compared.summary = Some(Arc::new(summary)));
        let listed = Arc::new(decode_buckets(next(MAX_COMPARED).await.as_deref()));
        connection.compare(|compared| compared.listed = Some(listed));
        let named = Arc::new(decode_named(next(MAX_COMPARED).await.as_deref()));
        connection.compare(|compared| compared.named = Some(named));
        refuse(stream, why);
    }

    // spec: MWIR#statement-streams
    async fn receive_statements(&self, connection: &Connection, stream: Reader) {
        let (verified, mut waiting) = mpsc::channel(BATCH);
        let hear = async {
            let mut heard = Vec::new();
            while waiting.recv_many(&mut heard, BATCH).await > 0 {
                self.hear(std::mem::take(&mut heard), connection);
            }
        };
        tokio::join!(read_statements(connection, stream, verified), hear);
    }
}

/// Check each statement of a stream, for the rest to be done with it in
/// batches.
async fn read_statements(
    connection: &Connection,
    mut stream: Reader,
    verified: mpsc::Sender<Signed>,
) {
    let mut signers = Signers::default();
    let why = loop {
        match signers.next(&mut stream).await {
            Ok(Some(Some(signed))) => {
                if verified.send(signed).await.is_err() {
                    break Why::Other;
                }
            }
            Ok(Some(None)) => {}
            Ok(None) => return,
            Err(Unheard::Refused(why)) => {
                warn!(peer = %connection.peer(), ?why, "refused the rest of a statement stream");
                break why;
            }
            Err(Unheard::Lost(error)) => {
                debug!(peer = %connection.peer(), "a statement stream ended: {error}");
                break Why::of(&error);
            }
        }
    };
    refuse(stream, why);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        statement::sign_body,
        testing::{admission, identity, unknown},
        trust::NodeType,
    };

    fn by(seed: u8, of: u8) -> Signed {
        admission(seed, of, NodeType::HOST_SIGNER)
    }

    fn passed(key: Option<&[u8]>, signed: &Signed) -> Vec<u8> {
        encode_passed(key, signed.statement.encoded())
    }

    // spec: MWIR#statement-streams
    #[test]
    fn a_key_counts_for_the_rest_of_a_stream_whatever_it_came_with() {
        let key = identity(1).public().clone();
        let good = by(1, 2);
        // A copy with a false signature takes nothing from the real one.
        // spec: MWIR#keys-and-identifiers
        let altered = {
            let mut bytes = good.statement.encoded().to_vec();
            *bytes.last_mut().unwrap() ^= 1;
            bytes
        };
        let of_another = by(3, 2);
        for beside in [
            &[0xf6][..],
            &[0x07],
            &altered,
            of_another.statement.encoded(),
        ] {
            let mut signers = Signers::default();
            let first = encode_passed(Some(key.encoded()), beside);
            assert_eq!(signers.read(&first), Ok(None));
            assert_eq!(signers.read(&passed(None, &good)), Ok(Some(good.clone())));
            assert_eq!(signers.read(&passed(None, &of_another)), Ok(None));
        }
    }

    // spec: MWIR#statement-streams
    #[test]
    fn what_cannot_be_used_on_a_stream_is_passed_over_by_itself() {
        let (key, good) = (identity(1).public().clone(), by(1, 2));
        let mut signers = Signers::default();
        // No key has come yet.
        assert_eq!(signers.read(&passed(None, &good)), Ok(None));
        for other in [
            &[0x07][..],
            &[0xa0],
            &[0x80],
            &[0x81, 0xf6],
            &[0x82, 0x01, 0x02],
        ] {
            assert_eq!(signers.read(other), Ok(None), "{other:x?}");
        }
        // One whose key is too long, and each later one by the same signer.
        let long = vec![7; 4_097];
        let of_long = |key| {
            let body = cbor::encode(|out| {
                out.map(2)?.u8(1)?.u8(4)?;
                out.u8(3)?.bytes(node_id_of(&long).as_bytes()).map(drop)
            });
            encode_passed(key, &sign_body(&identity(1), &body))
        };
        assert_eq!(signers.read(&of_long(Some(&long))), Ok(None));
        assert_eq!(signers.read(&of_long(None)), Ok(None));
        // What an array has after the two is ignored.
        let more = cbor::encode(|out| {
            out.array(3)?.bytes(key.encoded())?;
            out.writer_mut().extend_from_slice(good.statement.encoded());
            out.map(0).map(drop)
        });
        assert_eq!(signers.read(&more), Ok(Some(good.clone())));
        let other = unknown(&identity(1), 1, 3);
        assert_eq!(signers.read(&passed(None, &other)), Ok(Some(other)));
        // Nothing is a stream once it isn't in deterministic encoding.
        assert_eq!(signers.read(&[0x18, 0x01]), Err(Why::Undecodable));
    }

    // spec: MWIR#statement-streams
    #[test]
    fn a_stream_is_refused_once_too_many_have_signed_on_it() {
        let mut signers = Signers::default();
        let key = |number: usize| encode_passed(Some(&number.to_be_bytes()), &[0xf6]);
        for number in 0..MAX_SIGNERS {
            assert_eq!(signers.read(&key(number)), Ok(None));
        }
        assert_eq!(signers.read(&key(0)), Ok(None), "one that has come before");
        assert_eq!(signers.read(&key(MAX_SIGNERS)), Err(Why::Other));
    }
}
