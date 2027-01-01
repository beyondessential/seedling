//! The traffic of an open connection to a service.

use std::{
    io,
    sync::{Arc, Mutex},
};

use bytes::Bytes;
use noq::{SendStream, VarInt};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf},
    net::TcpStream,
    sync::watch,
    time::Instant,
};

use super::{
    Carrying, Connection, Counted, LastUsed, PRIORITY, Reader, TakesPackets, Use, Why,
};
use crate::{
    cbor,
    service::{
        Format, QUIET_LIMIT,
        compression::{Block, Compressor, Decompressor, HEAD, MAX_BLOCK},
    },
};

/// The bytes that a connection has carried each way, before compression.
// spec: MSVC#connection-log
#[derive(Default)]
pub struct Volume {
    sent: Counted,
    received: Counted,
}

impl Volume {
    /// How much this node has sent the other.
    pub fn sent(&self) -> u64 {
        self.sent.get()
    }

    pub fn received(&self) -> u64 {
        self.received.get()
    }
}

/// The two directions of a stream, both reset when this is dropped before they
/// have finished.
pub(super) struct Streams {
    send: SendStream,
    receive: Reader,
}

impl Streams {
    pub(super) fn new(send: SendStream, receive: Reader) -> Self {
        let _ = send.set_priority(PRIORITY);
        Self { send, receive }
    }

    // spec: MWIR#udp-connections
    pub(super) fn number(&self) -> u64 {
        VarInt::from(self.send.id()).into_inner()
    }

    pub(super) async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.send.write_all(bytes).await?;
        Ok(())
    }

    /// Read the next item, resetting both directions where there can be none.
    pub(super) async fn item(&mut self, limit: usize) -> io::Result<Option<Vec<u8>>> {
        let item = cbor::read_item(&mut self.receive, limit).await;
        item.inspect_err(|error| self.cut_as(Why::of(error)))
    }

    /// Finish sending, and wait for the other end to have it all.
    pub(super) async fn finish(&mut self) -> io::Result<()> {
        finish(&mut self.send).await
    }

    /// Reset both directions, where this is why. Only the first to do so says
    /// anything to the other end.
    // spec: MWIR#streams
    pub(super) fn cut_as(&mut self, why: Why) {
        let _ = self.send.reset(why.code());
        let _ = self.receive.get_mut().stop(why.code());
    }

    /// Wait until the other end has reset either direction, or is gone.
    pub(super) async fn cut(&mut self) {
        tokio::select! {
            _ = self.send.stopped() => {}
            () = was_cut(&mut self.receive) => {}
        }
    }
}

impl Drop for Streams {
    fn drop(&mut self) {
        // This does nothing to a direction that is done with.
        self.cut_as(Why::Other);
    }
}

async fn finish(send: &mut SendStream) -> io::Result<()> {
    let _ = send.finish();
    match send.stopped().await {
        Ok(None) => Ok(()),
        Ok(Some(_)) | Err(_) => Err(io::ErrorKind::ConnectionReset.into()),
    }
}

/// The client or target of a TCP connection to a service.
///
/// Reading comes to an end where it has finished sending, and fails where it has
/// reset. Shutting down finishes sending to it.
pub trait Local: AsyncRead + AsyncWrite + Unpin + Send {
    /// Have it see the connection reset.
    fn reset(self);

    /// Wait for it to reset the connection, where it can tell without reading or
    /// writing. It does neither while the other end keeps it waiting.
    fn was_reset(&self) -> impl Future<Output = ()> + Send + 'static {
        std::future::pending()
    }
}

impl Local for TcpStream {
    fn reset(self) {
        // Closing it is then a reset.
        let _ = self.set_zero_linger();
    }
}

/// Where a connection is to a service of this node's: what says that it is to
/// stop, and what keeps it on the books.
type Served = Option<(watch::Receiver<bool>, Use)>;

async fn stopped(served: &mut Served) {
    if let Some((stop, _)) = served {
        let _ = stop.wait_for(|stop| *stop).await;
    } else {
        std::future::pending().await
    }
}

pub struct TcpTraffic {
    streams: Streams,
    format: Option<Format>,
    volume: Arc<Volume>,
    served: Served,
    _carrying: Carrying,
}

impl TcpTraffic {
    pub(super) fn new(
        streams: Streams,
        format: Option<Format>,
        served: Served,
        carrying: Carrying,
    ) -> Self {
        Self {
            streams,
            format,
            volume: Arc::default(),
            served,
            _carrying: carrying,
        }
    }

    /// What it has carried so far, which goes on counting.
    pub fn volume(&self) -> Arc<Volume> {
        self.volume.clone()
    }

    /// Carry everything between the other end and `local`, until both directions
    /// have finished or the connection is reset.
    // spec: MWIR#tcp-connections
    pub async fn carry(mut self, local: impl Local) {
        let was_reset = local.was_reset();
        let (mut read, mut write) = tokio::io::split(local);
        let Streams { send, receive } = &mut self.streams;
        let over = {
            let both = async {
                tokio::try_join!(
                    send_all(&mut read, send, self.format, &self.volume),
                    receive_all(receive, &mut write, self.format, &self.volume),
                )
                .map(drop)
            };
            tokio::select! {
                over = both => over,
                () = was_reset => Err(io::ErrorKind::ConnectionReset.into()),
                // spec: MSVC#access
                () = stopped(&mut self.served) => Err(io::ErrorKind::ConnectionAborted.into()),
            }
        };
        if over.is_err() {
            // spec: MSVC#traffic
            read.unsplit(write).reset();
        }
    }
}

async fn send_all(
    from: &mut ReadHalf<impl Local>,
    send: &mut SendStream,
    format: Option<Format>,
    volume: &Volume,
) -> io::Result<()> {
    let mut compressor = format.map(|Format::Zstandard| Compressor::default());
    let mut traffic = vec![0; MAX_BLOCK];
    let mut block = Vec::new();
    let mut stopped = std::pin::pin!(send.stopped());
    loop {
        let len = tokio::select! {
            read = from.read(&mut traffic) => read?,
            _ = &mut stopped => return Err(io::ErrorKind::ConnectionReset.into()),
        };
        if len == 0 {
            return finish(send).await;
        }
        let traffic = &traffic[..len];
        match &mut compressor {
            Some(compressor) => {
                compressor.compress(traffic, &mut block)?;
                send.write_all(&block).await?;
            }
            None => send.write_all(traffic).await?,
        }
        volume.sent.add(len);
    }
}

async fn receive_all(
    receive: &mut Reader,
    to: &mut WriteHalf<impl Local>,
    format: Option<Format>,
    volume: &Volume,
) -> io::Result<()> {
    let mut traffic = vec![0; MAX_BLOCK];
    let deliver = async |receive: &mut Reader, to: &mut WriteHalf<_>, traffic: &[u8]| {
        tokio::select! {
            written = to.write_all(traffic) => written?,
            () = was_cut(receive) => return Err(io::ErrorKind::ConnectionReset.into()),
        }
        volume.received.add(traffic.len());
        io::Result::Ok(())
    };
    let Some(Format::Zstandard) = format else {
        loop {
            match receive.read(&mut traffic).await? {
                0 => return to.shutdown().await,
                len => deliver(receive, to, &traffic[..len]).await?,
            }
        }
    };

    let mut decompressor = Decompressor::default();
    let mut block = vec![0; MAX_BLOCK];
    let mut head = [0; HEAD];
    // spec: MWIR#compressed-traffic
    while receive.read(&mut head[..1]).await? != 0 {
        receive.read_exact(&mut head[1..]).await?;
        match decompressor.begin(head)? {
            Block::Plain(len) => {
                receive.read_exact(&mut traffic[..len]).await?;
                deliver(receive, to, &traffic[..len]).await?;
            }
            Block::Compressed(len) => {
                receive.read_exact(&mut block[..len]).await?;
                let mut left = &block[..len];
                loop {
                    let len = decompressor.decompress(&mut left, &mut traffic)?;
                    if len > 0 {
                        deliver(receive, to, &traffic[..len]).await?;
                    }
                    if left.is_empty() && len < traffic.len() {
                        break;
                    }
                }
            }
        }
    }
    to.shutdown().await
}

/// Wait until the other end resets what it sends, or is gone. This never comes
/// where it has finished.
async fn was_cut(receive: &mut Reader) {
    if let Ok(None) = receive.get_mut().received_reset().await {
        std::future::pending().await
    }
}

pub struct UdpTraffic {
    sender: UdpSender,
    streams: Streams,
    packets: TakesPackets,
    served: Served,
    _carrying: Carrying,
}

/// Sends packets of a UDP connection to the other end.
#[derive(Clone)]
pub struct UdpSender {
    connection: Connection,
    number: u64,
    volume: Arc<Volume>,
    last_used: LastUsed,
}

impl UdpSender {
    pub fn send(&self, payload: &[u8]) {
        *self.last_used.lock().unwrap() = Instant::now();
        self.volume.sent.add(payload.len());
        self.connection.send_packet(self.number, payload);
    }
}

impl UdpTraffic {
    pub(super) fn new(
        connection: Connection,
        streams: Streams,
        packets: TakesPackets,
        served: Served,
        carrying: Carrying,
    ) -> Self {
        Self {
            sender: UdpSender {
                connection,
                number: streams.number(),
                volume: Arc::default(),
                last_used: Arc::new(Mutex::new(Instant::now())),
            },
            streams,
            packets,
            served,
            _carrying: carrying,
        }
    }

    pub fn volume(&self) -> Arc<Volume> {
        self.sender.volume.clone()
    }

    pub fn sender(&self) -> UdpSender {
        self.sender.clone()
    }

    /// The next packet from the other end, or nothing once the connection is
    /// closed. Dropping this closes it.
    // spec: MSVC#traffic
    // spec: MWIR#udp-connections
    pub async fn receive(&mut self) -> Option<Bytes> {
        let closed = async {
            // Nothing of this version comes on the stream but its end.
            let mut passed_over = [0; 64];
            while let Ok(1..) = self.streams.receive.read(&mut passed_over).await {}
        };
        let quiet = async {
            loop {
                let until = *self.sender.last_used.lock().unwrap() + QUIET_LIMIT;
                if until <= Instant::now() {
                    return;
                }
                tokio::time::sleep_until(until).await;
            }
        };
        tokio::select! {
            packet = self.packets.packets.recv() => {
                let packet = packet?;
                *self.sender.last_used.lock().unwrap() = Instant::now();
                self.sender.volume.received.add(packet.len());
                Some(packet)
            }
            () = closed => None,
            () = quiet => None,
            () = stopped(&mut self.served) => None,
        }
    }
}
