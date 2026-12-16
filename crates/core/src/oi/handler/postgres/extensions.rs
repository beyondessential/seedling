//! Working out which extension images a cluster runs with, when a restart is
//! recorded for it.

use std::{collections::BTreeSet, sync::Arc, time::Duration};

use seedling_protocol::error::OiError;

use super::{PROBE_WAIT, PULL_WAIT, catalog, pull};
use crate::{
    defs::container::image_registry,
    oi::{handler::definition::block_on, state::OiState},
    runtime::{
        postgres::{
            admin::Session,
            catalog::Kind,
            clusters::{ClusterRecord, RunningImage},
            declarations, extensions,
        },
        registries,
    },
};

/// How long listing an image's control files may take.
const LIST_WAIT: Duration = PROBE_WAIT;

/// The extensions of `image` (or, for a base image, of the runner's own
/// filesystem), read once and then taken from the index.
///
/// A read that fails is an error and is not indexed, so a failed read is never
/// taken for an image that supplies nothing.
// spec: PGCL#extensions
fn supplied_by(
    state: &OiState,
    runner: &str,
    image: Option<&str>,
    dir: &str,
) -> Result<BTreeSet<String>, OiError> {
    let key = image.unwrap_or(runner).to_owned();
    let local_id = || {
        block_on(state.container_runtime.local_image_id(&key))
            .map_err(|e| OiError::internal(format!("looking up the image {key}: {e}")))
    };
    let (lookup, id) = (key.clone(), local_id()?);
    if let Some(known) = state
        .db
        .call(move |db| extensions::indexed(db, &lookup, id.as_deref()))
        .map_err(|e| OiError::internal(format!("reading the extension index: {e}")))?
    {
        return Ok(known);
    }
    if let Some(image) = image {
        pull(state, image, PULL_WAIT)?;
    }
    let spec = extensions::list_spec(runner, image, dir);
    let container = spec.name.clone();
    let ran = block_on(tokio::time::timeout(
        LIST_WAIT,
        state.container_runtime.run_to_completion(spec),
    ));
    let output = match ran {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => {
            return Err(OiError::internal(format!(
                "listing the extensions of {key}: {e}"
            )));
        }
        Err(_) => {
            let _ = block_on(state.container_runtime.remove_container(&container, true));
            return Err(OiError::internal(format!(
                "listing the extensions of {key} took too long"
            )));
        }
    };
    let found = extensions::parse_listing(&output)
        .map_err(|e| OiError::internal(format!("listing the extensions of {key}: {e}")))?;
    let (indexed_key, indexed_id, indexed_found) = (key.clone(), local_id()?, found.clone());
    state
        .db
        .call(move |db| extensions::index(db, &indexed_key, indexed_id.as_deref(), &indexed_found))
        .map_err(|e| OiError::internal(format!("recording the extension index: {e}")))?;
    Ok(found)
}

/// The extensions the databases on the running cluster hold, held ones
/// included, and `None` where they cannot be read.
// spec: PGCL#extensions
async fn held_on(state: &OiState, record: &ClusterRecord) -> Option<BTreeSet<String>> {
    let sockets = state.driver.volume_store.postgres_socket_dir(&record.name);
    let admin = Session::connect(&sockets, "postgres").await.ok()?;
    let mut held = BTreeSet::new();
    for dbname in admin.databases().await.ok()? {
        let session = Session::connect(&sockets, &dbname).await.ok()?;
        held.extend(session.extensions().await.ok()?);
    }
    Some(held)
}

/// The extension images `record`'s cluster is to run with: those supplying an
/// extension a database on it holds or a mapped database declares, that its
/// base image does not hold, resolved through the host catalog.
///
/// Where what the cluster's databases hold cannot be read, the extensions its
/// current images supply stay needed, so that a cluster that cannot be looked
/// at does not lose an image its data may rely on.
// spec: PGCL#extensions
pub(crate) fn plan_images(
    state: &OiState,
    record: &ClusterRecord,
) -> Result<Vec<RunningImage>, OiError> {
    let lookup = record.name.clone();
    let mut needed = state
        .db
        .call(move |db| declarations::declared_on_cluster(db, &lookup))
        .map_err(|e| OiError::internal(format!("reading the declared extensions: {e}")))?;
    match block_on(held_on(state, record)) {
        Some(held) => needed.extend(held),
        None => needed.extend(extensions::supplied(record)),
    }
    if needed.is_empty() {
        return Ok(Vec::new());
    }

    let base = supplied_by(
        state,
        &record.base_image,
        None,
        &extensions::base_control_dir(record.major),
    )?;
    let mut remaining: BTreeSet<String> = needed.difference(&base).cloned().collect();
    let host_catalog = catalog::read(state)?;
    let allowed = state
        .db
        .call(registries::list_allowed_registries)
        .map_err(|e| OiError::internal(format!("reading the registry allowlist: {e}")))?;
    // An entry's image is pulled and run to list its control files, so one on
    // a registry outside the allowlist is not considered at all.
    let mut entries: Vec<_> = host_catalog
        .entries
        .iter()
        .map(|e| &e.entry)
        .filter(|e| e.key.kind == Kind::Extension && e.key.major == record.major)
        .filter(|e| {
            image_registry(&e.image).is_some_and(|registry| allowed.iter().any(|r| r == registry))
        })
        .collect();
    entries.sort_by(|a, b| a.key.name.cmp(&b.key.name));
    let mut candidates = Vec::new();
    // An entry whose image cannot be pulled or listed is held back rather
    // than failing the plan, since it may well supply nothing the cluster
    // needs. What it does supply stays unknown, so a plan that then comes up
    // short is an error naming these rather than an extension reported
    // missing.
    let mut unreadable = Vec::new();
    for entry in entries {
        if remaining.is_empty() {
            break;
        }
        let supplies = match supplied_by(
            state,
            &record.base_image,
            Some(&entry.image),
            extensions::IMAGE_CONTROL_DIR,
        ) {
            Ok(supplies) => supplies,
            Err(e) => {
                tracing::warn!(
                    cluster = %record.name,
                    image = %entry.image,
                    "an extension image of the host catalog could not be listed: {}",
                    e.message
                );
                unreadable.push(entry.image.clone());
                continue;
            }
        };
        if supplies.is_disjoint(&remaining) {
            continue;
        }
        remaining.retain(|e| !supplies.contains(e));
        candidates.push(extensions::Candidate {
            entry: entry.clone(),
            supplies,
        });
    }
    let plan = extensions::plan(&needed, &base, &candidates);
    if !plan.missing.is_empty() {
        if !unreadable.is_empty() {
            return Err(OiError::internal(format!(
                "the extensions {} are supplied by no image of the host catalog that could be \
                 listed, and these could not be listed: {}",
                plan.missing.iter().cloned().collect::<Vec<_>>().join(", "),
                unreadable.join(", ")
            )));
        }
        tracing::warn!(
            cluster = %record.name,
            missing = ?plan.missing,
            "no extension image of the host catalog supplies these extensions"
        );
    }
    Ok(plan.images)
}

/// Make the cluster run with `images` from its next start: record them and
/// replace its definition.
// spec: PGCL#extensions
pub(crate) fn apply_images(
    state: &Arc<OiState>,
    record: &ClusterRecord,
    images: Vec<RunningImage>,
) -> Result<(), OiError> {
    if images == record.extension_images {
        return Ok(());
    }
    let mut next = record.clone();
    next.extension_images = images;
    let key = next.key();
    let bundle = crate::runtime::postgres::definition::bundle(&next);
    let seed = super::registered_seed(state, &key)?;
    let (app, script_error) = crate::runtime::apps::evaluate(
        &key,
        &bundle,
        &std::collections::BTreeMap::new(),
        &seed,
        crate::oi::handler::apps::postgres_names(state, &key)?,
        &state.script_limits,
    );
    if let Some(e) = script_error {
        return Err(OiError::internal(format!(
            "the built-in cluster definition does not evaluate: {e}"
        )));
    }
    let (name, images, written) = (
        next.name.clone(),
        next.extension_images.clone(),
        Arc::clone(&bundle),
    );
    let key_owned = key.clone();
    let generation = state
        .db
        .call(move |db| {
            db.atomically(|db| {
                crate::runtime::postgres::clusters::set_extension_images(db, &name, &images)?;
                crate::runtime::generations::bump_script_update(
                    db,
                    &key_owned,
                    &written,
                    &crate::runtime::definition::Source::built_in(),
                    None,
                )
            })
        })
        .map_err(|e| OiError::internal(format!("recording the cluster's extension images: {e}")))?;
    crate::oi::handler::apps::record_initial_run(
        state, &key, &bundle, &seed, generation, &app, None,
    );
    state.registry.write().replace_definition(
        &key,
        bundle,
        crate::runtime::definition::Source::built_in(),
        app,
        None,
        generation,
    );
    if let Some(entry) = state.registry.read().get(key.as_str()) {
        crate::oi::handler::apps::sync_fault_state(&state.db, entry);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
