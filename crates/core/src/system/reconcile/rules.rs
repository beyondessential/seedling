use std::{
    collections::{BTreeSet, HashMap},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4},
};

use ipnet::Ipv6Net;
use seedling_protocol::names::{
    AppName, AppServiceName, ExternalServiceName, PostgresClusterName, ServiceRef, SiteServiceName,
};

use super::RunningPod;
use crate::{
    defs::{
        postgres::PostgresMount,
        resource::{Resource, ResourceKind},
        service::{BoundService, ServicePort},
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
        ForwardProto, IngressRule, L4Proto, MountRule, ProxyConfig, ProxyListenerProto,
        ServiceDnatRule,
    },
};

/// Per-app map from `(service_name, service_port, proto)` to `Vec<(pod_ip, pod_port)>`.
pub(crate) type AppBackendMap = HashMap<(String, u16, ForwardProto), Vec<(Ipv6Addr, u16)>>;

/// Pre-compute the per-app backend map for every app in the tick so that
/// external-service bindings whose mapping target is a different app can look
/// up that app's backends.
fn collect_backends_by_app(
    running_pods_by_app: &HashMap<AppName, Vec<RunningPod>>,
) -> HashMap<AppName, AppBackendMap> {
    running_pods_by_app
        .iter()
        .map(|(app, pods)| (app.clone(), collect_service_backends(pods).filtered))
        .collect()
}

/// Result of resolving the routing pool for an app's services.
pub(super) struct ServiceBackends {
    /// Backends after applying the prefer-healthy-fall-back rule. This is what
    /// the proxy / DNAT layer should see.
    pub filtered: AppBackendMap,
    /// Service names that fell back to "all running" because no healthy
    /// backend was available — these warrant a `service_degraded` fault per
    /// `FLT#ingress-and-service-faults`.
    pub degraded_services: std::collections::BTreeSet<String>,
}

/// Collects backends from running pods' bindings, applying the
/// [`LCY#routing-pool`] rule: per service, prefer healthy
/// backends; if none are healthy, fall back to all running backends and flag
/// the service as degraded.
/// One tagged backend for a service: address + whether the source pod is
/// currently healthy.
type TaggedBackend = ((Ipv6Addr, u16), bool);

// spec: LCY#routing-pool
pub(super) fn collect_service_backends(running_pods: &[RunningPod]) -> ServiceBackends {
    // Tag each backend tuple with the source pod's health so we can apply the
    // prefer-healthy rule per (service, port, proto) group.
    let mut tagged: HashMap<(String, u16, ForwardProto), Vec<TaggedBackend>> = HashMap::new();

    for pod in running_pods {
        let (http, tcp, udp) = match &pod.resource {
            Resource::Deployment(dep) => {
                let def = dep.def.lock();
                let pod_def = def.pod.lock();
                (
                    pod_def.http_bindings.clone(),
                    pod_def.tcp_bindings.clone(),
                    pod_def.udp_bindings.clone(),
                )
            }
            Resource::Job(job) => {
                let def = job.def.lock();
                let pod_def = def.pod.lock();
                (
                    pod_def.http_bindings.clone(),
                    pod_def.tcp_bindings.clone(),
                    pod_def.udp_bindings.clone(),
                )
            }
            _ => continue,
        };

        for b in http
            .iter()
            .filter(|b| pod.serves(b.route.http.service.name.as_str()))
        {
            let svc_name = b.route.http.service.name.as_str().to_owned();
            let svc_port = b.route.http.port.get();
            tagged
                .entry((svc_name, svc_port, ForwardProto::Tcp))
                .or_default()
                .push(((pod.pod_ip, b.pod_port.get()), pod.observed_healthy));
        }

        for b in tcp
            .iter()
            .filter(|b| pod.serves(b.service_port.service.name().as_str()))
        {
            let svc_name = b.service_port.service.name().as_str().to_owned();
            let svc_port = b.service_port.port.get();
            tagged
                .entry((svc_name, svc_port, ForwardProto::Tcp))
                .or_default()
                .push(((pod.pod_ip, b.pod_port.get()), pod.observed_healthy));
        }

        for b in udp
            .iter()
            .filter(|b| pod.serves(b.service_port.service.name().as_str()))
        {
            let svc_name = b.service_port.service.name().as_str().to_owned();
            let svc_port = b.service_port.port.get();
            tagged
                .entry((svc_name, svc_port, ForwardProto::Udp))
                .or_default()
                .push(((pod.pod_ip, b.pod_port.get()), pod.observed_healthy));
        }
    }

    let mut filtered: AppBackendMap = HashMap::new();
    let mut degraded_services: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();

    for ((svc_name, svc_port, proto), entries) in tagged {
        let (kept, degraded) = select_pool(entries);
        if degraded {
            degraded_services.insert(svc_name.clone());
        }
        filtered.insert((svc_name, svc_port, proto), kept);
    }

    ServiceBackends {
        filtered,
        degraded_services,
    }
}

/// Apply the prefer-healthy-fall-back rule to a single service's tagged
/// backend list. Returns `(pool, degraded)` where `pool` is the backends to
/// route to and `degraded` is true when no healthy backend was available and
/// we fell back to running-but-unhealthy.
// spec: LCY#routing-pool
// spec: FLT#ingress-and-service-faults
fn select_pool(entries: Vec<TaggedBackend>) -> (Vec<(Ipv6Addr, u16)>, bool) {
    let any_healthy = entries.iter().any(|(_, healthy)| *healthy);
    if any_healthy {
        let kept = entries
            .into_iter()
            .filter_map(|(addr, healthy)| if healthy { Some(addr) } else { None })
            .collect();
        (kept, false)
    } else {
        let kept = entries.into_iter().map(|(addr, _)| addr).collect();
        (kept, true)
    }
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

/// Result of computing DNAT rules: the rules themselves, plus the set of
/// services that are running entirely on unhealthy backends per
/// `LCY#routing-pool`. Callers file a `service_degraded` fault
/// for each name in the set.
pub(super) struct ServiceDnatBuild {
    pub rules: Vec<ServiceDnatRule>,
    pub degraded_services: std::collections::BTreeSet<String>,
}

// spec: INFRA#service-translation
pub(super) fn build_service_dnat_rules(
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
    running_pods: &[RunningPod],
    app_name: &AppName,
    backends: &BackendView,
) -> Result<ServiceDnatBuild, RegistryError> {
    let ServiceBackends {
        filtered: own_backends,
        degraded_services,
    } = collect_service_backends(running_pods);
    let mut rules = Vec::new();

    for ((svc_name, svc_port, proto), backend_list) in &own_backends {
        let svc_instance =
            registry.get_or_create_singleton(app_name, ResourceKind::Service, Some(svc_name))?;
        let service_ip = registry.service_address(node_prefix, &svc_instance)?;

        rules.push(ServiceDnatRule {
            service_ip,
            service_port: *svc_port,
            backends: backend_list.clone(),
            proto: *proto,
        });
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

    Ok(ServiceDnatBuild {
        rules,
        degraded_services,
    })
}

/// The Service Ports a running pod mounts.
fn pod_service_mounts(pod: &RunningPod) -> Vec<ServicePort> {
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
        for sp in pod_service_mounts(pod) {
            if let BoundService::External(ext) = &sp.service {
                for proto in [ForwardProto::Tcp, ForwardProto::Udp] {
                    out.insert((
                        ExternalServiceName::new_unchecked(ext.name.as_str().to_owned()),
                        sp.port.get(),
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
    /// The view of the running pods' backends, and of the external services
    /// `snapshot` maps. Without a snapshot no external service has backends.
    pub(super) fn collect(
        running_pods_by_app: &HashMap<AppName, Vec<RunningPod>>,
        snapshot: Option<&ExternalServiceSnapshot>,
        resolve_ctx: &ResolveCtx<'_>,
    ) -> Self {
        Self::new(
            collect_backends_by_app(running_pods_by_app),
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
                        addrs: match resolve_endpoint(ep, resolve_ctx) {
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

    /// The backends of `app`'s mount of `mount` over `proto`.
    fn mount_backends(
        &self,
        app: &AppName,
        mount: &ServicePort,
        proto: ForwardProto,
    ) -> Vec<(Ipv6Addr, u16)> {
        match &mount.service {
            BoundService::App(svc) => self
                .by_app
                .get(app)
                .and_then(|m| m.get(&(svc.name.as_str().to_owned(), mount.port.get(), proto)))
                .cloned()
                .unwrap_or_default(),
            // spec: SVC#external-services
            // spec: SITE#unreadable-site-services — unknown without the
            // mappings, and the caller withholds the rules.
            BoundService::External(ext) => self
                .mappings
                .get(&(
                    app.clone(),
                    ExternalServiceName::new_unchecked(ext.name.as_str().to_owned()),
                ))
                .map(|target| self.external_backends(target, mount.port.get(), proto))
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
    /// DNAT should round-robin over. Empty when the target is offline or no
    /// endpoint matches the requested `(service_port, protocol)`; the DNAT
    /// rule is still installed (the empty backend list blackholes traffic,
    /// surfacing the misconfiguration as a connection failure rather than a
    /// silent drop).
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
            } => self
                .by_app
                .get(target_app)
                .and_then(|m| m.get(&(target_svc.as_str().to_owned(), svc_port, proto)))
                .cloned()
                .unwrap_or_default(),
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

/// The instances of the running pods that mount a service with a link among its
/// endpoints.
// spec: INFRA#runtime-endpoint-checks
pub(super) fn pods_with_links(
    running_pods_by_app: &HashMap<AppName, Vec<RunningPod>>,
    snapshot: &ExternalServiceSnapshot,
) -> BTreeSet<String> {
    let has_link = |app: &AppName, mount: &ServicePort| {
        let BoundService::External(ext) = &mount.service else {
            return false;
        };
        let slot = ExternalServiceName::new_unchecked(ext.name.as_str().to_owned());
        let Some(ServiceRef::Site { name }) = snapshot.mappings.get(&(app.clone(), slot)) else {
            return false;
        };
        let endpoints = snapshot.site_endpoints.get(name);
        endpoints.is_some_and(|all| all.iter().any(|endpoint| endpoint.is_link()))
    };
    running_pods_by_app
        .iter()
        .flat_map(|(app, pods)| pods.iter().map(move |pod| (app, pod)))
        .filter(|(app, pod)| pod_service_mounts(pod).iter().any(|m| has_link(app, m)))
        .map(|(_, pod)| pod.instance.id.to_hex())
        .collect()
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
    mounts: &[ServicePort],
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
    for sp in mounts {
        // Emit a mount rule for each protocol that has backends for this
        // (service, port) pair.  Most mounts are TCP but UDP is valid too.
        for proto in [ForwardProto::Tcp, ForwardProto::Udp] {
            let svc_backends = backends.mount_backends(app, sp, proto);
            if svc_backends.is_empty() {
                continue;
            }
            rules.push(MountRule {
                pod_prefix,
                mount_addr,
                mount_port: sp.port.get(),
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
        system::types::{DtlsRoute, L4Route, ProxyListener},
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
            untrusted: None,
        }
    }

    // spec: SVC#external-services
    // spec: INFRA#mount-endpoint-addressing
    #[test]
    fn a_mounted_external_service_reaches_its_mapped_endpoint() {
        let app_def = crate::tests::run_test_script_app(
            r#"
            let db = app.external_service("database");
            app.deployment("web").image("ghcr.io/example/web:1").mount(db.port(5432));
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
                node_id: None,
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
            &view,
        )
        .unwrap();
        let tcp = dnat
            .rules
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
                node_id: None,
            },
            SiteServiceEndpoint {
                service_port: 3000,
                protocol: SiteServiceProtocol::Tcp,
                remote_host: "fd5e::2".into(),
                remote_port: 8080,
                node_id: None,
            },
            SiteServiceEndpoint {
                service_port: 4000,
                protocol: SiteServiceProtocol::Tcp,
                remote_host: "fd5e::1".into(),
                remote_port: 4000,
                node_id: None,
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
                node_id: None,
            },
            SiteServiceEndpoint {
                service_port: 80,
                protocol: SiteServiceProtocol::Http,
                remote_host: "fd5e::42".into(),
                remote_port: 80,
                node_id: None,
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
            ("api".into(), 8080, ForwardProto::Tcp),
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
                8080,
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
            node_id: None,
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
            untrusted: None,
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

    // spec: LCY#routing-pool
    #[test]
    fn select_pool_keeps_only_healthy_when_any_healthy() {
        let pool = super::select_pool(vec![
            ((ipv6("fd5e::1"), 80), false),
            ((ipv6("fd5e::2"), 80), true),
            ((ipv6("fd5e::3"), 80), false),
        ]);
        assert_eq!(pool.0, vec![(ipv6("fd5e::2"), 80)]);
        assert!(!pool.1, "not degraded when any healthy backend exists");
    }

    // spec: LCY#routing-pool
    // spec: FLT#ingress-and-service-faults
    #[test]
    fn select_pool_falls_back_to_all_when_none_healthy() {
        let pool = super::select_pool(vec![
            ((ipv6("fd5e::1"), 80), false),
            ((ipv6("fd5e::2"), 80), false),
        ]);
        let mut sorted = pool.0;
        sorted.sort();
        assert_eq!(sorted, vec![(ipv6("fd5e::1"), 80), (ipv6("fd5e::2"), 80)]);
        assert!(pool.1, "degraded when no healthy backend");
    }

    // spec: LCY#routing-pool
    #[test]
    fn select_pool_keeps_all_when_all_healthy() {
        let pool = super::select_pool(vec![
            ((ipv6("fd5e::1"), 80), true),
            ((ipv6("fd5e::2"), 80), true),
        ]);
        let mut sorted = pool.0;
        sorted.sort();
        assert_eq!(sorted, vec![(ipv6("fd5e::1"), 80), (ipv6("fd5e::2"), 80)]);
        assert!(!pool.1);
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
                terminate_tls: true,
                hostname: Some("db.example.com".to_owned()),
            }],
            ..Default::default()
        };
        assert_eq!(rules_for(&config), vec![(443, ForwardProto::Both)]);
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
                ("postgres".to_owned(), 5432, ForwardProto::Tcp),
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
