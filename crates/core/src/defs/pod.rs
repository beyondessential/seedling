use std::collections::BTreeSet;

use rhai::{Dynamic, EvalAltResult, TypeBuilder};

use super::{
    Freezable, Holder, Port,
    app::AppDef,
    container::ContainerDef,
    gate::{AfterTarget, after_targets},
    postgres::{PostgresDatabase, PostgresMount},
    resource::{Resource, ResourceId},
    service::{BoundService, ExternalService, HttpService, HttpServiceRoute, Service},
    take::take_string_array,
};
use crate::runtime::barrier::runtime::{action_def, is_in_action_closure};

/// The error for binding a pod to a service the operator maps to its endpoint.
// spec: POD#port-bindings
fn refuse_external<T>(service: &ExternalService) -> Result<T, Box<EvalAltResult>> {
    Err(format!(
        "cannot bind a pod to external service '{}': an external service's only target is \
         the endpoint an operator maps to it",
        service.name
    )
    .into())
}

/// The error for a `call` that binds a pod to an HTTP service as raw traffic.
// spec: HTTP#http-service-traffic
fn refuse_http<T>(call: &str, service: &Service) -> Result<T, Box<EvalAltResult>> {
    Err(super::service::raw_binding_refusal(call, service).into())
}

// spec: POD#pod-interface
#[derive(Debug, Default, Clone)]
pub struct PodDef {
    pub container: Holder<ContainerDef>,
    pub service_mounts: Vec<BoundService>,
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
    pub service: Service,
}

impl TcpUdpBinding {
    /// Bind `pod_port` to `service` for the traffic `call` names.
    fn new(call: &str, pod_port: i64, service: Service) -> Result<Self, Box<EvalAltResult>> {
        // spec: HTTP#http-service-traffic
        // In the static context a later call may still make the service an HTTP
        // service, so the definition is checked once it has evaluated.
        if is_in_action_closure() {
            if service.is_http() {
                return refuse_http(call, &service);
            }
            if service.anon_id.is_some() {
                service.def.lock().raw_bound = true;
            }
        }
        Ok(Self {
            pod_port: Port::new(pod_port)?,
            service,
        })
    }
}

impl PodDef {
    /// Mount `service`, refusing one whose port the pod already mounts.
    ///
    /// A mount is reached at `localmount` on its port number, so two on one
    /// port would leave one of them unreachable.
    // spec: POD#service-mounts
    fn mount_service(&mut self, service: BoundService) -> Result<(), Box<EvalAltResult>> {
        let port = service.port();
        let earlier = self
            .service_mounts
            .iter()
            .find(|m| m.port() == port)
            .map(|m| format!("service '{}'", m.name()))
            .or_else(|| {
                self.postgres_mounts
                    .iter()
                    .find(|m| m.port() == port)
                    .map(|m| format!("Postgres database '{}'", m.database))
            });
        if let Some(earlier) = earlier {
            return Err(format!(
                "cannot mount service '{}' at port {}: the pod already mounts {earlier} at that \
                 port",
                service.name(),
                port.get(),
            )
            .into());
        }
        self.service_mounts.push(service);
        Ok(())
    }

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
        builder
            .with_fn(
                "mount",
                move |this: &mut T, svc: Service| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    ext(this).lock().mount_service(svc.into())?;
                    Ok(this.clone())
                },
            )
            .with_fn(
                "mount",
                move |this: &mut T, http: HttpService| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    ext(this).lock().mount_service(http.service.into())?;
                    Ok(this.clone())
                },
            )
            .with_fn(
                "mount",
                move |this: &mut T, svc: ExternalService| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    ext(this).lock().mount_service(svc.into())?;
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
                if let Some(earlier) = pod.service_mounts.iter().find(|m| m.port() == mount.port())
                {
                    return Err(format!(
                        "cannot mount Postgres database '{}' at port {}: the pod already mounts \
                         service '{}' at that port",
                        mount.database,
                        mount.port().get(),
                        earlier.name()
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

        // spec: POD#port-bindings
        builder
            .with_fn(
                "tcp",
                move |this: &mut T, port: i64, svc: Service| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    let binding = TcpUdpBinding::new("tcp", port, svc)?;
                    ext(this).lock().tcp_bindings.push(binding);
                    Ok(this.clone())
                },
            )
            .with_fn(
                "tcp",
                |_: &mut T, _: i64, svc: HttpService| -> Result<T, Box<EvalAltResult>> {
                    refuse_http("tcp", &svc.service)
                },
            )
            .with_fn(
                "tcp",
                |_: &mut T, _: i64, svc: ExternalService| -> Result<T, Box<EvalAltResult>> {
                    refuse_external(&svc)
                },
            )
            .with_fn(
                "udp",
                move |this: &mut T, port: i64, svc: Service| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    let binding = TcpUdpBinding::new("udp", port, svc)?;
                    ext(this).lock().udp_bindings.push(binding);
                    Ok(this.clone())
                },
            )
            .with_fn(
                "udp",
                |_: &mut T, _: i64, svc: HttpService| -> Result<T, Box<EvalAltResult>> {
                    refuse_http("udp", &svc.service)
                },
            )
            .with_fn(
                "udp",
                |_: &mut T, _: i64, svc: ExternalService| -> Result<T, Box<EvalAltResult>> {
                    refuse_external(&svc)
                },
            )
            .with_fn(
                "http",
                |_: &mut T, _: i64, svc: ExternalService| -> Result<T, Box<EvalAltResult>> {
                    refuse_external(&svc)
                },
            );
    }
}
