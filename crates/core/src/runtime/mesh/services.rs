//! The services this host exposes to its peers, and the links it has to theirs.

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension as _, Row, params, types::Type};
use seedling_protocol::{
    error::OiError,
    events::mesh::ServiceExposed,
    mesh::services::{Access, Protocol},
    names::{AppName, AppServiceName, ServiceRef, SiteServiceName},
};
use serde::de::DeserializeOwned;

use super::control::ToldLink;
use crate::runtime::{
    db::{Db, from_json, to_json},
    site_services::{self, SiteServiceDef, SiteServiceProtocol},
};

/// What a query of whole services takes, in the order [`read`] has it.
const COLUMNS: &str = "name, port, protocol, tags, target_site, target_app, target_service, \
                       target_port, access, nodes, compression";

/// One of the words the operator interface has for something.
fn word<T: DeserializeOwned>(column: usize, row: &Row<'_>) -> rusqlite::Result<T> {
    let word: String = row.get(column)?;
    serde_json::from_value(word.into())
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(e)))
}

fn read(row: &Row<'_>) -> rusqlite::Result<ServiceExposed> {
    let site: Option<SiteServiceName> = row.get(4)?;
    let target = match site {
        Some(name) => ServiceRef::Site { name },
        None => ServiceRef::App {
            app: row.get::<_, AppName>(5)?,
            service: row.get::<_, AppServiceName>(6)?,
        },
    };
    Ok(ServiceExposed {
        name: row.get(0)?,
        port: row.get(1)?,
        protocol: word(2, row)?,
        tags: from_json(3, &row.get::<_, String>(3)?)?,
        target,
        target_port: row.get(7)?,
        access: word(8, row)?,
        nodes: from_json(9, &row.get::<_, String>(9)?)?,
        compression: row.get(10)?,
    })
}

// spec: MSHM#listing-exposed-services
pub fn list(db: &Db) -> rusqlite::Result<Vec<ServiceExposed>> {
    db.conn
        .prepare(&format!(
            "SELECT {COLUMNS} FROM mesh_services ORDER BY name"
        ))?
        .query_map([], read)?
        .collect()
}

pub fn get(db: &Db, name: &str) -> rusqlite::Result<Option<ServiceExposed>> {
    let query = format!("SELECT {COLUMNS} FROM mesh_services WHERE name = ?1");
    db.conn.query_row(&query, [name], read).optional()
}

/// Keep a service, in the place of any that has its name.
pub fn put(db: &Db, service: &ServiceExposed) -> rusqlite::Result<()> {
    let (site, app, app_service) = match &service.target {
        ServiceRef::Site { name } => (Some(name), None, None),
        ServiceRef::App { app, service } => (None, Some(app), Some(service)),
    };
    db.conn
        .execute(
            "INSERT INTO mesh_services
                 (name, port, protocol, tags, target_site, target_app, target_service,
                  target_port, access, nodes, compression)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT (name) DO UPDATE SET
                 port = excluded.port, protocol = excluded.protocol, tags = excluded.tags,
                 target_site = excluded.target_site, target_app = excluded.target_app,
                 target_service = excluded.target_service, target_port = excluded.target_port,
                 access = excluded.access, nodes = excluded.nodes,
                 compression = excluded.compression",
            params![
                service.name,
                service.port,
                service.protocol.as_str(),
                to_json(&service.tags),
                site,
                app,
                app_service,
                service.target_port,
                service.access.as_str(),
                to_json(&service.nodes),
                service.compression,
            ],
        )
        .map(drop)
}

/// Gives whether there was one of that name.
pub fn delete(db: &Db, name: &str) -> rusqlite::Result<bool> {
    let deleted = db
        .conn
        .execute("DELETE FROM mesh_services WHERE name = ?1", [name])?;
    Ok(deleted > 0)
}

/// A service that exposes a site service, where one does.
// spec: MSVC#exposed-services
pub fn exposing(db: &Db, site: &SiteServiceName) -> rusqlite::Result<Option<String>> {
    db.conn
        .query_row(
            "SELECT name FROM mesh_services WHERE target_site = ?1 ORDER BY name LIMIT 1",
            [site],
            |r| r.get(0),
        )
        .optional()
}

/// The peers' services that site services of this host are linked to.
// spec: MSVC#links
pub fn links<'a>(sites: impl IntoIterator<Item = &'a SiteServiceDef>) -> BTreeSet<ToldLink> {
    let endpoints = sites.into_iter().flat_map(|site| &site.endpoints);
    endpoints
        .filter_map(|endpoint| {
            Some(ToldLink {
                node: endpoint.node_id.clone()?,
                port: endpoint.remote_port,
                protocol: carried_as(endpoint.protocol),
            })
        })
        .collect()
}

// spec: MSVC#exposed-services
pub fn carried_as(protocol: SiteServiceProtocol) -> Protocol {
    match protocol {
        SiteServiceProtocol::Tcp | SiteServiceProtocol::Http => Protocol::Tcp,
        SiteServiceProtocol::Udp => Protocol::Udp,
    }
}

/// Why a service with this target port is missing its target, where that is a
/// site service.
// spec: MSVC#exposed-services
pub fn missing_from(
    service: &ServiceExposed,
    name: &SiteServiceName,
    site: Option<&SiteServiceDef>,
) -> Option<String> {
    let Some(site) = site else {
        return Some(format!("there is no site service {name}"));
    };
    let there = site.endpoints.iter().any(|endpoint| {
        endpoint.service_port == service.target_port
            && carried_as(endpoint.protocol) == service.protocol
    });
    (!there).then(|| {
        format!(
            "site service {name} has no {} endpoint at port {}",
            service.protocol, service.target_port
        )
    })
}

/// Keep a service that is new, or as it is to be from now on, unless it cannot
/// be one of those that this host exposes.
///
/// The target of an app's service is for the caller to check, as is that of a
/// service that keeps the target it had.
// spec: MSHM#exposing-a-service
pub fn put_checked(
    db: &Db,
    service: &ServiceExposed,
    before: Option<&ServiceExposed>,
) -> rusqlite::Result<Result<(), OiError>> {
    if before.is_none() {
        for other in list(db)? {
            if other.name == service.name {
                let why = format!("this server already exposes a service named {}", other.name);
                return Ok(Err(OiError::invalid(why)));
            }
            if (other.port, other.protocol) == (service.port, service.protocol) {
                return Ok(Err(OiError::invalid(format!(
                    "{} is already at port {} over {}",
                    other.name, other.port, other.protocol
                ))));
            }
        }
    }
    if let ServiceRef::Site { name } = &service.target {
        let site = site_services::get(db, name)?;
        if let Some(why) = missing_from(service, name, site.as_ref())
            && !before.is_some_and(|before| keeps_target(before, service))
        {
            return Ok(Err(OiError::invalid(format!("target: {why}"))));
        }
        // spec: MSVC#exposed-services
        let is_linked = |site: SiteServiceDef| site.endpoints.iter().any(|e| e.is_link());
        if site.is_some_and(is_linked) {
            return Ok(Err(OiError::invalid(format!(
                "target: site service {name} goes to another node's service, which this server \
                 cannot expose as its own"
            ))));
        }
    }
    put(db, service).map(Ok)
}

pub fn keeps_target(before: &ServiceExposed, after: &ServiceExposed) -> bool {
    (&before.target, before.target_port) == (&after.target, after.target_port)
}

/// The most tags a service may have.
// spec: MSVC#exposed-services
const TAGS: usize = 16;

/// What is wrong with a service whatever else this host has.
// spec: MSHM#exposing-a-service
pub fn check(service: &ServiceExposed) -> Result<(), OiError> {
    let named = |member, text: &str| {
        AppServiceName::new(text).map_err(|e| OiError::invalid(format!("{member}: {e}")))
    };
    named("name", &service.name)?;
    for (member, port) in [("port", service.port), ("target_port", service.target_port)] {
        if port == 0 {
            let why = format!("{member} must be between 1 and 65535, got 0");
            return Err(OiError::invalid(why));
        }
    }
    if service.tags.len() > TAGS {
        let why = format!("a service has at most {TAGS} tags");
        return Err(OiError::invalid(why));
    }
    for tag in &service.tags {
        named("tags", tag)?;
    }
    if service.access != Access::Nodes && !service.nodes.is_empty() {
        return Err(OiError::invalid(
            "nodes are listed only where the access is by node",
        ));
    }
    if service.protocol == Protocol::Udp && service.compression.is_some() {
        return Err(OiError::invalid(
            "compression is for tcp only, since each udp packet goes by itself",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
