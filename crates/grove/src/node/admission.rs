//! Joining another host by a ticket, and answering a host that presents one.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    sync::Arc,
    time::Duration,
};

use snafu::{OptionExt, Snafu, ensure};
use tokio::time::timeout;
use tracing::{debug, error};

use self::wire::{Answer, Giving, Grant, Request, Side, read_map};
use super::{
    ChangeError, Changing, Inner, Node, NodeError,
    connection::{End, Failure, Shaken},
    dial::{ATTEMPTS, RECOVERING},
    streams::{self, Passed},
};
use crate::{
    address::{Place, mesh_address},
    book::Judging,
    fields::Unread,
    id::{InviteId, NodeId},
    key::IdentityKey,
    state::{Asker, Change, Contact, Happening, HeldSecret, Invite, ReachedAddress, StateError},
    statement::{Admission, Content, Membership, SecretStatement},
    ticket::Ticket,
    transport::{Arrival, Closing},
    trust::{NodeType, Standing},
};

#[cfg(fuzzing)]
pub(crate) use self::wire::{Answer as AdmissionAnswer, Head, Request as AdmissionRequest};
pub use self::wire::{Host, Refusal};

mod wire;

/// How long to wait for the other end's next words, and for it to close the
/// connection at the end.
// spec: MWIR#admission
const SILENCE: Duration = Duration::from_secs(30);

/// What came of redeeming a ticket.
// spec: MSHM#joining
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redeemed {
    pub outcome: Outcome,
    /// The node that issued the ticket.
    pub node: NodeId,
    /// The host nodes that it trusts and this one did not.
    pub hosts: Vec<Host>,
    /// How many device nodes it trusts.
    pub devices: u64,
    /// The host nodes that this one has removed because the other had.
    // spec: MJN#joining-two-hosts
    pub removed: Vec<NodeId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The two nodes have admitted each other.
    Joined,
    /// They trusted each other already, and this node now holds what it lacked.
    Renewed,
    /// Nothing has changed, since an operator has to agree to it first.
    Unconfirmed,
}

/// Where a node looked for the one that issued a ticket, going by the ticket.
// spec: MSHM#joining
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sought {
    /// A name is among these where one of the addresses it led to was tried, or
    /// where it led to none.
    pub tried: Vec<Place>,
    /// The addresses not tried, each with the index of the excluded interface
    /// that it leads over.
    pub left_out: BTreeMap<SocketAddr, u32>,
}

/// Why redeeming a ticket came to nothing.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum JoinError {
    #[snafu(display("the ticket is one that this node issued"))]
    Own,
    #[snafu(display("nothing answered at any address in the ticket"))]
    NoAnswer { sought: Sought },
    #[snafu(display("the connection was lost before both nodes were done"))]
    CutOff { sought: Sought },
    #[snafu(display("the other node refused"))]
    RefusedByPeer { refusal: Refusal },
    /// One of the two said something that the other's version doesn't know.
    // spec: MWIR#versions-that-do-not-work-together
    #[snafu(display("the two nodes run versions that do not work together"))]
    Incompatible,
    #[snafu(display("this node refused"))]
    RefusedHere { refusal: Refusal },
    #[snafu(display("the node that answered was refused: {reason}"))]
    Unacceptable { reason: String },
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
    #[snafu(display("{source}"), context(false))]
    Node { source: NodeError },
}

impl JoinError {
    /// Being cut off, before it is known here where the other node was sought.
    fn cut_off() -> Self {
        Self::CutOff {
            sought: Sought::default(),
        }
    }

    /// How to close the connection that it came of.
    // spec: MWIR#admission
    fn closing(&self) -> Closing {
        match self {
            Self::Incompatible => Closing::Incompatible,
            _ => Closing::Refused,
        }
    }

    /// The same, with where the other node was sought put in.
    fn having(mut self, sought: Sought) -> Self {
        if let Self::NoAnswer { sought: at } | Self::CutOff { sought: at } = &mut self {
            *at = sought;
        }
        self
    }
}

/// An admission under way, which a node does one at a time.
pub(super) struct Joining {
    number: u64,
    /// Whoever has presented a ticket to this node. It can start over, which
    /// nobody else can until this ends.
    redeemer: Option<NodeId>,
}

/// Keeps other admissions from starting for as long as this lasts, since what
/// each end is to do rests on whom both trust.
struct Holding {
    inner: Arc<Inner>,
    number: u64,
}

impl Drop for Holding {
    fn drop(&mut self) {
        let joining = &mut self.inner.changing.lock().unwrap().joining;
        // Another attempt by the same node may have taken its place.
        joining.take_if(|joining| joining.number == self.number);
    }
}

/// A connection under a ticket's secret, closed once it is dropped. Several can
/// be opened at once to reach one node, and only one is wanted.
struct Candidate(Shaken);

impl Candidate {
    fn close(&self, closing: Closing) {
        self.0.quic.close(closing.code(), b"");
    }

    fn peer(&self) -> NodeId {
        self.0.shown.identity.node_id()
    }

    /// Where the other end is, to be reached there again.
    fn contact(&self, before: Option<&Contact>) -> Change {
        let address = ReachedAddress {
            address: self.0.address,
            local: self.0.is_local,
        };
        Change::Contact {
            node: self.peer(),
            contact: before.cloned().unwrap_or_default().and_at(address),
        }
    }

    /// How the connection ended, if it has.
    fn end(&self) -> Option<End> {
        self.0.quic.close_reason().map(|error| End::of(&error))
    }

    /// Wait for the other end to close the connection.
    async fn closed(&self) -> Option<End> {
        let closed = timeout(SILENCE, self.0.quic.closed()).await;
        closed.ok().map(|error| End::of(&error))
    }
}

impl Drop for Candidate {
    fn drop(&mut self) {
        self.close(Closing::OutOfUse);
    }
}

/// Who redeems a ticket, and to what end.
struct Redeeming<'a> {
    ticket: &'a Ticket,
    /// The identity that the other node is to admit.
    local: NodeId,
    /// The key of that identity, where it is one this node hasn't got yet.
    further: Option<Arc<IdentityKey>>,
    /// The hosts that an operator has agreed to join.
    confirmed: &'a BTreeSet<NodeId>,
    asked_by: &'a Asker,
}

/// How far one try at redeeming a ticket got.
enum Tried {
    Done(Redeemed),
    /// The other end has seen a higher counter than this node's, which has gone
    /// past it since.
    CounterBehind,
}

/// What an end of an admission has to go on once both have said whom they
/// trust.
struct Meeting<'a> {
    candidate: &'a Candidate,
    was_alone: bool,
    given: &'a Grant,
    /// What to admit the other end as, unless it is trusted already.
    admit_as: NodeType,
    /// The secret both are to have, where this node hasn't got it so.
    secret: Option<HeldSecret>,
    /// Whatever else is to be saved.
    changes: Vec<Change>,
    asked_by: &'a Asker,
}

impl Node {
    /// Whether this node is in a mesh of one.
    // spec: MJN#mesh-of-one
    pub fn is_alone(&self) -> bool {
        self.inner.changing.lock().unwrap().is_alone()
    }

    /// Redeem a ticket that another node issued, after which each has admitted
    /// the other. Where both trust other hosts, `confirmed` has to have those of
    /// the other node.
    // spec: MJN#joining-two-hosts
    pub async fn redeem(
        &self,
        ticket: &Ticket,
        confirmed: &BTreeSet<NodeId>,
        asked_by: &Asker,
    ) -> Result<Redeemed, JoinError> {
        let local = self.inner.changing.lock().unwrap().primary().node_id();
        self.inner
            .redeem(Redeeming {
                ticket,
                local,
                further: None,
                confirmed,
                asked_by,
            })
            .await
    }

    /// Have a new identity of this node admitted by redeeming a ticket for the
    /// mesh it's in. The key has to be kept already, and is to be discarded if
    /// this fails.
    // spec: MIDN#several-identities
    pub async fn redeem_for(
        &self,
        identity: IdentityKey,
        ticket: &Ticket,
        asked_by: &Asker,
    ) -> Result<Redeemed, JoinError> {
        let further = Arc::new(identity);
        let local = further.node_id();
        {
            let mut changing = self.inner.changing.lock().unwrap();
            self.inner.renew(&mut changing, &further, None)?;
        }
        let redeemed = self
            .inner
            .redeem(Redeeming {
                ticket,
                local,
                further: Some(further),
                confirmed: &BTreeSet::new(),
                asked_by,
            })
            .await;
        let changing = &mut *self.inner.changing.lock().unwrap();
        if changing.identity(local).is_none() {
            changing.credentials.remove(&local);
        }
        redeemed
    }

    /// Admit a further identity of this node's own, which has to be a host
    /// signer. The key has to be kept already.
    ///
    /// Where [several processes](crate::state::State#several-processes) run the
    /// node, the others have to be given the key in this way too.
    // spec: MIDN#several-identities
    pub fn admit_own(&self, identity: IdentityKey, asked_by: &Asker) -> Result<(), ChangeError> {
        let identity = Arc::new(identity);
        let node = identity.node_id();
        {
            let mut changing = self.inner.changing.lock().unwrap();
            if changing.is_host_signer() && changing.identity(node).is_some() {
                return Ok(());
            }
            changing.judge(|changing| {
                if !changing.is_host_signer() {
                    return Err(ChangeError::NotHostSigner);
                }
                if changing.book.is_own(node) {
                    return Ok(Judging::default());
                }
                let node_type = NodeType::HOST_SIGNER;
                Ok(Judging {
                    changes: changing.with_identity(node, node_type, asked_by),
                    says: vec![Membership {
                        admits: vec![Admission::new(node, node_type)],
                        ..Membership::default()
                    }],
                    asked_by,
                    ..Judging::default()
                })
            })?;
            changing.identities.push(identity.clone());
            changing.sort_keys()?;
            self.inner.introduce(&mut changing, &identity);
        }
        self.inner.judged();
        Ok(())
    }
}

impl Changing {
    /// Whether this is the only node of its mesh, as far as it knows.
    // spec: MJN#mesh-of-one
    pub(super) fn is_alone(&self) -> bool {
        self.book.others().next().is_none()
    }

    /// What holds an identity that is being admitted.
    fn with_identity(&self, node: NodeId, node_type: NodeType, asked_by: &Asker) -> Vec<Change> {
        let admitted = Happening::NodeAdmitted {
            node,
            node_type,
            invite: None,
        };
        vec![
            Change::Identities([self.book.identities(), &[node]].concat()),
            Change::happened(admitted, asked_by),
        ]
    }

    /// Why this node would not admit another, if it wouldn't.
    fn objection(&self, peer: NodeId) -> Option<Refusal> {
        let view = self.book.view();
        // spec: MJN#admission
        let removed = match view.standing(peer) {
            Standing::Removed | Standing::Departed => true,
            Standing::Trusted(_) | Standing::Unknown => {
                let own = self.book.primary();
                let removals = self.book.statements().removals_of(view, own, peer);
                !removals.is_empty()
            }
        };
        if removed {
            return Some(Refusal::Removed);
        }
        // spec: MADR#mesh-addresses
        let wanted = mesh_address(peer);
        let is_taken = |other| other != peer && mesh_address(other) == wanted;
        (view.known().any(is_taken) || self.identities().any(is_taken))
            .then_some(Refusal::AddressTaken)
    }

    pub(super) fn identities(&self) -> impl Iterator<Item = NodeId> {
        self.identities.iter().map(|identity| identity.node_id())
    }

    /// What admits the other end, and takes up all that it gives, together.
    // spec: MJN#joining-two-hosts
    // spec: MWIR#admission-grants
    fn admitting<'a>(&self, meeting: Meeting<'a>) -> Judging<'a> {
        let Meeting {
            candidate,
            was_alone,
            given,
            admit_as,
            secret,
            mut changes,
            asked_by,
        } = meeting;
        let peer = candidate.peer();
        let own = self.book.primary();
        let mut says = Membership::default();
        let statements = self.book.statements();
        let is_admitted = statements
            .admissions_by(own)
            .any(|(_, said)| said.node == peer);
        if !is_admitted {
            let node_type = self.book.standing(peer).trusted().unwrap_or(admit_as);
            says.admits.push(Admission::new(peer, node_type));
        }
        if was_alone {
            says.removes = self.book.adopted(&given.statements, &says, peer);
        }

        if let Some(secret) = secret {
            if was_alone {
                let discarded = self.book.secrets().iter().map(|held| held.secret.id());
                let discarded = discarded.filter(|id| *id != secret.secret.id());
                changes.extend(discarded.map(Change::Retired));
            }
            changes.push(Change::Secret(secret));
        }
        changes.push(candidate.contact(self.book.contact(peer)));
        changes.extend(self.book.new_among(given.statements.clone()));
        Judging {
            changes,
            says: says.in_parts(Vec::new()),
            asked_by,
            ..Judging::default()
        }
    }

    /// The current stealth secret, with a statement of it by this node where one
    /// is wanted and it may sign one.
    // spec: MWIR#admission-grants
    fn own_secret(&self, stated: bool) -> Option<HeldSecret> {
        let held = self.book.current_secret()?.clone();
        let own = self.book.primary();
        let is_own = |held: &HeldSecret| {
            let signed = held.signed.as_ref();
            signed.is_some_and(|signed| signed.statement.signer() == own)
        };
        if !stated || is_own(&held) || !self.is_host_signer() {
            return Some(held);
        }
        let signed = self.sign(Content::Secret(SecretStatement {
            number: held.number,
            secret: held.secret.clone(),
        }));
        Some(HeldSecret {
            signed: Some(signed),
            ..held
        })
    }

    /// Whether the statement that came with a secret is one that the nodes of
    /// this mesh will go by. Where it isn't, it is [`Unread::Limited`] if a
    /// signer that is trusted stated it in a way that can't be read here.
    // spec: MWIR#admission-grants
    fn check_stated(
        &self,
        secret: &HeldSecret,
        unread: &BTreeSet<NodeId>,
        peer: NodeId,
        peer_type: NodeType,
    ) -> Result<(), Unread> {
        let is_trusted = |signer| {
            let standing = self.book.standing(signer).trusted();
            standing.or((signer == peer).then_some(peer_type)) == Some(NodeType::HOST_SIGNER)
        };
        let signed = secret.signed.as_ref();
        match signed.filter(|signed| is_trusted(signed.statement.signer())) {
            Some(signed) if signed.statement.understood().is_some() => Ok(()),
            // spec: MWIR#admission
            Some(_) => Err(Unread::Limited),
            None if unread.iter().copied().any(is_trusted) => Err(Unread::Limited),
            None => Err(Unread::Undecodable),
        }
    }
}

/// Which of two current stealth secrets is that of the mesh that has both.
// spec: MCON#rotation
fn goes_ahead(one: &HeldSecret, other: &HeldSecret) -> bool {
    one.number > other.number || one.number == other.number && one.secret < other.secret
}

impl Inner {
    /// Keep other admissions from starting until what this returns is dropped.
    fn start_joining(
        self: &Arc<Self>,
        changing: &mut Changing,
        redeemer: Option<NodeId>,
    ) -> Holding {
        let number = self.next_connection();
        changing.joining = Some(Joining { number, redeemer });
        Holding {
            inner: self.clone(),
            number,
        }
    }

    /// Give mesh keys to an identity that has just been taken on.
    fn introduce(&self, changing: &mut Changing, identity: &Arc<IdentityKey>) {
        let known = changing.credentials.contains_key(&identity.node_id());
        let introduced = match known {
            true => Ok(()),
            false => self.renew(changing, identity, None).map(drop),
        };
        if let Err(error) = introduced.and_then(|()| self.announce(changing)) {
            // It is heard of when the mesh keys are next renewed.
            error!("could not introduce a new identity of this node: {error}");
        }
    }

    /// Wait for the other end to refuse this node's counter.
    // spec: MWIR#counter-refusals
    async fn counter_refused(&self, candidate: &Candidate) {
        loop {
            let statement = streams::receive_refusal(&candidate.0.quic).await;
            if self.hear_refusal(candidate.0.local, &statement).await {
                return;
            }
        }
    }

    async fn redeem(self: &Arc<Self>, redeeming: Redeeming<'_>) -> Result<Redeemed, JoinError> {
        let ticket = redeeming.ticket;
        let _holding = {
            let changing = &mut *self.changing.lock().unwrap();
            ensure!(changing.identity(ticket.node).is_none(), OwnSnafu);
            let refusal = Refusal::Busy;
            ensure!(
                changing.joining.is_none() && !changing.is_leaving(),
                RefusedHereSnafu { refusal }
            );
            self.start_joining(changing, None)
        };

        let mut sought = Sought::default();
        let redeemed = self.seek_issuer(&redeeming, &mut sought).await;
        redeemed.map_err(|error| error.having(sought))
    }

    /// Redeem a ticket wherever it says that its issuer is, and tell where that
    /// was sought last.
    async fn seek_issuer(
        self: &Arc<Self>,
        redeeming: &Redeeming<'_>,
        sought: &mut Sought,
    ) -> Result<Redeemed, JoinError> {
        let ticket = redeeming.ticket;
        let addresses = ticket.addresses.iter().copied().map(Place::Address);
        let names = ticket.names.iter().cloned().map(Place::Name);
        let leads = {
            let changing = self.changing.lock().unwrap();
            changing.leads_to(ticket.node, addresses.chain(names))
        };
        let secrets = [ticket.secret.clone()];
        for attempt in 0..ATTEMPTS {
            tokio::time::sleep(RECOVERING * attempt).await;
            let (inner, node, local) = (self.clone(), ticket.node, redeeming.local);
            let open = move |address, secret| {
                let inner = inner.clone();
                async move {
                    // spec: MWIR#connection-opening
                    let shaken = inner.call(address, secret, local, Some(node)).await?;
                    Ok(Candidate(shaken))
                }
            };
            let raced = self.race(&secrets, Some(node), &leads, open).await;
            *sought = Sought {
                tried: raced.places,
                left_out: raced.left_out,
            };
            // spec: MSHM#joining
            if raced.outcome.is_err() && raced.is_incompatible == Some(true) {
                self.note_versions(ticket.node, false);
                return IncompatibleSnafu.fail();
            }
            let candidate = raced.outcome?;
            match self.check_counter(&candidate.0).await {
                Ok(()) => {}
                Err(Failure::CounterBehind { .. }) => continue,
                Err(failure) => return Err(failure.into()),
            }

            let tried = tokio::select! {
                tried = self.ask(redeeming, &candidate) => tried,
                () = self.counter_refused(&candidate) => Ok(Tried::CounterBehind),
            };
            match tried {
                Ok(Tried::Done(redeemed)) => return Ok(redeemed),
                Ok(Tried::CounterBehind) => {}
                Err(error) => {
                    let error = match candidate.end() {
                        Some(End::Incompatible) => JoinError::Incompatible,
                        _ => error,
                    };
                    if let JoinError::Incompatible = error {
                        self.note_versions(candidate.peer(), false);
                    }
                    candidate.close(error.closing());
                    return Err(error);
                }
            }
        }
        Err(JoinError::cut_off())
    }

    /// Present a ticket, and go on from what the other end answers.
    // spec: MWIR#admission-request
    async fn ask(
        self: &Arc<Self>,
        redeeming: &Redeeming<'_>,
        candidate: &Candidate,
    ) -> Result<Tried, JoinError> {
        let peer = candidate.peer();
        let ours = {
            let changing = self.changing.lock().unwrap();
            if let Some(refusal) = changing.objection(peer) {
                return RefusedHereSnafu { refusal }.fail();
            }
            Side::of(&changing)
        };
        let request = Request {
            token: redeeming.ticket.token.as_bytes().to_vec(),
            side: ours.clone(),
        };
        let opened = timeout(SILENCE, async {
            let (mut send, receive) = streams::open_admission(&candidate.0.quic).await?;
            send.write_raw(&request.encode()).await?;
            std::io::Result::Ok((send, receive))
        });
        let (mut send, mut receive) = opened
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(JoinError::cut_off)?;
        let answer = timeout(SILENCE, read_map(&mut receive))
            .await
            .ok()
            .flatten();
        let answer = Answer::decode(&answer.ok_or_else(JoinError::cut_off)?);
        // spec: MWIR#versions-that-do-not-work-together
        self.note_versions(peer, true);
        let (theirs, node_type) = match answer {
            Ok(Answer::Accepted { side, node_type }) => (side, node_type),
            Ok(Answer::Refused(refusal)) => {
                candidate.close(Closing::Again);
                return RefusedByPeerSnafu { refusal }.fail();
            }
            Err(Unread::Limited) => return IncompatibleSnafu.fail(),
            Err(Unread::Undecodable) => {
                return UnacceptableSnafu { reason: MISPOKE }.fail();
            }
        };

        let (mut redeemed, grant) = {
            let changing = self.changing.lock().unwrap();
            let agreed = changing.agree(redeeming, peer, &ours, &theirs, node_type)?;
            if agreed.outcome == Outcome::Unconfirmed {
                candidate.close(Closing::Again);
                return Ok(Tried::Done(agreed));
            }
            let both_have_others = !ours.is_alone() && !theirs.is_alone();
            let secret = match ours.is_alone() {
                true => None,
                false => changing.own_secret(both_have_others),
            };
            (agreed, Giving::to(&changing, peer, secret))
        };
        let sent = self.write_grant(&grant, &mut send).await;
        sent.ok_or_else(JoinError::cut_off)?;
        let given = Grant::read(&mut receive, Some([peer, redeeming.local])).await;
        let given = given.map_err(|unread| match unread {
            Unread::Limited => JoinError::Incompatible,
            Unread::Undecodable => JoinError::cut_off(),
        })?;
        redeemed.removed = {
            let changing = &mut *self.changing.lock().unwrap();
            let secret = changing.taken_from_issuer(&grant, &given, peer, &theirs)?;
            changing.join(
                redeeming,
                candidate,
                ours.is_alone(),
                given,
                secret,
                redeemed.outcome,
            )?
        };
        if let Some(identity) = &redeeming.further {
            self.introduce(&mut self.changing.lock().unwrap(), identity);
        }
        self.judged();
        self.secrets_changed();
        candidate.close(Closing::Again);
        self.come_back(peer, candidate);
        Ok(Tried::Done(redeemed))
    }

    /// Connect to a node under the secret that both now have.
    // spec: MWIR#admission-grants
    fn come_back(self: &Arc<Self>, peer: NodeId, candidate: &Candidate) {
        let connected = self.changing.lock().unwrap().connected().contains(&peer);
        if !connected {
            self.spawn(self.clone().reconnect(peer, Some(candidate.0.address)));
        }
    }

    /// Answer someone who presents a ticket this node issued.
    // spec: MJN#admission
    pub(super) async fn answer_ticket(
        self: &Arc<Self>,
        arrival: Arrival,
        local: NodeId,
        invite: Invite,
    ) -> Result<(), Failure> {
        if !invite.is_live() {
            arrival.ignore();
            self.drop_expired();
            return Err(Failure::NoAnswer);
        }
        let candidate = Candidate(self.accept(arrival, local).await?);
        self.check_counter(&candidate.0).await?;
        let answered = tokio::select! {
            answered = self.consider(&candidate, invite.id) => answered,
            () = self.counter_refused(&candidate) => Ok(()),
        };
        if let Err(failure) = &answered {
            candidate.close(failure.closing());
        }
        answered
    }

    /// See an admission through with the other end.
    async fn consider(
        self: &Arc<Self>,
        candidate: &Candidate,
        invite: InviteId,
    ) -> Result<(), Failure> {
        let peer = candidate.peer();
        let asked = timeout(SILENCE, async {
            let (send, mut receive) = streams::accept_admission(&candidate.0.quic).await.ok()?;
            let request = Request::decode(&read_map(&mut receive).await?);
            Some((send, receive, request))
        });
        let asked = asked.await.ok().flatten();
        let (mut send, mut receive, request) = asked.ok_or(Failure::NoAnswer)?;

        let judged = match request {
            Ok(request) => {
                let changing = &mut *self.changing.lock().unwrap();
                changing
                    .judge_request(candidate, invite, &request)
                    .map(|(_, node_type)| {
                        let ours = Side::of(changing);
                        let holding = self.start_joining(changing, Some(peer));
                        (ours, node_type, holding, request)
                    })
            }
            // spec: MWIR#unknown-fields
            Err(Unread::Limited) => Err(Refusal::NotUnderstood),
            Err(Unread::Undecodable) => return Err(Failure::NoAnswer),
        };
        let answer = match &judged {
            Ok((side, node_type, ..)) => Answer::Accepted {
                side: side.clone(),
                node_type: *node_type,
            },
            Err(refusal) => {
                debug!(%peer, "refused a ticket: {refusal:?}");
                Answer::Refused(*refusal)
            }
        };
        let told = timeout(SILENCE, send.write_raw(&answer.encode())).await;
        let told = told.is_ok_and(|told| told.is_ok());
        let Ok((ours, _, holding, request)) = judged else {
            send.finish();
            candidate.closed().await;
            candidate.close(Closing::Again);
            return Ok(());
        };
        if !told {
            return Err(Failure::NoAnswer);
        }
        let given = Grant::read(&mut receive, None).await;
        let given = given.map_err(|unread| match unread {
            Unread::Limited => Failure::Incompatible,
            Unread::Undecodable => Failure::NoAnswer,
        })?;
        let grant = {
            let changing = &mut *self.changing.lock().unwrap();
            let joining = changing.joining.as_ref().map(|joining| joining.number);
            if joining != Some(holding.number) {
                return Err(Failure::NoAnswer);
            }
            changing.let_in(candidate, invite, &ours, &request, &given)?
        };
        self.judged();
        self.secrets_changed();
        let sent = self.write_grant(&grant, &mut send).await.is_some();
        let closed = candidate.closed().await;
        candidate.close(Closing::Again);
        if sent && closed == Some(End::Again) {
            self.come_back(peer, candidate);
        }
        Ok(())
    }

    /// Send a grant, or give up where the other end stops taking it in or it
    /// can't be read.
    async fn write_grant(&self, grant: &Giving, send: &mut Passed) -> Option<()> {
        let written = timeout(SILENCE, grant.write(self, send)).await.ok()?;
        written
            .inspect_err(|error| debug!("a grant could not be given: {error}"))
            .ok()
    }

    /// Forget an invite once the node it admitted has come in under the mesh's
    /// own secret.
    // spec: MJN#invites
    pub(super) fn use_up(&self, peer: NodeId) {
        // Where that fails it stays held for the same node, and is used up when
        // that node next connects.
        self.forget_invites("could not forget an invite that has been used", |invite| {
            invite.held_for == Some(peer)
        });
    }
}

impl Changing {
    /// Whether the node has left its mesh, or is telling its peers so.
    fn is_leaving(&self) -> bool {
        self.book.has_left() || self.book.view().has_departed(self.book.primary())
    }

    /// The invite that a node may redeem, with the type it is to be admitted
    /// as.
    // spec: MJN#admission
    // spec: MWIR#admission-request
    fn judge_request(
        &self,
        candidate: &Candidate,
        invite: InviteId,
        request: &Request,
    ) -> Result<(Invite, NodeType), Refusal> {
        let peer = candidate.peer();
        let is_good = |held: &&Invite| {
            held.id == invite
                && held.token.is(&request.token)
                && held.held_for.is_none_or(|holder| holder == peer)
        };
        let good = self.live_invites().find(is_good).ok_or(Refusal::Ticket)?;
        let own = self.book.primary();
        ensure_or(candidate.0.local == own, Refusal::Ticket)?;
        let busy = |joining: &Joining| joining.redeemer != Some(peer);
        ensure_or(
            !self.joining.as_ref().is_some_and(busy) && !self.is_leaving(),
            Refusal::Busy,
        )?;
        if let Some(refusal) = self.objection(peer) {
            return Err(refusal);
        }
        let ours = Side::of(self);
        ensure_or(
            !ours.is_of_another_environment(&request.side),
            Refusal::OtherEnvironment,
        )?;
        let node_type = self.book.standing(peer).trusted().unwrap_or(good.node_type);
        // spec: MESH#node-types
        let may = self.own_type().is_some_and(|own| own.may_admit(node_type));
        ensure_or(may && node_type.host, Refusal::Ticket)?;
        Ok((good.clone(), node_type))
    }

    /// Admit the node that presented a ticket, and say what to give it.
    // spec: MWIR#admission-grants
    fn let_in(
        &mut self,
        candidate: &Candidate,
        invite: InviteId,
        ours: &Side,
        request: &Request,
        given: &Grant,
    ) -> Result<Giving, Failure> {
        let secret = self.save_with(|changing| {
            let (judging, secret) = changing.letting_in(candidate, invite, ours, request, given)?;
            let judged = changing.book.judge(changing.primary(), judging);
            Ok::<_, Failure>((judged, secret))
        })?;
        Ok(Giving::to(self, candidate.peer(), Some(secret)))
    }

    /// What admits the node that presented a ticket, and the stealth secret that
    /// both are to have.
    // spec: MWIR#admission-grants
    fn letting_in<'a>(
        &self,
        candidate: &'a Candidate,
        invite: InviteId,
        ours: &Side,
        request: &Request,
        given: &'a Grant,
    ) -> Result<(Judging<'a>, HeldSecret), Failure> {
        // Much can have come of the wait for the grant.
        let good = self.judge_request(candidate, invite, request);
        let (invite, node_type) = good.map_err(|_| Failure::NoAnswer)?;
        let peer = candidate.peer();
        let theirs = &request.side;
        if theirs.is_alone() != given.secret.is_none() {
            return Err(Failure::NoAnswer);
        }
        let both_have_others = !ours.is_alone() && !theirs.is_alone();
        let own = self.own_secret(both_have_others);
        let own = own.ok_or(Failure::NoAnswer)?;
        // spec: MJN#stealth-secrets-of-two-meshes
        let theirs_is_taken = |theirs: &&HeldSecret| ours.is_alone() || goes_ahead(theirs, &own);
        let secret = match given.secret.as_ref().filter(theirs_is_taken) {
            Some(theirs) => {
                if both_have_others {
                    let stated = self.check_stated(theirs, &given.unread_secrets, peer, node_type);
                    stated.map_err(|unread| match unread {
                        Unread::Limited => Failure::Incompatible,
                        Unread::Undecodable => Failure::NoAnswer,
                    })?;
                }
                theirs.clone()
            }
            None => own,
        };
        let id = invite.id;
        let mut changes = vec![Change::Invite(Invite {
            held_for: Some(peer),
            ..invite
        })];
        if self.book.standing(peer).trusted().is_none() {
            let admitted = Happening::NodeAdmitted {
                node: peer,
                node_type,
                invite: Some(id),
            };
            changes.push(Change::happened(admitted, &Asker::NOBODY));
        }
        let judging = self.admitting(Meeting {
            candidate,
            was_alone: ours.is_alone(),
            given,
            admit_as: node_type,
            secret: Some(secret.clone()),
            changes,
            asked_by: &Asker::NOBODY,
        });
        Ok((judging, secret))
    }

    /// Whether to go on to join the node that issued a ticket, now that it has
    /// said whom it trusts.
    // spec: MJN#joining-two-hosts
    // spec: MSHM#joining
    fn agree(
        &self,
        redeeming: &Redeeming<'_>,
        peer: NodeId,
        ours: &Side,
        theirs: &Side,
        node_type: NodeType,
    ) -> Result<Redeemed, JoinError> {
        ensure!(node_type.host, UnacceptableSnafu { reason: MISPOKE });
        let refuse = |refusal| RefusedHereSnafu { refusal };
        ensure!(
            !ours.is_of_another_environment(theirs),
            refuse(Refusal::OtherEnvironment)
        );
        let trusts_it = self.book.standing(peer).trusted().is_some();
        let own = self.book.primary();
        let is_trusted_by_it = theirs.hosts.iter().any(|host| host.node == own);
        let is_mutual = trusts_it && is_trusted_by_it;
        let is_further = redeeming.further.is_some();
        // spec: MSHM#identities
        ensure!(
            !is_further || trusts_it || is_trusted_by_it,
            refuse(Refusal::NotInMesh)
        );
        if !is_further && !is_mutual && !ours.is_alone() {
            ensure!(self.is_host_signer(), refuse(Refusal::HostMember));
            ensure!(node_type.signer, refuse(Refusal::ForHostMember));
        }

        let is_new = |host: &&Host| {
            !self.book.is_own(host.node) && self.book.standing(host.node).trusted().is_none()
        };
        let hosts: Vec<_> = theirs.hosts.iter().filter(is_new).cloned().collect();
        let is_confirmed = |host: &Host| redeeming.confirmed.contains(&host.node);
        let outcome = if !is_further && !ours.hosts.is_empty() && !hosts.iter().all(is_confirmed) {
            Outcome::Unconfirmed
        } else if is_mutual {
            Outcome::Renewed
        } else {
            Outcome::Joined
        };
        Ok(Redeemed {
            outcome,
            node: peer,
            hosts,
            devices: theirs.devices,
            removed: Vec::new(),
        })
    }

    /// The stealth secret to take from the issuer of a ticket, or nothing where
    /// it is this node's own that both are to have.
    // spec: MJN#stealth-secrets-of-two-meshes
    // spec: MWIR#admission-grants
    fn taken_from_issuer(
        &self,
        sent: &Giving,
        given: &Grant,
        peer: NodeId,
        theirs: &Side,
    ) -> Result<Option<HeldSecret>, JoinError> {
        let mispoke = UnacceptableSnafu { reason: MISPOKE };
        let unread = &given.unread_secrets;
        let given = given.secret.as_ref().context(mispoke)?;
        let Some(own) = &sent.secret else {
            return Ok(Some(given.clone()));
        };
        if (given.number, &given.secret) == (own.number, &own.secret) {
            return Ok(None);
        }
        ensure!(!theirs.is_alone() && goes_ahead(given, own), mispoke);
        match self.check_stated(given, unread, peer, NodeType::HOST_SIGNER) {
            Ok(()) => Ok(Some(given.clone())),
            Err(Unread::Limited) => IncompatibleSnafu.fail(),
            Err(Unread::Undecodable) => mispoke.fail(),
        }
    }

    /// Admit the node that issued a ticket, once it has admitted this one, and
    /// say which hosts that has this one remove.
    // spec: MWIR#admission-grants
    fn join(
        &mut self,
        redeeming: &Redeeming<'_>,
        candidate: &Candidate,
        was_alone: bool,
        given: Grant,
        secret: Option<HeldSecret>,
        outcome: Outcome,
    ) -> Result<Vec<NodeId>, JoinError> {
        let mispoke = UnacceptableSnafu { reason: MISPOKE };
        let node_type = given.admits_as(redeeming.local).context(mispoke)?;
        let before: BTreeSet<_> = self.book.view().all_removed().keys().copied().collect();
        self.judge(|changing| {
            let changes = match &redeeming.further {
                Some(further) => {
                    changing.with_identity(further.node_id(), node_type, redeeming.asked_by)
                }
                None if outcome == Outcome::Joined => {
                    let node = candidate.peer();
                    let joined = Happening::Joined { node, node_type };
                    vec![Change::happened(joined, redeeming.asked_by)]
                }
                None => Vec::new(),
            };
            Ok::<_, StateError>(changing.admitting(Meeting {
                candidate,
                was_alone,
                given: &given,
                admit_as: NodeType::HOST_SIGNER,
                secret: secret.clone(),
                changes,
                asked_by: redeeming.asked_by,
            }))
        })?;
        self.identities.extend(redeeming.further.clone());
        let removed = self.book.view().all_removed().keys().copied();
        let is_adopted = |node: &NodeId| {
            let known = self.book.view().known_type(*node);
            was_alone && !before.contains(node) && known.is_some_and(|known| known.host)
        };
        Ok(removed.filter(is_adopted).collect())
    }
}

fn ensure_or(holds: bool, refusal: Refusal) -> Result<(), Refusal> {
    holds.then_some(()).ok_or(refusal)
}

const MISPOKE: &str = "it did not answer as a node of a mesh does";

impl From<Failure> for JoinError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::NoAnswer | Failure::NoRoom => Self::NoAnswer {
                sought: Sought::default(),
            },
            Failure::Lost { .. } | Failure::CounterBehind { .. } => Self::cut_off(),
            Failure::State { source } => source.into(),
            Failure::Incompatible => Self::Incompatible,
            Failure::Certificate { .. } | Failure::NotTrusted { .. } | Failure::Itself { .. } => {
                Self::Unacceptable {
                    reason: failure.to_string(),
                }
            }
        }
    }
}
