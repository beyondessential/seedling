use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use futures_util::stream::{self, StreamExt};
use serde_json::json;
use tracing::{debug, error};

use crate::{
    defs::{app::AppDef, enums::OnUpdate, gate::GateKeyDigests, resource::Resource},
    runtime::{
        autonomous_ops,
        db::DbHandle,
        desired::{DesiredResource, DesiredState, undeclared_pod},
        gates::GateView,
        identity::{InstanceId, ResourceInstance},
        lifecycle::LifecycleState,
        priority::AppPriority,
        secrets::{Cipher, Error as SecretsError},
    },
    system::{System, actuator::Actuator, observer::Observer, types::ObservationFact},
};

use super::RunningPod;

/// How many instances of one app a tick observes, or actuates, at once.
///
/// Each takes connections to the container runtime, so an app with thousands
/// of instances recorded, as an app that runs many Jobs has, would otherwise
/// open them all together and use up the process's file descriptors, which
/// every other part of the runtime then fails for.
// spec: RCN#reconciliation-loop
const CONCURRENT_INSTANCES: usize = 16;

#[derive(Default)]
pub(super) struct PodActuationUpdate {
    pub running: Vec<RunningPod>,
    pub observations: Vec<(ResourceInstance, &'static str, serde_json::Value)>,
    /// Instances whose image pull failed this tick, with the image reference.
    pub image_pull_failures: Vec<(ResourceInstance, String)>,
    /// Instances whose image pull succeeded this tick (or was already present).
    pub image_pull_successes: Vec<(ResourceInstance, String)>,
    /// Instances whose backing unit was observed in a failed state while desired active.
    pub unit_failures: Vec<ResourceInstance>,
    /// Instances whose backing unit was observed active/activating (clears prior failures).
    pub unit_healthy: Vec<ResourceInstance>,
    /// Instances whose unit was observed failed, whatever their desired
    /// state. Each is discarded once its failure is recorded.
    // spec: LINUX#supervised-units
    pub failed_units: Vec<ResourceInstance>,
    /// Instances whose backing unit reached `failed/start-limit-hit` —
    /// systemd has given up restarting and the runtime treats this as a
    /// hard fault rather than auto-recovering. The rate-derived crash loops
    /// are added to this list by the restart bookkeeping step.
    // spec: AUTO#restart-pacing
    pub crash_loops: Vec<CrashLoop>,
    /// The supervisor's restart counter as observed this tick, per instance.
    /// Reconciled against the stored baseline to derive restart records.
    // spec: AUTO#restart-record
    pub restart_counters: Vec<(ResourceInstance, RestartCounter)>,
    /// Instances whose declared healthcheck was observed as failing this tick.
    pub health_check_failures: Vec<ResourceInstance>,
    /// Instances whose healthcheck was observed as passing this tick.
    pub health_check_passes: Vec<ResourceInstance>,
    /// Instances whose container was observed removed this tick, so they are
    /// unscheduled and can no longer be unhealthy.
    pub unscheduled: Vec<ResourceInstance>,
    /// Instances whose registry lookup failed during start.
    pub registry_failures: Vec<ResourceInstance>,
    /// Instances blocked from starting because a required external volume has no mapping.
    pub external_volume_failures: Vec<(ResourceInstance, String)>,
    /// Instances blocked from starting because a Postgres database they mount
    /// is not mapped.
    // spec: PGDB#mounting
    pub postgres_database_failures: Vec<(ResourceInstance, String)>,
    /// Instances refused because a volume they mount cannot be ID-mapped, with
    /// why.
    // spec: ACTU#volume-mounts
    pub volume_not_mappable_failures: Vec<(ResourceInstance, String)>,
    /// Instances whose start failed for reasons other than image pull or registry.
    pub start_failures: Vec<(ResourceInstance, String)>,
    /// Instances whose stop failed.
    pub stop_failures: Vec<(ResourceInstance, String)>,
    /// Instances whose observation failed.
    pub observe_failures: Vec<(ResourceInstance, String)>,
    /// Deployment names with an active rolling update (stale instances still
    /// being drained). The reconciler uses this to bump effective scale +1.
    pub rolling_deployments: HashSet<String>,
    /// Instances successfully started this tick; their written_obs entries must
    /// be cleared so the new lifecycle observations can be recorded.
    pub started_instances: Vec<ResourceInstance>,
    /// The part of `started_instances` that replaced a run which ended in
    /// failure.
    // spec: AUTO#recovery-restart
    pub recovery_starts: Vec<ResourceInstance>,
    /// Instances observed successfully this tick.
    // spec: OBS#failed-observation
    pub observed: Vec<ResourceInstance>,
    // spec: AUTO#job-completion
    /// Job instances detected as complete this tick, for the reconciler's
    /// completed-jobs set.
    pub completed_job_instances: Vec<InstanceId>,
}

/// Why an instance is considered to be crash-looping.
// spec: FLT#workload-faults
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CrashLoopCause {
    /// The recorded restart rate reached the configured threshold. The
    /// primary trigger: it catches flapping the supervisor's own start limit
    /// never notices.
    // spec: AUTO#crash-loop-detection
    RestartRate { count: i64, window_secs: i64 },
    /// systemd refused to restart the unit any further. Secondary: it fires
    /// even when the rate has not reached the threshold.
    // spec: AUTO#restart-pacing
    StartLimitHit,
}

#[derive(Debug, Clone)]
pub(super) struct CrashLoop {
    pub instance: ResourceInstance,
    pub cause: CrashLoopCause,
}

/// The supervisor's restart counter for an instance's unit, as read this tick.
// spec: AUTO#restart-record
#[derive(Debug, Clone, Copy)]
pub(super) struct RestartCounter {
    pub count: u32,
    pub exit: Option<crate::system::types::UnitExit>,
}

#[derive(Default)]
struct PodInstanceResult {
    running: Option<RunningPod>,
    observations: Vec<(ResourceInstance, &'static str, serde_json::Value)>,
    image_pull_failure: Option<(ResourceInstance, String)>,
    image_pull_success: Option<(ResourceInstance, String)>,
    unit_failure: Option<ResourceInstance>,
    unit_healthy: Option<ResourceInstance>,
    // spec: LINUX#supervised-units
    failed_unit: Option<ResourceInstance>,
    // spec: AUTO#restart-pacing
    crash_loop: Option<CrashLoop>,
    // spec: AUTO#restart-record
    restart_counter: Option<(ResourceInstance, RestartCounter)>,
    health_check_failure: Option<ResourceInstance>,
    health_check_pass: Option<ResourceInstance>,
    unscheduled: Option<ResourceInstance>,
    registry_failure: Option<ResourceInstance>,
    external_volume_failure: Option<(ResourceInstance, String)>,
    postgres_database_failure: Option<(ResourceInstance, String)>,
    volume_not_mappable_failure: Option<(ResourceInstance, String)>,
    start_failure: Option<(ResourceInstance, String)>,
    stop_failure: Option<(ResourceInstance, String)>,
    observe_failure: Option<(ResourceInstance, String)>,
    started_instance: Option<ResourceInstance>,
    // spec: AUTO#recovery-restart
    replaced_failed_run: bool,
    observed: Option<ResourceInstance>,
    // spec: AUTO#job-completion
    completed_job: Option<InstanceId>,
}

/// The digests of the keys of the gates of each definition an app's desired
/// state resolves its workloads against.
#[derive(Debug, Default)]
pub(super) struct GateKeys {
    current: GateKeyDigests,
    placed: Vec<(Arc<AppDef>, GateKeyDigests)>,
}

impl GateKeys {
    /// Digest the gate keys of `current`, the app's current definition, and of
    /// each operation definition `desired` resolves a resource against.
    pub(super) fn of(
        current: &AppDef,
        desired: &DesiredState,
        cipher: &Cipher,
    ) -> Result<Self, SecretsError> {
        let mut placed: Vec<(Arc<AppDef>, GateKeyDigests)> = Vec::new();
        for def in desired
            .resources
            .iter()
            .filter_map(|dr| dr.declared_by.as_ref())
        {
            if !placed.iter().any(|(known, _)| Arc::ptr_eq(known, def)) {
                placed.push((Arc::clone(def), GateKeyDigests::of(def, cipher)?));
            }
        }
        Ok(Self {
            current: GateKeyDigests::of(current, cipher)?,
            placed,
        })
    }

    /// The digests of the gates of the definition `dr` was resolved against,
    /// or `None` for a definition these digests were not taken for.
    // spec: OPS#changes-to-an-app
    fn of_resource(&self, dr: &DesiredResource) -> Option<&GateKeyDigests> {
        match &dr.declared_by {
            None => Some(&self.current),
            Some(def) => self
                .placed
                .iter()
                .find(|(known, _)| Arc::ptr_eq(known, def))
                .map(|(_, digests)| digests),
        }
    }

    #[cfg(test)]
    pub(super) fn current(&self) -> &GateKeyDigests {
        &self.current
    }
}

/// Per-instance observation collected before any actuation decisions are made.
struct ObservedInstance<'a> {
    dr: &'a DesiredResource,
    /// The digests of the keys of the gates of the definition `dr` was
    /// resolved against, which its spec hash carries.
    // spec: UPD#spec-hash
    gate_keys: &'a GateKeyDigests,
    is_running: bool,
    spec_stale: bool,
    unit_failed: bool,
    unit_active: bool,
    /// The supervisor is bringing the unit up: its first start, or the pause
    /// before an automatic restart. Not a broken unit, and not ours to touch.
    // spec: AUTO#restart-pacing
    unit_activating: bool,
    // spec: AUTO#restart-pacing
    unit_start_limit_hit: bool,
    container_exists: bool,
    /// Container has exited but not yet been removed (ContainerExited fact present).
    has_exited: bool,
    /// No container was found (ContainerMissing fact present): the instance is
    /// unscheduled.
    container_missing: bool,
    /// The pod's dedicated podman network is present. A network can outlive its
    /// container (e.g. when `podman --rm` removes the container but the network
    /// was left behind), so the Unscheduled stop path must key on this instead
    /// of on container existence alone.
    network_exists: bool,
    /// Podman reported the container's declared healthcheck as failing this tick.
    observed_unhealthy: bool,
    /// Podman reported the container as healthy (or running without a declared
    /// healthcheck) this tick.
    observed_healthy: bool,
    result: PodInstanceResult,
}

/// The outcome of trying to observe one instance this tick.
///
/// The observation used to be reported as an `ObservedInstance` with every
/// flag false, which is byte-for-byte what "confirmed absent" looks like — so
/// a single failed podman or systemd probe read as "the container is gone".
/// `actuate_one_pod` then ran its Job terminal-detection predicate
/// (`!container_exists && !is_running && previously_ran`), stopped the Job and
/// recorded it in `completed_jobs`, from which `job-terminal.defense`
/// guarantees it is killed again if it ever reappears. One transient hiccup
/// permanently destroyed an in-flight batch workload.
///
/// Splitting the two makes that coercion unrepresentable: `actuate_one_pod`
/// takes an `ObservedInstance`, so the compiler forces every caller to route
/// `Failed` somewhere explicit. Note that *absence* stays inside `Observed` —
/// a `ContainerMissing` from a successful query is a real observation and must
/// keep driving teardown and job-terminal detection.
// spec: OBS#failed-observation
enum PodObservation<'a> {
    /// Every probe succeeded; the flags are evidence.
    Observed(Box<ObservedInstance<'a>>),
    /// At least one probe failed. Nothing is known about this instance this
    /// tick — which is not the same as knowing it is gone.
    Failed {
        dr: &'a DesiredResource,
        result: Box<PodInstanceResult>,
    },
}

// spec: OBS#containers
async fn observe_one_pod<'a>(
    observer: &Observer,
    actuator: &Actuator,
    driver: &Arc<System>,
    gate_keys: &'a GateKeys,
    recorded_ranges: &Result<HashMap<String, u32>, String>,
    dr: &'a DesiredResource,
) -> PodObservation<'a> {
    let mut result = PodInstanceResult {
        running: None,
        observations: Vec::new(),
        image_pull_failure: None,
        image_pull_success: None,
        unit_failure: None,
        unit_healthy: None,
        failed_unit: None,
        crash_loop: None,
        restart_counter: None,
        health_check_failure: None,
        health_check_pass: None,
        unscheduled: None,
        registry_failure: None,
        external_volume_failure: None,
        postgres_database_failure: None,
        volume_not_mappable_failure: None,
        start_failure: None,
        stop_failure: None,
        observe_failure: None,
        started_instance: None,
        replaced_failed_run: false,
        observed: None,
        completed_job: None,
    };

    let Some(gate_keys) = gate_keys.of_resource(dr) else {
        error!(
            instance = %dr.instance.display_name,
            "pods: the gate keys of the definition the instance was placed by were not digested, skipping instance"
        );
        result.observe_failure = Some((
            dr.instance.clone(),
            "the gate keys of the definition the instance was placed by were not digested"
                .to_owned(),
        ));
        return PodObservation::Failed {
            dr,
            result: Box::new(result),
        };
    };

    let facts = match observer.observe(&dr.instance, &dr.definition).await {
        Ok(f) => f,
        Err(e) => {
            error!(
                instance = %dr.instance.display_name,
                error = %e,
                "pods: observe failed, skipping instance"
            );
            result.observe_failure = Some((dr.instance.clone(), e.to_string()));
            // The per-instance observation is atomic: all three probes or
            // nothing. Reporting the ones that did succeed would resurrect
            // the bug in a subtler form — `container_exists: false` because
            // the inspect failed, while the network probe succeeded.
            return PodObservation::Failed {
                dr,
                result: Box::new(result),
            };
        }
    };

    let is_running = facts
        .iter()
        .any(|(f, _)| matches!(f, ObservationFact::ContainerRunning { .. }));

    // spec: UPD#stale-instances
    let desired_spec_hash = if is_running {
        match actuator.desired_spec_hash(&dr.instance, &dr.definition, gate_keys) {
            Ok(hash) => hash,
            Err(e) => {
                error!(
                    instance = %dr.instance.display_name,
                    error = %e,
                    "pods: cannot work out the desired spec hash, skipping instance"
                );
                result.observe_failure = Some((dr.instance.clone(), e.to_string()));
                return PodObservation::Failed {
                    dr,
                    result: Box::new(result),
                };
            }
        }
    } else {
        None
    };

    // spec: ACTU#user-namespaces
    let recorded_id_range = if is_running {
        match recorded_ranges {
            Ok(ranges) => ranges.get(&dr.instance.display_name).copied(),
            Err(e) => {
                error!(
                    instance = %dr.instance.display_name,
                    error = %e,
                    "pods: cannot read the recorded ID range, skipping instance"
                );
                result.observe_failure = Some((
                    dr.instance.clone(),
                    format!("cannot read the ID range record: {e}"),
                ));
                return PodObservation::Failed {
                    dr,
                    result: Box::new(result),
                };
            }
        }
    } else {
        None
    };

    // spec: UPD#stale-instances
    let observed_spec_hash = facts.iter().find_map(|(f, _)| {
        if let ObservationFact::ContainerSpecHash(h) = f {
            Some(h.clone())
        } else {
            None
        }
    });
    // spec: ACTU#user-namespaces
    let observed_id_range = facts.iter().find_map(|(f, _)| {
        if let ObservationFact::ContainerIdRange(base) = f {
            Some(*base)
        } else {
            None
        }
    });
    let spec_stale = spec_stale(
        observed_spec_hash.as_deref(),
        desired_spec_hash.as_deref(),
        observed_id_range,
        recorded_id_range,
        matches!(dr.definition, Resource::Job(_)),
    );

    result.observed = Some(dr.instance.clone());
    for (fact, _ts) in &facts {
        for (kind, payload) in fact.to_obs_kinds() {
            result
                .observations
                .push((dr.instance.clone(), kind, payload));
        }
    }

    let unit_failed = facts
        .iter()
        .any(|(f, _)| matches!(f, ObservationFact::UnitFailed));
    let unit_active = facts
        .iter()
        .any(|(f, _)| matches!(f, ObservationFact::UnitActive));
    // spec: AUTO#restart-pacing
    let unit_activating = facts
        .iter()
        .any(|(f, _)| matches!(f, ObservationFact::UnitActivating));
    // spec: AUTO#restart-pacing
    let unit_start_limit_hit = facts
        .iter()
        .any(|(f, _)| matches!(f, ObservationFact::UnitStartLimitHit));
    // spec: LINUX#supervised-units
    if unit_failed || unit_start_limit_hit {
        result.failed_unit = Some(dr.instance.clone());
    }
    // spec: FLT#workload-faults
    // `ContainerUnhealthy` is only ever emitted when podman's own healthcheck
    // state machine reports `Unhealthy`, i.e. after the container's configured
    // `retries` and grace window have been exhausted. Podman owns the grace
    // logic, so by the time we see this fact we are past the threshold.
    let observed_unhealthy = facts
        .iter()
        .any(|(f, _)| matches!(f, ObservationFact::ContainerUnhealthy));
    let observed_healthy = facts
        .iter()
        .any(|(f, _)| matches!(f, ObservationFact::ContainerHealthy));
    let container_exists = facts.iter().any(|(f, _)| {
        matches!(
            f,
            ObservationFact::ContainerCreated
                | ObservationFact::ContainerRunning { .. }
                | ObservationFact::ContainerExited { .. }
                // spec: OBS#failed-observation — a draining container
                // is present. It still holds its volumes and its network.
                | ObservationFact::ContainerPresentIndeterminate
        )
    });
    let container_missing = facts
        .iter()
        .any(|(f, _)| matches!(f, ObservationFact::ContainerMissing));
    let has_exited = facts
        .iter()
        .any(|(f, _)| matches!(f, ObservationFact::ContainerExited { .. }));
    let network_exists = facts
        .iter()
        .any(|(f, _)| matches!(f, ObservationFact::NetworkPresent));
    // spec: AUTO#restart-record
    result.restart_counter = facts.iter().find_map(|(f, _)| {
        if let ObservationFact::UnitRestartCounter { count, exit } = f {
            Some((
                dr.instance.clone(),
                RestartCounter {
                    count: *count,
                    exit: *exit,
                },
            ))
        } else {
            None
        }
    });

    // Collect running pods from the pre-actuation observation.
    //
    // A container started during this tick will not yet have a SLAAC
    // address assigned and will therefore appear in service routes only
    // on the next tick. This one-tick lag is intentional and idempotent.
    if is_running {
        match driver.container.inspect(&dr.instance.display_name).await {
            Ok(Some(state)) => {
                if let Some(pod_ip) = state.pod_addr {
                    // A pod running without a recorded network is not routable:
                    // its prefix is not one the runtime can vouch for.
                    if let Some(pod_prefix) = actuator.recorded_pod_prefix(&dr.instance) {
                        // spec: LCY#routing-pool
                        // observed_unhealthy + observed_healthy are derived above
                        // from this tick's facts. A pod that's running but in
                        // start-period (no health fact yet) is reported as
                        // not-healthy here so the routing layer can keep it out of
                        // the pool until podman confirms.
                        result.running = Some(RunningPod {
                            instance: dr.instance.clone(),
                            pod_prefix,
                            pod_ip,
                            resource: dr.definition.clone(),
                            observed_healthy: observed_healthy && !observed_unhealthy,
                            stopped_services: Default::default(),
                        });
                    } else {
                        tracing::warn!(
                            instance = %dr.instance.display_name,
                            "a running pod has no recorded pod network; leaving it out of routing"
                        );
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                error!(
                    instance = %dr.instance.display_name,
                    error = %e,
                    "pods: inspect failed while collecting running pod, skipping"
                );
            }
        }
    }

    PodObservation::Observed(Box::new(ObservedInstance {
        dr,
        gate_keys,
        is_running,
        spec_stale,
        unit_failed,
        unit_active,
        unit_activating,
        unit_start_limit_hit,
        container_exists,
        has_exited,
        container_missing,
        network_exists,
        observed_unhealthy,
        observed_healthy,
        result,
    }))
}

// spec: ACTU#deployment-and-job-instances
// spec: FLT#filing-and-clearing
// spec: FLT#workload-faults
// spec: AUTO#job-completion
#[expect(
    clippy::too_many_arguments,
    reason = "per-instance actuation reads the same shared tick state as the phase"
)]
async fn actuate_one_pod(
    actuator: &Actuator,
    db: &DbHandle,
    app_priority: AppPriority,
    mut obs: ObservedInstance<'_>,
    inhibit_stop: bool,
    hold_start: bool,
    wait_for_targets: bool,
    written_obs: &HashSet<(InstanceId, &'static str)>,
    started_jobs: &HashSet<InstanceId>,
    completed_jobs: &HashSet<InstanceId>,
    crash_looped: &HashSet<InstanceId>,
    may_start: bool,
) -> Option<PodInstanceResult> {
    let dr = obs.dr;
    let result = &mut obs.result;

    // spec: AUTO#job-completion
    // Jobs that have completed naturally are not restarted. Three detection paths:
    // 1. Primary: container was previously seen running (written_obs) but is now
    //    gone — works even when Podman's --rm removes it instantly on exit.
    // 2. Started-but-never-observed-running: the reconciler asked systemd to
    //    start the unit on a prior tick (started_jobs) but the container has
    //    since gone away. This covers jobs that complete faster than the
    //    observer's poll interval, where no container_running observation is
    //    ever recorded.
    // 3. Defense in depth: if this instance ID was recorded as completed in a
    //    prior tick (completed_jobs), kill any container that somehow restarted.
    if matches!(dr.definition, Resource::Job(_)) && dr.desired == LifecycleState::Ready {
        let previously_ran = written_obs.contains(&(dr.instance.id, "container_running"))
            || started_jobs.contains(&dr.instance.id);
        let already_completed = completed_jobs.contains(&dr.instance.id);
        // spec: JOB#deadline
        let past_deadline = obs.is_running && job_deadline_passed(db, &dr.instance, &dr.definition);
        let is_done = job_is_done(
            &JobStanding {
                has_exited: obs.has_exited,
                container_exists: obs.container_exists,
                is_running: obs.is_running,
                unit_activating: obs.unit_activating,
                previously_ran,
            },
            already_completed,
            past_deadline,
        );
        if is_done {
            // Always call stop: even when the container is already gone (--rm)
            // and the unit is merely Inactive, the pod network must be removed.
            // stop_pod_instance tolerates missing containers; the network
            // removal is the critical side-effect here.
            let rule = if past_deadline {
                "Job instance ran past its deadline; JOB#deadline requires it be stopped"
            } else if obs.has_exited {
                "Job container exited; AUTO#job-completion requires no restart, only cleanup"
            } else if previously_ran {
                "Job container previously ran and is now gone; AUTO#job-completion requires cleanup of pod network"
            } else {
                "Job instance previously recorded as completed but found running; AUTO#job-completion requires stop"
            };
            let op_kind = if past_deadline {
                "job_deadline_stop"
            } else if already_completed {
                "job_terminal_defense"
            } else {
                "job_terminal_stop"
            };
            let Some(op) = autonomous_ops::record(db, &dr.instance, op_kind, rule) else {
                return Some(obs.result);
            };
            let outcome = match actuator.stop(&dr.instance, &dr.definition).await {
                Ok(()) => autonomous_ops::OK.to_owned(),
                Err(e) => {
                    error!(
                        instance = %dr.instance.display_name,
                        error = %e,
                        "pods: stop completed job failed"
                    );
                    let msg = e.to_string();
                    result.stop_failure = Some((dr.instance.clone(), msg.clone()));
                    format!("error: {msg}")
                }
            };
            op.complete(&outcome);
            result.completed_job = Some(dr.instance.id);
            return Some(obs.result);
        }
    }

    // Track unit health for fault filing/clearing.
    // A unit that is "active" in systemd but whose container is not
    // running (e.g. exited inside a restarting unit) is not healthy —
    // it is stuck in a crash loop managed by systemd's restart logic.
    if dr.desired == LifecycleState::Ready {
        if obs.is_running && (!obs.spec_stale || inhibit_stop) {
            // Running and either current-spec or kept alive by rolling strategy.
            result.unit_healthy = Some(dr.instance.clone());
            // spec: FLT#workload-faults
            // A running container means its image is
            // present on the node. Report the image as successfully pulled so
            // the faults reconciler can clear any stale image_pull_failed
            // fault for the same reference — including ones filed against a
            // different instance that happened to notice the pull failure.
            if let Some(img) = image_ref_for_instance(&dr.definition) {
                result.image_pull_success = Some((dr.instance.clone(), img));
            }
        } else if obs.unit_start_limit_hit {
            // spec: AUTO#restart-pacing
            // spec: LINUX#restart-pacing
            // Surface as a hard fault separate from the routine
            // container_start_failed signal: the operator needs to know
            // that systemd has stopped trying.
            result.crash_loop = Some(CrashLoop {
                instance: dr.instance.clone(),
                cause: CrashLoopCause::StartLimitHit,
            });
        } else if obs.unit_failed || (obs.unit_active && !obs.is_running) {
            // spec: AUTO#restart-pacing
            // `unit_active` is now `active` alone. A unit still activating —
            // starting, or paused between automatic restarts — is between
            // attempts rather than faulty, so it files nothing: the fault for
            // a container that keeps failing is the crash loop, raised from
            // the recorded restart rate or from the start limit.
            result.unit_failure = Some(dr.instance.clone());
        }
    }

    // spec: AUTO#restart-pacing
    // Once systemd has hit the start limit, do not auto-recover a Ready
    // instance. Tearing the unit down and starting a fresh transient unit
    // would just walk the same crash loop again on the operator's behalf,
    // hiding the underlying problem and consuming resources. The crash_loop
    // fault sticks around until the operator clears it (e.g. by fixing
    // config and reinstalling).
    //
    // Skip the auto-recovery path but allow the desired=Unscheduled branch
    // below to run so a stuck unit can still be torn down on uninstall /
    // resource removal.
    // spec: FLT#workload-faults
    // The same suppression applies to a crash loop derived from the recorded
    // restart rate: an instance under an active crash_loop fault is not
    // auto-restarted, whichever trigger filed the fault.
    if (obs.unit_start_limit_hit || crash_looped.contains(&dr.instance.id))
        && dr.desired == LifecycleState::Ready
    {
        // spec: AUTO#restart-pacing
        // The supervisor's own restarts are prevented too: a unit it is
        // bringing back up after a failure, or one whose container is gone
        // while the unit stays up, is stopped so no restart is pending.
        let restart_pending = !obs.is_running && (obs.unit_activating || obs.unit_active);
        if restart_pending {
            let rule = "instance has an active crash_loop fault and the supervisor would restart it; \
                        AUTO#restart-pacing requires every automatic restart be prevented";
            let Some(op) =
                autonomous_ops::record(db, &dr.instance, "stop_crash_looping_unit", rule)
            else {
                return Some(obs.result);
            };
            let outcome = match actuator.stop(&dr.instance, &dr.definition).await {
                Ok(()) => autonomous_ops::OK.to_owned(),
                Err(e) => {
                    error!(
                        instance = %dr.instance.display_name,
                        error = %e,
                        "pods: stopping a crash-looping unit failed"
                    );
                    let msg = e.to_string();
                    result.stop_failure = Some((dr.instance.clone(), msg.clone()));
                    format!("error: {msg}")
                }
            };
            op.complete(&outcome);
        }
        return Some(obs.result);
    }

    // spec: FLT#workload-faults
    // Separate from unit health: the unit can be active with the container
    // running but the declared healthcheck failing. File/clear the
    // health_check_failed fault independently from container_start_failed.
    if obs.observed_unhealthy {
        result.health_check_failure = Some(dr.instance.clone());
    } else if obs.observed_healthy {
        result.health_check_pass = Some(dr.instance.clone());
    } else if obs.container_missing {
        result.unscheduled = Some(dr.instance.clone());
    }

    // spec: AUTO#restarts
    // When an instance in the desired state is not running (or is running a
    // stale spec), the reconciler starts a replacement. Combined with the
    // per-unit on_exit policy (applied by the actuator via `map_on_exit`),
    // this covers both intra-unit systemd restarts and reconciler-driven
    // recreations once a container reaches Terminated.
    match dr.desired {
        LifecycleState::Ready if !obs.is_running || obs.spec_stale => {
            if obs.spec_stale && inhibit_stop {
                // Rolling strategy decided to keep this stale instance alive.
                return Some(obs.result);
            }

            // spec: AUTO#restart-pacing
            // The supervisor is bringing this unit up — its first start, or
            // the pause before an automatic restart. Both are its window, not
            // ours: tearing the unit down and starting a fresh transient one
            // resets the start-limit accounting, so a container that keeps
            // crashing never reaches the limit and never escalates to a
            // crash_loop fault. Starting it ourselves would just race the
            // supervisor. A stale spec is the exception — replacing the unit
            // is the whole point, and the supervisor cannot see the AppDef.
            if obs.unit_activating && !obs.spec_stale {
                // spec: INFRA#pod-networks
                // The supervisor restarts the unit onto the pod network it
                // was started on, so one that has gone is created again
                // rather than left to fail every restart.
                if !obs.network_exists {
                    let rule = "supervisor is restarting the unit but its pod network is missing; \
                                INFRA#pod-networks requires the network be created again";
                    let Some(op) =
                        autonomous_ops::record(db, &dr.instance, "restore_pod_network", rule)
                    else {
                        return Some(obs.result);
                    };
                    let outcome = match actuator.restore_pod_network(&dr.instance).await {
                        Ok(_) => autonomous_ops::OK.to_owned(),
                        Err(e) => {
                            error!(
                                instance = %dr.instance.display_name,
                                error = %e,
                                "pods: creating a missing pod network again failed"
                            );
                            let msg = e.to_string();
                            result.start_failure = Some((dr.instance.clone(), msg.clone()));
                            format!("error: {msg}")
                        }
                    };
                    op.complete(&outcome);
                }
                return Some(obs.result);
            }

            // spec: FLT#workload-faults
            // If the unit is in a broken state (failed, or active but the
            // container is not running), or the running container has a
            // stale spec, tear it down so the next tick can start a fresh
            // unit with the current AppDef config.
            // spec: UPD#jobs
            // A stale Job takes no part in a rolling or replace update: once
            // it has stopped it starts again in the same pass, as a Job that
            // finished a tick ago would otherwise read as completed.
            let restart_at_once = obs.spec_stale && matches!(dr.definition, Resource::Job(_));
            if obs.unit_failed || obs.unit_active || obs.spec_stale {
                result.running = None;
                let rule = if obs.spec_stale {
                    "Running container's spec is stale; tearing down for restart with current AppDef"
                } else if obs.unit_failed {
                    "systemd unit observed in failed state while desired=Ready; tearing down for restart"
                } else {
                    "systemd unit active but container not running; tearing down for restart"
                };
                let Some(op) = autonomous_ops::record(db, &dr.instance, "stop_broken_unit", rule)
                else {
                    return Some(obs.result);
                };
                let outcome = match actuator.stop(&dr.instance, &dr.definition).await {
                    Ok(()) => autonomous_ops::OK.to_owned(),
                    Err(e) => {
                        error!(
                            instance = %dr.instance.display_name,
                            error = %e,
                            "pods: stop broken unit failed"
                        );
                        let msg = e.to_string();
                        result.stop_failure = Some((dr.instance.clone(), msg.clone()));
                        format!("error: {msg}")
                    }
                };
                op.complete(&outcome);
                if !restart_at_once || result.stop_failure.is_some() {
                    return Some(obs.result);
                }
            }

            // spec: GATE#start-order
            // A workload waiting on a target that is not ready starts no
            // instance, whether it has none or is replacing a stale one.
            if wait_for_targets {
                tracing::debug!(
                    instance = %dr.instance.display_name,
                    "pods: holding a start until the workload's targets are ready"
                );
                return Some(obs.result);
            }

            // spec: UPD#replace-updates
            // A replace update starts no replacement until every stale
            // instance has fully stopped.
            if hold_start {
                tracing::debug!(
                    instance = %dr.instance.display_name,
                    "pods: holding a start until the stale instances have stopped"
                );
                return Some(obs.result);
            }

            let image_ref = image_ref_for_instance(&dr.definition);
            // spec: AUTO#restarts
            // spec: AUTO#scale
            let rule = "instance in desired state but not running; AUTO#restarts / AUTO#scale requires (re)start";
            // spec: HIST#autonomous-operations
            // Repeated starts of one instance are spaced, so one that exits
            // as soon as it starts is not restarted at full speed.
            if !restart_at_once {
                match autonomous_ops::back_off(db, &dr.instance, autonomous_ops::START) {
                    Ok(None) => {}
                    Ok(Some(wait)) => {
                        tracing::debug!(
                            instance = %dr.instance.display_name,
                            wait_secs = wait.as_secs(),
                            "pods: backing off a repeated start"
                        );
                        return Some(obs.result);
                    }
                    // spec: RCN#reconciliation-loop
                    // Whether to back off cannot be decided, so the start is
                    // not performed this iteration.
                    Err(e) => {
                        error!(
                            instance = %dr.instance.display_name,
                            "pods: the autonomous operations log cannot be read, so the start waits: {e}"
                        );
                        return Some(obs.result);
                    }
                }
            }
            // spec: DNS#resolver-lifecycle
            // No workload is started while the resolver is not healthy; what
            // is already running, and every stop, carry on.
            if !may_start {
                return Some(obs.result);
            }
            // spec: AUTO#recovery-restart
            // spec: LCY#derivation
            // Whether the start replaces a failed run is read before it is
            // made: a history that cannot be read leaves the instance
            // undetermined, and nothing is done to it this iteration.
            let prior_run_failed = match db_run_failed(db, &dr.instance) {
                Ok(failed) => failed,
                Err(e) => {
                    error!(
                        instance = %dr.instance.display_name,
                        "pods: the instance's history cannot be read, so it is not started: {e}"
                    );
                    return Some(obs.result);
                }
            };
            let Some(op) = autonomous_ops::record(db, &dr.instance, autonomous_ops::START, rule)
            else {
                return Some(obs.result);
            };
            let outcome = match actuator
                .start(&dr.instance, &dr.definition, app_priority, obs.gate_keys)
                .await
            {
                Ok(Some(_)) | Ok(None) => {
                    if let Some(img) = image_ref {
                        result.image_pull_success = Some((dr.instance.clone(), img));
                    }
                    result.started_instance = Some(dr.instance.clone());
                    // spec: OBS#recording
                    // spec: LCY#runs
                    // The run this start begins. It goes in after the facts
                    // this iteration observed of the instance, which are the
                    // host before the start: an instance observed absent and
                    // then started has not run and gone.
                    result
                        .observations
                        .push((dr.instance.clone(), "start_issued", json!({})));
                    // spec: AUTO#recovery-restart
                    // A start that replaces a run which ended in failure
                    // brings the instance back after it exited unexpectedly,
                    // whoever performs it. The unit's failure may not be
                    // recorded yet, so this tick's observation counts too.
                    result.replaced_failed_run = obs.unit_failed || prior_run_failed;
                    autonomous_ops::OK.to_owned()
                }
                Err(crate::system::actuator::ActuateError::ImageUnavailable {
                    ref reference,
                    ..
                }) => {
                    // spec: FLT#workload-faults
                    // A pull in progress, or backing off after its first
                    // failures, is not a fault: only a reference that has
                    // failed enough times in a row is.
                    let failures = actuator.consecutive_pull_failures(reference);
                    if actuator.pull_failure_is_fault(reference) {
                        error!(
                            instance = %dr.instance.display_name,
                            image = %reference,
                            failures,
                            "pods: image pull failed"
                        );
                        result.image_pull_failure = Some((dr.instance.clone(), reference.clone()));
                    } else {
                        tracing::debug!(
                            instance = %dr.instance.display_name,
                            image = %reference,
                            failures,
                            "pods: image not yet available"
                        );
                    }
                    format!("error: image_unavailable {reference}")
                }
                // spec: ACTU#volume-mounts
                // spec: FLT#workload-faults
                Err(ref e @ crate::system::actuator::ActuateError::VolumeNotMappable { .. }) => {
                    error!(
                        instance = %dr.instance.display_name,
                        error = %e,
                        "pods: a volume the instance mounts cannot be ID-mapped"
                    );
                    result.volume_not_mappable_failure = Some((dr.instance.clone(), e.to_string()));
                    format!("error: volume_not_mappable {e}")
                }
                // spec: ACTU#volume-mounts
                // Whether the volume can be mapped is not known, so the fault
                // is neither filed nor cleared.
                Err(
                    ref e @ crate::system::actuator::ActuateError::VolumeMappabilityUndetermined {
                        ..
                    },
                ) => {
                    tracing::warn!(
                        instance = %dr.instance.display_name,
                        error = %e,
                        "pods: start held, as a volume's filesystem cannot be probed"
                    );
                    format!("error: volume_mappability_undetermined {e}")
                }
                // spec: ACTU#failures-to-start
                // A user database that cannot be read is a user namespace
                // facility not established, reported against the host alone.
                Err(ref e) if e.is_facility_failure() => {
                    tracing::warn!(
                        instance = %dr.instance.display_name,
                        error = %e,
                        "pods: start held, as the host's user database cannot be read"
                    );
                    format!("error: user_database_undetermined {e}")
                }
                Err(ref e @ crate::system::actuator::ActuateError::Registry { .. }) => {
                    error!(
                        instance = %dr.instance.display_name,
                        error = %e,
                        "pods: registry lookup failed during start"
                    );
                    result.registry_failure = Some(dr.instance.clone());
                    format!("error: registry_lookup {e}")
                }
                // spec: FLT#workload-faults
                Err(crate::system::actuator::ActuateError::ExternalVolumeNotMapped {
                    ref name,
                    ..
                }) => {
                    error!(
                        instance = %dr.instance.display_name,
                        volume = %name,
                        "pods: external volume not mapped"
                    );
                    result.external_volume_failure = Some((dr.instance.clone(), name.clone()));
                    format!("error: external_volume_unmapped {name}")
                }
                // spec: PGDB#mounting
                Err(crate::system::actuator::ActuateError::PostgresDatabaseUnavailable {
                    ref name,
                    ref standing,
                    ..
                }) => {
                    error!(
                        instance = %dr.instance.display_name,
                        database = %name,
                        %standing,
                        "pods: Postgres database unavailable"
                    );
                    result.postgres_database_failure =
                        Some((dr.instance.clone(), format!("'{name}' {standing}")));
                    format!("error: postgres_database_unavailable {name}")
                }
                // spec: ACTU#ordering-and-workloads
                // Not a failed start: the volume's pass runs in the volumes
                // phase, and the start is tried again once it is in line.
                Err(crate::system::actuator::ActuateError::TmpfsVolumeNotInLine {
                    ref name,
                    ref why,
                    ..
                }) => {
                    tracing::info!(
                        instance = %dr.instance.display_name,
                        volume = %name,
                        why = %why,
                        "pods: start waits for a tmpfs volume to be in line"
                    );
                    format!("waiting: tmpfs_volume_not_in_line {name}")
                }
                Err(e) => {
                    error!(
                        instance = %dr.instance.display_name,
                        error = %e,
                        "pods: start failed"
                    );
                    let msg = e.to_string();
                    result.start_failure = Some((dr.instance.clone(), msg.clone()));
                    format!("error: {msg}")
                }
            };
            op.complete(&outcome);
        }
        // spec: ACTU#deployment-and-job-instances
        // A pod network can outlive its container: when podman --rm removes
        // the container on exit, the per-pod network stays behind until
        // explicitly removed. The previous guard only fired for
        // is_running || container_exists, so Unscheduled --rm jobs leaked
        // their /64 — and the next Job in the same app hit
        // "subnet … is already used" when its UUID's first byte happened to
        // collide. Include network_exists so we always reach actuator.stop
        // while any pod-scoped infrastructure remains.
        LifecycleState::Unscheduled
            if obs.is_running || obs.container_exists || obs.network_exists =>
        {
            result.running = None;
            result
                .observations
                .push((dr.instance.clone(), "stop_sent", json!({})));
            // spec: AUTO#scale
            let rule = "instance has desired=Unscheduled but pod resources still present (running/container/network); AUTO#scale / scale-down requires stop";
            let Some(op) = autonomous_ops::record(db, &dr.instance, "scale_down_stop", rule) else {
                return Some(obs.result);
            };
            let outcome = match actuator.stop(&dr.instance, &dr.definition).await {
                Ok(()) => autonomous_ops::OK.to_owned(),
                Err(e) => {
                    error!(
                        instance = %dr.instance.display_name,
                        error = %e,
                        "pods: stop failed"
                    );
                    let msg = e.to_string();
                    result.stop_failure = Some((dr.instance.clone(), msg.clone()));
                    format!("error: {msg}")
                }
            };
            op.complete(&outcome);
        }
        _ => {}
    }

    Some(obs.result)
}

/// Whether the instance's most recent recorded run ended in failure.
// spec: AUTO#recovery-restart
fn db_run_failed(db: &DbHandle, instance: &ResourceInstance) -> rusqlite::Result<bool> {
    let instance = instance.clone();
    db.call(move |db| {
        crate::runtime::history::query_observations(db, &instance)
            .map(|o| crate::runtime::barrier::oracle::container_run_succeeded(&o) == Some(false))
    })
}

/// Determine which stale instances should have their stop inhibited based on
/// the deployment's update strategy.
///
/// Extract the container image reference from a Deployment or Job resource
/// definition. Returns `None` for non-container resource kinds or when the
/// definition has no image set.
fn image_ref_for_instance(definition: &Resource) -> Option<String> {
    match definition {
        Resource::Deployment(dep) => dep.def.lock().pod.lock().container.lock().image.clone(),
        Resource::Job(job) => job.def.lock().pod.lock().container.lock().image.clone(),
        _ => None,
    }
}

/// Whether a running instance's container is stale: the desired hash is known,
/// and either the observed one differs or is absent (the container predates the
/// spec-hash label), or the container is not on its holder's recorded ID range.
/// A Job's container that is unchanged but off its range is not stale, as it is
/// left to finish.
// spec: UPD#stale-instances
fn spec_stale(
    observed: Option<&str>,
    desired: Option<&str>,
    observed_range: Option<u32>,
    recorded_range: Option<u32>,
    job: bool,
) -> bool {
    let Some(desired) = desired else {
        return false;
    };
    if observed != Some(desired) {
        return true;
    }
    // spec: ACTU#user-namespaces
    // A running Job whose container is unfit only for its user namespace is
    // left to finish, not restarted at once as a stale Job is.
    if job {
        return false;
    }
    // spec: ACTU#user-namespaces
    !crate::runtime::id_ranges::on_recorded_range(observed_range, recorded_range)
}

/// The instances of a Deployment whose start waits, because the replace
/// strategy starts no replacement until every stale instance has fully
/// stopped. An instance is stale for as long as a container of the old
/// configuration exists, so this holds until the last of them is gone.
// spec: UPD#replace-updates
fn starts_held_by_stale_instances(
    on_update: OnUpdate,
    instances: &[&ObservedInstance<'_>],
) -> Vec<String> {
    if !matches!(on_update, OnUpdate::Replace) || !instances.iter().any(|o| o.spec_stale) {
        return Vec::new();
    }
    instances
        .iter()
        .filter(|o| !o.spec_stale)
        .map(|o| o.dr.instance.display_name.clone())
        .collect()
}

/// Returns a set of instance display names that must NOT be stopped this tick,
/// and whether a rolling update is still active for the deployment.
fn compute_stop_inhibitions(
    deployment_name: &str,
    on_update: OnUpdate,
    instances: &[&ObservedInstance<'_>],
) -> (HashSet<String>, bool) {
    let stale_running: Vec<&str> = instances
        .iter()
        .filter(|o| o.spec_stale && o.is_running)
        .map(|o| o.dr.instance.display_name.as_str())
        .collect();

    if stale_running.is_empty() {
        return (HashSet::new(), false);
    }

    match on_update {
        // spec: UPD#replace-updates
        OnUpdate::Replace => {
            debug!(
                deployment = deployment_name,
                stale_count = stale_running.len(),
                "replace: stopping all stale instances"
            );
            (HashSet::new(), false)
        }
        // spec: UPD#rolling-updates
        OnUpdate::Rolling => {
            let current_ready: Vec<&ObservedInstance<'_>> = instances
                .iter()
                .filter(|o| !o.spec_stale && o.dr.desired == LifecycleState::Ready)
                .copied()
                .collect();

            // The spec requires "wait until the new instance is running and
            // healthy before proceeding". Use observed_healthy so a container
            // that's process-up but still in start-period (or actively
            // failing its declared healthcheck) doesn't count as ready to
            // absorb traffic. For deployments without a healthcheck the
            // observer emits implicit-healthy as soon as the container is
            // running, so the existing behaviour is preserved.
            let current_healthy = current_ready.iter().filter(|o| o.observed_healthy).count();
            let current_pending = current_ready.len() - current_healthy;

            if current_healthy == 0 {
                // No current-hash instance is healthy yet. Keep all stale
                // instances alive (they're serving traffic). Signal that a
                // rolling update is active so the reconciler bumps scale.
                debug!(
                    deployment = deployment_name,
                    stale_count = stale_running.len(),
                    current_pending,
                    "rolling: no current-hash instance healthy, inhibiting all stale stops"
                );
                let inhibited: HashSet<String> =
                    stale_running.iter().map(|s| (*s).to_owned()).collect();
                (inhibited, true)
            } else if current_pending > 0 {
                // At least one current-hash instance is healthy, but another
                // is still starting up (a previous replacement). Wait for it
                // to be confirmed healthy before retiring more stale
                // instances.
                debug!(
                    deployment = deployment_name,
                    current_healthy,
                    current_pending,
                    stale_count = stale_running.len(),
                    "rolling: replacement still starting, inhibiting all stale stops"
                );
                let inhibited: HashSet<String> =
                    stale_running.iter().map(|s| (*s).to_owned()).collect();
                (inhibited, true)
            } else {
                // All current-hash instances are healthy. Safe to retire
                // exactly one stale instance; inhibit the rest.
                let mut inhibited: HashSet<String> =
                    stale_running.iter().map(|s| (*s).to_owned()).collect();
                if let Some(victim) = stale_running.first() {
                    debug!(
                        deployment = deployment_name,
                        victim = *victim,
                        remaining_stale = stale_running.len() - 1,
                        "rolling: stopping one stale instance"
                    );
                    inhibited.remove(*victim);
                }
                let still_active = inhibited.iter().any(|name| {
                    instances
                        .iter()
                        .any(|o| o.dr.instance.display_name == *name && o.spec_stale)
                });
                (inhibited, still_active)
            }
        }
    }
}

// spec: RCN#reconciliation-loop
// spec: UPD#stale-instances
#[expect(
    clippy::too_many_arguments,
    reason = "pod phase observes, decides, and actuates with shared tick state"
)]
pub(super) async fn observe_and_actuate(
    observer: &Observer,
    actuator: &Actuator,
    driver: &Arc<System>,
    db: &DbHandle,
    desired: &DesiredState,
    app_priority: AppPriority,
    gate_keys: &GateKeys,
    gates: &GateView,
    written_obs: &HashSet<(InstanceId, &'static str)>,
    started_jobs: &HashSet<InstanceId>,
    completed_jobs: &HashSet<InstanceId>,
    crash_looped: &HashSet<InstanceId>,
    may_start: bool,
) -> PodActuationUpdate {
    // spec: TRD#teardown
    // An undeclared pod instance is held Unscheduled like any other, and
    // stopping it needs only its recorded identity.
    let undeclared: Vec<DesiredResource> = desired
        .undeclared
        .iter()
        .filter_map(|instance| {
            Some(DesiredResource {
                instance: instance.clone(),
                desired: LifecycleState::Unscheduled,
                definition: undeclared_pod(instance)?,
                declared_by: None,
                demoted: false,
            })
        })
        .collect();

    // Phase 1: observe all instances concurrently.
    let pod_resources: Vec<&DesiredResource> = desired
        .resources
        .iter()
        .filter(|dr| matches!(&dr.definition, Resource::Deployment(_) | Resource::Job(_)))
        .chain(&undeclared)
        .collect();

    // spec: ACTU#user-namespaces
    let recorded_ranges = actuator.recorded_pod_id_ranges().map_err(|e| e.to_string());
    let observe_futures: Vec<_> = pod_resources
        .iter()
        .map(|dr| observe_one_pod(observer, actuator, driver, gate_keys, &recorded_ranges, dr))
        .collect();

    // spec: OBS#failed-observation — instances whose observation
    // failed are routed straight to the results, never into the actuation
    // phase: no start, no stop, no job-terminal detection. Their
    // `observe_failure` still reaches the fault path, and because they
    // emitted no facts, the lifecycle oracle keeps the last state it derived
    // rather than being told the instance is gone.
    let mut observed: Vec<ObservedInstance<'_>> = Vec::with_capacity(pod_resources.len());
    let mut failed_results: Vec<PodInstanceResult> = Vec::new();
    let observations: Vec<_> = stream::iter(observe_futures)
        .buffered(CONCURRENT_INSTANCES)
        .collect()
        .await;
    for observation in observations {
        match observation {
            PodObservation::Observed(obs) => observed.push(*obs),
            PodObservation::Failed { dr, result } => {
                tracing::warn!(
                    instance = %dr.instance.display_name,
                    "pods: observation failed; taking no action on this instance this tick"
                );
                failed_results.push(*result);
            }
        }
    }

    // Phase 2: group deployments and compute stop inhibitions.
    let mut deployment_groups: HashMap<String, Vec<usize>> = HashMap::new();
    let mut job_indices: Vec<usize> = Vec::new();

    for (idx, obs) in observed.iter().enumerate() {
        match &obs.dr.definition {
            // spec: UPD#jobs
            Resource::Job(_) => job_indices.push(idx),
            Resource::Deployment(_) => {
                let dep_name = obs
                    .dr
                    .instance
                    .name
                    .clone()
                    .unwrap_or_else(|| obs.dr.instance.display_name.clone());
                deployment_groups.entry(dep_name).or_default().push(idx);
            }
            _ => {}
        }
    }

    let mut inhibited_instances: HashSet<String> = HashSet::new();
    let mut held_starts: HashSet<String> = HashSet::new();
    let mut rolling_deployments: HashSet<String> = HashSet::new();

    let (waiting_instances, kept_running) = instances_waiting_on_targets(gates, &observed);
    inhibited_instances.extend(kept_running);

    for (dep_name, indices) in &deployment_groups {
        let group_refs: Vec<&ObservedInstance<'_>> =
            indices.iter().map(|&i| &observed[i]).collect();
        if group_refs
            .iter()
            .all(|o| waiting_instances.contains(&o.dr.instance.display_name))
        {
            continue;
        }

        let on_update = match &group_refs[0].dr.definition {
            Resource::Deployment(dep) => dep.def.lock().on_update,
            _ => OnUpdate::Replace,
        };

        let (inhibited, rolling_active) =
            compute_stop_inhibitions(dep_name, on_update, &group_refs);

        inhibited_instances.extend(inhibited);
        held_starts.extend(starts_held_by_stale_instances(on_update, &group_refs));
        if rolling_active {
            rolling_deployments.insert(dep_name.clone());
        }
    }

    // Phase 3: actuate all instances, passing stop decisions.
    let mut actuate_futures = Vec::with_capacity(observed.len());
    for obs in observed {
        let inhibit = inhibited_instances.contains(&obs.dr.instance.display_name);
        let hold_start = held_starts.contains(&obs.dr.instance.display_name);
        let wait_for_targets = waiting_instances.contains(&obs.dr.instance.display_name);
        actuate_futures.push(actuate_one_pod(
            actuator,
            db,
            app_priority,
            obs,
            inhibit,
            hold_start,
            wait_for_targets,
            written_obs,
            started_jobs,
            completed_jobs,
            crash_looped,
            may_start,
        ));
    }

    let results: Vec<_> = stream::iter(actuate_futures)
        .buffered(CONCURRENT_INSTANCES)
        .collect()
        .await;
    let results: Vec<PodInstanceResult> = results
        .into_iter()
        .flatten()
        .chain(failed_results)
        .collect();

    let mut update = PodActuationUpdate {
        running: Vec::new(),
        observations: Vec::new(),
        image_pull_failures: Vec::new(),
        image_pull_successes: Vec::new(),
        unit_failures: Vec::new(),
        unit_healthy: Vec::new(),
        failed_units: Vec::new(),
        crash_loops: Vec::new(),
        restart_counters: Vec::new(),
        health_check_failures: Vec::new(),
        health_check_passes: Vec::new(),
        unscheduled: Vec::new(),
        registry_failures: Vec::new(),
        external_volume_failures: Vec::new(),
        postgres_database_failures: Vec::new(),
        volume_not_mappable_failures: Vec::new(),
        start_failures: Vec::new(),
        stop_failures: Vec::new(),
        observe_failures: Vec::new(),
        rolling_deployments,
        started_instances: Vec::new(),
        recovery_starts: Vec::new(),
        observed: Vec::new(),
        completed_job_instances: Vec::new(),
    };

    // spec: LCY#routing-pool
    let stopped_services = Arc::new(desired.stopped_services());

    for result in results {
        if let Some(mut rp) = result.running {
            rp.stopped_services = Arc::clone(&stopped_services);
            update.running.push(rp);
        }
        update.observations.extend(result.observations);
        if let Some(f) = result.image_pull_failure {
            update.image_pull_failures.push(f);
        }
        if let Some(s) = result.image_pull_success {
            update.image_pull_successes.push(s);
        }
        if let Some(f) = result.unit_failure {
            update.unit_failures.push(f);
        }
        if let Some(h) = result.unit_healthy {
            update.unit_healthy.push(h);
        }
        if let Some(f) = result.failed_unit {
            update.failed_units.push(f);
        }
        if let Some(c) = result.crash_loop {
            update.crash_loops.push(c);
        }
        // spec: AUTO#restart-record
        if let Some(rc) = result.restart_counter {
            update.restart_counters.push(rc);
        }
        if let Some(f) = result.health_check_failure {
            update.health_check_failures.push(f);
        }
        if let Some(h) = result.health_check_pass {
            update.health_check_passes.push(h);
        }
        if let Some(u) = result.unscheduled {
            update.unscheduled.push(u);
        }
        if let Some(f) = result.registry_failure {
            update.registry_failures.push(f);
        }
        if let Some(f) = result.external_volume_failure {
            update.external_volume_failures.push(f);
        }
        if let Some(f) = result.postgres_database_failure {
            update.postgres_database_failures.push(f);
        }
        if let Some(f) = result.volume_not_mappable_failure {
            update.volume_not_mappable_failures.push(f);
        }
        if let Some(f) = result.start_failure {
            update.start_failures.push(f);
        }
        if let Some(f) = result.stop_failure {
            update.stop_failures.push(f);
        }
        if let Some(f) = result.observe_failure {
            update.observe_failures.push(f);
        }
        if let Some(instance) = result.observed {
            update.observed.push(instance);
        }
        if let Some(s) = result.started_instance {
            if result.replaced_failed_run {
                update.recovery_starts.push(s.clone());
            }
            update.started_instances.push(s);
        }
        // spec: AUTO#job-completion
        if let Some(id) = result.completed_job {
            update.completed_job_instances.push(id);
        }
    }

    update
}

/// The instances whose workload waits on a target that is not ready, and, of
/// those, the stale ones that are running, which are not stopped.
///
/// A workload that waits starts no new instance. Its stale instances go on
/// running whatever the update strategy, since a replacement could not start.
// spec: GATE#start-order
// spec: UPD#stale-instances
fn instances_waiting_on_targets(
    gates: &GateView,
    observed: &[ObservedInstance<'_>],
) -> (HashSet<String>, HashSet<String>) {
    let mut waiting = HashSet::new();
    let mut kept_running = HashSet::new();
    for obs in observed {
        if gates.waits_for(&obs.dr.instance.kind, obs.dr.instance.name.as_deref()) {
            waiting.insert(obs.dr.instance.display_name.clone());
            if obs.spec_stale && obs.is_running {
                kept_running.insert(obs.dr.instance.display_name.clone());
            }
        }
    }
    (waiting, kept_running)
}

/// What one observation says about a Job instance's own run, apart from
/// what the runtime remembers of it.
struct JobStanding {
    has_exited: bool,
    container_exists: bool,
    is_running: bool,
    unit_activating: bool,
    /// The container was seen running, or the runtime started its unit.
    previously_ran: bool,
}

/// Whether a Job instance is finished, and only to be cleaned up.
///
/// A container that exited or is gone has terminated of its own accord,
/// unless the supervisor is bringing the unit up: a job restarted on
/// failure has no container during the pause before its restart, and
/// stopping it then would end it after its first failure.
// spec: AUTO#job-completion
// spec: AUTO#restart-pacing
fn job_is_done(job: &JobStanding, already_completed: bool, past_deadline: bool) -> bool {
    let terminated = !job.unit_activating
        && (job.has_exited || (!job.container_exists && !job.is_running && job.previously_ran));
    terminated || already_completed || past_deadline
}

/// Whether the Job instance has been running for longer than its deadline,
/// counted from the moment it last reached Running.
// spec: JOB#deadline
fn job_deadline_passed(db: &DbHandle, instance: &ResourceInstance, definition: &Resource) -> bool {
    let Resource::Job(job) = definition else {
        return false;
    };
    let Some(deadline_secs) = job.def.lock().deadline else {
        return false;
    };
    let inst = instance.clone();
    match db.call(move |db| crate::runtime::history::query_observations(db, &inst)) {
        Ok(observations) => deadline_passed(
            &observations,
            deadline_secs,
            jiff::Timestamp::now().as_millisecond(),
        ),
        // A history that cannot be read does not say how long it has run.
        Err(e) => {
            tracing::warn!(instance = %instance.display_name, "cannot read the history to check a Job's deadline: {e}");
            false
        }
    }
}

/// Whether `deadline_secs` have passed since the latest `container_running`
/// observation.
// spec: JOB#deadline
fn deadline_passed(
    observations: &[crate::runtime::history::WorldObservation],
    deadline_secs: u64,
    now_ms: i64,
) -> bool {
    observations
        .iter()
        .filter(|o| o.obs_kind == "container_running")
        .map(|o| o.recorded_at)
        .max()
        .is_some_and(|at| now_ms.saturating_sub(at) >= (deadline_secs as i64).saturating_mul(1000))
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    use crate::{defs::resource::ResourceKind, runtime::history::WorldObservation};

    fn observed(kind: &str, at: i64) -> WorldObservation {
        WorldObservation {
            id: 0,
            recorded_at: at,
            resource: ResourceInstance::new_singleton(
                seedling_protocol::names::AppName::new("demo").unwrap(),
                ResourceKind::Job,
                "migrate",
            ),
            obs_kind: kind.to_owned(),
            payload: serde_json::json!({}),
        }
    }

    // spec: JOB#deadline
    #[test]
    fn a_job_is_past_its_deadline_once_it_has_run_that_long_since_it_last_reached_running() {
        let obs = [
            observed("container_created", 0),
            observed("container_running", 1_000),
        ];
        assert!(!deadline_passed(&obs, 60, 60_999));
        assert!(deadline_passed(&obs, 60, 61_000));
        // A restart counts from the new run, not the old one.
        let obs = [
            observed("container_running", 1_000),
            observed("container_exited", 5_000),
            observed("container_running", 100_000),
        ];
        assert!(!deadline_passed(&obs, 60, 120_000));
        // Never seen running: nothing to count from.
        assert!(!deadline_passed(
            &[observed("container_created", 0)],
            1,
            i64::MAX / 2
        ));
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;
    use crate::{defs::resource::ResourceKind, runtime::lifecycle::LifecycleState};

    fn desired(name: &str) -> DesiredResource {
        let instance = ResourceInstance::new_singleton(
            seedling_protocol::names::AppName::new("demo").unwrap(),
            ResourceKind::Deployment,
            name,
        );
        DesiredResource {
            instance,
            desired: LifecycleState::Ready,
            definition: Resource::Deployment(crate::defs::deployment::Deployment {
                name: std::sync::Arc::new(name.to_owned()),
                def: Default::default(),
                frozen: false,
                anon_id: None,
            }),
            declared_by: None,
            demoted: false,
        }
    }

    fn observed(dr: &DesiredResource, stale: bool, running: bool) -> ObservedInstance<'_> {
        static NO_GATE_KEYS: std::sync::LazyLock<GateKeyDigests> =
            std::sync::LazyLock::new(GateKeyDigests::default);
        ObservedInstance {
            dr,
            gate_keys: &NO_GATE_KEYS,
            is_running: running,
            spec_stale: stale,
            unit_failed: false,
            unit_active: running,
            unit_activating: false,
            unit_start_limit_hit: false,
            container_exists: running,
            has_exited: false,
            container_missing: !running,
            network_exists: running,
            observed_unhealthy: false,
            observed_healthy: running,
            result: PodInstanceResult::default(),
        }
    }

    // spec: UPD#replace-updates
    #[test]
    fn a_replace_update_starts_nothing_while_any_stale_instance_remains() {
        let (a, b) = (desired("a"), desired("b"));
        // `a` is stale and still stopping; `b` has already stopped and is due a
        // replacement, which must wait for `a`.
        let (oa, ob) = (observed(&a, true, true), observed(&b, false, false));
        let held = starts_held_by_stale_instances(OnUpdate::Replace, &[&oa, &ob]);
        assert_eq!(held, vec![b.instance.display_name.clone()]);

        // Once the last stale instance is gone, nothing is held.
        let (oa, ob) = (observed(&a, false, false), observed(&b, false, false));
        assert!(starts_held_by_stale_instances(OnUpdate::Replace, &[&oa, &ob]).is_empty());
    }

    // spec: UPD#stale-instances
    #[test]
    fn a_container_whose_spec_hash_differs_or_is_absent_is_stale() {
        const RANGE: Option<u32> = Some(524288);
        for job in [false, true] {
            assert!(spec_stale(Some("old"), Some("new"), RANGE, RANGE, job));
            assert!(spec_stale(None, Some("new"), RANGE, RANGE, job));
            assert!(spec_stale(Some("old"), Some("new"), None, RANGE, job));
            assert!(!spec_stale(Some("new"), Some("new"), RANGE, RANGE, job));
            assert!(
                !spec_stale(Some("old"), None, None, None, job),
                "nothing is known to compare against"
            );
        }
    }

    // spec: ACTU#user-namespaces
    // spec: UPD#stale-instances
    #[test]
    fn a_container_off_its_recorded_range_is_stale() {
        const RANGE: Option<u32> = Some(524288);
        const OTHER: Option<u32> = Some(589824);
        assert!(spec_stale(Some("h"), Some("h"), OTHER, RANGE, false));
        assert!(
            spec_stale(Some("h"), Some("h"), RANGE, None, false),
            "a holder with no recorded range has no container on it"
        );
        assert!(
            spec_stale(Some("h"), Some("h"), None, RANGE, false),
            "a Deployment in no user namespace"
        );
        assert!(spec_stale(Some("h"), Some("h"), None, None, false));
    }

    // spec: ACTU#user-namespaces
    // spec: ACTU#failures-to-start
    #[test]
    fn a_job_unchanged_but_off_its_range_is_left_to_finish() {
        const RANGE: Option<u32> = Some(524288);
        assert!(!spec_stale(Some("h"), Some("h"), None, RANGE, true));
        assert!(!spec_stale(Some("h"), Some("h"), None, None, true));
        assert!(!spec_stale(Some("h"), Some("h"), Some(589824), RANGE, true));
        assert!(!spec_stale(Some("h"), Some("h"), RANGE, None, true));
    }

    // spec: OBS#recording
    // spec: LCY#runs
    // The facts this iteration observed are the host before the start, so
    // the start is recorded after them. Recorded the other way round, the
    // absence that prompted the start read as the end of the run it began,
    // and a gate check passed before its Job had run.
    #[test]
    fn a_start_is_recorded_after_the_absence_that_prompted_it() {
        use crate::system::reconcile::tests::test_reconciler;

        const IMAGE: &str = "docker.io/library/nginx:1.29";
        let oi = crate::oi::test_support::TestOi::new();
        let reconciler = test_reconciler(&oi);
        let job = crate::defs::job::Job {
            name: std::sync::Arc::new("migrate".to_owned()),
            def: Default::default(),
            frozen: false,
            anon_id: None,
        };
        job.def.lock().pod.lock().container.lock().image = Some(IMAGE.to_owned());
        let dr = DesiredResource {
            instance: ResourceInstance::new_singleton(
                seedling_protocol::names::AppName::new("demo").unwrap(),
                ResourceKind::Job,
                "migrate",
            ),
            desired: LifecycleState::Ready,
            definition: Resource::Job(job),
            declared_by: None,
            demoted: false,
        };
        let mut absent = observed(&dr, false, false);
        for kind in ["container_removed", "unit_inactive"] {
            absent
                .result
                .observations
                .push((dr.instance.clone(), kind, serde_json::json!({})));
        }

        let result = oi
            .block_on(async {
                oi.state.container_runtime.pull_image(IMAGE).await.unwrap();
                let none = HashSet::new();
                actuate_one_pod(
                    &reconciler.actuator,
                    &reconciler.db,
                    AppPriority::default(),
                    absent,
                    false,
                    false,
                    false,
                    &HashSet::new(),
                    &none,
                    &none,
                    &none,
                    true,
                )
                .await
            })
            .expect("the instance is acted on");

        assert_eq!(
            result.started_instance.as_ref().map(|i| i.id),
            Some(dr.instance.id),
            "an instance in the desired state and not running is started"
        );
        assert_eq!(
            result
                .observations
                .iter()
                .map(|(_, kind, _)| *kind)
                .collect::<Vec<_>>(),
            ["container_removed", "unit_inactive", "start_issued"],
        );
    }

    // spec: UPD#jobs
    #[test]
    fn a_stale_job_is_stopped_and_started_again_in_the_same_pass() {
        use crate::system::reconcile::tests::test_reconciler;

        const IMAGE: &str = "docker.io/library/nginx:1.29";
        let oi = crate::oi::test_support::TestOi::new();
        let reconciler = test_reconciler(&oi);
        let job = crate::defs::job::Job {
            name: std::sync::Arc::new("migrate".to_owned()),
            def: Default::default(),
            frozen: false,
            anon_id: None,
        };
        job.def.lock().pod.lock().container.lock().image = Some(IMAGE.to_owned());
        let dr = DesiredResource {
            instance: ResourceInstance::new_singleton(
                seedling_protocol::names::AppName::new("demo").unwrap(),
                ResourceKind::Job,
                "migrate",
            ),
            desired: LifecycleState::Ready,
            definition: Resource::Job(job),
            declared_by: None,
            demoted: false,
        };
        let mut running = observed(&dr, true, true);
        running.has_exited = false;

        let result = oi
            .block_on(async {
                oi.state.container_runtime.pull_image(IMAGE).await.unwrap();
                let none = HashSet::new();
                actuate_one_pod(
                    &reconciler.actuator,
                    &reconciler.db,
                    AppPriority::default(),
                    running,
                    false,
                    false,
                    false,
                    &HashSet::from([(dr.instance.id, "container_running")]),
                    &none,
                    &none,
                    &none,
                    true,
                )
                .await
            })
            .expect("the instance is acted on");

        assert!(result.stop_failure.is_none());
        assert_eq!(
            result.started_instance.as_ref().map(|i| i.id),
            Some(dr.instance.id),
            "a stale Job is started again in the pass that stopped it"
        );
    }

    fn waiting(names: &[&str]) -> GateView {
        let mut view = GateView::default();
        for name in names {
            view.waiting.insert(
                crate::defs::resource::ResourceId {
                    kind: ResourceKind::Deployment,
                    name: std::sync::Arc::new((*name).to_owned()),
                },
                Vec::new(),
            );
        }
        view
    }

    // spec: GATE#start-order
    #[test]
    fn a_workload_waiting_on_a_target_keeps_its_stale_running_instances() {
        let (a, b, c, d) = (desired("a"), desired("b"), desired("c"), desired("d"));
        // `a` waits and is stale and running; `b` is stale and running but does
        // not wait; `c` waits and is stale but stopped; `d` waits and is not stale.
        let observed = [
            observed(&a, true, true),
            observed(&b, true, true),
            observed(&c, true, false),
            observed(&d, false, true),
        ];
        let (waiting, kept) = instances_waiting_on_targets(&waiting(&["a", "c", "d"]), &observed);
        let names = |ids: &[&DesiredResource]| -> HashSet<String> {
            ids.iter()
                .map(|d| d.instance.display_name.clone())
                .collect()
        };
        assert_eq!(waiting, names(&[&a, &c, &d]));
        assert_eq!(
            kept,
            names(&[&a]),
            "only a stale instance that is running is kept running"
        );
    }

    // spec: GATE#start-order
    #[test]
    fn a_workload_waiting_on_a_target_starts_no_instance() {
        use crate::system::reconcile::tests::test_reconciler;

        const IMAGE: &str = "docker.io/library/nginx:1.29";
        let oi = crate::oi::test_support::TestOi::new();
        let reconciler = test_reconciler(&oi);
        let job = crate::defs::job::Job {
            name: std::sync::Arc::new("migrate".to_owned()),
            def: Default::default(),
            frozen: false,
            anon_id: None,
        };
        job.def.lock().pod.lock().container.lock().image = Some(IMAGE.to_owned());
        let dr = DesiredResource {
            instance: ResourceInstance::new_singleton(
                seedling_protocol::names::AppName::new("demo").unwrap(),
                ResourceKind::Job,
                "migrate",
            ),
            desired: LifecycleState::Ready,
            definition: Resource::Job(job),
            declared_by: None,
            demoted: false,
        };

        let act = |wait: bool| {
            oi.block_on(async {
                oi.state.container_runtime.pull_image(IMAGE).await.unwrap();
                let none = HashSet::new();
                let no_observations = HashSet::new();
                actuate_one_pod(
                    &reconciler.actuator,
                    &reconciler.db,
                    AppPriority::default(),
                    observed(&dr, false, false),
                    false,
                    false,
                    wait,
                    &no_observations,
                    &none,
                    &none,
                    &none,
                    true,
                )
                .await
            })
        };
        let waiting = act(true).expect("the instance is acted on");
        assert!(
            waiting.started_instance.is_none(),
            "a workload waiting on a target starts nothing"
        );
        let free = act(false).expect("the instance is acted on");
        assert_eq!(
            free.started_instance.as_ref().map(|i| i.id),
            Some(dr.instance.id),
            "the same instance starts once it waits on nothing"
        );
    }

    // spec: UPD#rolling-updates
    #[test]
    fn a_rolling_update_is_not_held_by_this_rule() {
        let (a, b) = (desired("a"), desired("b"));
        let (oa, ob) = (observed(&a, true, true), observed(&b, false, false));
        assert!(starts_held_by_stale_instances(OnUpdate::Rolling, &[&oa, &ob]).is_empty());
    }
}

#[cfg(test)]
mod job_completion_tests {
    use super::*;

    fn gone(unit_activating: bool) -> JobStanding {
        JobStanding {
            has_exited: false,
            container_exists: false,
            is_running: false,
            unit_activating,
            previously_ran: true,
        }
    }

    // spec: AUTO#job-completion
    #[test]
    fn a_job_whose_container_is_gone_after_running_is_done() {
        assert!(job_is_done(&gone(false), false, false));
        let exited = JobStanding {
            has_exited: true,
            container_exists: true,
            ..gone(false)
        };
        assert!(job_is_done(&exited, false, false));
    }

    // spec: AUTO#restart-pacing
    #[test]
    fn a_job_the_supervisor_is_about_to_restart_is_not_done() {
        assert!(
            !job_is_done(&gone(true), false, false),
            "a job restarted on failure has no container during the pause before its restart"
        );
        let exited = JobStanding {
            has_exited: true,
            container_exists: true,
            ..gone(true)
        };
        assert!(!job_is_done(&exited, false, false));
    }

    // spec: AUTO#job-completion
    // spec: JOB#deadline
    #[test]
    fn a_remembered_completion_or_a_passed_deadline_ends_a_job_the_supervisor_restarts() {
        assert!(job_is_done(&gone(true), true, false));
        assert!(job_is_done(&gone(true), false, true));
    }
}
