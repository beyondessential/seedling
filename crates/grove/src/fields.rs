//! The fields of the maps that nodes sign and send, and what several hold.

use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

use minicbor::{Decoder, data::Int};

use crate::{
    address::{Description, NamedPort},
    cbor::{self, Encoding, Writer},
    id::NodeId,
    statement::Invalid,
    trust::GivenType,
};

/// The fields of one map, each still encoded.
pub(crate) struct Fields<'a>(BTreeMap<i128, &'a [u8]>);

/// Some fields of a map, each with its key in deterministic encoding.
pub(crate) type Encoded = BTreeMap<Box<[u8]>, Box<[u8]>>;

/// Why a map that another node sent can't be gone by.
// spec: MWIR#unknown-fields
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unread {
    /// It has a field with a negative key, which limits what it says in a way
    /// that isn't known here.
    Limited,
    Undecodable,
}

impl From<Invalid> for Unread {
    fn from(_: Invalid) -> Self {
        Self::Undecodable
    }
}

impl<'a> Fields<'a> {
    /// Read a map that is to be gone by whole or not at all.
    // spec: MWIR#unknown-fields
    pub(crate) fn decode(map: &'a [u8]) -> Result<Self, Unread> {
        let fields = Self::decode_even_limited(map)?;
        match fields.is_limited() {
            true => Err(Unread::Limited),
            false => Ok(fields),
        }
    }

    /// Read a map of which something is made even where it is
    /// [limited](Self::is_limited), which is left to the caller to find.
    // spec: MWIR#unknown-fields
    pub(crate) fn decode_even_limited(map: &'a [u8]) -> Result<Self, Invalid> {
        // spec: MWIR#signed-statements
        if !cbor::is_deterministic(map) {
            return Err(Invalid::Encoding);
        }
        let mut decoder = Decoder::new(map);
        let Ok(Some(len)) = decoder.map() else {
            return Err(Invalid::Encoding);
        };
        let mut fields = BTreeMap::new();
        for _ in 0..len {
            let key: Int = decoder.int().map_err(|_| Invalid::Encoding)?;
            let value = cbor::raw(&mut decoder).ok_or(Invalid::Encoding)?;
            fields.insert(key.into(), value);
        }
        Ok(Self(fields))
    }

    /// Whether it has a field with a negative key, all of which are limits not
    /// known here.
    // spec: MWIR#unknown-fields
    pub(crate) fn is_limited(&self) -> bool {
        self.0.keys().any(|field| *field < 0)
    }

    // spec: MWIR#announcements
    pub(crate) fn addresses(&self, field: i64, most: usize) -> Result<Vec<SocketAddr>, Invalid> {
        let mut addresses = self.readable(field, decode_address)?;
        addresses.truncate(most);
        Ok(addresses)
    }

    /// The first `most` names, less any of those that is no DNS name.
    // spec: MWIR#announcements
    pub(crate) fn names(&self, field: i64, most: usize) -> Result<Vec<NamedPort>, Invalid> {
        let mut names = self.readable(field, decode_name)?;
        names.truncate(most);
        Ok(names.into_iter().flatten().collect())
    }

    pub(crate) fn can_read_every_address(&self, field: i64) -> bool {
        self.list(field, decode_address).is_ok()
    }

    /// Whether every name is of a form known here, a DNS name or not.
    pub(crate) fn can_read_every_name(&self, field: i64) -> bool {
        self.list(field, decode_name).is_ok()
    }

    fn get(&self, field: i64) -> Result<Decoder<'a>, Invalid> {
        self.0
            .get(&field.into())
            .map(|value| Decoder::new(value))
            .ok_or(Invalid::Field)
    }

    pub(crate) fn unsigned(&self, field: i64) -> Result<u64, Invalid> {
        self.get(field)?.u64().map_err(|_| Invalid::Field)
    }

    pub(crate) fn node(&self, field: i64) -> Result<NodeId, Invalid> {
        self.array(field).map(NodeId::from_bytes)
    }

    pub(crate) fn has(&self, field: i64) -> bool {
        self.0.contains_key(&field.into())
    }

    pub(crate) fn nodes(&self, field: i64) -> Result<Vec<NodeId>, Invalid> {
        self.list(field, |item| decode_array(item).map(NodeId::from_bytes))
    }

    /// The items of an array of maps, or why each can't be gone by.
    pub(crate) fn maps(
        &self,
        field: i64,
    ) -> Result<impl Iterator<Item = Result<Self, Unread>> + use<'a>, Invalid> {
        let items = self.items(field)?;
        Ok(items.into_iter().map(Self::decode))
    }

    /// The items of an array of maps, each read as by
    /// [`decode_even_limited`](Self::decode_even_limited).
    pub(crate) fn maps_even_limited(
        &self,
        field: i64,
    ) -> Result<impl Iterator<Item = Result<Self, Invalid>> + use<'a>, Invalid> {
        let items = self.items(field)?;
        Ok(items.into_iter().map(Self::decode_even_limited))
    }

    // spec: MWIR#membership-statements
    pub(crate) fn node_type(&self, field: i64) -> Result<GivenType, Invalid> {
        self.unsigned(field).map(GivenType::from_number)
    }

    /// One that breaks the rules for a description counts as absent.
    // spec: MWIR#announcements
    pub(crate) fn description(&self, field: i64) -> Option<Description> {
        self.get(field).ok()?.str().ok()?.parse().ok()
    }

    pub(crate) fn text(&self, field: i64) -> Result<&'a str, Invalid> {
        self.get(field)?.str().map_err(|_| Invalid::Field)
    }

    pub(crate) fn bytes(&self, field: i64) -> Result<&'a [u8], Invalid> {
        self.get(field)?.bytes().map_err(|_| Invalid::Field)
    }

    pub(crate) fn array<const N: usize>(&self, field: i64) -> Result<[u8; N], Invalid> {
        self.bytes(field)?.try_into().map_err(|_| Invalid::Field)
    }

    /// An array of which every item has to be read.
    // spec: MWIR#unknown-items
    pub(crate) fn list<T>(
        &self,
        field: i64,
        item: impl Fn(&mut Decoder<'a>) -> Result<T, Invalid>,
    ) -> Result<Vec<T>, Invalid> {
        let items = self.items(field)?;
        items
            .into_iter()
            .map(|encoded| item(&mut Decoder::new(encoded)))
            .collect()
    }

    /// The items of an array that can be read, passing over the others.
    // spec: MWIR#unknown-items
    pub(crate) fn readable<T>(
        &self,
        field: i64,
        item: impl Fn(&mut Decoder<'a>) -> Result<T, Invalid>,
    ) -> Result<Vec<T>, Invalid> {
        let items = self.items(field)?;
        Ok(items
            .into_iter()
            .filter_map(|encoded| item(&mut Decoder::new(encoded)).ok())
            .collect())
    }

    /// The items of an array, each still encoded.
    pub(crate) fn items(&self, field: i64) -> Result<Vec<&'a [u8]>, Invalid> {
        let encoded = self.0.get(&field.into()).ok_or(Invalid::Field)?;
        cbor::items(encoded).ok_or(Invalid::Field)
    }

    /// Every field but these, by its key in deterministic encoding.
    pub(crate) fn others(&self, known: &[i64]) -> Encoded {
        let others = self
            .0
            .iter()
            .filter(|(key, _)| !known.iter().any(|known| i128::from(*known) == **key));
        others
            .map(|(key, value)| {
                let key = Int::try_from(*key).expect("it was read as one");
                let key = cbor::encode(|out| out.int(key).map(drop));
                (key.into(), (*value).into())
            })
            .collect()
    }

    /// A map within this one.
    pub(crate) fn map(&self, field: i64) -> Result<Self, Unread> {
        Self::decode(self.0.get(&field.into()).ok_or(Invalid::Field)?)
    }

    /// What `read` makes of a field, or nothing where the map leaves it out.
    pub(crate) fn if_given<T>(
        &self,
        field: i64,
        read: impl FnOnce(&Self, i64) -> Result<T, Invalid>,
    ) -> Result<Option<T>, Invalid> {
        self.has(field).then(|| read(self, field)).transpose()
    }
}

pub(crate) fn decode_array<const N: usize>(decoder: &mut Decoder<'_>) -> Result<[u8; N], Invalid> {
    let bytes = decoder.bytes().map_err(|_| Invalid::Field)?;
    bytes.try_into().map_err(|_| Invalid::Field)
}

/// A name of the right type, or nothing where what it holds is no DNS name.
// spec: MWIR#announcements
fn decode_name(decoder: &mut Decoder<'_>) -> Result<Option<NamedPort>, Invalid> {
    if !matches!(decoder.array(), Ok(Some(2))) {
        return Err(Invalid::Field);
    }
    let name = decoder.str().map_err(|_| Invalid::Field)?;
    let port = decoder.u16().map_err(|_| Invalid::Field)?;
    Ok(name.parse().ok().map(|name| NamedPort { name, port }))
}

// spec: MWIR#announcements
fn decode_address(decoder: &mut Decoder<'_>) -> Result<SocketAddr, Invalid> {
    if !matches!(decoder.array(), Ok(Some(2))) {
        return Err(Invalid::Field);
    }
    let bytes = decoder.bytes().map_err(|_| Invalid::Field)?;
    let ip: IpAddr = if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
        Ipv4Addr::from(v4).into()
    } else if let Ok(v6) = <[u8; 16]>::try_from(bytes) {
        Ipv6Addr::from(v6).into()
    } else {
        return Err(Invalid::Field);
    };
    let port = decoder.u16().map_err(|_| Invalid::Field)?;
    Ok(SocketAddr::new(ip, port))
}

// spec: MWIR#announcements
pub(crate) fn encode_addresses(out: &mut Writer<'_>, addresses: &[SocketAddr]) -> Encoding {
    out.array(addresses.len() as u64)?;
    for address in addresses {
        out.array(2)?;
        match address.ip() {
            IpAddr::V4(ip) => out.bytes(&ip.octets())?,
            IpAddr::V6(ip) => out.bytes(&ip.octets())?,
        };
        out.u16(address.port())?;
    }
    Ok(())
}

// spec: MWIR#announcements
pub(crate) fn encode_names(out: &mut Writer<'_>, names: &[NamedPort]) -> Encoding {
    out.array(names.len() as u64)?;
    for named in names {
        out.array(2)?.str(named.name.as_str())?.u16(named.port)?;
    }
    Ok(())
}
