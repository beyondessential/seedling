//! Sockets kept with systemd across a restart of the runtime, in the service's
//! file descriptor store.

use std::{
    io,
    net::{SocketAddrV6, TcpListener},
    os::fd::{AsFd as _, FromRawFd as _, OwnedFd},
};

use sd_notify::NotifyState;
use seedling_core::{
    runtime::metadata::listener::{self, InheritedSocket},
    system::{BoxError, MetadataSockets},
};

/// The sockets systemd handed this process at start, by the names they were
/// kept under. Read once, at start, before anything else opens a file
/// descriptor; each is closed on exec, so no child inherits it.
pub fn inherited_sockets() -> Vec<InheritedSocket> {
    match sd_notify::listen_fds_with_names() {
        Ok(fds) => fds
            .map(|(fd, name)| InheritedSocket {
                name,
                // SAFETY: systemd passed this descriptor to this process,
                // which `listen_fds_with_names` checked against the
                // descriptors' recipient, and nothing else has taken it.
                fd: unsafe { OwnedFd::from_raw_fd(fd) },
            })
            .collect(),
        Err(e) => {
            tracing::warn!(error = %e, "could not read the sockets systemd handed back; binding afresh");
            Vec::new()
        }
    }
}

/// Binds the metadata endpoint's listener on the host, and keeps it in
/// systemd's file descriptor store.
pub struct SystemdMetadataSockets;

impl MetadataSockets for SystemdMetadataSockets {
    fn bind(&self, addr: SocketAddrV6) -> io::Result<TcpListener> {
        listener::bind(addr)
    }

    // spec: INFRA#metadata-endpoint-addressing
    fn keep(&self, listener: &TcpListener) -> Result<(), BoxError> {
        if std::env::var_os("NOTIFY_SOCKET").is_none() {
            tracing::debug!(
                "not run by systemd; the metadata listener is not kept across a restart"
            );
            return Ok(());
        }
        sd_notify::notify(&[
            NotifyState::FdStoreRemove,
            NotifyState::FdName(listener::STORED_NAME),
        ])?;
        sd_notify::notify_with_fds(
            &[
                NotifyState::FdStore,
                NotifyState::FdName(listener::STORED_NAME),
            ],
            &[listener.as_fd()],
        )?;
        Ok(())
    }
}
