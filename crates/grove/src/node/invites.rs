//! The invites that a node has issued.

use std::time::{Duration, SystemTime};

use rand::Rng;
use snafu::{Snafu, ensure};
use tracing::error;

use super::{Changing, Inner, Node};
use crate::{
    address::{Place, announceable},
    id::InviteId,
    secret::StealthSecret,
    state::{Asker, Invite, StateError},
    ticket::{Ticket, Token},
    trust::NodeType,
};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// An invite to issue.
// spec: MJN#invites
#[derive(Clone, Debug)]
pub struct Offer {
    /// What the node that takes it up is admitted as.
    pub node_type: NodeType,
    /// From one day to [`Self::LONGEST`].
    pub lasts: Duration,
    /// Where this node can be reached, ahead of what it announces.
    pub places: Vec<Place>,
}

impl Offer {
    pub const SHORTEST: Duration = DAY;
    pub const LONGEST: Duration = Duration::from_secs(30 * 24 * 60 * 60);
}

#[derive(Debug, Snafu)]
pub enum InviteError {
    #[snafu(display("this node cannot admit a node of that type"))]
    NotAllowed,
    #[snafu(display("an invite lasts from 1 to 30 days"))]
    Lasts,
    #[snafu(display("there is no address or name to put in the ticket"))]
    NowhereToGo,
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
}

impl Node {
    /// Issue a ticket, which admits one host.
    // spec: MJN#invites
    pub fn issue_ticket(
        &self,
        offer: Offer,
        asked_by: &Asker,
    ) -> Result<(Invite, Ticket), InviteError> {
        ensure!(
            (Offer::SHORTEST..=Offer::LONGEST).contains(&offer.lasts),
            LastsSnafu
        );
        let issued = {
            let mut changing = self.inner.changing.lock().unwrap();
            // spec: MJN#invites
            let allowed = changing
                .own_type()
                .is_some_and(|own| own.may_admit(offer.node_type));
            ensure!(allowed && offer.node_type.host, NotAllowedSnafu);

            let (given, mut names) = Place::split(offer.places);
            let announces = &changing.announces;
            let excluded = self.inner.excluded.borrow().clone();
            let addresses = given
                .into_iter()
                .filter(|address| !excluded.holds(*address))
                .chain(changing.announceable_own(&excluded))
                .chain(changing.announceable_learned(&excluded));
            for name in &announces.names {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
            let ticket = Ticket {
                node: changing.primary().node_id(),
                addresses: announceable(addresses),
                names,
                token: Token::generate(),
                secret: StealthSecret::generate(),
            };
            ensure!(
                !(ticket.addresses.is_empty() && ticket.names.is_empty()),
                NowhereToGoSnafu
            );
            let mut id = [0; InviteId::LEN];
            rand::rng().fill_bytes(&mut id);
            let issued_at = SystemTime::now();
            let invite = Invite {
                id: InviteId::from_bytes(id),
                token: ticket.token.clone(),
                secret: ticket.secret.clone(),
                node_type: offer.node_type,
                issued_at,
                expires_at: issued_at + offer.lasts,
                held_for: None,
            };
            changing.save(|changing| changing.book.hold_invite(invite.clone(), asked_by))?;
            (invite, ticket)
        };
        self.inner.changed();
        Ok(issued)
    }

    /// The invites that are still good, the soonest to expire first.
    pub fn invites(&self) -> Vec<Invite> {
        let changing = self.inner.changing.lock().unwrap();
        let mut invites: Vec<_> = changing.live_invites().cloned().collect();
        invites.sort_by_key(|invite| invite.expires_at);
        invites
    }

    /// Cancel an invite, and say whether there was one.
    // spec: MJN#invites
    pub fn cancel_invite(&self, id: InviteId, asked_by: &Asker) -> Result<bool, StateError> {
        let cancelled = {
            let mut changing = self.inner.changing.lock().unwrap();
            changing.live_invites().any(|invite| invite.id == id)
                && changing.save(|changing| changing.book.end_invite(id, Some(asked_by)))?
        };
        self.inner.changed();
        Ok(cancelled)
    }
}

impl Invite {
    /// By the clock of the signer that issued it.
    // spec: MJN#invites
    pub(super) fn is_live(&self) -> bool {
        SystemTime::now() < self.expires_at
    }
}

impl Changing {
    pub(super) fn live_invites(&self) -> impl Iterator<Item = &Invite> {
        self.book.invites().filter(|invite| invite.is_live())
    }
}

impl Inner {
    /// Forget the invites that have expired.
    pub(super) fn drop_expired(&self) {
        self.forget_invites("could not forget an invite that has expired", |invite| {
            !invite.is_live()
        });
    }

    /// Forget each invite that is over, with what to log should that fail.
    pub(super) fn forget_invites(&self, failing: &str, is_over: impl Fn(&Invite) -> bool) {
        let forgotten = {
            let mut changing = self.changing.lock().unwrap();
            let over = changing.book.invites().filter(|invite| is_over(invite));
            let over: Vec<_> = over.map(|invite| invite.id).collect();
            if over.is_empty() {
                return;
            }
            over.into_iter().try_for_each(|id| {
                let ended = changing.save(|changing| changing.book.end_invite(id, None));
                ended.map(drop)
            })
        };
        if let Err(error) = forgotten {
            error!("{failing}: {error}");
        }
        self.changed();
    }
}
