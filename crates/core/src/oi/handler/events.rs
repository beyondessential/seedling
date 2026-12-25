use std::collections::HashMap;

use seedling_protocol::{
    error::OiError,
    event_history::{EventFilters, EventsPage, EventsQuery},
};
use serde_json::Value;

use super::HandlerResult;
use crate::{
    oi::{redaction::mask_response, state::OiState},
    runtime::event_history::{self, Filter, GAP, SCAN_BATCH},
};

const DEFAULT_LIMIT: i64 = 100;
const MAX_LIMIT: i64 = 500;

/// Whether one of the string values in `value`, at any depth, holds `text`,
/// which is in lower case.
// spec: EVT#event-history
fn contains(value: &Value, text: &str) -> bool {
    match value {
        Value::String(s) => s.to_lowercase().contains(text),
        Value::Array(items) => items.iter().any(|v| contains(v, text)),
        Value::Object(members) => members.values().any(|v| contains(v, text)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

// spec: EVT#event-history
pub(crate) fn list(state: &OiState, query: EventsQuery) -> HandlerResult {
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
    let filter = Filter {
        from: query.from.map(|t| t.as_microsecond()),
        to: query.to.map(|t| t.as_microsecond()),
        types: query.types,
        app: query.app,
        actor: query.actor.map(|a| (a.kind, a.id)),
    };
    let text = query
        .text
        .map(|t| t.to_lowercase())
        .filter(|t| !t.is_empty());

    let mut sensitive = HashMap::new();
    let mut events: Vec<Value> = Vec::new();
    let mut before = query.before;
    // How many rows are read for each the page needs, where text is matched.
    let mut per_event = 1;
    // One more than was asked for, to tell whether there are more.
    while events.len() <= limit {
        // Text is matched here, against the masked event, so how many of the
        // rows read will meet it is not known while reading them: ask for what
        // the page still needs, and read further ahead as the text proves rare,
        // rather than reading a whole batch for a page of common words.
        let needed = limit + 1 - events.len();
        let want = match &text {
            Some(_) => needed.saturating_mul(per_event).min(SCAN_BATCH),
            None => needed,
        };
        per_event = (per_event * 20).min(SCAN_BATCH);
        let step = {
            let filter = filter.clone();
            state
                .db
                .call(move |db| event_history::scan(db, &filter, before, SCAN_BATCH, want))
                .map_err(|e| OiError::internal(format!("cannot read the event history: {e}")))?
        };
        for (event_id, event) in step.events {
            // One event that cannot be served is left out, rather than taking
            // the rest of the history with it.
            let Ok(mut event) = serde_json::from_str::<Value>(&event).inspect_err(|e| {
                tracing::error!(event_id, "an event in the history is unreadable: {e}");
            }) else {
                continue;
            };
            // spec: EVT#event-history
            if let Err(e) = mask_response(state, &mut sensitive, &mut event) {
                tracing::warn!(event_id, "an event is withheld: {}", e.message);
                continue;
            }
            let met = text
                .as_ref()
                .is_none_or(|text| event["type"] == GAP || contains(&event, text));
            if met {
                events.push(event);
            }
        }
        match step.next {
            Some(next) => before = Some(next),
            None => break,
        }
    }
    let more = events.len() > limit;
    events.truncate(limit);
    serde_json::to_value(EventsPage { events, more })
        .map_err(|e| OiError::internal(format!("cannot encode the events: {e}")))
}

// spec: EVT#event-filters
pub(crate) fn filters(state: &OiState) -> HandlerResult {
    let filters = state
        .db
        .call(|db| {
            Ok::<_, rusqlite::Error>(EventFilters {
                apps: event_history::apps(db)?,
                actors: event_history::actors(db)?,
            })
        })
        .map_err(|e| OiError::internal(format!("cannot read the event history: {e}")))?;
    serde_json::to_value(filters)
        .map_err(|e| OiError::internal(format!("cannot encode the filters: {e}")))
}

#[cfg(test)]
mod tests;
