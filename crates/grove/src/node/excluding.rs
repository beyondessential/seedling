//! Leaving alone the interfaces that a node does not use by itself.

use std::{collections::BTreeSet, net::SocketAddr};

use super::{Changing, Node, NodeError, dial::Lead};
use crate::{
    address::{Excluded, MAX_OWN, Place},
    id::NodeId,
};

impl Node {
    /// Leave these interfaces alone in place of any before, other than for what
    /// an operator asks for. Every open connection is kept.
    ///
    /// They are left alone even where this fails, which is for not being able
    /// to announce it. Calling this again with the same ones announces what is
    /// still to be, and does nothing where that is as it should be.
    // spec: MPRC#excluded-interfaces
    pub fn exclude(&self, excluded: Excluded) -> Result<(), NodeError> {
        let inner = &self.inner;
        inner.excluded.send_if_modified(|now| {
            let is_new = *now != excluded;
            now.clone_from(&excluded);
            is_new
        });
        {
            let mut changing = inner.changing.lock().unwrap();
            if changing.announces_all_but(&excluded) {
                return Ok(());
            }
            inner.announce(&mut changing)?;
        }
        inner.changed();
        Ok(())
    }
}

impl Changing {
    /// Where this node is by its own account, less what is held by an interface
    /// that it leaves alone. Of more than can be announced, those that were last
    /// time come first.
    // spec: MWIR#announcements
    pub(super) fn announceable_own(&self, excluded: &Excluded) -> Vec<SocketAddr> {
        let own = self.announces.addresses.iter().copied();
        let mut own: Vec<_> = own.filter(|address| !excluded.holds(*address)).collect();
        if own.len() > MAX_OWN {
            let said = self.book.announced(self.primary().node_id());
            let said = said.map_or(&[][..], |said| &said.addresses);
            let place = |address: &SocketAddr| said.iter().position(|one| one == address);
            own.sort_by_key(|address| place(address).unwrap_or(said.len()));
            own.truncate(MAX_OWN);
        }
        own
    }

    /// Where others see this node, other than at an address of its own.
    // spec: MWIR#announcements
    pub(super) fn announceable_learned(&self, excluded: &Excluded) -> Vec<SocketAddr> {
        let learned = self.book.learned().iter().map(|held| held.address);
        learned
            .filter(|address| !self.announces.addresses.contains(address))
            .filter(|address| !excluded.holds(*address))
            .collect()
    }

    /// Whether this node's last announcement gives the addresses it is to give
    /// while it leaves these interfaces alone. One yet to be made does.
    // spec: MPRC#excluded-interfaces
    fn announces_all_but(&self, excluded: &Excluded) -> bool {
        let Some(said) = self.book.announced(self.primary().node_id()) else {
            return true;
        };
        // Being seen at the same addresses in another order is no change.
        let learned: BTreeSet<_> = said.learned.iter().copied().collect();
        let to_be: BTreeSet<_> = self.announceable_learned(excluded).into_iter().collect();
        said.addresses == self.announceable_own(excluded) && learned == to_be
    }

    /// Whether an operator gave an address for a node. The port makes no
    /// difference, since the route is the same.
    // spec: MCON#finding-peers
    pub(super) fn is_given(&self, node: NodeId, address: SocketAddr) -> bool {
        let ip = address.ip().to_canonical();
        let mut given = self.given.get(&node).into_iter().flatten();
        given.any(|place| match place {
            Place::Address(given) => given.ip().to_canonical() == ip,
            Place::Name(_) => false,
        })
    }

    /// Where to try a node that is to be at one of `places`, wherever those were
    /// found. Any name that an operator gave for it is tried beside them, since
    /// that may be what led to one of them.
    // spec: MCON#finding-peers
    pub(super) fn leads_to(
        &self,
        node: NodeId,
        places: impl IntoIterator<Item = Place>,
    ) -> Vec<Lead> {
        let given = self.given.get(&node).into_iter().flatten();
        let names: BTreeSet<_> = given
            .filter(|place| matches!(place, Place::Name(_)))
            .cloned()
            .collect();
        let places = places.into_iter().filter(|place| !names.contains(place));
        let mut leads: Vec<_> = places
            .map(|place| Lead {
                given: matches!(place, Place::Address(address) if self.is_given(node, address)),
                place,
            })
            .collect();
        leads.extend(names.into_iter().map(|place| Lead { place, given: true }));
        leads
    }
}
