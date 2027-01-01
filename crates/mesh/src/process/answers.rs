//! The mesh management methods, as this host's node answers them.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    sync::Arc,
    time::{Duration, SystemTime},
};

use grove::{
    address::Place,
    id::{InviteId, NodeId},
    key::IdentityKey,
    node::{Left, Node, Offer, Outcome},
    state::Asker,
    ticket::Ticket,
    trust,
};
use seedling_core::runtime::mesh::control::{
    CONNECTIONS_MARK, CONNECTIONS_UNMARKED, HELLO, Hello, RESOLVE, REVISION, Request,
    ResolveParams, Resolved, TELL, WATCH,
};
use seedling_protocol::{
    error::{ErrorCode, OiError, read_params, to_answer},
    mesh::{
        AddIdentityParams, AddressLeftOut, AddressesParams, Admitted, AnnouncedAddress,
        CancelInviteParams, Choices, DescribeParams, DismissParams, EndFormerResult,
        ExcludedNetwork, Identity, IdentityRef, Invite, IssueInviteParams, IssuedInvite,
        JoinOutcome, JoinParams, JoinResult, LeaveResult, MeshState, NamesParams, NodeSummary,
        NodesResult, PathUse, RelayedPair, Relaying, RelayingParams, RemovalParams, RemovalsResult,
        RemoveParams, Removed, Review, Route, StatusResult, TicketText,
        services::{ConnectionsParams, OfferedParams, OfferedResult},
    },
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{RwLockReadGuard, RwLockWriteGuard};
use tracing::warn;

use super::{
    Live, Process, State,
    refusals::{
        busy, cannot_listen, of_change, of_invite, of_join, of_log, of_node, of_reading, of_review,
        of_store, unreadable_ticket,
    },
};
use crate::{
    files::Fault,
    forms::{self, Named, entry_of, stands_for, summary},
    libraries,
    listing::{self, Long, ROOM, shares},
};

/// How long a change that takes a moment is waited for by one that has to be
/// alone.
const TO_BE_ALONE: Duration = Duration::from_secs(1);

/// How long a peer has to say what it offers.
// spec: MSHM#services-a-peer-offers
const TO_OFFER: Duration = Duration::from_secs(10);

/// How many of the relays on the way to a node to name. No node sets a limit on
/// how many there are in a route that it is given.
// spec: MSHM#listing-nodes
const MAX_RELAYS: usize = 8;

pub(super) type Answer<T = Value> = Result<T, OiError>;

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
            TELL => to_answer(
                self.tell(read_params(params)?)
                    .await
                    .map_err(OiError::internal)?,
            ),
            WATCH => to_answer(
                self.watch(read_params(params)?)
                    .await
                    .map_err(OiError::internal)?,
            ),
            CONNECTIONS_UNMARKED => {
                let entries = self.log.unmarked(read_params(params)?).await;
                to_answer(entries.map_err(of_log)?)
            }
            CONNECTIONS_MARK => {
                let marked = self.log.mark(read_params(params)?).await;
                marked.map_err(of_log)?;
                Ok(json!({}))
            }
            RESOLVE => to_answer(self.resolve(read_params(params)?)?),
            "/mesh/connections/list" => {
                let asked: ConnectionsParams = read_params(params)?;
                // The host need not know of the node any more.
                let node = asked.node.as_deref().map(forms::named).transpose()?;
                to_answer(self.log.list(node, asked).await.map_err(of_log)?)
            }
            "/mesh/services/offered" => to_answer(self.offered(read_params(params)?).await?),
            "/mesh/services/find" => to_answer(self.find(read_params(params)?).await?),
            "/mesh/status" => to_answer(self.status()?),
            "/mesh/nodes/list" => to_answer(self.nodes()?),
            "/mesh/describe" => to_answer(self.check_description(read_params(params)?)?),
            "/mesh/names" => to_answer(self.check_names(read_params(params)?)?),
            "/mesh/nodes/addresses" => to_answer(self.check_addresses(read_params(params)?)?),
            "/mesh/relaying/set" => to_answer(self.check_relaying(read_params(params)?)?),
            "/mesh/relaying/list" => to_answer(self.relayed()?),
            "/mesh/invites/issue" => to_answer(self.issue(read_params(params)?, asked_by)?),
            "/mesh/invites/list" => to_answer(self.invites()?),
            "/mesh/invites/cancel" => {
                self.cancel(read_params(params)?, asked_by)?;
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
            "/mesh/removals/list" => to_answer(self.removals()?),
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
    pub(super) fn live(&self) -> Answer<Arc<Live>> {
        let problem = match self.state() {
            State::Running(live) => return Ok(live),
            State::Waiting => "the mesh process is starting".into(),
            State::Stopped(fault @ Fault::Unreadable { .. }) => {
                format!("the mesh process cannot read {fault}")
            }
            State::Stopped(fault @ Fault::Unusable { .. }) => {
                format!("the mesh process cannot use {fault}")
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

    /// Say which node each of several texts names.
    // spec: MSHM#shared-forms
    fn resolve(&self, params: ResolveParams) -> Answer<Vec<Resolved>> {
        let (_changing, live) = match params.to_change {
            true => self
                .change()
                .map(|(changing, live)| (Some(changing), live))?,
            false => (None, self.live()?),
        };
        let own = live.node.identities();
        let resolved = params.nodes.iter().map(|text| {
            let found = known(&live.node, text);
            // One that is given in full can be told of whether or not it is
            // trusted.
            let node = found
                .as_ref()
                .ok()
                .copied()
                .or_else(|| match forms::named(text) {
                    Ok(Named::Id(node)) => Some(node),
                    Ok(Named::Name(_)) | Err(_) => None,
                });
            Resolved {
                node: node.map(|node| summary(&live.node, node)),
                own: node.is_some_and(|node| own.contains(&node)),
                problem: found.err(),
            }
        });
        Ok(resolved.collect())
    }

    // spec: MSHM#services-a-peer-offers
    async fn offered(&self, params: OfferedParams) -> Answer<OfferedResult> {
        let live = self.live()?;
        let node = known(&live.node, &params.node)?;
        if live.node.identities().contains(&node) {
            return Err(OiError::invalid(format!(
                "{} is this server itself",
                summary(&live.node, node).called()
            )));
        }
        let answered = tokio::time::timeout(TO_OFFER, live.node.services_of(node)).await;
        let Ok(Some(mut offered)) = answered else {
            return Err(OiError::new(
                ErrorCode::MeshUnreachable,
                format!(
                    "{} did not say what it offers",
                    summary(&live.node, node).called()
                ),
            ));
        };
        offered.sort();
        let offered = Long::of(offered, |service| forms::offered(&service)).within(ROOM);
        Ok(OfferedResult {
            services: offered.listed,
            unlisted: offered.unlisted,
        })
    }

    // spec: MSHM#status
    fn status(&self) -> Answer<StatusResult> {
        let told = self.told().unwrap_or_default();
        let without = |state, problem: &str| {
            let description = told.description.clone();
            Ok(StatusResult::without_a_node(state, problem, description))
        };
        let live = match self.state() {
            State::Running(live) => live,
            State::Waiting => {
                return without(MeshState::Unavailable, "the mesh process is starting");
            }
            State::Stopped(fault) => {
                let state = match fault {
                    Fault::Unreadable { .. } => MeshState::Unreadable,
                    Fault::Unusable { .. } => MeshState::Unusable,
                };
                return without(state, &fault.to_string());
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
        let changed_at = changed_at.map_err(of_reading)?;
        let mut behind = match former {
            0 => Vec::new(),
            _ => node.nodes_behind(),
        };
        listing::by_weight(node, &mut behind, |of| *of);
        let canopy = node.environments().into_keys().collect();
        let canopy = Long::of(canopy, |of| summary(node, of));
        let behind = Long::of(behind, |of| summary(node, of));
        let [for_canopy, for_behind] = shares(ROOM, [canopy.size, behind.size]);
        let (canopy, behind) = (canopy.within(for_canopy), behind.within(for_behind));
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
            secret_behind: Some(behind.listed),
            secret_behind_unlisted: Some(behind.unlisted),
            canopy_nodes: Some(canopy.listed),
            canopy_nodes_unlisted: Some(canopy.unlisted),
            former_secrets: Some(former),
            secret_changed_at: changed_at.map(forms::timestamp),
            relaying: Some(Relaying {
                settings: told.relaying,
                rate: node.relaying_rate(),
            }),
        })
    }

    // spec: MSHM#listing-nodes
    fn nodes(&self) -> Answer<NodesResult> {
        let live = self.live()?;
        let node = &live.node;
        let told = self.told().unwrap_or_default();
        let mut peers = node.peers();
        listing::by_weight(node, &mut peers, |peer| peer.node);
        let peers = Long::of(peers, |peer| {
            let id = peer.node.to_string();
            let (route, relays) = match peer.route {
                grove::node::Route::Direct => (Route::Direct, Vec::new()),
                grove::node::Route::Relayed(relays) => (Route::Relayed, relays),
                grove::node::Route::Idle => (Route::Idle, Vec::new()),
                grove::node::Route::None => (Route::None, Vec::new()),
            };
            seedling_protocol::mesh::Node {
                node: summary(node, peer.node),
                mesh_address: grove::address::mesh_address(peer.node).to_string(),
                route,
                relays_unlisted: relays.len().saturating_sub(MAX_RELAYS),
                relays: relays
                    .into_iter()
                    .take(MAX_RELAYS)
                    .map(|relay| summary(node, relay))
                    .collect(),
                last_connected_at: peer.last_connected.map(forms::timestamp),
                last_heard_at: peer.last_heard.map(forms::timestamp),
                admitted_by: summary(node, peer.admitted_by),
                admitted_by_revoked: peer.admitted_by_revoked,
                addresses: told.addresses.get(&id).cloned().unwrap_or_default(),
                addresses_left_out: self.left_out(peer.left_out),
                unread: peer.unread,
                incompatible: peer.incompatible,
            }
        });
        let peers = peers.within(ROOM);
        Ok(NodesResult {
            nodes: peers.listed,
            unlisted: peers.unlisted,
        })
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
    fn check_names(&self, params: NamesParams) -> Answer<NamesParams> {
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

    /// Where a request says that a node is, unless that is an address of this
    /// host's own that the mesh leaves alone.
    // spec: MSHM#shared-forms
    fn place(&self, text: &str) -> Answer<Place> {
        let place = forms::place(text)?;
        let network = match place {
            Place::Address(address) => self.network_holding(address),
            Place::Name(_) => None,
        };
        // spec: MPRC#excluded-interfaces
        let whose = match network {
            Some(ExcludedNetwork::Tailscale) => "this server's own Tailscale address",
            Some(ExcludedNetwork::Containers) => {
                "this server's own address on its containers' network"
            }
            None => return Ok(place),
        };
        Err(OiError::invalid(format!(
            "{:?} is {whose}, which the mesh does not use",
            text.trim()
        )))
    }

    fn places(&self, texts: &[String]) -> Answer<Vec<Place>> {
        texts.iter().map(|text| self.place(text)).collect()
    }

    /// Those of the addresses at which a node isn't tried that an operator
    /// could give for it, as they would be given. One that leads over an
    /// interface which is excluded no longer is about to be tried.
    // spec: MSHM#listing-nodes
    pub(super) fn left_out(&self, left_out: BTreeMap<SocketAddr, u32>) -> Vec<AddressLeftOut> {
        let left_out = left_out.into_iter().filter_map(|(address, interface)| {
            Some(AddressLeftOut {
                address: forms::placed(&Place::Address(address)),
                network: self.network_of(interface)?,
            })
        });
        left_out
            .filter(|left_out| self.place(&left_out.address).is_ok())
            .collect()
    }

    /// See whether a node can be tried at these places, and give both as they
    /// are written in full. The runtime keeps them, and then tells them.
    // spec: MSHM#setting-a-peers-addresses
    fn check_addresses(&self, params: AddressesParams) -> Answer<AddressesParams> {
        let (_changing, live) = self.change()?;
        let node = known(&live.node, &params.node)?;
        if live.node.identities().contains(&node) {
            return Err(OiError::invalid("that is this server itself"));
        }
        let mut addresses = Vec::new();
        for place in self.places(&params.addresses)? {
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

    /// See whether the host can be made to relay like this. The runtime keeps
    /// it, and then tells it.
    // spec: MSHM#setting-how-the-host-relays
    fn check_relaying(&self, params: RelayingParams) -> Answer<RelayingParams> {
        let _changing = self.change()?;
        params.check()?;
        Ok(params)
    }

    // spec: MSHM#listing-what-is-relayed
    fn relayed(&self) -> Answer<Vec<RelayedPair>> {
        let live = self.live()?;
        let node = &live.node;
        let now = SystemTime::now();
        live.relayed.count(node.take_relayed(), now);
        let carried = live.relayed.over_a_day(&live.store.store, now);
        let carried = carried.map_err(of_reading)?;
        let pairs = node.relayed().into_iter().map(|pair| RelayedPair {
            nodes: pair.nodes.map(|of| summary(node, of)),
            usage: match pair.usage {
                grove::node::PathUse::InUse => PathUse::InUse,
                grove::node::PathUse::Backup => PathUse::Backup,
            },
            rate: pair.rate,
            carried: carried.get(&pair.nodes).copied().unwrap_or_default(),
        });
        Ok(pairs.collect())
    }

    // spec: MSHM#issuing-an-invite
    fn issue(&self, params: IssueInviteParams, asked_by: &Asker) -> Answer<IssuedInvite> {
        let offer = Offer {
            node_type: forms::host_type(params.node_type)?,
            lasts: Offer::SHORTEST * params.days,
            places: self.places(&params.addresses)?,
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
    fn cancel(&self, params: CancelInviteParams, asked_by: &Asker) -> Answer<()> {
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
                .map_err(|error| of_join(error, |by| self.network_of(by)))?;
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
        let removed = Long::of(redeemed.removed, |of| summary(node, of));
        let mut hosts = redeemed.hosts;
        hosts.sort_by_key(|host| confirmed.contains(&host.node));
        let hosts = Long::of(hosts, |host| NodeSummary {
            description: host.description.as_ref().map(ToString::to_string),
            ..summary(node, host.node)
        });
        let [for_removed, for_hosts] = shares(ROOM, [removed.size, hosts.size]);
        let (removed, hosts) = (removed.within(for_removed), hosts.within(for_hosts));
        Ok(JoinResult {
            outcome: match redeemed.outcome {
                Outcome::Joined => JoinOutcome::Joined,
                Outcome::Renewed => JoinOutcome::Renewed,
                Outcome::Unconfirmed => JoinOutcome::Unconfirmed,
            },
            node: summary(node, redeemed.node),
            hosts: hosts.listed,
            hosts_unlisted: hosts.unlisted,
            devices: redeemed.devices,
            removed: removed.listed,
            removed_unlisted: removed.unlisted,
        })
    }

    // spec: MSHM#reviewing-a-removal
    fn review(&self, params: RemovalParams) -> Answer<Review> {
        let live = self.live()?;
        let node = &live.node;
        let choices = chosen(node, &params.choices)?;
        let review = node.review(removable(node, &params.node)?, &choices);
        let mut review = review.map_err(|error| of_review(node, error))?;
        // Of all of it, whatever there is room to list.
        let value = stands_for(&choices, &review);
        listing::for_review(node, &mut review.unread, |of| *of);
        listing::for_review(node, &mut review.removed, |dropped| dropped.node);
        listing::for_review(node, &mut review.admitted, |let_in| let_in.node);
        let unread = Long::of(review.unread, |of| summary(node, of));
        let removed = Long::choosing(
            review.removed,
            |dropped| dropped.undone,
            |dropped| Removed {
                node: summary(node, dropped.node),
                removed_by: summary(node, dropped.removed_by),
                undone: dropped.undone,
                trusted_after: dropped.trusted_after,
            },
        );
        let admitted = Long::choosing(
            review.admitted,
            |let_in| let_in.kept,
            |let_in| Admitted {
                node: summary(node, let_in.node),
                admitted_by: summary(node, let_in.admitted_by),
                kept: let_in.kept,
            },
        );
        let [for_unread, for_removed, for_admitted] =
            shares(ROOM, [unread.size, removed.size, admitted.size]);
        let unread = unread.within(for_unread);
        let removed = removed.within(for_removed);
        let admitted = admitted.within(for_admitted);
        Ok(Review {
            review: value,
            node: summary(node, review.node),
            node_is_unread: node.is_unread(review.node),
            unread: unread.listed,
            unread_unlisted: unread.unlisted,
            admitted: admitted.listed,
            admitted_unlisted: admitted.unlisted,
            removed: removed.listed,
            removed_unlisted: removed.unlisted,
        })
    }

    // spec: MSHM#listing-removals
    fn removals(&self) -> Answer<RemovalsResult> {
        let live = self.live()?;
        let node = &live.node;
        let mut held = node.removals();
        listing::of_removals(node, &mut held);
        let choices: Vec<_> = held.iter().map(|held| forms::choices(node, held)).collect();
        let mut sizes: Vec<_> = choices
            .iter()
            .map(|[undo, keep]| undo.size + keep.size)
            .collect();
        let held = Long::of(held, |held| forms::removal(node, &held));
        let [for_held, for_choices] = shares(ROOM, [held.size, sizes.iter().sum()]);
        let mut held = held.within(for_held);
        sizes.truncate(held.listed.len());
        let each = shares(for_choices, sizes);
        for ((removal, [undo, keep]), room) in held.listed.iter_mut().zip(choices).zip(each) {
            let [for_undo, for_keep] = shares(room, [undo.size, keep.size]);
            let (undo, keep) = (undo.within(for_undo), keep.within(for_keep));
            removal.choices_unlisted = undo.unlisted + keep.unlisted;
            (removal.undo, removal.keep) = (undo.listed, keep.listed);
        }
        Ok(RemovalsResult {
            removals: held.listed,
            unlisted: held.unlisted,
        })
    }

    /// Make the removal that a review was of, where it would still come to the
    /// same.
    // spec: MSHM#removing-a-node
    fn remove(&self, params: RemoveParams, asked_by: &Asker) -> Answer<()> {
        let RemoveParams { removal, review } = params;
        let (_changing, live) = self.change()?;
        let node = removable(&live.node, &removal.node)?;
        let choices = chosen(&live.node, &removal.choices)?;
        let removed = live.node.remove(node, &choices, asked_by, |now| {
            stands_for(&choices, now) == review
        });
        removed.map_err(|error| of_change(&live.node, error))
    }

    async fn new_identity(self: &Arc<Self>, live: &Live) -> Answer<IdentityKey> {
        let (store, sealed) = (live.store.clone(), self.is_sealed());
        let made = self.blocking(move |own| own.directory.new_identity(&store.store, sealed));
        made.await.map_err(OiError::internal)
    }

    /// Leave the mesh for one of this host's own. Nothing else may be changing
    /// meanwhile.
    // spec: MSHM#leaving
    pub(super) async fn leave(
        self: &Arc<Self>,
        live: &Arc<Live>,
        asked_by: &Asker,
    ) -> Answer<LeaveResult> {
        let Live { store, node, .. } = &**live;
        let primary = node.identities()[0];
        // Nothing is known of them once the host has left.
        let mut peers = node.peers();
        listing::by_weight(node, &mut peers, |peer| peer.node);
        let peers: Vec<_> = peers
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
            let key = self.new_identity(live).await?;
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
        let told = left.told.map(|heard| {
            let heard: BTreeSet<_> = heard.into_iter().collect();
            let peers = peers.into_iter().filter(|(node, _)| heard.contains(node));
            peers.map(|(_, summary)| summary).collect()
        });
        Ok(told_of(told, |summary| summary))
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
        self.directory.sweep(&live.store.store);
        self.stir();
        let told = told.map(|mut told| {
            listing::by_weight(&live.node, &mut told, |of| *of);
            told
        });
        Ok(told_of(told, |of| summary(&live.node, of)))
    }

    /// Forget that an identity was to be given up, where nobody can have been
    /// told that it was.
    fn stay_unless_departed(&self, live: &Live, node: NodeId) {
        if live.node.standing(node) != trust::Standing::Departed
            && let Err(error) = live.store.store.stay(node)
        {
            tracing::error!(%node, "an identity may yet be given up: {error}");
        }
        self.directory.sweep(&live.store.store);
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
        let key = self.new_identity(&live).await?;
        let added = key.node_id();
        let admitted = match &ticket {
            None => {
                let admitted = node.admit_own(key, asked_by);
                admitted.map_err(|error| of_change(node, error))
            }
            Some(ticket) => {
                let redeemed = node.redeem_for(key, ticket, asked_by).await;
                redeemed
                    .map(drop)
                    .map_err(|error| of_join(error, |by| self.network_of(by)))
            }
        };
        if let Err(error) = admitted {
            self.directory.sweep(&live.store.store);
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
        match self.state() {
            State::Stopped(Fault::Unreadable { .. }) => {}
            // spec: MPRC#mesh-state-migrations
            State::Stopped(Fault::Unusable { .. }) => {
                return Err(OiError::invalid(
                    "this server's mesh state is undamaged, and another version of Seedling can \
                     use it",
                ));
            }
            State::Waiting | State::Running(_) => {
                return Err(OiError::invalid("this server can read its keys and state"));
            }
        }
        let told = self.told();
        let (sealed, asked_by) = (self.is_sealed(), asked_by.clone());
        let begun = self.blocking(move |own| own.directory.begin_again(sealed, &asked_by));
        let kept = begun.await.map_err(OiError::internal)?;
        match self.start(kept, told).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(OiError::new(
                ErrorCode::MeshUnavailable,
                "the mesh process has yet to be told what to go by",
            )),
            Err(fault) => {
                let problem = fault.to_string();
                self.fail(fault);
                Err(OiError::internal(problem))
            }
        }
    }
}

/// Say who was told of a departure, where anybody was to be.
// spec: MSHM#leaving
fn told_of<E>(told: Option<Vec<E>>, write: impl Fn(E) -> NodeSummary) -> LeaveResult {
    let told = told.map(|told| Long::of(told, write).within(ROOM));
    LeaveResult {
        told_unlisted: told.as_ref().map_or(0, |told| told.unlisted),
        told: told.map(|told| told.listed),
    }
}

/// Find a node by its ID or its name.
// spec: MSHM#shared-forms
fn known(node: &Node, text: &str) -> Answer<NodeId> {
    only(text, held(node, text)?, |found| !node.is_unread(found))
}

/// Find a node to remove, or that a removal changes things for.
// spec: MSHM#shared-forms
fn removable(node: &Node, text: &str) -> Answer<NodeId> {
    only(text, held(node, text)?, |_| true)
}

fn held(node: &Node, text: &str) -> Answer<Vec<NodeId>> {
    Ok(match forms::named(text)? {
        Named::Id(id) => node.holds(id).then_some(id).into_iter().collect(),
        Named::Name(name) => node.named(name),
    })
}

fn only(text: &str, mut found: Vec<NodeId>, is: impl Fn(NodeId) -> bool) -> Answer<NodeId> {
    found.retain(|node| is(*node));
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
            .map(|text| removable(node, text).map_err(|error| OiError::invalid(error.message)));
        found.collect()
    };
    Ok(trust::Choices {
        reason: choices.reason.map(forms::read_reason),
        keep: nodes(&choices.keep)?,
        undo: nodes(&choices.undo)?,
    })
}
