//! The log of the connections made to services over the mesh.

use std::io::{self, BufWriter, Write};

use clap::{Args, Subcommand};
use jiff::Timestamp;
use seedling_protocol::{
    client::OiClient,
    mesh::services::{
        ConnectionState, ConnectionsParams, ConnectionsResult, Direction, LoggedConnection,
    },
};

use super::shown;
use crate::{
    output::{UNDETERMINED, one_line, time},
    request,
};

/// The most entries that a server gives at once.
// spec: MSHM#listing-connections
const PAGE: i64 = 500;

#[derive(Subcommand)]
pub(crate) enum ConnectionsCommand {
    /// List connections, the latest first
    List {
        #[command(flatten)]
        which: Which,
        /// The most to list
        #[arg(long, default_value_t = 100)]
        limit: i64,
        /// Only those numbered below this, as a list that was cut short says
        #[arg(long, value_name = "ID")]
        before: Option<i64>,
    },
    /// Write every connection that is logged to standard output, as CSV
    Export {
        #[command(flatten)]
        which: Which,
    },
}

#[derive(Args)]
pub(crate) struct Which {
    /// Only with this node, by its mesh name or node ID
    #[arg(long)]
    node: Option<String>,
    /// Only to the service of this name
    #[arg(long)]
    service: Option<String>,
    /// Only those to this server's services, or from this server
    #[arg(long, value_parser = direction, value_name = "in or out")]
    direction: Option<Direction>,
    /// Only those that are open, closed, lost or refused
    #[arg(long, value_parser = state)]
    state: Option<ConnectionState>,
    /// Only those open at or after this time, like 2026-12-28T09:00:00Z
    #[arg(long, value_name = "TIME")]
    from: Option<Timestamp>,
    /// Only those that opened before this time
    #[arg(long, value_name = "TIME")]
    to: Option<Timestamp>,
}

impl From<Which> for ConnectionsParams {
    fn from(which: Which) -> Self {
        Self {
            limit: None,
            before: None,
            node: which.node,
            service: which.service,
            direction: which.direction,
            state: which.state,
            from: which.from,
            to: which.to,
        }
    }
}

fn direction(text: &str) -> Result<Direction, String> {
    match text {
        "in" => Ok(Direction::In),
        "out" => Ok(Direction::Out),
        _ => Err("give in or out".into()),
    }
}

fn state(text: &str) -> Result<ConnectionState, String> {
    use ConnectionState::{Closed, Lost, Open, Refused};
    [Open, Closed, Lost, Refused]
        .into_iter()
        .find(|state| state.as_str() == text)
        .ok_or_else(|| "give open, closed, lost or refused".into())
}

// spec: CLI#mesh
pub(super) async fn dispatch(client: &OiClient, command: ConnectionsCommand) -> Result<(), String> {
    match command {
        ConnectionsCommand::List {
            which,
            limit,
            before,
        } => {
            let params = ConnectionsParams {
                limit: Some(limit),
                before,
                ..which.into()
            };
            shown(list(&page(client, &params).await?, &mut io::stdout()))
        }
        ConnectionsCommand::Export { which } => {
            let mut out = BufWriter::new(io::stdout());
            let mut params = ConnectionsParams {
                limit: Some(PAGE),
                ..which.into()
            };
            shown(out.write_all(HEADING.as_bytes()))?;
            // spec: MSHM#connection-log-export
            loop {
                let ConnectionsResult { connections, more } = page(client, &params).await?;
                for entry in &connections {
                    shown(out.write_all(line(entry).as_bytes()))?;
                }
                match connections.last() {
                    Some(last) if more => params.before = Some(last.connection_id),
                    _ => break,
                }
            }
            shown(out.flush())
        }
    }
}

async fn page(client: &OiClient, params: &ConnectionsParams) -> Result<ConnectionsResult, String> {
    request(client, "/mesh/connections/list", params).await
}

/// The first line of an export.
// spec: MSHM#connection-log-export
const HEADING: &str = "connection_id,direction,node_id,mesh_name,description,service,port,\
                       protocol,state,reason,count,opened_at,closed_at,bytes_sent,\
                       bytes_received\r\n";

/// An entry as a line of an export.
// spec: MSHM#connection-log-export
fn line(entry: &LoggedConnection) -> String {
    fn or_nothing(value: Option<impl ToString>) -> String {
        value.map(|value| value.to_string()).unwrap_or_default()
    }
    let values = [
        entry.connection_id.to_string(),
        entry.direction.as_str().into(),
        entry.node_id.clone(),
        entry.mesh_name.clone(),
        entry
            .description
            .as_deref()
            .map(guarded)
            .unwrap_or_default(),
        entry.service.clone().unwrap_or_default(),
        entry.port.to_string(),
        entry.protocol.to_string(),
        entry.state.as_str().into(),
        or_nothing(entry.reason.map(|reason| reason.as_str())),
        entry.count.to_string(),
        entry.opened_at.to_string(),
        or_nothing(entry.closed_at),
        or_nothing(entry.bytes_sent),
        or_nothing(entry.bytes_received),
    ];
    let mut line = values.map(quoted).join(",");
    line.push_str("\r\n");
    line
}

/// A description that no spreadsheet runs as a formula.
fn guarded(text: &str) -> String {
    match text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        true => format!("'{text}"),
        false => text.to_owned(),
    }
}

/// A field as [RFC 4180](https://www.rfc-editor.org/rfc/rfc4180) has it.
fn quoted(value: String) -> String {
    match value.contains(['"', ',', '\r', '\n']) {
        true => format!("\"{}\"", value.replace('"', "\"\"")),
        false => value,
    }
}

// spec: MSHM#listing-connections
fn list(page: &ConnectionsResult, out: &mut impl Write) -> io::Result<()> {
    if page.connections.is_empty() {
        return writeln!(out, "No connections.");
    }
    for entry in &page.connections {
        let node = match &entry.description {
            Some(description) => format!("{description} ({})", entry.mesh_name),
            None => entry.mesh_name.clone(),
        };
        let way = match entry.direction {
            Direction::In => "from",
            Direction::Out => "to",
        };
        let service = entry.service.as_deref().unwrap_or("unknown service");
        writeln!(
            out,
            "{}  {}  {way} {}  {} {}/{}  {}",
            entry.connection_id,
            time(entry.opened_at),
            one_line(&node),
            one_line(service),
            entry.port,
            entry.protocol,
            ended(entry),
        )?;
        if entry.state != ConnectionState::Refused {
            let bytes = |count: Option<u64>| {
                count.map_or_else(|| UNDETERMINED.to_owned(), |count| count.to_string())
            };
            writeln!(
                out,
                "    {} bytes sent, {} received",
                bytes(entry.bytes_sent),
                bytes(entry.bytes_received)
            )?;
        }
    }
    if let (true, Some(last)) = (page.more, page.connections.last()) {
        writeln!(
            out,
            "There are more: list them with --before {}",
            last.connection_id
        )?;
    }
    Ok(())
}

/// What came of a connection.
fn ended(entry: &LoggedConnection) -> String {
    let at = entry
        .closed_at
        .map_or_else(String::new, |at| format!(" {}", time(at)));
    match entry.state {
        ConnectionState::Open => "open".into(),
        ConnectionState::Closed => format!("closed{at}"),
        ConnectionState::Lost => "lost when the mesh process stopped".into(),
        ConnectionState::Refused => {
            let why = entry.reason.map_or("no reason known", |reason| {
                use seedling_protocol::mesh::services::RefusedFor::*;
                match reason {
                    NotOffered => "no such service for that node",
                    TargetRefused => "the target refused it",
                    TargetUnreachable => "the target could not be reached",
                    NodeUnreachable => "the node could not be reached",
                    // Whichever server has the service is the one too old.
                    NotUnderstood => match entry.direction {
                        Direction::In => "this server's version does not know what was asked for",
                        Direction::Out => "its version does not know what was asked for",
                    },
                    GivenUp => "the client stopped waiting",
                }
            });
            match entry.count {
                0 | 1 => format!("refused, {why}"),
                count => format!("refused {count} times until{at}, {why}"),
            }
        }
    }
}

#[cfg(test)]
mod tests;
