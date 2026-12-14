use std::collections::{BTreeMap, HashMap};

use jiff::Timestamp;
use seedling_protocol::{
    error::{ErrorCode, HandlerResult, OiError},
    names::AppName,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    RequestCtx,
    definition::{self, DefinitionInput, Resolved},
};
use crate::{
    oi::state::OiState,
    runtime::{
        DbInstanceRegistry, InstanceRegistry, breakers,
        definition::version,
        gates::run::LastSuccesses,
        images,
        probe::{ProbeBounds, ProbeRequest, probe_app},
    },
};

// ---------------------------------------------------------------------------
// /images/list
// ---------------------------------------------------------------------------

// spec: IMGM#listing-images
pub(crate) fn list_images(state: &OiState) -> HandlerResult {
    let (images, in_use_ids) = tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(async {
            let images = state
                .container_runtime
                .list_images()
                .await
                .map_err(|e| OiError::internal(format!("list_images failed: {e}")))?;

            let mut in_use_ids: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            // A failed read of the containers is an error, never "nothing in use".
            let running = state
                .container_runtime
                // Unfiltered: every running container (workload, shell, Caddy,
                // resolver, or operator-started) keeps its image in use.
                .list(crate::system::types::ContainerFilter::default())
                .await
                .map_err(|e| OiError::internal(format!("listing containers failed: {e}")))?;
            for c in running {
                match state.container_runtime.inspect(&c.name).await {
                    Ok(Some(s)) => {
                        if let Some(id) = s.image_id {
                            in_use_ids.insert(id);
                        }
                    }
                    // Gone since the list: it no longer holds an image.
                    Ok(None) => {}
                    Err(e) => {
                        return Err(OiError::internal(format!(
                            "inspecting container {} failed: {e}",
                            c.name
                        )));
                    }
                }
            }
            Ok::<_, OiError>((images, in_use_ids))
        })
    })?;

    // Build reference → pinning-apps map in one DB call.
    let references: Vec<String> = images
        .iter()
        .flat_map(|img| img.all_references().map(str::to_owned))
        .collect();
    let pinned_map = state
        .db
        .call(move |db| {
            images::list_pinned_apps_for_references(
                db,
                &references.iter().map(String::as_str).collect::<Vec<_>>(),
            )
        })
        .map_err(|e| OiError::internal(format!("db query: {e}")))?;

    // Pull tracking rows once to enrich last_used_at.
    let tracking: BTreeMap<String, i64> = {
        let ids: Vec<String> = images.iter().map(|i| i.image_id.clone()).collect();
        state
            .db
            .call(move |db| {
                let mut out = BTreeMap::new();
                for id in ids {
                    if let Some(row) = images::get_tracking(db, &id)? {
                        out.insert(id, row.last_used_at);
                    }
                }
                Ok::<_, rusqlite::Error>(out)
            })
            .map_err(|e| OiError::internal(format!("db query: {e}")))?
    };

    let mut out: Vec<Value> = Vec::with_capacity(images.len());
    for img in images {
        let pinned_by: Vec<AppName> = img
            .all_references()
            .flat_map(|r| pinned_map.get(r).cloned().unwrap_or_default())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();

        let created_at = rfc3339_from_secs(img.created_at_secs);
        let last_used_at = tracking
            .get(&img.image_id)
            .map(|ms| rfc3339_from_millis(*ms))
            .unwrap_or_else(|| created_at.clone());

        // Classify each digest reference: if its hash matches the image's
        // own manifest digest, it IS the image manifest; otherwise it's a
        // manifest-list digest from the multi-arch tag the image came from.
        let manifest_hash = img.manifest_digest.as_deref().map(digest_hash_part);
        let digests: Vec<Value> = img
            .digests
            .iter()
            .map(|d| {
                let kind = match manifest_hash {
                    Some(h) if digest_hash_part(d) == h => "manifest",
                    Some(_) => "manifest_list",
                    None => "unknown",
                };
                json!({ "reference": d, "kind": kind })
            })
            .collect();

        out.push(json!({
            "image_id": img.image_id,
            "tags": img.tags,
            "digests": digests,
            "manifest_digest": img.manifest_digest,
            "size_bytes": img.size_bytes,
            "created_at": created_at,
            "last_used_at": last_used_at,
            "in_use": in_use_ids.contains(&img.image_id),
            "pinned_by": pinned_by.iter().map(|a| a.as_str()).collect::<Vec<_>>(),
        }));
    }

    Ok(json!({ "images": out }))
}

/// Strip the `registry/repo@` prefix from a digest reference, returning
/// just the `sha256:hex` portion. Accepts both bare digests (`"sha256:..."`)
/// and full `repo@sha256:...` references.
fn digest_hash_part(s: &str) -> &str {
    match s.rfind('@') {
        Some(idx) => &s[idx + 1..],
        None => s,
    }
}

fn rfc3339_from_secs(secs: i64) -> String {
    Timestamp::from_second(secs.max(0))
        .map(|ts| ts.to_string())
        .unwrap_or_else(|_| Timestamp::UNIX_EPOCH.to_string())
}

fn rfc3339_from_millis(ms: i64) -> String {
    Timestamp::from_millisecond(ms.max(0))
        .map(|ts| ts.to_string())
        .unwrap_or_else(|_| Timestamp::UNIX_EPOCH.to_string())
}

// ---------------------------------------------------------------------------
// /images/pull
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct PullParams {
    pub reference: String,
    #[serde(default)]
    pub app: Option<String>,
}

// spec: IMGM#pulling-an-image
pub(crate) fn pull_image(state: &OiState, params: PullParams) -> HandlerResult {
    if params.reference.trim().is_empty() {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            "reference must not be empty".to_string(),
        ));
    }

    if let Some(app_str) = params.app.as_deref() {
        let app = AppName::new(app_str).map_err(|e| {
            OiError::new(ErrorCode::RequirementsInvalid, format!("invalid app: {e}"))
        })?;
        if state.registry.read().get(app.as_str()).is_none() {
            return Err(OiError::not_found(format!("app not registered: {app}")));
        }
        let reference_for_pin = params.reference.clone();
        let app_for_pin = app.clone();
        state
            .db
            .call(move |db| images::upsert_pin(db, &app_for_pin, &reference_for_pin))
            .map_err(|e| OiError::internal(format!("pinning the image failed: {e}")))?;
    }

    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(async {
            state
                .container_runtime
                .pull_image(&params.reference)
                .await
                .map_err(|e| OiError::new(ErrorCode::FetchFailed, format!("pull failed: {e}")))
        })
    })?;

    Ok(json!({ "ok": true }))
}

// ---------------------------------------------------------------------------
// /images/remove
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct RemoveParams {
    pub reference: String,
    #[serde(default)]
    pub force: bool,
}

// spec: IMGM#removing-an-image
pub(crate) fn remove_image(state: &OiState, params: RemoveParams) -> HandlerResult {
    if params.reference.trim().is_empty() {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            "reference must not be empty".to_string(),
        ));
    }

    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(async {
            // If any running container uses this reference and force is not
            // set, refuse — operators shouldn't accidentally detach a live
            // workload from its image.
            if !params.force {
                let target_id = state
                    .container_runtime
                    .local_image_id(&params.reference)
                    .await
                    .map_err(|e| OiError::internal(format!("looking up the image failed: {e}")))?;
                if let Some(target_id) = target_id.as_deref() {
                    let running = state
                        .container_runtime
                        .list(crate::system::types::ContainerFilter::default())
                        .await
                        .map_err(|e| {
                            OiError::internal(format!("listing containers failed: {e}"))
                        })?;
                    for c in running {
                        let inspected =
                            state.container_runtime.inspect(&c.name).await.map_err(|e| {
                                OiError::internal(format!(
                                    "inspecting container {} failed: {e}",
                                    c.name
                                ))
                            })?;
                        if let Some(s) = inspected
                            && s.image_id.as_deref() == Some(target_id)
                        {
                            return Err(OiError::new(
                                ErrorCode::ImageInUse,
                                "image is in use by a running container; pass force=true to remove anyway"
                                    .to_string(),
                            ));
                        }
                    }
                }
            }

            // Cleared before the image is looked for, so the pins are gone
            // whether or not an image is then removed.
            let reference = params.reference.clone();
            state
                .db
                .call(move |db| images::clear_pins_by_reference(db, &reference))
                .map_err(|e| OiError::internal(format!("clearing the pins failed: {e}")))?;

            let removed = state
                .container_runtime
                .remove_image(&params.reference, params.force)
                .await
                .map_err(|e| {
                    OiError::internal(format!("remove_image failed: {e}"))
                })?;
            if !removed {
                return Err(OiError::not_found(format!(
                    "image not found locally: {}",
                    params.reference
                )));
            }
            Ok(json!({ "ok": true }))
        })
    })
}

// ---------------------------------------------------------------------------
// /images/pins/list
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct PinsListParams {
    #[serde(default)]
    pub app: Option<String>,
}

// spec: IMGM#image-pins
pub(crate) fn list_pins(state: &OiState, params: PinsListParams) -> HandlerResult {
    let app: Option<AppName> = match params.app {
        Some(s) => Some(AppName::new(&s).map_err(|e| {
            OiError::new(ErrorCode::RequirementsInvalid, format!("invalid app: {e}"))
        })?),
        None => None,
    };
    let app_for_query = app.clone();
    let pins = state
        .db
        .call(move |db| images::list_pins(db, app_for_query.as_ref()))
        .map_err(|e| OiError::internal(format!("db query: {e}")))?;
    let arr: Vec<Value> = pins
        .into_iter()
        .map(|p| {
            json!({
                "app": p.app.as_str(),
                "reference": p.reference,
                "pinned_at": rfc3339_from_millis(p.pinned_at),
                "expires_at": p.expires_at.map(rfc3339_from_millis),
            })
        })
        .collect();
    Ok(json!({ "pins": arr }))
}

// ---------------------------------------------------------------------------
// /images/pins/clear
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct PinsClearParams {
    pub app: String,
    #[serde(default)]
    pub reference: Option<String>,
}

// spec: IMGM#image-pins
pub(crate) fn clear_pins(state: &OiState, params: PinsClearParams) -> HandlerResult {
    let app = AppName::new(&params.app)
        .map_err(|e| OiError::new(ErrorCode::RequirementsInvalid, format!("invalid app: {e}")))?;
    state.db.call(move |db| match params.reference {
        Some(r) => {
            let _ = images::clear_pin(db, &app, &r);
        }
        None => {
            let _ = images::clear_pins_for_app(db, &app);
        }
    });
    Ok(json!({ "ok": true }))
}

// ---------------------------------------------------------------------------
// /apps/images/discover
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct DiscoverParams {
    pub app: String,
    /// A proposed definition to probe in place of the app's current one,
    /// at most one of the three, as `/apps/plan` takes it.
    // spec: IMGM#image-discovery
    #[serde(default)]
    pub proposed_script: Option<String>,
    #[serde(default)]
    pub proposed_bundle: Option<serde_json::Map<String, Value>>,
    #[serde(default)]
    pub proposed_reference: Option<String>,
    /// Per-handler supplied param values: handler kind (`"action"` or `"shell"`), then handler
    /// name, then param name to string.
    // spec: IMGM#image-discovery
    #[serde(default)]
    pub action_params: HashMap<String, HashMap<String, serde_json::Map<String, serde_json::Value>>>,
    #[serde(default)]
    pub lenient: bool,
}

// spec: IMGM#image-discovery
pub(crate) fn discover_images(
    state: &OiState,
    params: DiscoverParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let name = AppName::new(&params.app)
        .map_err(|e| OiError::new(ErrorCode::RequirementsInvalid, format!("invalid app: {e}")))?;

    let (stored_app, registered_bundle, seed, provisional_failure) = {
        let reg = state.registry.read();
        match reg.get(name.as_str()) {
            Some(entry) => (
                entry.app.clone(),
                std::sync::Arc::clone(&entry.bundle),
                entry.seed.clone(),
                // spec: PARAM#provisional-declarations
                // An app whose definition has never evaluated holds only what
                // its latest evaluation reached, which is no definition to
                // probe.
                entry
                    .script_error
                    .as_ref()
                    .filter(|_| entry.provisional)
                    .map(|(e, _)| e.clone()),
            ),
            None => return Err(OiError::not_found(format!("app not registered: {name}"))),
        }
    };

    // A proposed definition is refused on the same terms an update with it
    // would be, then evaluated against the stored params, so the probe sees
    // the AppDef the update would produce. Otherwise the registered app is
    // probed as it is.
    // spec: IMGM#image-discovery
    let proposed = DefinitionInput {
        script: params.proposed_script,
        bundle: params.proposed_bundle,
        reference: params.proposed_reference,
        origin: None,
    };
    let proposing = !proposed.is_empty();
    let bundle = if proposing {
        let Resolved { bundle, .. } = definition::resolve(state, proposed, ctx)?;
        bundle.check_installable(&version::running())?;
        bundle
    } else {
        registered_bundle
    };
    let app = if proposing {
        let name_owned = name.clone();
        let cipher = std::sync::Arc::clone(&state.cipher);
        let stored_params = state
            .db
            .call(move |db| crate::runtime::apps::load_all_params_for_app(db, &cipher, &name_owned))
            .map_err(|e| OiError::internal(format!("db error: {e}")))?;
        let (proposed_app, err) = crate::runtime::apps::evaluate(
            &name,
            &bundle,
            &stored_params,
            &seed,
            // spec: PGDA#allocation
            // A probe is adopted by nothing, so its proposals are discarded.
            super::apps::postgres_names(state, &name)?,
            &state.script_limits,
        );
        // spec: IMGM#image-discovery
        if let Some(e) = err {
            return Err(super::apps::evaluation_error(
                "proposed definition failed to evaluate: ",
                &e,
            ));
        }
        proposed_app
    } else {
        // spec: IMGM#image-discovery
        if let Some(e) = provisional_failure {
            return Err(super::apps::evaluation_error(
                "the app's definition failed to evaluate: ",
                &e,
            ));
        }
        stored_app.clone()
    };

    probe_images(
        state,
        &name,
        &bundle,
        &app,
        &stored_app,
        params.action_params,
        params.lenient,
    )
}

/// Probe every handler `app` declares, as evaluated from `bundle`, and
/// report the images each might pull, in the form image discovery returns.
/// `stored_app` is the app as stored, which a gate's body is probed against.
// spec: IMGM#image-discovery
pub(crate) fn probe_images(
    state: &OiState,
    name: &AppName,
    bundle: &std::sync::Arc<seedling_bundle::Bundle>,
    app: &crate::defs::app::App,
    stored_app: &crate::defs::app::App,
    action_params: HashMap<String, HashMap<String, serde_json::Map<String, serde_json::Value>>>,
    lenient: bool,
) -> HandlerResult {
    let script = bundle.script()?;
    let (engine, _scope, _stub_app) =
        crate::setup_language(&state.script_limits, std::sync::Arc::clone(bundle))
            .map_err(OiError::script_error)?;
    let ast = match crate::defs::compile(&engine, script.text()) {
        Ok(a) => a,
        Err(e) => {
            return Err(OiError::script_error(format!(
                "failed to compile app script: {}",
                script.remap_error(&e.to_string())
            )));
        }
    };

    let registry: std::sync::Arc<dyn InstanceRegistry> =
        std::sync::Arc::new(DbInstanceRegistry::new(state.db.clone()));

    let request = ProbeRequest {
        action_params,
        lenient,
    };
    // A gate's body is probed with `last` as a run of it would give it, which
    // is the app as stored, not as a proposed script would make it.
    let last = LastSuccesses::new(
        &state.db,
        name,
        stored_app,
        &state.script_limits,
        &state.cipher,
    );
    let response = probe_app(
        &engine,
        &ast,
        app,
        registry,
        &request,
        &|gate| last.of(gate),
        &ProbeBounds {
            limits: &state.script_limits,
            tripped: breakers::consulting_once(
                name,
                state.db.clone(),
                std::sync::Arc::clone(&state.cipher),
            ),
        },
    )
    // spec: WIRE#error-codes
    .map_err(|e| super::apps::evaluation_error("probe failed: ", &e))?;

    let per_handler: Vec<Value> = response
        .per_handler
        .iter()
        .map(|h| {
            json!({
                "name": h.name,
                "kind": h.kind.as_str(),
                "images": h.images.iter().cloned().collect::<Vec<_>>(),
                "error": h.error,
                "skipped_reason": h.skipped_reason,
            })
        })
        .collect();
    let all_images: Vec<String> = response.all_images.into_iter().collect();

    Ok(json!({
        "per_handler": per_handler,
        "all_images": all_images,
    }))
}

/// Reconcile `app`'s pins against the current AppDef and a lenient probe
/// of the app's script. Called after operator-driven AppDef changes
/// (`/apps/update`, `/apps/params/set`).
///
/// - Clean probe → orphan pins are deleted.
/// - Dirty probe (any handler reported an error or skipped_reason) →
///   orphan pins are stamped with a 30-day expiry, which the reconciler
///   sweeps once it passes. Pins with references matching the (possibly
///   partial) safe set have their expiration cleared.
// spec: IMG#pin-reconciliation
pub(crate) fn reconcile_pins_post_update(state: &OiState, app_name: &AppName) {
    let (app, bundle) = {
        let reg = state.registry.read();
        match reg.get(app_name.as_str()) {
            Some(entry) => (entry.app.clone(), std::sync::Arc::clone(&entry.bundle)),
            None => return,
        }
    };

    // Static AppDef images for Deployments/Jobs.
    let static_images: std::collections::BTreeSet<String> = {
        use crate::defs::resource::Resource;
        let def = app.def.load();
        let mut out = std::collections::BTreeSet::new();
        for resource in def.resources.values() {
            let image = match resource {
                Resource::Deployment(d) => d.def.lock().pod.lock().container.lock().image.clone(),
                Resource::Job(j) => j.def.lock().pod.lock().container.lock().image.clone(),
                _ => None,
            };
            if let Some(img) = image.filter(|s| !s.is_empty()) {
                out.insert(img);
            }
        }
        out
    };

    let Ok(script) = bundle.script() else {
        tracing::warn!(
            app = %app_name,
            "post-update pin reconciliation: definition has no readable script; leaving pins untouched"
        );
        return;
    };
    let (engine, _scope, _stub) = match crate::setup_language(
        &state.script_limits,
        std::sync::Arc::clone(&bundle),
    ) {
        Ok(language) => language,
        Err(e) => {
            tracing::warn!(
                app = %app_name,
                error = %e,
                "post-update pin reconciliation: script cannot be evaluated; leaving pins untouched"
            );
            return;
        }
    };
    let ast = match crate::defs::compile(&engine, script.text()) {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!(
                app = %app_name,
                error = %e,
                "post-update pin reconciliation: script failed to compile; leaving pins untouched"
            );
            return;
        }
    };

    let registry: std::sync::Arc<dyn InstanceRegistry> =
        std::sync::Arc::new(DbInstanceRegistry::new(state.db.clone()));

    let last = LastSuccesses::new(
        &state.db,
        app_name,
        &app,
        &state.script_limits,
        &state.cipher,
    );
    let probe_response = match crate::runtime::probe::probe_app(
        &engine,
        &ast,
        &app,
        registry,
        &ProbeRequest {
            lenient: true,
            ..Default::default()
        },
        &|gate| last.of(gate),
        &crate::runtime::probe::ProbeBounds {
            limits: &state.script_limits,
            tripped: breakers::consulting_once(
                app_name,
                state.db.clone(),
                std::sync::Arc::clone(&state.cipher),
            ),
        },
    ) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(
                app = %app_name,
                error = %e,
                "post-update pin reconciliation: probe failed; leaving pins untouched"
            );
            return;
        }
    };

    let probe_clean = probe_response
        .per_handler
        .iter()
        .all(|h| h.error.is_none() && h.skipped_reason.is_none());

    let mut safe: std::collections::BTreeSet<String> = static_images;
    safe.extend(probe_response.all_images);

    const EXPIRY_WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1000;
    let app_for_db = app_name.clone();
    let safe_owned: Vec<String> = safe.into_iter().collect();
    state.db.call(move |db| {
        let borrowed: Vec<&str> = safe_owned.iter().map(String::as_str).collect();
        match images::reconcile_pins_after_update(
            db,
            &app_for_db,
            &borrowed,
            probe_clean,
            EXPIRY_WINDOW_MS,
        ) {
            Ok(deleted) => {
                if deleted > 0 {
                    tracing::info!(
                        app = %app_for_db,
                        deleted,
                        "post-update pin reconciliation: dropped orphan pins"
                    );
                }
            }
            Err(e) => {
                tracing::warn!(
                    app = %app_for_db,
                    error = %e,
                    "post-update pin reconciliation: DB error"
                );
            }
        }
    });
}

#[cfg(test)]
mod tests;
