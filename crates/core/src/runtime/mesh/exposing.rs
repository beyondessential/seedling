//! What an operator does with the services this host exposes.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use seedling_protocol::{
    actor::Actor,
    error::{ErrorCode, OiError, read_params, to_answer},
    events::{
        EventSender,
        mesh::{MeshChange, ServiceExposed},
    },
    mesh::{
        NodeSummary,
        services::{
            Access, ChangeServiceParams, ExposeParams, ExposedService, Protocol, UnexposeParams,
            UnexposeResult,
        },
    },
};
use serde_json::{Value, json};
use tracing::error;

use super::{
    Mesh,
    control::{RESOLVE, ResolveParams, Resolved, Told, ToldLink, ToldResult, ToldService},
    faults, services, store,
    targets::{Recorded, Target},
    unavailable,
};
use crate::{reserved, runtime::db::Db};

/// What this host exposes, as it is told to the mesh process.
#[derive(Debug, Default)]
pub(super) struct Exposing {
    pub services: Vec<ToldService>,
    pub links: Vec<ToldLink>,
    /// The services with no target, and what is wrong with each.
    pub missing: BTreeMap<String, String>,
    /// The services of which that can't be told.
    pub untold: BTreeSet<String>,
}

/// Record that a host that left its mesh exposes nothing, one service at a
/// time, so that each is told of once however far this gets.
// spec: MJN#leaving
pub(super) fn unexpose_all(
    db: &Db,
    events: &EventSender,
    actor: Option<&Arc<Actor>>,
) -> Result<(), String> {
    let exposed = services::list(db).map_err(|e| e.to_string())?;
    for ServiceExposed { name, .. } in exposed {
        let change = MeshChange::ServiceUnexposed { name: name.clone() };
        events.mesh_recorded(change, actor.cloned(), |event| {
            store::recorded_with(db, event, |db| services::delete(db, &name).map(drop))
        })?;
    }
    Ok(())
}

fn no_such(name: &str) -> OiError {
    OiError::not_found(format!("this server exposes no service named {name}"))
}

/// Whether traffic is to be compressed, for a service of which nothing was
/// said.
// spec: MSVC#exposed-services
fn compressed(asked: Option<bool>, protocol: Protocol) -> Option<bool> {
    asked.or((protocol == Protocol::Tcp).then_some(true))
}

impl Mesh {
    /// The services and links there are to tell the mesh process of.
    // spec: MPRC#direction
    pub(super) fn exposing(&self) -> Result<Exposing, String> {
        let read = self
            .db
            .call(|db| Ok::<_, rusqlite::Error>((services::list(db)?, Recorded::read(db)?)));
        let (exposed, recorded) = read.map_err(|e| e.to_string())?;
        let mut exposing = Exposing {
            links: services::links(&recorded.sites).into_iter().collect(),
            ..Exposing::default()
        };
        for service in exposed {
            let found = self.targets.find(&service, &recorded);
            let (to, outside) = match found.map_err(|e| e.to_string())? {
                Target::There { to, outside } => (to, outside),
                Target::Untold { to } => {
                    exposing.untold.insert(service.name.clone());
                    (to, false)
                }
                // spec: MSVC#exposed-services
                Target::Missing(why) => {
                    exposing.missing.insert(service.name.clone(), why);
                    (Vec::new(), false)
                }
            };
            exposing.services.push(ToldService {
                compression: compressed(service.compression, service.protocol) == Some(true),
                name: service.name,
                port: service.port,
                protocol: service.protocol,
                tags: service.tags,
                access: service.access,
                nodes: service.nodes,
                to,
                outside,
            });
        }
        Ok(exposing)
    }

    /// Say which nodes an operator means.
    pub async fn resolve(&self, nodes: Vec<String>) -> Result<Vec<Resolved>, OiError> {
        let params = ResolveParams {
            nodes,
            to_change: false,
        };
        let asked = params.nodes.len();
        let params = serde_json::to_value(params).map_err(OiError::internal)?;
        let resolved = self.ask(RESOLVE, params, None).await?;
        let resolved: Vec<Resolved> =
            serde_json::from_value(resolved).map_err(OiError::internal)?;
        match resolved.len() == asked {
            true => Ok(resolved),
            false => Err(OiError::internal(
                "the mesh process did not answer for each node",
            )),
        }
    }

    /// Refuse to change what is exposed while there is no node to expose it by.
    // spec: MSHM#refusals
    async fn can_change(&self) -> Result<(), OiError> {
        let params = ResolveParams {
            to_change: true,
            ..ResolveParams::default()
        };
        let params = serde_json::to_value(params).map_err(OiError::internal)?;
        self.ask(RESOLVE, params, None).await.map(drop)
    }

    /// The whole IDs of the nodes to give access to, of which those in
    /// `before` have it already.
    // spec: MSVC#access
    // spec: MSHM#changing-an-exposed-service
    async fn nodes(&self, named: &[String], before: &[String]) -> Result<Vec<String>, OiError> {
        let asked = named.iter().chain(before).cloned().collect();
        let mut resolved = self.resolve(asked).await?;
        let had: Vec<NodeSummary> = resolved
            .split_off(named.len())
            .into_iter()
            .filter_map(|had| had.node)
            .collect();
        let mut nodes = BTreeSet::new();
        for (text, resolved) in named.iter().zip(resolved) {
            let is_it = |had: &&NodeSummary| had.node_id == *text || had.mesh_name == *text;
            if let Some(had) = had.iter().find(is_it) {
                nodes.insert(had.node_id.clone());
                continue;
            }
            let of_nodes = |why: String| OiError::invalid(format!("nodes: {why}"));
            if resolved.own {
                return Err(of_nodes(format!("{text} is this server itself")));
            }
            match resolved {
                Resolved {
                    node: Some(node),
                    problem: None,
                    ..
                } => nodes.insert(node.node_id),
                Resolved { problem, .. } => {
                    let why = problem.map_or_else(|| "it is not known".into(), |p| p.message);
                    return Err(of_nodes(format!("{text}: {why}")));
                }
            };
        }
        Ok(nodes.into_iter().collect())
    }

    /// Refuse a service whose target is missing, where the database can't say.
    // spec: MSVC#exposed-services
    fn check_target(&self, service: &ServiceExposed) -> Result<(), OiError> {
        let recorded = self.db.call(Recorded::read).map_err(OiError::internal)?;
        let found = self.targets.find(service, &recorded);
        match found.map_err(OiError::internal)? {
            Target::There { .. } => Ok(()),
            Target::Missing(why) => Err(OiError::invalid(format!("target: {why}"))),
            Target::Untold { .. } => Err(OiError::invalid(
                "target: what this app declares cannot be read at the moment, so whether it is \
                 there cannot be told",
            )),
        }
    }

    /// Have the mesh process go by what was just stored.
    // spec: MSHM#exposing-a-service
    async fn put_in_force(&self, told: &mut Option<Told>) -> Result<ToldResult, OiError> {
        let why = match self.tell_now(told).await {
            Ok(Some(result)) => return Ok(result),
            Ok(None) => "what this server exposes cannot be read".to_owned(),
            Err(why) => why,
        };
        error!("a change to what this server exposes is not in force: {why}");
        Err(unavailable(format!(
            "the change is stored, and will be in force once the mesh process hears of it: {why}"
        )))
    }

    // spec: MSHM#listing-exposed-services
    pub async fn services(&self) -> Result<Value, OiError> {
        let read = self.db.call(|db| {
            Ok::<_, rusqlite::Error>((services::list(db)?, faults::missing_targets(db)?))
        });
        let (exposed, missing) = read.map_err(OiError::internal)?;
        let nodes: BTreeSet<_> = exposed.iter().flat_map(|s| &s.nodes).cloned().collect();
        let resolved = self.resolve(nodes.iter().cloned().collect()).await?;
        let known: BTreeMap<_, _> = nodes
            .into_iter()
            .zip(resolved.into_iter().map(|resolved| resolved.node))
            .collect();
        let services = exposed.into_iter().map(|service| {
            let nodes = service.nodes.iter().map(|id| {
                let node = known.get(id).cloned().flatten();
                node.ok_or_else(|| OiError::internal(format!("{id} is listed and is not a node")))
            });
            Ok(ExposedService {
                nodes: nodes.collect::<Result<_, OiError>>()?,
                target_missing: missing.contains(&service.name),
                name: service.name,
                port: service.port,
                protocol: service.protocol,
                tags: service.tags,
                target: service.target,
                target_port: service.target_port,
                access: service.access,
                compression: service.compression,
            })
        });
        to_answer(services.collect::<Result<Vec<_>, OiError>>()?)
    }

    // spec: MSHM#exposing-a-service
    pub async fn expose(&self, params: Value, actor: &Arc<Actor>) -> Result<Value, OiError> {
        self.can_change().await?;
        let params: ExposeParams = read_params(params)?;
        let mut service = ServiceExposed {
            target_port: params.target_port.unwrap_or(params.port),
            compression: params.compression,
            name: params.name,
            port: params.port,
            protocol: params.protocol,
            tags: params.tags,
            target: params.target,
            access: params.access,
            nodes: params.nodes,
        };
        services::check(&service)?;
        // spec: IDN#reserved-names
        reserved::check_exposed_service_name(&service.name)
            .map_err(|e| OiError::invalid(e.to_string()))?;
        service.nodes = self.nodes(&service.nodes, &[]).await?;
        service.compression = compressed(service.compression, service.protocol);

        let mut told = self.told.lock().await;
        self.check_target(&service)?;
        let stored = service.clone();
        self.db
            .call(move |db| db.atomically(|db| services::put_checked(db, &stored, None)))
            .map_err(OiError::internal)??;
        self.events
            .mesh(MeshChange::ServiceExposed(service), Some(actor.clone()));
        self.put_in_force(&mut told).await?;
        to_answer(json!({}))
    }

    // spec: MSHM#changing-an-exposed-service
    pub async fn change_service(
        &self,
        params: Value,
        actor: &Arc<Actor>,
    ) -> Result<Value, OiError> {
        self.can_change().await?;
        let params: ChangeServiceParams = read_params(params)?;
        if params.nodes.is_some() && params.access.is_none() {
            return Err(OiError::invalid("nodes are given together with the access"));
        }
        let read = |name: String| {
            let read = self.db.call(move |db| services::get(db, &name));
            read.map_err(OiError::internal)?
                .ok_or_else(|| no_such(&params.name))
        };
        let had = read(params.name.clone())?;
        // Which nodes are meant is asked before anything is held up.
        let nodes = match &params.nodes {
            Some(named) if params.access == Some(Access::Nodes) => {
                Some(self.nodes(named, &had.nodes).await?)
            }
            nodes => nodes.clone(),
        };

        let mut told = self.told.lock().await;
        let before = read(params.name.clone())?;
        let mut service = before.clone();
        service.tags = params.tags.unwrap_or(service.tags);
        service.target = params.target.unwrap_or(service.target);
        service.target_port = params.target_port.unwrap_or(service.target_port);
        service.compression = params.compression.or(service.compression);
        if let Some(access) = params.access {
            service.access = access;
            if access != Access::Nodes {
                service.nodes.clear();
            }
        }
        service.nodes = nodes.unwrap_or(service.nodes);
        services::check(&service)?;
        if !services::keeps_target(&before, &service) {
            self.check_target(&service)?;
        }
        if service != before {
            let stored = service.clone();
            self.db
                .call(move |db| {
                    db.atomically(|db| services::put_checked(db, &stored, Some(&before)))
                })
                .map_err(OiError::internal)??;
            self.events
                .mesh(MeshChange::ServiceChanged(service), Some(actor.clone()));
        }
        self.put_in_force(&mut told).await?;
        to_answer(json!({}))
    }

    // spec: MSHM#stopping-exposing-a-service
    pub async fn unexpose(&self, params: Value, actor: &Arc<Actor>) -> Result<Value, OiError> {
        self.can_change().await?;
        let UnexposeParams { name } = read_params(params)?;
        let mut told = self.told.lock().await;
        let gone = name.clone();
        let deleted = self.db.call(move |db| services::delete(db, &gone));
        if !deleted.map_err(OiError::internal)? {
            return Err(no_such(&name));
        }
        let change = MeshChange::ServiceUnexposed { name: name.clone() };
        self.events.mesh(change, Some(actor.clone()));
        let result = self.put_in_force(&mut told).await?;
        to_answer(UnexposeResult {
            closed: result.closed.get(&name).copied().unwrap_or_default(),
        })
    }
}
