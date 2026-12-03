//! The app metrics: the resource use of each Deployment's and Job's running
//! containers, and the use of each volume.

use std::{collections::HashMap, sync::Arc};

use futures_util::future::{BoxFuture, FutureExt, join_all};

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
        let apps = self.state.registry.read().names();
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

        let mut running = Vec::new();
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
                let unit = unit_name(&instance);
                match self.state.driver.process.unit_state(&unit).await {
                    Ok(Some(state)) if state.active == ActiveState::Active => {}
                    Ok(_) => continue,
                    Err(e) => {
                        tracing::warn!(%unit, error = %e, "cannot read a unit's state for the app metrics");
                        continue;
                    }
                }
                running.push(Running {
                    app: app.to_string(),
                    resource,
                    part: instance.display_name.clone(),
                    unit,
                    bridge: bridges.get(&pod_network_name(&instance)).cloned(),
                });
            }
        }
        running
    }

    async fn resources(&self) -> Vec<Reading> {
        let reads = self.running().await.into_iter().map(|run| {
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
        let mut readings = Vec::new();
        for (run, usage, traffic) in join_all(reads).await {
            let labels = [
                ("app", run.app.as_str()),
                ("resource", run.resource.as_str()),
            ];
            match usage {
                Ok(usage) => readings.extend(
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
                    .map(|r| r.from_part(&run.part)),
                ),
                Err(e) => {
                    tracing::warn!(unit = %run.unit, error = %e, "cannot read a unit's resource use");
                }
            }
            match traffic {
                // The host side of a pod's link receives what the pod sends,
                // and sends what the pod receives.
                // spec: LINUX#metrics
                Some(Ok(traffic)) => readings.extend(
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
                    .map(|r| r.from_part(&run.part)),
                ),
                Some(Err(e)) => {
                    tracing::warn!(unit = %run.unit, error = %e, "cannot read a pod network's traffic");
                }
                None => {}
            }
        }
        readings
    }

    async fn volumes(&self) -> Vec<Reading> {
        let apps = self.state.registry.read().names();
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
        let mut readings = Vec::new();
        for (mut reading, used) in join_all(reads).await {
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
            let (mut resources, volumes) = futures_util::join!(this.resources(), this.volumes());
            resources.extend(volumes);
            resources
        }
        .boxed()
    }
}
