use std::net::SocketAddr;

use clap::Subcommand;
use seedling_protocol::{client::OiClient, keys::ClientIdentity};

use super::{
    definition::{DefinitionArgs, DefinitionKeys, resolve_or_exit},
    print_result,
};

#[derive(Subcommand)]
pub(super) enum ShellsCommand {
    /// List open shell sessions
    List {
        #[arg(long)]
        app: Option<String>,
    },
    /// Stop a shell session
    Stop { session_id: String },
}

#[derive(Subcommand)]
pub(super) enum ForwardsCommand {
    /// List port forwards
    List {
        #[arg(long)]
        app: Option<String>,
    },
    /// Stop a port forward from the server side
    Stop { forward_id: String },
}

#[derive(Subcommand)]
pub(super) enum RegistriesCommand {
    /// List allowed registries
    List,
    /// Add a registry to the allowlist
    Add { registry: String },
    /// Remove a registry from the allowlist
    Remove { registry: String },
    /// List a repository's tags, named without tag or digest
    // spec: CLI#registry-tags
    Tags { repository: String },
}

#[derive(Subcommand)]
pub(super) enum ImagesCommand {
    /// List container images in local storage with size and pin/in-use state
    List,
    /// Pull a container image now (optionally pinning it for an app)
    Pull {
        /// Image reference (e.g. ghcr.io/example/foo:1.2.3)
        reference: String,
        /// App to pin the pulled image to
        #[arg(long)]
        app: Option<String>,
    },
    /// Remove a container image from local storage
    Remove {
        /// Image reference or digest (e.g. ghcr.io/example/foo:1.2.3)
        reference: String,
        /// Remove even if a running container uses the image
        #[arg(long)]
        force: bool,
    },
    /// Pin management
    Pins {
        #[command(subcommand)]
        command: PinsCommand,
    },
    /// Discover images an app's handlers might pull (dry-run every action/shell)
    Discover {
        /// App name
        app: String,
        /// Run in lenient mode: handlers with unresolved required params are skipped
        #[arg(long)]
        lenient: bool,
        /// Probe a proposed script file, definition folder, or GitHub folder
        /// URL in place of the app's current definition
        #[arg(long = "script", conflicts_with = "proposed_reference")]
        proposed_script_file: Option<String>,
        /// Probe a proposed definition, fetched from this OCI reference
        #[arg(long = "ref")]
        proposed_reference: Option<String>,
    },
}

#[derive(Subcommand)]
pub(super) enum PinsCommand {
    /// List image pins
    List {
        #[arg(long)]
        app: Option<String>,
    },
    /// Clear pins for an app (optionally a specific reference)
    Clear {
        app: String,
        #[arg(long)]
        reference: Option<String>,
    },
}

#[derive(Subcommand)]
pub(super) enum UserCommand {
    /// List authorized client keys
    List,
    /// Authorize a client key
    Add { fingerprint: String, label: String },
    /// Revoke an authorized client key
    Remove { fingerprint: String },
}

#[derive(Subcommand)]
pub(super) enum ProxyCommand {
    /// Stream proxy logs
    Logs {
        #[arg(short, long)]
        follow: bool,
        #[arg(short = 'n', long = "lines", default_value = "10")]
        tail: u64,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum DnsCommand {
    /// Stream DNS resolver logs
    Logs {
        #[arg(short, long)]
        follow: bool,
        #[arg(short = 'n', long = "lines", default_value = "10")]
        tail: u64,
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn dispatch_shells(client: &OiClient, cmd: ShellsCommand) {
    match cmd {
        ShellsCommand::List { app } => {
            print_result(
                client
                    .request("/shells/list", serde_json::json!({ "app": app }))
                    .await,
            );
        }
        ShellsCommand::Stop { session_id } => {
            print_result(
                client
                    .request(
                        "/shells/stop",
                        serde_json::json!({ "session_id": session_id }),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn dispatch_forwards(client: &OiClient, cmd: ForwardsCommand) {
    match cmd {
        ForwardsCommand::List { app } => {
            print_result(
                client
                    .request("/forwards/list", serde_json::json!({ "app": app }))
                    .await,
            );
        }
        ForwardsCommand::Stop { forward_id } => {
            print_result(
                client
                    .request(
                        "/forwards/stop",
                        serde_json::json!({ "forward_id": forward_id }),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn dispatch_registries(client: &OiClient, cmd: RegistriesCommand) {
    match cmd {
        RegistriesCommand::List => {
            print_result(
                client
                    .request("/registries/list", serde_json::json!({}))
                    .await,
            );
        }
        RegistriesCommand::Add { registry } => {
            print_result(
                client
                    .request(
                        "/registries/add",
                        serde_json::json!({ "registry": registry }),
                    )
                    .await,
            );
        }
        RegistriesCommand::Tags { repository } => {
            print_result(
                client
                    .request(
                        "/registries/tags",
                        serde_json::json!({ "repository": repository }),
                    )
                    .await,
            );
        }
        RegistriesCommand::Remove { registry } => {
            print_result(
                client
                    .request(
                        "/registries/remove",
                        serde_json::json!({ "registry": registry }),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn dispatch_images(client: &OiClient, cmd: ImagesCommand) {
    match cmd {
        ImagesCommand::List => {
            print_result(client.request("/images/list", serde_json::json!({})).await);
        }
        ImagesCommand::Pull { reference, app } => {
            let mut body = serde_json::json!({ "reference": reference });
            if let Some(app) = app {
                body["app"] = serde_json::Value::String(app);
            }
            print_result(client.request("/images/pull", body).await);
        }
        ImagesCommand::Remove { reference, force } => {
            print_result(
                client
                    .request(
                        "/images/remove",
                        serde_json::json!({ "reference": reference, "force": force }),
                    )
                    .await,
            );
        }
        // spec: IMGM#image-discovery
        ImagesCommand::Discover {
            app,
            lenient,
            proposed_script_file,
            proposed_reference,
        } => {
            let mut params = serde_json::json!({ "app": app, "lenient": lenient });
            let proposed = resolve_or_exit(&DefinitionArgs {
                source: proposed_script_file,
                reference: proposed_reference,
            })
            .await;
            if let Some(proposed) = proposed {
                for (key, value) in proposed.fields(DefinitionKeys::PROPOSED) {
                    params[key] = value;
                }
            }
            print_result(client.request("/apps/images/discover", params).await);
        }
        ImagesCommand::Pins { command } => match command {
            PinsCommand::List { app } => {
                print_result(
                    client
                        .request("/images/pins/list", serde_json::json!({ "app": app }))
                        .await,
                );
            }
            PinsCommand::Clear { app, reference } => {
                let mut body = serde_json::json!({ "app": app });
                if let Some(r) = reference {
                    body["reference"] = serde_json::Value::String(r);
                }
                print_result(client.request("/images/pins/clear", body).await);
            }
        },
    }
}

pub(super) async fn dispatch_user(client: &OiClient, cmd: UserCommand) {
    match cmd {
        UserCommand::List => {
            print_result(client.request("/keys/list", serde_json::json!({})).await);
        }
        UserCommand::Add { fingerprint, label } => {
            print_result(
                client
                    .request(
                        "/keys/authorise",
                        serde_json::json!({ "fingerprint": fingerprint, "label": label }),
                    )
                    .await,
            );
        }
        UserCommand::Remove { fingerprint } => {
            print_result(
                client
                    .request(
                        "/keys/revoke",
                        serde_json::json!({ "fingerprint": fingerprint }),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn dispatch_proxy(client: &OiClient, cmd: ProxyCommand) {
    match cmd {
        ProxyCommand::Logs { follow, tail, json } => {
            let params = serde_json::json!({
                "infra": "proxy",
                "follow": follow,
                "tail": tail,
            });
            super::logs::stream_logs(client, params, json, follow).await;
        }
    }
}

#[derive(Subcommand)]
pub(super) enum InfraCommand {
    /// Show infrastructure component status (proxy, resolver, nat64)
    Status,
    /// Stream an infrastructure component's logs
    Logs {
        /// The component: proxy, resolver, nat64, daemon or web
        component: String,
        #[arg(short, long)]
        follow: bool,
        #[arg(short = 'n', long = "lines", default_value = "10")]
        tail: u64,
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn dispatch_infra(client: &OiClient, cmd: InfraCommand) {
    match cmd {
        InfraCommand::Status => {
            print_result(client.request("/infra/status", serde_json::json!({})).await);
        }
        // spec: LOG#log-stream-request
        InfraCommand::Logs {
            component,
            follow,
            tail,
            json,
        } => {
            let params = serde_json::json!({
                "infra": component,
                "follow": follow,
                "tail": tail,
            });
            super::logs::stream_logs(client, params, json, follow).await;
        }
    }
}

pub(super) async fn dispatch_dns(client: &OiClient, cmd: DnsCommand) {
    match cmd {
        DnsCommand::Logs { follow, tail, json } => {
            let params = serde_json::json!({
                "infra": "resolver",
                "follow": follow,
                "tail": tail,
            });
            super::logs::stream_logs(client, params, json, follow).await;
        }
    }
}

pub(super) async fn dispatch_events(
    endpoint: SocketAddr,
    auth: seedling_protocol::client::ClientAuth,
    identity: &ClientIdentity,
    actor: seedling_protocol::actor::Actor,
) {
    super::subscribe::subscribe(endpoint, auth, identity, actor).await;
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[derive(Parser)]
    struct TestCli {
        #[command(subcommand)]
        cmd: RegistriesCommand,
    }

    // spec: CLI#registry-tags
    #[test]
    fn tags_takes_a_repository() {
        let cli = TestCli::try_parse_from(["t", "tags", "ghcr.io/org/app-def"]).unwrap();
        let RegistriesCommand::Tags { repository } = cli.cmd else {
            panic!("expected Tags");
        };
        assert_eq!(repository, "ghcr.io/org/app-def");
    }

    #[derive(Parser)]
    struct ImagesCli {
        #[command(subcommand)]
        cmd: ImagesCommand,
    }

    // spec: IMGM#image-discovery
    #[test]
    fn discover_takes_one_proposed_definition() {
        assert!(
            ImagesCli::try_parse_from(["t", "discover", "web", "--script", "a", "--ref", "r"])
                .is_err()
        );
        let cli = ImagesCli::try_parse_from(["t", "discover", "web", "--ref", "r"]).unwrap();
        let ImagesCommand::Discover {
            proposed_script_file,
            proposed_reference,
            ..
        } = cli.cmd
        else {
            panic!("expected Discover");
        };
        assert_eq!(proposed_script_file, None);
        assert_eq!(proposed_reference.as_deref(), Some("r"));
    }
}
