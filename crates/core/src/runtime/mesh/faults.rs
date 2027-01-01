//! The faults the runtime holds about the host's place in a mesh.

use std::collections::{BTreeMap, BTreeSet};

use seedling_protocol::{
    mesh::{NodeSummary, Reason},
    names::AppName,
};
use tracing::error;

use super::{
    control::{Blocked, CONNECTIONS, Conditions, RefusedLink, STATE, Standing},
    services,
};
use crate::runtime::{
    db::Db,
    faults::{self, FaultKey, FaultMeta, FaultRecord, FaultScope},
    site_services,
};

pub const UNAVAILABLE: &str = "mesh_unavailable";
pub const IDENTITY_UNREADABLE: &str = "mesh_identity_unreadable";
pub const STATE_UNUSABLE: &str = "mesh_state_unusable";
pub const IDENTITY_SHARED: &str = "mesh_identity_shared";
pub const REMOVAL_PENDING: &str = "mesh_removal_pending";
pub const REMOVED: &str = "mesh_removed";
pub const ENVIRONMENTS_MIXED: &str = "mesh_environments_mixed";
pub const PORT_BLOCKED: &str = "mesh_port_blocked";
pub const TARGET_MISSING: &str = "mesh_service_target_missing";
pub const SERVICES_UNREADABLE: &str = "mesh_services_unreadable";
pub const CONNECTION_LOG_FAILED: &str = "mesh_connection_log_failed";
pub const LINK_REFUSED: &str = "site_service_endpoint_refused";

// spec: FLT#mesh-faults
fn names(nodes: &[NodeSummary], unlisted: usize) -> String {
    let mut names: Vec<_> = nodes.iter().map(NodeSummary::called).collect();
    if unlisted > 0 {
        names.push(format!("{unlisted} more"));
    }
    names.join(" and ")
}

/// Hold a fault of one kind for each of `current`, by its subject, and for
/// nothing else.
fn sync(db: &Db, kind: &str, current: BTreeMap<String, String>) -> rusqlite::Result<()> {
    let system = AppName::new_unchecked("_system");
    let current: BTreeMap<_, _> = current
        .into_iter()
        .map(|(subject, description)| {
            let meta = match kind {
                LINK_REFUSED => FaultMeta::resource("site_service", &subject),
                _ => FaultMeta::default(),
            };
            (FaultKey::new(&system, kind, subject), (meta, description))
        })
        .collect();
    let scope = FaultScope::AppKind(system, kind.to_owned());
    if faults::sync_faults(db, &scope, &current)?.filed > 0 {
        for (key, (_, description)) in &current {
            error!(kind, subject = key.subject, "{description}");
        }
    }
    Ok(())
}

// spec: FLT#mesh-faults
pub fn unavailable(db: &Db, why: &str) -> rusqlite::Result<()> {
    let description = format!(
        "the mesh process cannot be started or reached: {why}; until it can, this server's \
         mesh can be neither seen nor changed, and may be down"
    );
    sync(
        db,
        UNAVAILABLE,
        BTreeMap::from([(String::new(), description)]),
    )
}

// spec: FLT#mesh-faults
pub fn available(db: &Db) -> rusqlite::Result<()> {
    sync(db, UNAVAILABLE, BTreeMap::new())
}

fn held(db: &Db, kind: &str) -> rusqlite::Result<Vec<FaultRecord>> {
    let system = AppName::new_unchecked("_system");
    let scope = FaultScope::AppKind(system, kind.to_owned());
    faults::list_active_faults_in_scope(db, &scope)
}

/// The same, where there are `unlisted` more that nobody has named. One held
/// already could be of any of those, so it stays as it is.
// spec: MPRC#reports
fn sync_listed(
    db: &Db,
    kind: &str,
    mut current: BTreeMap<String, String>,
    unlisted: usize,
) -> rusqlite::Result<()> {
    if unlisted > 0 {
        for fault in held(db, kind)? {
            current.entry(fault.subject).or_insert(fault.description);
        }
    }
    sync(db, kind, current)
}

/// Hold a fault for each exposed service that has no target, leaving that of
/// each in `untold` as it is.
// spec: FLT#mesh-faults
pub fn targets(
    db: &Db,
    mut missing: BTreeMap<String, String>,
    untold: &BTreeSet<String>,
) -> rusqlite::Result<()> {
    sync(db, SERVICES_UNREADABLE, BTreeMap::new())?;
    for (name, why) in &mut missing {
        *why = format!(
            "the service {name} that this server exposes to its mesh has no target: {why}; \
             connections to it are refused until it does"
        );
    }
    for fault in held(db, TARGET_MISSING)? {
        if untold.contains(&fault.subject) {
            missing.insert(fault.subject, fault.description);
        }
    }
    sync(db, TARGET_MISSING, missing)
}

/// The exposed services held to have no target.
// spec: MSHM#exposed-service-objects
pub fn missing_targets(db: &Db) -> rusqlite::Result<BTreeSet<String>> {
    let held = held(db, TARGET_MISSING)?;
    Ok(held.into_iter().map(|fault| fault.subject).collect())
}

// spec: FLT#mesh-faults
pub fn services_unreadable(db: &Db, why: &str) -> rusqlite::Result<()> {
    let description = format!(
        "what this server exposes to its mesh, and what it is linked to, cannot be read: {why}; \
         the mesh process goes on by what it was last told"
    );
    sync(
        db,
        SERVICES_UNREADABLE,
        BTreeMap::from([(String::new(), description)]),
    )
}

/// Hold a fault for each site service with a link that a peer refuses.
// spec: FLT#ingress-and-service-faults
// spec: MSVC#links
fn refused(db: &Db, links: &[RefusedLink]) -> rusqlite::Result<()> {
    let sites = match site_services::list(db) {
        Ok(sites) => sites,
        // spec: SITE#unreadable-site-services
        Err(e) => {
            error!("cannot tell which site services have a refused link: {e}");
            return Ok(());
        }
    };
    let faults = sites.iter().filter_map(|site| {
        let refusing: Vec<_> = links
            .iter()
            .filter(|link| {
                site.endpoints.iter().any(|endpoint| {
                    endpoint.node_id.as_deref() == Some(&link.node.node_id)
                        && endpoint.remote_port == link.port
                        && services::carried_as(endpoint.protocol) == link.protocol
                })
            })
            .map(|link| {
                format!(
                    "{} at {} port {}",
                    link.node.called(),
                    link.protocol,
                    link.port
                )
            })
            .collect();
        let description = format!(
            "site service {} has endpoints that are refused by the server they are on: {}; each \
             server either does not expose a service there, or does not let this server use it",
            site.name,
            refusing.join(", ")
        );
        (!refusing.is_empty()).then(|| (site.name.to_string(), description))
    });
    sync(db, LINK_REFUSED, faults.collect())
}

/// Hold the faults for what the mesh process says is so, leaving those it can
/// say nothing of as they are.
// spec: MPRC#reports
// spec: FLT#mesh-faults
pub fn settle(db: &Db, standing: &Standing, so: &Conditions) -> rusqlite::Result<()> {
    // The log is kept whatever becomes of the node.
    // spec: MPRC#connection-log-storage
    let failed = so.log_failed.as_ref().map(|why| {
        let description = format!(
            "the mesh process cannot read or write its log of connections, {CONNECTIONS}: {why}; \
             connections go on, without being recorded"
        );
        (String::new(), description)
    });
    sync(db, CONNECTION_LOG_FAILED, failed.into_iter().collect())?;

    match standing {
        Standing::Waiting => return Ok(()),
        // spec: MPRC#unreadable-state
        Standing::Unreadable { file, problem } => {
            let description = format!(
                "the mesh process cannot go on with {file}: {problem}; this server is out of its \
                 mesh until the file can be read, or until an operator discards its identity and \
                 joins again as a new node"
            );
            // An unusable state is found out before any file is.
            sync(db, STATE_UNUSABLE, BTreeMap::new())?;
            return sync(
                db,
                IDENTITY_UNREADABLE,
                BTreeMap::from([(file.clone(), description)]),
            );
        }
        // spec: MPRC#mesh-state-migrations
        Standing::Unusable { problem } => {
            let description = format!(
                "the mesh process cannot use its state, which is not damaged: {problem}; this \
                 server is out of its mesh until then"
            );
            // The state has been read, and nothing is known of the keys.
            let system = AppName::new_unchecked("_system");
            faults::clear_fault_by_key(db, &FaultKey::new(&system, IDENTITY_UNREADABLE, STATE))?;
            return sync(
                db,
                STATE_UNUSABLE,
                BTreeMap::from([(String::new(), description)]),
            );
        }
        Standing::Running => {
            sync(db, IDENTITY_UNREADABLE, BTreeMap::new())?;
            sync(db, STATE_UNUSABLE, BTreeMap::new())?;
        }
    }

    let shared = so.shared.iter().map(|node| {
        let description = format!(
            "another machine uses this server's mesh identity {}, as one restored or cloned from \
             this server would; give one of the two machines a new identity, by having it leave \
             the mesh and join again",
            node.called()
        );
        (node.node_id.clone(), description)
    });
    sync(db, IDENTITY_SHARED, shared.collect())?;

    let pending = so.pending.iter().map(|removal| {
        let node = removal.node.called();
        let let_in = match removal.reason {
            Some(Reason::Revoked) => " and whatever it let in that is not kept",
            Some(Reason::Retired) | None => "",
        };
        let description = format!(
            "{} removed {node}, and this server still trusts it; an operator has either to \
             remove it here too, which cuts off {node}{let_in}, or to keep it",
            names(&removal.signers, removal.signers_unlisted)
        );
        (removal.node.node_id.clone(), description)
    });
    let pending = pending.collect();
    sync_listed(db, REMOVAL_PENDING, pending, so.pending_unlisted)?;

    let removed = so.removed.iter().map(|removal| {
        let description = format!(
            "{} removed this server from the mesh, as {}, and each server whose operator agrees \
             has cut it off; it can come back only as a new node, by leaving the mesh and joining \
             again with a new invite",
            names(&removal.signers, removal.signers_unlisted),
            removal.node.called()
        );
        (removal.node.node_id.clone(), description)
    });
    sync(db, REMOVED, removed.collect())?;

    let mixed = (!so.mixed.is_empty()).then(|| {
        let description = format!(
            "this server's mesh is of more than one of Canopy's environments, since it trusts {}; \
             move this server in Canopy to the environment it belongs to, or have it leave its mesh",
            names(&so.mixed, so.mixed_unlisted)
        );
        (String::new(), description)
    });
    sync(db, ENVIRONMENTS_MIXED, mixed.into_iter().collect())?;

    refused(db, &so.refused)?;

    // spec: MCON#blocked-port
    let blocked = so.blocked.iter().map(|Blocked { node, address }| {
        let port = address.rsplit(':').next().unwrap_or_default();
        let description = format!(
            "the server of {} can be reached, but nothing answers at its mesh port, {address}; a \
             firewall on or between the two servers may be blocking it, and has to allow UDP port \
             {port}; or that server may have stopped its mesh, removed this one, stopped accepting \
             the stealth secret that this one uses, or come to run a version that this one cannot \
             connect with",
            node.called()
        );
        (node.node_id.clone(), description)
    });
    sync_listed(db, PORT_BLOCKED, blocked.collect(), so.blocked_unlisted)
}
