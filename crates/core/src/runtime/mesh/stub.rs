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
    error::{ErrorCode, OiError},
    mesh::{
        AddIdentityParams, AddressesParams, AnnouncedAddress, CancelInviteParams, Choices,
        ConfirmParams, DescribeParams, DistrustParams, EndFormerResult, Identity, IdentityRef,
        Invite, IssueInviteParams, IssuedInvite, JoinOutcome, JoinParams, JoinResult, LeaveResult,
        LetIn, MeshState, NamesParams, Node, NodeSummary, NodeType, Review, ReviewParams,
        ReviewedEntry, Route, Statement, StatementRef, StatementState, StatusResult,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{sync::watch, time::timeout};

use super::{
    MeshProcess,
    control::{
        AskError, Conditions, Entry, HELLO, Happened, Hello, REVISION, Report, Request, Standing,
        TELL, Told, WATCH, WATCH_FOR, WatchParams, Watched,
    },
};
use crate::system::{BoxError, BoxFuture};

/// What this stub's tickets begin with.
pub(crate) const TICKET: &str = "seedling-stub-ticket";

type Answer = Result<Value, OiError>;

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
    mesh_id: String,
    identities: Vec<Identity>,
    nodes: Vec<Node>,
    invites: Vec<Invite>,
    statements: Vec<Statement>,
    former_secrets: usize,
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
            mesh_id: String::new(),
            identities: Vec::new(),
            nodes: Vec::new(),
            invites: Vec::new(),
            statements: Vec::new(),
            former_secrets: 0,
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

fn invalid(message: impl Into<String>) -> OiError {
    OiError::new(ErrorCode::RequirementsInvalid, message)
}

fn read<T: DeserializeOwned>(params: Value) -> Result<T, OiError> {
    serde_json::from_value(params).map_err(|e| invalid(e.to_string()))
}

fn answer(result: impl Serialize) -> Answer {
    serde_json::to_value(result).map_err(|e| OiError::new(ErrorCode::Internal, e.to_string()))
}

impl Pretence {
    /// Be in a mesh of one, as a node that has never been.
    fn begin(&mut self, n: usize) {
        self.mesh_id = format!("{:032x}", n + 0xa0);
        self.identities = vec![Identity {
            node_id: node_id(n),
            mesh_name: mesh_name(n),
            mesh_address: format!("fd6d:6573:6800::{:x}", n + 1),
            node_type: Some(NodeType::HostSigner),
            primary: true,
        }];
        self.nodes.clear();
        self.invites.clear();
        self.statements.clear();
        self.conditions = Conditions::default();
        self.former_secrets = 0;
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

    /// The node that is given by its ID or its name.
    fn node(&self, named: &str) -> Result<&Node, OiError> {
        self.nodes
            .iter()
            .find(|n| n.node.node_id == named || n.node.mesh_name == named)
            .ok_or_else(|| OiError::not_found("this host holds no such node"))
    }

    fn statement(&mut self, id: &str) -> Result<&mut Statement, OiError> {
        self.statements
            .iter_mut()
            .find(|s| s.statement_id == id)
            .ok_or_else(|| OiError::not_found("this host holds no such statement"))
    }

    /// Take in what was changed about the statements.
    fn settle(&mut self) {
        let pending = |s: &&Statement| s.state == StatementState::Pending;
        self.conditions.pending = self.statements.iter().filter(pending).cloned().collect();
        let distrusted: Vec<_> = self
            .statements
            .iter()
            .filter(|s| s.state == StatementState::Applied)
            .map(|s| s.node.node_id.clone())
            .collect();
        self.nodes.retain(|n| !distrusted.contains(&n.node.node_id));
    }

    pub fn report(&mut self, actor: Option<Actor>, what: Happened) {
        self.last += 1;
        self.reports.push(Report {
            number: self.last,
            at: Timestamp::now(),
            actor,
            what,
        });
    }

    fn review(&self, params: &ReviewParams) -> Result<Review, OiError> {
        let subject = match (&params.node, &params.statement_id) {
            (Some(node), None) => self.node(node)?.node.clone(),
            (None, Some(id)) => self
                .statements
                .iter()
                .find(|s| s.statement_id == *id)
                .map(|s| s.node.clone())
                .ok_or_else(|| OiError::not_found("this host holds no such statement"))?,
            _ => return Err(invalid("give one of node and statement_id")),
        };
        let Choices {
            undo,
            keep,
            approve,
            ..
        } = &params.choices;
        let has = |among: &[String], node: &NodeSummary| among.contains(&node.node_id);
        let let_in = self.nodes.iter().filter(|n| {
            n.admitted_by
                .as_ref()
                .is_some_and(|by| by.node_id == subject.node_id)
        });
        let let_in = let_in.map(|n| {
            let (kept, approved) = (has(keep, &n.node), has(approve, &n.node));
            LetIn {
                node: n.node.clone(),
                trusted_after: kept || approved,
                through: match (kept, approved) {
                    (_, true) => vec![self.itself()],
                    (true, _) => vec![subject.clone()],
                    _ => Vec::new(),
                },
                kept,
                may_keep: params.node.is_some(),
                may_approve: true,
            }
        });
        let by_it = |s: &&Statement| s.signer.node_id == subject.node_id;
        let entries = self.statements.iter().filter(by_it).map(|s| ReviewedEntry {
            statement_id: s.statement_id.clone(),
            node: s.node.clone(),
            signer: s.signer.clone(),
            in_force_now: s.state == StatementState::Applied,
            in_force_after: s.state == StatementState::Applied && !undo.contains(&s.statement_id),
        });
        let (let_in, entries) = (let_in.collect(), entries.collect());
        Ok(Review {
            review: json!([subject.node_id, params.choices, self.statements.len()]).to_string(),
            node: subject,
            let_in,
            entries,
        })
    }

    fn check(&self, params: &ReviewParams, review: &str) -> Result<Review, OiError> {
        let now = self.review(params)?;
        if now.review != review {
            return Err(invalid(
                "what follows from this has changed: review it again",
            ));
        }
        Ok(now)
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
            });
        });
    }

    fn next(&self) -> usize {
        self.made.fetch_add(1, Ordering::Relaxed)
    }

    async fn watch(&self, params: WatchParams) -> Watched {
        if let Some(taken) = params.taken {
            let mut so = self.so.lock();
            if so.series == taken.series {
                so.reports.retain(|report| report.number > taken.number);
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
        }
    }

    /// The few hosts there are in the mesh that any ticket leads to.
    fn join(&self, so: &mut Pretence) {
        let first = self.next();
        for _ in 0..4 {
            self.next();
        }
        let own = self.next();
        so.begin(own);
        so.mesh_id = format!("{first:032x}");
        let named = |n: usize, description: &str, node_type| {
            summary(first + n, Some(description), node_type)
        };
        let central = named(0, "Central", NodeType::HostSigner);
        let clinic = named(1, "Northern clinic", NodeType::HostSigner);
        let laptop = named(2, "Warehouse", NodeType::HostMember);
        let mut old = named(3, "Old server", NodeType::HostMember);
        old.dormant = true;
        let hour = SignedDuration::from_hours(1);
        let now = Timestamp::now();
        let node = |node: &NodeSummary, route, by: Option<&NodeSummary>, ago: i32| Node {
            node: node.clone(),
            mesh_address: format!("fd6d:6573:6800::{}", &node.node_id[60..]),
            route,
            last_connected_at: Some(now - hour * ago),
            last_heard_at: Some(now - hour * ago),
            admitted_by: by.cloned(),
            admitted_by_distrusted: false,
            addresses: Vec::new(),
        };
        so.nodes = vec![
            node(&central, Route::Direct, None, 0),
            node(&clinic, Route::Direct, Some(&central), 0),
            node(&laptop, Route::None, Some(&clinic), 5),
            node(&old, Route::None, Some(&clinic), 24 * 45),
        ];
        so.statements = vec![Statement {
            statement_id: format!("{:064x}", first + 0x1000),
            node: old,
            signer: central,
            state: StatementState::Pending,
            applied_by: Vec::new(),
        }];
        so.former_secrets = 1;
        so.settle();
    }

    fn answer(&self, method: &str, params: Value, actor: Option<Actor>) -> Answer {
        let mut held = self.so.lock();
        let so = &mut *held;
        let nothing = || Ok(json!({}));
        if so.standing != Standing::Running && !matches!(method, "/mesh/status" | "/mesh/discard") {
            return Err(OiError::new(
                ErrorCode::MeshUnavailable,
                "the mesh process has no node to go on with",
            ));
        }
        match method {
            "/mesh/status" => {
                if let Standing::Unreadable { file, problem } = &so.standing {
                    let problem = format!("{file}: {problem}");
                    let description = so.told.as_ref().and_then(|told| told.description.clone());
                    let status =
                        StatusResult::without_a_node(MeshState::Unreadable, problem, description);
                    return answer(status);
                }
                let own = so.itself();
                answer(StatusResult {
                    state: MeshState::Running,
                    problem: None,
                    mesh_id: Some(so.mesh_id.clone()),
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
                    former_secrets: Some(so.former_secrets),
                })
            }
            "/mesh/nodes/list" => {
                let told = so.told.clone().unwrap_or_default();
                let mut nodes = so.nodes.clone();
                for node in &mut nodes {
                    let given = told.addresses.get(&node.node.node_id);
                    node.addresses = given.cloned().unwrap_or_default();
                }
                answer(nodes)
            }
            "/mesh/describe" => answer(read::<DescribeParams>(params)?),
            "/mesh/names" => answer(read::<NamesParams>(params)?),
            "/mesh/nodes/addresses" => {
                let AddressesParams { node, addresses } = read(params)?;
                answer(AddressesParams {
                    node: so.node(&node)?.node.node_id.clone(),
                    addresses,
                })
            }
            "/mesh/invites/list" => answer(&so.invites),
            "/mesh/invites/issue" => {
                let params: IssueInviteParams = read(params)?;
                if !(1..=30).contains(&params.days) {
                    return Err(invalid("a ticket lasts from 1 to 30 days"));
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
                let issued = Happened::InviteIssued {
                    invite_id: invite.invite_id.clone(),
                    node_type: invite.node_type,
                    expires_at: invite.expires_at,
                };
                so.report(actor, issued);
                answer(IssuedInvite {
                    invite,
                    ticket: format!("{TICKET}-{n}"),
                    may_move: so.nodes.is_empty(),
                })
            }
            "/mesh/invites/cancel" => {
                let CancelInviteParams { invite_id } = read(params)?;
                let before = so.invites.len();
                so.invites.retain(|invite| invite.invite_id != invite_id);
                if so.invites.len() == before {
                    return Err(OiError::not_found("this host holds no such invite"));
                }
                so.report(actor, Happened::InviteCancelled { invite_id });
                nothing()
            }
            "/mesh/join" => {
                let JoinParams { ticket, .. } = read(params)?;
                if !ticket.trim().starts_with(TICKET) {
                    return Err(invalid("that is not a ticket"));
                }
                let previous_mesh_id = so.mesh_id.clone();
                if !so.nodes.is_empty() {
                    return Err(OiError::new(
                        ErrorCode::MeshRefused,
                        "this host refused: it is in a mesh with others already",
                    ));
                }
                self.join(so);
                let own = so.itself();
                let joined = Happened::Joined {
                    mesh_id: so.mesh_id.clone(),
                    previous_mesh_id,
                    node_id: own.node_id,
                    node_type: NodeType::HostSigner,
                };
                so.report(actor, joined);
                let entry = entry(&so.statements[0]);
                so.report(None, Happened::EntryPending(entry));
                answer(JoinResult {
                    outcome: JoinOutcome::Joined,
                    mesh_id: so.mesh_id.clone(),
                    node: so.nodes[0].node.clone(),
                })
            }
            "/mesh/distrust/review" => answer(so.review(&read(params)?)?),
            "/mesh/distrust/add" => {
                let DistrustParams {
                    node,
                    review,
                    choices,
                } = read(params)?;
                let params = ReviewParams {
                    node: Some(node),
                    statement_id: None,
                    choices,
                };
                let reviewed = so.check(&params, &review)?;
                let mut against = vec![reviewed.node];
                for node in &params.choices.also_distrust {
                    against.push(so.node(node)?.node.clone());
                }
                let mut made = Vec::new();
                for node in against {
                    let statement = Statement {
                        statement_id: format!("{:064x}", self.next() + 0x2000),
                        node,
                        signer: so.itself(),
                        state: StatementState::Applied,
                        applied_by: vec![so.itself()],
                    };
                    so.report(actor.clone(), Happened::NodeDistrusted(entry(&statement)));
                    made.push(statement.statement_id.clone());
                    so.statements.push(statement);
                }
                so.settle();
                answer(StatementRef {
                    statement_id: made.swap_remove(0),
                })
            }
            "/mesh/statements/list" => answer(&so.statements),
            "/mesh/statements/confirm" => {
                let ConfirmParams {
                    statement_id,
                    review,
                    choices,
                } = read(params)?;
                let params = ReviewParams {
                    node: None,
                    statement_id: Some(statement_id.clone()),
                    choices,
                };
                so.check(&params, &review)?;
                let own = so.itself();
                let statement = so.statement(&statement_id)?;
                statement.state = StatementState::Applied;
                statement.applied_by.push(own);
                let applied = Happened::NodeDistrusted(entry(statement));
                so.report(actor, applied);
                so.settle();
                nothing()
            }
            "/mesh/statements/dismiss" => {
                let StatementRef { statement_id } = read(params)?;
                let statement = so.statement(&statement_id)?;
                if statement.state != StatementState::Pending {
                    return Err(invalid("that entry does not await an operator"));
                }
                statement.state = StatementState::Dismissed;
                let dismissed = Happened::EntryDismissed(entry(statement));
                so.report(actor, dismissed);
                so.settle();
                nothing()
            }
            "/mesh/leave" | "/mesh/discard" => {
                let left = method == "/mesh/leave";
                if left && so.nodes.is_empty() {
                    return Err(invalid("this host is alone in its mesh"));
                }
                if !left && so.standing == Standing::Running {
                    return Err(invalid("this host can read its keys and state"));
                }
                let told = so.nodes.iter().filter(|n| n.route == Route::Direct);
                let told = told.map(|n| n.node.clone()).collect();
                let previous_mesh_id = left.then(|| so.mesh_id.clone());
                so.begin(self.next());
                so.standing = Standing::Running;
                let gone = Happened::Left {
                    mesh_id: so.mesh_id.clone(),
                    previous_mesh_id,
                    node_id: so.itself().node_id,
                };
                so.report(actor, gone);
                match left {
                    true => answer(LeaveResult { told: Some(told) }),
                    false => nothing(),
                }
            }
            "/mesh/secret/rotate" => {
                so.former_secrets += 1;
                so.report(actor, Happened::SecretRotated);
                nothing()
            }
            "/mesh/secret/end-former" => {
                let ended = std::mem::take(&mut so.former_secrets);
                if ended == 0 {
                    return Err(invalid("this host accepts no former secret"));
                }
                so.report(actor, Happened::FormerSecretsEnded { count: ended });
                answer(EndFormerResult { ended })
            }
            "/mesh/identities/add" => {
                let AddIdentityParams { ticket } = read(params)?;
                if ticket.is_some() {
                    return Err(invalid("a host signer adds an identity without a ticket"));
                }
                let n = self.next();
                so.identities.push(Identity {
                    node_id: node_id(n),
                    mesh_name: mesh_name(n),
                    mesh_address: format!("fd6d:6573:6800::{:x}", n + 1),
                    node_type: Some(NodeType::HostSigner),
                    primary: false,
                });
                let admitted = Happened::NodeAdmitted {
                    node_id: node_id(n),
                    node_type: NodeType::HostSigner,
                    invite_id: None,
                };
                so.report(actor, admitted);
                answer(IdentityRef {
                    node_id: node_id(n),
                })
            }
            "/mesh/identities/make-primary" | "/mesh/identities/give-up" => {
                let IdentityRef { node_id } = read(params)?;
                let at = so
                    .identities
                    .iter()
                    .position(|own| own.node_id == node_id || own.mesh_name == node_id);
                let at = at.ok_or_else(|| OiError::not_found("this host has no such identity"))?;
                if method == "/mesh/identities/give-up" {
                    if at == 0 {
                        return Err(invalid("the primary identity cannot be given up"));
                    }
                    let node_id = so.identities.remove(at).node_id;
                    so.report(actor, Happened::IdentityGivenUp { node_id });
                    return answer(LeaveResult {
                        told: Some(Vec::new()),
                    });
                }
                so.identities[..=at].rotate_right(1);
                for (n, own) in so.identities.iter_mut().enumerate() {
                    own.primary = n == 0;
                }
                let node_id = so.identities[0].node_id.clone();
                so.report(actor, Happened::PrimaryChanged { node_id });
                nothing()
            }
            _ => Err(OiError::not_found("no such method")),
        }
    }
}

fn entry(statement: &Statement) -> Entry {
    Entry {
        node_id: statement.node.node_id.clone(),
        statement_id: statement.statement_id.clone(),
        signer: statement.signer.node_id.clone(),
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
                HELLO => answer(&running),
                TELL => read(params).map(|told| {
                    self.change(|so| so.told = Some(told));
                    json!({})
                }),
                WATCH => match read(params) {
                    Ok(params) => answer(self.watch(params).await),
                    Err(error) => Err(error),
                },
                _ => {
                    let answered = self.answer(&method, params, actor);
                    self.changed.send_modify(|changes| *changes += 1);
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
