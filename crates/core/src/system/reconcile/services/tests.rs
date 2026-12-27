use std::net::Ipv6Addr;

use seedling_protocol::names::AppName;

use super::*;
use crate::{
    defs::resource::ResourceKind, runtime::identity::ResourceInstance, tests::run_test_script_app,
};

/// A running pod of the resource `name` of `app`, at `ip`.
pub(crate) fn running(app: &AppDef, name: &str, ip: &str, healthy: bool) -> RunningPod {
    let (id, resource) = app
        .resources
        .iter()
        .find(|(id, _)| {
            id.name.as_str() == name
                && matches!(id.kind, ResourceKind::Deployment | ResourceKind::Job)
        })
        .expect("the app declares the workload");
    RunningPod {
        instance: ResourceInstance::new_singleton(AppName::new_unchecked("demo"), id.kind, name),
        pod_prefix: ipnet::Ipv6Net::new(ip.parse().unwrap(), 64)
            .unwrap()
            .trunc(),
        pod_ip: ip.parse().unwrap(),
        resource: resource.clone(),
        observed_healthy: healthy,
        stopped_services: Default::default(),
    }
}

fn ip(s: &str) -> Ipv6Addr {
    s.parse().unwrap()
}

const WEB: &str = r#"
    let web = app.service("web", 80).http();
    app.deployment("api").image("docker.io/library/nginx:1")
        .http(3000, web.route("/api"));
    app.deployment("api-canary").image("docker.io/library/nginx:1")
        .http(3000, web.route("/api"));
    app.deployment("front").image("docker.io/library/nginx:1")
        .http(8080, web.route("/"));
    let dns = app.service("dns", 53);
    app.deployment("resolver").image("docker.io/library/unbound:1")
        .tcp(5300, dns).udp(5300, dns);
    app.service("unbound");
"#;

// spec: LCY#routing-pool
// spec: PRX#route-emission
#[test]
fn an_http_service_has_a_pool_for_each_route_and_another_one_for_each_protocol() {
    let app = run_test_script_app(WEB);
    let def = app.def.load_full();
    let services = AppServices::collect(
        &def,
        &[
            running(&def, "api", "fd00:1:2:1::2", true),
            running(&def, "front", "fd00:1:2:2::2", true),
            running(&def, "resolver", "fd00:1:2:3::2", true),
        ],
    );

    let web = services.named("web").unwrap();
    let pools: Vec<_> = web
        .pools
        .iter()
        .map(|(key, pool)| (key.to_string(), pool.backends.clone()))
        .collect();
    assert_eq!(
        pools,
        [
            ("route '/'".to_owned(), vec![(ip("fd00:1:2:2::2"), 8080)]),
            ("route '/api'".to_owned(), vec![(ip("fd00:1:2:1::2"), 3000)]),
        ]
    );

    let dns = services.named("dns").unwrap();
    let pools: Vec<_> = dns.pools.keys().map(ToString::to_string).collect();
    assert_eq!(pools, ["TCP", "UDP"]);

    assert!(services.named("unbound").unwrap().pools.is_empty());
}

// spec: LCY#routing-pool
// spec: FLT#ingress-and-service-faults
#[test]
fn each_pool_prefers_its_own_healthy_backends_and_falls_back_on_its_own() {
    let app = run_test_script_app(WEB);
    let def = app.def.load_full();
    let services = AppServices::collect(
        &def,
        &[
            running(&def, "api", "fd00:1:2:1::2", false),
            running(&def, "api-canary", "fd00:1:2:4::2", true),
            running(&def, "front", "fd00:1:2:2::2", false),
        ],
    );
    let web = services.named("web").unwrap();
    assert_eq!(
        web.pools[&PoolKey::Route("/api".to_owned())].backends,
        [(ip("fd00:1:2:4::2"), 3000)],
        "the unhealthy backend is left out while another is healthy"
    );
    assert_eq!(
        web.pools[&PoolKey::Route("/".to_owned())].backends,
        [(ip("fd00:1:2:2::2"), 8080)],
        "a pool with no healthy backend holds the unhealthy ones"
    );
    let degraded: Vec<_> = web.degraded().iter().map(ToString::to_string).collect();
    assert_eq!(degraded, ["route '/'"]);
    assert!(
        services.named("dns").unwrap().degraded().is_empty(),
        "a pool with nothing running has not fallen back to anything"
    );
}

// spec: LCY#services
#[test]
fn a_service_is_ready_while_any_pool_has_a_backend_or_it_only_redirects() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http();
        app.deployment("front").image("docker.io/library/nginx:1").http(8080, web.route("/"));
        app.job("batch").image("docker.io/library/nginx:1").http(8080, web.route("/batch"));
        web.route("/old").redirect("/new");
        app.service("moved").http().route("/old").redirect("/new");
        app.service("nothing").http();
    "#,
    );
    let def = app.def.load_full();
    let ready = |pods: &[RunningPod], name: &str| {
        AppServices::collect(&def, pods)
            .named(name)
            .unwrap()
            .is_ready()
    };
    let front = running(&def, "front", "fd00:1:2:1::2", true);
    assert!(ready(&[front], "web"), "though the job is not running");
    assert!(
        !ready(&[], "web"),
        "a redirect does not stand in for the pools of a service that has some"
    );
    assert!(ready(&[], "moved"));
    assert!(!ready(&[], "nothing"));
}

// spec: LCY#routing-pool
#[test]
fn a_stopped_service_keeps_its_pools_and_no_backends() {
    let app = run_test_script_app(WEB);
    let def = app.def.load_full();
    let mut front = running(&def, "front", "fd00:1:2:2::2", true);
    front.stopped_services = std::sync::Arc::new(["web".to_owned()].into());
    let services = AppServices::collect(&def, &[front]);
    let web = services.named("web").unwrap();
    assert_eq!(web.pools.len(), 2);
    assert!(web.pools.values().all(|pool| pool.backends.is_empty()));
}
