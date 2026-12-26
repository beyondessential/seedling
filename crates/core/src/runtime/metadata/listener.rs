//! The metadata endpoint's listening socket: binding it, and taking back the
//! one an earlier run of the runtime left with the service manager.

use std::{
    io,
    net::{SocketAddr, SocketAddrV6, TcpListener},
};

use socket2::{Domain, Protocol, SockRef, Socket, Type};

/// The name the listening socket is kept under across a restart of the
/// runtime.
pub const STORED_NAME: &str = "metadata";

/// How many connections may wait to be accepted, including those made while
/// the runtime restarts.
const BACKLOG: i32 = 1024;

/// A socket as the platform owns one.
#[cfg(unix)]
pub type OwnedSocket = std::os::fd::OwnedFd;
/// A socket as the platform owns one.
#[cfg(windows)]
pub type OwnedSocket = std::os::windows::io::OwnedSocket;

/// A listening TCP socket bound at `addr`, which sends every packet with a
/// hop limit of 1, as does every connection it accepts.
pub fn bind(addr: SocketAddrV6) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_only_v6(true)?;
    socket.set_reuse_address(true)?;
    // spec: META#callers
    socket.set_unicast_hops_v6(1)?;
    socket.bind(&SocketAddr::V6(addr).into())?;
    socket.listen(BACKLOG)?;
    Ok(socket.into())
}

/// A socket the service manager handed the runtime at start, by the name it
/// was kept under.
#[derive(Debug)]
pub struct InheritedSocket {
    pub name: String,
    pub fd: OwnedSocket,
}

/// The address `fd` listens at, when it is a listening TCP socket over IPv6,
/// and `None` when it is anything else.
fn listening_address(fd: &OwnedSocket) -> Option<SocketAddrV6> {
    let socket = SockRef::from(fd);
    if socket.r#type().ok()? != Type::STREAM || !is_listener(&socket)? {
        return None;
    }
    match socket.local_addr().ok()?.as_socket()? {
        SocketAddr::V6(addr) => Some(addr),
        SocketAddr::V4(_) => None,
    }
}

/// Whether `socket` is listening, or `None` when that cannot be read.
#[cfg(target_os = "linux")]
fn is_listener(socket: &SockRef<'_>) -> Option<bool> {
    socket.is_listener().ok()
}

/// Whether `socket` is listening, or `None` when that cannot be read.
#[cfg(not(target_os = "linux"))]
fn is_listener(_socket: &SockRef<'_>) -> Option<bool> {
    todo!("telling a listening socket from another on a platform other than Linux")
}

/// Which of the inherited sockets, given by name and the address each
/// listens at, to take as the listener at `want`: the first kept under
/// [`STORED_NAME`] that listens at `want`, if any.
fn choose(inherited: &[(&str, Option<SocketAddrV6>)], want: SocketAddrV6) -> Option<usize> {
    inherited
        .iter()
        .position(|(name, at)| *name == STORED_NAME && *at == Some(want))
}

/// The inherited listener at `want`, if there is one, closing every other
/// inherited socket. A socket kept for another address, or that is no longer
/// listening, is of no use to this run: the caller binds afresh and keeps
/// that in its place.
pub fn adopt(inherited: Vec<InheritedSocket>, want: SocketAddrV6) -> Option<TcpListener> {
    let described: Vec<_> = inherited
        .iter()
        .map(|socket| (socket.name.as_str(), listening_address(&socket.fd)))
        .collect();
    let chosen = choose(&described, want);
    for (i, (name, at)) in described.iter().enumerate() {
        if Some(i) != chosen {
            tracing::debug!(name, ?at, %want, "closing an inherited socket this run has no use for");
        }
    }
    let socket = inherited.into_iter().nth(chosen?)?;
    let listener = TcpListener::from(socket.fd);
    // spec: META#callers
    // An earlier run set it too, and setting it again keeps a socket it did
    // not set from going without.
    if let Err(e) = SockRef::from(&listener).set_unicast_hops_v6(1) {
        tracing::warn!(error = %e, "could not limit the hops of the inherited metadata listener; binding afresh");
        return None;
    }
    tracing::info!(%want, "serving the metadata endpoint on the listener kept across the restart");
    Some(listener)
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv6Addr, TcpStream};

    use super::*;

    fn at(addr: &str) -> SocketAddrV6 {
        addr.parse().unwrap()
    }

    fn loopback() -> SocketAddrV6 {
        SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0)
    }

    // spec: META#callers
    #[test]
    fn an_accepted_connection_sends_with_a_hop_limit_of_one() {
        let listener = bind(loopback()).unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (accepted, _) = listener.accept().unwrap();
        assert_eq!(SockRef::from(&listener).unicast_hops_v6().unwrap(), 1);
        assert_eq!(SockRef::from(&accepted).unicast_hops_v6().unwrap(), 1);
    }

    // spec: INFRA#metadata-endpoint-addressing
    #[test]
    fn a_stored_socket_for_the_current_address_is_taken() {
        let want = at("[fd5e:1:2:fffe::2]:7895");
        assert_eq!(choose(&[(STORED_NAME, Some(want))], want), Some(0));
        assert_eq!(
            choose(
                &[
                    ("other", Some(want)),
                    (STORED_NAME, None),
                    (STORED_NAME, Some(want)),
                ],
                want
            ),
            Some(2),
            "only a listening socket kept under the endpoint's name"
        );
    }

    // spec: INFRA#metadata-endpoint-addressing
    #[test]
    fn a_stored_socket_for_another_address_is_not_taken() {
        let want = at("[fd5e:1:2:fffe::2]:7895");
        assert_eq!(
            choose(&[(STORED_NAME, Some(at("[fd5e:9:9:fffe::2]:7895")))], want),
            None
        );
        assert_eq!(
            choose(&[(STORED_NAME, Some(at("[fd5e:1:2:fffe::2]:80")))], want),
            None
        );
        assert_eq!(choose(&[], want), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_inherited_listener_is_adopted_only_at_its_own_address() {
        let listener = bind(loopback()).unwrap();
        let SocketAddr::V6(bound) = listener.local_addr().unwrap() else {
            unreachable!()
        };
        let inherited = |listener: TcpListener| {
            vec![InheritedSocket {
                name: STORED_NAME.to_owned(),
                fd: listener.into(),
            }]
        };

        let adopted = adopt(inherited(listener), bound).expect("adopted");
        assert_eq!(adopted.local_addr().unwrap(), SocketAddr::V6(bound));

        let mut elsewhere = bound;
        elsewhere.set_port(bound.port().wrapping_add(1));
        assert!(adopt(inherited(adopted), elsewhere).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_socket_that_is_not_listening_is_not_adopted() {
        let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP)).unwrap();
        socket.bind(&SocketAddr::V6(loopback()).into()).unwrap();
        let SocketAddr::V6(bound) = socket.local_addr().unwrap().as_socket().unwrap() else {
            unreachable!()
        };
        let inherited = vec![InheritedSocket {
            name: STORED_NAME.to_owned(),
            fd: socket.into(),
        }];
        assert!(adopt(inherited, bound).is_none());
    }
}
