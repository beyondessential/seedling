//! How a node changes what it holds, and reads back what it doesn't keep in
//! memory. What changes is saved first, and seen by nothing until it is.

use std::sync::Arc;

use tokio::time::Instant;
use tracing::error;

use super::{Changing, Inner, Node};
use crate::{
    book::{Judging, Proposal, ToPass},
    state::{SaveError, Saved, Since, StateError, Wanted},
    statement::{AnnouncementNumber, Signed},
    transport::Closing,
};

/// How often to work out a change again for other processes having saved first.
/// One of them has got through each time, so there is nothing to wait for.
const MOST_ROUNDS: usize = 32;

impl Node {
    /// Take in what other processes of this node have saved, and act on it. This
    /// is for a program whose [state](crate::state::State) is shared, to call
    /// soon after each time that another process saves.
    // spec: MIDN#counters
    pub fn look_again(&self) -> Result<(), StateError> {
        let looked = self.inner.changing.lock().unwrap().catch_up();
        self.inner.caught_up();
        looked.map(drop)
    }
}

impl Changing {
    /// Save what is proposed, and only then take it up. What else came of the
    /// proposal is given back once it is saved.
    // spec: MPRC#mesh-directory-contents
    pub(super) fn save_with<T, E: From<StateError>>(
        &mut self,
        propose: impl Fn(&Self) -> Result<(Proposal, T), E>,
    ) -> Result<T, E> {
        for _ in 0..MOST_ROUNDS {
            let (proposal, given) = propose(self)?;
            if proposal.is_nothing() {
                return Ok(given);
            }
            if self.book.has_left() {
                return Err(StateError::save("the node has left this mesh").into());
            }
            if !proposal.changes().is_empty() {
                match self.state.save(proposal.changes(), Some(self.saved_at)) {
                    Ok(revision) => self.saved_at = revision,
                    Err(SaveError::Outdated) => {
                        self.catch_up()?;
                        continue;
                    }
                    Err(SaveError::Failed { source }) => return Err(source.into()),
                }
            }
            self.book.take_up(proposal);
            return Ok(given);
        }
        Err(StateError::save("other processes of the node keep saving first").into())
    }

    /// Take up what other processes of this node have saved, and say whether
    /// there was anything. What follows from it for the rest of the node is
    /// still [to be done](Inner::caught_up).
    // spec: MIDN#counters
    pub(super) fn catch_up(&mut self) -> Result<bool, StateError> {
        if self.book.has_left() {
            return Ok(false);
        }
        let announced = self.last_announced();
        let mut new = Vec::new();
        let since = self
            .state
            .since(self.saved_at, &mut |change| new.push(change))?;
        match since {
            Since::Upto(revision) if revision == self.saved_at => return Ok(false),
            Since::Upto(revision) => {
                self.book.catch_up(&new);
                self.saved_at = revision;
            }
            Since::Unknown => {
                let mut saved = Saved::default();
                let revision = self.state.load(&mut |change| saved.apply(&change))?;
                self.book.catch_up_with(saved)?;
                self.saved_at = revision;
            }
        }
        if self.last_announced() != announced {
            self.announced_at = Instant::now();
        }
        let sorted = self.sort_keys();
        // However it was come upon, and even where it can't be gone on from.
        self.taken_up = true;
        self.others_saved.notify_one();
        sorted?;
        Ok(true)
    }

    fn last_announced(&self) -> Option<AnnouncementNumber> {
        let said = self.book.announced(self.book.primary());
        said.map(|said| said.number)
    }

    /// Have the keys held here be those of the identities that the node has, in
    /// the same order.
    // spec: MIDN#several-identities
    pub(super) fn sort_keys(&mut self) -> Result<(), StateError> {
        if self.book.has_left() {
            return Ok(());
        }
        if self.identity(self.book.primary()).is_none() {
            self.book.abandon();
            let why =
                "another process has made an identity the primary one that this one has no key for";
            return Err(StateError::load(why));
        }
        let mut before = std::mem::take(&mut self.identities);
        for node in self.book.identities() {
            let at = before.iter().position(|key| key.node_id() == *node);
            match at {
                Some(at) => self.identities.push(before.swap_remove(at)),
                None => {
                    error!(%node, "another process has given the node an identity that this one has no key for")
                }
            }
        }
        for gone in before {
            self.credentials.remove(&gone.node_id());
        }
        Ok(())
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
    /// Go on from what has been taken up of what other processes of the node
    /// saved, where that hasn't been done. It has been by the time this returns.
    pub(super) fn caught_up(&self) {
        let _going_on = self.going_on.lock().unwrap();
        let has_left = {
            let mut changing = self.changing.lock().unwrap();
            if !std::mem::take(&mut changing.taken_up) {
                return;
            }
            changing.book.has_left()
        };
        // The other process has left the mesh, for all of them.
        // spec: MJN#leaving
        if has_left {
            self.transport.close(Closing::Again);
            return;
        }
        self.judged();
    }

    /// Go on from it however it was come upon, a change of this node's own that
    /// found the other had saved first among the ways.
    pub(super) async fn follow_others(self: Arc<Self>) {
        let others_saved = self.changing.lock().unwrap().others_saved.clone();
        loop {
            others_saved.notified().await;
            self.caught_up();
        }
    }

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
