//! A mesh process that is only pretended, for a daemon with no host to manage.
//!
//! It begins in a mesh of one, and any ticket that begins as its own do takes
//! it into a mesh with a few hosts in it, so that everything an operator can do
//! has something to be done to. It checks little of what it's given, and keeps
//! nothing.

use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::FutureExt;
use jiff::{SignedDuration, Timestamp};
use parking_lot::Mutex;
use seedling_protocol::{
    actor::Actor,
    error::{ErrorCode, HandlerResult, OiError, read_params, to_answer},
    events::mesh::MeshChange,
    mesh::{
        AddIdentityParams, AddressLeftOut, AddressesParams, Admitted, AnnouncedAddress,
        CancelInviteParams, Choices, DescribeParams, DismissParams, EndFormerResult,
        ExcludedNetwork, Identity, IdentityRef, Invite, IssueInviteParams, IssuedInvite,
        JoinOutcome, JoinParams, JoinResult, LeaveResult, MeshState, NamesParams, Node,
        NodeSummary, NodeType, NodesResult, PathUse, Reason, RelayedPair, Relaying, RelayingParams,
        Removal, RemovalParams, RemovalState, RemovalsResult, RemoveParams, Removed, Review, Route,
        StatusResult, TicketText,
        services::{
            ConnectionState, ConnectionsParams, ConnectionsResult, Direction, FindParams,
            FindResult, FoundService, LoggedConnection, OfferedParams, OfferedResult,
            OfferedService, Protocol, RefusedFor,
        },
    },
};
use serde_json::{Value, json};
use tokio::{sync::watch, time::timeout};

use super::{
    MeshProcess,
    control::{
        AskError, CONNECTIONS_MARK, CONNECTIONS_UNMARKED, Conditions, Discards, HELLO, Hello,
        MarkParams, RESOLVE, REVISION, Report, Request, ResolveParams, Resolved, Standing, TELL,
        Told, ToldResult, Unmarked, UnmarkedParams, WATCH, WATCH_FOR, WatchParams, Watched,
    },
};
use crate::system::{BoxError, BoxFuture};

/// What this stub's tickets begin with.
pub(crate) const TICKET: &str = "seedling-stub-ticket";

/// What there is to say of a mesh process.
#[derive(Debug, Clone)]
pub struct Pretence {
    /// The one that's running, or nothing while none is.
    pub running: Option<Hello>,
    /// The version and revision of the one that's installed.
    pub installed: (String, u32),
    pub standing: Standing,
    pub conditions: Conditions,
    pub series: u64,
    pub reports: Vec<Report>,
    /// The number of the last report made, which none after it is given again.
    last: u64,
    pub told: Option<Told>,
    identities: Vec<Identity>,
    nodes: Vec<Node>,
    invites: Vec<Invite>,
    removals: Vec<Removal>,
    former_secrets: usize,
    secret_changed_at: Timestamp,
    /// The pairs that this host relays for while it relays.
    relayed: Vec<RelayedPair>,
    /// What each peer that can be reached offers.
    pub offers: Vec<OfferedService>,
    /// The connection log, the earliest first.
    pub connections: Vec<LoggedConnection>,
    /// What the runtime has said its backups hold of the log.
    pub marked: Vec<(i64, i64)>,
    pub discards: Option<Discards>,
}

pub struct StubMesh {
    so: Mutex<Pretence>,
    /// Counts the changes.
    changed: watch::Sender<u64>,
    made: AtomicUsize,
}

impl Default for StubMesh {
    fn default() -> Self {
        let mut so = Pretence {
            running: None,
            installed: (env!("CARGO_PKG_VERSION").into(), REVISION),
            standing: Standing::Running,
            conditions: Conditions::default(),
            series: 1,
            reports: Vec::new(),
            last: 0,
            told: None,
            identities: Vec::new(),
            nodes: Vec::new(),
            invites: Vec::new(),
            removals: Vec::new(),
            former_secrets: 0,
            secret_changed_at: Timestamp::now(),
            relayed: Vec::new(),
            offers: Vec::new(),
            connections: Vec::new(),
            marked: Vec::new(),
            discards: None,
        };
        so.begin(0);
        Self {
            so: Mutex::new(so),
            changed: watch::Sender::new(1),
            made: AtomicUsize::new(1),
        }
    }
}

fn node_id(n: usize) -> String {
    format!("{n:064x}")
}

fn mesh_name(n: usize) -> String {
    const SAID: [&str; 6] = ["babab", "dahof", "gatah", "jijok", "livam", "nubok"];
    let (last, before) = (SAID[n % SAID.len()], SAID[n / SAID.len() % SAID.len()]);
    format!("lusab-babad-{before}-{last}.mesh.internal")
}

fn summary(n: usize, description: Option<&str>, node_type: NodeType) -> NodeSummary {
    NodeSummary {
        node_id: node_id(n),
        mesh_name: mesh_name(n),
        description: description.map(str::to_owned),
        node_type: Some(node_type),
        dormant: false,
    }
}

impl Pretence {
    /// Be in a mesh of one, as a node that has never been.
    fn begin(&mut self, n: usize) {
        self.identities = vec![Identity {
            node_id: node_id(n),
            mesh_name: mesh_name(n),
            mesh_address: format!("fd6d:6573:6800::{:x}", n + 1),
            node_type: Some(NodeType::HostSigner),
            primary: true,
        }];
        self.nodes.clear();
        self.invites.clear();
        self.removals.clear();
        self.conditions = Conditions::default();
        self.former_secrets = 0;
        self.relayed.clear();
        self.offers.clear();
    }

    /// Go by what the runtime says, closing what a service that is gone had
    /// open.
    fn take_in(&mut self, told: Told) -> ToldResult {
        let mut result = ToldResult::default();
        for entry in &mut self.connections {
            let is_offered =
                |name: &String| told.services.iter().any(|service| service.name == *name);
            if let (Direction::In, ConnectionState::Open, Some(service)) =
                (entry.direction, entry.state, &entry.service)
                && !is_offered(service)
            {
                *result.closed.entry(service.clone()).or_default() += 1;
                entry.state = ConnectionState::Closed;
                entry.closed_at = Some(Timestamp::now());
            }
        }
        self.told = Some(told);
        result
    }

    fn itself(&self) -> NodeSummary {
        let own = &self.identities[0];
        NodeSummary {
            node_id: own.node_id.clone(),
            mesh_name: own.mesh_name.clone(),
            description: self.told.as_ref().and_then(|told| told.description.clone()),
            node_type: own.node_type,
            dormant: false,
        }
    }

    fn relaying(&self) -> Relaying {
        let told = self.told.as_ref().map(|told| told.relaying);
        Relaying {
            settings: told.unwrap_or_default(),
            rate: self.relayed().iter().map(|pair| pair.rate).sum(),
        }
    }

    fn relayed(&self) -> &[RelayedPair] {
        let told = self.told.as_ref();
        match told.is_none_or(|told| told.relaying.enabled) {
            true => &self.relayed,
            false => &[],
        }
    }

    /// The node that is given by its ID or its name.
    fn node(&self, named: &str) -> Result<&Node, OiError> {
        self.nodes
            .iter()
            .find(|n| n.node.node_id == named || n.node.mesh_name == named)
            .ok_or_else(|| OiError::not_found("this server holds no such node"))
    }

    fn find(&self, wanted: &FindParams) -> FindResult {
        let is_wanted = |service: &&OfferedService| {
            wanted
                .name
                .as_ref()
                .is_none_or(|name| *name == service.name)
                && wanted.protocol.is_none_or(|of| of == service.protocol)
                && wanted.tags.iter().all(|tag| service.tags.contains(tag))
        };
        let is_host = |node: &NodeSummary| {
            matches!(
                node.node_type,
                Some(NodeType::HostSigner | NodeType::HostMember)
            )
        };
        let asked = self.nodes.iter();
        let mut asked: Vec<_> = asked
            .filter(|node| wanted.devices || is_host(&node.node))
            .collect();
        asked.sort_by(|a, b| a.node.node_id.cmp(&b.node.node_id));
        let (away, reached): (Vec<_>, Vec<_>) = asked
            .into_iter()
            .partition(|node| node.route == Route::None);
        let services = reached.into_iter().flat_map(|node| {
            let offers = self.offers.iter().filter(is_wanted);
            offers.map(|service| FoundService {
                node: node.node.clone(),
                service: service.clone(),
            })
        });
        FindResult {
            services: services.collect(),
            not_asked: away.into_iter().map(|node| node.node.clone()).collect(),
            not_asked_unlisted: 0,
            devices: wanted.devices,
        }
    }

    /// Which node each of these is, whether by its ID or its name.
    fn resolve(&self, nodes: Vec<String>) -> Vec<Resolved> {
        let resolved = nodes.into_iter().map(|named| {
            let is_it = |id: &str, name: &str| id == named || name == named;
            let own = self
                .identities
                .iter()
                .any(|own| is_it(&own.node_id, &own.mesh_name));
            let node = match own {
                true => Ok(self.itself()),
                false => self.node(&named).map(|node| node.node.clone()),
            };
            let problem = node.as_ref().err().cloned();
            // One that is given in full can be told of all the same.
            let is_whole = named.len() == 64;
            let unknown = || NodeSummary {
                mesh_name: format!("{}.mesh.internal", &named[..23]),
                node_id: named.clone(),
                description: None,
                node_type: None,
                dormant: false,
            };
            Resolved {
                own,
                problem,
                node: node.ok().or_else(|| is_whole.then(unknown)),
            }
        });
        resolved.collect()
    }

    fn logged(&self, asked: &ConnectionsParams) -> ConnectionsResult {
        let is_wanted = |entry: &&LoggedConnection| {
            asked
                .before
                .is_none_or(|before| entry.connection_id < before)
                && asked
                    .node
                    .as_ref()
                    .is_none_or(|node| [&entry.node_id, &entry.mesh_name].contains(&node))
                && (asked.service.is_none() || asked.service == entry.service)
                && asked.direction.is_none_or(|way| entry.direction == way)
                && asked.state.is_none_or(|state| entry.state == state)
                && asked
                    .from
                    .is_none_or(|from| entry.closed_at.is_none_or(|closed| closed >= from))
                && asked.to.is_none_or(|to| entry.opened_at < to)
        };
        let mut wanted = self.connections.iter().rev().filter(is_wanted);
        let limit = asked.limit.unwrap_or(100).clamp(1, 500);
        let connections = wanted.by_ref().take(limit as usize).cloned().collect();
        ConnectionsResult {
            connections,
            more: wanted.next().is_some(),
        }
    }

    fn is_marked(&self, entry: &LoggedConnection) -> bool {
        let mut marked = self.marked.iter();
        marked.any(|(first, last)| (*first..=*last).contains(&entry.connection_id))
    }

    fn unmarked(&self, asked: &UnmarkedParams) -> Unmarked {
        let mut wanted = self.connections.iter().filter(|entry| {
            entry.connection_id > asked.after
                && entry.state != ConnectionState::Open
                && !self.is_marked(entry)
        });
        let connections = wanted.by_ref().take(asked.limit).cloned().collect();
        Unmarked {
            series: self.series,
            connections,
            more: wanted.next().is_some(),
        }
    }

    /// Take in what was changed about the removals.
    fn settle(&mut self) {
        let pending = |r: &&Removal| r.state == RemovalState::Pending;
        self.conditions.pending = self.removals.iter().filter(pending).cloned().collect();
        let gone = |r: &&Removal| r.state == RemovalState::Removed;
        let gone = self.removals.iter().filter(gone);
        let gone: Vec<_> = gone.map(|r| r.node.node_id.clone()).collect();
        self.nodes.retain(|n| !gone.contains(&n.node.node_id));
    }

    pub fn report(&mut self, actor: Option<Actor>, what: impl Into<Option<MeshChange>>) {
        self.last += 1;
        self.reports.push(Report {
            number: self.last,
            at: Timestamp::now(),
            actor,
            what: what.into(),
        });
    }

    /// Hold no such node any more.
    #[cfg(test)]
    pub fn forget(&mut self, node_id: &str) {
        self.nodes.retain(|node| node.node.node_id != node_id);
    }

    /// Have a peer connect to a service of this host.
    #[cfg(test)]
    pub fn connect_in(&mut self, service: &str) {
        let last = self.connections.last().expect("a connection");
        let entry = LoggedConnection {
            connection_id: last.connection_id + 1,
            direction: Direction::In,
            service: Some(service.into()),
            state: ConnectionState::Open,
            closed_at: None,
            ..last.clone()
        };
        self.connections.push(entry);
    }

    fn review(&self, params: &RemovalParams) -> Result<Review, OiError> {
        let subject = self.node(&params.node)?.node.clone();
        let Choices { reason, keep, undo } = &params.choices;
        if reason.is_none() && subject.node_type.is_some() {
            return Err(OiError::invalid(
                "say whether the signer is retired or revoked",
            ));
        }
        let revoked = *reason == Some(Reason::Revoked);
        if !revoked && !(keep.is_empty() && undo.is_empty()) {
            return Err(OiError::invalid("there is nothing to keep or undo"));
        }
        let by_it = |by: &NodeSummary| revoked && by.node_id == subject.node_id;
        let admitted = self.nodes.iter().filter(|n| by_it(&n.admitted_by));
        let admitted = admitted.map(|n| Admitted {
            node: n.node.clone(),
            admitted_by: n.admitted_by.clone(),
            kept: keep.contains(&n.node.node_id),
        });
        let removed = self.removals.iter().filter(|r| by_it(&r.signers[0]));
        let removed = removed.map(|r| Removed {
            node: r.node.clone(),
            removed_by: r.signers[0].clone(),
            undone: undo.contains(&r.node.node_id),
            trusted_after: undo.contains(&r.node.node_id),
        });
        let (admitted, removed) = (admitted.collect(), removed.collect());
        let mut nodes = self.nodes.iter();
        let node_is_unread = nodes.any(|n| n.unread && n.node.node_id == subject.node_id);
        Ok(Review {
            review: json!([subject.node_id, params.choices, self.removals.len()]).to_string(),
            node: subject,
            node_is_unread,
            unread: Vec::new(),
            unread_unlisted: 0,
            admitted,
            admitted_unlisted: 0,
            removed,
            removed_unlisted: 0,
        })
    }
}

impl StubMesh {
    /// Change what this pretends, telling whoever is watching.
    pub fn change<T>(&self, change: impl FnOnce(&mut Pretence) -> T) -> T {
        let changed = change(&mut self.so.lock());
        self.changed.send_modify(|changes| *changes += 1);
        changed
    }

    pub fn now(&self) -> Pretence {
        self.so.lock().clone()
    }

    /// Start the installed one, in the place of any that is running.
    fn run_installed(&self) {
        self.change(|so| {
            let (version, revision) = so.installed.clone();
            so.told = None;
            so.running = Some(Hello {
                version,
                revision,
                started_at: Timestamp::now(),
                replaced_libraries: Some(Vec::new()),
            });
        });
    }

    fn next(&self) -> usize {
        self.made.fetch_add(1, Ordering::Relaxed)
    }

    async fn watch(&self, params: WatchParams) -> Watched {
        {
            let mut held = self.so.lock();
            let so = &mut *held;
            if let Some(taken) = params.taken
                && so.series == taken.series
            {
                so.reports.retain(|report| report.number > taken.number);
            }
            if let Some(taken) = params.discards_taken
                && let Some(discards) = &mut so.discards
                && discards.series == taken.series
            {
                discards.discarded.retain(|d| d.number > taken.number);
                if discards.discarded.is_empty() {
                    so.discards = None;
                }
            }
        }
        let mut changed = self.changed.subscribe();
        let other = changed.wait_for(|changes| params.seen != Some(*changes));
        let _ = timeout(WATCH_FOR, other).await;
        let seen = *self.changed.borrow();
        let so = self.now();
        Watched {
            seen,
            standing: so.standing,
            conditions: so.conditions,
            series: so.series,
            reports: so.reports,
            discards: so.discards,
        }
    }

    /// The few hosts there are in the mesh that any ticket leads to.
    fn join(&self, so: &mut Pretence) {
        let first = self.next();
        for _ in 0..7 {
            self.next();
        }
        let own = self.next();
        so.begin(own);
        let named = |n: usize, description: &str, node_type| {
            summary(first + n, Some(description), node_type)
        };
        let central = named(0, "Central", NodeType::HostSigner);
        let clinic = named(1, "Northern clinic", NodeType::HostSigner);
        let warehouse = named(2, "Warehouse", NodeType::HostMember);
        let mut old = named(3, "Old server", NodeType::HostMember);
        old.dormant = true;
        let outpost = named(4, "Eastern outpost", NodeType::HostMember);
        let depot = named(5, "Depot", NodeType::HostMember);
        // One let in by a later version, as a type that this one doesn't know.
        let later = NodeSummary {
            node_type: None,
            ..named(6, "Ward display", NodeType::HostMember)
        };
        let hour = SignedDuration::from_hours(1);
        let now = Timestamp::now();
        let node = |node: &NodeSummary, route, by: &NodeSummary, ago: i32| Node {
            node: node.clone(),
            mesh_address: format!("fd6d:6573:6800::{}", &node.node_id[60..]),
            route,
            relays: Vec::new(),
            relays_unlisted: 0,
            last_connected_at: Some(now - hour * ago),
            last_heard_at: Some(now - hour * ago),
            admitted_by: by.clone(),
            admitted_by_revoked: false,
            addresses: Vec::new(),
            addresses_left_out: Vec::new(),
            unread: false,
            incompatible: false,
        };
        let left_out = Node {
            addresses_left_out: ["100.64.0.22", "192.168.20.4"]
                .map(|address| AddressLeftOut {
                    address: address.into(),
                    network: ExcludedNetwork::Tailscale,
                })
                .into(),
            ..node(&warehouse, Route::None, &clinic, 5)
        };
        so.nodes = vec![
            node(&central, Route::Direct, &so.itself(), 0),
            node(&clinic, Route::Direct, &central, 0),
            left_out,
            node(&old, Route::None, &clinic, 24 * 45),
            Node {
                relays: vec![clinic.clone()],
                ..node(&outpost, Route::Relayed, &clinic, 0)
            },
            Node {
                incompatible: true,
                ..node(&depot, Route::None, &clinic, 50)
            },
            Node {
                unread: true,
                last_connected_at: None,
                ..node(&later, Route::None, &central, 2)
            },
        ];
        so.relayed = vec![
            RelayedPair {
                nodes: [clinic.clone(), central.clone()],
                usage: PathUse::InUse,
                rate: 2_900_000,
                carried: 1_800_000_000,
            },
            RelayedPair {
                nodes: [outpost, central.clone()],
                usage: PathUse::Backup,
                rate: 0,
                carried: 12_000_000,
            },
        ];
        so.removals = vec![Removal {
            node: old,
            state: RemovalState::Pending,
            signers: vec![central.clone()],
            signers_unlisted: 0,
            reason: Some(Reason::Retired),
            keep: Vec::new(),
            undo: Vec::new(),
            choices_unlisted: 0,
        }];
        so.former_secrets = 1;
        so.settle();
        let offered = |name: &str, port, protocol, tags: &[&str]| OfferedService {
            name: name.into(),
            port,
            protocol,
            tags: tags.iter().map(|tag| (*tag).into()).collect(),
        };
        so.offers = vec![
            offered("tamanu-sync", 8080, Protocol::Tcp, &["tamanu", "sync"]),
            offered("time", 123, Protocol::Udp, &[]),
        ];
        let logged = |n: i64, node: &NodeSummary, direction, state, ago: i64| LoggedConnection {
            connection_id: n,
            direction,
            node_id: node.node_id.clone(),
            mesh_name: node.mesh_name.clone(),
            description: node.description.clone(),
            service: Some("tamanu-sync".into()),
            port: 8080,
            protocol: Protocol::Tcp,
            state,
            reason: (state == ConnectionState::Refused).then_some(RefusedFor::NotOffered),
            count: if state == ConnectionState::Refused {
                14
            } else {
                1
            },
            opened_at: now - SignedDuration::from_mins(ago),
            closed_at: matches!(state, ConnectionState::Closed | ConnectionState::Refused)
                .then(|| now - SignedDuration::from_mins(ago - 2)),
            bytes_sent: (state != ConnectionState::Refused).then_some(48_213_004),
            bytes_received: (state != ConnectionState::Refused).then_some(1_730_992),
        };
        so.connections = vec![
            logged(1, &clinic, Direction::In, ConnectionState::Refused, 190),
            logged(2, &clinic, Direction::In, ConnectionState::Closed, 180),
            logged(3, &central, Direction::Out, ConnectionState::Lost, 65),
            logged(4, &central, Direction::Out, ConnectionState::Open, 12),
        ];
    }

    fn answer(&self, method: &str, params: Value, actor: Option<Actor>) -> HandlerResult {
        let mut held = self.so.lock();
        let so = &mut *held;
        let nothing = || Ok(json!({}));
        if so.standing != Standing::Running
            && !matches!(
                method,
                "/mesh/status" | "/mesh/discard" | "/mesh/connections/list"
            )
        {
            return Err(OiError::new(
                ErrorCode::MeshUnavailable,
                "the mesh process has no node to go on with",
            ));
        }
        match method {
            "/mesh/status" => {
                let stopped = match &so.standing {
                    Standing::Unreadable { file, problem } => {
                        Some((MeshState::Unreadable, format!("{file}: {problem}")))
                    }
                    Standing::Unusable { problem } => Some((MeshState::Unusable, problem.clone())),
                    Standing::Waiting | Standing::Running => None,
                };
                if let Some((state, problem)) = stopped {
                    let description = so.told.as_ref().and_then(|told| told.description.clone());
                    return to_answer(StatusResult::without_a_node(state, problem, description));
                }
                let own = so.itself();
                to_answer(StatusResult {
                    state: MeshState::Running,
                    problem: None,
                    alone: Some(so.nodes.is_empty()),
                    description: own.description,
                    node_type: own.node_type,
                    identities: Some(so.identities.clone()),
                    addresses: Some(vec![
                        AnnouncedAddress {
                            address: "192.0.2.10:6374".into(),
                            learned: false,
                            seen_at: None,
                        },
                        AnnouncedAddress {
                            address: "203.0.113.4:6374".into(),
                            learned: true,
                            seen_at: Some(Timestamp::now()),
                        },
                    ]),
                    names: Some(so.told.clone().unwrap_or_default().names),
                    secret_behind: Some(match so.former_secrets {
                        0 => Vec::new(),
                        _ => so
                            .nodes
                            .iter()
                            .filter(|n| n.route == Route::None)
                            .map(|n| n.node.clone())
                            .collect(),
                    }),
                    secret_behind_unlisted: Some(0),
                    canopy_nodes: Some(Vec::new()),
                    canopy_nodes_unlisted: Some(0),
                    former_secrets: Some(so.former_secrets),
                    secret_changed_at: Some(so.secret_changed_at),
                    relaying: Some(so.relaying()),
                })
            }
            "/mesh/nodes/list" => {
                let told = so.told.clone().unwrap_or_default();
                let mut nodes = so.nodes.clone();
                for node in &mut nodes {
                    let given = told.addresses.get(&node.node.node_id);
                    node.addresses = given.cloned().unwrap_or_default();
                    let given = &node.addresses;
                    node.addresses_left_out
                        .retain(|left_out| !given.contains(&left_out.address));
                }
                to_answer(NodesResult { nodes, unlisted: 0 })
            }
            "/mesh/describe" => to_answer(read_params::<DescribeParams>(params)?),
            "/mesh/names" => to_answer(read_params::<NamesParams>(params)?),
            "/mesh/nodes/addresses" => {
                let AddressesParams { node, addresses } = read_params(params)?;
                to_answer(AddressesParams {
                    node: so.node(&node)?.node.node_id.clone(),
                    addresses,
                })
            }
            "/mesh/relaying/set" => {
                let params: RelayingParams = read_params(params)?;
                params.check()?;
                to_answer(params)
            }
            "/mesh/relaying/list" => to_answer(so.relayed()),
            "/mesh/invites/list" => to_answer(&so.invites),
            "/mesh/invites/issue" => {
                let params: IssueInviteParams = read_params(params)?;
                if !(1..=30).contains(&params.days) {
                    return Err(OiError::invalid("a ticket lasts from 1 to 30 days"));
                }
                let n = self.next();
                let now = Timestamp::now();
                let invite = Invite {
                    invite_id: format!("{n:016x}"),
                    node_type: params.node_type,
                    issued_at: now,
                    expires_at: now + SignedDuration::from_hours(24 * i64::from(params.days)),
                    held_for: None,
                };
                so.invites.push(invite.clone());
                let issued = MeshChange::InviteIssued {
                    invite_id: invite.invite_id.clone(),
                    node_type: invite.node_type,
                    expires_at: invite.expires_at,
                };
                so.report(actor, issued);
                to_answer(IssuedInvite {
                    invite,
                    ticket: TicketText(format!("{TICKET}-{n}")),
                })
            }
            "/mesh/invites/cancel" => {
                let CancelInviteParams { invite_id } = read_params(params)?;
                let before = so.invites.len();
                so.invites.retain(|invite| invite.invite_id != invite_id);
                if so.invites.len() == before {
                    return Err(OiError::not_found("this server holds no such invite"));
                }
                so.report(actor, MeshChange::InviteCancelled { invite_id });
                nothing()
            }
            "/mesh/join" => {
                let JoinParams { ticket, confirmed } = read_params(params)?;
                if !ticket.0.trim().starts_with(TICKET) {
                    return Err(OiError::invalid("that is not a ticket"));
                }
                if let Some(node) = so.nodes.first() {
                    return to_answer(JoinResult {
                        outcome: match confirmed.contains(&node.node.node_id) {
                            true => JoinOutcome::Renewed,
                            false => JoinOutcome::Unconfirmed,
                        },
                        node: node.node.clone(),
                        hosts: vec![node.node.clone()],
                        hosts_unlisted: 0,
                        devices: 0,
                        removed: Vec::new(),
                        removed_unlisted: 0,
                    });
                }
                self.join(so);
                let node = so.nodes[0].node.clone();
                let joined = MeshChange::Joined {
                    node_id: node.node_id.clone(),
                    node_type: NodeType::HostSigner,
                };
                so.report(actor, joined);
                let pending = &so.removals[0];
                let pending = MeshChange::RemovalPending {
                    node_id: pending.node.node_id.clone(),
                    signer: pending.signers[0].node_id.clone(),
                    reason: pending.reason,
                };
                so.report(None, pending);
                let hosts = so.nodes[1..].iter().map(|n| n.node.clone()).collect();
                to_answer(JoinResult {
                    outcome: JoinOutcome::Joined,
                    node,
                    hosts,
                    hosts_unlisted: 0,
                    devices: 2,
                    removed: Vec::new(),
                    removed_unlisted: 0,
                })
            }
            "/mesh/removals/review" => to_answer(so.review(&read_params(params)?)?),
            "/mesh/removals/add" => {
                let RemoveParams { removal, review } = read_params(params)?;
                let now = so.review(&removal)?;
                if now.review != review {
                    return Err(OiError::invalid(
                        "what follows from this has changed: review it again",
                    ));
                }
                let Choices { reason, keep, undo } = removal.choices;
                so.removals
                    .retain(|r| r.node != now.node && !undo.contains(&r.node.node_id));
                let ends = now.admitted.into_iter().filter(|a| !a.kept);
                let gone: Vec<_> = ends.map(|a| a.node.node_id).collect();
                so.nodes.retain(|n| !gone.contains(&n.node.node_id));
                let own = so.itself();
                let removed = MeshChange::NodeRemoved {
                    node_id: now.node.node_id.clone(),
                    signer: own.node_id.clone(),
                    reason,
                };
                so.report(actor, removed);
                so.removals.push(Removal {
                    node: now.node,
                    state: RemovalState::Removed,
                    signers: vec![own],
                    signers_unlisted: 0,
                    reason,
                    keep,
                    undo,
                    choices_unlisted: 0,
                });
                so.settle();
                nothing()
            }
            "/mesh/removals/list" => to_answer(RemovalsResult {
                removals: so.removals.clone(),
                unlisted: 0,
            }),
            "/mesh/removals/dismiss" => {
                let DismissParams { node } = read_params(params)?;
                let mut held = so.removals.iter_mut();
                let removal = held
                    .find(|r| r.node.node_id == node || r.node.mesh_name == node)
                    .ok_or_else(|| OiError::not_found("this server holds no such removal"))?;
                if removal.state != RemovalState::Pending {
                    return Err(OiError::invalid("that removal does not await an operator"));
                }
                removal.state = RemovalState::Dismissed;
                let node_id = removal.node.node_id.clone();
                so.report(actor, MeshChange::RemovalDismissed { node_id });
                so.settle();
                nothing()
            }
            "/mesh/leave" | "/mesh/discard" => {
                let left = method == "/mesh/leave";
                if left && so.nodes.is_empty() {
                    return Err(OiError::invalid("this server is alone in its mesh"));
                }
                if !left && !matches!(so.standing, Standing::Unreadable { .. }) {
                    return Err(OiError::invalid("nothing here is damaged"));
                }
                let told = so
                    .nodes
                    .iter()
                    .filter(|n| matches!(n.route, Route::Direct | Route::Relayed));
                let told = told.map(|n| n.node.clone()).collect();
                let previous_node_id = left.then(|| so.itself().node_id);
                so.begin(self.next());
                so.standing = Standing::Running;
                let gone = MeshChange::Left {
                    node_id: so.itself().node_id,
                    previous_node_id,
                };
                so.report(actor, gone);
                match left {
                    true => to_answer(LeaveResult {
                        told: Some(told),
                        told_unlisted: 0,
                    }),
                    false => nothing(),
                }
            }
            RESOLVE => {
                let ResolveParams { nodes, .. } = read_params(params)?;
                to_answer(so.resolve(nodes))
            }
            "/mesh/services/offered" => {
                let OfferedParams { node } = read_params(params)?;
                match so.node(&node)?.route {
                    Route::None => Err(OiError::new(
                        ErrorCode::MeshUnreachable,
                        "that node did not say what it offers",
                    )),
                    _ => to_answer(OfferedResult {
                        services: so.offers.clone(),
                        unlisted: 0,
                    }),
                }
            }
            "/mesh/services/find" => to_answer(so.find(&read_params(params)?)),
            "/mesh/connections/list" | CONNECTIONS_UNMARKED | CONNECTIONS_MARK
                if so.conditions.log_failed.is_some() =>
            {
                Err(OiError::internal("the connection log cannot be read"))
            }
            "/mesh/connections/list" => to_answer(so.logged(&read_params(params)?)),
            CONNECTIONS_UNMARKED => to_answer(so.unmarked(&read_params(params)?)),
            CONNECTIONS_MARK => {
                let MarkParams { series, held } = read_params(params)?;
                if series == so.series {
                    so.marked.extend(held);
                }
                nothing()
            }
            "/mesh/secret/rotate" => {
                so.former_secrets += 1;
                so.secret_changed_at = Timestamp::now();
                so.report(actor, MeshChange::SecretRotated);
                nothing()
            }
            "/mesh/secret/end-former" => {
                let ended = std::mem::take(&mut so.former_secrets);
                if ended == 0 {
                    return Err(OiError::invalid("this server accepts no old secret"));
                }
                so.report(actor, MeshChange::FormerSecretsEnded { count: ended });
                to_answer(EndFormerResult { ended })
            }
            "/mesh/identities/add" => {
                let AddIdentityParams { ticket } = read_params(params)?;
                if ticket.is_some() {
                    return Err(OiError::invalid(
                        "a host signer adds an identity without a ticket",
                    ));
                }
                let n = self.next();
                so.identities.push(Identity {
                    node_id: node_id(n),
                    mesh_name: mesh_name(n),
                    mesh_address: format!("fd6d:6573:6800::{:x}", n + 1),
                    node_type: Some(NodeType::HostSigner),
                    primary: false,
                });
                let admitted = MeshChange::NodeAdmitted {
                    node_id: node_id(n),
                    node_type: NodeType::HostSigner,
                    invite_id: None,
                };
                so.report(actor, admitted);
                to_answer(IdentityRef {
                    node_id: node_id(n),
                })
            }
            "/mesh/identities/make-primary" | "/mesh/identities/give-up" => {
                let IdentityRef { node_id } = read_params(params)?;
                let at = so
                    .identities
                    .iter()
                    .position(|own| own.node_id == node_id || own.mesh_name == node_id);
                let at =
                    at.ok_or_else(|| OiError::not_found("this server has no such identity"))?;
                if method == "/mesh/identities/give-up" {
                    if at == 0 {
                        return Err(OiError::invalid("the primary identity cannot be given up"));
                    }
                    let node_id = so.identities.remove(at).node_id;
                    so.report(actor, MeshChange::IdentityGivenUp { node_id });
                    return to_answer(LeaveResult {
                        told: Some(Vec::new()),
                        told_unlisted: 0,
                    });
                }
                so.identities[..=at].rotate_right(1);
                for (n, own) in so.identities.iter_mut().enumerate() {
                    own.primary = n == 0;
                }
                let node_id = so.identities[0].node_id.clone();
                so.report(actor, MeshChange::PrimaryIdentityChanged { node_id });
                nothing()
            }
            _ => Err(OiError::not_found("no such method")),
        }
    }
}

impl MeshProcess for StubMesh {
    fn start(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        async {
            if self.now().running.is_none() {
                self.run_installed();
            }
            Ok(())
        }
        .boxed()
    }

    fn replace(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        async {
            self.run_installed();
            Ok(())
        }
        .boxed()
    }

    fn installed(&self) -> BoxFuture<'_, Result<String, BoxError>> {
        async { Ok(self.now().installed.0) }.boxed()
    }

    fn runs(&self) -> BoxFuture<'_, Result<bool, BoxError>> {
        async { Ok(self.now().running.is_some()) }.boxed()
    }

    fn ask<'a>(&'a self, request: &'a Request) -> BoxFuture<'a, Result<Value, AskError>> {
        async {
            let Request {
                method,
                params,
                actor,
            } = request.clone();
            let gone = || std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
            let running = self.now().running.ok_or_else(gone)?;
            let answered = match method.as_str() {
                HELLO => to_answer(&running),
                TELL => match read_params(params) {
                    Ok(told) => to_answer(self.change(|so| so.take_in(told))),
                    Err(error) => Err(error),
                },
                WATCH => match read_params(params) {
                    Ok(params) => to_answer(self.watch(params).await),
                    Err(error) => Err(error),
                },
                _ => {
                    let answered = self.answer(&method, params, actor);
                    let is_only_asking = matches!(
                        method.as_str(),
                        RESOLVE | CONNECTIONS_UNMARKED | CONNECTIONS_MARK
                    );
                    if !is_only_asking {
                        self.changed.send_modify(|changes| *changes += 1);
                    }
                    answered
                }
            };
            // One that has stopped since is not there to answer.
            if self.now().running.as_ref() != Some(&running) {
                return Err(gone().into());
            }
            answered.map_err(|error| AskError::Refused { error })
        }
        .boxed()
    }
}
