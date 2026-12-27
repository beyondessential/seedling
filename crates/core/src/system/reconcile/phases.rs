use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    net::{Ipv4Addr, Ipv6Addr},
};

use ipnet::Ipv6Net;
use seedling_protocol::names::{AppName, SiteServiceName};

use super::{
    AppSnapshot, Coverage, RunningPod, listeners::Ledger, pods, proxy, routes, rules,
    services::ServicesByApp, site_proxy, volumes,
};
use crate::{
    runtime::{
        AppPhase, InstanceRegistry,
        db::DbHandle,
        external_service_mappings::ExternalServiceSnapshot,
        identity::InstanceId,
        site_services::resolve::{ResolveCtx, ResolveOutcome, UnroutableReason, resolve_endpoint},
        tls::issuance::ProxyDirections,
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
    services_by_app: &ServicesByApp,
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
    ext_snapshot: Option<&ExternalServiceSnapshot>,
    resolve_ctx: &ResolveCtx<'_>,
    proxy: Option<Ipv6Addr>,
) -> RoutesBuild {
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
            services_by_app,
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
                match proxy.is_none() && declares_http_service(apps, services_by_app) {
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
    services_by_app: &ServicesByApp,
    caddy_ip: std::net::Ipv6Addr,
    caddy_v4_addr: Ipv4Addr,
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
    ext_snapshot: Option<&ExternalServiceSnapshot>,
    resolve_ctx: &ResolveCtx<'_>,
    proxy_build: &ProxyBuildResult,
) -> NftablesBuild {
    let targets = rules::ProxyTargets::of(caddy_ip, &proxy_build.service_ports);
    let backends =
        rules::BackendView::collect(services_by_app, &targets, ext_snapshot, resolve_ctx);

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
        // spec: FLT#ingress-and-service-faults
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
        // spec: SITE#unreadable-site-ingresses
        // spec: SITE#unreadable-site-services
        // The ingress rules are the proxy build's, which is partial when an
        // app's ingresses could not be built or the site ingresses could not
        // be read.
        coverage: Coverage::of(dropped)
            .and(proxy_build.contributors)
            .and(Coverage::of_read(ext_snapshot)),
    }
}

pub(super) struct ProxyBuildResult {
    pub config: crate::system::types::ProxyConfig,
    /// `Partial` when an app was held back from the tick, an app's ingresses
    /// could not be built, or the site ingresses could not be read. Their
    /// virtual hosts and L4 routes are absent from `config`, which replaces
    /// the proxy's whole configuration.
    pub contributors: Coverage,
    /// Whether `config` is whole: `contributors`, and `Partial` too when there
    /// is no decision on how one of its hostnames is to get its certificate.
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
    /// `contributors` is complete: an app or site ingress missing from the build
    /// is absent rather than unclaimed, so no conflict can be decided.
    // spec: SITE#ingress-conflicts
    // spec: SITE#unreadable-site-ingresses
    pub conflicts: Option<super::site_proxy::ConflictReport>,
    /// Site-ingress attachments that couldn't be resolved this tick (target
    /// app/service missing, unsupported protocol, etc). Each entry produces
    /// a `site_ingress_target_missing` fault under the `_system` app. `None`
    /// unless `contributors` is complete: the target of an attachment may be an
    /// app missing from the build.
    pub unresolved_site_attachments: Option<Vec<super::site_proxy::UnresolvedAttachment>>,
    /// The `(app, ingress)` of each DTLS ingress the proxy is given to serve,
    /// whose refused sessions are held as faults. `None` unless `contributors` is
    /// complete: an ingress missing from the build is absent, not removed.
    // spec: PRX#dtls-terminating-ingresses
    pub dtls_ingresses: Option<Vec<(AppName, String)>>,
    /// Every HTTP service the proxy is given to serve, with the port its
    /// traffic is to be sent to. A service that has just moved off a port an
    /// ingress claims is served at both, and this is the one the rules follow.
    pub service_ports: BTreeMap<HttpServiceRef, u16>,
    /// The HTTP services there is no way to have the proxy serve. `None`
    /// unless `contributors` is complete. A service left unserved for this tick
    /// alone, for want of an established reach of the data plane in force, is
    /// not among them: nothing is wrong with it.
    // spec: FLT#ingress-and-service-faults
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
                app.declarations.resources.get(&resource_id)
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
/// proxy, or the tick held some back. `directions` is `None` where nothing
/// decides how a hostname's certificate is obtained. `session_ports` holds the proxy's
/// listener ports the mount translations the data plane holds for live shell
/// sessions still send traffic to.
#[expect(
    clippy::too_many_arguments,
    reason = "each argument is one of the tick's snapshots the build reads"
)]
pub(super) fn compute_proxy_config(
    apps: &[AppSnapshot],
    app_coverage: Coverage,
    site_snapshot: Option<&site_proxy::SiteIngressSnapshot>,
    services_by_app: &ServicesByApp,
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
    cert_endpoint_url: Option<&str>,
    directions: Option<&ProxyDirections>,
    ledger: &Ledger,
    session_ports: &BTreeSet<u16>,
) -> ProxyBuildResult {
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
        for (def, serve, instance) in build.ingresses {
            all_ingresses.push(site_proxy::AppIngress {
                app: app.name.clone(),
                def,
                serve,
                instance,
            });
        }
        // spec: ING#certificates
        all_warm.extend(build.certificate_hostnames);
        observations.extend(build.observations);
        ready_observations.extend(build.ready_observations);
        // spec: RT#certificate-warming
        // Translate ingress resource *names* in OperationProgress to ingress
        // *hostnames* by looking them up in the declarations the proxy
        // routes, which are the ones a chain is decided for. Ignore non-TLS
        // ingresses; Caddy can't pre-warm a cert without TLS configured.
        for ing_name in &app.warm_cert_hostnames {
            if let Some(crate::defs::resource::Resource::Ingress(ing)) = app
                .declarations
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
    let (surviving_app, surviving_site, conflicts, contributors) = match site_snapshot {
        None => (
            all_ingresses,
            site_proxy::SiteProxyData::default(),
            None,
            Coverage::Partial,
        ),
        Some(site_snapshot) => {
            // spec: SITE#site-ingresses, SITE#attachments
            let site_data =
                site_proxy::collect(site_snapshot, apps, services_by_app, node_prefix, registry);

            // spec: SITE#ingress-conflicts
            let (site_data, lost_site_claims) = site_proxy::resolve_site_claims(site_data);

            // spec: SITE#ingress-conflicts
            let mut conflicts = site_proxy::detect_conflicts(&all_ingresses, &site_data);
            conflicts.app_claims = lost_app_claims;
            conflicts.site_claims = lost_site_claims;
            let (surviving_app, surviving_site) =
                site_proxy::drop_conflicting(all_ingresses, site_data, &conflicts);

            // spec: FLT#filing-and-clearing
            // spec: RCN#applying-absolute-state
            // An app held back from the tick, or whose ingresses could not be
            // built, is absent from the claims rather than claiming nothing:
            // its own conflicts would read as resolved, another app would win
            // a port it does not hold, and an attachment forwarding to it
            // would read as having no target. So nothing is concluded about
            // those faults, as for a withheld apply.
            (
                surviving_app,
                surviving_site,
                Some(conflicts),
                Coverage::of(dropped).and(app_coverage),
            )
        }
    };
    let decided = contributors.is_complete();

    // spec: PRX#http-service-serving
    // Which of the ingresses that survived the conflicts this tick serves is
    // decided here and nowhere else, so the configuration, the readiness
    // recorded and the DTLS ingresses whose refusals are held cannot disagree
    // about who is served. One claiming the port of a listener kept for the
    // rules in force waits, as one that lost its claim does: the server it
    // would be served by would otherwise answer the traffic the rules still
    // send to that listener, which for a forwarding ingress is another app's.
    // The service takes a second port at once, so that this tick's rules move
    // to it and the next tick has the claimed port to give.
    let claimed = site_proxy::claimed_ports(&surviving_app, &surviving_site);
    let assignment = ledger.assign(wanted_listeners, &claimed, session_ports);
    if !assignment.held_back.is_empty() {
        tracing::warn!(
            ports = ?assignment.held_back,
            "the data plane in force still directs traffic to a port an ingress claims; \
             leaving the ingress out of the proxy until it does not"
        );
    }
    // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
    if !assignment.waiting.is_empty() {
        tracing::info!(
            services = ?assignment.waiting,
            "what the data plane in force directs to the proxy is not established, so no \
             listener port is free; serving these services once this run has applied rules"
        );
    }
    let (surviving_app, mut surviving_site) =
        site_proxy::hold_back(surviving_app, surviving_site, &assignment.held_back);

    // Everything below is of the ingresses left, and of nothing else.
    let mut served = ServedIngresses::default();
    for mut ingress in surviving_app {
        if let site_proxy::AppServe::Tcp(route) = &mut ingress.serve
            && !hand_to_listener(route, &assignment.ports)
        {
            continue;
        }
        // spec: OBS#recording
        // An ingress is recorded ready only once a configuration holding it
        // has been applied, so one left out is not among these.
        ready_observations.push((ingress.instance, "ingress_ready", serde_json::json!({})));
        served.push(ingress.app, ingress.def, ingress.serve);
    }
    // build_proxy_config wants the (def, upstream) shape — the site ingress
    // name was only carried along so conflicts could be attributed.
    served.http.extend(
        surviving_site
            .forwards
            .into_iter()
            .map(|(_name, def, up)| (def, up)),
    );
    // spec: SITE#attachments
    served.l4.extend(
        surviving_site
            .l4_routes
            .into_iter()
            .map(|entry| entry.route)
            .filter_map(|mut route| {
                hand_to_listener(&mut route, &assignment.ports).then_some(route)
            }),
    );
    let site_redirect_pairs: Vec<_> = surviving_site
        .redirects
        .into_iter()
        .map(|(_name, def, target)| (def, target))
        .collect();

    let mut config = finish_proxy_config(
        build_proxy_config(&served.http, &site_redirect_pairs),
        served.l4,
        served.dtls,
        all_warm,
        cert_endpoint_url,
        directions.unwrap_or(&ProxyDirections::default()),
    );
    // spec: PRX#http-service-serving
    config.service_listeners = assignment.listeners;
    ProxyBuildResult {
        // spec: CHAIN#proxy-strategies
        // The proxy orders a certificate from a public CA for a hostname it is
        // told nothing of, whatever the hostname's chain. A definition that
        // changed since the decisions were made can leave one here undecided.
        coverage: directions
            .map_or(Coverage::Complete, |directions| {
                undecided(&config, directions)
            })
            .and(contributors),
        contributors,
        config,
        observations,
        ready_observations,
        conflicts: conflicts.filter(|_| decided),
        unresolved_site_attachments: decided
            .then(|| std::mem::take(&mut surviving_site.unresolved)),
        dtls_ingresses: decided.then_some(served.dtls_owners),
        service_ports: assignment.ports,
        // spec: FLT#ingress-and-service-faults
        // spec: INFRA#ports-the-data-plane-may-direct-to-the-proxy
        // A service waiting for the reach of the data plane in force to be
        // established is neither served nor one the runtime cannot serve, so
        // nothing is concluded about any of them, as for a withheld apply.
        unserved_services: (decided && assignment.waiting.is_empty())
            .then_some(assignment.unserved),
    }
}

/// `Partial` while the proxy would obtain a certificate for a hostname there is
/// no decision for.
fn undecided(config: &crate::system::types::ProxyConfig, directions: &ProxyDirections) -> Coverage {
    let hostnames: Vec<&str> = config
        .certificate_subjects()
        .into_iter()
        .filter(|hostname| !directions.decided.contains(*hostname))
        .collect();
    if !hostnames.is_empty() {
        tracing::warn!(
            ?hostnames,
            "no decision yet on how these hostnames get their certificates"
        );
    }
    Coverage::of(hostnames.len())
}

/// Point a route for an HTTP service at the listener the service's traffic is
/// sent to. `false` where the proxy does not serve the service, which leaves
/// the route nowhere to go and it out of the configuration, so that its port is
/// not redirected either.
// spec: PRX#http-service-serving
fn hand_to_listener(
    route: &mut crate::system::types::L4Route,
    ports: &BTreeMap<HttpServiceRef, u16>,
) -> bool {
    let Some(service) = &route.http_service else {
        return true;
    };
    let Some(port) = ports.get(service) else {
        return false;
    };
    route.upstreams = vec![format!("[::1]:{port}")];
    true
}

/// The ingresses the proxy is given to serve, by what each is served as.
#[derive(Default)]
struct ServedIngresses {
    http: Vec<(
        crate::defs::ingress::IngressDef,
        crate::system::translate::proxy::ServiceUpstream,
    )>,
    l4: Vec<crate::system::types::L4Route>,
    dtls: Vec<crate::system::types::DtlsRoute>,
    /// The app each DTLS route belongs to, with the route's ingress name.
    // spec: PRX#dtls-terminating-ingresses
    dtls_owners: Vec<(AppName, String)>,
}

impl ServedIngresses {
    fn push(
        &mut self,
        app: AppName,
        def: crate::defs::ingress::IngressDef,
        serve: site_proxy::AppServe,
    ) {
        match serve {
            site_proxy::AppServe::Http(upstream) => self.http.push((def, *upstream)),
            site_proxy::AppServe::Tcp(route) => self.l4.push(route),
            site_proxy::AppServe::Dtls(route) => {
                self.dtls_owners.push((app, route.ingress.clone()));
                self.dtls.push(route);
            }
        }
    }
}

fn finish_proxy_config(
    mut config: crate::system::types::ProxyConfig,
    l4_routes: Vec<crate::system::types::L4Route>,
    dtls_routes: Vec<crate::system::types::DtlsRoute>,
    warm: std::collections::BTreeSet<String>,
    cert_endpoint_url: Option<&str>,
    directions: &ProxyDirections,
) -> crate::system::types::ProxyConfig {
    config.l4_routes = l4_routes;
    config.dtls_routes = dtls_routes;
    crate::system::translate::proxy::augment_with_warm_certs(&mut config, warm);
    config.cert_endpoint_url = cert_endpoint_url.map(str::to_owned);
    config.renewal_ratios = directions.renewal_ratios.clone();
    config.internal_ca = directions.internal_ca.clone();
    config
}
