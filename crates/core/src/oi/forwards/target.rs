use std::collections::HashSet;

use super::registry::ForwardProto;
use crate::defs::{app::AppDef, pod::PodDef, resource::Resource, service::Service};

/// What an app's services carry, as `(service, port, proto)`.
pub type CarriedPorts = HashSet<(String, u16, ForwardProto)>;

// spec: FWD#requesting-a-forward
// spec: FWD#forward-lifetime
/// Collect what an app's services carry: anything else its services' addresses
/// route nowhere.
///
/// Collected in one pass so a caller checking many forwards walks the
/// definition once, rather than once per forward while holding a lock the
/// datagram path needs.
pub fn carried_ports(def: &AppDef) -> CarriedPorts {
    let mut carried = CarriedPorts::new();
    for resource in def.resources.values() {
        match resource {
            Resource::Service(service) if service.is_http() => {
                carried.insert(carries(service, ForwardProto::Tcp));
            }
            Resource::Deployment(dep) => {
                collect_pod_ports(&dep.def.lock().pod.lock(), &mut carried)
            }
            Resource::Job(job) => collect_pod_ports(&job.def.lock().pod.lock(), &mut carried),
            _ => {}
        }
    }
    carried
}

/// The port of `service`, if it carries `proto` in `def`.
pub fn port_carrying(def: &AppDef, service: &str, proto: &ForwardProto) -> Option<u16> {
    carried_ports(def)
        .into_iter()
        .find(|(name, _, carried)| name == service && carried == proto)
        .map(|(_, port, _)| port)
}

fn carries(service: &Service, proto: ForwardProto) -> (String, u16, ForwardProto) {
    (service.name.as_str().to_owned(), service.port.get(), proto)
}

fn collect_pod_ports(pod: &PodDef, carried: &mut CarriedPorts) {
    let tcp = pod.tcp_bindings.iter().map(|b| (b, ForwardProto::Tcp));
    let udp = pod.udp_bindings.iter().map(|b| (b, ForwardProto::Udp));
    carried.extend(tcp.chain(udp).map(|(b, proto)| carries(&b.service, proto)));
}

#[cfg(test)]
mod tests {
    use seedling_protocol::names::AppName;

    use super::*;

    fn appdef_from(script: &str) -> std::sync::Arc<AppDef> {
        let name = AppName::new("testapp").unwrap();
        let (app, err) = crate::runtime::apps::evaluate_script(
            &name,
            script,
            &std::collections::BTreeMap::new(),
            &crate::ScriptLimits::default(),
        );
        assert!(err.is_none(), "script error: {err:?}");
        app.def.load_full()
    }

    // spec: FWD#requesting-a-forward
    #[test]
    fn a_service_carries_what_a_pod_binds_it_for_and_an_http_service_tcp() {
        let def = appdef_from(
            r#"
            let db = app.service("database", 5433);
            let dns = app.service("dns", 53);
            let queue = app.service("queue", 9999);
            let web = app.service("web", 80).http();
            app.deployment("postgres").image("docker.io/library/postgres:16").tcp(5432, db);
            app.job("resolver").image("docker.io/library/unbound:1").udp(53, dns);
            app.deployment("client").image("docker.io/library/psql:1").mount(queue);
        "#,
        );
        let port = |service: &str, proto| port_carrying(&def, service, &proto);

        assert_eq!(port("database", ForwardProto::Tcp), Some(5433));
        assert_eq!(port("database", ForwardProto::Udp), None);
        assert_eq!(
            port("queue", ForwardProto::Tcp),
            None,
            "a mount reaches a service; it does not serve one"
        );
        assert_eq!(port("dns", ForwardProto::Udp), Some(53));
        assert_eq!(port("dns", ForwardProto::Tcp), None);
        assert_eq!(
            port("web", ForwardProto::Tcp),
            Some(80),
            "the proxy answers for an HTTP service no pod binds"
        );
        assert_eq!(port("web", ForwardProto::Udp), None);
        assert_eq!(port("nope", ForwardProto::Tcp), None);
    }
}
