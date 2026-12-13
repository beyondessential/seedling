use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use parking_lot::{Mutex, RwLock};
use seedling_protocol::names::{AppName, GateName, ParamName};

use super::{AppEntry, AppPhase, AppRegistry, AppStatus};
use crate::{
    defs::resource::{Resource, ResourceId, ResourceKind},
    runtime::{
        barrier::oracle::{container_run_succeeded, derive_lifecycle_state, has_lifecycle},
        canopy::store::{self, AppApplications},
        db::{Db, DbHandle},
        faults, gates,
        history::{find_instances_for_group, query_observations_for, read_lifecycle},
        identity::ResourceInstance,
        lifecycle::LifecycleState,
        scaling,
        scheduler::{ActiveOperation, Scheduler},
        stopped::{self, StoppedSet},
    },
};

/// The operation the scheduler is running, taken once so that a status and
/// whatever is reported about its operation describe the same one.
pub fn active_operation(scheduler: &Mutex<Scheduler>) -> Option<ActiveOperation> {
    scheduler.lock().active().cloned()
}

/// The status of every registered app, sorted by name.
///
/// The registry is read only to take a snapshot, and released before every
/// app is read from the database in one pass.
///
/// A failed read fails the whole call: a status derived without what could
/// not be read would claim an app healthy that nobody checked.
pub fn all(
    registry: &RwLock<AppRegistry>,
    scheduler: &Mutex<Scheduler>,
    db: &DbHandle,
) -> rusqlite::Result<Vec<(AppName, AppStatus)>> {
    let (active, snapshots) = snapshot_all(registry, scheduler, |_| ());
    db.call(move |db| {
        snapshots
            .into_iter()
            .map(|(snapshot, ())| {
                // A status settled without the database rests on nothing it
                // could fail to read, and an app's status does not rest on its
                // Canopy applications.
                let status = match settled(&snapshot, active.as_ref()) {
                    Some(status) => status,
                    None => standing_in(db, &snapshot, active.as_ref(), None)?.status,
                };
                Ok((snapshot.name, status))
            })
            .collect()
    })
}

/// An app's status alongside what a listing reports of its standing.
pub struct Standing {
    pub status: AppStatus,
    pub has_stopped: bool,
    pub fault_count: i64,
    /// The status of each of the app's Canopy applications, or `None` for an
    /// app that does not rely on Canopy.
    pub applications: Option<ApplicationStatuses>,
}

/// The standing of every registered app, sorted by name, each with what
/// `extra` takes from its registry entry while the snapshot is taken.
///
/// Read in one pass, like [`all`], but a failed read fails the whole call: a
/// listing that defaulted it would report no faults and nothing stopped.
pub fn standings<T: Send + 'static>(
    registry: &RwLock<AppRegistry>,
    scheduler: &Mutex<Scheduler>,
    db: &DbHandle,
    extra: impl Fn(&AppEntry) -> T,
) -> rusqlite::Result<Vec<(AppName, Standing, T)>> {
    let (active, snapshots) = snapshot_all(registry, scheduler, extra);
    db.call(move |db| {
        let mut recorded: BTreeMap<String, AppApplications> = store::list_applications(db)?
            .into_iter()
            .map(|a| (a.app.clone(), a))
            .collect();
        snapshots
            .into_iter()
            .map(|(snapshot, extra)| {
                let applications = recorded.remove(snapshot.name.as_str());
                let standing = standing_in(db, &snapshot, active.as_ref(), applications)?;
                Ok((snapshot.name, standing, extra))
            })
            .collect()
    })
}

// spec: APPS#status-derivation
/// The standing of one app.
///
/// `active` is the scheduler's active operation, from [`active_operation`].
/// The phase resolves the states that outrank an operation; an operation the
/// scheduler is running for the app is the only thing that makes it
/// Operating, because the scheduler is what knows which action it is.
///
/// A failed read is an error, never a status: Running claims everything was
/// checked, and Degraded claims something was found wrong.
pub fn standing(
    entry: &AppEntry,
    active: Option<&ActiveOperation>,
    db: &DbHandle,
) -> rusqlite::Result<Standing> {
    let snapshot = Snapshot::of(entry);
    let active = active.cloned();
    db.call(move |db| {
        let applications = store::applications_of(db, snapshot.name.as_str())?;
        standing_in(db, &snapshot, active.as_ref(), applications)
    })
}

// spec: CNR#application-health
/// The status of each Canopy application of one app, as [`standing`] derives
/// them, or `None` for an app that does not rely on Canopy.
pub fn applications_of(
    entry: &AppEntry,
    active: Option<&ActiveOperation>,
    db: &DbHandle,
) -> rusqlite::Result<Option<ApplicationStatuses>> {
    let snapshot = Snapshot::of(entry);
    let active = active.cloned();
    db.call(move |db| {
        let Some(applications) = store::applications_of(db, snapshot.name.as_str())? else {
            return Ok(None);
        };
        Ok(standing_in(db, &snapshot, active.as_ref(), Some(applications))?.applications)
    })
}

/// One app's [`Standing`], with its status and its applications' derived from
/// the same reads of its faults, its stopped resources and its resources'
/// states.
fn standing_in(
    db: &Db,
    snapshot: &Snapshot,
    active: Option<&ActiveOperation>,
    applications: Option<AppApplications>,
) -> rusqlite::Result<Standing> {
    // Only an app of several applications divides its faults between them,
    // which takes each fault's resource rather than only what they come to.
    let records = match &applications {
        Some(a) if a.applications.len() > 1 => {
            Some(faults::list_active_faults(db, Some(&snapshot.name))?)
        }
        _ => None,
    };
    let faults = match &records {
        Some(records) => fault_standing(records),
        None => faults::fault_standing(db, &snapshot.name)?,
    };
    let stopped = stopped::load_stopped(db, &snapshot.name)?;
    let (status, applications) = match settled(snapshot, active) {
        Some(status) => {
            let applications = applications.map(|a| uniform(a, &status));
            (status, applications)
        }
        None => {
            let mut steady = Steady::new(db, snapshot, &stopped);
            let status = steady.status(0..snapshot.resources.len(), faults)?;
            // spec: CNR#application-health
            // An app of one application has that application's status as its
            // own.
            let applications = match (applications, &records) {
                (Some(a), Some(records)) => Some(steady.applications(a, records)?),
                (Some(a), None) => Some(uniform(a, &status)),
                (None, _) => None,
            };
            (status, applications)
        }
    };
    Ok(Standing {
        status,
        has_stopped: !stopped.is_empty(),
        fault_count: faults.active,
        applications,
    })
}

/// What `records`, active faults, come to for a status.
fn fault_standing<'f>(
    records: impl IntoIterator<Item = &'f faults::FaultRecord>,
) -> faults::FaultStanding {
    let mut standing = faults::FaultStanding {
        active: 0,
        withholding: false,
    };
    for fault in records {
        standing.active += 1;
        standing.withholding |= faults::withholds(&fault.kind, &fault.subject);
    }
    standing
}

/// What the rollup reads of one app from the registry, so that the database
/// work runs with the registry released.
struct Snapshot {
    name: AppName,
    phase: AppPhase,
    /// The parameter the app's latest evaluation awaits, where it awaits one.
    awaiting: Option<ParamName>,
    resources: Vec<Declared>,
    /// The definition, which says what each gate's hold covers.
    def: Arc<crate::defs::app::AppDef>,
}

impl Snapshot {
    fn of(entry: &AppEntry) -> Self {
        let phase = entry.phase.lock().clone();
        // Only an installed app's resources are judged.
        let resources = if matches!(phase, AppPhase::Installed) {
            declared(entry)
        } else {
            Vec::new()
        };
        Self {
            name: entry.name.clone(),
            phase,
            awaiting: entry
                .script_error
                .as_ref()
                .and_then(|(e, _)| e.awaited().cloned()),
            resources,
            def: entry.app.def.load_full(),
        }
    }
}

/// The status of each of an app's Canopy applications.
pub struct ApplicationStatuses {
    /// The app's applications as recorded.
    pub applications: AppApplications,
    /// Each application's status, by its type.
    pub statuses: BTreeMap<String, AppStatus>,
}

impl ApplicationStatuses {
    /// Each application's type, the result held for it, and its status, the
    /// app's own first and the rest in ascending order of type.
    ///
    /// An application with no status is left out rather than given one.
    pub fn each(&self) -> impl Iterator<Item = (&str, Option<&str>, &AppStatus)> {
        self.applications
            .applications
            .iter()
            .filter_map(|(application, held)| {
                let status = self.statuses.get(application)?;
                Some((application.as_str(), held.as_deref(), status))
            })
    }
}

/// Every one of `applications` at `status`, as when the phase or the
/// scheduler settles the app's status.
fn uniform(applications: AppApplications, status: &AppStatus) -> ApplicationStatuses {
    let statuses = applications
        .types()
        .map(|t| (t.to_owned(), status.clone()))
        .collect();
    ApplicationStatuses {
        applications,
        statuses,
    }
}

/// The scheduler's active operation and a snapshot of every registered app,
/// sorted by name, each with what `extra` takes from its entry.
fn snapshot_all<T>(
    registry: &RwLock<AppRegistry>,
    scheduler: &Mutex<Scheduler>,
    extra: impl Fn(&AppEntry) -> T,
) -> (Option<ActiveOperation>, Vec<(Snapshot, T)>) {
    // Taken before the registry: the scheduler lock is never held while
    // waiting on the registry.
    let active = active_operation(scheduler);
    let reg = registry.read();
    let snapshots = reg
        .names()
        .into_iter()
        .filter_map(|name| reg.get(name.as_str()))
        .map(|entry| (Snapshot::of(entry), extra(entry)))
        .collect();
    (active, snapshots)
}

/// The status the phase or the scheduler settles without the database, or
/// `None` for an installed app with no operation, whose status is its health.
fn settled(snapshot: &Snapshot, active: Option<&ActiveOperation>) -> Option<AppStatus> {
    if snapshot.phase == AppPhase::Uninstalling {
        return Some(AppStatus::Uninstalling);
    }
    // An operation outranks the app not being installed.
    if let Some(op) = active.filter(|a| a.app == snapshot.name) {
        return Some(AppStatus::Operating {
            operation: op.target.clone(),
        });
    }
    match snapshot.phase {
        // spec: APPS#status-derivation
        AppPhase::NotInstalled => Some(match &snapshot.awaiting {
            Some(param) => AppStatus::AwaitingParams {
                param: param.clone(),
            },
            None => AppStatus::NotInstalled,
        }),
        _ => None,
    }
}

/// What the status rollup reads of one declared resource.
#[derive(Clone)]
struct Declared {
    kind: ResourceKind,
    name: Arc<String>,
    /// A deployment's scale bounds; `None` for every other kind.
    scale_bounds: Option<(u16, u16)>,
}

fn declared(entry: &AppEntry) -> Vec<Declared> {
    let def = entry.app.def.load();
    // spec: APPS#status-derivation
    // The Job of a gate's check is always at its desired state.
    let check_jobs = crate::runtime::gates::check_jobs(&def);
    def.resources
        .iter()
        .filter(|(id, _)| has_lifecycle(id.kind))
        .filter(|(id, _)| !check_jobs.contains(id))
        .map(|(id, resource)| {
            let scale_bounds = match resource {
                Resource::Deployment(d) => {
                    let scale = &d.def.lock().scale;
                    Some((*scale.start(), *scale.end()))
                }
                _ => None,
            };
            Declared {
                kind: id.kind,
                name: Arc::clone(&id.name),
                scale_bounds,
            }
        })
        .collect()
}

/// The steady status of an installed app with no operation, over all or some
/// of its resources, reading what it rests on at most once however many
/// derivations it serves.
struct Steady<'a> {
    db: &'a Db,
    snapshot: &'a Snapshot,
    stopped: &'a StoppedSet,
    set_up: Option<bool>,
    held: Option<BTreeMap<ResourceId, BTreeSet<GateName>>>,
    /// Whether each of the snapshot's resources, by index, is at its desired
    /// state, once judged.
    judged: Vec<Option<bool>>,
}

impl<'a> Steady<'a> {
    fn new(db: &'a Db, snapshot: &'a Snapshot, stopped: &'a StoppedSet) -> Self {
        Self {
            db,
            snapshot,
            stopped,
            set_up: None,
            held: None,
            judged: vec![None; snapshot.resources.len()],
        }
    }

    /// Faulted, Degraded or Running, over the snapshot's resources at
    /// `resources` and the `faults` that concern them.
    ///
    /// Only a withholding fault faults the app: any other active fault, like a
    /// resource away from its desired state, only degrades it.
    fn status(
        &mut self,
        resources: impl IntoIterator<Item = usize>,
        faults: faults::FaultStanding,
    ) -> rusqlite::Result<AppStatus> {
        if faults.withholding {
            return Ok(AppStatus::Faulted);
        }
        // spec: APPS#status-derivation
        // An installed app is installing until every gate it declares has been
        // satisfied at once.
        if !self.is_set_up()? {
            return Ok(AppStatus::Installing);
        }
        if faults.active > 0 {
            return Ok(AppStatus::Degraded);
        }
        for index in resources {
            if !self.judge(index)? {
                return Ok(AppStatus::Degraded);
            }
        }
        Ok(AppStatus::Running)
    }

    // spec: CNR#application-health
    /// The status of each of `applications`, each derived over its own
    /// resources and the `records`, active faults, concerning them: those
    /// concerning one of its resources and, for the app's own application,
    /// those concerning anything else.
    fn applications(
        &mut self,
        applications: AppApplications,
        records: &[faults::FaultRecord],
    ) -> rusqlite::Result<ApplicationStatuses> {
        let snapshot = self.snapshot;
        let mut statuses = BTreeMap::new();
        for application in applications.types() {
            let resources = snapshot
                .resources
                .iter()
                .enumerate()
                .filter(|(_, d)| {
                    applications.application_of(d.kind.type_name(), &d.name) == application
                })
                .map(|(index, _)| index);
            let faults = fault_standing(records.iter().filter(|f| {
                applications.application_of(
                    f.resource_type.as_deref().unwrap_or_default(),
                    f.resource_name.as_deref().unwrap_or_default(),
                ) == application
            }));
            let status = self.status(resources, faults)?;
            statuses.insert(application.to_owned(), status);
        }
        Ok(ApplicationStatuses {
            applications,
            statuses,
        })
    }

    fn is_set_up(&mut self) -> rusqlite::Result<bool> {
        if let Some(set_up) = self.set_up {
            return Ok(set_up);
        }
        let set_up = gates::store::is_set_up(self.db, &self.snapshot.name)?;
        self.set_up = Some(set_up);
        Ok(set_up)
    }

    /// Whether the snapshot's resource at `index` is at its desired state.
    fn judge(&mut self, index: usize) -> rusqlite::Result<bool> {
        if let Some(judged) = self.judged[index] {
            return Ok(judged);
        }
        let (db, snapshot) = (self.db, self.snapshot);
        let app_name = &snapshot.name;
        let Declared {
            kind,
            name,
            scale_bounds,
        } = &snapshot.resources[index];
        // spec: RCN#gate-holds
        let held = match &self.held {
            Some(held) => held,
            None => {
                let holds = gates::store::load_holds(db, app_name)?;
                self.held
                    .insert(gates::held_resources(&snapshot.def, &holds))
            }
        };
        // spec: CTL#resource-stop
        // As the steady desired state has it: a stopped resource, or a
        // deployment scaled to zero, is meant to have nothing Ready.
        let is_held = held.keys().any(|id| id.kind == *kind && id.name == *name);
        let desired = if is_held || self.stopped.contains(&(*kind, name.as_str().to_owned())) {
            Desired::Unscheduled
        } else if let Some((low, high)) = scale_bounds {
            if scaling::effective_scale(db, app_name, name, *low, *high)? > 0 {
                Desired::Ready
            } else {
                Desired::Unscheduled
            }
        } else if *kind == ResourceKind::Job {
            Desired::Run
        } else {
            Desired::Ready
        };
        let instances = find_instances_for_group(db, app_name, *kind, Some(name))?;
        let judged = at_desired_state(db, &instances, desired)?;
        self.judged[index] = Some(judged);
        Ok(judged)
    }
}

/// Where a resource's desired state puts its instances.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Desired {
    Ready,
    Unscheduled,
    /// A Job, which runs once: Ready while it runs, then done once its run
    /// has succeeded.
    Run,
}

/// Whether a resource's instances are where its desired state puts them.
fn at_desired_state(
    db: &Db,
    instances: &[ResourceInstance],
    desired: Desired,
) -> rusqlite::Result<bool> {
    let mut reached = false;
    let histories = query_observations_for(db, instances)?;
    for inst in instances {
        // Every instance asked for has an entry, empty when it has no history.
        let obs = histories
            .get(&inst.id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let state = if inst.kind == ResourceKind::ExternalVolume {
            read_lifecycle(db, inst)?.0
        } else {
            derive_lifecycle_state(inst, obs)
        };
        match (desired, state) {
            (Desired::Ready | Desired::Run, LifecycleState::Ready) => reached = true,
            // A Job that has run rests here, removed or not.
            (Desired::Run, LifecycleState::Terminated | LifecycleState::Unscheduled) => {
                match container_run_succeeded(obs) {
                    Some(true) => reached = true,
                    Some(false) => return Ok(false),
                    None => {}
                }
            }
            // Instances being torn down are on their way to Unscheduled, which
            // is where a stopped resource belongs and where a replaced
            // instance is going, so they do not drag the app to Degraded.
            (
                _,
                LifecycleState::Unscheduled
                | LifecycleState::Terminating
                | LifecycleState::Terminated,
            ) => {}
            _ => return Ok(false),
        }
    }
    Ok(reached || desired == Desired::Unscheduled)
}
