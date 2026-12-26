use std::net::Ipv6Addr;

use ipnet::Ipv6Net;
use seedling_protocol::names::{AppName, ExternalServiceName, ServiceRef};

use super::services::{AppService, ServicesByApp};
use crate::{
    defs::{
        app::AppDef,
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
    app_name: &AppName,
    services_by_app: &ServicesByApp,
    ext_snapshot: Option<&ExternalServiceSnapshot>,
    resolve_ctx: &ResolveCtx<'_>,
    proxy: Option<Ipv6Addr>,
) -> Result<
    (
        Vec<ServiceRoute>,
        Vec<(ResourceInstance, &'static str, serde_json::Value)>,
    ),
    RegistryError,
> {
    let mut observations: Vec<(ResourceInstance, &'static str, serde_json::Value)> = Vec::new();
    let mut routes: Vec<ServiceRoute> = Vec::new();

    let service_of = |app: &AppName, name: &str| {
        services_by_app
            .get(app)
            .and_then(|services| services.named(name))
    };
    // spec: INFRA#service-translation
    // An HTTP service is routed by the proxy whether or not a pod backs it:
    // a blackhole refuses the host's own connections ahead of translation, and
    // the proxy has an answer for them.
    let addresses = |service: Option<&AppService>| match service {
        Some(service) if service.service.is_http() => proxy.into_iter().collect(),
        Some(service) => service.pod_addresses(),
        None => Vec::new(),
    };

    for resource in snapshot.resources.values() {
        let svc_name = match resource {
            Resource::Service(s) => s.name.as_str(),
            _ => continue,
        };
        let service = service_of(app_name, svc_name);
        let svc_instance =
            registry.get_or_create_singleton(app_name, ResourceKind::Service, Some(svc_name))?;
        let service_ip = registry.service_address(node_prefix, &svc_instance)?;

        let backends = addresses(service);

        // Always install a route, even with no backends: the data plane
        // converts an empty backends list to a blackhole /128 so that
        // connections fail fast (RST) rather than timing out.
        routes.push(ServiceRoute {
            service_ip,
            backends,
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
        let ready = service.is_some_and(AppService::is_ready);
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
            }) => addresses(service_of(target_app, target_svc.as_str())),
            Some(ServiceRef::Site { name: site_name }) => ext_snapshot
                .site_endpoints
                .get(site_name)
                .map(|eps| {
                    let mut out: Vec<Ipv6Addr> = Vec::new();
                    for e in eps {
                        if let ResolveOutcome::Routable(addrs) =
                            resolve_endpoint(&e.remote_host, resolve_ctx)
                        {
                            out.extend(addrs);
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
            backends,
        });
        // spec: LCY#services
        // Ready while the app's service, or an endpoint of the site service
        // at the external service's port, can answer.
        let ready = match target {
            None => false,
            Some(ServiceRef::App {
                app: target_app,
                service: target_svc,
            }) => service_of(target_app, target_svc.as_str()).is_some_and(AppService::is_ready),
            Some(ServiceRef::Site { name: site_name }) => ext_snapshot
                .site_endpoints
                .get(site_name)
                .is_some_and(|eps| {
                    eps.iter().any(|e| {
                        e.service_port == ext.port.get()
                            && matches!(
                                resolve_endpoint(&e.remote_host, resolve_ctx),
                                ResolveOutcome::Routable(_)
                            )
                    })
                }),
        };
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

#[cfg(test)]
mod tests {
    use seedling_protocol::names::SiteServiceName;

    use super::*;
    use crate::{
        runtime::site_services::{SiteServiceEndpoint, SiteServiceProtocol},
        system::reconcile::services::AppServices,
    };

    fn health(endpoint_ports: &[u16]) -> Vec<&'static str> {
        let app_name = AppName::new_unchecked("demo");
        let (app, err) = crate::runtime::apps::evaluate_script(
            &app_name,
            r#"
            let db = app.external_service("database", 5432);
            app.deployment("web").image("docker.io/library/nginx:1").mount(db);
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
                })
                .collect(),
        );
        let lookup = crate::runtime::site_services::resolve::EmptyLookup;
        let (_, observations) = build(
            &DesiredState::default(),
            &app.def.load(),
            &"fd5e:ed11:9000::/48".parse().unwrap(),
            &crate::runtime::EphemeralInstanceRegistry::new(),
            &app_name,
            &ServicesByApp::new(),
            Some(&snapshot),
            &ResolveCtx {
                nat64_active: false,
                has_ipv6_egress: true,
                resolver: &lookup,
            },
            None,
        )
        .expect("builds");
        observations
            .into_iter()
            .filter(|(i, k, _)| {
                i.kind == ResourceKind::ExternalService && k.starts_with("backend_")
            })
            .map(|(_, k, _)| k)
            .collect()
    }

    // spec: INFRA#service-translation
    #[test]
    fn an_http_service_is_routed_by_the_proxy_with_no_pod_to_back_it() {
        let app_name = AppName::new_unchecked("demo");
        let app = crate::tests::run_test_script_app(
            r#"app.service("web", 80).http(); app.service("raw", 80);"#,
        );
        let def = app.def.load();
        let services = ServicesByApp::from([(app_name.clone(), AppServices::collect(&def, &[]))]);
        let lookup = crate::runtime::site_services::resolve::EmptyLookup;
        let routed = |proxy: Option<Ipv6Addr>| {
            let (routes, _) = build(
                &DesiredState::default(),
                &def,
                &"fd5e:ed11:9000::/48".parse().unwrap(),
                &crate::runtime::EphemeralInstanceRegistry::new(),
                &app_name,
                &services,
                Some(&ExternalServiceSnapshot::default()),
                &ResolveCtx {
                    nat64_active: false,
                    has_ipv6_egress: true,
                    resolver: &lookup,
                },
                proxy,
            )
            .expect("builds");
            assert_eq!(routes.len(), 2);
            routes
                .into_iter()
                .flat_map(|r| r.backends)
                .collect::<Vec<_>>()
        };
        let proxy = "fd5e:ed11:9000:ff00::2".parse().unwrap();
        assert_eq!(routed(Some(proxy)), [proxy], "and the raw service by none");
        assert!(routed(None).is_empty());
    }

    // spec: LCY#services
    #[test]
    fn an_external_service_is_healthy_only_while_an_endpoint_has_its_port() {
        assert_eq!(health(&[6379]), ["backend_lost"]);
        assert_eq!(health(&[6379, 5432]), ["backend_healthy"]);
    }
}
