//! The app metrics: the resource use of each Deployment's and Job's running
//! containers, and the use of each volume.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use futures_util::{
    future::{BoxFuture, FutureExt},
    stream::{self, StreamExt},
};

use super::{MetricSource, Reading, registry::name::*};
use crate::{
    defs::resource::ResourceKind,
    oi::state::OiState,
    runtime::{
        history,
        identity::{ResourceInstance, VolumeName},
        site_volumes::{self, SiteVolumeKind},
    },
    system::{
        actuator::{pod_network_name, unit_name},
        metrics::PlatformMetrics,
        types::ActiveState,
    },
};

/// How many units' or volumes' reads a sampling run has under way at once.
const CONCURRENT_READS: usize = 16;

/// The `resource` label of a Deployment or Job, as a fault's `resource` names
/// it.
// spec: MTR#app-metrics
fn resource_label(instance: &ResourceInstance) -> Option<String> {
    let kind = match instance.kind {
        ResourceKind::Deployment => "deployment",
        ResourceKind::Job => "job",
        _ => return None,
    };
    Some(format!("{kind}/{}", instance.name.as_deref()?))
}

pub struct AppSource {
    state: Arc<OiState>,
    platform: Arc<dyn PlatformMetrics>,
}

impl AppSource {
    pub fn new(state: Arc<OiState>, platform: Arc<dyn PlatformMetrics>) -> Self {
        Self { state, platform }
    }

    /// The instances of every registered app that are running at this tick,
    /// each with its unit and the bridge of its pod network.
    async fn running(&self) -> Vec<Running> {
        let apps = self.state.registry.read().all_names();
        let records = self.state.db.call(move |db| {
            apps.into_iter()
                .map(|app| {
                    let instances = history::instances_for_app(db, &app);
                    (app, instances)
                })
                .collect::<Vec<_>>()
        });
        let bridges: HashMap<String, String> =
            match self.state.driver.container.list_networks("seedling-").await {
                Ok(networks) => networks
                    .into_iter()
                    .map(|n| (n.name, n.bridge_name))
                    .collect(),
                Err(e) => {
                    tracing::warn!(error = %e, "cannot list the pod networks for the app metrics");
                    HashMap::new()
                }
            };

        let mut candidates = Vec::new();
        for (app, instances) in records {
            let instances = match instances {
                Ok(instances) => instances,
                Err(e) => {
                    tracing::warn!(%app, error = %e, "cannot read the app's instances for the app metrics");
                    continue;
                }
            };
            for instance in instances {
                let Some(resource) = resource_label(&instance) else {
                    continue;
                };
                candidates.push(Running {
                    app: app.to_string(),
                    resource,
                    part: instance.display_name.clone(),
                    unit: unit_name(&instance),
                    bridge: bridges.get(&pod_network_name(&instance)).cloned(),
                });
            }
        }

        let process = &self.state.driver.process;
        let reads = candidates.into_iter().map(|run| async move {
            match process.unit_state(&run.unit).await {
                Ok(Some(state)) if state.active == ActiveState::Active => Some(run),
                Ok(_) => None,
                Err(e) => {
                    tracing::warn!(unit = %run.unit, error = %e, "cannot read a unit's state for the app metrics");
                    None
                }
            }
        });
        stream::iter(reads)
            .buffered(CONCURRENT_READS)
            .filter_map(std::future::ready)
            .collect()
            .await
    }

    async fn resources(&self, running: Vec<Running>) -> Vec<Reading> {
        let reads = running.into_iter().map(|run| {
            let platform = Arc::clone(&self.platform);
            async move {
                let (usage, traffic) = futures_util::join!(platform.unit_use(&run.unit), async {
                    match &run.bridge {
                        Some(bridge) => Some(platform.link_traffic(bridge).await),
                        None => None,
                    }
                });
                (run, usage, traffic)
            }
        });
        let reads: Vec<_> = stream::iter(reads)
            .buffered(CONCURRENT_READS)
            .collect()
            .await;

        // A resource's series is the sum over its running containers, so one
        // container that cannot be read leaves the resource's value unknown:
        // `None` marks a figure some container's read failed for.
        // spec: MTR#sampling
        let mut resources: BTreeMap<(String, String), [Option<Vec<Reading>>; 2]> = BTreeMap::new();
        for (run, usage, traffic) in reads {
            let labels = [
                ("app", run.app.as_str()),
                ("resource", run.resource.as_str()),
            ];
            let usage = match usage {
                Ok(usage) => Some(
                    [
                        Reading::new(APP_CPU_SECONDS_TOTAL, labels, usage.cpu_seconds),
                        Reading::new(APP_MEMORY_BYTES, labels, usage.memory_bytes as f64),
                        Reading::new(APP_IO_READ_BYTES_TOTAL, labels, usage.io_read_bytes as f64),
                        Reading::new(
                            APP_IO_WRITTEN_BYTES_TOTAL,
                            labels,
                            usage.io_written_bytes as f64,
                        ),
                    ]
                    .map(|r| r.from_part(&run.part))
                    .to_vec(),
                ),
                Err(e) => {
                    tracing::warn!(unit = %run.unit, error = %e, "cannot read a unit's resource use");
                    None
                }
            };
            let traffic = match traffic {
                // The host side of a pod's link receives what the pod sends,
                // and sends what the pod receives.
                // spec: LINUX#metrics
                Some(Ok(traffic)) => Some(
                    [
                        Reading::new(
                            APP_NETWORK_RECEIVED_BYTES_TOTAL,
                            labels,
                            traffic.sent_bytes as f64,
                        ),
                        Reading::new(
                            APP_NETWORK_SENT_BYTES_TOTAL,
                            labels,
                            traffic.received_bytes as f64,
                        ),
                    ]
                    .map(|r| r.from_part(&run.part))
                    .to_vec(),
                ),
                Some(Err(e)) => {
                    tracing::warn!(unit = %run.unit, error = %e, "cannot read a pod network's traffic");
                    None
                }
                None => Some(Vec::new()),
            };
            let entry = resources
                .entry((run.app, run.resource))
                .or_insert_with(|| [Some(Vec::new()), Some(Vec::new())]);
            for (held, read) in entry.iter_mut().zip([usage, traffic]) {
                match (held.as_mut(), read) {
                    (Some(held), Some(read)) => held.extend(read),
                    _ => *held = None,
                }
            }
        }
        resources
            .into_values()
            .flatten()
            .flatten()
            .flatten()
            .collect()
    }

    async fn volumes(&self) -> Vec<Reading> {
        let apps = self.state.registry.read().all_names();
        let store = &self.state.driver.volume_store;
        let records = self
            .state
            .db
            .call(|db| (history::named_volume_instances(db), site_volumes::list(db)));
        let (named, sites) = records;
        let mut wanted: Vec<(Reading, std::path::PathBuf)> = Vec::new();
        match named {
            Ok(volumes) => {
                for volume in volumes {
                    let (Some(name), true) = (volume.name.as_deref(), apps.contains(&volume.app))
                    else {
                        continue;
                    };
                    wanted.push((
                        Reading::new(
                            APP_VOLUME_USED_BYTES,
                            [("app", volume.app.as_str()), ("volume", name)],
                            0.0,
                        ),
                        store.path(&VolumeName::of_instance(&volume)),
                    ));
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the volume records for the app metrics");
            }
        }
        match sites {
            Ok(sites) => {
                for site in sites {
                    if matches!(site.kind, SiteVolumeKind::Bind { .. }) {
                        continue;
                    }
                    wanted.push((
                        Reading::new(
                            SEEDLING_SITE_VOLUME_USED_BYTES,
                            [("volume", site.name.as_str())],
                            0.0,
                        ),
                        store.site_path(site.name.as_str()),
                    ));
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the site volumes for the volume metrics");
            }
        }

        let reads = wanted.into_iter().map(|(reading, path)| {
            let platform = Arc::clone(&self.platform);
            async move { (reading, platform.volume_use(&path).await) }
        });
        let reads: Vec<_> = stream::iter(reads)
            .buffered(CONCURRENT_READS)
            .collect()
            .await;
        let mut readings = Vec::new();
        for (mut reading, used) in reads {
            match used {
                Ok(Some(bytes)) => {
                    reading.value = bytes as f64;
                    readings.push(reading);
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "cannot read a volume's use"),
            }
        }
        readings
    }
}

struct Running {
    app: String,
    resource: String,
    part: String,
    unit: String,
    bridge: Option<String>,
}

impl MetricSource for AppSource {
    fn name(&self) -> &'static str {
        "apps"
    }

    fn read(&self) -> BoxFuture<'static, Vec<Reading>> {
        let this = Self {
            state: Arc::clone(&self.state),
            platform: Arc::clone(&self.platform),
        };
        async move {
            let running = this.running().await;
            let (mut resources, volumes) =
                futures_util::join!(this.resources(running), this.volumes());
            resources.extend(volumes);
            resources
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, time::Duration};

    use seedling_protocol::names::AppName;
    use serde_json::json;
    use tokio::sync::Barrier;

    use super::*;
    use crate::{
        oi::test_support::TestOi,
        runtime::{identity::ResourceInstance, metrics::counters::Counters},
        system::{
            BoxError, ProcessManager, System,
            backends::Backends,
            metrics::{LinkTraffic, UnitUse},
            priority::AppStandings,
            stub::{StubContainerRuntime, StubNetworkProxy},
            types::{TransientUnitSpec, UnitState, UnitSummary},
        },
    };

    /// A process manager whose unit state reads each wait until every read
    /// expected has begun, so they finish only when made together.
    struct Units {
        states: HashMap<String, Result<ActiveState, ()>>,
        together: Barrier,
    }

    fn unused() -> BoxError {
        "not used by the app metrics".into()
    }

    #[expect(
        unused_variables,
        reason = "only the unit state is read by the app metrics"
    )]
    impl ProcessManager for Units {
        fn start_transient<'a>(
            &'a self,
            spec: TransientUnitSpec,
        ) -> BoxFuture<'a, Result<(), BoxError>> {
            Box::pin(async { Err(unused()) })
        }

        fn stop_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
            Box::pin(async { Err(unused()) })
        }

        fn reset_failed_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
            Box::pin(async { Err(unused()) })
        }

        fn unit_state<'a>(
            &'a self,
            name: &'a str,
        ) -> BoxFuture<'a, Result<Option<UnitState>, BoxError>> {
            Box::pin(async move {
                self.together.wait().await;
                match self.states.get(name) {
                    None => Ok(None),
                    Some(Ok(active)) => Ok(Some(UnitState {
                        active: *active,
                        ..UnitState::default()
                    })),
                    Some(Err(())) => Err("the bus did not answer".into()),
                }
            })
        }

        fn list_units<'a>(
            &'a self,
            prefix: &'a str,
        ) -> BoxFuture<'a, Result<Vec<UnitSummary>, BoxError>> {
            Box::pin(async { Err(unused()) })
        }

        fn sync_groups<'a>(
            &'a self,
            apps: Vec<AppStandings>,
            prune: bool,
        ) -> BoxFuture<'a, Result<(), BoxError>> {
            Box::pin(async { Err(unused()) })
        }

        fn write_unit<'a>(
            &'a self,
            name: &'a str,
            content: &'a str,
        ) -> BoxFuture<'a, Result<bool, BoxError>> {
            Box::pin(async { Err(unused()) })
        }

        fn enable_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<bool, BoxError>> {
            Box::pin(async { Err(unused()) })
        }

        fn remove_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
            Box::pin(async { Err(unused()) })
        }

        fn daemon_reload<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>> {
            Box::pin(async { Err(unused()) })
        }

        fn start_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
            Box::pin(async { Err(unused()) })
        }

        fn restart_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
            Box::pin(async { Err(unused()) })
        }
    }

    // spec: MTR#sampling
    #[test]
    fn the_units_are_read_together_and_one_not_running_or_unreadable_is_left_out() {
        let app: AppName = "demo".parse().unwrap();
        let instances: Vec<ResourceInstance> = (0..5)
            .map(|_| ResourceInstance::new_scaled(app.clone(), ResourceKind::Deployment, "web"))
            .collect();
        let states = [
            Some(Ok(ActiveState::Active)),
            Some(Ok(ActiveState::Inactive)),
            None,
            Some(Err(())),
            Some(Ok(ActiveState::Active)),
        ];
        let units = Units {
            states: instances
                .iter()
                .zip(states)
                .filter_map(|(instance, state)| Some((unit_name(instance), state?)))
                .collect(),
            together: Barrier::new(instances.len()),
        };

        let dir = tempfile::tempdir().unwrap();
        let containers = Arc::new(StubContainerRuntime::new(dir.path().join("vols")));
        let driver = Arc::new(System::for_tests(
            Backends::working(containers, Arc::new(units)),
            Arc::new(StubNetworkProxy),
            dir.path(),
        ));
        let oi = TestOi::with_driver(driver);
        oi.call(
            "/apps/create",
            json!({ "app": "demo", "script": crate::oi::test_support::MINIMAL_SCRIPT }),
        )
        .unwrap();
        let recorded = instances.clone();
        oi.state.db.call(move |db| {
            for instance in &recorded {
                history::insert_instance(db, instance).unwrap();
            }
        });
        let order = oi
            .state
            .db
            .call(move |db| history::instances_for_app(db, &app))
            .unwrap();

        let source = source(&oi, Fake::default());
        let running = oi
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(10), source.running()).await
            })
            .expect("the unit states are read together");
        let expected: Vec<String> = order
            .iter()
            .filter(|i| [&instances[0].id, &instances[4].id].contains(&&i.id))
            .map(|i| i.display_name.clone())
            .collect();
        assert_eq!(
            running.iter().map(|r| r.part.clone()).collect::<Vec<_>>(),
            expected
        );
    }

    #[derive(Default)]
    struct Fake {
        broken_units: Vec<String>,
        volume: Option<u64>,
    }

    impl PlatformMetrics for Fake {
        fn host(&self, _: Option<Vec<String>>) -> BoxFuture<'static, Vec<Reading>> {
            async { Vec::new() }.boxed()
        }

        fn unit_use(&self, unit: &str) -> BoxFuture<'static, Result<UnitUse, String>> {
            let broken = self.broken_units.iter().any(|u| u == unit);
            async move {
                if broken {
                    return Err("no cgroup".to_owned());
                }
                Ok(UnitUse {
                    cpu_seconds: 10.0,
                    memory_bytes: 100,
                    io_read_bytes: 1,
                    io_written_bytes: 2,
                })
            }
            .boxed()
        }

        fn link_traffic(&self, _: &str) -> BoxFuture<'static, Result<LinkTraffic, String>> {
            async {
                Ok(LinkTraffic {
                    received_bytes: 7,
                    sent_bytes: 3,
                })
            }
            .boxed()
        }

        fn volume_use(&self, _: &Path) -> BoxFuture<'static, Result<Option<u64>, String>> {
            let used = self.volume;
            async move { Ok(used) }.boxed()
        }
    }

    fn running(part: &str) -> Running {
        Running {
            app: "demo".to_owned(),
            resource: "deployment/web".to_owned(),
            part: part.to_owned(),
            unit: format!("seedling-{part}.service"),
            bridge: Some("sdp-0001".to_owned()),
        }
    }

    fn source(oi: &TestOi, platform: Fake) -> AppSource {
        AppSource::new(Arc::clone(&oi.state), Arc::new(platform))
    }

    fn series_of(readings: Vec<Reading>) -> Vec<(String, f64)> {
        Counters::default()
            .advance(0.0, readings)
            .into_iter()
            .map(|s| (s.metric.to_owned(), s.value))
            .collect()
    }

    // spec: MTR#app-metrics
    #[test]
    fn the_containers_of_a_resource_are_read_into_one_series_each() {
        let oi = TestOi::new();
        let source = source(&oi, Fake::default());
        let readings = oi.block_on(source.resources(vec![running("a"), running("b")]));
        let memory = series_of(readings);
        assert_eq!(
            memory
                .iter()
                .filter(|(metric, _)| metric == APP_MEMORY_BYTES)
                .collect::<Vec<_>>(),
            [&(APP_MEMORY_BYTES.to_owned(), 200.0)]
        );
    }

    // spec: MTR#app-metrics
    #[test]
    fn the_network_is_the_links_traffic_with_receive_and_send_swapped() {
        let oi = TestOi::new();
        let source = source(&oi, Fake::default());
        let readings = oi.block_on(source.resources(vec![running("a")]));
        let value = |metric: &str| {
            readings
                .iter()
                .find(|r| r.metric == metric)
                .map(|r| r.value)
        };
        assert_eq!(value(APP_NETWORK_RECEIVED_BYTES_TOTAL), Some(3.0));
        assert_eq!(value(APP_NETWORK_SENT_BYTES_TOTAL), Some(7.0));
    }

    // spec: MTR#sampling
    #[test]
    fn a_container_that_cannot_be_read_leaves_no_reading_and_a_resource_with_none_running_has_none()
    {
        let oi = TestOi::new();
        let broken = Fake {
            broken_units: vec!["seedling-a.service".to_owned()],
            ..Fake::default()
        };
        let source = source(&oi, broken);
        let readings = oi.block_on(source.resources(vec![running("a")]));
        assert!(
            !readings.iter().any(|r| r.metric == APP_MEMORY_BYTES),
            "{readings:?}"
        );
        assert!(oi.block_on(source.resources(Vec::new())).is_empty());
    }

    // spec: MTR#sampling
    #[test]
    fn a_resource_with_a_container_that_cannot_be_read_has_no_partial_sum() {
        let oi = TestOi::new();
        let broken = Fake {
            broken_units: vec!["seedling-a.service".to_owned()],
            ..Fake::default()
        };
        let source = source(&oi, broken);
        let mut other = running("c");
        other.resource = "deployment/api".to_owned();
        let readings = oi.block_on(source.resources(vec![running("a"), running("b"), other]));
        let memory: Vec<_> = readings
            .iter()
            .filter(|r| r.metric == APP_MEMORY_BYTES)
            .map(|r| r.labels["resource"].as_str())
            .collect();
        assert_eq!(memory, ["deployment/api"]);
        let traffic = readings
            .iter()
            .filter(|r| {
                r.metric == APP_NETWORK_SENT_BYTES_TOTAL && r.labels["resource"] == "deployment/web"
            })
            .count();
        assert_eq!(traffic, 2, "the traffic of both containers was read");
    }

    fn with_volume(oi: &TestOi) {
        oi.state.db.call(|db| {
            let volume = ResourceInstance::new_singleton(
                "demo".parse().unwrap(),
                ResourceKind::Volume,
                "data",
            );
            history::insert_instance(db, &volume).unwrap();
        });
    }

    // spec: MTR#volume-use
    #[test]
    fn a_volume_has_a_series_only_where_the_filesystem_accounts_for_it() {
        let oi = TestOi::new();
        oi.call(
            "/apps/create",
            json!({ "app": "demo", "script": crate::oi::test_support::MINIMAL_SCRIPT }),
        )
        .unwrap();
        with_volume(&oi);

        let accounted = source(
            &oi,
            Fake {
                volume: Some(4096),
                ..Fake::default()
            },
        );
        let readings = oi.block_on(accounted.volumes());
        assert_eq!(readings.len(), 1, "{readings:?}");
        assert_eq!(readings[0].metric, APP_VOLUME_USED_BYTES);
        assert_eq!(readings[0].labels["app"], "demo");
        assert_eq!(readings[0].labels["volume"], "data");
        assert_eq!(readings[0].value, 4096.0);

        let unaccounted = source(&oi, Fake::default());
        assert!(oi.block_on(unaccounted.volumes()).is_empty());
    }

    // spec: MTR#app-metrics
    #[test]
    fn a_resource_is_labelled_as_a_fault_names_it() {
        let deployment = ResourceInstance::new_singleton(
            "demo".parse().unwrap(),
            ResourceKind::Deployment,
            "web",
        );
        assert_eq!(
            resource_label(&deployment).as_deref(),
            Some("deployment/web")
        );
        let job =
            ResourceInstance::new_singleton("demo".parse().unwrap(), ResourceKind::Job, "migrate");
        assert_eq!(resource_label(&job).as_deref(), Some("job/migrate"));
        let volume =
            ResourceInstance::new_singleton("demo".parse().unwrap(), ResourceKind::Volume, "data");
        assert_eq!(resource_label(&volume), None);
    }
}
