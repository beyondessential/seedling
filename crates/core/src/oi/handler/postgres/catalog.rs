//! The Postgres methods for the host catalog.

use std::collections::BTreeMap;

use seedling_protocol::{
    error::{HandlerResult, OiError},
    events::{PostgresCatalogChange, PostgresCatalogImage},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{check_registry, invalid};
use crate::{
    oi::{handler::RequestCtx, state::OiState},
    runtime::postgres::catalog::{self, Entry, Key, Kind, Source},
};

/// The host catalog, failing with `internal` where it cannot be read.
pub(super) fn read(state: &OiState) -> Result<catalog::HostCatalog, OiError> {
    state
        .db
        .call(catalog::read)
        .map_err(|e| OiError::internal(format!("reading the host catalog: {e}")))
}

// spec: PGM#host-catalog
pub(crate) fn list_catalog(state: &OiState) -> HandlerResult {
    let catalog = read(state)?;
    let entries: Vec<Value> = catalog
        .entries
        .into_iter()
        .map(|e| {
            let (source, replaces) = match e.source {
                Source::Fetched => ("fetched", None),
                Source::Operator { replaces } => ("operator", replaces),
            };
            json!({
                "kind": e.entry.key.kind.as_str(),
                "major": e.entry.key.major,
                "name": e.entry.key.name,
                "image": e.entry.image,
                "library_dirs": e.entry.library_dirs,
                "env": e.entry.env,
                "source": source,
                "replaces": replaces,
            })
        })
        .collect();
    Ok(json!({ "fetched_at": catalog.fetched_at, "entries": entries }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddParams {
    kind: String,
    major: u32,
    #[serde(default)]
    name: Option<String>,
    image: String,
    #[serde(default)]
    library_dirs: Option<Vec<String>>,
    #[serde(default)]
    env: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveParams {
    kind: String,
    major: u32,
    #[serde(default)]
    name: Option<String>,
}

// spec: PGM#host-catalog
fn key(kind: &str, major: u32, name: Option<String>) -> Result<Key, OiError> {
    let kind = Kind::parse(kind)
        .ok_or_else(|| invalid(format!("kind must be base or extension, got {kind:?}")))?;
    if major == 0 {
        return Err(invalid("major must be a positive integer"));
    }
    match (kind, name) {
        (Kind::Base, None) => Ok(Key::base(major)),
        (Kind::Base, Some(_)) => Err(invalid("a base image takes no name")),
        (Kind::Extension, Some(name)) => Ok(Key::extension(major, name)),
        (Kind::Extension, None) => Err(invalid("an extension image needs a name")),
    }
}

// spec: PGM#host-catalog
// spec: PGCL#fetching-the-catalog
pub(crate) fn add_entry(state: &OiState, params: AddParams, ctx: &RequestCtx) -> HandlerResult {
    let key = key(&params.kind, params.major, params.name)?;
    if key.kind == Kind::Base && (params.library_dirs.is_some() || params.env.is_some()) {
        return Err(invalid(
            "a base image takes no library directories or environment",
        ));
    }
    let given = params.library_dirs.is_some() || params.env.is_some();
    let entry = Entry {
        key,
        image: params.image.trim().to_owned(),
        library_dirs: params.library_dirs.unwrap_or_default(),
        env: params.env.unwrap_or_default(),
    };
    entry.check().map_err(invalid)?;
    // spec: PGCL#images
    check_registry(state, &entry.image)?;

    // spec: PGCL#extensions
    // An extension entry given neither takes those of the fetched entry it
    // replaces, as they stand now; a later fetch does not change them.
    let stored = state
        .db
        .call(move |db| {
            db.atomically(|db| {
                let mut entry = entry;
                if entry.key.kind == Kind::Extension
                    && !given
                    && let Some(fetched) = catalog::fetched(db, &entry.key)?
                {
                    entry.library_dirs = fetched.library_dirs;
                    entry.env = fetched.env;
                }
                catalog::put_operator(db, &entry)?;
                Ok(entry)
            })
        })
        .map_err(|e| OiError::internal(format!("recording the entry: {e}")))?;

    tracing::info!(
        kind = stored.key.kind.as_str(),
        major = stored.key.major,
        name = stored.key.name.as_deref(),
        image = %stored.image,
        "added a Postgres catalog entry"
    );
    ctx.events.postgres_catalog_changed(PostgresCatalogChange {
        kind: stored.key.kind.as_str().to_owned(),
        major: stored.key.major,
        name: stored.key.name,
        added: Some(PostgresCatalogImage {
            image: stored.image,
            library_dirs: stored.library_dirs,
            env: stored.env,
        }),
    });
    Ok(json!({ "updated": true }))
}

// spec: PGM#host-catalog
// spec: PGCL#fetching-the-catalog
pub(crate) fn remove_entry(
    state: &OiState,
    params: RemoveParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let key = key(&params.kind, params.major, params.name)?;
    if let Some(name) = &key.name {
        seedling_protocol::names::check_postgres_extension_name(name).map_err(invalid)?;
    }
    let lookup = key.clone();
    let removed = state
        .db
        .call(move |db| catalog::remove_operator(db, &lookup))
        .map_err(|e| OiError::internal(format!("removing the entry: {e}")))?;
    if !removed {
        return Err(OiError::not_found(match &key.name {
            Some(name) => format!(
                "no operator's entry for extension {name} of major version {}",
                key.major
            ),
            None => format!(
                "no operator's entry for the base image of major version {}",
                key.major
            ),
        }));
    }
    tracing::info!(
        kind = key.kind.as_str(),
        major = key.major,
        name = key.name.as_deref(),
        "removed a Postgres catalog entry"
    );
    ctx.events.postgres_catalog_changed(PostgresCatalogChange {
        kind: key.kind.as_str().to_owned(),
        major: key.major,
        name: key.name,
        added: None,
    });
    Ok(json!({ "updated": true }))
}

#[cfg(test)]
mod tests;
