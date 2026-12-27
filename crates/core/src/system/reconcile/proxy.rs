use ipnet::Ipv6Net;
use seedling_protocol::names::AppName;

use crate::{
    defs::{
        app::AppDef,
        ingress::IngressDef,
        resource::{Resource, ResourceKind},
        service::{
            ProxySettings, REDIRECT_OWNED_HEADER, RateLimitScope, RouteDecl, RouteKind, Service,
            resolve,
        },
    },
    runtime::{
        InstanceRegistry, desired::DesiredState, identity::ResourceInstance,
        lifecycle::LifecycleState, registry::RegistryError,
    },
    system::{
        translate::proxy::{HttpForwardRoute, HttpRedirectRoute, ServiceUpstream},
        types::{DtlsRoute, HttpServiceRef, L4Proto, L4Route, RouteProxy, RouteZone},
    },
};

use super::{
    listeners::WantedListener,
    services::{AppService, AppServices, PoolKey},
    site_proxy::AppServe,
};

pub(super) struct ProxyBuildOutput {
    /// Each ingress that is not stopped, with what the proxy serves for it and
    /// the instance it is recorded against. No other is left out yet:
    /// conflicts between ingresses are resolved over every app's, which only
    /// the caller holds, and so is which of them a kept listener holds the
    /// port of.
    // spec: ING#claims-across-apps
    pub ingresses: Vec<(IngressDef, AppServe, ResourceInstance)>,
    /// Hostnames of ingresses that terminate TLS or DTLS without terminating
    /// HTTP, and of stopped ones terminating any of them. They have no virtual
    /// host for the proxy to acquire a certificate through, so each is handed
    /// to it as a certificate to obtain.
    // spec: ING#certificates
    // spec: ING#stopped-ingresses
    pub certificate_hostnames: Vec<String>,
    /// Observations to persist regardless of apply outcome (ingress_configured).
    pub observations: Vec<(ResourceInstance, &'static str, serde_json::Value)>,
    /// Observations to persist only after a successful apply: a stopped
    /// ingress's teardown. An ingress served is recorded ready by the caller,
    /// which alone knows whether the configuration built holds it.
    // spec: OBS#recording
    pub ready_observations: Vec<(ResourceInstance, &'static str, serde_json::Value)>,
}

// spec: AUTO#ingress-and-network-repair
// spec: FLT#filing-and-clearing
pub(super) fn collect(
    snapshot: &AppDef,
    desired: &DesiredState,
    node_prefix: &Ipv6Net,
    registry: &dyn InstanceRegistry,
    app_name: &AppName,
    services: &AppServices,
) -> Result<ProxyBuildOutput, RegistryError> {
    let mut observations: Vec<(ResourceInstance, &'static str, serde_json::Value)> = Vec::new();
    let mut ready_observations: Vec<(ResourceInstance, &'static str, serde_json::Value)> =
        Vec::new();
    let mut ingresses: Vec<(IngressDef, AppServe, ResourceInstance)> = Vec::new();
    let mut certificate_hostnames: Vec<String> = Vec::new();

    for resource in snapshot.resources.values() {
        let ingress = match resource {
            Resource::Ingress(i) => i,
            _ => continue,
        };

        let def = ingress.def.lock().clone();
        // The ingress's resource name is "<hostname>:<port>" (multiple
        // ingresses can hang off one service). The instance must be keyed
        // by the same name the AppDef uses, otherwise the status rollup
        // (`runtime::apps::status`) finds no instance for it and the app
        // sits at Degraded with the ingress wedged at Pending.
        let ingress_instance = registry.get_or_create_singleton(
            app_name,
            ResourceKind::Ingress,
            Some(ingress.name.as_str()),
        )?;

        // spec: ING#stopped-ingresses
        if desired.stops(&ingress_instance) {
            if def.tls || def.dtls {
                certificate_hostnames.push(def.hostname);
            }
            continue;
        }

        observations.push((
            ingress_instance.clone(),
            "ingress_configured",
            serde_json::json!({}),
        ));

        if def.http_terminate.is_none() {
            if def.tls || def.dtls {
                certificate_hostnames.push(def.hostname.clone());
            }
            // spec: ING#declaration
            // Delivered to the service at its one port, whatever the
            // ingress's own number is.
            let service_address = || -> Result<String, RegistryError> {
                let instance = registry.get_or_create_singleton(
                    app_name,
                    ResourceKind::Service,
                    Some(ingress.service.name.as_str()),
                )?;
                let address = registry.service_address(node_prefix, &instance)?;
                Ok(format!("[{address}]:{}", ingress.service.port.get()))
            };

            // spec: ING#termination
            // A DTLS ingress accepts DTLS over UDP and nothing on TCP; one with
            // no termination forwards TCP alone. A TLS ingress's connection is
            // terminated by the proxy, so its Service receives the plaintext
            // stream, and a DTLS ingress's session is terminated likewise, so
            // its Service receives the datagrams inside it.
            let serve = if def.dtls {
                AppServe::Dtls(DtlsRoute {
                    port: def.port.get(),
                    hostname: def.hostname.clone(),
                    upstream: service_address()?,
                    ingress: ingress.name.to_string(),
                })
            } else {
                // spec: PRX#http-service-serving
                let http_service = ingress
                    .service
                    .is_http()
                    .then(|| http_service_ref(app_name, &ingress.service));
                AppServe::Tcp(L4Route {
                    port: def.port.get(),
                    proto: L4Proto::Tcp,
                    upstreams: match http_service {
                        Some(_) => Vec::new(),
                        None => vec![service_address()?],
                    },
                    http_service,
                    terminate_tls: def.tls,
                    hostname: def.tls.then(|| def.hostname.clone()),
                })
            };
            ingresses.push((def, serve, ingress_instance));

            continue;
        }

        let upstream = services
            .get(&ingress.service.id())
            .map(|service| service_upstream(app_name, service))
            .unwrap_or_default();
        ingresses.push((def, AppServe::Http(Box::new(upstream)), ingress_instance));
    }

    for dr in &desired.resources {
        let ingress = match &dr.definition {
            Resource::Ingress(i) => i,
            _ => continue,
        };
        if dr.desired != LifecycleState::Unscheduled {
            continue;
        }
        let ingress_instance = registry.get_or_create_singleton(
            app_name,
            ResourceKind::Ingress,
            Some(ingress.name.as_str()),
        )?;
        ready_observations.push((ingress_instance.clone(), "stop_sent", serde_json::json!({})));
        ready_observations.push((
            ingress_instance.clone(),
            "ingress_removed",
            serde_json::json!({}),
        ));
        ready_observations.push((
            ingress_instance.clone(),
            "ingress_cleaned_up",
            serde_json::json!({}),
        ));
    }

    Ok(ProxyBuildOutput {
        ingresses,
        certificate_hostnames,
        observations,
        ready_observations,
    })
}

pub(super) fn http_service_ref(app: &AppName, service: &Service) -> HttpServiceRef {
    HttpServiceRef {
        app: app.clone(),
        service: service.id(),
    }
}

/// A listener for each HTTP service of `app`.
// spec: PRX#http-service-serving
// spec: PRX#route-emission
pub(super) fn wanted_listeners(app: &AppName, services: &AppServices) -> Vec<WantedListener> {
    services
        .iter()
        .filter(|(_, service)| service.service.is_http())
        .map(|(_, service)| WantedListener {
            service: http_service_ref(app, &service.service),
            service_port: service.service.port.get(),
            routes: service_upstream(app, service).proxy_routes(),
        })
        .collect()
}

/// What `service` of `app` answers requests with, whichever way they arrive.
///
/// Used for the app's own ingresses and for site ingresses attached to the
/// service, so that a request is routed the same through either.
// spec: PRX#route-emission
pub(super) fn service_upstream(app: &AppName, service: &AppService) -> ServiceUpstream {
    let def = ServiceProxyDef::of(service);
    ServiceUpstream {
        routes: http_routes(app, service, &def),
        redirects: collect_redirect_routes(&def),
    }
}

/// Everything the emitters need from one service's declaration, read under a
/// single lock.
#[derive(Default)]
struct ServiceProxyDef {
    /// The service's own settings, which its routes resolve against.
    service: ProxySettings,
    /// Every prefix the service declared, and what each is.
    routes: RouteMap,
}

type RouteMap = std::collections::BTreeMap<String, RouteDecl>;

impl ServiceProxyDef {
    fn of(service: &AppService) -> Self {
        let def = service.service.def.lock();
        Self {
            service: def.proxy_settings(),
            routes: def
                .http
                .as_ref()
                .map(|http| http.routes.clone())
                .unwrap_or_default(),
        }
    }

    /// What one prefix declared for itself, for resolution against the
    /// service's own values.
    fn settings(&self, prefix: &str) -> Option<&ProxySettings> {
        self.routes.get(prefix).map(|r| &r.settings)
    }
}

/// Names the budget a resolved limit counts against.
///
/// The name is the identity of the declaration, so a limit the service
/// declared is one budget for the service however many routes inherit it,
/// while a limit a route declared is that route's own. See
/// [`RouteRateLimit::zone`].
fn zone_for(app: &str, service: &str, prefix: &str, scope: RateLimitScope) -> RouteZone {
    match scope {
        RateLimitScope::Route => RouteZone(format!("{app}/{service}{prefix}")),
        // No prefix: every route inheriting the service's limit names the same
        // budget, which is what makes it one budget rather than one each.
        RateLimitScope::Service => RouteZone(format!("{app}/{service}")),
    }
}

/// One route for each prefix a pod binds, with the backends of its routing
/// pool as upstreams. A prefix whose pool is empty is kept with none, which
/// the proxy answers for itself rather than passing to a shorter prefix.
// spec: PRX#route-emission
fn http_routes(
    app: &AppName,
    service: &AppService,
    def: &ServiceProxyDef,
) -> Vec<HttpForwardRoute> {
    service
        .pools
        .iter()
        .filter_map(|(key, pool)| match key {
            PoolKey::Route(prefix) => Some((prefix, pool)),
            PoolKey::Protocol(_) => None,
        })
        .map(|(prefix, pool)| {
            // spec: PRX#compression
            // spec: PRX#balancing
            // Every emitted route carries settings, so a service that declared
            // none still gets the defaults rather than a bare proxy handler.
            let resolved = resolve(&def.service, def.settings(prefix));
            let scope = resolved.rate_limit.map(|rl| rl.scope);
            let proxy = RouteProxy::from_resolved(resolved, || {
                zone_for(
                    app.as_str(),
                    &service.service.id().to_string(),
                    prefix,
                    scope.expect("only called where a limit is in force"),
                )
            });
            HttpForwardRoute {
                prefix: prefix.clone(),
                upstreams: pool
                    .backends
                    .iter()
                    .map(|(ip, port)| format!("[{ip}]:{port}"))
                    .collect(),
                proxy,
            }
        })
        .collect()
}

/// The redirect routes a service declares.
///
/// Unlike [`http_routes`] this reads the service rather than the pods:
/// a redirect answers for itself, so there is no binding to derive it from and
/// no running pod for it to wait on.
// spec: PRX#redirect-routes
fn collect_redirect_routes(def: &ServiceProxyDef) -> Vec<HttpRedirectRoute> {
    def.routes
        .iter()
        .filter_map(|(prefix, decl)| match &decl.kind {
            RouteKind::Redirect(redirect) => Some((prefix, decl, redirect)),
            RouteKind::Proxied { .. } => None,
        })
        .map(|(prefix, decl, redirect)| {
            let resolved = resolve(&def.service, Some(&decl.settings));
            HttpRedirectRoute {
                prefix: prefix.clone(),
                target: redirect.target.iter().map(Into::into).collect(),
                code: redirect.code,
                // spec: PRX#header-operations
                // The response direction alone: a redirect sends no request
                // onward, and a request operation the service declared is
                // ignored on a redirect route rather than refused, so a
                // service-wide declaration need not be written around it.
                //
                // `Location` is dropped by the same rule. The route may not
                // declare an operation on it, but the service may — for its
                // proxied routes — and layering that over a redirect would
                // displace the target the redirect computed, sending every
                // request under the prefix somewhere other than what `to`
                // declares.
                headers: resolved
                    .headers
                    .response
                    .without(REDIRECT_OWNED_HEADER)
                    .into_grouped()
                    .into(),
            }
        })
        .collect()
}

#[cfg(test)]
mod zone_tests {
    use super::*;

    // spec: PRX#rate-limiting
    #[test]
    fn an_inherited_limit_names_one_budget_whatever_prefix_resolves_it() {
        // The failure this guards is a service declaring one limit and getting
        // one budget per route: three routes would let a client spend the
        // limit three times over, and a fourth route would raise it again.
        let service = RateLimitScope::Service;
        let api = zone_for("demo", "web", "/api", service);
        let v1 = zone_for("demo", "web", "/v1", service);
        let root = zone_for("demo", "web", "/", service);

        assert_eq!(api, v1);
        assert_eq!(api, root);
        assert_eq!(api, RouteZone("demo/web".to_string()));
    }

    // spec: PRX#rate-limiting
    #[test]
    fn a_route_declared_limit_names_that_routes_own_budget() {
        let route = RateLimitScope::Route;
        assert_eq!(
            zone_for("demo", "web", "/api/login", route),
            RouteZone("demo/web/api/login".to_string())
        );
        // And is distinct from a sibling's, so a tighter limit on one prefix
        // does not draw on the budget of another.
        assert_ne!(
            zone_for("demo", "web", "/api/login", route),
            zone_for("demo", "web", "/api", route)
        );
    }

    // spec: PRX#rate-limiting
    #[test]
    fn budgets_of_different_services_and_apps_stay_apart() {
        let route = RateLimitScope::Route;
        let a = zone_for("app-one", "web", "/api", route);
        let b = zone_for("app-two", "web", "/api", route);
        let c = zone_for("app-one", "portal", "/api", route);
        assert_ne!(a, b);
        assert_ne!(a, c);
    }

    // The vhost serving a request is not a parameter of `zone_for` at all, so
    // a budget cannot vary by hostname or termination. That is the structural
    // form of the guarantee, which no test could state more strongly.
}

#[cfg(test)]
impl ProxyBuildOutput {
    fn http(&self) -> Vec<(&IngressDef, &ServiceUpstream)> {
        self.ingresses
            .iter()
            .filter_map(|(def, serve, _)| match serve {
                AppServe::Http(upstream) => Some((def, &**upstream)),
                _ => None,
            })
            .collect()
    }

    fn tcp(&self) -> Vec<&L4Route> {
        self.ingresses
            .iter()
            .filter_map(|(_, serve, _)| match serve {
                AppServe::Tcp(route) => Some(route),
                _ => None,
            })
            .collect()
    }

    fn dtls(&self) -> Vec<&DtlsRoute> {
        self.ingresses
            .iter()
            .filter_map(|(_, serve, _)| match serve {
                AppServe::Dtls(route) => Some(route),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod certificate_tests {
    use super::*;
    use crate::{runtime::EphemeralInstanceRegistry, tests::run_test_script_app};

    // spec: ING#certificates
    #[test]
    fn ingresses_terminating_tls_or_dtls_without_http_hand_their_hostnames_to_the_proxy() {
        let app = run_test_script_app(
            r#"
            let raw = app.service("raw");
            raw.ingress("db.example.com", 5432).tls(Terminate.Tls, Output.Tcp);
            raw.ingress("voip.example.com", 5684).tls(Terminate.Dtls, Output.Udp);
            let web = app.service("web").http();
            web.ingress("site.example.com", 443).tls(Terminate.Https, Output.Http1);
        "#,
        );
        let out = collect(
            &app.def.load(),
            &DesiredState::default(),
            &"fd5e:ed12:3456::/48".parse().unwrap(),
            &EphemeralInstanceRegistry::new(),
            &AppName::new_unchecked("demo"),
            &AppServices::collect(&app.def.load(), &[]),
        )
        .expect("collects");
        assert_eq!(out.http().len(), 1, "HTTPS is routed through a vhost");
        let mut hostnames = out.certificate_hostnames;
        hostnames.sort();
        assert_eq!(hostnames, ["db.example.com", "voip.example.com"]);
    }

    // spec: ING#termination
    #[test]
    fn a_tls_ingress_is_terminated_and_a_dtls_ingress_listens_on_udp_alone() {
        let app = run_test_script_app(
            r#"
            let web = app.service("web");
            web.ingress("db.example.com", 5432).tls(Terminate.Tls, Output.Tcp);
            web.ingress("voip.example.com", 5684).tls(Terminate.Dtls, Output.Udp);
            web.ingress("raw.example.com", 2222);
        "#,
        );
        let out = collect(
            &app.def.load(),
            &DesiredState::default(),
            &"fd5e:ed12:3456::/48".parse().unwrap(),
            &EphemeralInstanceRegistry::new(),
            &AppName::new_unchecked("demo"),
            &AppServices::collect(&app.def.load(), &[]),
        )
        .expect("collects");
        let mut routes: Vec<(u16, L4Proto, Option<&str>)> = out
            .tcp()
            .iter()
            .map(|r| (r.port, r.proto, r.hostname.as_deref()))
            .collect();
        routes.sort_by_key(|(port, _, _)| *port);
        assert_eq!(
            routes,
            [
                (2222, L4Proto::Tcp, None),
                (5432, L4Proto::Tcp, Some("db.example.com")),
            ],
            "TLS is terminated for its hostname, and nothing else is"
        );
        let dtls: Vec<_> = out
            .dtls()
            .iter()
            .map(|r| (r.port, r.hostname.as_str(), r.ingress.as_str()))
            .collect();
        assert_eq!(dtls, [(5684, "voip.example.com", "voip.example.com:5684")]);
    }
}

#[cfg(test)]
mod stopped_ingress_tests {
    use super::*;
    use crate::{runtime::EphemeralInstanceRegistry, tests::run_test_script_app};

    // spec: ING#stopped-ingresses
    // spec: OBS#recording
    #[test]
    fn a_stopped_ingress_is_left_out_and_keeps_its_certificate() {
        let app = run_test_script_app(
            r#"
            let web = app.service("web").http();
            let raw = app.service("raw");
            web.ingress("site.example.com", 443).tls(Terminate.Https, Output.Http1).redirect();
            raw.ingress("db.example.com", 5432).tls(Terminate.Tls, Output.Tcp);
            raw.ingress("voip.example.com", 5684).tls(Terminate.Dtls, Output.Udp);
            raw.ingress("raw.example.com", 2222);
            web.ingress("kept.example.com", 443).tls(Terminate.Https, Output.Http1);
        "#,
        );
        let def = app.def.load();
        let name = AppName::new_unchecked("demo");
        let registry = EphemeralInstanceRegistry::new();
        let stopped = def
            .resources
            .keys()
            .filter(|id| id.kind == ResourceKind::Ingress)
            .map(|id| (id.kind, id.name.to_string()))
            .filter(|(_, name)| name != "kept.example.com:443")
            .collect();
        let desired = crate::runtime::desired::compute(
            &name,
            &def,
            None,
            &registry,
            &Default::default(),
            &stopped,
        )
        .expect("computes");

        let out = collect(
            &def,
            &desired,
            &"fd5e:ed12:3456::/48".parse().unwrap(),
            &registry,
            &name,
            &AppServices::collect(&def, &[]),
        )
        .expect("collects");

        let served: Vec<_> = out.ingresses.iter().map(|(d, ..)| &d.hostname).collect();
        assert_eq!(served, ["kept.example.com"]);
        let mut hostnames = out.certificate_hostnames;
        hostnames.sort();
        assert_eq!(
            hostnames,
            ["db.example.com", "site.example.com", "voip.example.com"]
        );

        let recorded = |observations: &[(ResourceInstance, &'static str, _)], name: &str| {
            observations
                .iter()
                .filter(|(i, _, _): &&(ResourceInstance, _, serde_json::Value)| {
                    i.name.as_deref() == Some(name)
                })
                .map(|(_, kind, _)| *kind)
                .collect::<Vec<_>>()
        };
        assert!(recorded(&out.observations, "raw.example.com:2222").is_empty());
        assert_eq!(
            recorded(&out.ready_observations, "raw.example.com:2222"),
            ["stop_sent", "ingress_removed", "ingress_cleaned_up"],
            "it is stopped only once a configuration without it is applied"
        );
        assert!(
            recorded(&out.ready_observations, "kept.example.com:443").is_empty(),
            "a served ingress is recorded ready from the configuration built, \
             which only the caller holds"
        );
    }
}

#[cfg(test)]
mod upstream_port_tests {
    use super::*;
    use crate::{runtime::EphemeralInstanceRegistry, tests::run_test_script_app};

    // spec: ING#declaration
    #[test]
    fn an_ingress_reaches_the_service_at_its_one_port_whatever_its_own_number() {
        let app = run_test_script_app(
            r#"
            let db = app.service("data", 7000);
            db.ingress("db.example.com", 5432).tls(Terminate.Tls, Output.Tcp);
            db.ingress("voip.example.com", 5684).tls(Terminate.Dtls, Output.Udp);
            db.ingress("raw.example.com", 2222);
            app.deployment("app").tcp(9999, db).udp(9999, db);
        "#,
        );
        let out = collect(
            &app.def.load(),
            &DesiredState::default(),
            &"fd5e:ed12:3456::/48".parse().unwrap(),
            &EphemeralInstanceRegistry::new(),
            &AppName::new_unchecked("demo"),
            &AppServices::collect(&app.def.load(), &[]),
        )
        .expect("collects");
        let upstreams: Vec<String> = out
            .tcp()
            .iter()
            .map(|r| r.upstreams.join(","))
            .chain(out.dtls().iter().map(|r| r.upstream.clone()))
            .collect();
        assert_eq!(upstreams.len(), 3);
        for upstream in upstreams {
            assert!(upstream.ends_with("]:7000"), "reaches {upstream}");
        }
    }

    // spec: ING#declaration
    // spec: PRX#http-service-serving
    #[test]
    fn an_ingress_passing_connections_to_an_http_service_goes_to_its_listener() {
        let app = run_test_script_app(
            r#"
            let web = app.service("web", 80).http();
            web.ingress("plain.example.com", 8080);
            web.ingress("tls.example.com", 8443).tls(Terminate.Tls, Output.Tcp);
        "#,
        );
        let out = collect(
            &app.def.load(),
            &DesiredState::default(),
            &"fd5e:ed12:3456::/48".parse().unwrap(),
            &EphemeralInstanceRegistry::new(),
            &AppName::new_unchecked("demo"),
            &AppServices::collect(&app.def.load(), &[]),
        )
        .expect("collects");
        let routes = out.tcp();
        assert_eq!(routes.len(), 2);
        for route in routes {
            let service = route.http_service.as_ref().expect("the listener");
            assert_eq!(service.to_string(), "demo/web");
            assert!(route.upstreams.is_empty());
        }
    }
}

#[cfg(test)]
mod route_emission_tests {
    use super::*;
    use crate::{system::reconcile::RunningPod, tests::run_test_script_app};

    fn running(app: &AppDef, name: &str, ip: &str) -> RunningPod {
        let resource = app
            .resources
            .iter()
            .find(|(id, _)| id.name.as_str() == name)
            .map(|(_, r)| r.clone())
            .unwrap();
        RunningPod {
            instance: ResourceInstance::new_singleton(
                AppName::new_unchecked("demo"),
                ResourceKind::Deployment,
                name,
            ),
            pod_prefix: "fd00:1:2:3::/64".parse().unwrap(),
            pod_ip: ip.parse().unwrap(),
            resource,
            observed_healthy: true,
            stopped_services: Default::default(),
        }
    }

    // spec: PRX#route-emission
    #[test]
    fn two_pods_binding_one_prefix_form_one_route_with_both_upstreams() {
        let app = run_test_script_app(
            r#"
            let svc = app.service("public", 80).http();
            app.deployment("blue").http(3000, svc.route("/api"));
            app.deployment("green").http(4000, svc.route("/api"));
            app.deployment("idle").http(5000, svc.route("/idle"));
        "#,
        );
        let def = app.def.load_full();
        let pods = [
            running(&def, "blue", "fd00:1:2:3::2"),
            running(&def, "green", "fd00:1:2:4::2"),
        ];
        let services = AppServices::collect(&def, &pods);

        let routes = service_upstream(
            &AppName::new_unchecked("demo"),
            services.named("public").unwrap(),
        )
        .routes;

        assert_eq!(routes.len(), 2);
        let api = routes.iter().find(|r| r.prefix == "/api").unwrap();
        let mut upstreams = api.upstreams.clone();
        upstreams.sort();
        assert_eq!(
            upstreams,
            vec!["[fd00:1:2:3::2]:3000", "[fd00:1:2:4::2]:4000"]
        );
        let idle = routes.iter().find(|r| r.prefix == "/idle").unwrap();
        assert!(
            idle.upstreams.is_empty(),
            "a prefix with no running pod is still emitted"
        );
    }
}
