//! Whether the machine at an address is there at all, whatever its mesh port
//! does.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use rand::Rng;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::{
    net::{TcpStream, UdpSocket},
    time::{sleep, timeout},
};
use tracing::debug;

/// How long an answer may take, over all the tries at getting one.
const WITHIN: Duration = Duration::from_secs(4);

/// How long to leave between one ping and the next.
const APART: Duration = Duration::from_secs(1);

const PINGS: u16 = 3;

/// Whether the machine at an address answers a ping, or a TCP connection to the
/// same port. One that turns the connection down is there as well.
// spec: MCON#blocked-port
pub async fn answers(address: SocketAddr) -> bool {
    let connected = async {
        match TcpStream::connect(address).await {
            Ok(_) => true,
            Err(error) => error.kind() == io::ErrorKind::ConnectionRefused,
        }
    };
    let pinged = async {
        ping(address.ip()).await.unwrap_or_else(|error| {
            debug!(%address, "could not ping: {error}");
            false
        })
    };
    let both = async {
        tokio::pin!(connected, pinged);
        tokio::select! {
            true = &mut connected => true,
            true = &mut pinged => true,
            else => false,
        }
    };
    timeout(WITHIN, both).await.unwrap_or(false)
}

/// Ping an address until it answers or the tries run out.
async fn ping(ip: IpAddr) -> io::Result<bool> {
    let (domain, protocol, any): (_, _, IpAddr) = match ip {
        IpAddr::V4(_) => (Domain::IPV4, Protocol::ICMPV4, Ipv4Addr::UNSPECIFIED.into()),
        IpAddr::V6(_) => (Domain::IPV6, Protocol::ICMPV6, Ipv6Addr::UNSPECIFIED.into()),
    };
    // The first needs no privilege on a host that lets its groups use it, and
    // the second needs one.
    let socket = Socket::new(domain, Type::DGRAM, Some(protocol))
        .or_else(|_| Socket::new(domain, Type::RAW, Some(protocol)))?;
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddr::new(any, 0).into())?;
    let socket = UdpSocket::from_std(socket.into())?;

    let mut token = [0; 16];
    rand::rng().fill_bytes(&mut token);
    let sent = async {
        for sequence in 1..=PINGS {
            let request = echo_request(ip, sequence, &token);
            socket.send_to(&request, SocketAddr::new(ip, 0)).await?;
            sleep(APART).await;
        }
        io::Result::Ok(false)
    };
    let answered = async {
        let mut buffer = [0; 1500];
        loop {
            let (length, from) = socket.recv_from(&mut buffer).await?;
            if from.ip().to_canonical() == ip && is_reply(ip, &buffer[..length], &token) {
                return io::Result::Ok(true);
            }
        }
    };
    tokio::select! {
        sent = sent => sent,
        answered = answered => answered,
    }
}

/// An echo request, with a token to know its reply by.
fn echo_request(to: IpAddr, sequence: u16, token: &[u8; 16]) -> Vec<u8> {
    let kind = match to {
        IpAddr::V4(_) => 8,
        IpAddr::V6(_) => 128,
    };
    let mut request = vec![kind, 0, 0, 0, token[0], token[1]];
    request.extend(sequence.to_be_bytes());
    request.extend(token);
    // The kernel fills it in for IPv6, where it covers the addresses as well.
    if to.is_ipv4() {
        let sum: u32 = request
            .as_chunks::<2>()
            .0
            .iter()
            .map(|word| u32::from(u16::from_be_bytes(*word)))
            .sum();
        let folded = (sum & 0xffff) + (sum >> 16);
        let folded = (folded & 0xffff) + (folded >> 16);
        let checksum = !(folded as u16);
        request[2..4].copy_from_slice(&checksum.to_be_bytes());
    }
    request
}

/// Whether this is the reply to a request that had a token. A raw IPv4 socket
/// gives the IP header along with it.
fn is_reply(from: IpAddr, received: &[u8], token: &[u8; 16]) -> bool {
    let (kind, message) = match from {
        IpAddr::V4(_) if received.first().is_some_and(|first| first >> 4 == 4) => {
            let header = usize::from(received[0] & 0xf) * 4;
            (0, received.get(header..).unwrap_or_default())
        }
        IpAddr::V4(_) => (0, received),
        IpAddr::V6(_) => (129, received),
    };
    message.first() == Some(&kind) && message.ends_with(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_is_told_from_anything_else() {
        let ip = IpAddr::from([192, 0, 2, 1]);
        let token = [7; 16];
        let request = echo_request(ip, 1, &token);
        assert!(!is_reply(ip, &request, &token));
        let mut reply = request.clone();
        reply[0] = 0;
        assert!(is_reply(ip, &reply, &token));
        assert!(!is_reply(ip, &reply, &[8; 16]));
        let mut whole = vec![0x45; 20];
        whole.extend(&reply);
        assert!(is_reply(ip, &whole, &token));
        assert!(!is_reply(ip, &[0x4f], &token));

        // The words of an intact message add up to all ones.
        let sum: u32 = request
            .as_chunks::<2>()
            .0
            .iter()
            .map(|word| u32::from(u16::from_be_bytes(*word)))
            .sum();
        assert_eq!((sum & 0xffff) + (sum >> 16), 0xffff);
    }

    // spec: MCON#blocked-port
    #[tokio::test]
    async fn a_machine_that_turns_a_connection_down_is_there() {
        assert!(answers("127.0.0.1:1".parse().unwrap()).await);
        assert!(answers("[::1]:1".parse().unwrap()).await);
    }
}
