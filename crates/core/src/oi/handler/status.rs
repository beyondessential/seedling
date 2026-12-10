use std::{collections::HashMap, net::SocketAddr, sync::Arc};

use seedling_protocol::error::{ErrorCode, OiError};
use serde::Deserialize;
use serde_json::json;

use crate::{
    oi::state::OiState,
    runtime::{apps::status as app_status, faults},
    system::{
        translator::{self, Inspection, TranslatorEnv},
        types::ContainerStatus,
    },
};

use super::{HandlerResult, RequestCtx};

/// Whether any of the component's containers is running, or `None` when a
/// container could not be inspected and none was seen running.
async fn component_status(state: &Arc<OiState>, containers: &[&str]) -> Option<&'static str> {
    let mut undetermined = false;
    for name in containers {
        match state.container_runtime.inspect(name).await {
            Ok(Some(s)) if matches!(s.status, ContainerStatus::Running) => return Some("running"),
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(container = %name, error = %e, "could not inspect an infrastructure container");
                undetermined = true;
            }
        }
    }
    if undetermined { None } else { Some("stopped") }
}

/// Liveness probe. Clients wanting to confirm the daemon is reachable and
/// responsive use this instead of /server/status — it never touches the
/// container runtime, never allocates a registry read lock, and returns the
/// same shape regardless of daemon state.
// spec: STS#liveness
pub(crate) fn ping() -> HandlerResult {
    Ok(json!({}))
}

// spec: STS#infrastructure-status
pub(crate) async fn get_infra_status(state: &Arc<OiState>) -> HandlerResult {
    let proxy = component_status(state, &["seedling-caddy-blue", "seedling-caddy-green"]).await;
    let resolver = component_status(
        state,
        &["seedling-resolver-blue", "seedling-resolver-green"],
    )
    .await;
    let nat64 = translator_status(state).await;
    Ok(json!({ "proxy": proxy, "resolver": resolver, "nat64": nat64 }))
}

/// The NAT64 translator's state: `inactive` while NAT64 is not, otherwise
/// whether it is set up, or `None` when that cannot be established.
// spec: STS#infrastructure-status
async fn translator_status(state: &Arc<OiState>) -> Option<&'static str> {
    if !crate::sysconst::get().nat64_active {
        return Some("inactive");
    }
    let data_dir = state.db_path.parent().unwrap_or(&state.db_path);
    let env = TranslatorEnv {
        container: &*state.container_runtime,
        process: &*state.driver.process,
        host: &*state.driver.translator,
        db: &state.db,
        data_dir,
        host_prefix: &state.node_prefix,
    };
    let inspection = translator::inspect(&env).await;
    if let Err(e) = &inspection {
        tracing::warn!(error = %e, "could not inspect the NAT64 translator");
    }
    translator_state(inspection.ok())
}

/// The translator's reported state, from an inspection that could be made.
// spec: STS#infrastructure-status
fn translator_state(inspection: Option<Inspection>) -> Option<&'static str> {
    match inspection? {
        Inspection::SetUp { .. } => Some("running"),
        Inspection::Absent | Inspection::Partial(_) => Some("stopped"),
    }
}

// spec: STS#server-status
pub(crate) fn get_status(state: &OiState) -> HandlerResult {
    let uptime = state.start_time.elapsed().as_secs();
    let hostname = crate::sysconst::detect_node_name().unwrap_or_else(|_| "unknown".into());
    // A status that cannot be derived leaves both counts undetermined, rather
    // than reporting fewer apps than there are.
    let apps = match app_status::all(&state.registry, &state.scheduler, &state.db) {
        Ok(apps) => Some(apps),
        Err(e) => {
            tracing::warn!(error = %e, "could not read the apps' status for the server status");
            None
        }
    };
    let apps_total = apps.as_ref().map(Vec::len);
    let apps_by_status = apps.as_ref().map(|apps| {
        let mut by_status: HashMap<&'static str, usize> = HashMap::new();
        for (_, status) in apps {
            *by_status.entry(status.name()).or_insert(0) += 1;
        }
        by_status
    });

    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "hostname": hostname,
        "uptime_secs": uptime,
        "spki_fingerprint": state.spki_fingerprint.get().cloned().unwrap_or_default(),
        "secret_key": state.secret_key.as_str(),
        "apps_total": apps_total,
        "apps_by_status": apps_by_status,
        // spec: STS#server-status — the literal 0 here reported no operation in
        // progress however busy the runtime was. One operation is active at a
        // time; queued ones are waiting, not in progress, so they are not
        // counted.
        "active_operations": usize::from(state.scheduler.lock().active().is_some()),
        "active_faults": state
            .db
            .call(faults::count_active_faults)
            .map_err(|e| tracing::warn!(error = %e, "could not count the active faults"))
            .ok(),
        "active_shells": state.shells.list(None).len(),
        "active_forwards": state.forwards.lock().count(),
    }))
}

// spec: STS#host-checks
pub(crate) fn get_host(state: &OiState) -> HandlerResult {
    serde_json::to_value(state.host.latest().to_result())
        .map_err(|e| OiError::internal(format!("cannot encode the host checks and facts: {e}")))
}

#[derive(Debug, Deserialize)]
pub(crate) struct WebListenersParams {
    addresses: Vec<String>,
}

// spec: STS#web-interface-listeners
pub(crate) fn report_web_listeners(
    state: &OiState,
    params: WebListenersParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let kind = ctx.events.actor.kind.as_deref();
    if kind != Some("web") {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!(
                "only a web interface reports its listeners, not a client of kind {}",
                kind.map_or_else(|| "none".to_owned(), |kind| format!("{kind:?}"))
            ),
        ));
    }
    let mut addresses = Vec::with_capacity(params.addresses.len());
    let mut malformed = Vec::new();
    for (index, value) in params.addresses.iter().enumerate() {
        match value.parse::<SocketAddr>() {
            Ok(address) => addresses.push(address),
            Err(_) => malformed.push(format!("addresses[{index}] ({value:?})")),
        }
    }
    if !malformed.is_empty() {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("not a socket address: {}", malformed.join(", ")),
        ));
    }
    state.web_listeners.report(ctx.connection, addresses);
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use std::{
        net::{IpAddr, Ipv4Addr, Ipv6Addr},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use futures_util::FutureExt as _;
    use seedling_protocol::{actor::Actor, host::HostFacts};
    use serde_json::json;

    use crate::{
        oi::test_support::TestOi,
        system::{
            BoxFuture,
            host_report::{Check, HostCheck, HostSource, btrfs},
            stub::StubHostSource,
        },
    };

    /// The stub host, counting the checks it is asked to run, with one fact
    /// determined.
    #[derive(Default)]
    struct Counting(AtomicUsize);

    impl HostSource for Counting {
        fn check(&self, check: HostCheck) -> BoxFuture<'static, Check> {
            self.0.fetch_add(1, Ordering::SeqCst);
            StubHostSource.check(check)
        }

        fn btrfs(&self) -> BoxFuture<'static, Result<Vec<btrfs::Filesystem>, Check>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            StubHostSource.btrfs()
        }

        fn machine_facts(&self) -> BoxFuture<'static, HostFacts> {
            async {
                HostFacts {
                    cpu_cores: Some(8),
                    ..HostFacts::default()
                }
            }
            .boxed()
        }

        fn munin(&self) -> BoxFuture<'static, Result<bool, String>> {
            StubHostSource.munin()
        }

        fn local_addresses(&self) -> BoxFuture<'static, Result<Vec<IpAddr>, String>> {
            StubHostSource.local_addresses()
        }

        fn public_ipv4(&self) -> BoxFuture<'static, Result<Ipv4Addr, String>> {
            StubHostSource.public_ipv4()
        }

        fn public_ipv6(&self) -> BoxFuture<'static, Result<Ipv6Addr, String>> {
            StubHostSource.public_ipv6()
        }
    }

    // spec: STS#host-checks
    #[test]
    fn the_host_before_its_checks_first_run_has_nothing_to_give() {
        let oi = TestOi::new();
        assert_eq!(
            oi.call("/server/host", json!({})).unwrap(),
            json!({ "checked_at": null, "facts": {}, "checks": [] })
        );
    }

    // spec: STS#host-checks
    #[test]
    fn the_host_gives_the_latest_ticks_results_without_running_a_check() {
        let source = Arc::new(Counting::default());
        let oi = TestOi::with_host_source(Arc::clone(&source) as _);
        let state = Arc::clone(&oi.state);
        oi.block_on(async move { crate::runtime::host::run_tick(&state, false).await });
        let ran = source.0.load(Ordering::SeqCst);

        let host = oi.call("/server/host", json!({})).unwrap();
        let again = oi.call("/server/host", json!({})).unwrap();
        assert_eq!(
            source.0.load(Ordering::SeqCst),
            ran,
            "answering ran a check"
        );
        assert_eq!(host, again);

        assert!(host["checked_at"].is_string(), "{host}");
        assert_eq!(host["facts"], json!({ "cpuCores": 8 }));
        let names: Vec<_> = host["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|check| check["check"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "disk_free",
                "inodes",
                "memory",
                "load",
                "btrfs",
                "time_sync",
                "distrusted_roots",
                "tailscale_config",
            ]
        );
        assert_eq!(host["checks"][0]["result"], "skipped");
        assert!(host["checks"][0]["detail"]["summary"].is_string());
    }

    fn web() -> Actor {
        Actor {
            kind: Some("web".into()),
            id: Some("abcd1234".into()),
            display: Some("seedling-web".into()),
            session: None,
        }
    }

    fn reported(oi: &TestOi) -> Vec<String> {
        oi.state
            .web_listeners
            .addresses()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    // spec: STS#web-interface-listeners
    #[test]
    fn a_web_interface_reports_its_listeners_and_a_later_report_replaces_them() {
        let oi = TestOi::new();
        let result = oi
            .call_from(
                web(),
                1,
                "/server/web-listeners",
                json!({ "addresses": ["127.0.0.1:7894", "[::1]:7894"] }),
            )
            .unwrap();
        assert_eq!(result, json!({}));
        assert_eq!(reported(&oi), ["127.0.0.1:7894", "[::1]:7894"]);

        oi.call_from(
            web(),
            1,
            "/server/web-listeners",
            json!({ "addresses": ["127.0.0.1:8000"] }),
        )
        .unwrap();
        assert_eq!(reported(&oi), ["127.0.0.1:8000"]);
    }

    // spec: STS#web-interface-listeners
    #[test]
    fn the_reports_of_connections_are_held_apart_and_dropped_when_each_closes() {
        let oi = TestOi::new();
        for (connection, address) in [(1, "127.0.0.1:7894"), (2, "127.0.0.1:9000")] {
            oi.call_from(
                web(),
                connection,
                "/server/web-listeners",
                json!({ "addresses": [address] }),
            )
            .unwrap();
        }
        assert_eq!(reported(&oi), ["127.0.0.1:7894", "127.0.0.1:9000"]);
        oi.state.web_listeners.close(1);
        assert_eq!(reported(&oi), ["127.0.0.1:9000"]);
    }

    // spec: STS#web-interface-listeners
    #[test]
    fn a_client_that_is_not_a_web_interface_is_refused() {
        let oi = TestOi::new();
        let params = json!({ "addresses": ["127.0.0.1:7894"] });
        let none = Actor::default();
        let ctl = Actor {
            kind: Some("ctl".into()),
            ..Actor::default()
        };
        for actor in [none, ctl] {
            let (code, _) = oi
                .call_from(actor, 1, "/server/web-listeners", params.clone())
                .unwrap_err();
            assert_eq!(code, "requirements_invalid");
        }
        assert!(reported(&oi).is_empty());
    }

    // spec: STS#web-interface-listeners
    #[test]
    fn a_value_that_is_not_a_socket_address_is_refused_and_replaces_nothing() {
        let oi = TestOi::new();
        oi.call_from(
            web(),
            1,
            "/server/web-listeners",
            json!({ "addresses": ["127.0.0.1:7894"] }),
        )
        .unwrap();
        for bad in [
            json!({ "addresses": ["127.0.0.1"] }),
            json!({ "addresses": ["localhost:7894"] }),
            json!({ "addresses": ["127.0.0.1:7894", "::1:7894x"] }),
            json!({ "addresses": [7894] }),
            json!({ "addresses": "127.0.0.1:7894" }),
            json!({}),
            json!(null),
        ] {
            let (code, _) = oi
                .call_from(web(), 1, "/server/web-listeners", bad.clone())
                .unwrap_err();
            assert_eq!(code, "requirements_invalid", "{bad}");
        }
        assert_eq!(reported(&oi), ["127.0.0.1:7894"]);
    }

    // spec: STS#server-status
    #[test]
    fn a_member_that_cannot_be_read_is_null_not_zero_or_empty() {
        let oi = TestOi::with_app("demo");
        oi.install("demo");
        oi.state
            .db
            .call(|db| db.conn.execute_batch("DROP TABLE faults;").unwrap());

        let status = oi.call("/server/status", json!({})).unwrap();
        assert_eq!(status["active_faults"], json!(null));
        assert_eq!(status["apps_total"], json!(null));
        assert_eq!(status["apps_by_status"], json!(null));
        assert_eq!(
            status["active_shells"],
            json!(0),
            "a member that can be read is still reported"
        );
    }

    // spec: STS#server-status
    #[test]
    fn the_secret_key_form_is_reported() {
        let oi = TestOi::new();
        let status = oi.call("/server/status", json!({})).unwrap();
        assert_eq!(status["secret_key"], json!("sealed"));
    }

    // spec: STS#infrastructure-status
    #[test]
    fn the_translator_runs_only_while_set_up_and_is_null_when_unknown() {
        use crate::system::translator::Inspection;
        assert_eq!(
            super::translator_state(Some(Inspection::SetUp { current: false })),
            Some("running")
        );
        assert_eq!(
            super::translator_state(Some(Inspection::Partial("down".into()))),
            Some("stopped")
        );
        assert_eq!(
            super::translator_state(Some(Inspection::Absent)),
            Some("stopped")
        );
        assert_eq!(super::translator_state(None), None);
    }

    // spec: STS#infrastructure-status
    #[test]
    fn a_component_that_cannot_be_inspected_is_null_not_stopped() {
        let oi = TestOi::with_unreadable_containers();
        let status = oi.block_on(super::get_infra_status(&oi.state)).unwrap();
        assert_eq!(status["proxy"], json!(null));
        assert_eq!(status["resolver"], json!(null));
        assert_eq!(status["nat64"], json!("inactive"));

        let healthy = TestOi::new();
        let status = healthy
            .block_on(super::get_infra_status(&healthy.state))
            .unwrap();
        assert_eq!(status["proxy"], json!("stopped"));
    }
}
