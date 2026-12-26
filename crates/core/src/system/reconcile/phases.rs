use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    net::{Ipv4Addr, Ipv6Addr},
};

use ipnet::Ipv6Net;
use seedling_protocol::names::{AppName, SiteServiceName};

use super::{
    AppSnapshot, Coverage, RunningPod,
    listeners::{Ledger, ListenerPort, WantedListener},
    pods, proxy, routes, rules,
    services::{AppServices, ServicesByApp},
    site_proxy, volumes,
};
use crate::{
    runtime::{
        AppPhase, InstanceRegistry,
        db::DbHandle,
        external_service_mappings::ExternalServiceSnapshot,
        identity::InstanceId,
        site_services::resolve::{ResolveCtx, ResolveOutcome, UnroutableReason, resolve_endpoint},
    },
    system::{
        System,
        actuator::Actuator,
        observer::Observer,
        translate::proxy::build_proxy_config,
        types::{DataPlaneRules, HttpServiceRef},
    },
};

#[expect(
    clippy::too_many_arguments,
    reason = "phase function fans tick state out to per-app concurrent futures"
)]
pub(super) async fn run_pods_phase(
    observer: &Observer,
    actuator: &Actuator,
    driver: &std::sync::Arc<System>,
    db: &DbHandle,
    apps: &[AppSnapshot],
    written_obs: &HashSet<(InstanceId, &'static str)>,
    started_jobs: &HashSet<InstanceId>,
    completed_jobs: &HashSet<InstanceId>,
    crash_looped: &HashSet<InstanceId>,
    may_start: bool,
) -> Vec<(AppName, pods::PodActuationUpdate)> {
    let futures: Vec<_> = apps
        .iter()
        .map(|app| async move {
            let update = pods::observe_and_actuate(
                observer,
                actuator,
                driver,
                db,
                &app.desired,
                app.app_priority,
                &app.gate_keys,
                &app.gates,
                written_obs,
                started_jobs,
                completed_jobs,
                crash_looped,
                may_start,
            )
            .await;
            (app.name.clone(), update)
        })
        .collect();
    futures_util::future::join_all(futures).await
}

pub(super) async fn run_volumes_phase(
    observer: &Observer,
    actuator: &Actuator,
    db: &DbHandle,
    apps: &[AppSnapshot],
) -> Vec<(AppName, volumes::VolumeActuationUpdate)> {
    let futures: Vec<_> = apps
        .iter()
        .map(|app| async move {
            // An uninstalling app's volumes are torn down by its own phase,
            // but its external volumes are held Unscheduled as its desired
            // state has them.
            let update = if app.phase == AppPhase::Uninstalling {
                volumes::VolumeActuationUpdate::external_volumes_only(&app.desired)
            } else {
                volumes::observe_and_actuate(observer, actuator, db, &app.desired).await
            };
            (app.name.clone(), update)
        })
        .collect();
    futures_util::future::join_all(futures).await
}

pub(super) struct RoutesBuild {
    pub routes: Vec<crate::system::types::ServiceRoute>,
    pub observations: Vec<(
        crate::runtime::identity::ResourceInstance,
        &'static str,
        serde_json::Value,
    )>,
    /// `Partial` when an app's routes could not be built, the site services
    /// and external service mappings could not be read, or an HTTP service is
    /// declared while the proxy's address is unknown. Their routes are absent
    /// from `routes`, or hold no backend, and `routes` replaces the host's
    /// whole route set.
    pub coverage: Coverage,
}

pub(super) fn compute_routes(
    apps: &[AppSnapshot],
    running_pods_by_app: &HashMap<AppName, Vec<RunningPod>>,
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
    ext_snapshot: Option<&ExternalServiceSnapshot>,
    resolve_ctx: &ResolveCtx<'_>,
    proxy: Option<Ipv6Addr>,
) -> RoutesBuild {
    let services_by_app = AppServices::of_apps(apps, running_pods_by_app);
    let mut all_routes = Vec::new();
    let mut all_obs = Vec::new();
    let mut dropped = 0usize;
    for app in apps {
        if !app.is_served() {
            continue;
        }
        let (routes, obs) = match routes::build(
            &app.desired,
            &app.app_def,
            node_prefix,
            registry,
            &app.name,
            &services_by_app,
            ext_snapshot,
            resolve_ctx,
            proxy,
        ) {
            Ok(pair) => pair,
            Err(e) => {
                tracing::warn!(app = %app.name, error = %e, "routes: registry lookup failed for app; skipping");
                dropped += 1;
                continue;
            }
        };
        all_routes.extend(routes);
        all_obs.extend(obs);
    }
    RoutesBuild {
        routes: all_routes,
        observations: all_obs,
        // spec: SITE#unreadable-site-services
        // spec: INFRA#service-translation
        // An HTTP service's route is the proxy's address and nothing else, so
        // not knowing that address is not "no backends": applied, the route
        // blackholes every connection the host makes to the service.
        coverage: Coverage::of(dropped)
            .and(Coverage::of_read(ext_snapshot))
            .and(
                match proxy.is_none() && declares_http_service(apps, &services_by_app) {
                    true => Coverage::Partial,
                    false => Coverage::Complete,
                },
            ),
    }
}

/// Whether any app whose contributions are served declares an HTTP service.
fn declares_http_service(apps: &[AppSnapshot], services_by_app: &ServicesByApp) -> bool {
    apps.iter()
        .filter(|app| app.is_served())
        .filter_map(|app| services_by_app.get(&app.name))
        .any(|services| {
            services
                .iter()
                .any(|(_, service)| service.service.is_http())
        })
}

/// Per-tick classification of every site-service endpoint into the kinds of
/// faults the reconciler should file.
// spec: SITE#endpoint-addressing
#[derive(Debug, Default, Clone)]
pub(super) struct SiteServiceFaultSet {
    /// Site services with at least one DNS-named endpoint whose name has
    /// failed to resolve past the resolver's failure threshold. Hosts are
    /// stored sorted for deterministic fault descriptions.
    pub unresolvable: BTreeMap<SiteServiceName, Vec<String>>,
    /// Site services with at least one endpoint that cannot be routed from
    /// this host, each paired with why. The reason has to travel with the
    /// host: the two cases need different remedies, and reporting them
    /// alike told operators NAT64 was off when it was on and irrelevant.
    pub unroutable: BTreeMap<SiteServiceName, Vec<(String, UnroutableReason)>>,
}

/// Walk every site service endpoint and bucket the outcomes per service
/// into faultable categories. Hosts that resolve cleanly contribute
/// nothing.
// spec: SITE#endpoint-addressing
pub(super) fn classify_site_service_endpoints(
    snapshot: &ExternalServiceSnapshot,
    resolve_ctx: &ResolveCtx<'_>,
    unresolved_hosts: &HashSet<String>,
) -> SiteServiceFaultSet {
    let mut set = SiteServiceFaultSet::default();
    for (name, endpoints) in &snapshot.site_endpoints {
        let mut unresolvable: BTreeSet<String> = BTreeSet::new();
        let mut unroutable: BTreeSet<(String, UnroutableReason)> = BTreeSet::new();
        for ep in endpoints {
            // spec: SITE#endpoint-addressing
            // Five unanswered lookups in a row make an endpoint unresolvable
            // whether or not answers kept from before still route it; "not
            // yet in the cache" right after startup is not a fault.
            if unresolved_hosts.contains(&ep.remote_host) {
                unresolvable.insert(ep.remote_host.clone());
            }
            if let ResolveOutcome::Unroutable { reason } =
                resolve_endpoint(&ep.remote_host, resolve_ctx)
            {
                unroutable.insert((ep.remote_host.clone(), reason));
            }
        }
        if !unresolvable.is_empty() {
            set.unresolvable
                .insert(name.clone(), unresolvable.into_iter().collect());
        }
        if !unroutable.is_empty() {
            set.unroutable
                .insert(name.clone(), unroutable.into_iter().collect());
        }
    }
    set
}

/// The services of an app with a pool that fell back to unhealthy backends,
/// each with the routes or protocols it fell back for.
// spec: FLT#ingress-and-service-faults
pub(super) type DegradedServices = std::collections::BTreeMap<String, Vec<String>>;

/// Output of [`compute_nftables_rules`]: the rule set and the per-app set of
/// services that fell back to "anything running" because no healthy backend
/// was available. Callers file `service_degraded` faults from the latter.
pub(super) struct NftablesBuild {
    pub rules: DataPlaneRules,
    pub degraded_services_by_app: HashMap<AppName, DegradedServices>,
    /// The backends `rules` route to, from which shell sessions' mount
    /// translations are built once `rules` are applied.
    pub backends: rules::BackendView,
    /// The proxy's listeners `rules` send traffic to, every one of which the
    /// proxy has to serve before they are applied.
    // spec: INFRA#service-translation
    pub listeners: BTreeSet<ListenerPort>,
    /// `Partial` when an app's rules could not be built, or the site
    /// ingresses, or the site services and external service mappings, could
    /// not be read. Their rules are absent from `rules`, which is applied
    /// wholesale.
    pub coverage: Coverage,
}

#[expect(
    clippy::too_many_arguments,
    reason = "phase function fans tick state out to per-app rule builders"
)]
pub(super) fn compute_nftables_rules(
    apps: &[AppSnapshot],
    running_pods_by_app: &HashMap<AppName, Vec<RunningPod>>,
    caddy_ip: std::net::Ipv6Addr,
    caddy_v4_addr: Ipv4Addr,
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
    ext_snapshot: Option<&ExternalServiceSnapshot>,
    resolve_ctx: &ResolveCtx<'_>,
    proxy_build: &ProxyBuildResult,
) -> NftablesBuild {
    let services_by_app = AppServices::of_apps(apps, running_pods_by_app);
    let targets = rules::ProxyTargets::of(caddy_ip, &proxy_build.service_ports);
    let backends =
        rules::BackendView::collect(&services_by_app, &targets, ext_snapshot, resolve_ctx);

    let mut all_ingress = Vec::new();
    let mut all_mounts = Vec::new();
    let mut all_service_dnat = Vec::new();
    let mut degraded_by_app: HashMap<AppName, DegradedServices> = HashMap::new();
    let mut dropped = 0usize;
    for app in apps {
        if !app.is_served() {
            continue;
        }
        let running = running_pods_by_app
            .get(&app.name)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        all_mounts.extend(rules::build_mount_rules(running, &app.name, &backends));
        let Some(services) = services_by_app.get(&app.name) else {
            continue;
        };
        let degraded: DegradedServices = services
            .iter()
            .map(|(id, service)| (id, service.degraded()))
            .filter(|(_, pools)| !pools.is_empty())
            .map(|(id, pools)| {
                let pools = pools.iter().map(ToString::to_string).collect();
                (id.to_string(), pools)
            })
            .collect();
        if !degraded.is_empty() {
            degraded_by_app.insert(app.name.clone(), degraded);
        }
        match rules::build_service_dnat_rules(
            node_prefix,
            registry,
            running,
            &app.name,
            services,
            &backends,
        ) {
            Ok(rules) => all_service_dnat.extend(rules),
            Err(e) => {
                tracing::warn!(app = %app.name, error = %e, "nftables: registry lookup failed for app; skipping");
                dropped += 1;
                continue;
            }
        }
    }
    // spec: INFRA#ingress-redirection
    // spec: PRX#shared-ports
    // The ports the proxy is given to serve, and nothing declared that it
    // left out: from the same build, so the two cannot disagree about which
    // claims were served.
    all_ingress.extend(rules::build_ingress_rules(
        &proxy_build.config,
        caddy_ip,
        caddy_v4_addr,
    ));
    NftablesBuild {
        rules: DataPlaneRules {
            ingress: all_ingress,
            mounts: all_mounts,
            service_dnat: all_service_dnat,
        },
        degraded_services_by_app: degraded_by_app,
        backends,
        listeners: rules::listeners_named(&services_by_app, &targets),
        // spec: SITE#unreadable-site-ingresses
        // spec: SITE#unreadable-site-services
        // The ingress rules are the proxy build's, which is partial when an
        // app's ingresses could not be built or the site ingresses could not
        // be read.
        coverage: Coverage::of(dropped)
            .and(proxy_build.coverage)
            .and(Coverage::of_read(ext_snapshot)),
    }
}

pub(super) struct ProxyBuildResult {
    pub config: crate::system::types::ProxyConfig,
    /// `Partial` when an app was held back from the tick, an app's ingresses
    /// could not be built, or the site ingresses could not be read. Their
    /// virtual hosts and L4 routes are absent from `config`, which replaces
    /// the proxy's whole configuration.
    pub coverage: Coverage,
    pub observations: Vec<(
        crate::runtime::identity::ResourceInstance,
        &'static str,
        serde_json::Value,
    )>,
    pub ready_observations: Vec<(
        crate::runtime::identity::ResourceInstance,
        &'static str,
        serde_json::Value,
    )>,
    /// Site-ingress / app-ingress collisions on the same `(hostname, port)`
    /// detected this tick. The reconciler files faults on both parties for
    /// new conflicts and clears them when a `(host, port)` drops out of the
    /// set. Both sides are dropped from the proxy config. `None` unless
    /// `coverage` is complete: an app or site ingress missing from the build
    /// is absent rather than unclaimed, so no conflict can be decided.
    // spec: SITE#ingress-conflicts
    // spec: SITE#unreadable-site-ingresses
    pub conflicts: Option<super::site_proxy::ConflictReport>,
    /// Site-ingress attachments that couldn't be resolved this tick (target
    /// app/service missing, unsupported protocol, etc). Each entry produces
    /// a `site_ingress_target_missing` fault under the `_system` app. `None`
    /// unless `coverage` is complete: the target of an attachment may be an
    /// app missing from the build.
    pub unresolved_site_attachments: Option<Vec<super::site_proxy::UnresolvedAttachment>>,
    /// The `(app, ingress)` of each DTLS ingress the proxy is given to serve,
    /// whose refused sessions are held as faults. `None` unless `coverage` is
    /// complete: an ingress missing from the build is absent, not removed.
    // spec: PRX#dtls-terminating-ingresses
    pub dtls_ingresses: Option<Vec<(AppName, String)>>,
    /// Every HTTP service the proxy is given to serve.
    pub http_services: Vec<HttpServiceRef>,
    /// The port each served HTTP service's traffic is to be sent to. A service
    /// that has just moved off a port an ingress claims is served at both, and
    /// this is the one the rules follow.
    // spec: INFRA#service-translation
    pub service_ports: HashMap<HttpServiceRef, u16>,
    /// The HTTP services there is no way to have the proxy serve. `None`
    /// unless `coverage` is complete.
    // spec: PRX#http-service-serving
    pub unserved_services: Option<Vec<HttpServiceRef>>,
}

/// The `(instance, hostname)` pairs whose certificates are observed: every
/// TLS-terminating ingress an app's desired state holds, and each ingress an
/// operation's `rt.warm_certs` names.
// spec: OBS#ingresses
// spec: RT#certificate-warming
pub(super) fn warm_cert_targets(
    apps: &[AppSnapshot],
    registry: &dyn InstanceRegistry,
) -> Vec<(crate::runtime::identity::ResourceInstance, String)> {
    let mut out = Vec::new();
    for app in apps {
        if !app.is_served() {
            continue;
        }
        for ing_name in &app.warm_cert_hostnames {
            let resource_id = crate::defs::resource::ResourceId {
                kind: crate::defs::resource::ResourceKind::Ingress,
                name: std::sync::Arc::new(ing_name.clone()),
            };
            let Some(crate::defs::resource::Resource::Ingress(ing)) =
                app.app_def.resources.get(&resource_id)
            else {
                continue;
            };
            let hostname = {
                let ing_def = ing.def.lock();
                if !(ing_def.tls || ing_def.dtls) {
                    continue;
                }
                ing_def.hostname.clone()
            };
            match registry.get_or_create_singleton(
                &app.name,
                crate::defs::resource::ResourceKind::Ingress,
                Some(ing_name.as_str()),
            ) {
                Ok(instance) => out.push((instance, hostname)),
                Err(e) => {
                    tracing::warn!(app = %app.name, ingress = %ing_name, error = %e, "warm_certs: registry lookup failed");
                }
            }
        }
        for desired in &app.desired.resources {
            if desired.desired != crate::runtime::lifecycle::LifecycleState::Ready {
                continue;
            }
            let crate::defs::resource::Resource::Ingress(ing) = &desired.definition else {
                continue;
            };
            let hostname = {
                let ing_def = ing.def.lock();
                if !(ing_def.tls || ing_def.dtls) {
                    continue;
                }
                ing_def.hostname.clone()
            };
            if !out
                .iter()
                .any(|(instance, _)| instance.id == desired.instance.id)
            {
                out.push((desired.instance.clone(), hostname));
            }
        }
    }
    out
}

/// `app_coverage` says whether `apps` holds every app contributing to the
/// proxy, or the tick held some back.
#[expect(
    clippy::too_many_arguments,
    reason = "each argument is one of the tick's snapshots the build reads"
)]
pub(super) fn compute_proxy_config(
    apps: &[AppSnapshot],
    app_coverage: Coverage,
    site_snapshot: Option<&site_proxy::SiteIngressSnapshot>,
    running_pods_by_app: &HashMap<AppName, Vec<RunningPod>>,
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
    cert_endpoint_url: Option<&str>,
    renewal_ratios: &std::collections::BTreeMap<String, f64>,
    ledger: &Ledger,
) -> ProxyBuildResult {
    let services_by_app = AppServices::of_apps(apps, running_pods_by_app);
    let mut all_ingresses: Vec<site_proxy::AppIngress> = Vec::new();
    let mut wanted_listeners = Vec::new();
    let mut observations = Vec::new();
    let mut ready_observations = Vec::new();
    let mut all_warm: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut dropped = 0usize;
    for app in apps {
        if !app.is_served() {
            continue;
        }
        let Some(services) = services_by_app.get(&app.name) else {
            continue;
        };
        let build = match proxy::collect(
            &app.declarations,
            &app.desired,
            node_prefix,
            registry,
            &app.name,
            services,
        ) {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(app = %app.name, error = %e, "proxy: registry lookup failed for app; skipping");
                dropped += 1;
                continue;
            }
        };
        wanted_listeners.extend(proxy::wanted_listeners(&app.name, services));
        for (def, serve) in build.ingresses {
            all_ingresses.push(site_proxy::AppIngress {
                app: app.name.clone(),
                def,
                serve,
            });
        }
        // spec: ING#certificates
        all_warm.extend(build.certificate_hostnames);
        observations.extend(build.observations);
        ready_observations.extend(build.ready_observations);
        // spec: RT#certificate-warming
        // Translate ingress resource *names* in OperationProgress to ingress
        // *hostnames* by looking them up in the AppDef. Ignore non-TLS
        // ingresses; Caddy can't pre-warm a cert without TLS configured.
        for ing_name in &app.warm_cert_hostnames {
            if let Some(crate::defs::resource::Resource::Ingress(ing)) =
                app.app_def
                    .resources
                    .get(&crate::defs::resource::ResourceId {
                        kind: crate::defs::resource::ResourceKind::Ingress,
                        name: std::sync::Arc::new(ing_name.clone()),
                    })
            {
                let ing_def = ing.def.lock();
                if ing_def.tls {
                    all_warm.insert(ing_def.hostname.clone());
                }
            }
        }
    }

    // spec: ING#claims-across-apps
    let install_seqs: HashMap<&AppName, Option<i64>> =
        apps.iter().map(|a| (&a.name, a.install_seq)).collect();
    let (all_ingresses, lost_app_claims) = site_proxy::resolve_app_claims(all_ingresses, |app| {
        install_seqs.get(app).copied().flatten()
    });

    // spec: SITE#unreadable-site-ingresses
    // Without the site ingresses no conflict can be decided and no attachment
    // resolved, so neither is reported, and the build is partial: the config
    // lacks every site ingress, which applied would withdraw them.
    let Some(site_snapshot) = site_snapshot else {
        let served = ServedIngresses::from_app(all_ingresses);
        let mut config = finish_proxy_config(
            build_proxy_config(&served.http, &[]),
            served.l4,
            served.dtls,
            all_warm,
            cert_endpoint_url,
            renewal_ratios,
        );
        let served = serve_http_services(&mut config, wanted_listeners, ledger);
        return ProxyBuildResult {
            config,
            coverage: Coverage::Partial,
            observations,
            ready_observations,
            conflicts: None,
            unresolved_site_attachments: None,
            dtls_ingresses: None,
            http_services: served.services,
            service_ports: served.ports,
            unserved_services: None,
        };
    };

    // spec: SITE#site-ingresses, SITE#attachments
    let site_data =
        site_proxy::collect(site_snapshot, apps, &services_by_app, node_prefix, registry);

    // spec: SITE#ingress-conflicts
    let (site_data, lost_site_claims) = site_proxy::resolve_site_claims(site_data);

    // spec: SITE#ingress-conflicts
    let mut conflicts = site_proxy::detect_conflicts(&all_ingresses, &site_data);
    conflicts.app_claims = lost_app_claims;
    conflicts.site_claims = lost_site_claims;
    let (surviving_app, surviving_site_data) =
        site_proxy::drop_conflicting(all_ingresses, site_data, &conflicts);

    // build_proxy_config wants the (def, upstream) shape — the app name was
    // only carried along so the conflict report could attribute the apps.
    let mut served = ServedIngresses::from_app(surviving_app);
    let site_forward_pairs: Vec<_> = surviving_site_data
        .forwards
        .into_iter()
        .map(|(_name, def, up)| (def, up))
        .collect();
    let site_redirect_pairs: Vec<_> = surviving_site_data
        .redirects
        .into_iter()
        .map(|(_name, def, target)| (def, target))
        .collect();

    served.http.extend(site_forward_pairs);
    // spec: SITE#attachments
    served.l4.extend(
        surviving_site_data
            .l4_routes
            .into_iter()
            .map(|entry| entry.route),
    );

    // spec: FLT#filing-and-clearing
    // spec: RCN#applying-absolute-state
    // An app held back from the tick, or whose ingresses could not be built,
    // is absent from the claims rather than claiming nothing: its own
    // conflicts would read as resolved, another app would win a port it does
    // not hold, and an attachment forwarding to it would read as having no
    // target. So nothing is concluded about those faults, as for a withheld
    // apply.
    let coverage = Coverage::of(dropped).and(app_coverage);
    let decided = coverage.is_complete();
    let mut config = finish_proxy_config(
        build_proxy_config(&served.http, &site_redirect_pairs),
        served.l4,
        served.dtls,
        all_warm,
        cert_endpoint_url,
        renewal_ratios,
    );
    let http = serve_http_services(&mut config, wanted_listeners, ledger);
    ProxyBuildResult {
        config,
        coverage,
        observations,
        ready_observations,
        conflicts: decided.then_some(conflicts),
        unresolved_site_attachments: decided.then_some(surviving_site_data.unresolved),
        dtls_ingresses: decided.then_some(served.dtls_owners),
        http_services: http.services,
        service_ports: http.ports,
        unserved_services: decided.then_some(http.unserved),
    }
}

/// What [`serve_http_services`] made of the HTTP services wanted.
struct ServedHttpServices {
    /// The services the configuration serves.
    services: Vec<HttpServiceRef>,
    /// Where each of them is to be sent traffic.
    ports: HashMap<HttpServiceRef, u16>,
    /// Those there is no way to have the proxy serve.
    unserved: Vec<HttpServiceRef>,
}

/// Add a listener to `config` for each of `wanted`, clear of every port its
/// ingresses are served at, and keep those the rules in force still send
/// traffic to.
///
/// An ingress claiming the port of a listener that has to be kept is left out
/// of `config` for this tick, port and all: the server it would be served by
/// would otherwise answer the traffic the rules still send to the listener,
/// which for a forwarding ingress is another app's. The service is served at a
/// new port as well, so this tick's rules move to it and the next tick has the
/// port to give.
// spec: PRX#http-service-serving
fn serve_http_services(
    config: &mut crate::system::types::ProxyConfig,
    wanted: Vec<WantedListener>,
    ledger: &Ledger,
) -> ServedHttpServices {
    let claimed = config
        .listeners
        .iter()
        .map(|l| l.port)
        .chain(config.l4_routes.iter().map(|r| r.port))
        .chain(config.dtls_routes.iter().map(|r| r.port))
        .collect();
    let mut services: Vec<HttpServiceRef> = wanted.iter().map(|w| w.service.clone()).collect();
    let assignment = ledger.assign(wanted, &claimed);
    services.retain(|service| !assignment.unserved.contains(service));
    if !assignment.held_back.is_empty() {
        let ports = &assignment.held_back;
        tracing::warn!(
            ?ports,
            "the rules in force still send an HTTP service's traffic to a port an ingress              claims; leaving the ingress out of the proxy until they do not"
        );
        config.listeners.retain(|l| !ports.contains(&l.port));
        config.virtual_hosts.retain(|v| !ports.contains(&v.port));
        for vhost in &mut config.virtual_hosts {
            // Its own port is served; the plaintext port its redirect answers
            // on is not, and nothing listens there this tick.
            vhost.redirect.take_if(|r| ports.contains(&r.from_port));
        }
        config.l4_routes.retain(|r| !ports.contains(&r.port));
        config.dtls_routes.retain(|r| !ports.contains(&r.port));
    }
    config.service_listeners = assignment.listeners;
    ServedHttpServices {
        services,
        ports: assignment.ports.into_iter().collect(),
        unserved: assignment.unserved,
    }
}

/// The app ingresses the proxy serves, by what each is served as.
struct ServedIngresses {
    http: Vec<(
        crate::defs::ingress::IngressDef,
        crate::system::translate::proxy::ServiceUpstream,
    )>,
    l4: Vec<crate::system::types::L4Route>,
    dtls: Vec<crate::system::types::DtlsRoute>,
    /// The app each DTLS route belongs to, with the route's ingress name.
    dtls_owners: Vec<(AppName, String)>,
}

impl ServedIngresses {
    fn from_app(ingresses: Vec<site_proxy::AppIngress>) -> Self {
        let mut served = Self {
            http: Vec::new(),
            l4: Vec::new(),
            dtls: Vec::new(),
            dtls_owners: Vec::new(),
        };
        for ingress in ingresses {
            match ingress.serve {
                site_proxy::AppServe::Http(upstream) => served.http.push((ingress.def, *upstream)),
                site_proxy::AppServe::Tcp(route) => served.l4.push(route),
                site_proxy::AppServe::Dtls(route) => {
                    served
                        .dtls_owners
                        .push((ingress.app.clone(), route.ingress.clone()));
                    served.dtls.push(route);
                }
            }
        }
        served
    }
}

fn finish_proxy_config(
    mut config: crate::system::types::ProxyConfig,
    l4_routes: Vec<crate::system::types::L4Route>,
    dtls_routes: Vec<crate::system::types::DtlsRoute>,
    warm: std::collections::BTreeSet<String>,
    cert_endpoint_url: Option<&str>,
    renewal_ratios: &std::collections::BTreeMap<String, f64>,
) -> crate::system::types::ProxyConfig {
    config.l4_routes = l4_routes;
    config.dtls_routes = dtls_routes;
    crate::system::translate::proxy::augment_with_warm_certs(&mut config, warm);
    config.cert_endpoint_url = cert_endpoint_url.map(str::to_owned);
    config.renewal_ratios = renewal_ratios.clone();
    config
}
