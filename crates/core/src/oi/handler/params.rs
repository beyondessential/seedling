use std::{collections::BTreeMap, sync::Arc};

use seedling_protocol::{
    error::OiError,
    events::ParamChangeEntry,
    names::{AppName, ParamName},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::HandlerResult;
use crate::{
    defs::param_def::SuppliedValue,
    oi::{handler::RequestCtx, state::OiState},
    runtime::{generations, scheduler::AppHold},
};

/// The parameters a request changes, in ascending order of name: a value
/// sets the parameter and `None` unsets it.
///
/// Deserialised from the request's own text, since a JSON object read into a
/// [`serde_json::Value`] first would keep only the last of two members of one
/// name.
// spec: PRM#parameter-changes
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParamChanges(BTreeMap<ParamName, Option<SuppliedValue>>);

impl ParamChanges {
    /// The values an app would hold, given what it holds now, if every member
    /// of the request were applied, each as it was supplied.
    // spec: PRM#validation
    pub(crate) fn proposed(
        &self,
        current: &BTreeMap<String, String>,
    ) -> BTreeMap<String, SuppliedValue> {
        let mut proposed = crate::runtime::apps::supplied_values(current);
        for (name, value) in &self.0 {
            match value {
                Some(v) => proposed.insert(name.as_str().to_owned(), v.clone()),
                None => proposed.remove(name.as_str()),
            };
        }
        proposed
    }

    /// The members that move a stored value: a member giving a parameter's
    /// stored value, or unsetting one with no stored value, changes nothing.
    // spec: PRM#parameter-storage
    pub(crate) fn edits(&self, current: &BTreeMap<String, String>) -> Vec<ParamEdit> {
        self.0
            .iter()
            .filter_map(|(name, value)| {
                let previous = current.get(name.as_str());
                let new_value = value.as_ref().map(SuppliedValue::canonical);
                (previous != new_value.as_ref()).then(|| ParamEdit {
                    name: name.clone(),
                    previous: previous.cloned(),
                    new_value,
                })
            })
            .collect()
    }
}

impl<'de> Deserialize<'de> for ParamChanges {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(deserializer, false)
    }
}

/// Parameter changes a dry run is asked to evaluate, where an object with no
/// members is the same as none.
// spec: PRM#change-planning
pub(crate) fn proposed_changes<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ParamChanges>, D::Error> {
    struct Lenient(ParamChanges);

    impl<'de> Deserialize<'de> for Lenient {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            ParamChanges::parse(deserializer, true).map(Lenient)
        }
    }

    Ok(Option::<Lenient>::deserialize(deserializer)?
        .map(|Lenient(changes)| changes)
        .filter(|changes| !changes.0.is_empty()))
}

impl ParamChanges {
    fn parse<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
        allow_empty: bool,
    ) -> Result<Self, D::Error> {
        use serde::de::{Error, MapAccess, Visitor};

        struct Changes {
            allow_empty: bool,
        }

        impl<'de> Visitor<'de> for Changes {
            type Value = ParamChanges;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    "an object naming each parameter to change, with a string, a boolean, an \
                     integer or null",
                )
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut changes = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    let name = ParamName::new(&key).map_err(A::Error::custom)?;
                    let value = match map.next_value::<Value>()? {
                        // spec: PRM#parameter-storage
                        // An empty string unsets the parameter, as null does.
                        Value::Null => None,
                        Value::String(text) if text.is_empty() => None,
                        value => Some(SuppliedValue::from_json(&value).ok_or_else(|| {
                            A::Error::custom(format!(
                                "parameter '{key}' must be a string, a boolean, an integer, or \
                                 null to unset it"
                            ))
                        })?),
                    };
                    if changes.insert(name, value).is_some() {
                        return Err(A::Error::custom(format!(
                            "parameter '{key}' is named more than once"
                        )));
                    }
                }
                if changes.is_empty() && !self.allow_empty {
                    return Err(A::Error::custom("params must name at least one parameter"));
                }
                Ok(ParamChanges(changes))
            }
        }

        deserializer.deserialize_map(Changes { allow_empty })
    }
}

#[derive(Deserialize)]
pub(crate) struct SetParamsParams {
    pub app: AppName,
    pub params: ParamChanges,
}

/// A parameter whose stored value a change moves.
pub(crate) struct ParamEdit {
    pub name: ParamName,
    pub previous: Option<String>,
    /// `None` when the change unsets the parameter.
    pub new_value: Option<String>,
}

/// An edit once its value is stored, with where each of its two values was
/// held.
pub(crate) struct StoredEdit {
    edit: ParamEdit,
    is_secret: bool,
    previous_is_secret: bool,
}

impl StoredEdit {
    pub(crate) fn record(&self) -> generations::ParamChange<'_> {
        generations::ParamChange {
            name: &self.edit.name,
            previous: self.edit.previous.as_deref(),
            new_value: self.edit.new_value.as_deref(),
            is_secret: self.is_secret,
            previous_is_secret: self.previous_is_secret,
        }
    }

    // spec: SEC#generation-history
    // spec: SEC#redaction
    /// The entry an event carries for this edit: neither value if either
    /// was, or is, held in secret storage, or holds one of the app's
    /// `sensitive` values after the change, since the entry carries one
    /// redaction flag for both. With no `sensitive` values to match against,
    /// neither value is carried.
    pub(crate) fn event_entry(
        &self,
        sensitive: Option<&crate::runtime::redact::SensitiveValues>,
    ) -> ParamChangeEntry {
        let holds_sensitive = sensitive.is_none_or(|sensitive| {
            [&self.edit.previous, &self.edit.new_value]
                .into_iter()
                .flatten()
                .any(|v| sensitive.found_in(v))
        });
        if self.is_secret || self.previous_is_secret || holds_sensitive {
            ParamChangeEntry::redacted(self.edit.name.clone())
        } else {
            ParamChangeEntry::new(
                self.edit.name.clone(),
                self.edit.previous.clone(),
                self.edit.new_value.clone(),
            )
        }
    }
}

/// Store each edit's value, in the caller's transaction, and read whether the
/// value it replaces was held in secret storage before the write moves it.
///
/// `is_secret` is what the declarations in force say of each parameter. Where
/// they are `provisional`, a value already stored stays in the storage it is
/// in.
// spec: SEC#generation-history
// spec: GEN#generation-numbers
pub(crate) fn store_edits(
    db: &crate::runtime::db::Db,
    cipher: &crate::runtime::secrets::Cipher,
    app: &AppName,
    edits: Vec<ParamEdit>,
    is_secret: impl Fn(&ParamName) -> bool,
    provisional: bool,
) -> rusqlite::Result<Vec<StoredEdit>> {
    edits
        .into_iter()
        .map(|edit| {
            let previous_is_secret =
                crate::runtime::apps::secret_params::is_stored_secret(db, app, &edit.name)?;
            // spec: PARAM#provisional-declarations
            let is_secret = if provisional && edit.previous.is_some() {
                previous_is_secret
            } else {
                is_secret(&edit.name)
            };
            crate::runtime::apps::store_param_value(
                db,
                cipher,
                app,
                &edit.name,
                edit.new_value.as_deref(),
                is_secret,
            )?;
            Ok(StoredEdit {
                edit,
                is_secret,
                previous_is_secret,
            })
        })
        .collect()
}

pub(crate) fn load_current_values(
    state: &OiState,
    app: &AppName,
) -> Result<BTreeMap<String, String>, OiError> {
    let app_owned = app.clone();
    let cipher = Arc::clone(&state.cipher);
    state
        .db
        .call(move |db| crate::runtime::apps::load_all_params_for_app(db, &cipher, &app_owned))
        .map_err(|e| OiError::internal(format!("db error: {e}")))
}

// spec: SEC#matching
/// The sensitive values of `app` as they stand: the stored values of the
/// parameters its running definition marks secret, and the values that
/// definition derived. Read from storage rather than from the running
/// definition, which holds the values it was evaluated with and not values
/// stored since by a change it could not take.
pub(crate) fn current_sensitive(
    state: &OiState,
    app: &AppName,
) -> Result<crate::runtime::redact::SensitiveValues, OiError> {
    let Some(def) = state
        .registry
        .read()
        .get(app.as_str())
        .map(|e| e.app.def.load_full())
    else {
        return Ok(Default::default());
    };
    let stored = load_current_values(state, app)?;
    let (app, cipher) = (app.clone(), Arc::clone(&state.cipher));
    state
        .db
        .call(move |db| crate::runtime::apps::sensitive_values(db, &cipher, &app, &def, &stored))
        .map_err(|e| OiError::internal(format!("cannot read the app's sensitive values: {e}")))
}

// spec: SEC#matching
/// The sensitive values of `app` to report a change it has committed against,
/// or none when they cannot be read, so that the change's event still goes
/// out, carrying no value.
pub(crate) fn sensitive_after_change(
    state: &OiState,
    app: &AppName,
) -> Option<crate::runtime::redact::SensitiveValues> {
    current_sensitive(state, app)
        .inspect_err(|e| {
            tracing::error!(
                app = %app,
                "cannot read the app's sensitive values; its change is announced with every value withheld: {}",
                e.message
            );
        })
        .ok()
}

/// Whether the app declares `name` secret, or `None` where what it declares
/// is unknown: it is no longer registered, or a record it needs could not be
/// read, when a parameter it does not declare and one it declares secret
/// cannot be told apart.
// spec: APPS#unreadable-records
// spec: SEC#storage
fn param_is_secret(state: &OiState, app: &AppName, name: &ParamName) -> Option<bool> {
    let registry = state.registry.read();
    let entry = registry.get(app.as_str())?;
    if entry.declarations_unknown().is_some() {
        return None;
    }
    Some(
        entry
            .app
            .def
            .load()
            .params
            .get(name)
            .is_some_and(|d| d.is_secret()),
    )
}

/// The refusal of a change to an app whose declarations are unknown.
// spec: PRM#parameter-changes
// spec: APPS#unreadable-records
fn declarations_unknown(app: &AppName, why: impl std::fmt::Display) -> OiError {
    OiError::internal(format!(
        "the parameters of '{app}' cannot be changed while what it declares is unknown: {why}"
    ))
}

// spec: OPS#changes-to-an-app
/// Hold `app` for a parameter or definition change, or refuse the change.
///
/// Changes to an app apply one at a time. An operation running or queued for
/// the app does not refuse a change: it goes on against its own generation.
pub(crate) fn hold_for_change(state: &OiState, app: &AppName) -> Result<AppHold, OiError> {
    AppHold::take(&state.scheduler, app)
        .map_err(|blocker| super::apps::app_blocked(app.as_str(), "change", &blocker))
}

fn reload_and_persist_apperror(
    state: &OiState,
    app: &AppName,
    new_generation: generations::Generation,
) -> Result<(), OiError> {
    use crate::oi::handler::apps::{extract_persist_fields, persist_app_fields};

    reevaluate_current(state, app)?;
    {
        let mut reg = state.registry.write();
        if let Some(entry) = reg.get_mut(app.as_str()) {
            entry.current_generation = new_generation;
        }
    }
    {
        let reg = state.registry.read();
        let entry = reg.get(app.as_str()).expect("confirmed registered");
        let (app_name, generation_n, installed, uninstalling) = extract_persist_fields(entry);
        state
            .db
            .call(move |db| {
                persist_app_fields(db, &app_name, generation_n, installed, uninstalling)
            })
            .map_err(|e| OiError::internal(format!("db persist: {e}")))?;
    }
    Ok(())
}

/// Evaluate the app's definition again with its stored values, and bring its
/// faults and forwards in line with the outcome.
pub(crate) fn reevaluate_current(state: &OiState, app: &AppName) -> Result<(), OiError> {
    use crate::oi::handler::apps::sync_fault_state;

    let app_owned = app.clone();
    let cipher = Arc::clone(&state.cipher);
    let loaded_params = state
        .db
        .call(move |db| crate::runtime::apps::load_all_params_for_app(db, &cipher, &app_owned))
        .map_err(|e| OiError::internal(format!("db error: {e}")))?;
    // The outcome needs no gating here: this re-evaluates the app's existing
    // definition and derives nothing from the result but the fault state
    // synced below, which is filed on either outcome.
    let _ = crate::runtime::apps::reload(
        &state.registry,
        &state.db,
        &state.cipher,
        app,
        &loaded_params,
        &state.script_limits,
    );
    {
        let reg = state.registry.read();
        if let Some(entry) = reg.get(app.as_str()) {
            sync_fault_state(&state.db, entry);
        }
    }
    // spec: FWD#forward-lifetime
    // The re-evaluation may have dropped a service or port a forward reaches.
    crate::oi::forwards::end_undeclared_forwards(state, app.as_str());
    Ok(())
}

/// The last evaluation of the app's definition that succeeded, as the bundle
/// and values it came from, which validation falls back to when the proposed
/// values fail to evaluate.
pub(crate) type LastGood = (Arc<seedling_bundle::Bundle>, BTreeMap<String, String>);

/// What validating `proposed` rejects, given `evaluated`, the evaluation of
/// the proposed definition with them.
///
/// Where that evaluation fails, the kinds and validators are those of
/// `last_good`, where there is one, or else the provisional declarations of
/// an evaluation that awaits a parameter. Unless the app is not installed, a
/// required parameter left with no value, and one the evaluation awaits, are
/// rejected too.
// spec: PRM#validation
pub(crate) fn rejections_of(
    state: &OiState,
    app: &AppName,
    evaluated: (&crate::defs::app::App, &crate::runtime::apps::Validation),
    proposed: &BTreeMap<String, SuppliedValue>,
    last_good: Option<LastGood>,
    seed: &crate::runtime::seeds::AppSeed,
    not_installed: bool,
) -> Result<Vec<crate::runtime::apps::Rejection>, OiError> {
    let (proposed_app, validation) = evaluated;
    let awaited = validation
        .failure
        .as_ref()
        .and_then(|e| e.awaited())
        .cloned();
    let (declared, mut rejections) = match (&validation.failure, last_good) {
        (None, _) => (
            proposed_app.def.load().params.clone(),
            validation.rejections.clone(),
        ),
        (Some(_), Some((bundle, values))) => {
            // spec: PGDA#allocation
            // A fallback validates and is adopted by nothing, so its
            // proposals are discarded with it.
            let (last_app, fallback) = crate::runtime::apps::evaluate_validated(
                app,
                &bundle,
                &values,
                proposed,
                seed,
                super::apps::allocations(state, app)?,
                &state.script_limits,
            );
            if fallback.failure.is_some() {
                (BTreeMap::new(), Vec::new())
            } else {
                (last_app.def.load().params.clone(), fallback.rejections)
            }
        }
        // spec: PARAM#provisional-declarations
        (Some(_), None) if awaited.is_some() => (
            proposed_app.def.load().params.clone(),
            validation.rejections.clone(),
        ),
        // With no evaluation that succeeds there is nothing to check; the
        // failure surfaces as `script_error`, as it would without validation.
        (Some(_), None) => (BTreeMap::new(), Vec::new()),
    };
    // spec: PRM#validation
    if !not_installed {
        let has_value = |name: &str| proposed.get(name).is_some_and(|v| !v.is_empty());
        rejections.extend(crate::runtime::apps::unvalued_required(
            &declared, has_value,
        ));
        if let Some(param) = awaited
            && !rejections.iter().any(|r| r.name == param.as_str())
        {
            rejections.push(crate::runtime::apps::Rejection {
                name: param.as_str().to_owned(),
                reason: crate::runtime::apps::REQUIRED_REASON.to_owned(),
                runaway: false,
            });
        }
    }
    rejections.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rejections)
}

/// Validate the values a parameter change would leave the app with, before
/// anything is persisted, giving what the evaluation with them proposed of
/// the app's allocations for the change's commit to record.
// spec: PRM#validation
// spec: PGDA#allocation
fn validate_proposed(
    state: &OiState,
    app: &AppName,
    proposed: &BTreeMap<String, SuppliedValue>,
) -> Result<crate::runtime::allocations::Recording, OiError> {
    let (bundle, seed, last_good, not_installed) = {
        let reg = state.registry.read();
        let entry = reg.get(app.as_str()).expect("confirmed registered");
        (
            Arc::clone(&entry.bundle),
            entry.seed.clone(),
            // spec: PARAM#provisional-declarations
            (!entry.provisional).then(|| {
                (
                    Arc::clone(&entry.app.bundle),
                    entry.app.stored.lock().clone(),
                )
            }),
            *entry.phase.lock() == crate::runtime::apps::AppPhase::NotInstalled,
        )
    };
    let values = crate::runtime::apps::canonical_values(proposed);
    let (proposed_app, validation) = crate::runtime::apps::evaluate_validated(
        app,
        &bundle,
        &values,
        proposed,
        &seed,
        super::apps::allocations(state, app)?,
        &state.script_limits,
    );
    let rejections = rejections_of(
        state,
        app,
        (&proposed_app, &validation),
        proposed,
        last_good,
        &seed,
        not_installed,
    )?;
    if rejections.is_empty() {
        Ok(crate::runtime::allocations::Recording::of(
            &proposed_app,
            validation.failure.is_none(),
        ))
    } else {
        Err(super::apps::validation_error(&rejections))
    }
}

// spec: PRM#parameter-changes
// spec: PRM#parameter-storage
pub(crate) fn set_params(
    state: &Arc<OiState>,
    params: SetParamsParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let app = &params.app;

    {
        let reg = state.registry.read();
        let Some(entry) = reg.get(app.as_str()) else {
            return Err(OiError::not_found(format!("app not found: {app}")));
        };
        // spec: PRM#parameter-changes
        // spec: APPS#unreadable-records
        // Which parameters the app declares, and which of them are secret,
        // are unknown: a value stored under them would be validated against
        // nothing and could land in the wrong storage.
        if let Some(why) = entry.declarations_unknown() {
            return Err(declarations_unknown(app, why));
        }
    }

    let _hold = hold_for_change(state, app)?;

    let current = load_current_values(state, app)?;
    let edits = params.params.edits(&current);

    let previous_generation = {
        let reg = state.registry.read();
        reg.get(app.as_str())
            .map(|e| e.current_generation)
            .unwrap_or(0)
    };
    if edits.is_empty() {
        return Ok(json!({ "generation": previous_generation }));
    }

    let recording = validate_proposed(state, app, &params.params.proposed(&current))?;

    // spec: APPS#unreadable-records
    // Refused above, and again here: nothing may be stored under
    // declarations that went unknown while the change was validated.
    let secret: BTreeMap<ParamName, bool> = edits
        .iter()
        .map(|e| {
            let is_secret = param_is_secret(state, app, &e.name).ok_or_else(|| {
                declarations_unknown(
                    app,
                    "the app is no longer registered, or a record it needs could not be read",
                )
            })?;
            Ok((e.name.clone(), is_secret))
        })
        .collect::<Result<_, OiError>>()?;
    let provisional = state
        .registry
        .read()
        .get(app.as_str())
        .is_some_and(|e| e.provisional);
    let app_owned = app.clone();
    let cipher = Arc::clone(&state.cipher);

    // spec: PGDA#mappings
    let changes = state.driver.postgres_tuner.hold_changes();
    if let Some(declared) = &recording.postgres.declarations {
        super::postgres::databases::admit_declarations(state, app, declared)?;
    }
    let (generation, stored) = state
        .db
        .call(
            move |db| -> Result<_, crate::runtime::allocations::RecordError> {
                // spec: GEN#generation-numbers — the stored values commit with their bump.
                let tx = db.conn.unchecked_transaction()?;
                let stored = store_edits(
                    db,
                    &cipher,
                    &app_owned,
                    edits,
                    |name| secret[name],
                    provisional,
                )?;
                let generation = {
                    let records: Vec<_> = stored.iter().map(StoredEdit::record).collect();
                    generations::bump_param_change(db, &app_owned, &records, &cipher)?
                };
                // spec: PGDA#allocation
                // spec: PGDA#declarations
                recording.record(db, &cipher, &app_owned)?;
                tx.commit()?;
                Ok((generation, stored))
            },
        )
        .map_err(|e| super::apps::commit_error("db error", e))?;
    drop(changes);

    reload_and_persist_apperror(state, app, generation)?;

    // spec: IMG#pin-reconciliation
    super::images::reconcile_pins_post_update(state, app);

    // spec: PRM#parameter-changes
    // spec: SEC#matching
    let sensitive = sensitive_after_change(state, app);
    ctx.events.params_changed(
        app,
        stored
            .iter()
            .map(|e| e.event_entry(sensitive.as_ref()))
            .collect(),
        generation,
        previous_generation,
    );

    tracing::info!(app = %app, params = stored.len(), generation, "set_params");
    Ok(json!({ "generation": generation }))
}

#[cfg(test)]
mod tests;
