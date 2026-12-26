//! The mesh management methods, as this host's node answers them.

use std::{collections::BTreeSet, sync::Arc, time::Duration};

use grove::{
    address::Place,
    id::{InviteId, NodeId},
    node::{ChangeError, InviteError, JoinError, Left, Node, NodeError, Offer, Outcome, Refusal},
    state::{Asker, StateError},
    ticket::Ticket,
    trust::{self, ReviewError},
};
use seedling_core::runtime::mesh::control::{HELLO, Hello, REVISION, Request, TELL, WATCH};
use seedling_protocol::{
    error::{ErrorCode, OiError, read_params, to_answer},
    mesh::{
        AddIdentityParams, AddressesParams, Admitted, AnnouncedAddress, CancelInviteParams,
        Choices, DescribeParams, DismissParams, EndFormerResult, Identity, IdentityRef, Invite,
        IssueInviteParams, IssuedInvite, JoinOutcome, JoinParams, JoinResult, LeaveResult,
        MeshState, NamesParams, NodeSummary, RemovalParams, RemoveParams, Removed, Review, Route,
        StatusResult, TicketText,
    },
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{RwLockReadGuard, RwLockWriteGuard};
use tracing::warn;

use super::{Live, Process, State};
use crate::{
    files::FilesError,
    forms::{self, Named, summary},
    libraries,
    store::StoreError,
};

/// How long a change that takes a moment is waited for by one that has to be
/// alone.
const TO_BE_ALONE: Duration = Duration::from_secs(1);

type Answer<T = Value> = Result<T, OiError>;

fn refused(message: impl Into<String>) -> OiError {
    OiError::new(ErrorCode::MeshRefused, message)
}

fn busy() -> OiError {
    refused("this server is leaving its mesh, or an operator is changing something else about it")
}

/// Read parameters that hold a ticket. What's wrong with them isn't quoted, as
/// it may be the ticket.
// spec: MSHM#events
fn read_with_ticket<P: DeserializeOwned>(params: Value, takes: &str) -> Answer<P> {
    read_params(params).map_err(|_| OiError::invalid(format!("this takes {takes}")))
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
            Some(actor) => Asker(Some(
                serde_json::to_string(actor)
                    .map_err(OiError::internal)?
                    .into(),
            )),
            None => Asker::NOBODY,
        };
        let asked_by = &asked_by;
        match method.as_str() {
            HELLO => to_answer(Hello {
                version: env!("CARGO_PKG_VERSION").into(),
                revision: REVISION,
                started_at: self.started_at,
                replaced_libraries: libraries::replaced()
                    .inspect_err(|e| warn!("cannot tell which libraries have been replaced: {e}"))
                    .ok()
                    .map(Vec::from_iter),
            }),
            TELL => {
                self.tell(read_params(params)?)
                    .await
                    .map_err(OiError::internal)?;
                Ok(json!({}))
            }
            WATCH => to_answer(
                self.watch(read_params(params)?)
                    .await
                    .map_err(OiError::internal)?,
            ),
            "/mesh/status" => to_answer(self.status()?),
            "/mesh/nodes/list" => to_answer(self.nodes()?),
            "/mesh/describe" => to_answer(self.check_description(read_params(params)?)?),
            "/mesh/names" => to_answer(self.check_names(read_params(params)?).await?),
            "/mesh/nodes/addresses" => to_answer(self.check_addresses(read_params(params)?).await?),
            "/mesh/invites/issue" => to_answer(self.issue(read_params(params)?, asked_by).await?),
            "/mesh/invites/list" => to_answer(self.invites()?),
            "/mesh/invites/cancel" => {
                self.cancel(read_params(params)?, asked_by).await?;
                Ok(json!({}))
            }
            "/mesh/join" => {
                let takes = "ticket, a string, and confirmed, an array of node IDs";
                to_answer(
                    self.join(read_with_ticket(params, takes)?, asked_by)
                        .await?,
                )
            }
            "/mesh/removals/review" => to_answer(self.review(read_params(params)?)?),
            "/mesh/removals/add" => {
                self.remove(read_params(params)?, asked_by)?;
                Ok(json!({}))
            }
            "/mesh/removals/list" => {
                let live = self.live()?;
                let held = live.node.removals();
                let held = held.iter().map(|held| forms::removal(&live.node, held));
                to_answer(held.collect::<Vec<_>>())
            }
            "/mesh/removals/dismiss" => {
                let (_changing, live) = self.change()?;
                let node = known(&live.node, &read_params::<DismissParams>(params)?.node)?;
                let kept = live.node.dismiss(node, asked_by);
                kept.map_err(|error| of_change(&live.node, error))?;
                Ok(json!({}))
            }
            "/mesh/leave" => {
                let _changing = self.alone().await?;
                let live = self.live()?;
                if live.node.is_alone() {
                    return Err(OiError::invalid(
                        "this server is in a mesh of its own already",
                    ));
                }
                to_answer(self.leave(&live, asked_by).await?)
            }
            "/mesh/secret/rotate" => {
                let (_changing, live) = self.change()?;
                live.node.rotate_secret(asked_by).map_err(of_node)?;
                Ok(json!({}))
            }
            "/mesh/secret/end-former" => to_answer(self.end_former(asked_by)?),
            "/mesh/identities/add" => {
                let asked = read_with_ticket(params, "ticket, a string or nothing")?;
                to_answer(self.add_identity(asked, asked_by).await?)
            }
            "/mesh/identities/make-primary" => {
                let (_changing, live) = self.change()?;
                let node = own_identity(&live.node, &read_params::<IdentityRef>(params)?.node_id)?;
                let made = live.node.make_primary(node, asked_by);
                made.map_err(|error| of_change(&live.node, error))?;
                Ok(json!({}))
            }
            "/mesh/identities/give-up" => {
                let (_changing, live) = self.change()?;
                let node = own_identity(&live.node, &read_params::<IdentityRef>(params)?.node_id)?;
                if live.node.identities().first() == Some(&node) {
                    return Err(OiError::invalid(
                        "that is the primary identity, which this server gives up by leaving the mesh",
                    ));
                }
                to_answer(self.give_up(&live, node, asked_by).await?)
            }
            "/mesh/discard" => {
                self.discard(asked_by).await?;
                Ok(json!({}))
            }
            other => Err(OiError::not_found(format!(
                "the mesh process has no method {other}"
            ))),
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

    /// Change something that leaves the host in its mesh, while no other
    /// request takes it out.
    // spec: MSHM#refusals
    fn change(&self) -> Answer<(RwLockReadGuard<'_, ()>, Arc<Live>)> {
        let live = self.live()?;
        let changing = self.changing.try_read().map_err(|_| busy())?;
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
        let identities = node.identities();
        let primary = identities[0];
        let type_of = |identity| node.about(identity).node_type.map(forms::node_type);
        let secrets = node.accepted_secrets();
        let former = secrets.len().saturating_sub(1);
        let changed_at = match secrets.first() {
            Some(current) => live.store.store.secret_held_since(*current),
            None => Ok(None),
        };
        let changed_at = changed_at.map_err(|error| {
            OiError::internal(format!("the state of the mesh could not be read: {error}"))
        })?;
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
            alone: Some(node.is_alone()),
            description: told.description,
            node_type: type_of(primary),
            identities: Some(
                identities
                    .iter()
                    .map(|identity| Identity {
                        node_id: identity.to_string(),
                        mesh_name: grove::address::MeshName::of(*identity).to_string(),
                        mesh_address: grove::address::mesh_address(*identity).to_string(),
                        node_type: type_of(*identity),
                        primary: *identity == primary,
                    })
                    .collect(),
            ),
            addresses: Some(own.chain(learned).collect()),
            names: Some(told.names),
            secret_behind: Some(behind.into_iter().map(|of| summary(node, of)).collect()),
            canopy_nodes: Some(
                node.environments()
                    .keys()
                    .map(|of| summary(node, *of))
                    .collect(),
            ),
            former_secrets: Some(former),
            secret_changed_at: changed_at.map(forms::timestamp),
        })
    }

    // spec: MSHM#listing-nodes
    fn nodes(&self) -> Answer<Vec<seedling_protocol::mesh::Node>> {
        let live = self.live()?;
        let node = &live.node;
        let told = self.told().unwrap_or_default();
        let peers = node.peers().into_iter().map(|peer| {
            let id = peer.node.to_string();
            seedling_protocol::mesh::Node {
                node: summary(node, peer.node),
                mesh_address: grove::address::mesh_address(peer.node).to_string(),
                route: match peer.route {
                    grove::node::Route::Direct => Route::Direct,
                    grove::node::Route::Idle => Route::Idle,
                    grove::node::Route::None => Route::None,
                },
                last_connected_at: peer.last_connected.map(forms::timestamp),
                last_heard_at: peer.last_heard.map(forms::timestamp),
                admitted_by: summary(node, peer.admitted_by),
                admitted_by_revoked: peer.admitted_by_revoked,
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
                .map_err(|error| OiError::invalid(error.to_string()))?;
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
                return Err(OiError::invalid(format!(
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
            true => Err(OiError::invalid(format!(
                "a server announces no more than {most} names"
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
            return Err(OiError::invalid("that is this server itself"));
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
            ticket: TicketText(ticket.to_text().to_string()),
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
        let missing =
            || OiError::not_found("there is no such invite, or it is used or expired by now");
        let invite: InviteId = params.invite_id.trim().parse().map_err(|_| missing())?;
        match live
            .node
            .cancel_invite(invite, asked_by)
            .map_err(OiError::internal)?
        {
            true => Ok(()),
            false => Err(missing()),
        }
    }

    // spec: MSHM#joining
    async fn join(&self, params: JoinParams, asked_by: &Asker) -> Answer<JoinResult> {
        let ticket: Ticket = params.ticket.0.parse().map_err(unreadable_ticket)?;
        let mut confirmed = BTreeSet::new();
        let mut names = Vec::new();
        for text in &params.confirmed {
            match forms::named(text)? {
                Named::Id(node) => _ = confirmed.insert(node),
                Named::Name(name) => names.push(name),
            }
        }
        let (_changing, live) = self.change()?;
        let node = &live.node;
        let _listening = self.listen().map_err(cannot_listen)?;
        let mut redeemed;
        loop {
            redeemed = node
                .redeem(&ticket, &confirmed, asked_by)
                .await
                .map_err(|error| of_join(error, &ticket))?;
            // Which nodes a name is of is only known once the other host has
            // said whom it trusts.
            // spec: MSHM#shared-forms
            let before = confirmed.len();
            let hosts = redeemed.hosts.iter().map(|host| host.node);
            confirmed.extend(hosts.filter(|host| names.iter().any(|name| name.is_of(*host))));
            if redeemed.outcome != Outcome::Unconfirmed || confirmed.len() == before {
                break;
            }
        }
        self.stir();
        let hosts = redeemed.hosts.iter().map(|host| NodeSummary {
            description: host.description.as_ref().map(ToString::to_string),
            ..summary(node, host.node)
        });
        let removed = redeemed.removed.iter().map(|of| summary(node, *of));
        Ok(JoinResult {
            outcome: match redeemed.outcome {
                Outcome::Joined => JoinOutcome::Joined,
                Outcome::Renewed => JoinOutcome::Renewed,
                Outcome::Unconfirmed => JoinOutcome::Unconfirmed,
            },
            node: summary(node, redeemed.node),
            hosts: hosts.collect(),
            devices: redeemed.devices,
            removed: removed.collect(),
        })
    }

    // spec: MSHM#reviewing-a-removal
    fn review(&self, params: RemovalParams) -> Answer<Review> {
        let live = self.live()?;
        let node = &live.node;
        let choices = chosen(node, &params.choices)?;
        let review = node.review(known(node, &params.node)?, &choices);
        let review = review.map_err(|error| of_review(node, error))?;
        Ok(Review {
            review: stands_for(&choices, &review),
            node: summary(node, review.node),
            admitted: review
                .admitted
                .iter()
                .map(|let_in| Admitted {
                    node: summary(node, let_in.node),
                    admitted_by: summary(node, let_in.admitted_by),
                    kept: let_in.kept,
                })
                .collect(),
            removed: review
                .removed
                .iter()
                .map(|dropped| Removed {
                    node: summary(node, dropped.node),
                    removed_by: summary(node, dropped.removed_by),
                    undone: dropped.undone,
                    trusted_after: dropped.trusted_after,
                })
                .collect(),
        })
    }

    /// Make the removal that a review was of, where it would still come to the
    /// same.
    // spec: MSHM#removing-a-node
    fn remove(&self, params: RemoveParams, asked_by: &Asker) -> Answer<()> {
        let RemoveParams { removal, review } = params;
        let (_changing, live) = self.change()?;
        let node = known(&live.node, &removal.node)?;
        let choices = chosen(&live.node, &removal.choices)?;
        let removed = live.node.remove(node, &choices, asked_by, |now| {
            stands_for(&choices, now) == review
        });
        removed.map_err(|error| of_change(&live.node, error))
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
            node.leave(key.node_id(), announce, asked_by)
                .await
                .map_err(|error| of_change(node, error))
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
                return Err(of_change(&live.node, error));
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
            0 => Err(OiError::invalid(
                "this server accepts no old stealth secret",
            )),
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
            (Some(text), false) => Some(text.0.parse::<Ticket>().map_err(unreadable_ticket)?),
            (Some(_), true) => {
                return Err(OiError::invalid(
                    "this server is a host signer, which lets in its own identities and needs no ticket",
                ));
            }
            (None, false) => {
                return Err(OiError::invalid(
                    "this server is a host member, which cannot let others in, so adding an identity takes \
                     a ticket from a host signer of its mesh",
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
            None => {
                let admitted = node.admit_own(key, asked_by);
                admitted.map_err(|error| of_change(node, error))
            }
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
            return Err(OiError::invalid("this server can read its keys and state"));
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
                Err(OiError::internal(problem))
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
        [] => Err(OiError::not_found(format!(
            "this server knows of no node {text}"
        ))),
        _ => Err(OiError::invalid(format!(
            "{text} is the name of several nodes, so give a node ID"
        ))),
    }
}

fn own_identity(node: &Node, text: &str) -> Answer<NodeId> {
    let found = known(node, text)?;
    match node.identities().contains(&found) {
        true => Ok(found),
        false => Err(OiError::not_found(format!(
            "{text} is not an identity of this server"
        ))),
    }
}

/// Read an operator's choices. One that names something unknown is of
/// something that no review holds.
// spec: MSHM#reviewing-a-removal
fn chosen(node: &Node, choices: &Choices) -> Answer<trust::Choices> {
    let nodes = |texts: &[String]| -> Answer<BTreeSet<NodeId>> {
        let found = texts
            .iter()
            .map(|text| known(node, text).map_err(|error| OiError::invalid(error.message)));
        found.collect()
    };
    Ok(trust::Choices {
        reason: choices.reason.map(forms::read_reason),
        keep: nodes(&choices.keep)?,
        undo: nodes(&choices.undo)?,
    })
}

/// A value for what an operator was shown, and for what they had chosen.
// spec: MSHM#reviewing-a-removal
fn stands_for(choices: &trust::Choices, review: &trust::Review) -> String {
    let texts =
        |nodes: &BTreeSet<NodeId>| -> Vec<String> { nodes.iter().map(NodeId::to_string).collect() };
    let admitted = review.admitted.iter().map(|let_in| {
        json!([
            let_in.node.to_string(),
            let_in.admitted_by.to_string(),
            let_in.kept,
        ])
    });
    let removed = review.removed.iter().map(|dropped| {
        json!([
            dropped.node.to_string(),
            dropped.removed_by.to_string(),
            dropped.undone,
            dropped.trusted_after,
        ])
    });
    let said = json!([
        review.node.to_string(),
        choices.reason.map(|reason| forms::reason(reason).as_str()),
        texts(&choices.keep),
        texts(&choices.undo),
        admitted.collect::<Vec<_>>(),
        removed.collect::<Vec<_>>(),
    ]);
    let digest = Sha256::digest(said.to_string());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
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
    OiError::invalid(format!("the ticket cannot be read: {error}"))
}

fn cannot_listen(error: std::io::Error) -> OiError {
    OiError::internal(format!(
        "this server cannot listen on the mesh port: {error}"
    ))
}

fn of_store(error: StoreError) -> OiError {
    OiError::internal(format!("the state of the mesh could not be saved: {error}"))
}

fn of_files(error: FilesError) -> OiError {
    OiError::internal(error)
}

fn of_state(error: &StateError) -> OiError {
    OiError::internal(error)
}

fn of_node(error: NodeError) -> OiError {
    match error {
        NodeError::NotHostSigner => refused(
            "this server is a host member, and only a host signer changes the stealth secret",
        ),
        other => OiError::internal(other),
    }
}

fn of_invite(error: InviteError) -> OiError {
    match error {
        InviteError::NotAllowed => {
            refused("this server is a host member, which cannot let others in")
        }
        InviteError::Lasts | InviteError::NowhereToGo => OiError::invalid(error.to_string()),
        InviteError::State { source } => of_state(&source),
    }
}

fn of_review(on: &Node, error: ReviewError) -> OiError {
    let called = |node| summary(on, node).called();
    match error {
        ReviewError::UnknownNode { node } => {
            OiError::not_found(format!("this server knows of no node {}", called(node)))
        }
        ReviewError::Itself { node } => {
            OiError::invalid(format!("{} is this server itself", called(node)))
        }
        ReviewError::Gone { node } => OiError::invalid(format!(
            "{} has been removed already, or has left",
            called(node)
        )),
        ReviewError::NotAllowed { node } => {
            refused(format!("this server may not remove {}", called(node)))
        }
        ReviewError::NoReason { node } => OiError::invalid(format!(
            "{} can let others in, so say whether it was replaced or returned (retired), or lost \
             or stolen (revoked)",
            called(node)
        )),
        ReviewError::NeedlessReason { node } => OiError::invalid(format!(
            "{} cannot let others in, so it is removed as neither retired nor revoked",
            called(node)
        )),
        ReviewError::NoSuchChoice { node } => OiError::invalid(format!(
            "this removal leaves nothing to choose about {}",
            called(node)
        )),
    }
}

fn of_change(on: &Node, error: ChangeError) -> OiError {
    let called = |node| summary(on, node).called();
    match error {
        ChangeError::Review { source } => of_review(on, source),
        ChangeError::Outdated => OiError::invalid(
            "what this comes to has changed since it was reviewed, so review it again",
        ),
        ChangeError::NotHostSigner => {
            refused("this server is a host member, which cannot let in an identity, even its own")
        }
        ChangeError::NotPending { node } => OiError::invalid(format!(
            "no other server's removal of {} awaits a decision here",
            called(node)
        )),
        ChangeError::NotSpare { node } => OiError::invalid(format!(
            "{} is not an identity that this server can do without",
            called(node)
        )),
        ChangeError::State { source } => of_state(&source),
    }
}

/// Say why a ticket came to nothing, and which of the two hosts it was that
/// refused.
// spec: MSHM#joining
pub(super) fn of_join(error: JoinError, ticket: &Ticket) -> OiError {
    match error {
        JoinError::Own => OiError::invalid("this server issued that ticket itself"),
        JoinError::NoAnswer => unreachable(ticket, "nothing answered at"),
        JoinError::CutOff => unreachable(ticket, "the exchange was cut off with the server at"),
        JoinError::RefusedByPeer { refusal } => {
            refused(format!("the other server refused: {}", why(refusal, "it")))
        }
        JoinError::RefusedHere {
            refusal: Refusal::Busy,
        } => busy(),
        JoinError::RefusedHere { refusal } => refused(format!(
            "this server refused: {}",
            why(refusal, "this server")
        )),
        JoinError::Unacceptable { reason } => refused(format!(
            "this server refused the one that answered: {reason}"
        )),
        JoinError::State { source } => of_state(&source),
        JoinError::Node { source } => of_node(source),
        other => OiError::internal(other),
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
            "the ticket has been used, or no longer lets in a server of this type".into()
        }
        Refusal::OtherEnvironment => {
            "the two are in meshes of different Canopy environments".into()
        }
        Refusal::Removed => format!(
            "the other has left the mesh, or was removed by {whoever} or by one that {whoever} \
             trusts"
        ),
        Refusal::AddressTaken => "another node has the same mesh address".into(),
        Refusal::Busy => format!("{whoever} is joining another, or is leaving its mesh"),
        Refusal::HostMember => {
            "it trusts other nodes already, and is a host member, which cannot let others in".into()
        }
        Refusal::ForHostMember => {
            "the ticket is for a host member, and this server trusts other nodes already".into()
        }
        Refusal::NotInMesh => {
            "only a server of the same mesh can let in another identity, and the two do not \
             trust each other"
                .into()
        }
        Refusal::Unexplained => "it gave no reason that this version knows".into(),
    }
}
