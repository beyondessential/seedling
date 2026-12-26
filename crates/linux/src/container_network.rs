//! Sockets in the networks of running containers.

use std::{fs::File, io, os::fd::AsFd};

use rustix::thread::{LinkNameSpaceType, move_into_link_name_space};
use seedling_core::system::{BoxError, BoxFuture, ContainerNetworks, NetworkSockets};
use tokio::sync::oneshot;

/// The networks of the host's containers, found through their processes.
pub struct HostContainerNetworks;

impl ContainerNetworks for HostContainerNetworks {
    fn sockets(&self, pid: u32) -> BoxFuture<'_, Result<NetworkSockets, BoxError>> {
        Box::pin(async move {
            // Joining a network namespace moves the calling thread, so it is
            // done on a thread that ends straight after, never on one the
            // async runtime goes on using.
            let (tx, rx) = oneshot::channel();
            std::thread::Builder::new()
                .name("container-net".to_owned())
                .spawn(move || {
                    let _ = tx.send(sockets_in(pid));
                })?;
            Ok(rx.await??)
        })
    }
}

/// Move the calling thread into the network of the process `pid` for good, and
/// make sockets there.
fn sockets_in(pid: u32) -> io::Result<NetworkSockets> {
    let namespace = File::open(format!("/proc/{pid}/ns/net"))?;
    move_into_link_name_space(namespace.as_fd(), Some(LinkNameSpaceType::Network))?;
    NetworkSockets::create()
}

#[cfg(test)]
mod tests {
    use std::{
        net::{Ipv6Addr, SocketAddr},
        path::PathBuf,
        process::{Child, Command},
        time::{Duration, Instant},
    };

    use super::*;

    /// A process in a network of its own, whose loopback is down.
    struct Isolated(Child);

    impl Isolated {
        fn start() -> Self {
            let child = Command::new("unshare")
                .args(["--net", "sleep", "60"])
                .spawn()
                .unwrap();
            let isolated = Self(child);
            let give_up_at = Instant::now() + Duration::from_secs(10);
            while network_of(&isolated.0.id().to_string()) == network_of("self") {
                assert!(Instant::now() < give_up_at, "no network namespace was made");
                std::thread::sleep(Duration::from_millis(10));
            }
            isolated
        }
    }

    impl Drop for Isolated {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn network_of(process: &str) -> PathBuf {
        std::fs::read_link(format!("/proc/{process}/ns/net")).unwrap()
    }

    // spec: INFRA#runtime-endpoint-checks
    #[tokio::test]
    #[ignore = "needs root in the user namespace, as `podman unshare` gives"]
    async fn sockets_are_in_the_network_of_the_process_and_the_caller_stays_in_its_own() {
        let listener = tokio::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let isolated = Isolated::start();
        let before = network_of("thread-self");

        let own = NetworkSockets::create().unwrap();
        own.tcp.connect(addr).await.unwrap();
        own.udp.connect(addr).unwrap();

        let other = HostContainerNetworks
            .sockets(isolated.0.id())
            .await
            .unwrap();
        let no_address = io::ErrorKind::AddrNotAvailable;
        assert_eq!(
            other.tcp.connect(addr).await.unwrap_err().kind(),
            no_address
        );
        assert_eq!(other.udp.connect(addr).unwrap_err().kind(), no_address);

        assert_eq!(network_of("thread-self"), before);
    }

    #[tokio::test]
    #[ignore = "needs root in the user namespace, as `podman unshare` gives"]
    async fn a_process_that_has_ended_has_no_network() {
        let isolated = Isolated::start();
        let pid = isolated.0.id();
        drop(isolated);
        assert!(HostContainerNetworks.sockets(pid).await.is_err());
    }
}
