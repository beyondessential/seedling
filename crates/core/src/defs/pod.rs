use std::collections::BTreeSet;

use rhai::{Dynamic, EvalAltResult, TypeBuilder};

use super::{
    Freezable, Holder, Port,
    app::AppDef,
    container::ContainerDef,
    gate::{AfterTarget, after_targets},
    postgres::{PostgresDatabase, PostgresMount},
    resource::{Resource, ResourceId},
    service::{BoundService, HttpService, HttpServiceRoute, Service, ServicePort},
    take::take_string_array,
};
use crate::runtime::barrier::runtime::{action_def, is_in_action_closure};

/// Refuse to bind a pod to a service the operator maps to its endpoint.
// spec: POD#port-bindings
fn refuse_external(service: &BoundService) -> Result<(), Box<EvalAltResult>> {
    if service.is_external() {
        return Err(format!(
            "cannot bind a pod to external service '{}': an external service's only target is \
             the endpoint an operator maps to it",
            service.name()
        )
        .into());
    }
    Ok(())
}

// spec: POD#pod-interface
#[derive(Debug, Default, Clone)]
pub struct PodDef {
    pub container: Holder<ContainerDef>,
    pub service_mounts: Vec<ServicePort>,
    /// The Postgres databases the pod mounts.
    // spec: PGDB#mounting
    pub postgres_mounts: Vec<PostgresMount>,
    pub http_bindings: Vec<HttpBinding>,
    pub tcp_bindings: Vec<TcpUdpBinding>,
    pub udp_bindings: Vec<TcpUdpBinding>,
    /// The gates and workloads the pod's starts wait on.
    // spec: GATE#start-order
    pub after: BTreeSet<AfterTarget>,
    /// The identity tokens the pod may obtain; `None` where it declares none.
    // spec: POD#identity-tokens
    pub canopy_oidc: Option<CanopyOidc>,
    /// Whether the pod may report checks for its app.
    // spec: POD#check-reports
    pub reports_checks: bool,
}

/// What a pod declares that the metadata endpoint holds its requests to.
// spec: META#governing-declaration
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Declarations {
    /// The identity tokens the pod may obtain; `None` where it declares none.
    pub canopy_oidc: Option<CanopyOidc>,
    /// Whether the pod may report checks.
    pub reports_checks: bool,
}

impl PodDef {
    /// What the pod declares for the metadata endpoint.
    // spec: META#governing-declaration
    pub fn declarations(&self) -> Declarations {
        Declarations {
            canopy_oidc: self.canopy_oidc.clone(),
            reports_checks: self.reports_checks,
        }
    }
}

/// The audiences a pod may obtain Canopy identity tokens for.
// spec: POD#identity-tokens
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanopyOidc {
    /// Any audience.
    Any,
    /// Only these audiences, each held with its surrounding whitespace removed.
    Audiences(BTreeSet<String>),
}

impl CanopyOidc {
    /// The declaration `pod.canopy_oidc(audiences)` makes, or the throw for an
    /// argument that is not a non-empty array of non-blank strings.
    // spec: POD#identity-tokens
    fn from_audiences(audiences: Dynamic) -> Result<Self, Box<EvalAltResult>> {
        let audiences = take_string_array("audiences", audiences)?;
        if audiences.is_empty() {
            return Err(
                "`audiences` must list at least one audience; call `canopy_oidc()` to allow any"
                    .into(),
            );
        }
        audiences
            .iter()
            .enumerate()
            .map(|(index, audience)| match audience.trim() {
                "" => Err(format!(
                    "`audiences` element {index} is empty once surrounding whitespace is removed"
                )
                .into()),
                trimmed => Ok(trimmed.to_owned()),
            })
            .collect::<Result<_, _>>()
            .map(Self::Audiences)
    }
}

/// Refuse a declaration that needs the app to declare a Canopy type, made in
/// the action context where the app's definition declares none.
// spec: POD#identity-tokens
// spec: POD#check-reports
fn ensure_canopy_type_in_action(what: &str) -> Result<(), Box<EvalAltResult>> {
    if !is_in_action_closure() {
        return Ok(());
    }
    let Some(def) = action_def() else {
        return Err(format!(
            "{what} cannot be checked: the action closure's app definition is missing"
        )
        .into());
    };
    if def.load().canopy_type.is_none() {
        return Err(no_canopy_type(what).into());
    }
    Ok(())
}

fn no_canopy_type(what: &str) -> String {
    format!("{what} needs the app to declare a Canopy type; call app.canopy_type(...)")
}

/// Fail a definition in which a pod declares identity tokens or check
/// reports, or a resource declares a Canopy type, and the app declares no
/// Canopy type, naming the pod or resource.
// spec: POD#identity-tokens
// spec: POD#check-reports
// spec: APP#resource-canopy-types
pub(crate) fn check_canopy_declarations(def: &AppDef) -> Result<(), String> {
    if def.canopy_type.is_some() {
        return Ok(());
    }
    for (id, resource) in &def.resources {
        let pod = match resource {
            Resource::Deployment(d) => Some(d.def.lock().pod.lock().clone()),
            Resource::Job(j) => Some(j.def.lock().pod.lock().clone()),
            _ => None,
        };
        let kind = id.kind.type_name();
        if let Some(pod) = pod {
            if pod.canopy_oidc.is_some() {
                return Err(format!(
                    "{kind} '{}' declares identity tokens: {}",
                    id.name,
                    no_canopy_type("canopy_oidc")
                ));
            }
            if pod.reports_checks {
                return Err(format!(
                    "{kind} '{}' declares check reports: {}",
                    id.name,
                    no_canopy_type("reports_checks")
                ));
            }
        }
        if resource.canopy_type().is_some() {
            return Err(format!(
                "{kind} '{}' declares a Canopy type: {}",
                id.name,
                no_canopy_type("a resource's canopy_type")
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct HttpBinding {
    pub pod_port: Port,
    pub route: HttpServiceRoute,
}

#[derive(Debug, Clone)]
pub struct TcpUdpBinding {
    pub pod_port: Port,
    pub service_port: ServicePort,
}

impl PodDef {
    pub(super) fn mixin<T: Clone + Freezable + 'static>(
        builder: &mut TypeBuilder<T>,
        ext: impl Fn(&mut T) -> Holder<Self> + Copy + 'static,
        resource: impl Fn(&mut T) -> ResourceId + Copy + 'static,
    ) {
        ContainerDef::mixin(
            builder,
            move |this| ext(this).lock().container.clone(),
            resource,
        );

        // spec: POD#service-mounts
        builder.with_fn(
            "mount",
            move |this: &mut T, svc: ServicePort| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let holder = ext(this);
                let mut pod = holder.lock();
                // spec: POD#service-mounts
                // A mount is reached at `localmount` on its port number, so
                // two on one port would leave one of them unreachable.
                if let Some(earlier) = pod.service_mounts.iter().find(|m| m.port == svc.port) {
                    return Err(format!(
                        "cannot mount port {} of service '{}': the pod already mounts port {} of \
                         service '{}'",
                        svc.port.get(),
                        svc.service.name(),
                        earlier.port.get(),
                        earlier.service.name()
                    )
                    .into());
                }
                if let Some(earlier) = pod.postgres_mounts.iter().find(|m| m.port() == svc.port) {
                    return Err(format!(
                        "cannot mount port {} of service '{}': the pod already mounts Postgres \
                         database '{}' at that port",
                        svc.port.get(),
                        svc.service.name(),
                        earlier.database
                    )
                    .into());
                }
                pod.service_mounts.push(svc);
                drop(pod);
                Ok(this.clone())
            },
        );

        // spec: PGDB#mounting
        builder.with_fn(
            "mount",
            move |this: &mut T, db: PostgresDatabase| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let mount = PostgresMount::from(&db);
                let holder = ext(this);
                let mut pod = holder.lock();
                // spec: PGDB#mounting
                // A mount is reached at `localmount` on its port number, so a
                // port already mounted would leave one of the two unreachable;
                // the earlier mount stands.
                if let Some(earlier) = pod
                    .postgres_mounts
                    .iter()
                    .find(|m| m.port() == mount.port())
                {
                    return Err(format!(
                        "cannot mount Postgres database '{}' at port {}: the pod already mounts \
                         Postgres database '{}' at that port",
                        mount.database,
                        mount.port().get(),
                        earlier.database
                    )
                    .into());
                }
                if let Some(earlier) = pod.service_mounts.iter().find(|m| m.port == mount.port()) {
                    return Err(format!(
                        "cannot mount Postgres database '{}' at port {}: the pod already mounts \
                         port {} of service '{}'",
                        mount.database,
                        mount.port().get(),
                        earlier.port.get(),
                        earlier.service.name()
                    )
                    .into());
                }
                pod.postgres_mounts.push(mount);
                drop(pod);
                Ok(this.clone())
            },
        );

        // spec: POD#start-order
        // spec: GATE#start-order
        builder.with_fn(
            "after",
            move |this: &mut T, target: rhai::Dynamic| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                super::app::ensure_not_in_action_closure("after")?;
                let targets = after_targets(target)?;
                ext(this).lock().after.extend(targets);
                Ok(this.clone())
            },
        );

        // spec: POD#identity-tokens
        builder.with_fn(
            "canopy_oidc",
            move |this: &mut T| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                ensure_canopy_type_in_action("canopy_oidc")?;
                ext(this).lock().canopy_oidc = Some(CanopyOidc::Any);
                Ok(this.clone())
            },
        );

        // spec: POD#identity-tokens
        builder.with_fn(
            "canopy_oidc",
            move |this: &mut T, audiences: Dynamic| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                ensure_canopy_type_in_action("canopy_oidc")?;
                let declaration = CanopyOidc::from_audiences(audiences)?;
                ext(this).lock().canopy_oidc = Some(declaration);
                Ok(this.clone())
            },
        );

        // spec: POD#check-reports
        builder.with_fn(
            "reports_checks",
            move |this: &mut T| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                ensure_canopy_type_in_action("reports_checks")?;
                ext(this).lock().reports_checks = true;
                Ok(this.clone())
            },
        );

        // spec: POD#port-bindings — route form
        builder.with_fn(
            "http",
            move |this: &mut T,
                  port: i64,
                  route: HttpServiceRoute|
                  -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let port = Port::new(port)?;
                // spec: HTTP#route-redirects
                // Refuses a prefix already declared as a redirect, and records
                // the binding so one declared afterwards is refused too.
                route.record_binding()?;
                ext(this).lock().http_bindings.push(HttpBinding {
                    pod_port: port,
                    route,
                });
                Ok(this.clone())
            },
        );

        // spec: POD#port-bindings — HttpService form (defaults to route("/"))
        builder.with_fn(
            "http",
            move |this: &mut T, port: i64, service: HttpService| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let port = Port::new(port)?;
                // Binding a bare service is binding it at "/", so the service
                // must learn about that route the same as an explicit one.
                let route = service.root_route();
                // spec: HTTP#route-redirects
                route.record_binding()?;
                ext(this).lock().http_bindings.push(HttpBinding {
                    pod_port: port,
                    route,
                });
                Ok(this.clone())
            },
        );

        // spec: POD#port-bindings — ServicePort form
        builder.with_fn(
            "tcp",
            move |this: &mut T, port: i64, svc: ServicePort| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let port = Port::new(port)?;
                // spec: POD#port-bindings
                refuse_external(&svc.service)?;
                ext(this).lock().tcp_bindings.push(TcpUdpBinding {
                    pod_port: port,
                    service_port: svc,
                });
                Ok(this.clone())
            },
        );

        // spec: POD#port-bindings — Service form (defaults to svc.port(port))
        builder.with_fn(
            "tcp",
            move |this: &mut T, port: i64, svc: Service| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let port = Port::new(port)?;
                let service_port = ServicePort {
                    service: svc.into(),
                    port,
                };
                ext(this).lock().tcp_bindings.push(TcpUdpBinding {
                    pod_port: port,
                    service_port,
                });
                Ok(this.clone())
            },
        );

        // spec: POD#port-bindings — ServicePort form
        builder.with_fn(
            "udp",
            move |this: &mut T, port: i64, svc: ServicePort| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let port = Port::new(port)?;
                // spec: POD#port-bindings
                refuse_external(&svc.service)?;
                ext(this).lock().udp_bindings.push(TcpUdpBinding {
                    pod_port: port,
                    service_port: svc,
                });
                Ok(this.clone())
            },
        );

        // spec: POD#port-bindings — Service form (defaults to svc.port(port))
        builder.with_fn(
            "udp",
            move |this: &mut T, port: i64, svc: Service| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let port = Port::new(port)?;
                let service_port = ServicePort {
                    service: svc.into(),
                    port,
                };
                ext(this).lock().udp_bindings.push(TcpUdpBinding {
                    pod_port: port,
                    service_port,
                });
                Ok(this.clone())
            },
        );
    }
}
