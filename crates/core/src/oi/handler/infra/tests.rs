use seedling_protocol::{
    actor::Actor,
    infra::{ComponentState, InfraStatus},
};
use serde_json::{Value, json};

use super::*;
use crate::{oi::test_support::TestOi, system::types::VERSION_LABEL};

fn read(oi: &TestOi) -> InfraStatus {
    serde_json::from_value(oi.block_on(status(&oi.state)).unwrap()).unwrap()
}

/// A harness with a running container for each of `containers`, each a name
/// and the image it runs.
fn running_with(containers: &[(&str, &str)]) -> TestOi {
    let with_none: Vec<_> = containers.iter().map(|&(n, i)| (n, i, None)).collect();
    running_recorded(&with_none)
}

/// [`running_with`], each container also carrying the version the runtime
/// recorded as it started it, where it did.
fn running_recorded(containers: &[(&str, &str, Option<&str>)]) -> TestOi {
    let (oi, runtime) = TestOi::with_containers();
    for (name, image, version) in containers {
        runtime.seed_container_from(name, image);
        runtime.relabel(name, VERSION_LABEL, *version);
    }
    oi
}

fn direct_traffic_to(oi: &TestOi, container: &'static str) {
    oi.state
        .db
        .call(move |db| {
            db.conn.execute(
                "INSERT INTO caddy_state (singleton, active_container) VALUES (1, ?1)",
                [container],
            )
        })
        .unwrap();
}

// spec: STS#infrastructure-status
#[test]
fn a_component_with_no_containers_is_stopped() {
    let status = read(&TestOi::new());
    for (component, software) in [(status.proxy, "Caddy"), (status.resolver, "CoreDNS")] {
        assert_eq!(component.state, Some(ComponentState::Stopped));
        assert_eq!(component.software, software);
        assert!(component.image.is_some());
        assert_eq!(component.instances, Some(vec![]));
    }
}

// spec: STS#infrastructure-status
#[test]
fn a_running_proxy_is_given_with_what_it_runs() {
    let oi = running_with(&[(CADDY_GREEN, CADDY_IMAGE)]);
    direct_traffic_to(&oi, CADDY_GREEN);
    let proxy = read(&oi).proxy;
    assert_eq!(proxy.state, Some(ComponentState::Running));
    let [instance] = &proxy.instances.unwrap()[..] else {
        panic!("one instance runs");
    };
    assert_eq!(instance.name.as_deref(), Some(CADDY_GREEN));
    assert_eq!(instance.serving, Some(true));
    assert_eq!(instance.version, Some(proxy.version));
    assert_eq!(instance.image, proxy.image);
    assert!(instance.started_at.is_some());
}

// spec: STS#infrastructure-status
#[test]
fn an_upgrading_proxy_has_both_instances_and_one_serving() {
    let old = "ghcr.io/beyondessential/seedling-caddy:2.10.0-4";
    let oi = running_recorded(&[
        (CADDY_BLUE, old, Some("2.10.0")),
        (CADDY_GREEN, CADDY_IMAGE, Some(PROXY.version())),
    ]);
    direct_traffic_to(&oi, CADDY_BLUE);
    let proxy = read(&oi).proxy;
    assert_eq!(proxy.state, Some(ComponentState::Upgrading));
    let instances = proxy.instances.unwrap();
    let of = |name| {
        instances
            .iter()
            .find(|i| i.name.as_deref() == Some(name))
            .unwrap()
    };
    assert_eq!(of(CADDY_BLUE).serving, Some(true));
    assert_eq!(of(CADDY_BLUE).version.as_deref(), Some("2.10.0"));
    assert_eq!(of(CADDY_BLUE).image.as_deref(), Some(old));
    assert_eq!(of(CADDY_GREEN).serving, Some(false));
    assert_eq!(of(CADDY_GREEN).version, Some(proxy.version));
}

// spec: STS#infrastructure-status
#[test]
fn which_proxy_serves_is_null_when_it_cannot_be_read() {
    let oi = running_with(&[(CADDY_BLUE, CADDY_IMAGE)]);
    oi.state
        .db
        .call(|db| db.conn.execute_batch("DROP TABLE caddy_state"))
        .unwrap();
    let proxy = read(&oi).proxy;
    assert_eq!(proxy.state, Some(ComponentState::Running));
    assert_eq!(proxy.instances.unwrap()[0].serving, None);
}

// spec: STS#infrastructure-status
#[test]
fn a_component_that_cannot_be_inspected_is_null_not_stopped() {
    let oi = TestOi::with_unreadable_containers();
    let status = oi.block_on(status(&oi.state)).unwrap();
    for component in ["proxy", "resolver"] {
        assert_eq!(status[component]["state"], Value::Null);
        assert_eq!(status[component]["instances"], Value::Null);
        assert!(status[component]["version"].is_string());
    }
    assert_eq!(status["nat64"]["state"], "inactive");
    assert_eq!(status["nat64"]["instances"], Value::Null);
    assert_eq!(status["daemon"]["state"], "running");
}

// spec: STS#infrastructure-status
#[test]
fn which_proxy_serves_is_null_where_the_record_names_one_that_is_not_running() {
    let oi = running_with(&[(CADDY_GREEN, CADDY_IMAGE)]);
    direct_traffic_to(&oi, CADDY_BLUE);
    let proxy = read(&oi).proxy;
    assert_eq!(proxy.state, Some(ComponentState::Running));
    assert_eq!(proxy.instances.unwrap()[0].serving, None);
}

// spec: STS#infrastructure-status
#[test]
fn the_one_resolver_running_serves_and_neither_of_two_is_known_to() {
    let oi = running_with(&[(RESOLVER_BLUE, RESOLVER_IMAGE)]);
    let instances = read(&oi).resolver.instances.unwrap();
    assert_eq!(instances[0].serving, Some(true));

    let oi = running_with(&[
        (RESOLVER_BLUE, RESOLVER_IMAGE),
        (RESOLVER_GREEN, RESOLVER_IMAGE),
    ]);
    let instances = read(&oi).resolver.instances.unwrap();
    assert_eq!(instances.len(), 2);
    assert!(instances.iter().all(|i| i.serving.is_none()));
}

// spec: STS#infrastructure-status
#[test]
fn a_translator_container_running_outside_active_nat64_does_not_serve() {
    let oi = running_with(&[(TRANSLATOR_CONTAINER, TRANSLATOR_IMAGE)]);
    let nat64 = read(&oi).nat64;
    assert_eq!(nat64.state, Some(ComponentState::Inactive));
    assert_eq!(nat64.instances.unwrap()[0].serving, Some(false));
}

// spec: STS#infrastructure-status
#[test]
fn the_translator_runs_only_while_set_up_and_is_null_when_unknown() {
    assert_eq!(translator_state(Seen::SetUp), Some(ComponentState::Running));
    assert_eq!(
        translator_state(Seen::NotSetUp),
        Some(ComponentState::Stopped)
    );
    assert_eq!(translator_state(Seen::Unknown), None);
}

// spec: STS#infrastructure-status
#[test]
fn the_daemon_is_given_as_this_build() {
    let oi = TestOi::new();
    let daemon = read(&oi).daemon;
    assert_eq!(daemon.state, Some(ComponentState::Running));
    assert_eq!(daemon.version, SEEDLING_VERSION);
    assert_eq!(daemon.image, None);
    let instances = daemon.instances.unwrap();
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0].name, None);
    assert_eq!(instances[0].started_at, Some(oi.state.started_at));
}

// spec: STS#infrastructure-status
#[test]
fn each_connected_web_interface_is_an_instance_as_it_reports_itself() {
    let oi = TestOi::new();
    let web = read(&oi).web;
    assert_eq!(web.state, Some(ComponentState::Disconnected));
    assert_eq!(web.instances, Some(vec![]));

    for (connection, version, started_at) in [
        (1, "0.27.0", "2026-12-02T00:00:00Z"),
        (2, "0.26.0", "2026-12-01T00:00:00Z"),
        // The second one's connection for a stream it relays.
        (3, "0.26.0", "2026-12-01T00:00:00Z"),
    ] {
        let actor = Actor {
            kind: Some("web".into()),
            ..Actor::default()
        };
        oi.call_from(
            actor,
            connection,
            "/server/web-listeners",
            json!({ "addresses": [], "version": version, "started_at": started_at }),
        )
        .unwrap();
    }
    let web = read(&oi).web;
    assert_eq!(web.state, Some(ComponentState::Running));
    let instances = web.instances.unwrap();
    let versions: Vec<_> = instances.iter().map(|i| i.version.as_deref()).collect();
    assert_eq!(versions, [Some("0.26.0"), Some("0.27.0")]);
    assert_eq!(
        instances[0].started_at,
        Some("2026-12-01T00:00:00Z".parse().unwrap())
    );
}

// spec: STS#infrastructure-status
#[test]
fn an_instance_names_the_version_recorded_as_it_started() {
    let caddy = "ghcr.io/beyondessential/seedling-caddy";
    let rc = format!("{caddy}:2.11-rc1");
    let oi = running_recorded(&[(CADDY_BLUE, &rc, Some("2.11-rc1"))]);
    let proxy = read(&oi).proxy;
    assert_eq!(
        proxy.instances.unwrap()[0].version.as_deref(),
        Some("2.11-rc1")
    );
}

// spec: STS#infrastructure-status
#[test]
fn an_instance_with_no_version_recorded_names_its_components_only_for_its_image() {
    let oi = running_with(&[(CADDY_BLUE, CADDY_IMAGE)]);
    let proxy = read(&oi).proxy;
    assert_eq!(proxy.instances.unwrap()[0].version, Some(proxy.version));

    // The tag is not read for a version.
    let oi = running_with(&[(CADDY_BLUE, "ghcr.io/beyondessential/seedling-caddy:2.10.0")]);
    assert_eq!(read(&oi).proxy.instances.unwrap()[0].version, None);
}
