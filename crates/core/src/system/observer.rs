use std::sync::Arc;
use std::time::SystemTime;

use snafu::{ResultExt, Snafu};

use crate::{
    defs::resource::Resource,
    runtime::identity::ResourceInstance,
    system::{
        System,
        types::{ActiveState, ContainerHealth, ContainerStatus, ObservationFact, UnitState},
    },
};

// ---------------------------------------------------------------------------
// Error types
// ---------------------------------------------------------------------------

/// Observation-time error. The backend variant is intentionally erased:
/// callers see `ObserveError::Container` but cannot match on internal types.
#[derive(Debug, Snafu)]
pub enum ObserveError {
    #[snafu(display("container backend: {source}"))]
    Container {
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("process manager: {source}"))]
    Process {
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("proxy: {source}"))]
    Proxy {
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("data plane: {source}"))]
    DataPlane {
        source: Box<dyn std::error::Error + Send + Sync + 'static>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("volume storage at {}: {source}", path.display()))]
    Storage {
        path: std::path::PathBuf,
        source: std::io::Error,
        backtrace: snafu::Backtrace,
    },
}

// ---------------------------------------------------------------------------
// Naming helpers
// ---------------------------------------------------------------------------

fn pod_network_name(instance: &ResourceInstance) -> String {
    format!("seedling-{}", instance.display_name)
}

use crate::system::actuator::unit_name;

// ---------------------------------------------------------------------------
// Observer
// ---------------------------------------------------------------------------

pub struct Observer {
    driver: Arc<System>,
}

impl Observer {
    pub fn new(driver: Arc<System>) -> Self {
        Self { driver }
    }

    // spec: OBS#observations
    /// Inspect all system primitives backing one resource instance.
    ///
    /// Returns timestamped facts; the reconciler loop persists them to
    /// `world_observations`.
    pub async fn observe(
        &self,
        instance: &ResourceInstance,
        resource: &Resource,
    ) -> Result<Vec<(ObservationFact, SystemTime)>, ObserveError> {
        let now = SystemTime::now();
        let mut facts = Vec::new();

        match resource {
            Resource::Deployment(_) | Resource::Job(_) => {
                self.observe_pod_instance(instance, now, &mut facts).await?;
            }
            Resource::Volume(vol) => {
                // spec: OBS#volumes
                let name = &instance.display_name;
                let tmpfs = vol.def.lock().tmpfs;
                if tmpfs {
                    // spec: ACTU#volume-storage
                    // Presence is the directory containers mount, not a
                    // container-runtime volume standing in for it.
                    let exists = self.driver.tmpfs.volume_path(name).exists();
                    facts.push((
                        if exists {
                            ObservationFact::VolumePresent
                        } else {
                            ObservationFact::VolumeMissing
                        },
                        now,
                    ));
                } else {
                    let vol_store = &self.driver.volume_store;
                    let vol_name = crate::runtime::identity::VolumeName::of_instance(instance);
                    if vol_store.exists(&vol_name) {
                        // spec: OBS#volumes
                        // spec: OBS#failed-observation
                        let matches =
                            vol_store
                                .is_backend_match(&vol_name)
                                .await
                                .context(StorageSnafu {
                                    path: vol_store.path(&vol_name),
                                })?;
                        if matches {
                            facts.push((ObservationFact::VolumePresent, now));
                        } else {
                            facts.push((ObservationFact::VolumeBackendMismatch, now));
                        }
                    } else {
                        facts.push((ObservationFact::VolumeMissing, now));
                    }
                }
            }
            Resource::Ingress(_) => {
                // spec: OBS#ingresses
                let healthy = self.driver.proxy.is_healthy().await.context(ProxySnafu)?;
                facts.push((
                    if healthy {
                        ObservationFact::ProxyReachable
                    } else {
                        ObservationFact::ProxyUnreachable
                    },
                    now,
                ));
            }
            Resource::Service(_)
            | Resource::ExternalVolume(_)
            | Resource::ExternalService(_)
            | Resource::PostgresDatabase(_) => {
                // No directly observable system primitives via the current trait interfaces.
            }
        }

        Ok(facts)
    }

    /// Inspect a volume instance nothing declares, which leaves nothing to
    /// say where its storage is: it is present while storage stands at either
    /// the tmpfs path or the volume-store name its recorded identity gives it.
    // spec: OBS#volumes
    // spec: TRD#teardown
    pub fn observe_undeclared_volume(
        &self,
        instance: &ResourceInstance,
    ) -> Result<Vec<(ObservationFact, SystemTime)>, ObserveError> {
        let now = SystemTime::now();
        let vol_name = crate::runtime::identity::VolumeName::of_instance(instance);
        let mut present = false;
        for path in [
            self.driver.tmpfs.volume_path(&instance.display_name),
            self.driver.volume_store.path(&vol_name),
        ] {
            // A path that cannot be looked at is not one with nothing there.
            present |= path.try_exists().context(StorageSnafu { path: &path })?;
        }
        Ok(vec![(
            if present {
                ObservationFact::VolumePresent
            } else {
                ObservationFact::VolumeMissing
            },
            now,
        )])
    }

    // spec: OBS#containers
    async fn observe_pod_instance(
        &self,
        instance: &ResourceInstance,
        now: SystemTime,
        facts: &mut Vec<(ObservationFact, SystemTime)>,
    ) -> Result<(), ObserveError> {
        let net_name = pod_network_name(instance);
        let unit = unit_name(instance);

        let (net_exists, container_state, unit_state) = tokio::try_join!(
            async {
                self.driver
                    .container
                    .network_exists(&net_name)
                    .await
                    .context(ContainerSnafu)
            },
            async {
                self.driver
                    .container
                    .inspect(&instance.display_name)
                    .await
                    .context(ContainerSnafu)
            },
            async {
                self.driver
                    .process
                    .unit_state(&unit)
                    .await
                    .context(ProcessSnafu)
            },
        )?;

        facts.push((
            if net_exists {
                ObservationFact::NetworkPresent
            } else {
                ObservationFact::NetworkMissing
            },
            now,
        ));

        match container_state {
            None => facts.push((ObservationFact::ContainerMissing, now)),
            Some(ref s) => {
                let lifecycle_fact = match s.status {
                    ContainerStatus::Created => ObservationFact::ContainerCreated,
                    ContainerStatus::Running => ObservationFact::ContainerRunning {
                        pid: s.pid.unwrap_or(0),
                    },
                    ContainerStatus::Paused => ObservationFact::ContainerCreated,
                    ContainerStatus::Exited => ObservationFact::ContainerExited {
                        exit_code: s.exit_code.unwrap_or(-1),
                    },
                    // spec: OBS#failed-observation — this arm has
                    // already proven the container exists: the inspect
                    // returned it. Mapping either of these to
                    // ContainerMissing recorded `container_removed`, which
                    // the oracle reads as the transition to Unscheduled and
                    // termination_success reads as terminal success — so a
                    // container still draining through its stop timeout
                    // released barriers over volumes and networks it held.
                    ContainerStatus::Stopping | ContainerStatus::Unknown => {
                        ObservationFact::ContainerPresentIndeterminate
                    }
                };
                facts.push((lifecycle_fact, now));

                if s.status == ContainerStatus::Running
                    && let Some(hash) = &s.spec_hash
                {
                    facts.push((ObservationFact::ContainerSpecHash(hash.clone()), now));
                }
                // spec: ACTU#user-namespaces
                if s.status == ContainerStatus::Running
                    && let Some(base) = s.id_range
                {
                    facts.push((ObservationFact::ContainerIdRange(base), now));
                }

                match s.health {
                    ContainerHealth::Healthy => {
                        facts.push((ObservationFact::ContainerHealthy, now));
                    }
                    ContainerHealth::Unhealthy => {
                        facts.push((ObservationFact::ContainerUnhealthy, now));
                    }
                    ContainerHealth::Starting => {
                        facts.push((ObservationFact::ContainerHealthStarting, now));
                    }
                    ContainerHealth::None if s.status == ContainerStatus::Running => {
                        // No health check configured — a running container is
                        // implicitly healthy and therefore Ready.
                        facts.push((ObservationFact::ContainerHealthy, now));
                    }
                    _ => {}
                }
            }
        }

        facts.push((unit_fact(unit_state.as_ref()), now));

        // spec: AUTO#restart-record
        // The counter is reported separately from the unit's state because it
        // is the only signal that survives a restart the observer never saw:
        // a unit that went down and came back inside one observe interval
        // looks `active` at both ends, but its counter has moved.
        if let Some(s) = unit_state.as_ref()
            && let Some(count) = s.restarts
        {
            facts.push((
                ObservationFact::UnitRestartCounter {
                    count,
                    exit: s.last_exit,
                },
                now,
            ));
        }

        Ok(())
    }
}

/// What the supervisor's report of a unit says about it.
///
/// Named and separated from the observation pass so the distinction it draws
/// is one decision in one place: the rest of the runtime reads the fact, not
/// the supervisor's vocabulary.
// spec: AUTO#restart-pacing
// `start-limit-hit` is systemd's "I gave up" signal — the unit has burned
// through `StartLimitBurst` restarts within `StartLimitIntervalSec`. It is the
// unit's result, not its sub-state (which reads `failed`), and is distinct
// from a transient failure because no further automatic recovery will happen.
fn unit_fact(unit_state: Option<&UnitState>) -> ObservationFact {
    match unit_state {
        None => ObservationFact::UnitGone,
        Some(s) if s.result.as_deref() == Some("start-limit-hit") => {
            ObservationFact::UnitStartLimitHit
        }
        Some(s) => match s.active {
            ActiveState::Inactive => ObservationFact::UnitInactive,
            ActiveState::Deactivating => ObservationFact::UnitDeactivating,
            ActiveState::Active => ObservationFact::UnitActive,
            // spec: AUTO#restart-pacing
            // `activating` covers both the unit's first start and the
            // `auto-restart` pause between restarts. Reported apart from
            // `active` so the reconciler can tell a unit that is not up yet
            // from one that is up with nothing running under it. Folded
            // together, every backoff window read as a broken unit.
            ActiveState::Activating => ObservationFact::UnitActivating,
            ActiveState::Failed => ObservationFact::UnitFailed,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        defs::resource::ResourceKind,
        system::{
            ContainerRuntime, ProcessManager,
            stub::{StubContainerRuntime, StubNetworkProxy, StubProcessManager},
            types::{TransientRestart, TransientUnitSpec, UnitExit, UnitExitKind},
        },
    };
    use seedling_protocol::names::AppName;

    fn unit(active: ActiveState, sub: &str) -> UnitState {
        UnitState {
            active,
            sub: sub.to_owned(),
            restarts: None,
            ..Default::default()
        }
    }

    fn unit_with_result(active: ActiveState, sub: &str, result: &str) -> UnitState {
        UnitState {
            result: Some(result.to_owned()),
            ..unit(active, sub)
        }
    }

    // spec: AUTO#restart-pacing
    // A unit in `Restart=` backoff sits in `activating (auto-restart)` with
    // no container under it. Folded into `active`, it read to the reconciler
    // as a unit that was up with nothing running — a broken unit — so the
    // unit was destroyed mid-backoff and systemd's start-limit accounting
    // restarted from zero on the replacement.
    #[test]
    fn a_unit_in_backoff_is_not_reported_as_active() {
        assert!(
            matches!(
                unit_fact(Some(&unit(ActiveState::Activating, "auto-restart"))),
                ObservationFact::UnitActivating
            ),
            "the pause between automatic restarts"
        );
        assert!(
            matches!(
                unit_fact(Some(&unit(ActiveState::Activating, "start"))),
                ObservationFact::UnitActivating
            ),
            "a unit on its way up for the first time"
        );
        assert!(
            matches!(
                unit_fact(Some(&unit(ActiveState::Active, "running"))),
                ObservationFact::UnitActive
            ),
            "only a fully started unit is active"
        );
    }

    // spec: AUTO#restart-pacing
    // The sub-state carries the distinction: `failed` alone is a transient
    // failure the supervisor will retry, `start-limit-hit` is the one it
    // will not.
    #[test]
    fn giving_up_is_distinguished_from_failing() {
        assert!(matches!(
            unit_fact(Some(&unit_with_result(
                ActiveState::Failed,
                "failed",
                "start-limit-hit"
            ))),
            ObservationFact::UnitStartLimitHit
        ));
        assert!(matches!(
            unit_fact(Some(&unit_with_result(
                ActiveState::Failed,
                "failed",
                "exit-code"
            ))),
            ObservationFact::UnitFailed
        ));
        assert!(
            matches!(
                unit_fact(Some(&unit(ActiveState::Failed, "start-limit-hit"))),
                ObservationFact::UnitFailed
            ),
            "the sub-state does not carry it"
        );
        assert!(matches!(unit_fact(None), ObservationFact::UnitGone));
    }

    // spec: LINUX#exit-status
    // A stopping unit has not given its result; an inactive or gone one has
    // reported success, and that is recorded.
    #[test]
    fn only_a_unit_that_has_finished_reports_success() {
        let deactivating = unit_fact(Some(&unit(ActiveState::Deactivating, "stop-sigterm")));
        assert!(matches!(deactivating, ObservationFact::UnitDeactivating));
        assert!(deactivating.to_obs_kinds().is_empty());
        for finished in [
            unit_fact(Some(&unit(ActiveState::Inactive, "dead"))),
            unit_fact(None),
        ] {
            let kinds: Vec<_> = finished
                .to_obs_kinds()
                .into_iter()
                .map(|(k, _)| k)
                .collect();
            assert_eq!(kinds, vec!["unit_inactive"]);
        }
    }

    fn unit_spec(name: &str) -> TransientUnitSpec {
        TransientUnitSpec {
            name: name.to_owned(),
            description: String::new(),
            exec_start: vec![
                "podman".to_owned(),
                "run".to_owned(),
                "img:latest".to_owned(),
            ],
            restart: TransientRestart::Always,
            log_extra_fields: vec![],
            kill_signal: None,
            timeout_stop_secs: None,
            standing: crate::system::priority::UnitStanding::Infrastructure,
        }
    }

    /// A stubbed system whose process manager stays reachable, so a test can
    /// move the restart counter behind the observer's back — which is exactly
    /// what a restart completing between two ticks looks like.
    fn stubbed() -> (Arc<System>, Arc<StubProcessManager>, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let volumes = dir.path().join("stub-volumes");
        std::fs::create_dir_all(&volumes).expect("volumes dir");
        let container = Arc::new(StubContainerRuntime::new(volumes));
        let process = Arc::new(StubProcessManager::new(Arc::clone(&container)));
        let backends = crate::system::backends::Backends::working(
            Arc::clone(&container) as Arc<dyn ContainerRuntime>,
            Arc::clone(&process) as Arc<dyn ProcessManager>,
        );
        let system = Arc::new(System::for_tests(
            backends,
            Arc::new(StubNetworkProxy),
            dir.path(),
        ));
        (system, process, dir)
    }

    async fn observed_counter(
        observer: &Observer,
        instance: &ResourceInstance,
    ) -> Option<(u32, Option<UnitExit>)> {
        let mut facts = Vec::new();
        observer
            .observe_pod_instance(instance, SystemTime::now(), &mut facts)
            .await
            .expect("observe");
        facts.into_iter().find_map(|(f, _)| match f {
            ObservationFact::UnitRestartCounter { count, exit } => Some((count, exit)),
            _ => None,
        })
    }

    // spec: AUTO#restart-record
    #[tokio::test]
    async fn observes_the_restart_counter_and_last_exit() {
        let (system, process, _dir) = stubbed();
        let instance = ResourceInstance::new_singleton(
            AppName::new("myapp").unwrap(),
            ResourceKind::Deployment,
            "web",
        );
        let unit = unit_name(&instance);
        process
            .start_transient(unit_spec(&unit))
            .await
            .expect("start");

        let observer = Observer::new(Arc::clone(&system));
        assert_eq!(
            observed_counter(&observer, &instance).await,
            Some((0, None))
        );

        // The unit restarts twice and is running again by the time the next
        // observation lands; only the counter carries the evidence.
        let exit = UnitExit {
            kind: UnitExitKind::Exited,
            code: 1,
        };
        process.simulate_restarts(&unit, 2, Some(exit));

        assert_eq!(
            observed_counter(&observer, &instance).await,
            Some((2, Some(exit)))
        );
    }
}
