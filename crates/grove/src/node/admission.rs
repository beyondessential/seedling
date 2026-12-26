//! Being let into a mesh by a ticket, and letting others in.

use std::{sync::Arc, time::Duration};

use snafu::{OptionExt, Snafu, ensure};
use tokio::time::timeout;
use tracing::{debug, error};

use self::wire::{Answer, Grant, Request, read_map};
use super::{
    ChangeError, Changing, Event, Inner, Node, NodeError,
    connection::{End, Failure, Shaken},
    dial::{ATTEMPTS, RECOVERING},
    streams::{self, Passed},
};
use crate::{
    address::{Place, mesh_address},
    id::{InviteId, MeshId, NodeId},
    key::IdentityKey,
    secret::StealthSecret,
    state::{Asker, Change, Contact, Happening, HeldSecret, Invite, ReachedAddress, StateError},
    statement::{Approval, Content, Signed},
    ticket::Ticket,
    transport::{Arrival, Closing},
    trust::{NodeType, Standing},
};

pub use self::wire::Refusal;
#[cfg(fuzzing)]
pub(crate) use self::wire::{Answer as AdmissionAnswer, Head, Request as AdmissionRequest};

mod wire;

/// How long to wait for the other end's next words, and for it to close the
/// connection at the end.
// spec: MWIR#admission
const SILENCE: Duration = Duration::from_secs(30);

/// What came of redeeming a ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Redeemed {
    pub outcome: Outcome,
    /// The mesh that both nodes are now in.
    pub mesh: MeshId,
    /// The node that issued the ticket.
    pub node: NodeId,
    pub node_type: NodeType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// This node is now in the other's mesh. It's of no more use as it is, and
    /// is to be started again from the same state, as [`Event::Moved`] says.
    Joined,
    /// The other node is now in this one's mesh.
    Admitted,
    /// Both were in the same mesh already, and this node now holds what it
    /// lacked.
    Renewed,
}

/// Why redeeming a ticket came to nothing.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum JoinError {
    #[snafu(display("the ticket is one that this node issued"))]
    Own,
    #[snafu(display("nothing answered at any address in the ticket"))]
    NoAnswer,
    #[snafu(display("the connection was lost before both nodes were done"))]
    CutOff,
    #[snafu(display("the other node refused"))]
    RefusedByPeer { refusal: Refusal },
    #[snafu(display("this node refused"))]
    RefusedHere { refusal: Refusal },
    #[snafu(display("the ticket is for another mesh"))]
    OtherMesh,
    #[snafu(display("the node that answered was refused: {reason}"))]
    Unacceptable { reason: String },
    #[snafu(display("{source}"), context(false))]
    State { source: StateError },
    #[snafu(display("{source}"), context(false))]
    Node { source: NodeError },
}

/// What keeps a node in the mesh it's in for now.
pub(super) struct Holding {
    number: u64,
    /// Whoever is about to admit this node, having redeemed its ticket. It can
    /// start over, which nobody else can until this ends.
    admitter: Option<NodeId>,
}

/// Holds a node back from anything else that could change its mesh, for as long
/// as this lasts.
// spec: MJN#joining-two-hosts
struct Moving {
    inner: Arc<Inner>,
    number: u64,
}

impl Drop for Moving {
    fn drop(&mut self) {
        let moving = &mut self.inner.changing.lock().unwrap().moving;
        // Another attempt by the same node may have taken its place.
        moving.take_if(|holding| holding.number == self.number);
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

    fn peer_mesh(&self) -> MeshId {
        self.0.shown.statement.mesh()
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
    /// The identity that goes into the other's mesh.
    local: NodeId,
    /// The key of that identity where this node hasn't got it yet, in which case
    /// neither node changes mesh.
    further: Option<Arc<IdentityKey>>,
    /// What the other node is admitted as if it is the one to join.
    admit_as: NodeType,
    asked_by: &'a Asker,
}

/// How far one try at redeeming a ticket got.
enum Tried {
    Done(Outcome, NodeType, MeshId),
    /// The other end has seen a higher counter than this node's, which has gone
    /// past it since.
    CounterBehind,
}

impl Node {
    /// Whether this node is in a mesh of one.
    // spec: MJN#mesh-of-one
    pub fn is_alone(&self) -> bool {
        self.inner.changing.lock().unwrap().is_alone()
    }

    /// Redeem a ticket that another node issued, after which the two are in one
    /// mesh. The program has to go on taking [events](super::Events) meanwhile.
    // spec: MJN#joining-two-hosts
    pub async fn redeem(
        &self,
        ticket: &Ticket,
        admit_as: NodeType,
        asked_by: &Asker,
    ) -> Result<Redeemed, JoinError> {
        let local = self.inner.changing.lock().unwrap().primary().node_id();
        self.inner
            .redeem(Redeeming {
                ticket,
                local,
                further: None,
                admit_as,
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
                admit_as: NodeType::HOST_MEMBER,
                asked_by,
            })
            .await;
        let changing = &mut *self.inner.changing.lock().unwrap();
        if changing.identity(local).is_none() {
            changing.credentials.retain(|(node, _), _| *node != local);
        }
        redeemed
    }

    /// Admit a further identity of this node's own, which has to be a host
    /// signer. The key has to be kept already.
    // spec: MIDN#several-identities
    pub fn admit_own(&self, identity: IdentityKey, asked_by: &Asker) -> Result<(), ChangeError> {
        let identity = Arc::new(identity);
        let node = identity.node_id();
        {
            let mut changing = self.inner.changing.lock().unwrap();
            if !changing.is_host_signer() {
                return Err(ChangeError::NotHostSigner);
            }
            if changing.identity(node).is_some() {
                return Ok(());
            }
            let node_type = NodeType::HOST_SIGNER;
            let approval = changing.sign(Content::Approval(Approval {
                node,
                node_type,
                admitted_by: changing.primary().node_id(),
            }));
            changing.take_identity(
                identity.clone(),
                node_type,
                vec![Change::Statement(approval)],
                asked_by,
            )?;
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
        self.nodes() == 1
    }

    /// How many nodes this one trusts in its mesh, itself among them.
    // spec: MWIR#admission-request
    fn nodes(&self) -> usize {
        self.book.assessment().trusted().len()
    }

    /// Hold an identity that has just been admitted.
    fn take_identity(
        &mut self,
        identity: Arc<IdentityKey>,
        node_type: NodeType,
        mut changes: Vec<Change>,
        asked_by: &Asker,
    ) -> Result<(), StateError> {
        let node = identity.node_id();
        let held = self.identities.iter().map(|held| held.node_id());
        changes.push(Change::Identities(held.chain([node]).collect()));
        changes.push(Change::Happened {
            what: Happening::NodeAdmitted {
                node,
                node_type,
                invite: None,
            },
            asked_by: asked_by.clone(),
        });
        self.book.judge(changes, None, asked_by)?;
        self.identities.push(identity);
        Ok(())
    }

    /// Why this node would not have another in its mesh, if it wouldn't.
    fn objection(&self, peer: NodeId) -> Option<Refusal> {
        match self.book.standing(peer) {
            // spec: MJN#admission
            Standing::Distrusted | Standing::Departed => Some(Refusal::Distrusted),
            Standing::Trusted(_) => None,
            // spec: MADR#mesh-addresses
            Standing::Unknown => {
                let mesh = self.book.mesh();
                let wanted = mesh_address(mesh, peer);
                let mut taken = self.book.assessment().known().keys();
                taken
                    .any(|other| *other != peer && mesh_address(mesh, *other) == wanted)
                    .then_some(Refusal::AddressTaken)
            }
        }
    }

    /// Approve a node, unless it is trusted already, and work out what to give
    /// it. `with` is saved along with the approval.
    // spec: MJN#admission
    fn admit(
        &mut self,
        candidate: &Candidate,
        node_type: NodeType,
        invite: Option<InviteId>,
        mut with: Vec<Change>,
        asked_by: &Asker,
    ) -> Result<Result<Grant, Refusal>, StateError> {
        let (local, peer) = (candidate.0.local, candidate.peer());
        if let Some(refusal) = self.objection(peer) {
            return Ok(Err(refusal));
        }
        let trusted = self.book.standing(peer).trusted();
        let approval = {
            let assessment = self.book.assessment();
            let list = self.book.list();
            Approval {
                node: peer,
                node_type: trusted.unwrap_or(node_type),
                admitted_by: trusted
                    .and_then(|_| list.admitted_by(peer, assessment))
                    .unwrap_or(local),
            }
        };
        // The primary identity is what an operator's word goes by, and the one
        // the ticket named is what the other end can check.
        let may = self.book.standing(local).trusted();
        if !may.is_some_and(|own| own.may_admit(approval.node_type)) || !approval.node_type.host {
            return Ok(Err(Refusal::Ticket));
        }
        let approved = {
            let mut approvals = self.book.list().approvals_by(local);
            approvals.any(|(_, said)| said.node == peer)
        };
        if !approved {
            let Some(identity) = self.identity(local) else {
                return Ok(Err(Refusal::Ticket));
            };
            let signed = Signed::by(identity, self.book.mesh(), Content::Approval(approval));
            with.push(Change::Statement(signed));
        }
        if trusted.is_none() {
            with.push(Change::Happened {
                what: Happening::NodeAdmitted {
                    node: peer,
                    node_type,
                    invite,
                },
                asked_by: asked_by.clone(),
            });
        }
        with.push(candidate.contact(self.book.contact(peer)));
        self.book.judge(with, None, asked_by)?;
        Ok(Grant::to(self, local, peer).ok_or(Refusal::Ticket))
    }
}

impl Inner {
    /// Keep the node's mesh as it is until the guard is dropped, but for what
    /// comes of the admission that this is for.
    fn start_moving(self: &Arc<Self>, changing: &mut Changing, admitter: Option<NodeId>) -> Moving {
        let number = self.next_connection();
        changing.moving = Some(Holding { number, admitter });
        Moving {
            inner: self.clone(),
            number,
        }
    }

    /// Give mesh keys to an identity that has just been taken on.
    fn introduce(&self, changing: &mut Changing, identity: &IdentityKey) {
        let known = changing
            .credentials
            .contains_key(&(identity.node_id(), self.mesh));
        let introduced = match known {
            true => Ok(()),
            false => self.renew(changing, identity, None),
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
        let _moving = {
            let changing = &mut *self.changing.lock().unwrap();
            ensure!(changing.identity(ticket.node).is_none(), OwnSnafu);
            // spec: MJN#joining-two-hosts
            let refused = RefusedHereSnafu {
                refusal: Refusal::Moving,
            };
            ensure!(
                changing.moving.is_none() && !changing.book.has_left(),
                refused
            );
            let alone = changing.is_alone();
            alone.then(|| self.start_moving(changing, None))
        };

        let addresses = ticket.addresses.iter().copied().map(Place::Address);
        let names = ticket.names.iter().cloned().map(Place::Name);
        let places: Vec<_> = addresses.chain(names).collect();
        let secrets = [ticket.secret.clone()];
        for attempt in 0..ATTEMPTS {
            tokio::time::sleep(RECOVERING * attempt).await;
            let (inner, node, local) = (self.clone(), ticket.node, redeeming.local);
            let open = move |address, secret: StealthSecret| {
                let inner = inner.clone();
                async move {
                    // spec: MWIR#connection-opening
                    let terms = inner.terms(local, inner.mesh, secret.id(), None, Some(node));
                    let connecting = inner.call(address, secret, Some(node), &terms)?;
                    let shaken = inner.shake_hands(connecting, terms).await?;
                    Ok(Candidate(shaken))
                }
            };
            let candidate = match self.race(&secrets, Some(node), &places, open).await {
                Ok(candidate) => candidate,
                Err(failure) => return Err(failure.into()),
            };
            match self.check_counter(&candidate.0).await {
                Ok(()) => {}
                Err(Failure::CounterBehind { .. }) => continue,
                Err(failure) => return Err(failure.into()),
            }

            let tried = tokio::select! {
                tried = self.ask(&redeeming, &candidate) => tried,
                () = self.counter_refused(&candidate) => Ok(Tried::CounterBehind),
            };
            match tried {
                Ok(Tried::Done(outcome, node_type, mesh)) => {
                    if outcome == Outcome::Joined {
                        self.tell(Event::Moved(mesh)).await;
                    }
                    return Ok(Redeemed {
                        outcome,
                        mesh,
                        node,
                        node_type,
                    });
                }
                Ok(Tried::CounterBehind) => {}
                Err(error) => {
                    candidate.close(Closing::Refused);
                    return Err(error);
                }
            }
        }
        CutOffSnafu.fail()
    }

    /// Present a ticket, and do what the other end answers.
    // spec: MWIR#admission-request
    async fn ask(
        self: &Arc<Self>,
        redeeming: &Redeeming<'_>,
        candidate: &Candidate,
    ) -> Result<Tried, JoinError> {
        let peer = candidate.peer();
        let same_mesh = candidate.peer_mesh() == self.mesh;
        ensure!(same_mesh || redeeming.further.is_none(), OtherMeshSnafu);
        let request = {
            let changing = self.changing.lock().unwrap();
            let refusal = changing.objection(peer);
            if let Some(refusal) = refusal.filter(|_| same_mesh) {
                return RefusedHereSnafu { refusal }.fail();
            }
            Request {
                token: redeeming.ticket.token.as_bytes().to_vec(),
                nodes: changing.nodes() as u64,
                is_host_signer: changing.is_host_signer(),
            }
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
            .context(CutOffSnafu)?;
        let answer = timeout(SILENCE, read_map(&mut receive))
            .await
            .ok()
            .flatten();
        let answer = Answer::decode(&answer.context(CutOffSnafu)?);
        match answer.ok().context(UnacceptableSnafu { reason: MISPOKE })? {
            Answer::Refused(refusal) => {
                candidate.close(Closing::Again);
                RefusedByPeerSnafu { refusal }.fail()
            }
            Answer::Admitted => {
                send.finish();
                let grant = Grant::read(&mut receive, peer, candidate.0.local).await;
                let grant = grant.context(CutOffSnafu)?;
                let done = self.take_up(grant, redeeming, candidate)?;
                candidate.close(Closing::Again);
                Ok(done)
            }
            Answer::Joins => {
                let node_type = redeeming.admit_as;
                let admitted = {
                    let mut changing = self.changing.lock().unwrap();
                    let may = !same_mesh && changing.is_host_signer();
                    ensure!(may, UnacceptableSnafu { reason: MISPOKE });
                    changing.admit(candidate, node_type, None, vec![], redeeming.asked_by)?
                };
                let grant = admitted.map_err(|refusal| JoinError::RefusedHere { refusal })?;
                self.judged();
                write_grant(&grant, &mut send).await.context(CutOffSnafu)?;
                if candidate.closed().await != Some(End::Again) {
                    // What it did with the grant shows only in whether it is in
                    // this mesh now.
                    let places = [Place::Address(candidate.0.address)];
                    let met = self.connect(Some(peer), &places).await;
                    let met = met.map_err(|_| JoinError::CutOff)?;
                    self.tell(Event::Connected(met)).await;
                }
                Ok(Tried::Done(Outcome::Admitted, node_type, self.mesh))
            }
        }
    }

    /// Hold what the issuer of a ticket gave, in this mesh or for another.
    fn take_up(
        &self,
        grant: Grant,
        redeeming: &Redeeming<'_>,
        candidate: &Candidate,
    ) -> Result<Tried, JoinError> {
        let peer = candidate.peer();
        let mesh = grant.mesh;
        let as_shown = mesh == candidate.peer_mesh();
        ensure!(as_shown, UnacceptableSnafu { reason: MISPOKE });
        if mesh == self.mesh {
            let node_type = self.renewed(grant, redeeming, peer)?;
            return Ok(Tried::Done(Outcome::Renewed, node_type, mesh));
        }
        let node_type = {
            let changing = &mut *self.changing.lock().unwrap();
            changing.join(self.mesh, &grant, candidate, None, redeeming.asked_by)?
        };
        Ok(Tried::Done(Outcome::Joined, node_type, mesh))
    }

    /// Take in what this node lacked of its own mesh, and say what the node that
    /// gave it is.
    // spec: MJN#joining-two-hosts
    fn renewed(
        &self,
        grant: Grant,
        redeeming: &Redeeming<'_>,
        peer: NodeId,
    ) -> Result<NodeType, JoinError> {
        let node_type = {
            let mut changing = self.changing.lock().unwrap();
            let admitted_as = grant.node_type();
            changing.book.hear(grant.statements, None)?;
            let Standing::Trusted(node_type) = changing.book.standing(peer) else {
                let refusal = Refusal::Distrusted;
                return RefusedHereSnafu { refusal }.fail();
            };
            // spec: MCON#rotation
            let from_signer = grant.signed_secret.as_ref().is_none_or(|signed| {
                let signer = changing.book.standing(signed.statement.signer());
                signer == Standing::Trusted(NodeType::HOST_SIGNER)
            });
            if from_signer {
                let held = HeldSecret {
                    number: grant.number,
                    secret: grant.secret,
                    signed: grant.signed_secret,
                };
                changing.book.hold_secret(held, None, None)?;
            }
            if let Some(identity) = &redeeming.further
                && changing.identity(redeeming.local).is_none()
            {
                let admitted_as = admitted_as.context(UnacceptableSnafu { reason: MISPOKE })?;
                changing.take_identity(
                    identity.clone(),
                    admitted_as,
                    vec![],
                    redeeming.asked_by,
                )?;
                self.introduce(&mut changing, identity);
            }
            node_type
        };
        self.judged();
        self.secrets_changed();
        Ok(node_type)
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
        let terms = self.terms(local, self.mesh, invite.secret.id(), None, None);
        let connecting = arrival
            .accept(terms.handshake.server())
            .map_err(|source| Failure::Lost { source })?;
        let candidate = Candidate(self.shake_hands(connecting, terms).await?);
        self.check_counter(&candidate.0).await?;
        let answered = tokio::select! {
            answered = self.consider(&candidate, invite.id) => answered,
            () = self.counter_refused(&candidate) => Ok(None),
        };
        match answered {
            Ok(Some(mesh)) => {
                self.tell(Event::Moved(mesh)).await;
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(failure) => {
                candidate.close(Closing::Refused);
                Err(failure)
            }
        }
    }

    /// Settle with the other end which of the two joins the other, and see it
    /// through. The answer is the mesh this node is now in where that is
    /// another.
    async fn consider(
        self: &Arc<Self>,
        candidate: &Candidate,
        invite: InviteId,
    ) -> Result<Option<MeshId>, Failure> {
        let peer = candidate.peer();
        let asked = timeout(SILENCE, async {
            let (send, mut receive) = streams::accept_admission(&candidate.0.quic).await.ok()?;
            let request = Request::decode(&read_map(&mut receive).await?).ok()?;
            Some((send, receive, request))
        });
        let asked = asked.await.ok().flatten();
        let (mut send, mut receive, request) = asked.ok_or(Failure::NoAnswer)?;

        let judged = self.judge_request(candidate, invite, &request)?;
        let answer = match &judged {
            Judged::Admitted(_) => Answer::Admitted,
            Judged::Joins(_) => Answer::Joins,
            Judged::Refused(refusal) => {
                debug!(%peer, "refused a ticket: {refusal:?}");
                Answer::Refused(*refusal)
            }
        };
        if matches!(judged, Judged::Admitted(_)) {
            self.judged();
        }
        let told = timeout(SILENCE, send.write_raw(&answer.encode())).await;
        let mut told = told.is_ok_and(|told| told.is_ok());
        match judged {
            Judged::Joins(moving) => {
                if !told {
                    return Err(Failure::NoAnswer);
                }
                let grant = Grant::read(&mut receive, peer, candidate.0.local).await;
                let grant = grant.filter(|grant| grant.mesh == candidate.peer_mesh());
                let grant = grant.ok_or(Failure::NoAnswer)?;
                {
                    let changing = &mut *self.changing.lock().unwrap();
                    let holding = changing.moving.as_ref().map(|holding| holding.number);
                    let ours = holding == Some(moving.number);
                    let joined = ours.then(|| {
                        changing.join(self.mesh, &grant, candidate, Some(invite), &Asker::NOBODY)
                    });
                    match joined {
                        Some(Ok(_)) => {}
                        Some(Err(JoinError::State { source })) => return Err(source.into()),
                        _ => return Err(Failure::NoAnswer),
                    }
                }
                candidate.close(Closing::Again);
                Ok(Some(grant.mesh))
            }
            Judged::Refused(_) => {
                send.finish();
                candidate.closed().await;
                candidate.close(Closing::Again);
                Ok(None)
            }
            Judged::Admitted(grant) => {
                told = told && write_grant(&grant, &mut send).await.is_some();
                let closed = candidate.closed().await;
                candidate.close(Closing::Again);
                // spec: MWIR#admission-grants
                if told && closed == Some(End::Again) {
                    tokio::spawn(self.clone().reconnect(peer, candidate.0.address));
                }
                Ok(None)
            }
        }
    }

    /// Whether a node may redeem a ticket, and which of the two joins the other.
    // spec: MJN#joining-two-hosts
    fn judge_request(
        self: &Arc<Self>,
        candidate: &Candidate,
        invite: InviteId,
        request: &Request,
    ) -> Result<Judged, StateError> {
        let peer = candidate.peer();
        let changing = &mut *self.changing.lock().unwrap();
        let refuse = |refusal| Ok(Judged::Refused(refusal));

        // spec: MJN#admission
        let good = changing.live_invites().find(|held| {
            held.id == invite
                && held.token.is(&request.token)
                && held.held_for.is_none_or(|holder| holder == peer)
        });
        let Some(good) = good.cloned() else {
            return refuse(Refusal::Ticket);
        };
        let holding = changing.moving.as_ref();
        if holding.is_some_and(|holding| holding.admitter != Some(peer)) || changing.book.has_left()
        {
            return refuse(Refusal::Moving);
        }
        if let Some(refusal) = changing.objection(peer) {
            return refuse(refusal);
        }
        let node_type = good.node_type;
        let held = Change::Invite(Invite {
            held_for: Some(peer),
            ..good
        });

        let same_mesh = candidate.peer_mesh() == self.mesh;
        let theirs_is_several = request.nodes > 1;
        if !same_mesh && theirs_is_several {
            if !changing.is_alone() {
                return refuse(Refusal::BothHaveSeveral);
            }
            if !request.is_host_signer {
                return refuse(Refusal::NotHostSigner);
            }
            // spec: MWIR#admission-request
            changing.book.judge(vec![held], None, &Asker::NOBODY)?;
            let moving = self.start_moving(changing, Some(peer));
            return Ok(Judged::Joins(moving));
        }
        let admitted = changing.admit(
            candidate,
            node_type,
            Some(invite),
            vec![held],
            &Asker::NOBODY,
        )?;
        Ok(admitted.map_or_else(Judged::Refused, |grant| Judged::Admitted(Box::new(grant))))
    }

    /// Forget an invite once the node it admitted has come in under the mesh's
    /// own secret.
    // spec: MJN#invites
    pub(super) fn use_up(&self, peer: NodeId) {
        let used = {
            let book = &mut self.changing.lock().unwrap().book;
            let used: Vec<_> = book
                .invites()
                .filter(|invite| invite.held_for == Some(peer))
                .map(|invite| invite.id)
                .collect();
            if used.is_empty() {
                return;
            }
            used.into_iter()
                .try_for_each(|id| book.end_invite(id, None).map(drop))
        };
        if let Err(error) = used {
            // It stays held for the same node, and is used up when that node
            // next connects.
            error!("could not forget an invite that has been used: {error}");
        }
        self.changed();
    }
}

/// What the issuer of a ticket makes of whoever presents it.
enum Judged {
    Admitted(Box<Grant>),
    Joins(Moving),
    Refused(Refusal),
}

impl Changing {
    /// Leave a mesh of one for the mesh of a grant, and say what the node that
    /// gave it is there. Everything is saved at once, so that there's no time at
    /// which the node is in neither.
    // spec: MWIR#admission-grants
    fn join(
        &mut self,
        from: MeshId,
        grant: &Grant,
        candidate: &Candidate,
        invite: Option<InviteId>,
        asked_by: &Asker,
    ) -> Result<NodeType, JoinError> {
        ensure!(self.is_alone(), UnacceptableSnafu { reason: MISPOKE });
        let (local, peer) = (candidate.0.local, candidate.peer());
        let mut roots = grant.line(peer);
        let admitted = (grant.node_type()).zip(roots.get(&peer).copied());
        let (node_type, peer_type) = admitted
            .filter(|(own, peer)| peer.may_admit(*own))
            .context(UnacceptableSnafu { reason: MISPOKE })?;
        roots.insert(local, node_type);

        let mut changes = vec![
            Change::Cleared,
            Change::Identities(vec![local]),
            Change::Mesh(grant.mesh),
        ];
        changes.extend(
            roots
                .into_iter()
                .map(|(node, node_type)| Change::Root { node, node_type }),
        );
        changes.extend(grant.statements.iter().cloned().map(Change::Statement));
        changes.push(Change::Secret(HeldSecret {
            number: grant.number,
            secret: grant.secret.clone(),
            signed: grant.signed_secret.clone(),
        }));
        changes.push(candidate.contact(None));
        changes.push(Change::Happened {
            what: Happening::Joined {
                mesh: grant.mesh,
                previous: from,
                node: local,
                node_type,
            },
            asked_by: asked_by.clone(),
        });
        self.book.leave(changes, invite, asked_by)?;
        Ok(peer_type)
    }
}

const MISPOKE: &str = "it did not answer as a node of a mesh does";

/// Send a grant, or give up where the other end stops taking it in.
async fn write_grant(grant: &Grant, send: &mut Passed) -> Option<()> {
    timeout(SILENCE, grant.write(send)).await.ok()?.ok()
}

impl From<Failure> for JoinError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::NoAnswer => Self::NoAnswer,
            Failure::Lost { .. } | Failure::CounterBehind { .. } => Self::CutOff,
            Failure::State { source } => source.into(),
            Failure::Certificate { .. }
            | Failure::WeakAlgorithm
            | Failure::NotTrusted { .. }
            | Failure::Itself { .. } => Self::Unacceptable {
                reason: failure.to_string(),
            },
        }
    }
}
