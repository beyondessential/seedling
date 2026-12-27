use std::{collections::HashMap, net::Ipv6Addr};

use ipnet::Ipv6Net;
use seedling_protocol::names::{AppName, ExternalServiceName, ServiceRef};

use super::RunningPod;
use crate::{
    defs::{
        app::AppDef,
        pod::PodDef,
        resource::{Resource, ResourceKind},
    },
    runtime::{
        InstanceRegistry,
        desired::DesiredState,
        external_service_mappings::ExternalServiceSnapshot,
        identity::ResourceInstance,
        lifecycle::LifecycleState,
        registry::RegistryError,
        site_services::resolve::{ResolveCtx, ResolveOutcome, resolve_endpoint},
    },
    system::types::ServiceRoute,
};

// spec: AUTO#ingress-and-network-repair
// spec: FLT#filing-and-clearing
#[expect(
    clippy::type_complexity,
    reason = "flattening the tuple would hurt readability"
)]
#[expect(clippy::too_many_arguments, reason = "reconcile-tick state fan-out")]
pub(super) fn build(
    desired: &DesiredState,
    snapshot: &AppDef,
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
    running_pods: &[RunningPod],
    app_name: &AppName,
    running_pods_by_app: &HashMap<AppName, Vec<RunningPod>>,
    ext_snapshot: Option<&ExternalServiceSnapshot>,
    resolve_ctx: &ResolveCtx<'_>,
) -> Result<
    (
        Vec<ServiceRoute>,
        Vec<(ResourceInstance, &'static str, serde_json::Value)>,
    ),
    RegistryError,
> {
    let mut observations: Vec<(ResourceInstance, &'static str, serde_json::Value)> = Vec::new();
    let mut routes: Vec<ServiceRoute> = Vec::new();

    for (id, resource) in &snapshot.resources {
        let svc_name = match resource {
            Resource::Service(s) => s.name.as_str(),
            _ => continue,
        };

        // Derive the stable /128 service IPv6 from the node prefix and the
        // service's persisted instance ID. Always uses ResourceKind::Service
        // regardless of whether the resource entry is Service or HttpService.
        let _ = id; // name used directly; kind normalised below
        let svc_instance =
            registry.get_or_create_singleton(app_name, ResourceKind::Service, Some(svc_name))?;
        let service_ip = registry.service_address(node_prefix, &svc_instance)?;

        let backends: Vec<Ipv6Addr> = running_pods
            .iter()
            .filter(|pod| pod_backs_service(pod, svc_name))
            .map(|pod| pod.pod_ip)
            .collect();

        // Always install a route, even with no backends — the data plane
        // converts an empty backends list to a blackhole /128 so that
        // connections fail fast (RST) rather than timing out.
        routes.push(ServiceRoute {
            service_ip,
            backends: backends.clone(),
        });
        // spec: OBS#recording
        // A stopped service is recorded as removed, below, and recording it
        // as set up too would have it forever coming back.
        if desired.stops(&svc_instance) {
            continue;
        }
        // Service exists → its IP is allocated (oracle "network_created").
        observations.push((
            svc_instance.clone(),
            "network_created",
            serde_json::json!({}),
        ));
        // spec: LCY#services
        // Ready while every port's pool has a backend; a pool that empties
        // returns the service to Scheduled.
        let ports = service_ports(snapshot, svc_name);
        let ready = !backends.is_empty()
            && ports.iter().all(|port| {
                running_pods
                    .iter()
                    .any(|pod| pod_backs_port(pod, svc_name, *port))
            });
        observations.push((
            svc_instance.clone(),
            if ready {
                "backend_healthy"
            } else {
                "backend_lost"
            },
            serde_json::json!({}),
        ));
    }

    // spec: SITE#external-mappings External-service slots get
    // their own stable /128 route: resolve through the operator-configured
    // mapping table, then for each matching backend install the same
    // routing-table entry pattern we use for native services. Site targets
    // that don't parse as IPv6 are silently skipped here (the DNAT layer
    // surfaces the misconfiguration via an empty-backends blackhole).
    for resource in snapshot.resources.values() {
        let Resource::ExternalService(ext) = resource else {
            continue;
        };
        // spec: SITE#unreadable-site-services
        // Without the mappings and site services an external service's
        // backends are unknown rather than absent, so it has neither a route
        // nor an observation: the caller withholds the routes, and its
        // lifecycle state stays as it was.
        let Some(ext_snapshot) = ext_snapshot else {
            continue;
        };
        let ext_name = ext.name.as_str();
        let svc_instance = registry.get_or_create_singleton(
            app_name,
            ResourceKind::ExternalService,
            Some(ext_name),
        )?;
        let service_ip = registry.service_address(node_prefix, &svc_instance)?;

        let ext_name_typed = ExternalServiceName::new_unchecked(ext_name.to_owned());
        let target = ext_snapshot
            .mappings
            .get(&(app_name.clone(), ext_name_typed));

        let backends: Vec<Ipv6Addr> = match target {
            None => vec![],
            Some(ServiceRef::App {
                app: target_app,
                service: target_svc,
            }) => running_pods_by_app
                .get(target_app)
                .map(|pods| {
                    pods.iter()
                        .filter(|p| pod_backs_service(p, target_svc.as_str()))
                        .map(|p| p.pod_ip)
                        .collect()
                })
                .unwrap_or_default(),
            Some(ServiceRef::Site { name: site_name }) => ext_snapshot
                .site_endpoints
                .get(site_name)
                .map(|eps| {
                    // Endpoints for several ports are often on one machine, and
                    // the kernel refuses a route with the same hop twice.
                    let mut out: Vec<Ipv6Addr> = Vec::new();
                    for e in eps {
                        if let ResolveOutcome::Routable(addrs) = resolve_endpoint(e, resolve_ctx) {
                            for addr in addrs {
                                if !out.contains(&addr) {
                                    out.push(addr);
                                }
                            }
                        }
                    }
                    out
                })
                .unwrap_or_default(),
        };

        observations.push((
            svc_instance.clone(),
            "network_created",
            serde_json::json!({}),
        ));
        routes.push(ServiceRoute {
            service_ip,
            backends: backends.clone(),
        });
        // spec: LCY#services
        // Ready while the routing pool of every port the app's pods mount the
        // external service at has a backend.
        let ports = external_mount_ports(snapshot, ext_name);
        let ready = !backends.is_empty()
            && ports.iter().all(|port| match target {
                None => false,
                Some(ServiceRef::App {
                    app: target_app,
                    service: target_svc,
                }) => running_pods_by_app.get(target_app).is_some_and(|pods| {
                    pods.iter()
                        .any(|pod| pod_backs_port(pod, target_svc.as_str(), *port))
                }),
                Some(ServiceRef::Site { name: site_name }) => ext_snapshot
                    .site_endpoints
                    .get(site_name)
                    .is_some_and(|eps| {
                        eps.iter().any(|e| {
                            e.service_port == *port
                                && matches!(
                                    resolve_endpoint(e, resolve_ctx),
                                    ResolveOutcome::Routable(_)
                                )
                        })
                    }),
            });
        observations.push((
            svc_instance.clone(),
            if ready {
                "backend_healthy"
            } else {
                "backend_lost"
            },
            serde_json::json!({}),
        ));
    }

    // Emit termination observations for services desired at Unscheduled.
    for dr in &desired.resources {
        if let Resource::Service(s) = &dr.definition {
            if dr.desired != LifecycleState::Unscheduled {
                continue;
            }
            let svc_name = s.name.as_str();
            let svc_instance = registry.get_or_create_singleton(
                app_name,
                ResourceKind::Service,
                Some(svc_name),
            )?;
            observations.push((svc_instance.clone(), "stop_sent", serde_json::json!({})));
            observations.push((
                svc_instance.clone(),
                "network_removed",
                serde_json::json!({}),
            ));
            observations.push((
                svc_instance.clone(),
                "network_cleaned_up",
                serde_json::json!({}),
            ));
        }
    }

    Ok((routes, observations))
}

/// Returns `true` if the pod's definition contains any TCP, UDP, or HTTP
/// binding that references `service_name`.
fn pod_backs_service(pod: &RunningPod, service_name: &str) -> bool {
    pod.serves(service_name) && pod_binds_service(&pod.resource, service_name)
}

fn pod_binds_service(resource: &Resource, service_name: &str) -> bool {
    match resource {
        Resource::Deployment(dep) => {
            let def = dep.def.lock();
            let pod_def = def.pod.lock();
            pod_def_backs_service(&pod_def, service_name)
        }
        Resource::Job(job) => {
            let def = job.def.lock();
            let pod_def = def.pod.lock();
            pod_def_backs_service(&pod_def, service_name)
        }
        _ => false,
    }
}

/// The ports of `service_name` that some pod of the app binds.
// spec: LCY#services
fn service_ports(snapshot: &AppDef, service_name: &str) -> std::collections::BTreeSet<u16> {
    let mut ports = std::collections::BTreeSet::new();
    for resource in snapshot.resources.values() {
        match resource {
            Resource::Deployment(dep) => {
                let def = dep.def.lock();
                collect_ports(&def.pod.lock(), service_name, &mut ports);
            }
            Resource::Job(job) => {
                let def = job.def.lock();
                collect_ports(&def.pod.lock(), service_name, &mut ports);
            }
            _ => {}
        }
    }
    ports
}

/// The ports the app's pods mount the external service `name` at.
// spec: LCY#services
fn external_mount_ports(snapshot: &AppDef, name: &str) -> std::collections::BTreeSet<u16> {
    let mut ports = std::collections::BTreeSet::new();
    let mut collect = |pod: &PodDef| {
        for sp in &pod.service_mounts {
            if let crate::defs::service::BoundService::External(ext) = &sp.service
                && ext.name.as_str() == name
            {
                ports.insert(sp.port.get());
            }
        }
    };
    for resource in snapshot.resources.values() {
        match resource {
            Resource::Deployment(dep) => collect(&dep.def.lock().pod.lock()),
            Resource::Job(job) => collect(&job.def.lock().pod.lock()),
            _ => {}
        }
    }
    ports
}

fn collect_ports(pod: &PodDef, service_name: &str, ports: &mut std::collections::BTreeSet<u16>) {
    for b in pod
        .tcp_bindings
        .iter()
        .chain(pod.udp_bindings.iter())
        .filter(|b| b.service_port.service.name().as_str() == service_name)
    {
        ports.insert(b.service_port.port.get());
    }
    for b in pod
        .http_bindings
        .iter()
        .filter(|b| b.route.http.service.name.as_str() == service_name)
    {
        ports.insert(b.route.http.port.get());
    }
}

/// Whether the running pod is a backend for `port` of `service_name`.
fn pod_backs_port(pod: &RunningPod, service_name: &str, port: u16) -> bool {
    let mut ports = std::collections::BTreeSet::new();
    match &pod.resource {
        Resource::Deployment(dep) => {
            collect_ports(&dep.def.lock().pod.lock(), service_name, &mut ports)
        }
        Resource::Job(job) => collect_ports(&job.def.lock().pod.lock(), service_name, &mut ports),
        _ => {}
    }
    pod.serves(service_name) && ports.contains(&port)
}

fn pod_def_backs_service(pod: &PodDef, service_name: &str) -> bool {
    pod.tcp_bindings
        .iter()
        .any(|b| b.service_port.service.name().as_str() == service_name)
        || pod
            .udp_bindings
            .iter()
            .any(|b| b.service_port.service.name().as_str() == service_name)
        || pod
            .http_bindings
            .iter()
            .any(|b| b.route.http.service.name.as_str() == service_name)
}

#[cfg(test)]
mod tests {
    use seedling_protocol::names::SiteServiceName;

    use super::*;
    use crate::runtime::site_services::{SiteServiceEndpoint, SiteServiceProtocol};

    type Observed = (ResourceInstance, &'static str, serde_json::Value);

    fn built(endpoint_ports: &[u16]) -> (Vec<ServiceRoute>, Vec<Observed>) {
        let app_name = AppName::new_unchecked("demo");
        let (app, err) = crate::runtime::apps::evaluate_script(
            &app_name,
            r#"
            let db = app.external_service("database");
            app.deployment("web").image("docker.io/library/nginx:1")
                .mount(db.port(5432))
                .mount(db.port(6379));
            "#,
            &std::collections::BTreeMap::new(),
            &crate::ScriptLimits::default(),
        );
        assert!(err.is_none(), "{err:?}");
        let site = SiteServiceName::new_unchecked("shared-db".to_owned());
        let mut snapshot = ExternalServiceSnapshot::default();
        snapshot.mappings.insert(
            (
                app_name.clone(),
                ExternalServiceName::new_unchecked("database".to_owned()),
            ),
            ServiceRef::Site { name: site.clone() },
        );
        snapshot.site_endpoints.insert(
            site,
            endpoint_ports
                .iter()
                .map(|port| SiteServiceEndpoint {
                    service_port: *port,
                    protocol: SiteServiceProtocol::Tcp,
                    remote_host: "2001:db8::10".to_owned(),
                    remote_port: *port,
                    node_id: None,
                })
                .collect(),
        );
        let lookup = crate::runtime::site_services::resolve::EmptyLookup;
        build(
            &DesiredState::default(),
            &app.def.load(),
            &"fd5e:ed11:9000::/48".parse().unwrap(),
            &crate::runtime::EphemeralInstanceRegistry::new(),
            &[],
            &app_name,
            &HashMap::new(),
            Some(&snapshot),
            &ResolveCtx {
                nat64_active: false,
                has_ipv6_egress: true,
                resolver: &lookup,
                untrusted: None,
            },
        )
        .expect("builds")
    }

    fn health(endpoint_ports: &[u16]) -> Vec<&'static str> {
        let (_, observations) = built(endpoint_ports);
        observations
            .into_iter()
            .filter(|(i, k, _)| {
                i.kind == ResourceKind::ExternalService && k.starts_with("backend_")
            })
            .map(|(_, k, _)| k)
            .collect()
    }

    // spec: LCY#services
    #[test]
    fn an_external_service_is_healthy_only_while_every_mounted_port_has_a_backend() {
        assert_eq!(health(&[5432]), ["backend_lost"]);
        assert_eq!(health(&[5432, 6379]), ["backend_healthy"]);
    }

    // spec: SITE#external-mappings
    #[test]
    fn a_machine_with_several_ports_is_one_hop_of_the_route() {
        let (routes, _) = built(&[5432, 6379]);
        let backends: Vec<_> = routes.iter().map(|route| &route.backends).collect();
        assert_eq!(backends, [&["2001:db8::10".parse::<Ipv6Addr>().unwrap()]]);
    }
}
