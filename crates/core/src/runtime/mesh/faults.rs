//! The faults the runtime holds about the host's place in a mesh.

use std::collections::BTreeMap;

use seedling_protocol::{
    mesh::{NodeSummary, Reason},
    names::AppName,
};
use tracing::error;

use super::control::{Blocked, Conditions, Standing};
use crate::runtime::{
    db::Db,
    faults::{self, FaultKey, FaultMeta, FaultScope},
};

pub const UNAVAILABLE: &str = "mesh_unavailable";
pub const IDENTITY_UNREADABLE: &str = "mesh_identity_unreadable";
pub const IDENTITY_SHARED: &str = "mesh_identity_shared";
pub const REMOVAL_PENDING: &str = "mesh_removal_pending";
pub const REMOVED: &str = "mesh_removed";
pub const ENVIRONMENTS_MIXED: &str = "mesh_environments_mixed";
pub const PORT_BLOCKED: &str = "mesh_port_blocked";

/// The mesh name of a node, after its description where it has one.
// spec: FLT#mesh-faults
fn name(node: &NodeSummary) -> String {
    match &node.description {
        Some(description) => format!("{description} ({})", node.mesh_name),
        None => node.mesh_name.clone(),
    }
}

fn names<'a>(nodes: impl IntoIterator<Item = &'a NodeSummary>) -> String {
    let names: Vec<_> = nodes.into_iter().map(name).collect();
    names.join(" and ")
}

/// Hold a fault of one kind for each of `current`, by its subject, and for
/// nothing else.
fn sync(db: &Db, kind: &str, current: BTreeMap<String, String>) -> rusqlite::Result<()> {
    let system = AppName::new_unchecked("_system");
    let current: BTreeMap<_, _> = current
        .into_iter()
        .map(|(subject, description)| {
            let key = FaultKey::new(&system, kind, subject);
            (key, (FaultMeta::default(), description))
        })
        .collect();
    let scope = FaultScope::AppKind(system, kind.to_owned());
    if faults::sync_faults(db, &scope, &current)?.filed > 0 {
        for (key, (_, description)) in &current {
            error!(kind, subject = key.subject, "{description}");
        }
    }
    for (key, (_, description)) in &current {
        faults::update_description(db, key, description)?;
    }
    Ok(())
}

// spec: FLT#mesh-faults
pub fn unavailable(db: &Db, why: &str) -> rusqlite::Result<()> {
    let description = format!(
        "the mesh process cannot be started or reached: {why}; until it can, this host's mesh \
         can be neither seen nor changed, and may be down"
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

/// Hold the faults for what the mesh process says is so, leaving those it can
/// say nothing of as they are.
// spec: MPRC#reports
// spec: FLT#mesh-faults
pub fn settle(db: &Db, standing: &Standing, so: &Conditions) -> rusqlite::Result<()> {
    match standing {
        Standing::Waiting => return Ok(()),
        // spec: MPRC#unreadable-state
        Standing::Unreadable { file, problem } => {
            let description = format!(
                "the mesh process cannot go on with {file}: {problem}; this host is out of its \
                 mesh until the file can be read, or until an operator discards its identity and \
                 joins again as a new node"
            );
            return sync(
                db,
                IDENTITY_UNREADABLE,
                BTreeMap::from([(file.clone(), description)]),
            );
        }
        Standing::Running => sync(db, IDENTITY_UNREADABLE, BTreeMap::new())?,
    }

    let shared = so.shared.iter().map(|node| {
        let description = format!(
            "another machine uses this host's mesh identity {}, as one restored or cloned from \
             this host would; give one of the two machines a new identity, by having it leave \
             the mesh and join again",
            name(node)
        );
        (node.node_id.clone(), description)
    });
    sync(db, IDENTITY_SHARED, shared.collect())?;

    let pending = so.pending.iter().map(|removal| {
        let node = name(&removal.node);
        let let_in = match removal.reason {
            Some(Reason::Revoked) => ", and trusting whatever it let in that is not kept",
            Some(Reason::Retired) | None => "",
        };
        let description = format!(
            "{} removed the host {node} from the mesh, and this host still trusts it; \
             confirming the removal stops this host trusting {node}{let_in}, and closes its \
             connections with it, while dismissing the removal leaves things as they are",
            names(&removal.signers)
        );
        (removal.node.node_id.clone(), description)
    });
    sync(db, REMOVAL_PENDING, pending.collect())?;

    let removed = so.removed.iter().map(|removal| {
        let description = format!(
            "{} removed this host's mesh identity {} from the mesh, and the hosts that agree \
             refuse its connections; this host can return only as a new node, by leaving the \
             mesh and joining again",
            names(&removal.signers),
            name(&removal.node)
        );
        (removal.node.node_id.clone(), description)
    });
    sync(db, REMOVED, removed.collect())?;

    let mixed = (!so.mixed.is_empty()).then(|| {
        let description = format!(
            "this host's mesh is of more than one of Canopy's environments, since it trusts {}; \
             move this host in Canopy to the environment it belongs to, or have it leave its mesh",
            names(&so.mixed)
        );
        (String::new(), description)
    });
    sync(db, ENVIRONMENTS_MIXED, mixed.into_iter().collect())?;

    let blocked = so.blocked.iter().map(|Blocked { node, address }| {
        let port = address.rsplit(':').next().unwrap_or_default();
        let description = format!(
            "the host of {} can be reached, but nothing answers at its mesh port, {address}; a \
             firewall on or between the two hosts has to allow UDP port {port}",
            name(node)
        );
        (node.node_id.clone(), description)
    });
    sync(db, PORT_BLOCKED, blocked.collect())
}
