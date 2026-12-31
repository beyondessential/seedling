//! How a node changes what it holds, and reads back what it doesn't keep in
//! memory. What changes is saved first, and seen by nothing until it is.

use super::{Changing, Inner};
use crate::{
    book::{Judging, Proposal, ToPass},
    state::{StateError, Wanted},
    statement::Signed,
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

impl Inner {
    /// The whole of each of these statements that is still kept. It takes as
    /// long as the storage does, and holds nothing else up meanwhile.
    pub(super) fn read(&self, statements: &[ToPass]) -> Result<Vec<Signed>, StateError> {
        let stored = statements.iter().filter(|held| held.whole.is_none());
        let wanted: Vec<_> = stored.map(|held| Wanted::from(&**held)).collect();
        let read = match wanted.is_empty() {
            true => Vec::new(),
            false => {
                let state = self.changing.lock().unwrap().state.clone();
                state.signed(&wanted)?
            }
        };
        let answers_all = read.len() == wanted.len();
        let is_wanted = |(read, wanted): (&Option<Signed>, &Wanted)| {
            read.as_ref().is_none_or(|signed| signed.id() == wanted.id)
        };
        if !answers_all || !read.iter().zip(&wanted).all(is_wanted) {
            return Err(StateError::load("other statements than those asked for"));
        }
        let mut read = read.into_iter();
        let whole = statements.iter().map(|held| match &held.whole {
            Some(signed) => Some(signed.clone()),
            None => read.next().flatten(),
        });
        Ok(whole.flatten().collect())
    }
}
