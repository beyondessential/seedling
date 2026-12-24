use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;

use crate::defs::resource::ResourceKind;
use crate::runtime::history::WorldObservation;
use crate::runtime::{LifecycleState, ResourceInstance};

/// An instance's lifecycle state could not be derived, because its
/// observation history could not be read. Not an empty history, and not any
/// state.
// spec: LCY#derivation
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Undetermined;

pub trait WorldStateOracle: Send + Sync {
    /// The instance's lifecycle state, or [`Undetermined`] while it cannot be
    /// read. A barrier is not decided on an undetermined instance.
    fn lifecycle_state(&self, resource: &ResourceInstance) -> Result<LifecycleState, Undetermined>;

    /// The lifecycle state the instance's own run has reached, or
    /// [`Undetermined`] while it cannot be read: what a barrier on a `Started`
    /// waits on. See [`derive_run_state`].
    // spec: RT#barriers
    fn run_state(&self, resource: &ResourceInstance) -> Result<LifecycleState, Undetermined> {
        self.lifecycle_state(resource)
    }

    /// Returns true if a TLS certificate has been observed valid for the given
    /// ingress resource. Used by `rt.warm_certs(...).ready()` to wait on cert
    /// validity without coupling to the standard ingress `Ready` lifecycle
    /// (which also requires routing).
    // spec: OBS#ingresses
    fn cert_valid_for(&self, resource: &ResourceInstance) -> bool {
        let _ = resource;
        false
    }

    /// Returns true if a container image matching `reference` is currently
    /// present in local storage. Used by `rt.warm_images(...).ready()`.
    // spec: IMG#image-warming
    fn image_present(&self, reference: &str) -> bool {
        let _ = reference;
        false
    }

    /// Returns `Some(true)` when the resource has terminated successfully,
    /// `Some(false)` when it has terminated unsuccessfully, and `None` when
    /// the resource has not yet terminated or when success is not meaningful
    /// for this resource kind.
    ///
    /// For container-backed resources (Deployment, Job), success means the
    /// last `container_exited` observation recorded `exit_code == 0`. For
    /// Service/Ingress/Volume, termination is always success (the resource
    /// has no process exit code to inspect).
    // spec: RT#termination
    fn termination_success(&self, resource: &ResourceInstance) -> Option<bool> {
        let _ = resource;
        None
    }
}

/// A simple in-memory oracle for tests.
///
/// Keyed by `(ResourceKind, Option<name>)` so that test code setting state via
/// a helper `dep("web")` and runtime code querying a freshly-created instance
/// of the same resource (with a different UUID) still match correctly.
pub struct TestWorldOracle {
    states: Mutex<HashMap<(ResourceKind, Option<String>), LifecycleState>>,
    valid_certs: Mutex<std::collections::HashSet<(ResourceKind, Option<String>)>>,
    exit_codes: Mutex<HashMap<(ResourceKind, Option<String>), i32>>,
    present_images: Mutex<std::collections::HashSet<String>>,
}

impl TestWorldOracle {
    pub fn new() -> Self {
        Self {
            states: Mutex::new(HashMap::new()),
            valid_certs: Mutex::new(std::collections::HashSet::new()),
            exit_codes: Mutex::new(HashMap::new()),
            present_images: Mutex::new(std::collections::HashSet::new()),
        }
    }

    /// Mark `reference` as present locally for `image_present` queries.
    pub fn set_image_present(&self, reference: impl Into<String>) {
        self.present_images.lock().insert(reference.into());
    }

    pub fn set(&self, resource: ResourceInstance, state: LifecycleState) {
        self.states
            .lock()
            .insert((resource.kind, resource.name), state);
    }

    /// Mark the given ingress as having a valid cert for `cert_valid_for`.
    pub fn set_cert_valid(&self, resource: ResourceInstance) {
        self.valid_certs
            .lock()
            .insert((resource.kind, resource.name));
    }

    /// Record an exit code for a container-backed resource. Used by
    /// `termination_success()` to report success/failure.
    pub fn set_exit_code(&self, resource: ResourceInstance, exit_code: i32) {
        self.exit_codes
            .lock()
            .insert((resource.kind, resource.name), exit_code);
    }
}

impl Default for TestWorldOracle {
    fn default() -> Self {
        Self::new()
    }
}

impl WorldStateOracle for TestWorldOracle {
    fn lifecycle_state(&self, resource: &ResourceInstance) -> Result<LifecycleState, Undetermined> {
        Ok(self
            .states
            .lock()
            .get(&(resource.kind, resource.name.clone()))
            .copied()
            .unwrap_or(LifecycleState::Pending))
    }

    fn cert_valid_for(&self, resource: &ResourceInstance) -> bool {
        self.valid_certs
            .lock()
            .contains(&(resource.kind, resource.name.clone()))
    }

    fn image_present(&self, reference: &str) -> bool {
        self.present_images.lock().contains(reference)
    }

    // spec: RT#termination
    fn termination_success(&self, resource: &ResourceInstance) -> Option<bool> {
        match resource.kind {
            ResourceKind::Deployment | ResourceKind::Job => self
                .exit_codes
                .lock()
                .get(&(resource.kind, resource.name.clone()))
                .map(|&code| code == 0),
            ResourceKind::Service
            | ResourceKind::Ingress
            | ResourceKind::Volume
            | ResourceKind::ExternalVolume => {
                // Non-container resources: termination itself is success.
                // Only claim success once the resource is actually terminated.
                if matches!(
                    self.lifecycle_state(resource),
                    Ok(LifecycleState::Terminated | LifecycleState::Unscheduled)
                ) {
                    Some(true)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// DbWorldOracle
// ---------------------------------------------------------------------------

pub struct DbWorldOracle {
    db: crate::runtime::db::DbHandle,
}

impl DbWorldOracle {
    pub fn new(db: crate::runtime::db::DbHandle) -> Self {
        Self { db }
    }
}

impl WorldStateOracle for DbWorldOracle {
    fn lifecycle_state(&self, resource: &ResourceInstance) -> Result<LifecycleState, Undetermined> {
        let resource = resource.clone();
        self.db.call(
            move |db| match crate::runtime::history::read_lifecycle(db, &resource) {
                Ok((state, _)) => Ok(state),
                Err(e) => {
                    tracing::warn!(
                        instance = %resource.display_name,
                        "cannot read what a lifecycle state derives from; it is undetermined: {e}"
                    );
                    Err(Undetermined)
                }
            },
        )
    }

    // spec: RT#barriers
    fn run_state(&self, resource: &ResourceInstance) -> Result<LifecycleState, Undetermined> {
        if !matches!(resource.kind, ResourceKind::Deployment | ResourceKind::Job) {
            return self.lifecycle_state(resource);
        }
        let resource = resource.clone();
        self.db.call(
            move |db| match crate::runtime::history::query_observations(db, &resource) {
                Ok(observations) => Ok(derive_run_state(&resource, &observations)),
                Err(e) => {
                    tracing::warn!(
                        instance = %resource.display_name,
                        "cannot read what an instance's run has reached; it is undetermined: {e}"
                    );
                    Err(Undetermined)
                }
            },
        )
    }

    // spec: IMG#image-warming
    fn image_present(&self, reference: &str) -> bool {
        let reference = reference.to_owned();
        self.db.call(move |db| {
            crate::runtime::images::reference_present(db, &reference).unwrap_or(false)
        })
    }

    fn cert_valid_for(&self, resource: &ResourceInstance) -> bool {
        if resource.kind != ResourceKind::Ingress {
            return false;
        }
        let resource = resource.clone();
        self.db.call(move |db| {
            let observations = match crate::runtime::history::query_observations(db, &resource) {
                Ok(obs) => obs,
                Err(_) => return false,
            };
            // spec: OBS#ingresses
            // The latest observation of whether a usable certificate is served
            // decides: a certificate that has since expired or been revoked is
            // no longer one.
            let mut valid = false;
            for obs in &observations {
                match obs.obs_kind.as_str() {
                    "cert_valid" => valid = true,
                    "cert_not_valid" => valid = false,
                    _ => {}
                }
            }
            valid
        })
    }

    // spec: RT#termination
    fn termination_success(&self, resource: &ResourceInstance) -> Option<bool> {
        let kind = resource.kind;
        let resource_clone = resource.clone();
        match kind {
            ResourceKind::Deployment | ResourceKind::Job => self.db.call(move |db| {
                let observations =
                    crate::runtime::history::query_observations(db, &resource_clone).ok()?;
                container_run_succeeded(&observations)
            }),
            ResourceKind::Service
            | ResourceKind::Ingress
            | ResourceKind::Volume
            | ResourceKind::ExternalVolume => {
                // Non-container resources: once terminated, treat as success.
                let resource_for_state = resource.clone();
                let state = self.db.call(move |db| {
                    crate::runtime::history::read_lifecycle(db, &resource_for_state)
                        .map(|(state, _)| state)
                        .ok()
                });
                match state {
                    Some(LifecycleState::Terminated | LifecycleState::Unscheduled) => Some(true),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Lifecycle derivation — shared helper
// ---------------------------------------------------------------------------

/// Walk `observations` in order, advancing state via `obs_to_state`.
///
/// Returns the final `LifecycleState` and the `recorded_at` timestamp (ms) of
/// the observation that caused the last state transition, or `None` if no
/// transition ever occurred (i.e. state stayed `Pending`).
/// Begin a new cycle from `Pending` when an instance at the end of one, in
/// `Terminated` or `Unscheduled`, is observed being set up or running again:
/// an observation that would take it to `Scheduled`, `Running` or `Ready`.
///
/// Any other observation leaves the ended cycle where it is. A unit observed
/// inactive after its container was removed, or a stop recorded after the
/// removal it caused was observed, is not the instance coming back, and
/// starting a new cycle on it left a torn-down instance `Pending` for good.
// spec: LCY#transitions
fn start_new_cycle(
    state: &mut LifecycleState,
    transition_ms: &mut Option<i64>,
    next: LifecycleState,
) {
    let ended = matches!(
        state,
        LifecycleState::Terminated | LifecycleState::Unscheduled
    );
    let setting_up = !next.has_reached(LifecycleState::Terminating);
    if ended && setting_up {
        *state = LifecycleState::Pending;
        *transition_ms = None;
    }
}

fn drive_observations(
    observations: &[WorldObservation],
    obs_to_state: impl Fn(&str) -> Option<LifecycleState>,
) -> (LifecycleState, Option<i64>) {
    drive_observations_with(observations, obs_to_state, |_| None)
}

/// As [`drive_observations`], for a kind of resource whose state can also go
/// back: `regression` names, for an observation kind, the state it takes a
/// resource out of and the one it returns it to.
fn drive_observations_with(
    observations: &[WorldObservation],
    obs_to_state: impl Fn(&str) -> Option<LifecycleState>,
    regression: impl Fn(&str) -> Option<(LifecycleState, LifecycleState)>,
) -> (LifecycleState, Option<i64>) {
    let mut state = LifecycleState::Pending;
    let mut transition_ms: Option<i64> = None;

    for obs in observations {
        if let Some((from, to)) = regression(&obs.obs_kind)
            && state == from
        {
            state = to;
            transition_ms = Some(obs.recorded_at);
            continue;
        }
        let Some(next) = obs_to_state(&obs.obs_kind) else {
            continue;
        };

        start_new_cycle(&mut state, &mut transition_ms, next);

        // Already at or past this state — idempotent, skip.
        if state.has_reached(next) {
            continue;
        }

        // Advance if the transition is valid; skip anomalous observations.
        if state.can_transition_to(next) {
            state = next;
            transition_ms = Some(obs.recorded_at);
        }
    }

    (state, transition_ms)
}

// ---------------------------------------------------------------------------
// Lifecycle derivation — public API
// ---------------------------------------------------------------------------

/// Where a container's latest run begins in `observations`: the later of the
/// last start the runtime recorded and the last observation of the container
/// running, or its first observed exit where neither is on record. `None`
/// where the instance has not run.
// spec: LCY#runs
fn run_start(observations: &[WorldObservation]) -> Option<usize> {
    observations
        .iter()
        .rposition(|obs| matches!(obs.obs_kind.as_str(), "start_issued" | "container_running"))
        .or_else(|| {
            observations
                .iter()
                .position(|obs| obs.obs_kind == "container_exited")
        })
}

/// The lifecycle state a Deployment or Job instance's own run has reached.
///
/// This is its lifecycle state, except that one which has not run is
/// `Pending` rather than ended: the removal on record for an instance whose
/// start is still held, or is being made, is the absence that start answers.
// spec: LCY#runs
pub fn derive_run_state(
    resource: &ResourceInstance,
    observations: &[WorldObservation],
) -> LifecycleState {
    let state = derive_lifecycle_state(resource, observations);
    if state.has_reached(LifecycleState::Terminated) && run_start(observations).is_none() {
        return LifecycleState::Pending;
    }
    state
}

/// How a container's latest run ended: `Some(true)` when it succeeded,
/// `Some(false)` when it failed, and `None` while it has not ended or has not
/// begun.
// spec: RT#termination
// spec: LCY#runs
pub fn container_run_succeeded(observations: &[WorldObservation]) -> Option<bool> {
    // Find the terminal marker for the current run: the most
    // recent container_exited or container_removed. Only what was
    // recorded from the latest run's start counts — an earlier failed run
    // followed by a successful retry must report success, and the absence
    // observed before a start is not that start's run ending.
    let tail = &observations[run_start(observations)?..];

    // Primary signal: if we captured container_exited with a
    // known exit code, trust it.
    if let Some(exit) = tail.iter().rev().find(|o| o.obs_kind == "container_exited") {
        let code = exit
            .payload
            .get("exit_code")
            .and_then(|v| v.as_i64())
            .unwrap_or(-1);
        if code >= 0 {
            return Some(code == 0);
        }
        // exit_code = -1 means podman couldn't tell us. Fall
        // through to the unit-level signal.
    }

    // Secondary signal: if systemd observed the unit as failed,
    // the container process crashed/OOMed/got signalled, even
    // if --rm cleaned it up before we could inspect.
    if tail.iter().any(|o| o.obs_kind == "unit_failed") {
        return Some(false);
    }

    // Fallback: the exit status was never captured, as for a job removed
    // before it could be inspected. The run succeeded only if the supervisor
    // reported it so once it ended; until it reports either way the outcome
    // is not known.
    // spec: LINUX#exit-status
    let ended = tail.iter().rposition(|o| {
        matches!(
            o.obs_kind.as_str(),
            "container_exited" | "container_removed"
        )
    })?;
    tail[ended..]
        .iter()
        .any(|o| o.obs_kind == "unit_inactive")
        .then_some(true)
}

/// Whether instances of `kind` have a lifecycle state derived from what is
/// observed of them. Every other kind reads as `Pending` forever.
pub fn has_lifecycle(kind: ResourceKind) -> bool {
    match kind {
        ResourceKind::Deployment
        | ResourceKind::Job
        | ResourceKind::Service
        | ResourceKind::Ingress
        | ResourceKind::Volume
        | ResourceKind::ExternalVolume => true,
        // An external service is provided from outside the runtime, which
        // never observes it.
        // An external service is provided from outside the runtime, and a
        // Postgres database lives on a cluster, so neither is observed here.
        ResourceKind::ExternalService
        | ResourceKind::PostgresDatabase
        | ResourceKind::Parameter
        | ResourceKind::Action => false,
    }
}

// spec: LCY#derivation
/// Derive the current lifecycle state for a resource from its observation history.
///
/// Observations must be provided in chronological order (ascending `recorded_at`).
/// This is a pure function with no DB access; callers fetch the observations and
/// pass them in.
pub fn derive_lifecycle_state(
    resource: &ResourceInstance,
    observations: &[WorldObservation],
) -> LifecycleState {
    derive_lifecycle_with_ms(resource, observations).0
}

/// Like [`derive_lifecycle_state`], but also returns the time of the last state
/// transition. Returns `None` for the time if the resource is still `Pending`
/// (no transitions have occurred). Used for deadline and backoff calculations.
pub fn derive_state_with_transition_time(
    resource: &ResourceInstance,
    observations: &[WorldObservation],
) -> (LifecycleState, Option<SystemTime>) {
    let (state, ms) = derive_lifecycle_with_ms(resource, observations);
    let time = ms.map(|ms| UNIX_EPOCH + Duration::from_millis(ms as u64));
    (state, time)
}

fn derive_lifecycle_with_ms(
    resource: &ResourceInstance,
    observations: &[WorldObservation],
) -> (LifecycleState, Option<i64>) {
    match resource.kind {
        ResourceKind::Deployment | ResourceKind::Job => derive_container_lifecycle(observations),
        ResourceKind::Service => derive_service_lifecycle(observations),
        ResourceKind::Ingress => derive_ingress_lifecycle(observations),
        // spec: LCY#volumes
        ResourceKind::Volume => derive_volume_lifecycle(observations),
        // An external volume's state is read from the desired state, not
        // derived from observations.
        // spec: LCY#external-volumes
        _ => (LifecycleState::Pending, None),
    }
}

// ---------------------------------------------------------------------------
// Per-kind derivation functions
// ---------------------------------------------------------------------------

/// What has been observed of an instance since it was started, while nothing
/// has been observed of the container that start sets up.
#[derive(Default)]
struct ComingUp {
    container_missing: bool,
    unit_ended: bool,
}

// spec: LCY#containers
fn derive_container_lifecycle(observations: &[WorldObservation]) -> (LifecycleState, Option<i64>) {
    let mut state = LifecycleState::Pending;
    let mut transition_ms: Option<i64> = None;
    // spec: LCY#runs
    // What has been seen since a start of which no container has been seen
    // yet. The container is missing until the supervisor has set it up, so
    // the run is over only once the supervisor has ended it as well.
    let mut coming_up: Option<ComingUp> = None;

    for obs in observations {
        let mut obs_kind = obs.obs_kind.as_str();
        match obs_kind {
            "start_issued" => coming_up = Some(ComingUp::default()),
            "container_created" | "container_running" | "container_exited" => coming_up = None,
            _ => {}
        }
        if let Some(seen) = &mut coming_up {
            match obs_kind {
                "container_removed" => seen.container_missing = true,
                "unit_inactive" | "unit_failed" | "unit_start_limit_hit" => seen.unit_ended = true,
                _ => {}
            }
            if seen.container_missing && seen.unit_ended {
                coming_up = None;
                obs_kind = "container_removed";
            } else if obs_kind == "container_removed" {
                continue;
            }
        }

        // spec: LCY#containers
        // Health demotion: Ready containers observed as unhealthy drop back to
        // Running, and only to Running — other states are unaffected.
        if obs_kind == "health_check_fail" {
            if state == LifecycleState::Ready {
                state = LifecycleState::Running;
                transition_ms = Some(obs.recorded_at);
            }
            continue;
        }

        let next = match obs_kind {
            // spec: LCY#containers
            // The runtime has started the instance and the host has accepted
            // it, so the unit exists even though nothing has been observed of
            // its container yet.
            "start_issued" => LifecycleState::Scheduled,
            "container_created" | "image_pull_started" => LifecycleState::Scheduled,
            "container_running" => LifecycleState::Running,
            "health_check_pass" => LifecycleState::Ready,
            "stop_sent" => LifecycleState::Terminating,
            "container_exited" => LifecycleState::Terminated,
            "container_removed" => LifecycleState::Unscheduled,
            _ => continue,
        };
        start_new_cycle(&mut state, &mut transition_ms, next);

        if state.has_reached(next) {
            continue;
        }
        if state.can_transition_to(next) {
            state = next;
            transition_ms = Some(obs.recorded_at);
        }
    }

    (state, transition_ms)
}

// spec: LCY#services
fn derive_service_lifecycle(observations: &[WorldObservation]) -> (LifecycleState, Option<i64>) {
    drive_observations_with(
        observations,
        |kind| match kind {
            "network_created" => Some(LifecycleState::Scheduled),
            "backend_healthy" => Some(LifecycleState::Ready),
            "stop_sent" => Some(LifecycleState::Terminating),
            "network_removed" => Some(LifecycleState::Terminated),
            "network_cleaned_up" => Some(LifecycleState::Unscheduled),
            _ => None,
        },
        // A pool that has emptied takes a Ready service back to Scheduled.
        |kind| match kind {
            "backend_lost" => Some((LifecycleState::Ready, LifecycleState::Scheduled)),
            _ => None,
        },
    )
}

// spec: LCY#ingresses
fn derive_ingress_lifecycle(observations: &[WorldObservation]) -> (LifecycleState, Option<i64>) {
    drive_observations(observations, |kind| match kind {
        "ingress_configured" => Some(LifecycleState::Scheduled),
        "ingress_ready" => Some(LifecycleState::Ready),
        "stop_sent" => Some(LifecycleState::Terminating),
        "ingress_removed" => Some(LifecycleState::Terminated),
        "ingress_cleaned_up" => Some(LifecycleState::Unscheduled),
        _ => None,
    })
}

// spec: LCY#volumes
fn derive_volume_lifecycle(observations: &[WorldObservation]) -> (LifecycleState, Option<i64>) {
    drive_observations(observations, |kind| match kind {
        "volume_created" => Some(LifecycleState::Scheduled),
        "volume_ready" => Some(LifecycleState::Ready),
        "stop_sent" => Some(LifecycleState::Terminating),
        "volume_removed" => Some(LifecycleState::Terminated),
        "volume_cleaned_up" => Some(LifecycleState::Unscheduled),
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
