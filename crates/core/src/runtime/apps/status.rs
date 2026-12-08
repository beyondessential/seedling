use std::{collections::BTreeMap, sync::Arc};

use parking_lot::{Mutex, RwLock};
use seedling_protocol::names::AppName;

use super::{AppEntry, AppPhase, AppRegistry, AppStatus};
use crate::{
    defs::resource::{Resource, ResourceKind},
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
                let status = status_in(db, &snapshot, active.as_ref())?;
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

/// One app's [`Standing`], with its status and its applications' derived from
/// the same reads of its faults and stopped resources.
fn standing_in(
    db: &Db,
    snapshot: &Snapshot,
    active: Option<&ActiveOperation>,
    applications: Option<AppApplications>,
) -> rusqlite::Result<Standing> {
    let faults = faults::fault_standing(db, &snapshot.name)?;
    let fault_count = faults.active;
    let stopped = stopped::load_stopped(db, &snapshot.name)?;
    let (status, applications) = match settled(snapshot, active) {
        Some(status) => {
            let applications = applications.map(|a| uniform(a, &status));
            (status, applications)
        }
        None => {
            let status = steady(db, snapshot, faults, &stopped)?;
            // spec: CNR#application-health
            let applications = applications
                .map(|a| steady_applications(db, snapshot, a, &stopped, || Ok(status.clone())))
                .transpose()?;
            (status, applications)
        }
    };
    Ok(Standing {
        status,
        has_stopped: !stopped.is_empty(),
        fault_count,
        applications,
    })
}

// spec: APPS#status-derivation
/// The status of one app.
///
/// `active` is the scheduler's active operation, from [`active_operation`].
/// The phase resolves the states that outrank an operation; an operation the
/// scheduler is running for the app is the only thing that makes it
/// Operating, because the scheduler is what knows which action it is.
///
/// A failed read is an error, never a status: Running claims everything was
/// checked, and Degraded claims something was found wrong.
pub fn of(
    entry: &AppEntry,
    active: Option<&ActiveOperation>,
    db: &DbHandle,
) -> rusqlite::Result<AppStatus> {
    let snapshot = Snapshot::of(entry);
    let active = active.cloned();
    db.call(move |db| status_in(db, &snapshot, active.as_ref()))
}

/// What the rollup reads of one app from the registry, so that the database
/// work runs with the registry released.
struct Snapshot {
    name: AppName,
    phase: AppPhase,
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
            resources,
            def: entry.app.def.load_full(),
        }
    }
}

/// The status of each of an app's Canopy applications.
pub struct ApplicationStatuses {
    /// The app's applications as recorded.
    pub applications: AppApplications,
    /// Each application's type and status, the app's own first.
    pub statuses: Vec<(String, AppStatus)>,
}

// spec: CNR#application-health
/// The status of each Canopy application of one app, or `None` for an app
/// that does not rely on Canopy.
///
/// `active` is the scheduler's active operation, as for [`of`], and a failed
/// read is an error, never a status.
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
        let statuses = match settled(&snapshot, active.as_ref()) {
            Some(status) => uniform(applications, &status),
            None => {
                let stopped = stopped::load_stopped(db, &snapshot.name)?;
                steady_applications(db, &snapshot, applications, &stopped, || {
                    let faults = faults::fault_standing(db, &snapshot.name)?;
                    steady(db, &snapshot, faults, &stopped)
                })?
            }
        };
        Ok(Some(statuses))
    })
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

// spec: CNR#application-health
/// The status of each of `applications` for an installed app with no
/// operation, whose stopped resources are `stopped`.
///
/// An application's status is the [app status](of) derived over its own
/// resources and faults alone: the faults concerning one of its resources
/// and, for the app's own application, those concerning anything else. An
/// app of the one application has that application's status as its own,
/// which `own` gives.
fn steady_applications(
    db: &Db,
    snapshot: &Snapshot,
    applications: AppApplications,
    stopped: &StoppedSet,
    own: impl FnOnce() -> rusqlite::Result<AppStatus>,
) -> rusqlite::Result<ApplicationStatuses> {
    if applications.applications.len() == 1 {
        return Ok(uniform(applications, &own()?));
    }
    let active_faults = faults::list_active_faults(db, Some(&snapshot.name))?;
    let mut statuses = Vec::with_capacity(applications.applications.len());
    for application in applications.types() {
        let resources: Vec<Declared> = snapshot
            .resources
            .iter()
            .filter(|d| applications.application_of(d.kind.type_name(), &d.name) == application)
            .cloned()
            .collect();
        let mut standing = faults::FaultStanding {
            active: 0,
            withholding: false,
        };
        for fault in active_faults.iter().filter(|f| {
            applications.application_of(
                f.resource_type.as_deref().unwrap_or_default(),
                f.resource_name.as_deref().unwrap_or_default(),
            ) == application
        }) {
            standing.active += 1;
            standing.withholding |= faults::withholds(&fault.kind, &fault.subject);
        }
        let status = steady_over(db, snapshot, &resources, standing, stopped)?;
        statuses.push((application.to_owned(), status));
    }
    Ok(ApplicationStatuses {
        applications,
        statuses,
    })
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
        AppPhase::NotInstalled => Some(AppStatus::NotInstalled),
        _ => None,
    }
}

fn status_in(
    db: &Db,
    snapshot: &Snapshot,
    active: Option<&ActiveOperation>,
) -> rusqlite::Result<AppStatus> {
    if let Some(status) = settled(snapshot, active) {
        return Ok(status);
    }
    let faults = faults::fault_standing(db, &snapshot.name)?;
    let stopped = stopped::load_stopped(db, &snapshot.name)?;
    steady(db, snapshot, faults, &stopped)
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

/// Faulted, Degraded or Running, for an installed app with no operation.
///
/// Only a withholding fault faults the app: any other active fault, like a
/// resource away from its desired state, only degrades it.
fn steady(
    db: &Db,
    snapshot: &Snapshot,
    faults: faults::FaultStanding,
    stopped: &StoppedSet,
) -> rusqlite::Result<AppStatus> {
    steady_over(db, snapshot, &snapshot.resources, faults, stopped)
}

/// [`steady`] over `resources`, which are all or some of the app's, and the
/// `faults` that concern them.
fn steady_over(
    db: &Db,
    snapshot: &Snapshot,
    resources: &[Declared],
    faults: faults::FaultStanding,
    stopped: &StoppedSet,
) -> rusqlite::Result<AppStatus> {
    if faults.withholding {
        return Ok(AppStatus::Faulted);
    }
    // spec: APPS#status-derivation
    // An installed app is installing until every gate it declares has been
    // satisfied at once.
    if !gates::store::is_set_up(db, &snapshot.name)? {
        return Ok(AppStatus::Installing);
    }
    if faults.active > 0 {
        return Ok(AppStatus::Degraded);
    }
    let app_name = &snapshot.name;
    // spec: RCN#gate-holds
    let held = gates::held_resources(&snapshot.def, &gates::store::load_holds(db, app_name)?);
    for Declared {
        kind,
        name,
        scale_bounds,
    } in resources
    {
        // spec: CTL#resource-stop
        // As the steady desired state has it: a stopped resource, or a
        // deployment scaled to zero, is meant to have nothing Ready.
        let is_held = held.keys().any(|id| id.kind == *kind && id.name == *name);
        let desired = if is_held || stopped.contains(&(*kind, name.as_str().to_owned())) {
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
        if !at_desired_state(db, &instances, desired)? {
            return Ok(AppStatus::Degraded);
        }
    }
    Ok(AppStatus::Running)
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
