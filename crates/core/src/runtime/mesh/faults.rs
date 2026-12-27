//! The faults the runtime holds about the host's place in a mesh.

use std::collections::BTreeMap;

use seedling_protocol::{
    mesh::{NodeSummary, Reason},
    names::AppName,
};
use tracing::error;

use super::control::{Blocked, Conditions, STATE, Standing};
use crate::runtime::{
    db::Db,
    faults::{self, FaultKey, FaultMeta, FaultScope},
};

pub const UNAVAILABLE: &str = "mesh_unavailable";
pub const IDENTITY_UNREADABLE: &str = "mesh_identity_unreadable";
pub const STATE_UNUSABLE: &str = "mesh_state_unusable";
pub const IDENTITY_SHARED: &str = "mesh_identity_shared";
pub const REMOVAL_PENDING: &str = "mesh_removal_pending";
pub const REMOVED: &str = "mesh_removed";
pub const ENVIRONMENTS_MIXED: &str = "mesh_environments_mixed";
pub const PORT_BLOCKED: &str = "mesh_port_blocked";

// spec: FLT#mesh-faults
fn names<'a>(nodes: impl IntoIterator<Item = &'a NodeSummary>) -> String {
    let names: Vec<_> = nodes.into_iter().map(NodeSummary::called).collect();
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
            names(&removal.signers)
        );
        (removal.node.node_id.clone(), description)
    });
    sync(db, REMOVAL_PENDING, pending.collect())?;

    let removed = so.removed.iter().map(|removal| {
        let description = format!(
            "{} removed this server from the mesh, as {}, and each server whose operator agrees \
             has cut it off; it can come back only as a new node, by leaving the mesh and joining \
             again with a new invite",
            names(&removal.signers),
            removal.node.called()
        );
        (removal.node.node_id.clone(), description)
    });
    sync(db, REMOVED, removed.collect())?;

    let mixed = (!so.mixed.is_empty()).then(|| {
        let description = format!(
            "this server's mesh is of more than one of Canopy's environments, since it trusts {}; \
             move this server in Canopy to the environment it belongs to, or have it leave its mesh",
            names(&so.mixed)
        );
        (String::new(), description)
    });
    sync(db, ENVIRONMENTS_MIXED, mixed.into_iter().collect())?;

    let blocked = so.blocked.iter().map(|Blocked { node, address }| {
        let port = address.rsplit(':').next().unwrap_or_default();
        let description = format!(
            "the server of {} can be reached, but nothing answers at its mesh port, {address}; a \
             firewall on or between the two servers has to allow UDP port {port}",
            node.called()
        );
        (node.node_id.clone(), description)
    });
    sync(db, PORT_BLOCKED, blocked.collect())
}
