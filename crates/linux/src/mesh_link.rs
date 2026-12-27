//! The network device that carries containers' traffic to the mesh process and
//! back: a persistent TUN device, which the daemon makes and routes the mesh
//! prefix to, and the mesh process attaches to without any privilege.

use std::{
    fs::{File, OpenOptions},
    io,
    os::fd::{AsRawFd, OwnedFd},
};

use ipnet::IpNet;
use rtnetlink::packet_route::link::{InfoKind, LinkAttribute, LinkFlags, LinkInfo, LinkMessage};
use seedling_core::system::mesh_link::{MESH_LINK, MESH_PREFIX};
use snafu::prelude::*;

use crate::tayga::{self, TaygaError};

/// The most that a packet through the device may hold.
pub const MTU: usize = 1500;

#[derive(Debug, Snafu)]
pub enum MeshLinkError {
    #[snafu(display("{source}"))]
    Netlink { source: TaygaError },
    #[snafu(display("making the network device {MESH_LINK}: {source}"))]
    Make { source: io::Error },
    #[snafu(display("the network device {MESH_LINK} is there and is not a TUN device"))]
    NotTun,
    #[snafu(display("the network device {MESH_LINK} went away as it was made"))]
    Gone,
}

/// Have the device be there, with the mesh prefix routed to it. One that is as
/// it should be is left alone, so that nothing it carries is cut off.
// spec: LINUX#network-interfaces
pub async fn ensure() -> Result<(), MeshLinkError> {
    let handle = tayga::handle().context(NetlinkSnafu)?;
    let find = async || {
        let found = tayga::find_link(&handle, MESH_LINK).await;
        found.context(NetlinkSnafu)
    };
    let link = match find().await? {
        Some(link) => link,
        None => {
            let made = tokio::task::spawn_blocking(make).await;
            made.map_err(io::Error::other)
                .flatten()
                .context(MakeSnafu)?;
            find().await?.context(GoneSnafu)?
        }
    };
    ensure!(is_tun(&link), NotTunSnafu);

    let prefix = IpNet::V6(MESH_PREFIX);
    let routes = tayga::routes_through(&handle, link.header.index);
    let is_up = link.header.flags.contains(LinkFlags::Up);
    if !is_up || !routes.await.context(NetlinkSnafu)?.contains(&prefix) {
        let routed = tayga::route_link(MESH_LINK, &[prefix]).await;
        routed.context(NetlinkSnafu)?;
        tracing::info!(device = MESH_LINK, "routed the mesh prefix to its device");
    }
    Ok(())
}

fn is_tun(link: &LinkMessage) -> bool {
    link.attributes.iter().any(|attribute| match attribute {
        LinkAttribute::LinkInfo(infos) => infos.contains(&LinkInfo::Kind(InfoKind::Tun)),
        _ => false,
    })
}

/// Make the device, for the user this program runs as to attach to.
fn make() -> io::Result<()> {
    let device = attach()?;
    let owner = rustix::process::geteuid().as_raw();
    // SAFETY: the file is open, and each of these takes a number.
    unsafe {
        ioctl::set_owner(device.as_raw_fd(), owner as libc::c_int)?;
        ioctl::set_persistent(device.as_raw_fd(), 1)?;
    }
    // Without this the kernel gives the device an address of its own, and sends
    // what it sends on a network with others in it.
    let addresses = format!("/proc/sys/net/ipv6/conf/{MESH_LINK}/addr_gen_mode");
    if let Err(error) = std::fs::write(&addresses, "1") {
        tracing::debug!("could not write {addresses}: {error}");
    }
    Ok(())
}

/// Attach to the device, each read from which is then one packet, as is each
/// write. Nothing else can attach to it meanwhile.
///
/// Where there is no device this makes one, which goes when it's closed, if the
/// program has the privilege. The mesh process hasn't.
pub fn attach() -> io::Result<OwnedFd> {
    let device: File = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/net/tun")?;
    // SAFETY: a request is valid with every byte of it nothing.
    let mut request: libc::ifreq = unsafe { std::mem::zeroed() };
    for (to, from) in request.ifr_name.iter_mut().zip(MESH_LINK.bytes()) {
        *to = from as libc::c_char;
    }
    request.ifr_ifru.ifru_flags = (libc::IFF_TUN | libc::IFF_NO_PI) as libc::c_short;
    // SAFETY: the file is open, and the request is what this one takes.
    unsafe { ioctl::attach(device.as_raw_fd(), &request)? };
    Ok(device.into())
}

mod ioctl {
    nix::ioctl_write_ptr_bad!(attach, libc::TUNSETIFF, libc::ifreq);
    nix::ioctl_write_int_bad!(
        /// Have the device last beyond whoever is attached to it.
        set_persistent,
        libc::TUNSETPERSIST
    );
    nix::ioctl_write_int_bad!(set_owner, libc::TUNSETOWNER);
}
