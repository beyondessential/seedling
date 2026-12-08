//! Which pod instance or shell session a connection to the metadata endpoint
//! belongs to.
//!
//! A source address in a pod network's prefix can only have arrived on that
//! network's bridge, so the pod network a connection comes from names its
//! caller. The live shell sessions are asked first, since their jobs come and
//! go between reconciliation passes. Otherwise the caller table maps each
//! recorded pod network prefix to the pod instance it was allocated to, and
//! to where that instance's identity token declaration comes from.
//!
//! The table is rebuilt on each reconciliation pass, and again whenever a
//! lookup cannot be answered from what it holds: a prefix it does not hold
//! may have been allocated since it was built, and a prefix whose record has
//! changed since may have passed to another instance. A prefix is only ever
//! answered as unknown from a table built after the request arrived.

use std::{
    collections::HashMap,
    net::Ipv6Addr,
    sync::Arc,
    time::{Duration, Instant},
};

use ipnet::Ipv6Net;
use parking_lot::RwLock;
use seedling_protocol::names::AppName;

use super::sessions::pod_network_of;
use crate::{
    defs::{
        pod::{CanopyOidc, Declarations, PodDef},
        resource::{Resource, ResourceId, ResourceKind},
    },
    oi::shells::{SessionCaller, ShellRegistry},
    runtime::{
        apps::{AppEntry, AppRegistry},
        db::DbHandle,
        desired::list_dynamic_resources,
        history::instances_for_app,
        identity::ResourceInstance,
        pod_networks::{recorded_prefix, recorded_prefixes},
    },
    system::actuator::{pod_network_name, pod_network_name_of},
};

/// What looking a connection's source address up found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup<C> {
    /// The pod instance or shell session the connection belongs to.
    Found(C),
    /// The connection belongs to neither a pod instance of a registered app
    /// nor a live shell session.
    Unknown,
    /// Which pod instance or shell session the connection belongs to could
    /// not be determined, for the reason given. Never taken for
    /// [`Lookup::Unknown`].
    Undetermined(String),
}

/// Looks up the caller behind a connection's source address.
// spec: META#callers
pub trait Callers: Send + Sync + 'static {
    /// What a lookup that finds the caller hands the endpoint's handlers.
    type Caller: Clone + Send + Sync + 'static;

    fn lookup(&self, source: Ipv6Addr) -> impl Future<Output = Lookup<Self::Caller>> + Send;
}

/// The caller a connection belongs to, with what governs its requests as of
/// the lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// The app the caller belongs to; `None` for a volume shell, which
    /// belongs to no app and declares neither identity tokens nor check reports.
    pub app: Option<AppCaller>,
}

/// The pod a caller is an instance of, within its app.
// spec: META#check-reports
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PodKey {
    pub kind: ResourceKind,
    /// The pod's name, or the display name of the instance, for an anonymous
    /// job.
    pub name: String,
    /// Whether the pod is an anonymous job, told apart by its instance.
    pub anonymous: bool,
}

/// A caller belonging to an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppCaller {
    pub name: AppName,
    /// The pod the caller is an instance of.
    pub pod: PodKey,
    /// The identity tokens the calling pod may obtain, from its governing
    /// declaration; `None` where it declares none.
    pub canopy_oidc: Option<CanopyOidc>,
    /// Whether the calling pod may report checks, from its governing
    /// declaration.
    pub reports_checks: bool,
    /// The Canopy application type the app's current definition declares;
    /// `None` while the app is not relying on Canopy.
    pub canopy_type: Option<String>,
}

/// Where the declaration governing an instance's requests comes from.
#[derive(Debug, Clone)]
enum Source {
    /// An instance of a pod the app declares, governed by whatever the app's
    /// current definition declares under this id when it calls.
    Declared(ResourceId),
    /// A dynamic instance an action, shell or gate check started, governed by
    /// the declarations the evaluation that started it gave, and named by the
    /// display name of its instance.
    Started(Declarations, String),
    /// A dynamic instance whose own declaration is not held in memory, as
    /// before an interrupted operation is replayed.
    Unheld,
}

/// The pod instance a recorded pod network was allocated to.
#[derive(Debug, Clone)]
struct Entry {
    app: AppName,
    /// The pod network's name, by which its record is read again.
    network: String,
    kind: ResourceKind,
    source: Source,
}

enum Table {
    NotBuilt,
    Failed {
        began: Instant,
        reason: String,
    },
    Built {
        began: Instant,
        entries: HashMap<Ipv6Net, Entry>,
    },
}

impl Table {
    fn began(&self) -> Option<Instant> {
        match self {
            Self::NotBuilt => None,
            Self::Failed { began, .. } | Self::Built { began, .. } => Some(*began),
        }
    }
}

/// The least time between the starts of two builds a lookup asks for, so
/// requests from callers the table does not know cannot keep the database
/// busy rebuilding it.
const LOOKUP_REBUILD_INTERVAL: Duration = Duration::from_secs(1);

const NOT_HELD: &str = "the pod was started by an evaluation whose identity token declaration \
                        is not held, as before an interrupted operation is replayed";

/// The caller table, over the runtime's records of pod networks and
/// instances, the apps' definitions and operations, and the live shell
/// sessions.
pub struct CallerTable {
    db: DbHandle,
    registry: Arc<RwLock<AppRegistry>>,
    shells: Arc<ShellRegistry>,
    node_prefix: Ipv6Net,
    table: RwLock<Table>,
    /// Held across a build, so concurrent lookups wait for one build rather
    /// than each starting another.
    building: tokio::sync::Mutex<()>,
    rebuild_interval: Duration,
}

impl CallerTable {
    pub fn new(
        db: DbHandle,
        registry: Arc<RwLock<AppRegistry>>,
        shells: Arc<ShellRegistry>,
        node_prefix: Ipv6Net,
    ) -> Self {
        Self {
            db,
            registry,
            shells,
            node_prefix,
            table: RwLock::new(Table::NotBuilt),
            building: tokio::sync::Mutex::new(()),
            rebuild_interval: LOOKUP_REBUILD_INTERVAL,
        }
    }

    #[cfg(test)]
    fn with_rebuild_interval(mut self, interval: Duration) -> Self {
        self.rebuild_interval = interval;
        self
    }

    /// Build the table again from the records as they stand.
    pub async fn rebuild(&self) {
        let _turn = self.building.lock().await;
        self.build_now();
    }

    /// Build the table again, unless a build began after `arrived`. A build
    /// that began less than the rebuild interval ago is waited out first,
    /// rather than answered from, so a caller the table does not know yet is
    /// not taken for one it never will.
    async fn rebuild_since(&self, arrived: Instant) {
        let _turn = self.building.lock().await;
        let began = self.table.read().began();
        if began.is_some_and(|b| b >= arrived) {
            return;
        }
        if let Some(began) = began {
            tokio::time::sleep_until((began + self.rebuild_interval).into()).await;
        }
        self.build_now();
    }

    /// A build that fails replaces the table whole, so no lookup is answered
    /// from one that may be missing what changed since.
    fn build_now(&self) {
        let began = Instant::now();
        let built = match self.build() {
            Ok(entries) => Table::Built { began, entries },
            Err(reason) => {
                tracing::warn!(
                    %reason,
                    "cannot build the metadata endpoint's caller table; requests from pods \
                     are refused as undetermined until it is built"
                );
                Table::Failed { began, reason }
            }
        };
        *self.table.write() = built;
    }

    /// Each recorded pod network's prefix, mapped to the instance it was
    /// allocated to. A network allocated to no instance of a registered app
    /// has no entry.
    // spec: META#callers
    // spec: META#governing-declaration
    fn build(&self) -> Result<HashMap<Ipv6Net, Entry>, String> {
        let apps: Vec<AppName> = self
            .registry
            .read()
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        let node_prefix = self.node_prefix;
        // The records are read before the operations held in memory: a
        // dynamic instance's network is allocated only once an operation
        // holds it, so one read here is one the operations still hold, or
        // one being torn down, whose record outlives its teardown.
        let (recorded, instances, dynamic) = self
            .db
            .call(move |db| -> rusqlite::Result<_> {
                let recorded = recorded_prefixes(db, &node_prefix)?;
                let mut instances = Vec::new();
                for app in &apps {
                    instances.extend(instances_for_app(db, app)?);
                }
                Ok((recorded, instances, list_dynamic_resources(db)?))
            })
            .map_err(|e| format!("cannot read the pod networks and the instances on them: {e}"))?;

        let mut on_network: HashMap<String, (AppName, ResourceKind, Source)> = HashMap::new();
        for instance in instances {
            let Some(name) = instance.name.clone().filter(|_| is_pod(instance.kind)) else {
                continue;
            };
            let id = ResourceId {
                kind: instance.kind,
                name: Arc::new(name),
            };
            on_network.insert(
                pod_network_name(&instance),
                (instance.app, instance.kind, Source::Declared(id)),
            );
        }
        for record in dynamic {
            let kind = match record.kind.as_str() {
                "Deployment" => ResourceKind::Deployment,
                "Job" => ResourceKind::Job,
                _ => continue,
            };
            on_network.insert(
                pod_network_name_of(&record.display_name),
                (record.app, kind, Source::Unheld),
            );
        }
        for entry in self.registry.read().iter() {
            held_dynamic_pods(entry, |instance, declarations| {
                let source = match declarations {
                    Some(declarations) => {
                        Source::Started(declarations, instance.display_name.clone())
                    }
                    None => Source::Unheld,
                };
                on_network.insert(
                    pod_network_name(instance),
                    (instance.app.clone(), instance.kind, source),
                );
            });
        }

        Ok(recorded
            .into_iter()
            .filter_map(|(network, prefix)| {
                let (app, kind, source) = on_network.remove(&network)?;
                Some((
                    prefix,
                    Entry {
                        app,
                        network,
                        kind,
                        source,
                    },
                ))
            })
            .collect())
    }

    /// The answer the table gives for `network`, or `None` where it cannot
    /// give one without being built again. Where `last`, it always gives one.
    fn answer(&self, network: &Ipv6Net, last: bool) -> Option<Lookup<Caller>> {
        let entry = match &*self.table.read() {
            Table::NotBuilt => {
                return last.then(|| {
                    Lookup::Undetermined("the caller table has not been built yet".to_owned())
                });
            }
            Table::Failed { reason, .. } => {
                return last.then(|| Lookup::Undetermined(reason.clone()));
            }
            Table::Built { entries, .. } => match entries.get(network) {
                Some(entry) => entry.clone(),
                None => return last.then_some(Lookup::Unknown),
            },
        };
        if matches!(entry.source, Source::Unheld) {
            return last.then(|| Lookup::Undetermined(NOT_HELD.to_owned()));
        }
        // A prefix whose network is no longer recorded at it may since have
        // been allocated to another instance.
        let (node_prefix, name, kind) = (self.node_prefix, entry.network.clone(), entry.kind);
        match self
            .db
            .call(move |db| recorded_prefix(db, &node_prefix, &name, kind))
        {
            Ok(Some(prefix)) if prefix == *network => Some(self.resolve(entry)),
            Ok(_) => last.then(|| {
                Lookup::Undetermined(
                    "the pod network passed to another pod while the caller was looked up"
                        .to_owned(),
                )
            }),
            Err(e) => Some(Lookup::Undetermined(format!(
                "cannot read the pod network record: {e}"
            ))),
        }
    }

    /// The caller an entry names, with what governs it now.
    // spec: META#governing-declaration
    fn resolve(&self, entry: Entry) -> Lookup<Caller> {
        let registry = self.registry.read();
        let Some(app) = registry.get(entry.app.as_str()) else {
            return Lookup::Unknown;
        };
        let def = app.app.def.load();
        let (pod, declarations) = match entry.source {
            // An instance of a pod the current definition no longer declares
            // declares nothing.
            Source::Declared(id) => {
                let declarations = def
                    .resources
                    .get(&id)
                    .and_then(pod_declarations)
                    .unwrap_or_default();
                let pod = PodKey {
                    kind: id.kind,
                    name: id.name.as_str().to_owned(),
                    anonymous: false,
                };
                (pod, declarations)
            }
            Source::Started(declarations, identity) => (
                PodKey {
                    kind: entry.kind,
                    name: identity,
                    anonymous: true,
                },
                declarations,
            ),
            Source::Unheld => unreachable!("an unheld declaration is answered as undetermined"),
        };
        Lookup::Found(Caller {
            app: Some(AppCaller {
                name: entry.app,
                pod,
                canopy_oidc: declarations.canopy_oidc,
                reports_checks: declarations.reports_checks,
                canopy_type: def.canopy_type.clone(),
            }),
        })
    }

    /// The caller a live shell session's job is.
    // spec: META#callers
    // spec: META#governing-declaration
    fn session_caller(&self, session: SessionCaller) -> Lookup<Caller> {
        match session {
            SessionCaller::Volume => Lookup::Found(Caller { app: None }),
            SessionCaller::Job {
                app,
                job_name,
                declarations,
            } => {
                let registry = self.registry.read();
                let Some(entry) = registry.get(app.as_str()) else {
                    return Lookup::Unknown;
                };
                let canopy_type = entry.app.def.load().canopy_type.clone();
                Lookup::Found(Caller {
                    app: Some(AppCaller {
                        name: app,
                        pod: PodKey {
                            kind: ResourceKind::Job,
                            name: job_name,
                            anonymous: true,
                        },
                        canopy_oidc: declarations.canopy_oidc,
                        reports_checks: declarations.reports_checks,
                        canopy_type,
                    }),
                })
            }
        }
    }
}

impl Callers for CallerTable {
    type Caller = Caller;

    // spec: META#callers
    async fn lookup(&self, source: Ipv6Addr) -> Lookup<Caller> {
        let network = pod_network_of(source);
        if let Some(session) = self.shells.caller_on(&network) {
            return self.session_caller(session);
        }
        let arrived = Instant::now();
        if let Some(answer) = self.answer(&network, false) {
            return answer;
        }
        self.rebuild_since(arrived).await;
        self.answer(&network, true)
            .expect("the last answer is always given")
    }
}

fn is_pod(kind: ResourceKind) -> bool {
    matches!(kind, ResourceKind::Deployment | ResourceKind::Job)
}

fn pod_of(resource: &Resource) -> Option<Arc<parking_lot::Mutex<PodDef>>> {
    match resource {
        Resource::Deployment(deployment) => Some(Arc::clone(&deployment.def.lock().pod)),
        Resource::Job(job) => Some(Arc::clone(&job.def.lock().pod)),
        _ => None,
    }
}

/// What a pod resource declares.
pub(crate) fn pod_declarations(resource: &Resource) -> Option<Declarations> {
    Some(pod_of(resource)?.lock().declarations())
}

/// Visit each anonymous pod instance the operations, shell sessions and gate
/// checks of `entry` hold, with the declarations the evaluation that started
/// it gave, or `None` where they are not held.
// spec: META#governing-declaration
pub(crate) fn held_dynamic_pods(
    entry: &AppEntry,
    mut visit: impl FnMut(&ResourceInstance, Option<Declarations>),
) {
    let slots = std::iter::once(Arc::clone(&entry.active_progress))
        .chain(entry.sessions.slots())
        .chain(entry.checks.slots());
    for slot in slots {
        let progress = slot.read();
        let Some(progress) = progress.as_ref() else {
            continue;
        };
        for (instance, definition) in &progress.dynamic_defs {
            if instance.is_declared() || !is_pod(instance.kind) {
                continue;
            }
            // The stand-in an instance is torn down with says nothing of
            // what that instance declared.
            let declarations = if progress.is_stand_in(instance) {
                None
            } else {
                pod_of(definition).map(|pod| pod.lock().declarations())
            };
            visit(instance, declarations);
        }
    }
}

#[cfg(test)]
mod tests;
