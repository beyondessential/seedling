//! `/apps/checks`: the checks an app's pods report.

use std::collections::BTreeMap;

use jiff::Timestamp;
use seedling_protocol::error::{ErrorCode, OiError};
use serde_json::{Value, json};

use super::{AppParams, HandlerResult};
use crate::{
    oi::state::OiState,
    runtime::{
        apps::status,
        canopy::reported::sent_checks,
        desired::list_dynamic_resources_for_app,
        metadata::{
            callers::PodKey,
            check_reports::{Declaring, store},
        },
    },
};

fn internal(what: &str, e: impl std::fmt::Display) -> OiError {
    OiError::new(ErrorCode::Internal, format!("could not read {what}: {e}"))
}

// spec: APPS#reported-checks
/// The app's Canopy applications with the reported checks sent in each, and
/// the pods that report them.
pub(crate) fn reported_checks(state: &OiState, params: AppParams) -> HandlerResult {
    let app = params.app;
    let active = status::active_operation(&state.scheduler);
    let (mut declaring, applications) = {
        let registry = state.registry.read();
        let Some(entry) = registry.get(app.as_str()) else {
            return Err(OiError::new(
                ErrorCode::NotFound,
                format!("app '{app}' is not registered"),
            ));
        };
        let applications = status::applications_of(entry, active.as_ref(), &state.db)
            .map_err(|e| internal("the app's Canopy applications", e))?;
        (Declaring::held(entry, &state.shells), applications)
    };

    let now = Timestamp::now();
    let (declaring, held) = state
        .db
        .call({
            let app = app.clone();
            move |db| -> rusqlite::Result<_> {
                for record in list_dynamic_resources_for_app(db, &app)? {
                    declaring.record(&record);
                }
                Ok((declaring, store::list_all(db, Some(app.as_str()))?))
            }
        })
        .map_err(|e| internal("the reported checks", e))?;
    let sent = applications
        .as_ref()
        .map(|standing| sent_checks(std::slice::from_ref(&standing.applications), &held, now))
        .unwrap_or_default();

    let applications: Vec<Value> = applications
        .map(|standing| {
            standing
                .statuses
                .iter()
                .map(|(application_type, application_status)| {
                    let checks: Vec<Value> = sent
                        .iter()
                        .filter(|s| &s.application_type == application_type)
                        .map(|s| {
                            // The check as Canopy is sent it, with who reported it.
                            let mut check = serde_json::to_value(
                                s.check.to_health_check(s.accepted_at, s.expired),
                            )
                            .expect("a health check is JSON");
                            if check.get("detail").is_none() {
                                check["detail"] = json!({});
                            }
                            check["source"] = json!(s.source);
                            check["pod"] =
                                json!({ "type": s.pod.kind.type_name(), "name": s.pod.name });
                            check["reported_at"] = json!(s.accepted_at.to_string());
                            check["expired"] = json!(s.expired);
                            check
                        })
                        .collect();
                    json!({
                        "type": application_type,
                        "key": standing.applications.key(application_type),
                        "status": application_status.name(),
                        "checks": checks,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let mut reporters: BTreeMap<PodKey_, Value> = BTreeMap::new();
    for id in declaring.named() {
        let key = (
            id.kind.type_name().to_owned(),
            id.name.as_str().to_owned(),
            false,
        );
        reporters.insert(
            key,
            json!({
                "type": id.kind.type_name(),
                "name": id.name.as_str(),
                "anonymous": false,
                "declared": true,
                "reported_at": null,
                "expires_at": null,
            }),
        );
    }
    for (_, report) in &held {
        let PodKey {
            kind,
            name,
            anonymous,
        } = &report.pod;
        reporters.insert(
            (kind.type_name().to_owned(), name.clone(), *anonymous),
            json!({
                "type": kind.type_name(),
                "name": name,
                "anonymous": anonymous,
                // spec: APPS#reported-checks
                "declared": declaring.declares(&report.pod),
                "reported_at": report.accepted_at.to_string(),
                "expires_at": report.expires_at().to_string(),
            }),
        );
    }

    Ok(json!({
        "applications": applications,
        "reporters": reporters.into_values().collect::<Vec<_>>(),
    }))
}

type PodKey_ = (String, String, bool);
