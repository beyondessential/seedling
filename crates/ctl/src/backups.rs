//! The runtime's own backups: what they have done, and starting one.

use clap::Subcommand;
use seedling_protocol::{backups::RunParams, client::OiClient};
use serde_json::json;

use super::print_result;

#[derive(Subcommand)]
pub(super) enum BackupsCommand {
    /// Show each backup type's latest run, the run in progress, and what
    /// holds the next one back
    Status,
    /// Run a backup type now, whatever back-off is in force for it, and print
    /// the identifier of the run
    Run {
        /// The backup type: `seedling-config` or `seedling-logs`
        #[arg(value_name = "TYPE")]
        backup_type: String,
    },
}

pub(super) async fn dispatch(client: &OiClient, cmd: BackupsCommand) {
    match cmd {
        // spec: CLI#backups
        BackupsCommand::Status => {
            print_result(client.request("/backups/status", json!({})).await);
        }
        // spec: CLI#backups
        BackupsCommand::Run { backup_type } => {
            let params = RunParams { backup_type };
            print_result(
                client
                    .request("/backups/run", serde_json::to_value(params).unwrap())
                    .await,
            );
        }
    }
}
