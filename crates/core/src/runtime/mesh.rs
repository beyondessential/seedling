//! The host's place in a mesh, which a process of its own keeps.
//!
//! The runtime has that process running, tells it what an operator has set, and
//! records what it reports. Everything else an operator asks of the mesh goes
//! to the process as it is, and so does its answer.

use std::{
    panic::AssertUnwindSafe,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::FutureExt;
use ipnet::IpNet;
use jiff::Timestamp;
use seedling_protocol::{
    actor::Actor,
    error::{ErrorCode, OiError},
    events::{EventSender, mesh::MeshChange},
    mesh::{AddressesParams, DescribeParams, MeshState, NamesParams, ReplaceResult, StatusResult},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::{
    sync::{Mutex, Notify, watch},
    time::{sleep, timeout},
};
use tracing::{error, info, warn};

use self::control::{
    AskError, HELLO, Happened, Hello, Request, Standing, TELL, Taken, Told, WATCH, WATCH_FOR,
    WatchParams, Watched, can_direct,
};
use crate::{
    runtime::{
        db::{Db, DbHandle},
        retry::Backoff,
    },
    system::{BoxError, BoxFuture},
};

pub mod control;
mod faults;
pub mod store;
pub mod stub;
#[cfg(test)]
mod tests;

/// How long a mesh process has to answer that it is there, whether it has just
/// been started or has been running all along.
const TO_START: Duration = Duration::from_secs(10);

/// How often to try one that has yet to answer.
const TRY_EVERY: Duration = Duration::from_millis(200);

/// How long the mesh process has to take in what it's told, which can have it
/// make or unseal keys.
const TO_TELL: Duration = Duration::from_secs(60);

/// How long after its due an answer to [`WATCH`] is given up on.
const GRACE: Duration = Duration::from_secs(30);

/// How long to leave a mesh process that couldn't be reached, at first and at
/// most.
const AGAIN: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));

/// How long the mesh process has to say what it is while an operator waits.
const TO_SAY: Duration = Duration::from_secs(2);

/// How long a new mesh process has to answer an operator who asked for it.
// spec: MSHM#replacing-the-mesh-process
const TO_REPLACE: Duration = Duration::from_secs(30);

/// The mesh process as the platform runs it.
pub trait MeshProcess: Send + Sync + 'static {
    /// Have it start with the host, and start it now unless it's running.
    // spec: MESH#mesh-process-lifetime
    fn start(&self) -> BoxFuture<'_, Result<(), BoxError>>;
    /// Stop whichever is running, and start the installed one.
    // spec: MPRC#versions
    fn replace(&self) -> BoxFuture<'_, Result<(), BoxError>>;
    /// The version that is installed.
    // spec: STS#infrastructure-status
    fn installed(&self) -> BoxFuture<'_, Result<String, BoxError>>;
    /// Whether one is running, whether or not it answers.
    // spec: STS#infrastructure-status
    fn runs(&self) -> BoxFuture<'_, Result<bool, BoxError>>;
    // spec: MPRC#direction
    fn ask<'a>(&'a self, request: &'a Request) -> BoxFuture<'a, Result<Value, AskError>>;
}

/// Whether the runtime has the mesh process answering it.
#[derive(Debug, Clone)]
enum Reached {
    /// It doesn't, and this is why.
    No(String),
    Yes(Hello),
}

/// The mesh process that is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub version: String,
    pub started_at: Timestamp,
}

pub struct Mesh {
    process: Arc<dyn MeshProcess>,
    db: DbHandle,
    events: EventSender,
    /// Whether the secret key is kept sealed, and so whether these keys are.
    sealed: bool,
    own_networks: Vec<IpNet>,
    reached: watch::Sender<Reached>,
    /// What this mesh process was last told. Held while telling it, so that
    /// nothing said earlier arrives later.
    told: Mutex<Option<Told>>,
    /// Goes off when there's reason to try the mesh process again at once.
    again: Notify,
}

/// Why the mesh process is no longer being followed.
struct Lost {
    /// Whether it had been reached at all.
    reached: bool,
    why: String,
}

impl Mesh {
    pub fn new(
        process: Arc<dyn MeshProcess>,
        db: DbHandle,
        events: EventSender,
        sealed: bool,
        own_networks: Vec<IpNet>,
    ) -> Arc<Self> {
        let reached = Reached::No("the daemon has yet to reach it".into());
        Arc::new(Self {
            process,
            db,
            events,
            sealed,
            own_networks,
            reached: watch::Sender::new(reached),
            told: Mutex::default(),
            again: Notify::new(),
        })
    }

    /// Keep the mesh process running and follow it, for as long as the daemon
    /// runs. Nothing that goes wrong ends this, since whatever goes wrong is
    /// tried again.
    // spec: MESH#mesh-process-lifetime
    pub async fn keep_running(self: Arc<Self>) {
        let mut backoff = Backoff::new(AGAIN.0, AGAIN.1);
        loop {
            let began = Instant::now();
            let lost = AssertUnwindSafe(self.follow())
                .catch_unwind()
                .await
                .unwrap_or_else(|_| Lost {
                    reached: false,
                    why: "following it failed inside the daemon".into(),
                });
            if began.elapsed() > AGAIN.1 {
                backoff.reset();
            }
            // One that has only just gone is most likely being started again.
            if lost.reached {
                warn!("lost touch with the mesh process: {}", lost.why);
            } else {
                self.is_out_of_reach(lost.why);
            }
            tokio::select! {
                () = sleep(backoff.failed()) => {}
                () = self.again.notified() => {}
            }
        }
    }

    // spec: FLT#mesh-faults
    fn is_out_of_reach(&self, why: String) {
        warn!("the mesh process is out of reach: {why}");
        let described = why.clone();
        let filed = self.db.call(move |db| faults::unavailable(db, &described));
        if let Err(e) = filed {
            error!("cannot hold mesh_unavailable: {e}");
        }
        self.reached.send_replace(Reached::No(why));
    }

    /// Start and direct the mesh process, and record what it reports, until
    /// something goes wrong.
    async fn follow(&self) -> Lost {
        let hello = match self.reach().await {
            Ok(hello) => hello,
            Err(why) => {
                return Lost {
                    reached: false,
                    why,
                };
            }
        };
        *self.told.lock().await = None;
        let mut reached = false;
        match self.converse(hello, &mut reached).await {
            Ok(never) => match never {},
            Err(why) => Lost { reached, why },
        }
    }

    /// Have a mesh process running that this daemon can direct.
    async fn reach(&self) -> Result<Hello, String> {
        let started = self.process.start().await;
        let hello = match (self.first_answer(None, TO_START).await, started) {
            (Ok(hello), Ok(())) => hello,
            (Ok(hello), Err(e)) => {
                warn!("the mesh process runs, but may not start with the host: {e}");
                hello
            }
            (Err(_), Err(e)) => return Err(format!("it cannot be started: {e}")),
            (Err(why), Ok(())) => return Err(why),
        };
        if can_direct(hello.revision) {
            return Ok(hello);
        }

        // spec: MPRC#versions
        let installed = self.process.installed().await.map_err(|e| {
            format!(
                "version {} of it is running, which this daemon cannot direct, and the version \
                 installed cannot be told: {e}",
                hello.version
            )
        })?;
        if installed == hello.version {
            return Err(format!(
                "version {installed} of it is installed, which this daemon cannot direct"
            ));
        }
        info!(
            running = hello.version,
            installed, "replacing a mesh process that this daemon cannot direct"
        );
        let replaced = self.process.replace().await;
        replaced.map_err(|e| format!("it cannot be replaced: {e}"))?;
        let new = self.first_answer(Some(&hello), TO_REPLACE).await?;
        self.tell_of_replacement(&new, Some(&hello), None);
        if can_direct(new.revision) {
            Ok(new)
        } else {
            Err(format!(
                "version {} of it is installed, which this daemon cannot direct",
                new.version
            ))
        }
    }

    /// Wait for a mesh process to answer, other than `former`.
    async fn first_answer(
        &self,
        former: Option<&Hello>,
        within: Duration,
    ) -> Result<Hello, String> {
        let mut why = "it does not answer".to_owned();
        let answered = async {
            loop {
                match self.ask_for::<Hello>(HELLO, &(), within).await {
                    Ok(hello) if former.is_none_or(|f| f.started_at != hello.started_at) => {
                        return hello;
                    }
                    Ok(_) => why = "the one before it still runs".into(),
                    Err(e) => why = e.to_string(),
                }
                sleep(TRY_EVERY).await;
            }
        };
        timeout(within, answered).await.map_err(|_| why)
    }

    async fn ask_for<T: DeserializeOwned>(
        &self,
        method: &str,
        params: &impl Serialize,
        within: Duration,
    ) -> Result<T, AskError> {
        let request = request(method, params, None)
            .map_err(|e| AskError::Unreadable { reason: e.message })?;
        let answer = timeout(within, self.process.ask(&request))
            .await
            .map_err(std::io::Error::from)??;
        serde_json::from_value(answer).map_err(|e| AskError::Unreadable {
            reason: e.to_string(),
        })
    }

    async fn converse(&self, hello: Hello, reached: &mut bool) -> Result<Never, String> {
        let mut watching = WatchParams {
            taken: self.read(store::taken)?,
            seen: None,
        };
        let directing = hello.started_at;
        let mut hello = Some(hello);
        loop {
            // spec: MPRC#versions
            // One put in the place of another answers on its own socket as any
            // other would, so nothing but this tells the daemon that the one it
            // was directing has gone.
            if hello.is_none() {
                let answering = self.ask_for::<Hello>(HELLO, &(), TO_START).await;
                if answering.map_err(|e| e.to_string())?.started_at != directing {
                    return Err("another mesh process has taken its place".into());
                }
            }
            // spec: MPRC#direction
            self.tell().await?;
            let watched = self.ask_for::<Watched>(WATCH, &watching, WATCH_FOR + GRACE);
            let watched = watched.await.map_err(|e| e.to_string())?;
            let mut begun = false;
            if watched.standing == Standing::Running && !self.read(store::begun)? {
                self.read(store::note_begun)?;
                begun = true;
            }
            let (standing, conditions) = (watched.standing, watched.conditions);
            self.read(move |db| {
                faults::settle(db, &standing, &conditions)?;
                faults::available(db)
            })?;
            if let Some(hello) = hello.take() {
                info!(version = hello.version, "directing the mesh process");
                *reached = true;
                self.reached.send_replace(Reached::Yes(hello));
            }
            for report in watched.reports {
                let taken = Taken {
                    series: watched.series,
                    number: report.number,
                };
                let recorded = watching
                    .taken
                    .is_some_and(|last| last.series == taken.series && last.number >= taken.number);
                if !recorded {
                    self.record(taken, report.what, report.actor)?;
                    watching.taken = Some(taken);
                }
            }
            watching.seen = (!begun).then_some(watched.seen);
        }
    }

    fn read<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Db) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, String> {
        self.db
            .call(read)
            .map_err(|e| format!("the daemon cannot use its records of it: {e}"))
    }

    /// Record a report with the event it's of, before the mesh process hears
    /// that it's been taken.
    // spec: MPRC#reports
    fn record(&self, report: Taken, what: Happened, actor: Option<Actor>) -> Result<(), String> {
        let events = self.events.clone();
        let recorded = self.db.call(move |db| match change(what) {
            Some(change) => events.mesh_recorded(change, actor.map(Arc::new), |event| {
                store::record(db, report, Some(event))
            }),
            None => {
                warn!("the mesh process reports something this version does not know");
                store::record(db, report, None)
            }
        });
        recorded.map_err(|e| {
            error!("cannot record what the mesh process reports: {e}");
            format!("the daemon cannot record what it reports: {e}")
        })
    }

    /// Tell the mesh process everything it goes by, unless it has been told.
    // spec: MPRC#direction
    async fn tell(&self) -> Result<(), String> {
        let mut told = self.told.lock().await;
        let (settings, begun) = self.read(|db| Ok((store::settings(db)?, store::begun(db)?)))?;
        let tell = Told {
            description: settings.description,
            names: settings.names,
            addresses: settings.addresses,
            sealed: self.sealed,
            begun,
            own_networks: self.own_networks.clone(),
        };
        if told.as_ref() == Some(&tell) {
            return Ok(());
        }
        *told = None;
        self.ask_for::<Value>(TELL, &tell, TO_TELL)
            .await
            .map_err(|e| format!("it cannot be told what to go by: {e}"))?;
        *told = Some(tell);
        Ok(())
    }

    /// Put an operator's request to the mesh process as it is.
    // spec: MSHM#refusals
    pub async fn ask(
        &self,
        method: &str,
        params: Value,
        actor: Option<&Actor>,
    ) -> Result<Value, OiError> {
        self.running().map_err(unavailable)?;
        let request = Request {
            method: method.into(),
            actor: actor.cloned(),
            params,
        };
        self.process.ask(&request).await.map_err(|e| match e {
            AskError::Refused { error } => error,
            AskError::Unreachable { .. } => unavailable(e.to_string()),
            AskError::Unreadable { .. } => OiError::new(ErrorCode::Internal, e.to_string()),
        })
    }

    /// The mesh process that is running, or why there's none that answers.
    pub fn running(&self) -> Result<Running, String> {
        match &*self.reached.borrow() {
            Reached::No(why) => Err(why.clone()),
            Reached::Yes(hello) => Ok(Running {
                version: hello.version.clone(),
                started_at: hello.started_at,
            }),
        }
    }

    /// The libraries the mesh process uses that have been replaced since it
    /// started, or nothing where that cannot be told. They change while it runs,
    /// so it is asked each time.
    // spec: MPRC#versions
    pub async fn replaced_libraries(&self) -> Option<Vec<String>> {
        self.ask_for::<Hello>(HELLO, &(), TO_SAY)
            .await
            .inspect_err(|e| warn!("cannot tell which libraries the mesh process uses: {e}"))
            .ok()?
            .replaced_libraries
    }

    // spec: STS#infrastructure-status
    pub async fn installed(&self) -> Result<String, BoxError> {
        self.process.installed().await
    }

    // spec: STS#infrastructure-status
    pub async fn runs(&self) -> Result<bool, BoxError> {
        self.process.runs().await
    }

    // spec: MSHM#status
    pub async fn status(&self) -> Result<Value, OiError> {
        let problem = match self.ask("/mesh/status", Value::Null, None).await {
            Err(e) if e.code == ErrorCode::MeshUnavailable => e.message,
            answered => return answered,
        };
        let settings = self.read(store::settings).map_err(internal)?;
        result(StatusResult::without_a_node(
            MeshState::Unavailable,
            problem,
            settings.description,
        ))
    }

    // spec: MSHM#setting-the-description
    pub async fn describe(&self, params: Value, actor: &Arc<Actor>) -> Result<Value, OiError> {
        let checked: DescribeParams = self.check("/mesh/describe", params, actor).await?;
        let text = checked.description;
        let change = MeshChange::DescriptionChanged { text: text.clone() };
        let set = move |db: &Db| store::set_description(db, text.as_deref());
        self.set(set, change, actor).await
    }

    // spec: MSHM#setting-the-names-the-host-announces
    pub async fn announce(&self, params: Value, actor: &Arc<Actor>) -> Result<Value, OiError> {
        let checked: NamesParams = self.check("/mesh/names", params, actor).await?;
        let names = checked.names;
        let change = MeshChange::NamesChanged {
            names: names.clone(),
        };
        let set = move |db: &Db| store::set_names(db, &names);
        self.set(set, change, actor).await
    }

    // spec: MSHM#setting-a-peers-addresses
    pub async fn set_addresses(&self, params: Value, actor: &Arc<Actor>) -> Result<Value, OiError> {
        let checked = self.check("/mesh/nodes/addresses", params, actor).await?;
        let AddressesParams { node, addresses } = checked;
        let change = MeshChange::PeerAddressesChanged {
            node_id: node.clone(),
            addresses: addresses.clone(),
        };
        let set = move |db: &Db| store::set_addresses(db, &node, &addresses);
        self.set(set, change, actor).await
    }

    /// Have the mesh process say whether something may be set, and what it
    /// comes to in full.
    async fn check<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
        actor: &Actor,
    ) -> Result<T, OiError> {
        let checked = self.ask(method, params, Some(actor)).await?;
        serde_json::from_value(checked).map_err(internal)
    }

    /// Keep something an operator set, and tell the mesh process.
    async fn set(
        &self,
        set: impl FnOnce(&Db) -> rusqlite::Result<()> + Send + 'static,
        change: MeshChange,
        actor: &Arc<Actor>,
    ) -> Result<Value, OiError> {
        self.db.call(set).map_err(internal)?;
        self.events.mesh(change, Some(actor.clone()));
        // It's told before its next report as well, so this is only sooner.
        if let Err(why) = self.tell().await {
            warn!("the mesh process has yet to hear of a change: {why}");
        }
        result(serde_json::json!({}))
    }

    // spec: MSHM#replacing-the-mesh-process
    pub async fn replace(&self, actor: &Arc<Actor>) -> Result<Value, OiError> {
        let former = match &*self.reached.borrow() {
            Reached::Yes(hello) => Some(hello.clone()),
            Reached::No(_) => None,
        };
        let replaced = async {
            // One that isn't being followed may be running all the same.
            let running = match former {
                Some(former) => Some(former),
                None => self.ask_for::<Hello>(HELLO, &(), TRY_EVERY).await.ok(),
            };
            if let Err(e) = self.process.replace().await {
                return Err(e.to_string());
            }
            loop {
                self.again.notify_one();
                match &*self.reached.borrow() {
                    Reached::Yes(new)
                        if running
                            .as_ref()
                            .is_none_or(|former| former.started_at != new.started_at) =>
                    {
                        return Ok((new.clone(), running));
                    }
                    _ => {}
                }
                sleep(TRY_EVERY).await;
            }
        };
        match timeout(TO_REPLACE, replaced).await {
            Ok(Ok((new, former))) => {
                self.tell_of_replacement(&new, former.as_ref(), Some(actor.clone()));
                result(ReplaceResult {
                    version: new.version,
                })
            }
            Ok(Err(why)) => Err(unavailable(format!(
                "the mesh process cannot be replaced: {why}"
            ))),
            Err(_) => {
                let why = match self.running() {
                    Ok(_) => "the one before it still runs".into(),
                    Err(why) => why,
                };
                Err(unavailable(format!(
                    "the new mesh process has not answered within {} seconds: {why}",
                    TO_REPLACE.as_secs()
                )))
            }
        }
    }

    // spec: EVT#mesh-events
    fn tell_of_replacement(&self, new: &Hello, former: Option<&Hello>, actor: Option<Arc<Actor>>) {
        let previous_version = former.map(|former| former.version.clone());
        info!(
            version = new.version,
            previous_version, "replaced the mesh process"
        );
        if previous_version.as_ref() != Some(&new.version) {
            let change = MeshChange::ProcessReplaced {
                version: new.version.clone(),
                previous_version,
            };
            self.events.mesh(change, actor);
        }
    }
}

enum Never {}

fn unavailable(why: impl Into<String>) -> OiError {
    OiError::new(ErrorCode::MeshUnavailable, why)
}

fn internal(error: impl std::fmt::Display) -> OiError {
    OiError::new(ErrorCode::Internal, error.to_string())
}

fn result(of: impl Serialize) -> Result<Value, OiError> {
    serde_json::to_value(of).map_err(internal)
}

fn request(
    method: &str,
    params: &impl Serialize,
    actor: Option<&Actor>,
) -> Result<Request, OiError> {
    Ok(Request {
        method: method.into(),
        actor: actor.cloned(),
        params: result(params)?,
    })
}

/// The event that something the mesh process reports is of.
// spec: EVT#mesh-events
// spec: MESH#operators-and-the-mesh
fn change(what: Happened) -> Option<MeshChange> {
    Some(match what {
        Happened::InviteIssued {
            invite_id,
            node_type,
            expires_at,
        } => MeshChange::InviteIssued {
            invite_id,
            node_type,
            expires_at,
        },
        Happened::InviteCancelled { invite_id } => MeshChange::InviteCancelled { invite_id },
        Happened::NodeAdmitted {
            node_id,
            node_type,
            invite_id,
        } => MeshChange::NodeAdmitted {
            node_id,
            node_type,
            invite_id,
        },
        Happened::Joined { node_id, node_type } => MeshChange::Joined { node_id, node_type },
        Happened::Left {
            node_id,
            previous_node_id,
        } => MeshChange::Left {
            node_id,
            previous_node_id,
        },
        Happened::NodeRemoved {
            node_id,
            signer,
            reason,
        } => MeshChange::NodeRemoved {
            node_id,
            signer,
            reason,
        },
        Happened::RemovalUndone { node_id, signer } => {
            MeshChange::RemovalUndone { node_id, signer }
        }
        Happened::RemovalPending {
            node_id,
            signer,
            reason,
        } => MeshChange::RemovalPending {
            node_id,
            signer,
            reason,
        },
        Happened::RemovalDismissed { node_id } => MeshChange::RemovalDismissed { node_id },
        Happened::SecretRotated => MeshChange::SecretRotated,
        Happened::FormerSecretsEnded { count } => MeshChange::FormerSecretsEnded { count },
        Happened::PrimaryChanged { node_id } => MeshChange::PrimaryIdentityChanged { node_id },
        Happened::IdentityGivenUp { node_id } => MeshChange::IdentityGivenUp { node_id },
        Happened::Unknown => return None,
    })
}
