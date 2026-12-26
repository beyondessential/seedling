use std::sync::Arc;

use rhai::{EvalAltResult, TypeBuilder};

use crate::runtime::{
    allocations,
    barrier::runtime::{is_in_action_closure, next_anon_instance_id},
};

use super::super::{
    Port,
    resource::{Resource, ResourceId, ResourceKind, ResourceName},
    service::{ExternalService, Service},
};
use super::App;

/// Refuse a port other than the one the call that declared the service gave.
// spec: SVC#service-ports
// spec: SVC#external-services
fn check_port(
    noun: &str,
    name: &str,
    has: Port,
    given: Option<Port>,
) -> Result<(), Box<EvalAltResult>> {
    match given {
        Some(given) if given != has => Err(format!(
            "{noun} '{name}' already has port {}, and cannot also have port {}: a service has \
             one port, so software with two ports has a service for each",
            has.get(),
            given.get()
        )
        .into()),
        _ => Ok(()),
    }
}

// spec: SVC#declaration
// spec: APP#named-resources
fn named_service(app: &App, name: &str, port: Option<Port>) -> Result<Service, Box<EvalAltResult>> {
    super::super::validate_name(name)?;
    super::ensure_not_validating()?;
    if is_in_action_closure() {
        let service = super::static_ref::<Service>(app, name)?;
        check_port("service", name, service.port, port)?;
        return Ok(service);
    }
    let id = ResourceId {
        kind: ResourceKind::Service,
        name: ResourceName::new(name.into()),
    };
    if let Some(Resource::Service(service)) = app.def.load().resources.get(&id) {
        check_port("service", name, service.port, port)?;
        return Ok(service.clone());
    }
    let port = match port {
        Some(port) => port,
        // spec: SVC#assigned-ports
        None => Port::from_u16(
            allocations::installed()?
                .ports
                .named(name)
                .map_err(|e| format!("cannot assign a port to service '{name}': {e}"))?,
        ),
    };
    let service = Service::new_with_app(id.name.clone(), port, Arc::downgrade(&app.def));
    app.def.rcu(|d| {
        let mut d = (**d).clone();
        d.resources
            .insert(id.clone(), Resource::Service(service.clone()));
        d
    });
    Ok(service)
}

// spec: APP#anonymous-resources
fn anonymous_service(port: Option<Port>) -> Result<Service, Box<EvalAltResult>> {
    if !is_in_action_closure() {
        return Err("anonymous services can only be created inside action closures".into());
    }
    let id = next_anon_instance_id("service");
    let port = match port {
        Some(port) => port,
        // spec: SVC#assigned-ports
        None => Port::from_u16(
            allocations::installed()?
                .ports
                .anonymous(id)
                .map_err(|e| format!("cannot assign a port to an anonymous service: {e}"))?,
        ),
    };
    Ok(Service::anonymous(id, port))
}

// spec: SVC#external-services
// spec: APP#named-resources
fn external_service(
    app: &App,
    name: &str,
    port: Option<Port>,
) -> Result<ExternalService, Box<EvalAltResult>> {
    super::super::validate_name(name)?;
    super::ensure_not_validating()?;
    if is_in_action_closure() {
        let service = super::static_ref::<ExternalService>(app, name)?;
        check_port("external service", name, service.port, port)?;
        return Ok(service);
    }
    let id = ResourceId {
        kind: ResourceKind::ExternalService,
        name: ResourceName::new(name.into()),
    };
    if let Some(Resource::ExternalService(service)) = app.def.load().resources.get(&id) {
        check_port("external service", name, service.port, port)?;
        return Ok(service.clone());
    }
    let port = port.ok_or_else(|| {
        format!(
            "external service '{name}' has no port: the call that declares it gives the port \
             the app connects to, as in app.external_service(\"{name}\", 5432)"
        )
    })?;
    let service = ExternalService {
        name: id.name.clone(),
        port,
        def: Default::default(),
        frozen: false,
    };
    app.def.rcu(|d| {
        let mut d = (**d).clone();
        d.resources
            .insert(id.clone(), Resource::ExternalService(service.clone()));
        d
    });
    Ok(service)
}

pub(super) fn on_app(builder: &mut TypeBuilder<App>) {
    builder
        .with_fn("service", |this: &mut App, name: &str| {
            named_service(this, name, None)
        })
        .with_fn("service", |this: &mut App, name: &str, port: i64| {
            named_service(this, name, Some(Port::new(port)?))
        })
        .with_fn("service", |_this: &mut App| anonymous_service(None))
        .with_fn("service", |_this: &mut App, port: i64| {
            anonymous_service(Some(Port::new(port)?))
        })
        .with_fn("external_service", |this: &mut App, name: &str| {
            external_service(this, name, None)
        })
        .with_fn(
            "external_service",
            |this: &mut App, name: &str, port: i64| {
                external_service(this, name, Some(Port::new(port)?))
            },
        );
}
