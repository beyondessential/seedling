//! The events a server has published, read back from its event history.

use std::io::{self, Write};

use clap::{Args, Subcommand};
use jiff::Timestamp;
use seedling_protocol::{
    client::OiClient,
    event_history::{ActorRef, EventFilters, EventsPage, EventsQuery},
};
use serde_json::{Map, Value, json};

use super::{output::one_line, range, request};

#[derive(Subcommand)]
pub(super) enum EventsCommand {
    /// Show past events, most recent first
    List(ListArgs),
    /// Show the apps and actors past events can be narrowed by
    Filters,
}

#[derive(Args, Default)]
pub(super) struct ListArgs {
    /// The most events to show (default 100, max 500)
    #[arg(short = 'n', long)]
    limit: Option<i64>,
    /// Only events this recent, as a duration such as `90m` or `7d`
    #[arg(long, conflicts_with_all = ["from", "to"])]
    since: Option<String>,
    /// Only events at or after this RFC 3339 timestamp
    #[arg(long)]
    from: Option<String>,
    /// Only events before this RFC 3339 timestamp
    #[arg(long, requires = "from")]
    to: Option<String>,
    /// Only events of this type; repeatable
    #[arg(long = "type", value_name = "TYPE")]
    types: Vec<String>,
    /// Only events of this app
    #[arg(long)]
    app: Option<String>,
    /// Only events this actor caused, as `events filters` gives it
    #[arg(long, value_name = "KIND:ID")]
    actor: Option<String>,
    /// Only events that contain this text, whatever its case
    #[arg(long)]
    text: Option<String>,
}

pub(super) async fn dispatch(client: &OiClient, command: EventsCommand) -> Result<(), String> {
    match command {
        EventsCommand::List(args) => {
            let query = build_query(&args, Timestamp::now())?;
            let page: EventsPage = request(client, "/events/list", json!(query)).await?;
            render(&page, &mut io::stdout())
        }
        EventsCommand::Filters => {
            let filters: EventFilters = request(client, "/events/filters", json!({})).await?;
            render_filters(&filters, &mut io::stdout())
        }
    }
    .map_err(|e| e.to_string())
}

// spec: CLI#event-history
fn build_query(args: &ListArgs, now: Timestamp) -> Result<EventsQuery, String> {
    let range = range::range(
        args.since.as_deref(),
        args.from.as_deref(),
        args.to.as_deref(),
        now,
    )?;
    let actor = args
        .actor
        .as_deref()
        .map(|actor| {
            let (kind, id) = actor
                .split_once(':')
                .ok_or_else(|| format!("{actor:?} is not an actor as kind:id"))?;
            Ok::<_, String>(ActorRef {
                kind: kind.to_owned(),
                id: id.to_owned(),
            })
        })
        .transpose()?;
    Ok(EventsQuery {
        limit: args.limit,
        before: None,
        from: range.map(|(from, _)| from),
        to: range.and_then(|(_, to)| to),
        types: (!args.types.is_empty()).then(|| args.types.clone()),
        app: args.app.clone(),
        actor,
        text: args.text.clone(),
    })
}

/// A member's value on one line, with nothing in it a terminal would act on.
fn shown(value: &Value) -> String {
    match value {
        Value::String(s) => one_line(s),
        value => one_line(&value.to_string()),
    }
}

/// Who caused an event, by what tells a person who it was.
fn actor(actor: &Map<String, Value>) -> String {
    let text = |member: &str| actor.get(member).filter(|v| !v.is_null()).map(shown);
    match (text("display").or_else(|| text("id")), text("kind")) {
        (Some(who), Some(kind)) => format!("{who} ({kind})"),
        (Some(who), None) => who,
        (None, Some(kind)) => kind,
        (None, None) => "unknown".to_owned(),
    }
}

// spec: CLI#event-history
fn render(page: &EventsPage, out: &mut impl Write) -> io::Result<()> {
    if page.events.is_empty() {
        return writeln!(out, "No events.");
    }
    for event in &page.events {
        let Some(members) = event.as_object() else {
            writeln!(out, "{event}")?;
            continue;
        };
        let head = |member: &str| members.get(member).map_or_else(|| "?".to_owned(), shown);
        write!(out, "{}  {}", head("timestamp"), head("type"))?;
        if let Some(app) = members.get("app") {
            write!(out, "  app {}", shown(app))?;
        }
        match members.get("actor") {
            Some(Value::Object(who)) => writeln!(out, "  by {}", actor(who))?,
            _ => writeln!(out)?,
        }
        for (member, value) in members {
            if !["timestamp", "type", "app", "actor", "event_id"].contains(&member.as_str()) {
                writeln!(out, "    {member}: {}", shown(value))?;
            }
        }
    }
    if page.more {
        writeln!(
            out,
            "\nThere are older events than these {}. Narrow the search, or raise --limit.",
            page.events.len()
        )?;
    }
    Ok(())
}

// spec: CLI#event-history
fn render_filters(filters: &EventFilters, out: &mut impl Write) -> io::Result<()> {
    writeln!(out, "Apps:")?;
    if filters.apps.is_empty() {
        writeln!(out, "  none")?;
    }
    for app in &filters.apps {
        writeln!(out, "  {app}")?;
    }
    writeln!(out, "\nActors:")?;
    if filters.actors.is_empty() {
        writeln!(out, "  none")?;
    }
    for actor in &filters.actors {
        write!(out, "  {}:{}", actor.kind, actor.id)?;
        match &actor.display {
            Some(display) => writeln!(out, "  {}", one_line(display))?,
            None => writeln!(out)?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
