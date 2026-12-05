//! The metadata endpoint's address, held on the loopback interface.
//!
//! The runtime serves the metadata endpoint itself, so its address has to be
//! one the host delivers locally, whichever pod bridge a connection to it
//! arrives on. An address on the loopback interface is local to every
//! interface, needs no interface of its own to be created or named, and adds
//! no route beyond its own /128 in the local table. The isolation table keeps
//! everything but pod bridges from reaching it.
//!
//! The address is held deprecated, with no preferred lifetime and no expiry,
//! so the kernel never picks it as the source of a connection the host makes
//! elsewhere, while a socket bound to it still accepts connections and
//! answers from it.
//!
//! Nothing removes the address: pods keep running across a restart of the
//! runtime, and their connections to the endpoint with them.

use std::net::Ipv6Addr;

use futures_util::TryStreamExt;
use rtnetlink::{
    Handle,
    packet_route::{
        AddressFamily,
        address::{AddressAttribute, AddressHeaderFlags, AddressMessage, CacheInfo},
    },
};
use snafu::{OptionExt, ResultExt, Snafu};

/// The interface holding the address.
const INTERFACE: &str = "lo";

/// A lifetime the kernel takes as never running out.
const FOREVER: u32 = u32::MAX;

#[derive(Debug, Snafu)]
pub enum EnsureError {
    #[snafu(display("finding the {INTERFACE} interface failed: {source}"))]
    Link { source: rtnetlink::Error },
    #[snafu(display("the {INTERFACE} interface is missing"))]
    NoInterface,
    #[snafu(display("reading the addresses of the {INTERFACE} interface failed: {source}"))]
    Read { source: rtnetlink::Error },
    #[snafu(display("adding {addr}/128 to the {INTERFACE} interface failed: {source}"))]
    Add {
        addr: Ipv6Addr,
        source: rtnetlink::Error,
    },
}

/// Hold `addr` on the loopback interface, unless it is held there already as
/// it should be. Adding replaces an address held otherwise.
// spec: INFRA#metadata-endpoint-addressing
pub(super) async fn ensure(handle: &Handle, addr: Ipv6Addr) -> Result<(), EnsureError> {
    let index = handle
        .link()
        .get()
        .match_name(INTERFACE.to_owned())
        .execute()
        .try_next()
        .await
        .context(LinkSnafu)?
        .context(NoInterfaceSnafu)?
        .header
        .index;

    let mut request = handle
        .address()
        .get()
        .set_link_index_filter(index)
        .set_address_filter(addr.into());
    request.message_mut().header.family = AddressFamily::Inet6;
    let held: Vec<AddressMessage> = request.execute().try_collect().await.context(ReadSnafu)?;
    if held.iter().any(|msg| held_as_wanted(msg, index, addr)) {
        return Ok(());
    }

    let mut request = handle.address().add(index, addr.into(), 128).replace();
    request.message_mut().attributes.push(lifetimes());
    request.execute().await.context(AddSnafu { addr })
}

/// Whether `msg` reports `addr` held on the interface `index` as [`ensure`]
/// adds it: as a /128, and deprecated.
pub(super) fn held_as_wanted(msg: &AddressMessage, index: u32, addr: Ipv6Addr) -> bool {
    msg.header.family == AddressFamily::Inet6
        && msg.header.index == index
        && msg.header.prefix_len == 128
        && msg.header.flags.contains(AddressHeaderFlags::Deprecated)
        && msg
            .attributes
            .iter()
            .any(|attr| *attr == AddressAttribute::Address(addr.into()))
}

/// No preferred lifetime, which holds the address deprecated, and a valid
/// lifetime that never runs out.
pub(super) fn lifetimes() -> AddressAttribute {
    let mut lifetimes = CacheInfo::default();
    lifetimes.ifa_preferred = 0;
    lifetimes.ifa_valid = FOREVER;
    AddressAttribute::CacheInfo(lifetimes)
}
