//! The host's backups, of the runtime's own state and of apps' volumes: what
//! they have done, and starting one.

use clap::Subcommand;
use seedling_protocol::{backups::RunParams, client::OiClient, names::AppName};
use serde_json::json;

use super::print_result;

#[derive(Subcommand)]
pub(super) enum BackupsCommand {
    /// Show the latest run of each backup, the run in progress, and what holds
    /// the next one back
    Status,
    /// Run a backup now, whatever back-off is in force for it, and print the
    /// identifier of the run
    Run {
        /// The backup type: `seedling-config` or `seedling-logs`, or with
        /// `--app` one the app declares
        #[arg(value_name = "TYPE")]
        backup_type: String,
        /// Run this app's backup of the type
        #[arg(long, value_name = "APP")]
        app: Option<AppName>,
    },
}

pub(super) async fn dispatch(client: &OiClient, cmd: BackupsCommand) {
    match cmd {
        // spec: CLI#backups
        BackupsCommand::Status => {
            print_result(client.request("/backups/status", json!({})).await);
        }
        // spec: CLI#backups
        BackupsCommand::Run { backup_type, app } => {
            let params = RunParams { backup_type, app };
            print_result(
                client
                    .request("/backups/run", serde_json::to_value(params).unwrap())
                    .await,
            );
        }
    }
}
