//! How a node changes what it holds: what changes is saved first, and seen by
//! nothing until it is.

use super::Changing;
use crate::{
    book::{Judging, Proposal},
    state::StateError,
};

impl Changing {
    /// Save what is proposed, and only then take it up. What else came of the
    /// proposal is given back once it is saved.
    // spec: MPRC#mesh-directory-contents
    pub(super) fn save_with<T, E: From<StateError>>(
        &mut self,
        propose: impl Fn(&Self) -> Result<(Proposal, T), E>,
    ) -> Result<T, E> {
        let (proposal, given) = propose(self)?;
        if proposal.is_nothing() {
            return Ok(given);
        }
        if self.book.has_left() {
            return Err(StateError::save("the node has left this mesh").into());
        }
        if !proposal.changes().is_empty() {
            self.state.save(proposal.changes())?;
        }
        self.book.take_up(proposal);
        Ok(given)
    }

    /// Save what is proposed, and say whether that was anything.
    pub(super) fn save(&mut self, propose: impl Fn(&Self) -> Proposal) -> Result<bool, StateError> {
        self.save_with(|changing| {
            let proposal = propose(changing);
            let is_something = !proposal.is_nothing();
            Ok((proposal, is_something))
        })
    }

    /// Save changes, with whatever they lead to for whom this node trusts.
    pub(super) fn judge<'a, E: From<StateError>>(
        &mut self,
        judging: impl Fn(&Self) -> Result<Judging<'a>, E>,
    ) -> Result<(), E> {
        self.save_with(|changing| {
            let judging = judging(changing)?;
            Ok((changing.book.judge(changing.primary(), judging), ()))
        })
    }
}
