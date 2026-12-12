//! Postgres clusters: the PostgreSQL servers the host runs for apps' databases.

use clap::Subcommand;
use seedling_protocol::{client::OiClient, names::PostgresClusterName};
use serde_json::json;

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
        name: String,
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
        name: String,
        #[arg(long)]
        budget_weight: Option<f64>,
        #[arg(long)]
        priority: Option<String>,
    },
    /// Restart a cluster
    Restart {
        name: String,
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
        name: String,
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
            for (key, value) in [
                ("base_image", base_image.map(|v| json!(v))),
                ("major", major.map(|v| json!(v))),
                ("budget_weight", budget_weight.map(|v| json!(v))),
                ("priority", priority.map(|v| json!(v))),
            ] {
                if let Some(value) = value {
                    params[key] = value;
                }
            }
            print_result(client.request("/postgres/clusters/create", params).await);
        }
        ClustersCommand::Update {
            name,
            budget_weight,
            priority,
        } => {
            let mut params = json!({ "name": name });
            if let Some(w) = budget_weight {
                params["budget_weight"] = json!(w);
            }
            if let Some(p) = priority {
                params["priority"] = json!(p);
            }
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
