//! The mesh management methods, as this host's node answers them.

use std::{collections::BTreeSet, sync::Arc, time::Duration};

use grove::{
    address::Place,
    id::{InviteId, NodeId, StatementId},
    node::{ChangeError, InviteError, JoinError, Left, Node, NodeError, Offer, Outcome, Refusal},
    state::{Asker, StateError},
    ticket::Ticket,
    trust::{self, ReviewError, Subject},
};
use seedling_core::runtime::mesh::control::{HELLO, Hello, REVISION, Request, TELL, WATCH};
use seedling_protocol::{
    error::{ErrorCode, OiError},
    mesh::{
        AddIdentityParams, AddressesParams, AnnouncedAddress, CancelInviteParams, Choices,
        ConfirmParams, DescribeParams, DistrustParams, EndFormerResult, Identity, IdentityRef,
        Invite, IssueInviteParams, IssuedInvite, JoinOutcome, JoinParams, JoinResult, LeaveResult,
        LetIn, MeshState, NamesParams, Review, ReviewParams, ReviewedEntry, Route, StatementRef,
        StatusResult,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{RwLockReadGuard, RwLockWriteGuard};

use super::{Live, Process, State};
use crate::{
    files::FilesError,
    forms::{self, Named, summary},
    invalid,
    store::StoreError,
};

/// How long a change that takes a moment is waited for by one that has to be
/// alone.
const TO_BE_ALONE: Duration = Duration::from_secs(1);

type Answer<T = Value> = Result<T, OiError>;

fn refused(message: impl Into<String>) -> OiError {
    OiError::new(ErrorCode::MeshRefused, message)
}

fn not_found(message: impl Into<String>) -> OiError {
    OiError::new(ErrorCode::NotFound, message)
}

fn internal(error: impl std::fmt::Display) -> OiError {
    OiError::new(ErrorCode::Internal, error.to_string())
}

fn busy() -> OiError {
    refused("this host is changing mesh, or an operator is changing something else about it")
}

fn answer(result: impl Serialize) -> Answer {
    serde_json::to_value(result).map_err(internal)
}

fn read<P: DeserializeOwned>(params: Value) -> Answer<P> {
    let params = match params {
        Value::Null => json!({}),
        given => given,
    };
    serde_json::from_value(params).map_err(|error| invalid(error.to_string()))
}

/// Read parameters that hold a ticket. What's wrong with them isn't quoted, as
/// it may be the ticket.
// spec: MSHM#events
fn read_with_ticket<P: DeserializeOwned>(params: Value, takes: &str) -> Answer<P> {
    read(params).map_err(|_| invalid(format!("this takes {takes}")))
}

impl Process {
    /// Answer a request of the runtime.
    // spec: MPRC#direction
    pub async fn answer(self: Arc<Self>, request: Request) -> Answer {
        let Request {
            method,
            actor,
            params,
        } = request;
        let asked_by = match &actor {
            Some(actor) => Asker(Some(serde_json::to_string(actor).map_err(internal)?.into())),
            None => Asker::NOBODY,
        };
        let asked_by = &asked_by;
        match method.as_str() {
            HELLO => answer(Hello {
                version: env!("CARGO_PKG_VERSION").into(),
                revision: REVISION,
                started_at: self.started_at,
            }),
            TELL => {
                self.tell(read(params)?).await.map_err(internal)?;
                Ok(json!({}))
            }
            WATCH => answer(self.watch(read(params)?).await.map_err(internal)?),
            "/mesh/status" => answer(self.status()?),
            "/mesh/nodes/list" => answer(self.nodes()?),
            "/mesh/describe" => answer(self.check_description(read(params)?)?),
            "/mesh/names" => answer(self.check_names(read(params)?).await?),
            "/mesh/nodes/addresses" => answer(self.check_addresses(read(params)?).await?),
            "/mesh/invites/issue" => answer(self.issue(read(params)?, asked_by).await?),
            "/mesh/invites/list" => answer(self.invites()?),
            "/mesh/invites/cancel" => {
                self.cancel(read(params)?, asked_by).await?;
                Ok(json!({}))
            }
            "/mesh/join" => {
                let takes = "ticket, a string, and admit_as, either host_signer or host_member";
                answer(
                    self.join(read_with_ticket(params, takes)?, asked_by)
                        .await?,
                )
            }
            "/mesh/distrust/review" => answer(self.review(read(params)?)?),
            "/mesh/distrust/add" => answer(self.distrust(read(params)?, asked_by).await?),
            "/mesh/statements/list" => {
                let live = self.live()?;
                let entries = live.node.entries();
                let entries = entries
                    .iter()
                    .map(|held| forms::statement(&live.node, held));
                answer(entries.collect::<Vec<_>>())
            }
            "/mesh/statements/confirm" => {
                self.confirm(read(params)?, asked_by).await?;
                Ok(json!({}))
            }
            "/mesh/statements/dismiss" => {
                self.dismiss(read(params)?, asked_by).await?;
                Ok(json!({}))
            }
            "/mesh/leave" => {
                let _changing = self.alone().await?;
                let live = self.live()?;
                if live.node.is_alone() {
                    return Err(invalid("this host is in a mesh of its own already"));
                }
                self.ready(&live)?;
                answer(self.leave(&live, asked_by).await?)
            }
            "/mesh/secret/rotate" => {
                let (_changing, live) = self.change()?;
                live.node.rotate_secret(asked_by).map_err(of_node)?;
                Ok(json!({}))
            }
            "/mesh/secret/end-former" => answer(self.end_former(asked_by)?),
            "/mesh/identities/add" => {
                let asked = read_with_ticket(params, "ticket, a string or nothing")?;
                answer(self.add_identity(asked, asked_by).await?)
            }
            "/mesh/identities/make-primary" => {
                let (_changing, live) = self.change()?;
                let node = own_identity(&live.node, &read::<IdentityRef>(params)?.node_id)?;
                live.node.make_primary(node, asked_by).map_err(of_change)?;
                Ok(json!({}))
            }
            "/mesh/identities/give-up" => {
                let (_changing, live) = self.change()?;
                let node = own_identity(&live.node, &read::<IdentityRef>(params)?.node_id)?;
                if live.node.identities().first() == Some(&node) {
                    return Err(invalid(
                        "that is the primary identity, which a host gives up by leaving the mesh",
                    ));
                }
                answer(self.give_up(&live, node, asked_by).await?)
            }
            "/mesh/discard" => {
                self.discard(asked_by).await?;
                Ok(json!({}))
            }
            other => Err(not_found(format!("the mesh process has no method {other}"))),
        }
    }

    /// The node that is running, without which most requests have no answer.
    // spec: MSHM#refusals
    fn live(&self) -> Answer<Arc<Live>> {
        let problem = match self.state() {
            State::Running(live) => return Ok(live),
            State::Waiting => "the mesh process is starting".into(),
            State::Unreadable(fault) => {
                format!(
                    "the mesh process cannot read {}: {}",
                    fault.file, fault.problem
                )
            }
        };
        Err(OiError::new(ErrorCode::MeshUnavailable, problem))
    }

    // spec: MSHM#refusals
    fn ready(&self, live: &Live) -> Answer<()> {
        match live.node.is_moving() {
            true => Err(busy()),
            false => Ok(()),
        }
    }

    /// Change something that leaves the host in its mesh, while no other
    /// request takes it to another.
    // spec: MSHM#refusals
    fn change(&self) -> Answer<(RwLockReadGuard<'_, ()>, Arc<Live>)> {
        let live = self.live()?;
        let changing = self.changing.try_read().map_err(|_| busy())?;
        self.ready(&live)?;
        Ok((changing, live))
    }

    /// Keep every other change from being made meanwhile.
    async fn alone(&self) -> Answer<RwLockWriteGuard<'_, ()>> {
        tokio::time::timeout(TO_BE_ALONE, self.changing.write())
            .await
            .map_err(|_| busy())
    }

    // spec: MSHM#status
    fn status(&self) -> Answer<StatusResult> {
        let told = self.told().unwrap_or_default();
        let live = match self.state() {
            State::Running(live) => live,
            State::Waiting => {
                return Ok(StatusResult::without_a_node(
                    MeshState::Unavailable,
                    "the mesh process is starting",
                    told.description,
                ));
            }
            State::Unreadable(fault) => {
                return Ok(StatusResult::without_a_node(
                    MeshState::Unreadable,
                    format!("{}: {}", fault.file, fault.problem),
                    told.description,
                ));
            }
        };
        let node = &live.node;
        let mesh = node.mesh();
        let identities = node.identities();
        let primary = identities[0];
        let type_of = |identity| node.about(identity).node_type.map(forms::node_type);
        let former = node.accepted_secrets().len().saturating_sub(1);
        let behind = match former {
            0 => Vec::new(),
            _ => node.nodes_behind(),
        };
        let announced = node.announced(primary);
        let own = announced.iter().flat_map(|said| &said.addresses);
        let own = own.map(|address| AnnouncedAddress {
            address: forms::placed(&Place::Address(*address)),
            learned: false,
            seen_at: None,
        });
        let learned = node.learned();
        let learned = learned
            .iter()
            .filter(|held| {
                let said = announced.as_ref();
                said.is_some_and(|said| said.learned.contains(&held.address))
            })
            .map(|held| AnnouncedAddress {
                address: forms::placed(&Place::Address(held.address)),
                learned: true,
                seen_at: Some(forms::timestamp(held.clock)),
            });
        Ok(StatusResult {
            state: MeshState::Running,
            problem: None,
            mesh_id: Some(mesh.to_string()),
            alone: Some(node.is_alone()),
            description: told.description,
            node_type: type_of(primary),
            identities: Some(
                identities
                    .iter()
                    .map(|identity| Identity {
                        node_id: identity.to_string(),
                        mesh_name: grove::address::MeshName::of(*identity).to_string(),
                        mesh_address: grove::address::mesh_address(mesh, *identity).to_string(),
                        node_type: type_of(*identity),
                        primary: *identity == primary,
                    })
                    .collect(),
            ),
            addresses: Some(own.chain(learned).collect()),
            names: Some(told.names),
            secret_behind: Some(behind.into_iter().map(|of| summary(node, of)).collect()),
            former_secrets: Some(former),
        })
    }

    // spec: MSHM#listing-nodes
    fn nodes(&self) -> Answer<Vec<seedling_protocol::mesh::Node>> {
        let live = self.live()?;
        let node = &live.node;
        let mesh = node.mesh();
        let told = self.told().unwrap_or_default();
        let peers = node.peers().into_iter().map(|peer| {
            let id = peer.node.to_string();
            seedling_protocol::mesh::Node {
                node: summary(node, peer.node),
                mesh_address: grove::address::mesh_address(mesh, peer.node).to_string(),
                route: match peer.route {
                    grove::node::Route::Direct => Route::Direct,
                    grove::node::Route::Idle => Route::Idle,
                    grove::node::Route::None => Route::None,
                },
                last_connected_at: peer.last_connected.map(forms::timestamp),
                last_heard_at: peer.last_heard.map(forms::timestamp),
                admitted_by: peer.admitted_by.map(|by| summary(node, by)),
                admitted_by_distrusted: peer.admitted_by_distrusted,
                addresses: told.addresses.get(&id).cloned().unwrap_or_default(),
            }
        });
        Ok(peers.collect())
    }

    /// See whether a description can be announced. The runtime keeps it, and
    /// then tells it.
    // spec: MSHM#setting-the-description
    fn check_description(&self, params: DescribeParams) -> Answer<DescribeParams> {
        self.live()?;
        if let Some(text) = &params.description {
            text.parse::<grove::address::Description>()
                .map_err(|error| invalid(error.to_string()))?;
        }
        Ok(params)
    }

    /// See whether these names can be announced, and give them as they would
    /// be. The runtime keeps them, and then tells them.
    // spec: MSHM#setting-the-names-the-host-announces
    async fn check_names(&self, params: NamesParams) -> Answer<NamesParams> {
        let _changing = self.change()?;
        let mut names = Vec::new();
        for text in &params.names {
            let place = forms::place(text)?;
            if let Place::Address(_) = place {
                return Err(invalid(format!(
                    "{text:?} is an address and not a DNS name"
                )));
            }
            let name = forms::placed(&place);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let most = grove::address::MAX_NAMES;
        match names.len() > most {
            true => Err(invalid(format!(
                "a host announces no more than {most} names"
            ))),
            false => Ok(NamesParams { names }),
        }
    }

    /// See whether a node can be tried at these places, and give both as they
    /// are written in full. The runtime keeps them, and then tells them.
    // spec: MSHM#setting-a-peers-addresses
    async fn check_addresses(&self, params: AddressesParams) -> Answer<AddressesParams> {
        let (_changing, live) = self.change()?;
        let node = known(&live.node, &params.node)?;
        if live.node.identities().contains(&node) {
            return Err(invalid("that is this host itself"));
        }
        let mut addresses = Vec::new();
        for place in forms::places(&params.addresses)? {
            let place = forms::placed(&place);
            if !addresses.contains(&place) {
                addresses.push(place);
            }
        }
        Ok(AddressesParams {
            node: node.to_string(),
            addresses,
        })
    }

    // spec: MSHM#issuing-an-invite
    async fn issue(&self, params: IssueInviteParams, asked_by: &Asker) -> Answer<IssuedInvite> {
        let offer = Offer {
            node_type: forms::host_type(params.node_type)?,
            lasts: Offer::SHORTEST * params.days,
            places: forms::places(&params.addresses)?,
        };
        let (_changing, live) = self.change()?;
        let _listening = self.listen().map_err(cannot_listen)?;
        let (invite, ticket) = live.node.issue_ticket(offer, asked_by).map_err(of_invite)?;
        Ok(IssuedInvite {
            invite: entry_of(&live.node, &invite),
            ticket: ticket.to_text().to_string(),
            may_move: live.node.is_alone(),
        })
    }

    // spec: MSHM#listing-invites
    fn invites(&self) -> Answer<Vec<Invite>> {
        let live = self.live()?;
        let invites = live.node.invites();
        let invites = invites.iter().map(|invite| entry_of(&live.node, invite));
        Ok(invites.collect())
    }

    // spec: MSHM#cancelling-an-invite
    async fn cancel(&self, params: CancelInviteParams, asked_by: &Asker) -> Answer<()> {
        let (_changing, live) = self.change()?;
        let missing = || not_found("there is no such invite, or it is used or expired by now");
        let invite: InviteId = params.invite_id.trim().parse().map_err(|_| missing())?;
        match live
            .node
            .cancel_invite(invite, asked_by)
            .map_err(internal)?
        {
            true => Ok(()),
            false => Err(missing()),
        }
    }

    // spec: MSHM#joining
    async fn join(self: &Arc<Self>, params: JoinParams, asked_by: &Asker) -> Answer<JoinResult> {
        let admit_as = forms::host_type(params.admit_as)?;
        let ticket: Ticket = params.ticket.parse().map_err(unreadable_ticket)?;
        // Only a host that is alone can come to change mesh by this.
        let _alone;
        let _changing;
        let live = self.live()?;
        match live.node.is_alone() {
            true => _alone = self.alone().await?,
            false => _changing = self.change()?.0,
        }
        self.ready(&live)?;
        let _listening = self.listen().map_err(cannot_listen)?;
        let redeemed = live.node.redeem(&ticket, admit_as, asked_by).await;
        let redeemed = redeemed.map_err(|error| of_join(error, &ticket))?;
        let outcome = match redeemed.outcome {
            Outcome::Joined => JoinOutcome::Joined,
            Outcome::Admitted => JoinOutcome::Admitted,
            Outcome::Renewed => JoinOutcome::Renewed,
        };
        if redeemed.outcome == Outcome::Joined {
            self.restart(&live).await;
        }
        let node = match self.state() {
            State::Running(now) => summary(&now.node, redeemed.node),
            // It has joined all the same, and says what is wrong when next
            // asked.
            State::Waiting | State::Unreadable(_) => summary(&live.node, redeemed.node),
        };
        Ok(JoinResult {
            outcome,
            mesh_id: redeemed.mesh.to_string(),
            node,
        })
    }

    // spec: MSHM#reviewing-a-removal
    fn review(&self, params: ReviewParams) -> Answer<Review> {
        let live = self.live()?;
        let node = &live.node;
        let subject = match (&params.node, &params.statement_id) {
            (Some(name), None) => Subject::Node(known(node, name)?),
            (None, Some(entry)) => Subject::Entry(statement_id(entry)?),
            _ => return Err(invalid("give either node or statement_id")),
        };
        let choices = chosen(node, &params.choices)?;
        let review = node.review(subject, &choices).map_err(of_review)?;
        let summaries = |nodes: &[NodeId]| nodes.iter().map(|of| summary(node, *of)).collect();
        Ok(Review {
            review: stands_for(subject, &choices, &review),
            node: summary(node, review.node),
            let_in: review
                .let_in
                .iter()
                .map(|let_in| LetIn {
                    node: summary(node, let_in.node),
                    trusted_after: let_in.trusted_after,
                    through: summaries(&let_in.through),
                    kept: let_in.kept,
                    may_keep: let_in.may_keep,
                    may_approve: let_in.may_approve,
                })
                .collect(),
            entries: review
                .entries
                .iter()
                .map(|entry| ReviewedEntry {
                    statement_id: entry.entry.to_string(),
                    node: summary(node, entry.node),
                    signer: summary(node, entry.signer),
                    in_force_now: entry.in_force_now,
                    in_force_after: entry.in_force_after,
                })
                .collect(),
        })
    }

    // spec: MSHM#distrusting-a-node
    async fn distrust(&self, params: DistrustParams, asked_by: &Asker) -> Answer<StatementRef> {
        let (_changing, live) = self.change()?;
        let subject = Subject::Node(known(&live.node, &params.node)?);
        let entry = remove(
            &live.node,
            subject,
            &params.choices,
            &params.review,
            asked_by,
        )?;
        Ok(StatementRef {
            statement_id: entry.to_string(),
        })
    }

    // spec: MSHM#confirming-and-dismissing
    async fn confirm(&self, params: ConfirmParams, asked_by: &Asker) -> Answer<()> {
        let (_changing, live) = self.change()?;
        let subject = Subject::Entry(statement_id(&params.statement_id)?);
        remove(
            &live.node,
            subject,
            &params.choices,
            &params.review,
            asked_by,
        )
        .map(drop)
    }

    // spec: MSHM#confirming-and-dismissing
    async fn dismiss(&self, params: StatementRef, asked_by: &Asker) -> Answer<()> {
        let (_changing, live) = self.change()?;
        let entry = statement_id(&params.statement_id)?;
        live.node.dismiss(entry, asked_by).map_err(of_change)
    }

    /// Leave the mesh for one of this host's own. Nothing else may be changing
    /// meanwhile.
    // spec: MSHM#leaving
    pub(super) async fn leave(
        self: &Arc<Self>,
        live: &Arc<Live>,
        asked_by: &Asker,
    ) -> Answer<LeaveResult> {
        let Live { store, node } = &**live;
        let primary = node.identities()[0];
        // Nothing is known of them once the host has left.
        let peers: Vec<_> = node
            .peers()
            .into_iter()
            .map(|peer| (peer.node, summary(node, peer.node)))
            .collect();
        // spec: MIDN#shared-identities
        let announce = self.shared(live).is_empty();
        store
            .store
            .note_departing(primary, asked_by)
            .map_err(of_store)?;
        let left = async {
            let sealed = self.is_sealed();
            let key = {
                let store = store.clone();
                self.blocking(move |own| own.directory.new_identity(&store.store, sealed))
            };
            let key = key.await.map_err(of_files)?;
            node.leave(&key, announce, asked_by)
                .await
                .map_err(of_change)
        };
        let left = match left.await {
            Ok(left) => left,
            Err(error) => {
                self.stay_unless_departed(live, primary);
                return Err(error);
            }
        };
        self.restart(live).await;
        let told = |heard: Vec<NodeId>| {
            let heard = |node: &NodeId| heard.contains(node);
            let peers = peers.into_iter().filter(|(node, _)| heard(node));
            peers.map(|(_, summary)| summary).collect()
        };
        Ok(LeaveResult {
            told: left.told.map(told),
        })
    }

    // spec: MSHM#identities
    pub(super) async fn give_up(
        &self,
        live: &Live,
        node: NodeId,
        asked_by: &Asker,
    ) -> Answer<LeaveResult> {
        // spec: MIDN#shared-identities
        let announce = !self.shared(live).contains(&node);
        let noted = live.store.store.note_departing(node, asked_by);
        noted.map_err(of_store)?;
        let Left { told } = match live.node.give_up(node, announce, asked_by).await {
            Ok(left) => left,
            Err(error) => {
                self.stay_unless_departed(live, node);
                return Err(of_change(error));
            }
        };
        self.directory.sweep(&live.store);
        self.stir();
        let told = told.map(|told| told.iter().map(|of| summary(&live.node, *of)).collect());
        Ok(LeaveResult { told })
    }

    /// Forget that an identity was to be given up, where nobody can have been
    /// told that it was.
    fn stay_unless_departed(&self, live: &Live, node: NodeId) {
        if live.node.standing(node) != trust::Standing::Departed
            && let Err(error) = live.store.store.stay(node)
        {
            tracing::error!(%node, "an identity may yet be given up: {error}");
        }
        self.directory.sweep(&live.store);
    }

    // spec: MSHM#rotating-the-stealth-secret
    fn end_former(&self, asked_by: &Asker) -> Answer<EndFormerResult> {
        let (_changing, live) = self.change()?;
        match live.node.end_former_secrets(asked_by).map_err(of_node)? {
            0 => Err(invalid("this host accepts no former stealth secret")),
            ended => Ok(EndFormerResult { ended }),
        }
    }

    // spec: MSHM#identities
    async fn add_identity(
        self: &Arc<Self>,
        params: AddIdentityParams,
        asked_by: &Asker,
    ) -> Answer<IdentityRef> {
        let (_changing, live) = self.change()?;
        let node = &live.node;
        let own = node.about(node.identities()[0]).node_type;
        let is_signer = own == Some(trust::NodeType::HOST_SIGNER);
        let ticket = match (&params.ticket, is_signer) {
            (None, true) => None,
            (Some(text), false) => Some(text.parse::<Ticket>().map_err(unreadable_ticket)?),
            (Some(_), true) => {
                return Err(invalid(
                    "a host signer admits an identity of its own, with no ticket",
                ));
            }
            (None, false) => {
                return Err(invalid(
                    "a host member needs a ticket from a host signer of its mesh to add an identity",
                ));
            }
        };
        let sealed = self.is_sealed();
        let key = {
            let store = live.store.clone();
            self.blocking(move |own| own.directory.new_identity(&store.store, sealed))
        };
        let key = key.await.map_err(of_files)?;
        let added = key.node_id();
        let admitted = match &ticket {
            None => node.admit_own(key, asked_by).map_err(of_change),
            Some(ticket) => {
                let redeemed = node.redeem_for(key, ticket, asked_by).await;
                redeemed.map(drop).map_err(|error| of_join(error, ticket))
            }
        };
        if let Err(error) = admitted {
            self.directory.sweep(&live.store);
            return Err(error);
        }
        self.stir();
        Ok(IdentityRef {
            node_id: added.to_string(),
        })
    }

    // spec: MSHM#discarding-an-unreadable-node
    async fn discard(self: &Arc<Self>, asked_by: &Asker) -> Answer<()> {
        let _changing = self.alone().await?;
        let _starting = self.starting.lock().await;
        let State::Unreadable(_) = self.state() else {
            return Err(invalid("this host can read its keys and state"));
        };
        let told = self.told();
        let (sealed, asked_by) = (self.is_sealed(), asked_by.clone());
        let begun = self.blocking(move |own| own.directory.begin_again(sealed, &asked_by));
        let kept = begun.await.map_err(of_files)?;
        match self.start(kept, told).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(OiError::new(
                ErrorCode::MeshUnavailable,
                "the mesh process has yet to be told what to go by",
            )),
            Err(fault) => {
                let problem = format!("{}: {}", fault.file, fault.problem);
                self.fail(fault);
                Err(internal(problem))
            }
        }
    }
}

/// Find a node by its ID or its name.
// spec: MSHM#shared-forms
fn known(node: &Node, text: &str) -> Answer<NodeId> {
    let found = match forms::named(text)? {
        Named::Id(id) => {
            let known = node.about(id).node_type.is_some();
            known.then_some(id).into_iter().collect()
        }
        Named::Name(name) => node.named(name),
    };
    match found[..] {
        [found] => Ok(found),
        [] => Err(not_found(format!("this host knows of no node {text}"))),
        _ => Err(invalid(format!(
            "{text} is the name of several nodes, so give a node ID"
        ))),
    }
}

fn own_identity(node: &Node, text: &str) -> Answer<NodeId> {
    let found = known(node, text)?;
    match node.identities().contains(&found) {
        true => Ok(found),
        false => Err(not_found(format!("{text} is not an identity of this host"))),
    }
}

fn statement_id(text: &str) -> Answer<StatementId> {
    let parsed = text.trim().parse();
    parsed.map_err(|_| invalid(format!("{text:?} is not a statement ID")))
}

/// Read an operator's choices. One that names something unknown is of
/// something that no review holds.
// spec: MSHM#reviewing-a-removal
fn chosen(node: &Node, choices: &Choices) -> Answer<trust::Choices> {
    let nodes = |texts: &[String]| -> Answer<BTreeSet<NodeId>> {
        let found = texts
            .iter()
            .map(|text| known(node, text).map_err(|error| invalid(error.message)));
        found.collect()
    };
    Ok(trust::Choices {
        undo: choices
            .undo
            .iter()
            .map(|text| statement_id(text))
            .collect::<Answer<_>>()?,
        keep: nodes(&choices.keep)?,
        approve: nodes(&choices.approve)?,
        also_distrust: nodes(&choices.also_distrust)?,
    })
}

/// A value for what an operator was shown, and for what they had chosen.
// spec: MSHM#reviewing-a-removal
fn stands_for(subject: Subject, choices: &trust::Choices, review: &trust::Review) -> String {
    let texts = |nodes: &mut dyn Iterator<Item = &NodeId>| -> Vec<String> {
        nodes.map(NodeId::to_string).collect()
    };
    let let_in = review.let_in.iter().map(|let_in| {
        json!([
            let_in.node.to_string(),
            let_in.trusted_after,
            texts(&mut let_in.through.iter()),
            let_in.kept,
            let_in.may_keep,
            let_in.may_approve,
        ])
    });
    let entries = review.entries.iter().map(|entry| {
        json!([
            entry.entry.to_string(),
            entry.node.to_string(),
            entry.signer.to_string(),
            entry.in_force_now,
            entry.in_force_after,
        ])
    });
    let said = json!([
        match subject {
            Subject::Node(node) => json!(["node", node.to_string()]),
            Subject::Entry(entry) => json!(["entry", entry.to_string()]),
        },
        choices
            .undo
            .iter()
            .map(StatementId::to_string)
            .collect::<Vec<_>>(),
        texts(&mut choices.keep.iter()),
        texts(&mut choices.approve.iter()),
        texts(&mut choices.also_distrust.iter()),
        review.node.to_string(),
        let_in.collect::<Vec<_>>(),
        entries.collect::<Vec<_>>(),
    ]);
    let digest = Sha256::digest(said.to_string());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Make the change that a review was of, where it would still come to the same.
// spec: MSHM#distrusting-a-node
fn remove(
    node: &Node,
    subject: Subject,
    choices: &Choices,
    reviewed: &str,
    asked_by: &Asker,
) -> Answer<StatementId> {
    let choices = chosen(node, choices)?;
    let removed = node.remove(subject, &choices, asked_by, |review| {
        stands_for(subject, &choices, review) == reviewed
    });
    removed.map_err(of_change)
}

// spec: MSHM#listing-invites
fn entry_of(node: &Node, invite: &grove::state::Invite) -> Invite {
    Invite {
        invite_id: invite.id.to_string(),
        node_type: forms::node_type(invite.node_type),
        issued_at: forms::timestamp(invite.issued_at),
        expires_at: forms::timestamp(invite.expires_at),
        held_for: invite.held_for.map(|held_for| summary(node, held_for)),
    }
}

fn unreadable_ticket(error: grove::ticket::ParseTicketError) -> OiError {
    invalid(format!("the ticket cannot be read: {error}"))
}

fn cannot_listen(error: std::io::Error) -> OiError {
    internal(format!("this host cannot listen on the mesh port: {error}"))
}

fn of_store(error: StoreError) -> OiError {
    internal(format!("the state of the mesh could not be saved: {error}"))
}

fn of_files(error: FilesError) -> OiError {
    internal(error)
}

fn of_state(error: &StateError) -> OiError {
    internal(error)
}

fn of_node(error: NodeError) -> OiError {
    match error {
        NodeError::NotHostSigner => refused(error.to_string()),
        other => internal(other),
    }
}

fn of_invite(error: InviteError) -> OiError {
    match error {
        InviteError::NotAllowed => {
            refused("this host is a host member, and only a host signer issues tickets")
        }
        InviteError::Moving => busy(),
        InviteError::Lasts | InviteError::NowhereToGo => invalid(error.to_string()),
        InviteError::State { source } => of_state(&source),
    }
}

fn of_review(error: ReviewError) -> OiError {
    match error {
        ReviewError::UnknownNode { .. } | ReviewError::UnknownEntry { .. } => {
            not_found(error.to_string())
        }
        ReviewError::MayNotDistrust { .. } => refused(error.to_string()),
        _ => invalid(error.to_string()),
    }
}

fn of_change(error: ChangeError) -> OiError {
    match error {
        ChangeError::Review { source } => of_review(source),
        ChangeError::Outdated => {
            invalid("what this comes to has changed since it was reviewed, so review it again")
        }
        ChangeError::UnknownEntry { .. } => not_found(error.to_string()),
        ChangeError::NotHostSigner => refused(error.to_string()),
        ChangeError::NotPending { .. } | ChangeError::NotSpare { .. } => invalid(error.to_string()),
        ChangeError::State { source } => of_state(&source),
    }
}

/// Say why a ticket came to nothing, and which of the two hosts it was that
/// refused.
// spec: MSHM#joining
pub(super) fn of_join(error: JoinError, ticket: &Ticket) -> OiError {
    match error {
        JoinError::Own => invalid("this host issued that ticket itself"),
        JoinError::NoAnswer => unreachable(ticket, "nothing answered at"),
        JoinError::CutOff => unreachable(ticket, "the exchange was cut off with the host at"),
        JoinError::RefusedByPeer { refusal } => {
            refused(format!("the other host refused: {}", why(refusal, "it")))
        }
        JoinError::RefusedHere {
            refusal: Refusal::Moving,
        } => busy(),
        JoinError::RefusedHere { refusal } => {
            refused(format!("this host refused: {}", why(refusal, "this host")))
        }
        JoinError::OtherMesh => refused(
            "this host refused: the ticket is for another mesh than the one this host is in",
        ),
        JoinError::Unacceptable { reason } => {
            refused(format!("this host refused the one that answered: {reason}"))
        }
        JoinError::State { source } => of_state(&source),
        JoinError::Node { source } => of_node(source),
        other => internal(other),
    }
}

// spec: MSHM#joining
fn unreachable(ticket: &Ticket, what: &str) -> OiError {
    let addresses = ticket.addresses.iter().map(ToString::to_string);
    let names = ticket.names.iter().map(ToString::to_string);
    let tried: Vec<_> = addresses.chain(names).collect();
    let port = grove::address::MESH_PORT;
    let message = format!(
        "{what} {}. Any firewall on the way has to allow UDP port {port}. \
         A ticket that has expired, or that was used or cancelled, gets no answer either.",
        tried.join(", ")
    );
    OiError::new(ErrorCode::MeshUnreachable, message)
}

fn why(refusal: Refusal, whoever: &str) -> String {
    match refusal {
        Refusal::Ticket => {
            "the ticket has been used, or no longer admits a host of this type".into()
        }
        Refusal::BothHaveSeveral => {
            "both hosts are in meshes of several nodes, which have to be merged".into()
        }
        Refusal::NotHostSigner => {
            "the host that redeems the ticket would have to admit the other, and it is not a \
             host signer"
                .into()
        }
        Refusal::Distrusted => {
            format!("{whoever} distrusts the other, or knows it to have left the mesh")
        }
        Refusal::AddressTaken => "another node of the mesh has the same mesh address".into(),
        Refusal::Moving => format!("{whoever} is changing mesh"),
        Refusal::Unexplained => "it gave no reason that this version knows".into(),
    }
}
