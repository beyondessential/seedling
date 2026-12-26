//! The Postgres methods for held databases, and the holding that deregistering
//! an app needs.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use seedling_protocol::{
    actor::Actor,
    error::{HandlerResult, OiError},
    names::{AppName, HeldDatabaseId, PostgresClusterName},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{OwnedMutexGuard, OwnedRwLockWriteGuard};

use super::{existing, hold_cluster, invalid};
use crate::{
    oi::{handler::RequestCtx, handler::definition::block_on, state::OiState},
    runtime::{
        db::Db,
        postgres::{
            clusters::ClusterRecord,
            held::{self, Cause, HeldDatabase, State},
            holding::{self, Hold, NotDone, Pending, Place, Settled},
            mappings,
        },
    },
};

/// A cluster a request works on, with what reaching it needs.
pub(super) struct Worked {
    pub record: ClusterRecord,
    pub sockets: PathBuf,
}

impl Worked {
    pub fn new(state: &OiState, record: ClusterRecord) -> Self {
        Self {
            sockets: state.driver.volume_store.postgres_socket_dir(&record.name),
            record,
        }
    }

    /// The cluster `name` as recorded, whose lock the caller holds.
    pub fn existing(state: &OiState, name: &PostgresClusterName) -> Result<Self, OiError> {
        Ok(Self::new(state, existing(state, name)?))
    }

    pub fn place<'a>(&'a self, state: &'a OiState) -> Place<'a> {
        Place {
            cluster: &self.record,
            sockets: &self.sockets,
            db: &state.db,
            cipher: &state.cipher,
        }
    }
}

/// The actor a request's events carry.
pub(super) fn actor(ctx: &RequestCtx) -> Option<Arc<Actor>> {
    Some(Arc::clone(&ctx.events.actor))
}

/// The answer to a request whose work on a cluster did not succeed, `what`
/// being what it was to do.
///
/// Failing on the cluster is not the request's fault, so it answers
/// `internal` whichever way it failed.
// spec: PGM#requests
pub(super) fn not_done(what: &str, e: &NotDone) -> OiError {
    OiError::internal(match e {
        NotDone::Unchanged(reason) => format!("{what} failed, and nothing has changed: {reason}"),
        NotDone::Unfinished(reason) => format!(
            "{what} was interrupted, and the runtime will finish it once it can work on the \
             cluster: {reason}"
        ),
    })
}

/// Finish what is unfinished of `app`'s Postgres database `database` on the
/// cluster, before a request goes on to work on it there.
// spec: PGDA#held-databases
pub(super) fn settle_unfinished(
    state: &OiState,
    worked: &Worked,
    app: &AppName,
    database: &str,
    ctx: &RequestCtx,
) -> Result<(), OiError> {
    block_on(holding::settle_unfinished(
        &worked.place(state),
        app,
        database,
        &state.event_tx,
        actor(ctx),
    ))
    .map_err(|e| {
        OiError::internal(format!(
            "earlier work on Postgres database {database} of app {app} on cluster {} has not \
             finished, and could not be finished now: {e}",
            worked.record.name
        ))
    })
}

/// End a hold whose database is set aside, and announce it with the change of
/// mapping it was for.
// spec: PGDA#held-databases
pub(super) fn finish(state: &OiState, hold: &Hold, ctx: &RequestCtx) -> Result<(), OiError> {
    holding::finish(&state.db, &hold.held).map_err(|e| {
        OiError::internal(format!(
            "the database is held, and recording that failed, which the runtime will do later: {e}"
        ))
    })?;
    holding::announce_held(&state.event_tx, &hold.held, actor(ctx));
    Ok(())
}

// spec: PGM#held-databases
pub(crate) fn list_held(state: &OiState) -> HandlerResult {
    let held = state
        .db
        .call(held::list)
        .map_err(|e| OiError::internal(format!("reading the held databases: {e}")))?;
    Ok(Value::Array(
        held.iter()
            .filter(|held| held::is_shown(held))
            .map(|held| {
                json!({
                    "id": held.id,
                    "cluster": held.cluster,
                    "app": held.app,
                    "database": held.database,
                    "dbname": held.dbname,
                    "reason": held.cause.to_string(),
                    "held_at": held.held_at,
                })
            })
            .collect(),
    ))
}

/// A held database's identifier, as a request gives it.
// spec: PGM#requests
pub(super) fn held_id(id: &str) -> Result<HeldDatabaseId, OiError> {
    // The hyphenated form is the one of a UUID's text forms with 36
    // characters.
    if id.len() == 36
        && let Ok(id) = id.parse()
    {
        return Ok(id);
    }
    Err(invalid(format!(
        "{id:?} is not a held database's identifier, which is a hyphenated UUID"
    )))
}

/// The held database `id`, answering `not_found` where there is none.
// spec: PGM#requests
pub(super) fn existing_held(state: &OiState, id: HeldDatabaseId) -> Result<HeldDatabase, OiError> {
    state
        .db
        .call(move |db| held::get(db, id))
        .map_err(|e| OiError::internal(format!("reading the held database's record: {e}")))?
        .ok_or_else(|| OiError::not_found(format!("no held database {id}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DropParams {
    id: String,
}

// spec: PGM#held-databases
// spec: PGDA#held-databases
pub(crate) fn drop_held(state: &OiState, params: DropParams, ctx: &RequestCtx) -> HandlerResult {
    let id = held_id(&params.id)?;
    let named = existing_held(state, id)?;
    let _cluster = hold_cluster(state, &named.cluster);
    let held = existing_held(state, id)?;
    let worked = Worked::existing(state, &held.cluster)?;
    let place = worked.place(state);
    let dropped = match held.state {
        State::Held => block_on(holding::drop_held(&place, &held)),
        // An earlier drop that has not finished.
        State::Dropping => block_on(holding::settle(&place, &held))
            .map(|_| ())
            .map_err(NotDone::Unfinished),
        State::Holding | State::Restoring => {
            return Err(OiError::internal(format!(
                "earlier work on held database {id} has not finished; try again once it has"
            )));
        }
    };
    dropped.map_err(|e| not_done("dropping the held database", &e))?;

    tracing::info!(%id, database = %held.who(), cluster = %held.cluster, "dropped a held database");
    holding::announce_settled(&state.event_tx, &held, &Settled::Dropped, actor(ctx));
    state.tick_notify.notify_one();
    Ok(json!({ "dropped": true }))
}

/// Hold every Postgres database of `app` a cluster still has, and then make
/// `discard`, which removes the app's own state, in the commit that ends the
/// holds. Where a hold or the commit fails, the holds made are undone and the
/// app is as it was.
// spec: TRD#deregistration
// spec: PGDA#held-databases
pub(crate) fn hold_all_and(
    state: &OiState,
    app: &AppName,
    ctx: &RequestCtx,
    discard: impl FnOnce(&Db) -> rusqlite::Result<()> + Send + 'static,
) -> Result<(), OiError> {
    let read = || {
        let app = app.clone();
        state
            .db
            .call(move |db| holding::pending(db, &app))
            .map_err(|e| OiError::internal(format!("reading the app's Postgres databases: {e}")))
    };
    let pending = read()?;
    // Every cluster's lock is taken before any database's, and in the order
    // of the clusters' names, which is the order the set gives.
    let mut locks: Vec<OwnedMutexGuard<()>> = Vec::new();
    let mut clusters: BTreeMap<PostgresClusterName, Worked> = BTreeMap::new();
    for one in &pending {
        if !clusters.contains_key(&one.cluster) {
            locks.push(hold_cluster(state, &one.cluster));
            // A cluster deleted since took its mappings with it, which the
            // reading below leaves out.
            if let Ok(worked) = Worked::existing(state, &one.cluster) {
                clusters.insert(one.cluster.clone(), worked);
            }
        }
    }
    let _guards: Vec<OwnedRwLockWriteGuard<()>> = pending
        .iter()
        .map(|one| &one.database)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|database| {
            block_on(
                state
                    .driver
                    .postgres_databases
                    .hold_for_change(app, database),
            )
        })
        .collect();

    let mut holds: Vec<Hold> = Vec::new();
    for one in read()? {
        let Pending { cluster, database } = &one;
        let result = match clusters.get(cluster) {
            Some(worked) => block_on(holding::hold_pending(
                &worked.place(state),
                app,
                database,
                Cause::Deregistration,
                &state.event_tx,
                actor(ctx),
            )),
            // Mapped since the locks were taken.
            None => Err(NotDone::Unchanged(format!(
                "Postgres database {database} was mapped to cluster {cluster} meanwhile"
            ))),
        };
        match result {
            Ok(hold) => holds.extend(hold),
            Err(e) => {
                undo_all(state, &clusters, holds);
                return Err(not_done(
                    &format!("holding Postgres database {database} on cluster {cluster}"),
                    &e,
                ));
            }
        }
    }

    let (ids, name): (Vec<HeldDatabaseId>, _) =
        (holds.iter().map(|hold| hold.held.id).collect(), app.clone());
    let discarded = state.db.call(move |db| {
        db.atomically(|db| {
            for id in &ids {
                held::set_state(db, *id, State::Holding, State::Held)?;
            }
            // Mapping does not take the app's hold, so a database adopted
            // since the reading above is looked for in the commit that would
            // forget it.
            let left = holding::pending(db, &name)?;
            if !left.is_empty() {
                return Err(rusqlite::Error::StatementChangedRows(left.len()));
            }
            let unmapped = mappings::of_app(db, &name)?;
            discard(db)?;
            Ok(unmapped)
        })
    });
    let unmapped = match discarded {
        Ok(unmapped) => unmapped,
        Err(e) => {
            undo_all(state, &clusters, holds);
            return Err(OiError::internal(format!("removing the app's state: {e}")));
        }
    };
    for hold in &holds {
        holding::announce_held(&state.event_tx, &hold.held, actor(ctx));
    }
    // spec: PGDA#mappings
    for mapping in &unmapped {
        let held = holds
            .iter()
            .find(|hold| hold.held.database == mapping.database)
            .map(|hold| hold.held.id);
        ctx.events
            .postgres_database_unmapped(app, &mapping.database, &mapping.cluster, held);
    }
    Ok(())
}

/// Undo the holds a deregistration made before it failed, the last first. One
/// that cannot be undone stays recorded as unfinished, and is finished.
// spec: TRD#deregistration
fn undo_all(state: &OiState, clusters: &BTreeMap<PostgresClusterName, Worked>, holds: Vec<Hold>) {
    for hold in holds.into_iter().rev() {
        let Some(worked) = clusters.get(&hold.held.cluster) else {
            continue;
        };
        if let Err(e) = block_on(holding::undo(&worked.place(state), &hold)) {
            tracing::error!(
                database = %hold.held.who(),
                cluster = %hold.held.cluster,
                "undoing a hold failed, so the database will be held: {e}"
            );
        }
    }
}

#[cfg(test)]
mod tests;
