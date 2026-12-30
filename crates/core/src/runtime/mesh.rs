//! The host's place in a mesh, which a process of its own keeps.
//!
//! The runtime has that process running, tells it what an operator has set, and
//! records what it reports. Everything else an operator asks of the mesh goes
//! to the process as it is, and so does its answer.

use std::{
    collections::BTreeSet,
    convert::Infallible,
    panic::AssertUnwindSafe,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::FutureExt;
use ipnet::IpNet;
use parking_lot::RwLock;
use seedling_protocol::{
    actor::Actor,
    error::{ErrorCode, OiError, to_answer},
    events::{EventSender, mesh::MeshChange},
    mesh::{
        AddressesParams, DescribeParams, MeshState, NamesParams, RelayingParams, ReplaceResult,
        StatusResult,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::{
    sync::{Mutex, Notify},
    time::{sleep, timeout},
};
use tracing::{error, info, warn};

use self::{
    control::{
        AskError, HELLO, Hello, Request, Standing, TELL, Taken, Told, ToldResult, WATCH, WATCH_FOR,
        WatchParams, Watched, can_direct,
    },
    targets::Targets,
};
use crate::{
    runtime::{
        canopy::link::CanopyLink,
        db::{Db, DbHandle},
        retry::Backoff,
        tailscale,
    },
    system::{BoxError, BoxFuture},
};

pub mod control;
mod exposing;
mod faults;
mod log;
pub mod services;
pub mod store;
pub mod stub;
pub mod targets;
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

/// What the mesh has to do with of the rest of the runtime.
pub struct Around {
    pub db: DbHandle,
    pub events: EventSender,
    /// Whether the secret key is kept sealed, and so whether these keys are.
    pub sealed: bool,
    /// The networks the runtime makes for containers.
    pub container_networks: Vec<IpNet>,
    pub targets: Targets,
    pub canopy: Arc<CanopyLink>,
    /// Wakes the reconciler.
    pub tick_notify: Arc<Notify>,
}

#[cfg(test)]
impl Around {
    /// A host with no apps, that is not enrolled with Canopy.
    pub fn for_tests(db: &DbHandle, events: EventSender) -> Self {
        use crate::runtime::{
            canopy::link::testing::{FakeCanopy, FakeEnroller},
            registry::DbInstanceRegistry,
            secrets::Cipher,
        };

        Self {
            db: db.clone(),
            events,
            sealed: true,
            container_networks: Vec::new(),
            targets: Targets {
                apps: Arc::default(),
                instances: Arc::new(DbInstanceRegistry::new(db.clone())),
                node_prefix: "fd5e:ed11:9000::/48".parse().expect("a prefix"),
                names: None,
            },
            canopy: Arc::new(CanopyLink::load_with(
                db.clone(),
                Arc::new(Cipher::for_tests()),
                Instant::now(),
                FakeCanopy::answering(|_| Ok((200, Vec::new()))),
                FakeEnroller::answering([]),
            )),
            tick_notify: Arc::default(),
        }
    }
}

/// What the mesh process last found, of what the runtime goes by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The nodes with a link that this host does not trust.
    pub untrusted: Arc<BTreeSet<String>>,
    /// Why containers' traffic cannot get to the mesh process.
    pub no_device: Option<String>,
}

pub struct Mesh {
    process: Arc<dyn MeshProcess>,
    db: DbHandle,
    events: EventSender,
    sealed: bool,
    container_networks: Vec<IpNet>,
    targets: Targets,
    canopy: Arc<CanopyLink>,
    tick_notify: Arc<Notify>,
    /// What was found when the mesh process was last asked, or nothing before
    /// this daemon first asked it.
    found: RwLock<Option<Found>>,
    /// The instances of the running pods that mount a service with a link.
    pods_with_links: RwLock<BTreeSet<String>>,
    /// The mesh process as it was when reached, or why there's none that answers.
    reached: RwLock<Result<Hello, String>>,
    /// What this mesh process was last told. Held while telling it, so that
    /// nothing said earlier arrives later.
    told: Mutex<Option<Told>>,
    /// Goes off when there's reason to try the mesh process again at once.
    again: Notify,
    /// Goes off when there may be something to tell it.
    changed: Notify,
}

/// Why the mesh process is no longer being followed.
struct Lost {
    /// Whether it had been reached at all.
    reached: bool,
    why: String,
}

impl Mesh {
    pub fn new(process: Arc<dyn MeshProcess>, around: Around) -> Arc<Self> {
        Arc::new(Self {
            process,
            db: around.db,
            events: around.events,
            sealed: around.sealed,
            container_networks: around.container_networks,
            targets: around.targets,
            canopy: around.canopy,
            tick_notify: around.tick_notify,
            found: RwLock::default(),
            pods_with_links: RwLock::default(),
            reached: RwLock::new(Err("the daemon has yet to reach it".into())),
            told: Mutex::default(),
            again: Notify::new(),
            changed: Notify::new(),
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
        *self.reached.write() = Err(why);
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
        let unreadable = |e: serde_json::Error| AskError::Unreadable {
            reason: e.to_string(),
        };
        let request = Request {
            method: method.into(),
            actor: None,
            params: serde_json::to_value(params).map_err(unreadable)?,
        };
        let answer = timeout(within, self.process.ask(&request))
            .await
            .map_err(std::io::Error::from)??;
        serde_json::from_value(answer).map_err(unreadable)
    }

    async fn converse(&self, hello: Hello, reached: &mut bool) -> Result<Infallible, String> {
        let mut watching = WatchParams {
            taken: self.records(store::taken)?,
            discards_taken: self.records(store::discards_taken)?,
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
            self.hand_marks_over().await;
            let watched = {
                let watched = self.ask_for::<Watched>(WATCH, &watching, WATCH_FOR + GRACE);
                tokio::pin!(watched);
                loop {
                    tokio::select! {
                        watched = &mut watched => break watched.map_err(|e| e.to_string())?,
                        () = self.changed.notified() => {
                            self.tell().await?;
                            self.hand_marks_over().await;
                        }
                    }
                }
            };
            let mut begun = false;
            if watched.standing == Standing::Running && !self.records(store::begun)? {
                self.records(store::note_begun)?;
                begun = true;
            }
            self.note_found(&watched);
            let (standing, conditions) = (watched.standing, watched.conditions);
            self.records(move |db| {
                faults::settle(db, &standing, &conditions)?;
                faults::available(db)
            })?;
            if let Some(hello) = hello.take() {
                info!(version = hello.version, "directing the mesh process");
                *reached = true;
                *self.reached.write() = Ok(hello);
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
                    self.record(taken, report.what, report.actor).await?;
                    watching.taken = Some(taken);
                }
            }
            if let Some(discards) = watched.discards {
                watching.discards_taken = self.note_discards(discards)?;
            }
            watching.seen = (!begun).then_some(watched.seen);
        }
    }

    // spec: SITE#endpoint-addressing
    fn note_found(&self, watched: &Watched) {
        let conditions = &watched.conditions;
        let mut found = self.found.write();
        // One without a node has nothing to say of whom it trusts.
        let untrusted = match (&watched.standing, &*found) {
            (Standing::Running, _) => Arc::new(conditions.untrusted.iter().cloned().collect()),
            (_, Some(before)) => Arc::clone(&before.untrusted),
            (_, None) => return,
        };
        let now = Found {
            untrusted,
            no_device: conditions.no_device.clone(),
        };
        if found.as_ref() != Some(&now) {
            *found = Some(now);
            self.tick_notify.notify_one();
        }
    }

    /// What the mesh process last found, or nothing where this daemon has yet
    /// to hear.
    pub fn found(&self) -> Option<Found> {
        self.found.read().clone()
    }

    pub fn note_pods_with_links(&self, instances: BTreeSet<String>) {
        *self.pods_with_links.write() = instances;
    }

    /// The instances of the running pods whose traffic may go to the mesh
    /// process, or none while it can't be reached.
    // spec: INFRA#runtime-endpoint-checks
    pub fn link_users(&self) -> BTreeSet<String> {
        match self.running() {
            Ok(_) => self.pods_with_links.read().clone(),
            Err(_) => BTreeSet::new(),
        }
    }

    /// Look again at what there is to tell the mesh process, and hold the
    /// faults for what is wrong with it, whether or not the mesh process is
    /// there to be told.
    // spec: MPRC#direction
    pub fn look_again(&self) {
        if self.running().is_ok() {
            self.changed.notify_one();
        } else if let Err(e) = self.survey() {
            error!("cannot look at what is told to the mesh process: {e}");
        }
    }

    fn records<T: Send + 'static>(
        &self,
        with: impl FnOnce(&Db) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, String> {
        self.db
            .call(with)
            .map_err(|e| format!("the daemon cannot use its records of it: {e}"))
    }

    /// Record a report with the event it's of, before the mesh process hears
    /// that it's been taken.
    // spec: MPRC#reports
    async fn record(
        &self,
        report: Taken,
        what: Option<MeshChange>,
        actor: Option<Actor>,
    ) -> Result<(), String> {
        let events = self.events.clone();
        let actor = actor.map(Arc::new);
        // spec: MJN#leaving
        // Nothing is exposed between the services going and the report being
        // recorded, which is when the mesh process exposes anything again.
        let has_left = matches!(what, Some(MeshChange::Left { .. }));
        let _told = match has_left {
            true => Some(self.told.lock().await),
            false => None,
        };
        let recorded = self.db.call(move |db| {
            if has_left {
                exposing::unexpose_all(db, &events, actor.as_ref())?;
            }
            match what {
                // spec: EVT#mesh-events
                // spec: MESH#operators-and-the-mesh
                Some(change) => events.mesh_recorded(change, actor, |event| {
                    store::record(db, report, Some(event))
                }),
                None => {
                    warn!("the mesh process reports something this version does not know");
                    store::record(db, report, None)
                }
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
        self.tell_now(&mut told).await.map(drop)
    }

    /// [`Mesh::tell`], for whoever already holds what was last told. Gives
    /// nothing where it isn't told, because what there is to tell can't be
    /// read.
    async fn tell_now(&self, told: &mut Option<Told>) -> Result<Option<ToldResult>, String> {
        let Some(tell) = self.survey()? else {
            return Ok(None);
        };
        if told.as_ref() == Some(&tell) {
            return Ok(Some(ToldResult::default()));
        }
        *told = None;
        let result = self
            .ask_for::<ToldResult>(TELL, &tell, TO_TELL)
            .await
            .map_err(|e| format!("it cannot be told what to go by: {e}"))?;
        *told = Some(tell);
        Ok(Some(result))
    }

    /// What there is to tell the mesh process, or nothing while the exposed
    /// services or the links can't be read. Holds the faults for what is wrong
    /// with either.
    // spec: MPRC#direction
    fn survey(&self) -> Result<Option<Told>, String> {
        let (settings, begun, tailnet) = self.records(|db| {
            Ok((
                store::settings(db)?,
                store::begun(db)?,
                tailscale::addresses::last(db)?,
            ))
        })?;
        let exposing = match self.exposing() {
            Ok(exposing) => exposing,
            Err(why) => {
                self.records(move |db| faults::services_unreadable(db, &why))?;
                return Ok(None);
            }
        };
        let (missing, untold) = (exposing.missing, exposing.untold);
        self.records(move |db| faults::targets(db, missing, &untold))?;
        Ok(Some(Told {
            description: settings.description,
            names: settings.names,
            addresses: settings.addresses,
            relaying: settings.relaying,
            sealed: self.sealed,
            begun,
            // spec: MPRC#excluded-interfaces
            // spec: LINUX#tailnet-interface
            excluded_networks: self
                .container_networks
                .iter()
                .copied()
                .chain(tailnet.into_iter().map(IpNet::from))
                .collect(),
            services: exposing.services,
            links: exposing.links,
        }))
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
            AskError::Unreadable { .. } => OiError::internal(e),
        })
    }

    /// The mesh process that is running, as it was when it was reached, or why
    /// there's none that answers.
    pub fn running(&self) -> Result<Hello, String> {
        self.reached.read().clone()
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
        let settings = self.records(store::settings).map_err(OiError::internal)?;
        to_answer(StatusResult::without_a_node(
            MeshState::Unavailable,
            problem,
            settings.description,
        ))
    }

    // spec: MSHM#setting-the-description
    pub async fn describe(&self, params: Value, actor: &Arc<Actor>) -> Result<Value, OiError> {
        let checked: DescribeParams = self.check("/mesh/describe", params, actor).await?;
        let text = checked.description;
        let set = move |db: &Db| {
            store::set_description(db, text.as_deref())?;
            Ok(MeshChange::DescriptionChanged { text })
        };
        self.set(set, actor).await
    }

    // spec: MSHM#setting-the-names-the-host-announces
    pub async fn announce(&self, params: Value, actor: &Arc<Actor>) -> Result<Value, OiError> {
        let checked: NamesParams = self.check("/mesh/names", params, actor).await?;
        let names = checked.names;
        let set = move |db: &Db| {
            store::set_names(db, &names)?;
            Ok(MeshChange::NamesChanged { names })
        };
        self.set(set, actor).await
    }

    // spec: MSHM#setting-a-peers-addresses
    pub async fn set_addresses(&self, params: Value, actor: &Arc<Actor>) -> Result<Value, OiError> {
        let checked = self.check("/mesh/nodes/addresses", params, actor).await?;
        let AddressesParams { node, addresses } = checked;
        let set = move |db: &Db| {
            store::set_addresses(db, &node, &addresses)?;
            Ok(MeshChange::PeerAddressesChanged {
                node_id: node,
                addresses,
            })
        };
        self.set(set, actor).await
    }

    // spec: MSHM#setting-how-the-host-relays
    pub async fn relay(&self, params: Value, actor: &Arc<Actor>) -> Result<Value, OiError> {
        let checked: RelayingParams = self.check("/mesh/relaying/set", params, actor).await?;
        let set = move |db: &Db| store::set_relaying(db, checked).map(MeshChange::RelayingChanged);
        self.set(set, actor).await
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
        serde_json::from_value(checked).map_err(OiError::internal)
    }

    /// Keep something an operator set, which gives the event that it is, and
    /// tell the mesh process.
    async fn set(
        &self,
        set: impl FnOnce(&Db) -> rusqlite::Result<MeshChange> + Send + 'static,
        actor: &Arc<Actor>,
    ) -> Result<Value, OiError> {
        let change = self.db.call(set).map_err(OiError::internal)?;
        self.events.mesh(change, Some(actor.clone()));
        // It's told before its next report as well, so this is only sooner.
        if let Err(why) = self.tell().await {
            warn!("the mesh process has yet to hear of a change: {why}");
        }
        to_answer(serde_json::json!({}))
    }

    // spec: MSHM#replacing-the-mesh-process
    pub async fn replace(&self, actor: &Arc<Actor>) -> Result<Value, OiError> {
        let replaced = async {
            let former = match self.running() {
                Ok(former) => Some(former),
                // One that isn't being followed may be running all the same.
                Err(_) => self.ask_for::<Hello>(HELLO, &(), TRY_EVERY).await.ok(),
            };
            if let Err(e) = self.process.replace().await {
                return Err(e.to_string());
            }
            loop {
                self.again.notify_one();
                if let Ok(new) = self.running()
                    && former
                        .as_ref()
                        .is_none_or(|f| f.started_at != new.started_at)
                {
                    return Ok((new, former));
                }
                sleep(TRY_EVERY).await;
            }
        };
        match timeout(TO_REPLACE, replaced).await {
            Ok(Ok((new, former))) => {
                self.tell_of_replacement(&new, former.as_ref(), Some(actor.clone()));
                to_answer(ReplaceResult {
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

fn unavailable(why: impl Into<String>) -> OiError {
    OiError::new(ErrorCode::MeshUnavailable, why)
}
