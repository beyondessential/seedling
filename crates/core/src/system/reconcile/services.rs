//! The services of one app as a tick finds them: what each is declared as, and
//! which running pods receive its traffic.
//!
//! The proxy's routes, the translation rules, the service routes and the
//! observed readiness of a service all read the same pools from here, so they
//! cannot disagree about who answers.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    net::Ipv6Addr,
};

use seedling_protocol::names::AppName;

use super::{AppSnapshot, RunningPod};
use crate::{
    defs::{
        app::AppDef,
        pod::PodDef,
        resource::Resource,
        service::{BoundService, RouteKind, Service, ServiceId},
    },
    system::types::ForwardProto,
};

/// The services of each app, by app.
pub(crate) type ServicesByApp = HashMap<AppName, AppServices>;

/// Which of a service's traffic a pool receives.
// spec: LCY#routing-pool
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PoolKey {
    /// Requests the route of this prefix claims, on an HTTP service.
    Route(String),
    /// Everything of one protocol, on any other service.
    Protocol(ForwardProto),
}

impl fmt::Display for PoolKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Route(prefix) => write!(f, "route '{prefix}'"),
            Self::Protocol(ForwardProto::Tcp) => f.write_str("TCP"),
            Self::Protocol(ForwardProto::Udp) => f.write_str("UDP"),
            Self::Protocol(ForwardProto::Both) => f.write_str("TCP and UDP"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Pool {
    /// `(pod address, pod port)`, in the order the pods run.
    pub backends: Vec<(Ipv6Addr, u16)>,
    /// No backend is healthy, so the pool holds every running one.
    pub degraded: bool,
}

impl Pool {
    /// The healthy backends, or every running one where none is healthy.
    // spec: LCY#routing-pool
    fn of(candidates: Vec<((Ipv6Addr, u16), bool)>) -> Self {
        let any_healthy = candidates.iter().any(|(_, healthy)| *healthy);
        Self {
            degraded: !any_healthy && !candidates.is_empty(),
            backends: candidates
                .into_iter()
                .filter(|(_, healthy)| *healthy || !any_healthy)
                .map(|(backend, _)| backend)
                .collect(),
        }
    }
}

/// One service, and a pool for each kind of traffic a pod binds it for. A pool
/// no running pod belongs to is held empty.
#[derive(Debug, Clone)]
pub(crate) struct AppService {
    pub service: Service,
    pub pools: BTreeMap<PoolKey, Pool>,
}

impl AppService {
    /// Whether traffic for the service can be answered.
    // spec: LCY#services
    pub fn is_ready(&self) -> bool {
        if self.pools.is_empty() {
            return self.redirects();
        }
        self.pools.values().any(|pool| !pool.backends.is_empty())
    }

    /// Whether the service answers some of its requests itself.
    // spec: HTTP#route-redirects
    pub fn redirects(&self) -> bool {
        self.service.def.lock().http.as_ref().is_some_and(|http| {
            http.routes
                .values()
                .any(|route| matches!(route.kind, RouteKind::Redirect(_)))
        })
    }

    /// The address of every pod in one of the service's pools, each once.
    pub fn pod_addresses(&self) -> Vec<Ipv6Addr> {
        let mut addresses: Vec<Ipv6Addr> = self
            .pools
            .values()
            .flat_map(|pool| pool.backends.iter().map(|(addr, _)| *addr))
            .collect();
        addresses.sort_unstable();
        addresses.dedup();
        addresses
    }

    /// The pools with no healthy backend to hold.
    // spec: FLT#ingress-and-service-faults
    pub fn degraded(&self) -> Vec<&PoolKey> {
        self.pools
            .iter()
            .filter(|(_, pool)| pool.degraded)
            .map(|(key, _)| key)
            .collect()
    }
}

/// The services an app declares, and the anonymous ones its running pods bind
/// or mount.
#[derive(Debug, Clone, Default)]
pub(crate) struct AppServices(BTreeMap<ServiceId, AppService>);

impl AppServices {
    /// `declared` names the pools, so that a route whose pods are not running
    /// is still one the service has; the running pods fill them, each by the
    /// bindings of the definition it runs.
    // spec: LCY#routing-pool
    // spec: PRX#route-emission
    pub fn collect(declared: &AppDef, running_pods: &[RunningPod]) -> Self {
        type Candidates = BTreeMap<PoolKey, Vec<((Ipv6Addr, u16), bool)>>;
        let mut found: BTreeMap<ServiceId, (Service, Candidates)> = declared
            .resources
            .values()
            .filter_map(|resource| match resource {
                Resource::Service(s) => Some((s.id(), (s.clone(), Candidates::new()))),
                _ => None,
            })
            .collect();
        let mut candidates = |binding: &Binding, backend: Option<((Ipv6Addr, u16), bool)>| {
            found
                .entry(binding.service.id())
                .or_insert_with(|| (binding.service.clone(), Candidates::new()))
                .1
                .entry(binding.key.clone())
                .or_default()
                .extend(backend);
        };
        for resource in declared.resources.values() {
            for binding in bindings(resource) {
                candidates(&binding, None);
            }
        }
        for pod in running_pods {
            for binding in bindings(&pod.resource) {
                let backend = pod
                    .serves(binding.service.name.as_str())
                    .then_some(((pod.pod_ip, binding.pod_port), pod.observed_healthy));
                candidates(&binding, backend);
            }
        }
        for mount in running_pods.iter().flat_map(pod_service_mounts) {
            if let BoundService::App(service) = mount {
                found
                    .entry(service.id())
                    .or_insert_with(|| (service, Candidates::new()));
            }
        }
        Self(
            found
                .into_iter()
                .map(|(id, (service, pools))| {
                    let pools = pools
                        .into_iter()
                        .map(|(key, candidates)| (key, Pool::of(candidates)))
                        .collect();
                    (id, AppService { service, pools })
                })
                .collect(),
        )
    }

    /// The services of every app in `apps`.
    pub(super) fn of_apps(
        apps: &[AppSnapshot],
        running_pods_by_app: &HashMap<AppName, Vec<RunningPod>>,
    ) -> ServicesByApp {
        apps.iter()
            .map(|app| {
                let running = running_pods_by_app
                    .get(&app.name)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                (app.name.clone(), Self::collect(&app.declarations, running))
            })
            .collect()
    }

    pub fn get(&self, id: &ServiceId) -> Option<&AppService> {
        self.0.get(id)
    }

    /// The service of this name.
    pub fn named(&self, name: &str) -> Option<&AppService> {
        self.0.get(&ServiceId::named(name))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&ServiceId, &AppService)> {
        self.0.iter()
    }
}

/// The services a running pod mounts.
pub(super) fn pod_service_mounts(pod: &RunningPod) -> Vec<BoundService> {
    match &pod.resource {
        Resource::Deployment(dep) => dep.def.lock().pod.lock().service_mounts.clone(),
        Resource::Job(job) => job.def.lock().pod.lock().service_mounts.clone(),
        _ => Vec::new(),
    }
}

/// One thing a pod binds: a service, the traffic it takes, and where.
struct Binding {
    service: Service,
    key: PoolKey,
    pod_port: u16,
}

fn bindings(resource: &Resource) -> Vec<Binding> {
    match resource {
        Resource::Deployment(dep) => pod_bindings(&dep.def.lock().pod.lock()),
        Resource::Job(job) => pod_bindings(&job.def.lock().pod.lock()),
        _ => Vec::new(),
    }
}

fn pod_bindings(pod: &PodDef) -> Vec<Binding> {
    let http = pod.http_bindings.iter().map(|b| Binding {
        service: b.route.http.service.clone(),
        key: PoolKey::Route(b.route.prefix.clone()),
        pod_port: b.pod_port.get(),
    });
    let raw = |bindings: &[crate::defs::pod::TcpUdpBinding], proto| {
        bindings
            .iter()
            .map(|b| Binding {
                service: b.service.clone(),
                key: PoolKey::Protocol(proto),
                pod_port: b.pod_port.get(),
            })
            .collect::<Vec<_>>()
    };
    http.chain(raw(&pod.tcp_bindings, ForwardProto::Tcp))
        .chain(raw(&pod.udp_bindings, ForwardProto::Udp))
        .collect()
}

#[cfg(test)]
pub(crate) mod tests;
