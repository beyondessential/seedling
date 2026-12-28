//! Reaching what an exposed service's traffic goes to.

use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use bytes::Bytes;
use grove::{
    node::{TcpTraffic, UdpTraffic},
    service::{MAX_PACKET, Refusal, TARGET_LIMIT},
};
use tokio::{
    net::{TcpStream, UdpSocket},
    time::{Instant, sleep, timeout_at},
};
use tracing::debug;

use crate::link::{Flow, Link, LinkStream};

/// How long to leave a socket that fails, so as not to try it over and over.
const PAUSE: Duration = Duration::from_millis(50);

/// Takes a service's addresses in turn.
#[derive(Default)]
pub struct Turns(AtomicUsize);

impl Turns {
    /// Every address, beginning with the one whose turn it is.
    fn take<T: Copy>(&self, addresses: &[T]) -> Vec<T> {
        let mut taken = addresses.to_vec();
        if !taken.is_empty() {
            let turn = self.0.fetch_add(1, Ordering::Relaxed) % taken.len();
            taken.rotate_left(turn);
        }
        taken
    }
}

/// The accepted connection that a service's traffic goes to.
pub enum TcpTarget {
    /// An app's service, which sees the mesh address of the client's node.
    App(LinkStream),
    Outside(TcpStream),
}

impl TcpTarget {
    // spec: MSVC#traffic
    pub async fn connect(
        link: &Link,
        client: Ipv6Addr,
        to: &[SocketAddr],
        outside: bool,
        turns: &Turns,
    ) -> Result<Self, Refusal> {
        let until = Instant::now() + TARGET_LIMIT;
        let mut why = Refusal::TargetUnreachable;
        for address in turns.take(to) {
            let connecting = async {
                if outside {
                    let stream = TcpStream::connect(address).await?;
                    stream.set_nodelay(true)?;
                    return Ok(Self::Outside(stream));
                }
                let stream = link.connect(client, within(address)?).await?;
                Ok(Self::App(stream))
            };
            match timeout_at(until, connecting).await {
                Ok(Ok(target)) => return Ok(target),
                Ok(Err(error)) => {
                    let error: io::Error = error;
                    debug!(%address, "a service's target did not accept: {error}");
                    if error.kind() == io::ErrorKind::ConnectionRefused {
                        why = Refusal::TargetRefused;
                    }
                }
                Err(_) => break,
            }
        }
        Err(why)
    }

    pub async fn carry(self, traffic: TcpTraffic) {
        match self {
            Self::App(stream) => traffic.carry(stream).await,
            Self::Outside(stream) => traffic.carry(stream).await,
        }
    }

    pub fn reset(self) {
        match self {
            // Dropping it does that.
            Self::App(_) => {}
            Self::Outside(stream) => grove::node::Local::reset(stream),
        }
    }
}

fn within(address: SocketAddr) -> io::Result<SocketAddrV6> {
    match address {
        SocketAddr::V6(address) => Ok(address),
        // Every service of an app has an IPv6 address.
        SocketAddr::V4(_) => Err(io::ErrorKind::AddrNotAvailable.into()),
    }
}

/// One end of a UDP connection on this host.
pub enum Packets {
    /// A container's.
    Link(Flow),
    /// A socket, and where what comes to it is read into.
    Outside(UdpSocket, Vec<u8>),
}

impl Packets {
    // spec: MSVC#traffic
    pub async fn to_target(
        link: &Link,
        client: Ipv6Addr,
        to: &[SocketAddr],
        outside: bool,
        turns: &Turns,
    ) -> Result<Self, Refusal> {
        for address in turns.take(to) {
            let opened = match (outside, within(address)) {
                (false, Ok(address)) => Ok(Self::Link(link.talk(client, address))),
                (false, Err(error)) => Err(error),
                (true, _) => connected(address)
                    .await
                    .map(|socket| Self::Outside(socket, vec![0; MAX_PACKET])),
            };
            match opened {
                Ok(opened) => return Ok(opened),
                Err(error) => debug!(%address, "cannot send to a service's target: {error}"),
            }
        }
        Err(Refusal::TargetUnreachable)
    }

    async fn receive(&mut self) -> Bytes {
        let (socket, packet) = match self {
            Self::Link(flow) => return flow.receive().await,
            Self::Outside(socket, buffer) => (socket, buffer),
        };
        loop {
            if socket.readable().await.is_ok() {
                match socket.try_recv(packet) {
                    Ok(len) => return Bytes::copy_from_slice(&packet[..len]),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                    // Nothing may listen there for the moment.
                    Err(error) => debug!("a service's target cannot be heard: {error}"),
                }
            }
            sleep(PAUSE).await;
        }
    }

    fn send(&self, packet: &[u8]) {
        match self {
            Self::Link(flow) => flow.send(packet),
            Self::Outside(socket, _) => {
                if let Err(error) = socket.try_send(packet) {
                    debug!("a packet did not go to a service's target: {error}");
                }
            }
        }
    }

    /// Carry packets both ways until the connection is closed.
    pub async fn carry(mut self, mut traffic: UdpTraffic) {
        let sender = traffic.sender();
        loop {
            tokio::select! {
                packet = traffic.receive() => match packet {
                    Some(packet) => self.send(&packet),
                    None => return,
                },
                packet = self.receive() => sender.send(&packet),
            }
        }
    }
}

async fn connected(address: SocketAddr) -> io::Result<UdpSocket> {
    let any: SocketAddr = match address {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let socket = UdpSocket::bind(any).await?;
    socket.connect(address).await?;
    Ok(socket)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_taken_in_turn() {
        let turns = Turns::default();
        assert_eq!(turns.take(&[1, 2, 3]), [1, 2, 3]);
        assert_eq!(turns.take(&[1, 2, 3]), [2, 3, 1]);
        assert_eq!(turns.take(&[1, 2]), [1, 2]);
        assert!(turns.take::<u8>(&[]).is_empty());
    }
}
