//! Postgres clusters: the PostgreSQL servers the host runs for apps' databases.

use clap::Subcommand;
use seedling_protocol::{client::OiClient, names::PostgresClusterName};
use serde::Serialize;
use serde_json::{Value, json};

use super::print_result;

#[derive(Subcommand)]
pub(super) enum PostgresCommand {
    /// Postgres clusters
    Clusters {
        #[command(subcommand)]
        command: ClustersCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum ClustersCommand {
    /// List the host's clusters
    List,
    /// Create a cluster
    Create {
        name: PostgresClusterName,
        /// The base image: an image of PostgreSQL 18 or later
        #[arg(long)]
        base_image: Option<String>,
        /// The major version, which the base image must run
        #[arg(long)]
        major: Option<u32>,
        /// The cluster's part of the host's resources against other clusters (default 1)
        #[arg(long)]
        budget_weight: Option<f64>,
        /// The cluster's app priority: high, normal or low (default high)
        #[arg(long)]
        priority: Option<String>,
    },
    /// Change a cluster's budget weight or app priority
    Update {
        name: PostgresClusterName,
        #[arg(long)]
        budget_weight: Option<f64>,
        #[arg(long)]
        priority: Option<String>,
    },
    /// Restart a cluster
    Restart {
        name: PostgresClusterName,
        /// Restart; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
    /// Show a cluster's logs
    Logs {
        name: PostgresClusterName,
        /// Follow log output
        #[arg(short, long)]
        follow: bool,
        /// Number of historical lines
        #[arg(short = 'n', long = "lines", default_value = "10")]
        tail: u64,
        /// Print raw JSON instead of text
        #[arg(long)]
        json: bool,
    },
    /// Delete a cluster, holding its data
    Delete {
        name: PostgresClusterName,
        /// Delete; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
}

// spec: UI#postgres
const RESTART_NOTICE: &str =
    "Every app with a database on the cluster loses its connections while it restarts.";
// spec: UI#postgres
const DELETE_NOTICE: &str =
    "The cluster stops, and its data is held, awaiting the operator's confirmation.";

fn refuse(notice: &str, doing: &str) -> ! {
    eprintln!("{notice} Run again with --yes to {doing}.");
    std::process::exit(1);
}

/// Set `params[key]` to `value`, leaving it absent where `value` is `None`.
fn set(params: &mut Value, key: &str, value: Option<impl Serialize>) {
    if let Some(value) = value {
        params[key] = json!(value);
    }
}

// spec: CLI#postgres
pub(super) async fn dispatch(client: &OiClient, cmd: PostgresCommand) {
    let PostgresCommand::Clusters { command } = cmd;
    match command {
        ClustersCommand::List => {
            print_result(client.request("/postgres/clusters/list", json!({})).await);
        }
        ClustersCommand::Create {
            name,
            base_image,
            major,
            budget_weight,
            priority,
        } => {
            let mut params = json!({ "name": name });
            set(&mut params, "base_image", base_image);
            set(&mut params, "major", major);
            set(&mut params, "budget_weight", budget_weight);
            set(&mut params, "priority", priority);
            print_result(client.request("/postgres/clusters/create", params).await);
        }
        ClustersCommand::Update {
            name,
            budget_weight,
            priority,
        } => {
            let mut params = json!({ "name": name });
            set(&mut params, "budget_weight", budget_weight);
            set(&mut params, "priority", priority);
            print_result(client.request("/postgres/clusters/update", params).await);
        }
        ClustersCommand::Restart { name, yes } => {
            if !yes {
                refuse(RESTART_NOTICE, "restart the cluster");
            }
            print_result(
                client
                    .request("/postgres/clusters/restart", json!({ "name": name }))
                    .await,
            );
        }
        // spec: LOG#log-stream-request
        ClustersCommand::Logs {
            name,
            follow,
            tail,
            json,
        } => {
            let params = json!({
                "app": name.key(),
                "follow": follow,
                "tail": tail,
            });
            super::logs::stream_logs(client, params, json, follow).await;
        }
        ClustersCommand::Delete { name, yes } => {
            if !yes {
                refuse(DELETE_NOTICE, "delete the cluster");
            }
            print_result(
                client
                    .request("/postgres/clusters/delete", json!({ "name": name }))
                    .await,
            );
        }
    }
}
