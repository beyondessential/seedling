//! Where the traffic of an exposed service goes on this host.

use std::{collections::BTreeSet, net::SocketAddr, sync::Arc};

use ipnet::Ipv6Net;
use parking_lot::RwLock;
use seedling_protocol::{
    events::mesh::ServiceExposed,
    mesh::services::Protocol,
    names::{AppName, AppServiceName, ServiceRef, SiteServiceName},
};

use super::services::{carried_as, missing_from};
use crate::{
    defs::{
        pod::PodDef,
        resource::{Resource, ResourceKind},
    },
    runtime::{
        apps::AppRegistry,
        db::Db,
        registry::{InstanceRegistry, RegistryError},
        site_services::{
            self, SiteServiceDef,
            resolve::{HostnameLookup, native_addresses},
        },
    },
    sysconst,
};

/// What a target was found to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// There, and at these addresses where any of it can be reached.
    There { to: Vec<SocketAddr>, outside: bool },
    /// Not there, and why.
    Missing(String),
    /// Whether it is there cannot be told, because what the app declares
    /// cannot be read. It is at the address it always has.
    Untold { to: Vec<SocketAddr> },
}

/// What the runtime has recorded that targets are looked for in.
#[derive(Debug, Clone, Default)]
pub struct Recorded {
    pub sites: Vec<SiteServiceDef>,
    /// Every app there is, whether or not its definition can be read.
    apps: BTreeSet<AppName>,
}

impl Recorded {
    pub fn read(db: &Db) -> rusqlite::Result<Self> {
        Ok(Self {
            sites: site_services::list(db)?,
            apps: db
                .conn
                .prepare("SELECT name FROM registered_apps")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?,
        })
    }

    pub fn site(&self, name: &SiteServiceName) -> Option<&SiteServiceDef> {
        self.sites.iter().find(|site| site.name == *name)
    }
}

/// Finds the targets of exposed services.
pub struct Targets {
    pub apps: Arc<RwLock<AppRegistry>>,
    pub instances: Arc<dyn InstanceRegistry>,
    pub node_prefix: Ipv6Net,
    pub names: Option<Arc<dyn HostnameLookup + Send + Sync>>,
}

impl Targets {
    // spec: MSVC#exposed-services
    pub fn find(
        &self,
        service: &ServiceExposed,
        recorded: &Recorded,
    ) -> Result<Target, RegistryError> {
        match &service.target {
            ServiceRef::Site { name } => Ok(self.in_site(service, name, recorded)),
            ServiceRef::App { app, service: of } => self.in_app(service, app, of, recorded),
        }
    }

    // spec: SITE#endpoint-addressing
    fn in_site(
        &self,
        service: &ServiceExposed,
        name: &SiteServiceName,
        recorded: &Recorded,
    ) -> Target {
        let site = recorded.site(name);
        if let Some(why) = missing_from(service, name, site) {
            return Target::Missing(why);
        }
        let endpoints = site.into_iter().flat_map(|site| &site.endpoints);
        let endpoints = endpoints.filter(|endpoint| {
            endpoint.service_port == service.target_port
                && carried_as(endpoint.protocol) == service.protocol
        });
        let has_ipv6_egress = sysconst::get().ipv6_egress.unwrap_or(false);
        let to = endpoints.flat_map(|endpoint| {
            let names = self
                .names
                .as_deref()
                .map(|names| names as &dyn HostnameLookup);
            let at = native_addresses(&endpoint.remote_host, has_ipv6_egress, names);
            at.into_iter()
                .map(|address| SocketAddr::new(address, endpoint.remote_port))
        });
        Target::There {
            to: to.collect(),
            outside: true,
        }
    }

    fn in_app(
        &self,
        service: &ServiceExposed,
        app: &AppName,
        of: &AppServiceName,
        recorded: &Recorded,
    ) -> Result<Target, RegistryError> {
        let missing = {
            let apps = self.apps.read();
            match apps.get(app.as_str()) {
                None if recorded.apps.contains(app) => None,
                None => Some(Some(format!("there is no app {app}"))),
                // spec: PARAM#provisional-declarations
                Some(entry) if entry.provisional => None,
                Some(entry) => {
                    let resources = &entry.app.def.load().resources;
                    Some(missing_from_app(service, app, of, resources.values()))
                }
            }
        };
        if let Some(Some(why)) = missing {
            return Ok(Target::Missing(why));
        }
        // spec: INFRA#service-addresses
        let instance = self.instances.get_or_create_singleton(
            app,
            ResourceKind::Service,
            Some(of.as_str()),
        )?;
        let address = self
            .instances
            .service_address(&self.node_prefix, &instance)?;
        let to = vec![SocketAddr::new(address.into(), service.target_port)];
        Ok(match missing {
            Some(_) => Target::There { to, outside: false },
            None => Target::Untold { to },
        })
    }
}

// spec: MSVC#exposed-services
fn missing_from_app<'a>(
    service: &ServiceExposed,
    app: &AppName,
    of: &AppServiceName,
    resources: impl Iterator<Item = &'a Resource> + Clone,
) -> Option<String> {
    let declared = resources.clone().find_map(|resource| match resource {
        Resource::Service(declared) if declared.name.as_str() == of.as_str() => Some(declared),
        _ => None,
    });
    let Some(declared) = declared else {
        return Some(format!("app {app} has no service {of}"));
    };
    if declared.def.lock().exported.is_none() {
        return Some(format!("app {app} does not export its service {of}"));
    }
    let binds = |pod: &PodDef| binds(pod, of.as_str(), service.target_port, service.protocol);
    let bound = resources.into_iter().any(|resource| match resource {
        Resource::Deployment(deployment) => binds(&deployment.def.lock().pod.lock()),
        Resource::Job(job) => binds(&job.def.lock().pod.lock()),
        _ => false,
    });
    (!bound).then(|| {
        format!(
            "no pod of app {app} binds {} port {} of its service {of}",
            service.protocol, service.target_port
        )
    })
}

fn binds(pod: &PodDef, service: &str, port: u16, protocol: Protocol) -> bool {
    let bindings = match protocol {
        Protocol::Tcp => &pod.tcp_bindings,
        Protocol::Udp => &pod.udp_bindings,
    };
    let bound = bindings.iter().any(|binding| {
        binding.service_port.service.name().as_str() == service
            && binding.service_port.port.get() == port
    });
    let over_http = pod.http_bindings.iter().any(|binding| {
        binding.route.http.service.name.as_str() == service && binding.route.http.port.get() == port
    });
    bound || (protocol == Protocol::Tcp && over_http)
}
