use std::{
    collections::{BTreeSet, HashMap},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4},
};

use ipnet::Ipv6Net;
use seedling_protocol::names::{
    AppName, AppServiceName, ExternalServiceName, PostgresClusterName, ServiceRef, SiteServiceName,
};

use super::{
    RunningPod,
    listeners::ListenerPort,
    services::{AppServices, PoolKey, ServicesByApp},
};
use crate::{
    defs::{
        postgres::PostgresMount,
        resource::{Resource, ResourceKind},
        service::{BoundService, ServiceId},
    },
    runtime::{
        InstanceRegistry,
        external_service_mappings::ExternalServiceSnapshot,
        postgres::paths::PORT as POSTGRES_PORT,
        registry::RegistryError,
        site_services::{
            SiteServiceProtocol,
            resolve::{ResolveCtx, ResolveOutcome, resolve_endpoint},
        },
    },
    system::types::{
        ForwardProto, HttpServiceRef, IngressRule, L4Proto, MountRule, ProxyConfig,
        ProxyListenerProto, ServiceDnatRule,
    },
};

/// Per-app map from a service and a protocol to where that traffic of it goes,
/// as `(address, port)`.
pub(crate) type AppBackendMap = HashMap<(ServiceId, ForwardProto), Vec<(Ipv6Addr, u16)>>;

/// Where the proxy serves each HTTP service it does.
#[derive(Debug, Clone)]
pub(crate) struct ProxyTargets {
    proxy: Ipv6Addr,
    ports: HashMap<HttpServiceRef, u16>,
}

impl ProxyTargets {
    /// The listeners of `config`, on the proxy at `proxy`.
    pub fn of(proxy: Ipv6Addr, config: &ProxyConfig) -> Self {
        Self {
            proxy,
            ports: config
                .service_listeners
                .iter()
                .map(|l| (l.service.clone(), l.port))
                .collect(),
        }
    }

    fn port(&self, app: &AppName, service: &ServiceId) -> Option<u16> {
        self.ports
            .get(&HttpServiceRef {
                app: app.clone(),
                service: service.clone(),
            })
            .copied()
    }
}

/// Where the traffic of each of an app's services goes: to the proxy for an
/// HTTP service, whether or not any pod backs it, and to the pods in its pools
/// for any other. An HTTP service the proxy does not serve goes nowhere.
// spec: INFRA#service-translation
// spec: INFRA#mount-endpoint-addressing
fn backend_map(app: &AppName, services: &AppServices, targets: &ProxyTargets) -> AppBackendMap {
    let mut map = AppBackendMap::new();
    for (id, service) in services.iter() {
        if service.service.is_http() {
            if let Some(port) = targets.port(app, id) {
                map.insert((id.clone(), ForwardProto::Tcp), vec![(targets.proxy, port)]);
            }
            continue;
        }
        for (key, pool) in &service.pools {
            if let PoolKey::Protocol(proto) = key {
                map.insert((id.clone(), *proto), pool.backends.clone());
            }
        }
    }
    map
}

/// The listeners rules for these services send traffic to: those of the HTTP
/// services [`backend_map`] translates to the proxy, and no other.
///
/// A service that is no longer HTTP may still hold a listener the proxy
/// serves. No rule sends traffic there, so naming it would have it kept for
/// rules that do not exist, and kept for ever.
// spec: INFRA#service-translation
pub(super) fn listeners_named(
    services_by_app: &ServicesByApp,
    targets: &ProxyTargets,
) -> BTreeSet<ListenerPort> {
    services_by_app
        .iter()
        .flat_map(|(app, services)| services.iter().map(move |(id, service)| (app, id, service)))
        .filter(|(_, _, service)| service.service.is_http())
        .filter_map(|(app, id, _)| {
            let service = HttpServiceRef {
                app: app.clone(),
                service: id.clone(),
            };
            targets.ports.get(&service).map(|port| (service, *port))
        })
        .collect()
}

/// The redirection of each port the proxy serves to the proxy: TCP for what it
/// listens for over TCP, UDP for what it listens for over UDP, and both where
/// it listens for both.
///
/// Read from the configuration the proxy is given rather than from the
/// ingresses declared, so a port is forwarded only for the transports whose
/// claims were served: an ingress left out for a conflict forwards nothing, and
/// a DTLS ingress that lost its port leaves no UDP forwarded to the proxy.
// spec: INFRA#ingress-redirection
// spec: PRX#shared-ports
pub(super) fn build_ingress_rules(
    config: &ProxyConfig,
    caddy_ip: Ipv6Addr,
    caddy_v4: Ipv4Addr,
) -> Vec<IngressRule> {
    use std::collections::BTreeMap;

    let mut by_port: BTreeMap<u16, (bool, bool)> = BTreeMap::new();
    let mut serve = |port: u16, tcp: bool, udp: bool| {
        let served = by_port.entry(port).or_default();
        served.0 |= tcp;
        served.1 |= udp;
    };
    for listener in &config.listeners {
        match listener.proto {
            ProxyListenerProto::Http | ProxyListenerProto::Https => {
                serve(listener.port, true, false)
            }
            ProxyListenerProto::Quic => serve(listener.port, false, true),
        }
    }
    for route in &config.l4_routes {
        match route.proto {
            L4Proto::Tcp => serve(route.port, true, false),
            L4Proto::Udp => serve(route.port, false, true),
        }
    }
    for route in &config.dtls_routes {
        serve(route.port, false, true);
    }

    by_port
        .into_iter()
        .map(|(port, (tcp, udp))| IngressRule {
            external_port: port,
            proto: match (tcp, udp) {
                (true, true) => ForwardProto::Both,
                (false, true) => ForwardProto::Udp,
                _ => ForwardProto::Tcp,
            },
            caddy_v6: SocketAddr::new(IpAddr::V6(caddy_ip), port),
            caddy_v4: SocketAddrV4::new(caddy_v4, port),
        })
        .collect()
}

// spec: INFRA#service-translation
pub(super) fn build_service_dnat_rules(
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
    running_pods: &[RunningPod],
    app_name: &AppName,
    services: &AppServices,
    backends: &BackendView,
) -> Result<Vec<ServiceDnatRule>, RegistryError> {
    let mut rules = Vec::new();

    for (id, service) in services.iter() {
        // An anonymous service is reached through mounts alone: it has no name
        // to hold an address under.
        let ServiceId::Named(name) = id else {
            continue;
        };
        for proto in [ForwardProto::Tcp, ForwardProto::Udp] {
            let to = backends.app_backends(app_name, id, proto);
            if to.is_empty() {
                continue;
            }
            let instance =
                registry.get_or_create_singleton(app_name, ResourceKind::Service, Some(name))?;
            rules.push(ServiceDnatRule {
                service_ip: registry.service_address(node_prefix, &instance)?,
                service_port: service.service.port.get(),
                backends: to,
                proto,
            });
        }
    }

    // spec: SITE#external-mappings
    // spec: SVC#external-services
    // An external service's mounted ports are resolved through the
    // operator-configured mapping table: the slot gets its own stable service
    // IP, backends come from either the target app's service or from the
    // site service's endpoints.
    // spec: SITE#unreadable-site-services
    // Without the mappings and site services an external service's rules are
    // unknown, and the caller withholds the rules.
    for (ext_name, svc_port, proto) in collect_external_mounts(running_pods) {
        let Some(target) = backends.mappings.get(&(app_name.clone(), ext_name.clone())) else {
            continue;
        };
        let resolved_backends = backends.external_backends(target, svc_port, proto);
        let svc_instance = registry.get_or_create_singleton(
            app_name,
            ResourceKind::ExternalService,
            Some(ext_name.as_str()),
        )?;
        let service_ip = registry.service_address(node_prefix, &svc_instance)?;
        rules.push(ServiceDnatRule {
            service_ip,
            service_port: svc_port,
            backends: resolved_backends,
            proto,
        });
    }

    Ok(rules)
}

/// The services a running pod mounts.
pub(super) fn pod_service_mounts(pod: &RunningPod) -> Vec<BoundService> {
    match &pod.resource {
        Resource::Deployment(dep) => dep.def.lock().pod.lock().service_mounts.clone(),
        Resource::Job(job) => job.def.lock().pod.lock().service_mounts.clone(),
        _ => Vec::new(),
    }
}

/// The Postgres databases a running pod mounts.
// spec: PGDB#mounting
fn pod_postgres_mounts(pod: &RunningPod) -> Vec<PostgresMount> {
    match &pod.resource {
        Resource::Deployment(dep) => dep.def.lock().pod.lock().postgres_mounts.clone(),
        Resource::Job(job) => job.def.lock().pod.lock().postgres_mounts.clone(),
        _ => Vec::new(),
    }
}

/// Walk a running app's pods and collect the external-service ports they
/// mount as `(slot name, service port, transport protocol)` triples,
/// de-duplicated so we emit at most one DNAT rule per slot+port+proto. A
/// mount names no protocol, so each mounted port is collected for both.
// spec: SVC#external-services
fn collect_external_mounts(
    running_pods: &[RunningPod],
) -> std::collections::HashSet<(ExternalServiceName, u16, ForwardProto)> {
    let mut out = std::collections::HashSet::new();
    for pod in running_pods {
        for mount in pod_service_mounts(pod) {
            if let BoundService::External(ext) = &mount {
                for proto in [ForwardProto::Tcp, ForwardProto::Udp] {
                    out.insert((
                        ExternalServiceName::new_unchecked(ext.name.as_str().to_owned()),
                        ext.port.get(),
                        proto,
                    ));
                }
            }
        }
    }
    out
}

/// The backends translations route to, as one rule build sees them: each
/// app's routing pools, the external service mappings, and each site
/// service's endpoints resolved to addresses.
///
/// The reconciler keeps the view of its last applied rules, from which a shell
/// session's mount translations are built and rebuilt.
#[derive(Debug, Default)]
pub struct BackendView {
    by_app: HashMap<AppName, AppBackendMap>,
    mappings: HashMap<(AppName, ExternalServiceName), ServiceRef>,
    site_endpoints: HashMap<SiteServiceName, Vec<ResolvedEndpoint>>,
    postgres: HashMap<(AppName, String), PostgresClusterName>,
}

/// A site service endpoint and the addresses it resolved to.
#[derive(Debug)]
struct ResolvedEndpoint {
    service_port: u16,
    protocol: SiteServiceProtocol,
    addrs: Vec<(Ipv6Addr, u16)>,
}

impl BackendView {
    /// The view of the apps' services, and of the external services `snapshot`
    /// maps. Without a snapshot no external service has backends.
    pub(super) fn collect(
        services_by_app: &ServicesByApp,
        targets: &ProxyTargets,
        snapshot: Option<&ExternalServiceSnapshot>,
        resolve_ctx: &ResolveCtx<'_>,
    ) -> Self {
        Self::new(
            services_by_app
                .iter()
                .map(|(app, services)| (app.clone(), backend_map(app, services, targets)))
                .collect(),
            snapshot,
            resolve_ctx,
        )
    }

    // spec: SITE#endpoint-addressing
    pub(crate) fn new(
        by_app: HashMap<AppName, AppBackendMap>,
        snapshot: Option<&ExternalServiceSnapshot>,
        resolve_ctx: &ResolveCtx<'_>,
    ) -> Self {
        let Some(snapshot) = snapshot else {
            return Self {
                by_app,
                ..Self::default()
            };
        };
        let site_endpoints = snapshot
            .site_endpoints
            .iter()
            .map(|(name, endpoints)| {
                let resolved = endpoints
                    .iter()
                    .map(|ep| ResolvedEndpoint {
                        service_port: ep.service_port,
                        protocol: ep.protocol,
                        addrs: match resolve_endpoint(&ep.remote_host, resolve_ctx) {
                            ResolveOutcome::Routable(addrs) => addrs
                                .into_iter()
                                .map(|addr| (addr, ep.remote_port))
                                .collect(),
                            _ => Vec::new(),
                        },
                    })
                    .collect();
                (name.clone(), resolved)
            })
            .collect();
        Self {
            by_app,
            mappings: snapshot.mappings.clone(),
            site_endpoints,
            postgres: snapshot.postgres.clone(),
        }
    }

    /// The backends of `app`'s own `service` over `proto`.
    fn app_backends(
        &self,
        app: &AppName,
        service: &ServiceId,
        proto: ForwardProto,
    ) -> Vec<(Ipv6Addr, u16)> {
        self.by_app
            .get(app)
            .and_then(|m| m.get(&(service.clone(), proto)))
            .cloned()
            .unwrap_or_default()
    }

    /// The backends of `app`'s mount of `mount` over `proto`.
    fn mount_backends(
        &self,
        app: &AppName,
        mount: &BoundService,
        proto: ForwardProto,
    ) -> Vec<(Ipv6Addr, u16)> {
        match mount {
            BoundService::App(svc) => self.app_backends(app, &svc.id(), proto),
            // spec: SVC#external-services
            // spec: SITE#unreadable-site-services — unknown without the
            // mappings, and the caller withholds the rules.
            BoundService::External(ext) => self
                .mappings
                .get(&(
                    app.clone(),
                    ExternalServiceName::new_unchecked(ext.name.as_str().to_owned()),
                ))
                .map(|target| self.external_backends(target, ext.port.get(), proto))
                .unwrap_or_default(),
        }
    }

    /// The backends of `app`'s mount of the Postgres database `mount`: the
    /// `postgres` service of the cluster the database is mapped to, which is
    /// where an external service mapped to that service would reach.
    // spec: PGDB#mounting
    // spec: INFRA#mount-endpoint-addressing
    fn postgres_backends(&self, app: &AppName, mount: &PostgresMount) -> Vec<(Ipv6Addr, u16)> {
        let Some(cluster) = self
            .postgres
            .get(&(app.clone(), mount.database.as_str().to_owned()))
        else {
            return Vec::new();
        };
        self.external_backends(
            &ServiceRef::App {
                app: cluster.key(),
                service: AppServiceName::new_unchecked("postgres"),
            },
            POSTGRES_PORT,
            ForwardProto::Tcp,
        )
    }

    /// Turn a mapping target into the `(backend_ip, backend_port)` list that
    /// DNAT should round-robin over. `svc_port` is the external service's own
    /// port, which picks among a site service's endpoints; an app's service has
    /// one port, so it is reached whatever number the external service has.
    /// Empty when the target is offline or no endpoint matches; the DNAT rule
    /// is still installed (the empty backend list blackholes traffic, surfacing
    /// the misconfiguration as a connection failure rather than a silent drop).
    // spec: SITE#endpoint-addressing
    fn external_backends(
        &self,
        target: &ServiceRef,
        svc_port: u16,
        proto: ForwardProto,
    ) -> Vec<(Ipv6Addr, u16)> {
        match target {
            ServiceRef::App {
                app: target_app,
                service: target_svc,
            } => self.app_backends(target_app, &ServiceId::named(target_svc.as_str()), proto),
            ServiceRef::Site { name: site_name } => self
                .site_endpoints
                .get(site_name)
                .map(|eps| {
                    eps.iter()
                        .filter(|ep| {
                            ep.service_port == svc_port && protocols_match(ep.protocol, proto)
                        })
                        .flat_map(|ep| ep.addrs.iter().copied())
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

/// Site endpoints declare their own protocol at the application layer (tcp /
/// udp / http). At the nftables layer we only care whether it's TCP- or
/// UDP-based, so http endpoints match TCP bindings.
fn protocols_match(site_proto: SiteServiceProtocol, fwd_proto: ForwardProto) -> bool {
    matches!(
        (site_proto, fwd_proto),
        (
            SiteServiceProtocol::Tcp | SiteServiceProtocol::Http,
            ForwardProto::Tcp
        ) | (SiteServiceProtocol::Udp, ForwardProto::Udp)
            | (_, ForwardProto::Both)
    )
}

/// The mount translations of every running pod of `app_name`.
pub(super) fn build_mount_rules(
    running_pods: &[RunningPod],
    app_name: &AppName,
    backends: &BackendView,
) -> Vec<MountRule> {
    running_pods
        .iter()
        .flat_map(|pod| {
            mount_rules(
                backends,
                app_name,
                pod.pod_prefix,
                &pod_service_mounts(pod),
                &pod_postgres_mounts(pod),
            )
        })
        .collect()
}

/// The translations for one pod network, of `app`, mounting `mounts`: a pod's
/// or a shell session's.
// spec: INFRA#mount-endpoint-addressing
pub fn mount_rules(
    backends: &BackendView,
    app: &AppName,
    pod_prefix: Ipv6Net,
    mounts: &[BoundService],
    postgres: &[PostgresMount],
) -> Vec<MountRule> {
    let mount_addr = crate::system::translate::proxy::node_mount_addr(&pod_prefix);
    let mut rules = Vec::new();
    // spec: PGDB#mounting
    for mount in postgres {
        let svc_backends = backends.postgres_backends(app, mount);
        if svc_backends.is_empty() {
            continue;
        }
        rules.push(MountRule {
            pod_prefix,
            mount_addr,
            mount_port: mount.port().get(),
            backends: svc_backends,
            proto: ForwardProto::Tcp,
        });
    }
    for mount in mounts {
        // A service may carry TCP, UDP or both at its one port.
        for proto in [ForwardProto::Tcp, ForwardProto::Udp] {
            let svc_backends = backends.mount_backends(app, mount, proto);
            if svc_backends.is_empty() {
                continue;
            }
            rules.push(MountRule {
                pod_prefix,
                mount_addr,
                mount_port: mount.port().get(),
                backends: svc_backends,
                proto,
            });
        }
    }
    rules
}

#[cfg(test)]
mod tests {
    use seedling_protocol::names::{AppName, AppServiceName, PostgresClusterName};

    use super::*;
    use crate::{
        runtime::site_services::{SiteServiceEndpoint, resolve::StaticHostnameLookup},
        system::types::{DtlsRoute, L4Route, ProxyListener, ServiceListener},
    };

    fn ipv6(s: &str) -> Ipv6Addr {
        s.parse().unwrap()
    }

    fn snapshot_with_site(
        site_name: &str,
        endpoints: Vec<SiteServiceEndpoint>,
    ) -> ExternalServiceSnapshot {
        let mut s = ExternalServiceSnapshot::default();
        s.site_endpoints
            .insert(SiteServiceName::new(site_name).unwrap(), endpoints);
        s
    }

    fn empty_resolver() -> StaticHostnameLookup {
        StaticHostnameLookup::new()
    }

    fn ctx<'a>(resolver: &'a StaticHostnameLookup) -> ResolveCtx<'a> {
        ResolveCtx {
            nat64_active: true,
            has_ipv6_egress: true,
            resolver,
        }
    }

    // spec: SVC#external-services
    // spec: INFRA#mount-endpoint-addressing
    #[test]
    fn a_mounted_external_service_reaches_its_mapped_endpoint() {
        let app_def = crate::tests::run_test_script_app(
            r#"
            let db = app.external_service("database", 5432);
            app.deployment("web").image("ghcr.io/example/web:1").mount(db);
        "#,
        )
        .def
        .load_full();
        let web = app_def
            .resources
            .iter()
            .find(|(id, _)| id.name.as_str() == "web")
            .map(|(_, r)| r.clone())
            .unwrap();
        let app = AppName::new_unchecked("demo");
        let pod = RunningPod {
            instance: crate::runtime::identity::ResourceInstance::new_singleton(
                app.clone(),
                ResourceKind::Deployment,
                "web",
            ),
            pod_prefix: "fd00:1:2:3::/64".parse().unwrap(),
            pod_ip: ipv6("fd00:1:2:3::2"),
            resource: web,
            observed_healthy: true,
            stopped_services: Default::default(),
        };

        let site = SiteServiceName::new("postgres-prod").unwrap();
        let mut snap = snapshot_with_site(
            site.as_str(),
            vec![SiteServiceEndpoint {
                service_port: 5432,
                protocol: SiteServiceProtocol::Tcp,
                remote_host: "fd5e::1".into(),
                remote_port: 6432,
            }],
        );
        snap.mappings.insert(
            (app.clone(), ExternalServiceName::new_unchecked("database")),
            ServiceRef::Site { name: site },
        );
        let resolver = empty_resolver();
        let pods = [pod];

        let view = BackendView::new(HashMap::new(), Some(&snap), &ctx(&resolver));
        let mounts = build_mount_rules(&pods, &app, &view);
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].mount_port, 5432);
        assert_eq!(mounts[0].backends, vec![(ipv6("fd5e::1"), 6432)]);

        let registry = crate::runtime::registry::EphemeralInstanceRegistry::new();
        let dnat = build_service_dnat_rules(
            &"fd00:1::/48".parse().unwrap(),
            &registry,
            &pods,
            &app,
            &AppServices::default(),
            &view,
        )
        .unwrap();
        let tcp = dnat
            .iter()
            .find(|r| r.proto == ForwardProto::Tcp)
            .expect("the external service's address routes to its endpoint");
        assert_eq!(tcp.service_port, 5432);
        assert_eq!(tcp.backends, vec![(ipv6("fd5e::1"), 6432)]);
    }

    #[test]
    fn resolve_site_target_picks_endpoints_matching_port_and_protocol() {
        // Site has three endpoints across two ports; the binding is to
        // service_port 3000 / TCP, so only the two matching endpoints
        // should turn into DNAT backends.
        let site = SiteServiceName::new("postgres-prod").unwrap();
        let endpoints = vec![
            SiteServiceEndpoint {
                service_port: 3000,
                protocol: SiteServiceProtocol::Tcp,
                remote_host: "fd5e::1".into(),
                remote_port: 8080,
            },
            SiteServiceEndpoint {
                service_port: 3000,
                protocol: SiteServiceProtocol::Tcp,
                remote_host: "fd5e::2".into(),
                remote_port: 8080,
            },
            SiteServiceEndpoint {
                service_port: 4000,
                protocol: SiteServiceProtocol::Tcp,
                remote_host: "fd5e::1".into(),
                remote_port: 4000,
            },
        ];
        let snap = snapshot_with_site(site.as_str(), endpoints);

        let backends = BackendView::new(HashMap::new(), Some(&snap), &ctx(&empty_resolver()))
            .external_backends(&ServiceRef::Site { name: site }, 3000, ForwardProto::Tcp);
        let mut sorted = backends;
        sorted.sort();
        assert_eq!(
            sorted,
            vec![(ipv6("fd5e::1"), 8080), (ipv6("fd5e::2"), 8080)]
        );
    }

    #[test]
    fn resolve_site_target_drops_non_ipv6_remote_hosts() {
        // Defence in depth: if a DNS name or IPv4 literal somehow lands in
        // the DB, the resolver silently skips it (the DNAT rule then has
        // zero backends and blackholes, surfacing the misconfiguration).
        let site = SiteServiceName::new("legacy-mix").unwrap();
        let endpoints = vec![
            SiteServiceEndpoint {
                service_port: 80,
                protocol: SiteServiceProtocol::Http,
                remote_host: "example.com".into(),
                remote_port: 80,
            },
            SiteServiceEndpoint {
                service_port: 80,
                protocol: SiteServiceProtocol::Http,
                remote_host: "fd5e::42".into(),
                remote_port: 80,
            },
        ];
        let snap = snapshot_with_site(site.as_str(), endpoints);

        let backends = BackendView::new(HashMap::new(), Some(&snap), &ctx(&empty_resolver()))
            .external_backends(&ServiceRef::Site { name: site }, 80, ForwardProto::Tcp);
        assert_eq!(backends, vec![(ipv6("fd5e::42"), 80)]);
    }

    #[test]
    fn resolve_app_target_looks_up_backend_map() {
        // App target resolution: the external slot points at another app's
        // native service; the resolver reaches into the pre-computed
        // per-app backend map.
        let mut backends = HashMap::new();
        let mut inner = AppBackendMap::new();
        inner.insert(
            (ServiceId::named("api"), ForwardProto::Tcp),
            vec![(ipv6("fd5e::aa"), 9000), (ipv6("fd5e::bb"), 9000)],
        );
        backends.insert(AppName::new("other-app").unwrap(), inner);

        let snap = ExternalServiceSnapshot::default();
        let resolved = BackendView::new(backends.clone(), Some(&snap), &ctx(&empty_resolver()))
            .external_backends(
                &ServiceRef::App {
                    app: AppName::new("other-app").unwrap(),
                    service: AppServiceName::new("api").unwrap(),
                },
                // The external service's own port, which is not the target's.
                443,
                ForwardProto::Tcp,
            );
        assert_eq!(
            resolved,
            vec![(ipv6("fd5e::aa"), 9000), (ipv6("fd5e::bb"), 9000)]
        );
    }

    #[test]
    fn resolve_site_target_synthesises_nat64_for_ipv4_literal() {
        // spec: SITE#endpoint-addressing
        // An IPv4 literal endpoint is routed via NAT64 when active. The
        // synthesised IPv6 address must match RFC 6052 (64:ff9b::a.b.c.d).
        let site = SiteServiceName::new("legacy-v4").unwrap();
        let endpoints = vec![SiteServiceEndpoint {
            service_port: 5432,
            protocol: SiteServiceProtocol::Tcp,
            remote_host: "192.0.2.10".into(),
            remote_port: 5432,
        }];
        let snap = snapshot_with_site(site.as_str(), endpoints);

        let backends = BackendView::new(HashMap::new(), Some(&snap), &ctx(&empty_resolver()))
            .external_backends(
                &ServiceRef::Site { name: site.clone() },
                5432,
                ForwardProto::Tcp,
            );
        assert_eq!(backends, vec![(ipv6("64:ff9b::c000:20a"), 5432)]);

        // Same input, NAT64 disabled, returns no backends.
        let resolver = empty_resolver();
        let no_nat64 = ResolveCtx {
            nat64_active: false,
            has_ipv6_egress: true,
            resolver: &resolver,
        };
        let backends = BackendView::new(HashMap::new(), Some(&snap), &no_nat64).external_backends(
            &ServiceRef::Site { name: site },
            5432,
            ForwardProto::Tcp,
        );
        assert!(backends.is_empty());
    }

    #[test]
    fn resolve_returns_empty_when_target_missing() {
        let snap = ExternalServiceSnapshot::default();
        let empty = BackendView::new(HashMap::new(), Some(&snap), &ctx(&empty_resolver()))
            .external_backends(
                &ServiceRef::Site {
                    name: SiteServiceName::new("ghost").unwrap(),
                },
                1234,
                ForwardProto::Tcp,
            );
        assert!(empty.is_empty());
    }

    #[test]
    fn protocol_matching() {
        assert!(protocols_match(SiteServiceProtocol::Tcp, ForwardProto::Tcp));
        assert!(protocols_match(
            SiteServiceProtocol::Http,
            ForwardProto::Tcp
        ));
        assert!(protocols_match(SiteServiceProtocol::Udp, ForwardProto::Udp));
        assert!(!protocols_match(
            SiteServiceProtocol::Tcp,
            ForwardProto::Udp
        ));
        assert!(!protocols_match(
            SiteServiceProtocol::Udp,
            ForwardProto::Tcp
        ));
        assert!(protocols_match(
            SiteServiceProtocol::Tcp,
            ForwardProto::Both
        ));
    }

    fn listener(port: u16, proto: ProxyListenerProto) -> ProxyListener {
        ProxyListener { port, proto }
    }

    fn rules_for(config: &ProxyConfig) -> Vec<(u16, ForwardProto)> {
        build_ingress_rules(config, ipv6("fd5e::ff"), "10.89.255.2".parse().unwrap())
            .into_iter()
            .map(|r| (r.external_port, r.proto))
            .collect()
    }

    // spec: INFRA#ingress-redirection
    #[test]
    fn every_redirected_port_goes_to_both_of_the_proxys_addresses_at_that_port() {
        let config = ProxyConfig {
            listeners: vec![
                listener(80, ProxyListenerProto::Http),
                listener(443, ProxyListenerProto::Https),
            ],
            ..Default::default()
        };
        let v4: Ipv4Addr = "10.89.255.2".parse().unwrap();
        let rules = build_ingress_rules(&config, ipv6("fd5e::ff"), v4);
        assert_eq!(rules.len(), 2);
        for rule in rules {
            assert_eq!(
                rule.caddy_v6,
                SocketAddr::new(IpAddr::V6(ipv6("fd5e::ff")), rule.external_port)
            );
            assert_eq!(rule.caddy_v4, SocketAddrV4::new(v4, rule.external_port));
        }
    }

    // spec: PRX#plaintext-ingresses
    #[test]
    fn tls_http_ingress_forwards_tcp_and_udp() {
        // HTTPS serves HTTP/3 over UDP, so both transports are forwarded.
        let config = ProxyConfig {
            listeners: vec![
                listener(443, ProxyListenerProto::Https),
                listener(443, ProxyListenerProto::Quic),
            ],
            ..Default::default()
        };
        assert_eq!(rules_for(&config), vec![(443, ForwardProto::Both)]);
    }

    // spec: PRX#plaintext-ingresses
    #[test]
    fn plaintext_http_ingress_forwards_tcp_only() {
        let config = ProxyConfig {
            listeners: vec![listener(80, ProxyListenerProto::Http)],
            ..Default::default()
        };
        assert_eq!(
            rules_for(&config),
            vec![(80, ForwardProto::Tcp)],
            "a plaintext HTTP ingress serves no UDP, so none should be forwarded"
        );
    }

    // spec: INFRA#ingress-redirection
    #[test]
    fn a_dtls_ingress_redirects_udp_alone() {
        let config = ProxyConfig {
            dtls_routes: vec![DtlsRoute {
                port: 5684,
                hostname: "voip.example.com".to_owned(),
                upstream: "[fd5e::1]:5684".to_owned(),
                ingress: "voip.example.com:5684".to_owned(),
            }],
            ..Default::default()
        };
        assert_eq!(rules_for(&config), vec![(5684, ForwardProto::Udp)]);
    }

    // spec: INFRA#ingress-redirection
    #[test]
    fn layer_4_routes_are_redirected_by_their_transport() {
        let route = |port, proto| L4Route {
            port,
            proto,
            upstreams: vec!["[fd5e::1]:1".to_owned()],
            http_service: None,
            terminate_tls: false,
            hostname: None,
        };
        let config = ProxyConfig {
            l4_routes: vec![
                route(5353, L4Proto::Udp),
                route(5432, L4Proto::Tcp),
                route(8000, L4Proto::Tcp),
                route(8000, L4Proto::Udp),
            ],
            ..Default::default()
        };
        assert_eq!(
            rules_for(&config),
            vec![
                (5353, ForwardProto::Udp),
                (5432, ForwardProto::Tcp),
                (8000, ForwardProto::Both),
            ]
        );
    }

    // spec: PRX#shared-ports
    #[test]
    fn a_port_shared_by_several_ingresses_is_forwarded_once() {
        let config = ProxyConfig {
            listeners: vec![
                listener(443, ProxyListenerProto::Https),
                listener(443, ProxyListenerProto::Quic),
            ],
            l4_routes: vec![L4Route {
                port: 443,
                proto: L4Proto::Tcp,
                upstreams: vec!["[fd5e::1]:5432".to_owned()],
                http_service: None,
                terminate_tls: true,
                hostname: Some("db.example.com".to_owned()),
            }],
            ..Default::default()
        };
        assert_eq!(rules_for(&config), vec![(443, ForwardProto::Both)]);
    }

    // spec: SVC#routing
    // spec: INFRA#service-translation
    // spec: INFRA#mount-endpoint-addressing
    #[test]
    fn a_service_is_translated_at_its_one_port_for_each_protocol_pods_bind() {
        let app_def = crate::tests::run_test_script_app(
            r#"
            let dns = app.service("dns", 53);
            app.deployment("resolver").image("docker.io/library/unbound:1").udp(5300, dns);
            app.deployment("client").image("docker.io/library/busybox:1").mount(dns);
        "#,
        )
        .def
        .load_full();
        let app = AppName::new_unchecked("demo");
        let pods = ["resolver", "client"].map(|name| {
            let ip = format!("fd00:1:2:{}::2", name.len());
            crate::system::reconcile::services::tests::running(&app_def, name, &ip, true)
        });
        let services = AppServices::collect(&app_def, &pods);
        let view = BackendView::collect(
            &HashMap::from([(app.clone(), services.clone())]),
            &targets(&[]),
            None,
            &ctx(&empty_resolver()),
        );
        let resolver = vec![(ipv6("fd00:1:2:8::2"), 5300)];

        let registry = crate::runtime::registry::EphemeralInstanceRegistry::new();
        let dnat = build_service_dnat_rules(
            &"fd00:1::/48".parse().unwrap(),
            &registry,
            &pods,
            &app,
            &services,
            &view,
        )
        .unwrap();
        let translated: Vec<_> = dnat
            .iter()
            .map(|r| (r.service_port, r.proto, r.backends.clone()))
            .collect();
        assert_eq!(translated, [(53, ForwardProto::Udp, resolver.clone())]);

        let mounts: Vec<_> = build_mount_rules(&pods, &app, &view)
            .into_iter()
            .map(|r| (r.mount_port, r.proto, r.backends))
            .collect();
        assert_eq!(mounts, [(53, ForwardProto::Udp, resolver)]);
    }

    const PROXY: &str = "fd00:1:0:ff00::2";

    /// The proxy serving each of `served`, an app's service, at a port.
    fn targets(served: &[(&str, ServiceId, u16)]) -> ProxyTargets {
        ProxyTargets::of(
            ipv6(PROXY),
            &ProxyConfig {
                service_listeners: served
                    .iter()
                    .map(|(app, service, port)| ServiceListener {
                        service: HttpServiceRef {
                            app: AppName::new_unchecked(*app),
                            service: service.clone(),
                        },
                        port: *port,
                        service_port: 80,
                        routes: Vec::new(),
                    })
                    .collect(),
                ..Default::default()
            },
        )
    }

    fn definition(script: &str) -> std::sync::Arc<crate::defs::app::AppDef> {
        crate::tests::run_test_script_app(script).def.load_full()
    }

    // spec: INFRA#service-translation
    // spec: INFRA#mount-endpoint-addressing
    // spec: SITE#external-mappings
    #[test]
    fn an_http_service_goes_to_the_proxy_by_every_way_in_and_a_raw_one_to_its_pods() {
        let shop = AppName::new_unchecked("shop");
        let def = definition(
            r#"
            let web = app.service("web", 80).http();
            let raw = app.service("raw", 7000);
            app.deployment("site").image("docker.io/library/nginx:1").http(8080, web.route("/"));
            app.deployment("api").image("docker.io/library/nginx:1").http(8081, web.route("/api"));
            app.deployment("echo").image("docker.io/library/nginx:1").tcp(7001, raw).udp(7002, raw);
            app.deployment("client").image("docker.io/library/nginx:1").mount(web).mount(raw);
        "#,
        );
        let other = AppName::new_unchecked("other");
        let other_def = definition(
            r#"
            app.deployment("client").image("docker.io/library/nginx:1")
                .mount(app.external_service("shop-web", 8000));
        "#,
        );
        let running = |def: &crate::defs::app::AppDef, name: &str, ip: &str| {
            crate::system::reconcile::services::tests::running(def, name, ip, true)
        };
        let echo = running(&def, "echo", "fd00:1:0:3::2");
        let client = running(&def, "client", "fd00:1:0:4::2");
        let other_client = running(&other_def, "client", "fd00:1:0:5::2");
        let backed = vec![
            running(&def, "site", "fd00:1:0:1::2"),
            running(&def, "api", "fd00:1:0:2::2"),
            echo.clone(),
            client.clone(),
        ];

        let mut snap = ExternalServiceSnapshot::default();
        snap.mappings.insert(
            (
                other.clone(),
                ExternalServiceName::new_unchecked("shop-web"),
            ),
            ServiceRef::App {
                app: shop.clone(),
                service: AppServiceName::new_unchecked("web"),
            },
        );

        // With pods for each route, and with none for any.
        for pods in [backed, vec![echo, client]] {
            let services_by_app = HashMap::from([
                (shop.clone(), AppServices::collect(&def, &pods)),
                (
                    other.clone(),
                    AppServices::collect(&other_def, std::slice::from_ref(&other_client)),
                ),
            ]);
            let targets = targets(&[("shop", ServiceId::named("web"), 61000)]);
            let view = BackendView::collect(
                &services_by_app,
                &targets,
                Some(&snap),
                &ctx(&empty_resolver()),
            );
            assert_eq!(listeners_named(&services_by_app, &targets).len(), 1);

            let registry = crate::runtime::registry::EphemeralInstanceRegistry::new();
            let dnat = |app: &AppName, pods: &[RunningPod]| {
                let mut rules: Vec<_> = build_service_dnat_rules(
                    &"fd00:1::/48".parse().unwrap(),
                    &registry,
                    pods,
                    app,
                    &services_by_app[app],
                    &view,
                )
                .unwrap()
                .into_iter()
                .filter(|r| !r.backends.is_empty())
                .map(|r| (r.service_port, r.proto, r.backends))
                .collect();
                rules.sort();
                rules
            };
            let mounted = |app: &AppName, pod: &RunningPod| {
                let mut rules: Vec<_> = build_mount_rules(std::slice::from_ref(pod), app, &view)
                    .into_iter()
                    .map(|r| (r.mount_port, r.proto, r.backends))
                    .collect();
                rules.sort();
                rules
            };

            let expected = vec![
                (80, ForwardProto::Tcp, vec![(ipv6(PROXY), 61000)]),
                (7000, ForwardProto::Tcp, vec![(ipv6("fd00:1:0:3::2"), 7001)]),
                (7000, ForwardProto::Udp, vec![(ipv6("fd00:1:0:3::2"), 7002)]),
            ];
            assert_eq!(dnat(&shop, &pods), expected);
            assert_eq!(mounted(&shop, pods.last().unwrap()), expected);
            // At the external service's own port, whatever the service's is.
            let mapped = vec![(8000, ForwardProto::Tcp, vec![(ipv6(PROXY), 61000)])];
            assert_eq!(dnat(&other, std::slice::from_ref(&other_client)), mapped);
            assert_eq!(mounted(&other, &other_client), mapped);
        }
    }

    // spec: INFRA#service-translation
    #[test]
    fn an_http_service_the_proxy_cannot_serve_is_left_out_of_the_rules() {
        let shop = AppName::new_unchecked("shop");
        let def = definition(
            r#"
            let web = app.service("web", 80).http();
            app.deployment("site").image("docker.io/library/nginx:1").http(8080, web).mount(web);
        "#,
        );
        let pods = [crate::system::reconcile::services::tests::running(
            &def,
            "site",
            "fd00:1:0:1::2",
            true,
        )];
        let services_by_app = HashMap::from([(shop.clone(), AppServices::collect(&def, &pods))]);
        let targets = targets(&[]);
        let view = BackendView::collect(&services_by_app, &targets, None, &ctx(&empty_resolver()));
        assert!(listeners_named(&services_by_app, &targets).is_empty());
        assert!(build_mount_rules(&pods, &shop, &view).is_empty());
    }

    // spec: INFRA#service-translation
    // A service that stops being HTTP keeps its listener until the proxy is
    // given a configuration without it. No rule sends traffic there in the
    // meantime, so naming it would have the listener kept against rules that
    // do not exist, and kept for ever.
    #[test]
    fn a_listener_no_rule_sends_to_is_not_named() {
        let shop = AppName::new_unchecked("shop");
        let def = definition(
            r#"
            let raw = app.service("web", 80);
            app.deployment("site").image("docker.io/library/nginx:1").tcp(8080, raw);
        "#,
        );
        let services_by_app = HashMap::from([(shop, AppServices::collect(&def, &[]))]);
        let targets = targets(&[("shop", ServiceId::named("web"), 61000)]);

        assert!(listeners_named(&services_by_app, &targets).is_empty());
    }

    // spec: APP#anonymous-resources
    #[test]
    fn anonymous_services_of_one_app_are_kept_apart() {
        use crate::{defs::Port, defs::service::Service, runtime::identity::InstanceId};

        let app = AppName::new_unchecked("demo");
        let service =
            |n| Service::anonymous(InstanceId(uuid::Uuid::from_u128(n)), Port::from_u16(80));
        let (one, two) = (service(1), service(2));
        let to = |s: &Service, addr: &str| ((s.id(), ForwardProto::Tcp), vec![(ipv6(addr), 80)]);
        let view = BackendView::new(
            HashMap::from([(
                app.clone(),
                HashMap::from([to(&one, "fd5e::1"), to(&two, "fd5e::2")]),
            )]),
            None,
            &ctx(&empty_resolver()),
        );
        for (service, addr) in [(one, "fd5e::1"), (two, "fd5e::2")] {
            let rules = mount_rules(
                &view,
                &app,
                "fd00:1:2:3::/64".parse().unwrap(),
                &[BoundService::App(service)],
                &[],
            );
            assert_eq!(rules.len(), 1);
            assert_eq!(rules[0].backends, [(ipv6(addr), 80)]);
        }
    }

    // spec: PGDB#mounting
    // spec: INFRA#mount-endpoint-addressing
    #[test]
    fn a_mounted_postgres_database_reaches_its_clusters_server_at_the_databases_port() {
        let app_def = crate::tests::run_test_script_app(
            r#"
            let db = app.postgres("orders").port(6543);
            app.deployment("web").image("ghcr.io/example/web:1").mount(db);
        "#,
        )
        .def
        .load_full();
        let web = app_def
            .resources
            .iter()
            .find(|(id, _)| id.name.as_str() == "web")
            .map(|(_, r)| r.clone())
            .unwrap();
        let app = AppName::new_unchecked("demo");
        let pod = RunningPod {
            instance: crate::runtime::identity::ResourceInstance::new_singleton(
                app.clone(),
                ResourceKind::Deployment,
                "web",
            ),
            pod_prefix: "fd00:1:2:3::/64".parse().unwrap(),
            pod_ip: ipv6("fd00:1:2:3::2"),
            resource: web,
            observed_healthy: true,
            stopped_services: Default::default(),
        };
        let cluster = PostgresClusterName::new("main").unwrap();
        let server = ipv6("fd00:9:9:9::2");
        let by_app = HashMap::from([(
            cluster.key(),
            HashMap::from([(
                (ServiceId::named("postgres"), ForwardProto::Tcp),
                vec![(server, 5432)],
            )]),
        )]);
        let mut snap = ExternalServiceSnapshot::default();
        snap.postgres
            .insert((app.clone(), "orders".to_owned()), cluster);
        let view = BackendView::new(by_app, Some(&snap), &ctx(&empty_resolver()));

        let mounts = build_mount_rules(&[pod], &app, &view);

        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].mount_port, 6543);
        assert_eq!(mounts[0].backends, vec![(server, 5432)]);
        assert_eq!(mounts[0].proto, ForwardProto::Tcp);

        let unmapped = BackendView::new(
            HashMap::new(),
            Some(&ExternalServiceSnapshot::default()),
            &ctx(&empty_resolver()),
        );
        let pod2 = RunningPod {
            instance: crate::runtime::identity::ResourceInstance::new_singleton(
                app.clone(),
                ResourceKind::Deployment,
                "web",
            ),
            pod_prefix: "fd00:1:2:3::/64".parse().unwrap(),
            pod_ip: ipv6("fd00:1:2:3::2"),
            resource: app_def
                .resources
                .iter()
                .find(|(id, _)| id.name.as_str() == "web")
                .map(|(_, r)| r.clone())
                .unwrap(),
            observed_healthy: true,
            stopped_services: Default::default(),
        };
        assert!(
            build_mount_rules(&[pod2], &app, &unmapped).is_empty(),
            "a database that is not mapped has nothing to reach"
        );
    }
}
