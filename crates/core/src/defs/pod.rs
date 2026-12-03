use std::collections::BTreeSet;

use rhai::{Dynamic, EvalAltResult, TypeBuilder};

use super::{
    Freezable, Holder, Port,
    app::AppDef,
    container::ContainerDef,
    gate::{AfterTarget, after_targets},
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
    pub http_bindings: Vec<HttpBinding>,
    pub tcp_bindings: Vec<TcpUdpBinding>,
    pub udp_bindings: Vec<TcpUdpBinding>,
    /// The gates and workloads the pod's starts wait on.
    // spec: GATE#start-order
    pub after: BTreeSet<AfterTarget>,
    /// The identity tokens the pod may obtain; `None` where it declares none.
    // spec: POD#identity-tokens
    pub canopy_oidc: Option<CanopyOidc>,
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

/// Refuse `canopy_oidc` in the action context where the app's definition
/// declares no Canopy type.
// spec: POD#identity-tokens
fn ensure_canopy_type_in_action() -> Result<(), Box<EvalAltResult>> {
    if !is_in_action_closure() {
        return Ok(());
    }
    let Some(def) = action_def() else {
        return Err(
            "canopy_oidc cannot be checked: the action closure's app definition is missing".into(),
        );
    };
    if def.load().canopy_type.is_none() {
        return Err(NO_CANOPY_TYPE.into());
    }
    Ok(())
}

const NO_CANOPY_TYPE: &str =
    "canopy_oidc needs the app to declare a Canopy type; call app.canopy_type(...)";

/// Fail a definition in which a pod declares identity tokens and the app
/// declares no Canopy type, naming the pod.
// spec: POD#identity-tokens
pub(crate) fn check_identity_tokens(def: &AppDef) -> Result<(), String> {
    if def.canopy_type.is_some() {
        return Ok(());
    }
    for (id, resource) in &def.resources {
        let (kind, declares) = match resource {
            Resource::Deployment(d) => {
                ("deployment", d.def.lock().pod.lock().canopy_oidc.is_some())
            }
            Resource::Job(j) => ("job", j.def.lock().pod.lock().canopy_oidc.is_some()),
            _ => continue,
        };
        if declares {
            return Err(format!(
                "{kind} '{}' declares identity tokens: {NO_CANOPY_TYPE}",
                id.name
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
                pod.service_mounts.push(svc);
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
                ensure_canopy_type_in_action()?;
                ext(this).lock().canopy_oidc = Some(CanopyOidc::Any);
                Ok(this.clone())
            },
        );

        // spec: POD#identity-tokens
        builder.with_fn(
            "canopy_oidc",
            move |this: &mut T, audiences: Dynamic| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                ensure_canopy_type_in_action()?;
                let declaration = CanopyOidc::from_audiences(audiences)?;
                ext(this).lock().canopy_oidc = Some(declaration);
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
