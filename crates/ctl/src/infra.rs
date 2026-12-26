//! What runs beneath the apps on a server's host.

use std::io::{self, Write};

use clap::Subcommand;
use seedling_protocol::{
    client::OiClient,
    infra::{Component, InfraStatus, Instance},
};
use serde_json::json;

use super::{logs::one_line, request};

#[derive(Subcommand)]
pub(super) enum InfraCommand {
    /// Show each infrastructure component, and what runs of it
    Status,
    /// Stream an infrastructure component's logs
    Logs {
        /// The component: proxy, resolver, nat64, daemon, web or mesh
        component: String,
        #[arg(short, long)]
        follow: bool,
        #[arg(short = 'n', long = "lines", default_value = "10")]
        tail: u64,
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn dispatch(client: &OiClient, command: InfraCommand) -> Result<(), String> {
    match command {
        InfraCommand::Status => {
            let status: InfraStatus = request(client, "/infra/status", json!({})).await?;
            render(&status, &mut io::stdout()).map_err(|e| e.to_string())
        }
        // spec: LOG#log-stream-request
        InfraCommand::Logs {
            component,
            follow,
            tail,
            json,
        } => {
            let params = json!({
                "infra": component,
                "follow": follow,
                "tail": tail,
            });
            super::logs::stream_logs(client, params, json, follow).await;
            Ok(())
        }
    }
}

const UNDETERMINED: &str = "undetermined";

// spec: CLI#infrastructure-status
fn render(status: &InfraStatus, out: &mut impl Write) -> io::Result<()> {
    for (name, component) in [
        ("proxy", &status.proxy),
        ("resolver", &status.resolver),
        ("nat64", &status.nat64),
        ("daemon", &status.daemon),
        ("web", &status.web),
        ("mesh", &status.mesh),
    ] {
        render_component(name, component, out)?;
    }
    Ok(())
}

fn render_component(name: &str, component: &Component, out: &mut impl Write) -> io::Result<()> {
    write!(
        out,
        "{name:8}  {:12}  {} {}",
        component.state.map_or(UNDETERMINED, |s| s.as_str()),
        one_line(&component.software),
        component
            .version
            .as_deref()
            .map_or_else(|| UNDETERMINED.to_owned(), one_line)
    )?;
    match &component.image {
        Some(image) => writeln!(out, "  {}", one_line(image))?,
        None => writeln!(out)?,
    }
    let Some(instances) = &component.instances else {
        return writeln!(out, "    instances {UNDETERMINED}");
    };
    for instance in instances {
        render_instance(component, instance, out)?;
        if name == "mesh" {
            render_libraries(instance, out)?;
        }
    }
    Ok(())
}

fn render_instance(
    component: &Component,
    instance: &Instance,
    out: &mut impl Write,
) -> io::Result<()> {
    write!(
        out,
        "    {}  version {}  {}  started {}",
        instance
            .name
            .as_deref()
            .map_or_else(|| "instance".to_owned(), one_line),
        instance
            .version
            .as_deref()
            .map_or_else(|| UNDETERMINED.to_owned(), one_line),
        match instance.serving {
            Some(true) => "serving",
            Some(false) => "not serving",
            None => "serving undetermined",
        },
        instance.started_at.map_or_else(
            || UNDETERMINED.to_owned(),
            |t| t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
        ),
    )?;
    // Seedling's own programs run from no image.
    if component.image.is_some() {
        write!(
            out,
            "  image {}",
            instance
                .image
                .as_deref()
                .map_or_else(|| UNDETERMINED.to_owned(), one_line)
        )?;
    }
    writeln!(out)
}

/// The libraries of the mesh process that have been updated beneath it.
// spec: CLI#infrastructure-status
fn render_libraries(instance: &Instance, out: &mut impl Write) -> io::Result<()> {
    match instance.replaced_libraries.as_deref() {
        None => writeln!(
            out,
            "        libraries updated since it started: {UNDETERMINED}"
        ),
        Some([]) => Ok(()),
        Some(libraries) => writeln!(
            out,
            "        libraries updated since it started: {}",
            one_line(&libraries.join(", "))
        ),
    }
}

#[cfg(test)]
mod tests;
