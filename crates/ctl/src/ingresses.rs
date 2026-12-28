use clap::Subcommand;
use seedling_core::runtime::site_ingresses::TlsProvider;
use seedling_protocol::client::OiClient;
use serde_json::{Value, json};

use super::print_result;

fn tls_modes() -> [&'static str; TlsProvider::MANUAL.len()] {
    TlsProvider::MANUAL.map(TlsProvider::as_str)
}

#[derive(Subcommand)]
pub(super) enum IngressesCommand {
    /// Site ingress management
    Site {
        #[command(subcommand)]
        command: SiteCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum SiteCommand {
    /// List all site ingresses with their attachments
    List,
    /// Show a single site ingress with its attachments
    Show {
        /// Site ingress name
        name: String,
    },
    /// Create a manual site ingress
    Create {
        /// Site ingress name
        name: String,
        /// Hostname this ingress serves (e.g. `old.example.com`)
        #[arg(long)]
        hostname: String,
        /// Operator-facing description
        #[arg(long)]
        description: Option<String>,
        /// TLS provisioning mode. `auto` uses the first of Canopy, ACME over
        /// DNS-01 and ACME over HTTP-01 that can be used for the hostname.
        /// `canopy`, `acme` (DNS-01), `http01` and `internal` (the proxy's own
        /// CA) each use that one alone. `none` serves plaintext.
        #[arg(long, default_value = "auto", value_parser = tls_modes())]
        tls: String,
    },
    /// Delete a manual site ingress (refused on discovered ingresses)
    Delete {
        /// Site ingress name
        name: String,
    },
    /// Update the description and/or TLS provisioning mode of a manual site ingress
    Update {
        /// Site ingress name
        name: String,
        /// New description; omit to leave unchanged, or use --clear-description to clear
        #[arg(long)]
        description: Option<String>,
        /// New TLS provisioning mode, one of those `create` takes
        #[arg(long, value_parser = tls_modes())]
        tls: Option<String>,
        /// Clear the description (mutually exclusive with --description)
        #[arg(long, conflicts_with = "description")]
        clear_description: bool,
    },
    /// Attach a (port, protocol) on this site ingress to an app service
    Attach {
        /// Site ingress name
        name: String,
        /// Listening port
        #[arg(long)]
        port: u16,
        /// Protocol: `tcp`, `udp`, or `http`
        #[arg(long)]
        protocol: String,
        /// Forward target in `<app>/<service>` form
        #[arg(long)]
        to: String,
    },
    /// Attach a redirect on this site ingress
    AttachRedirect {
        /// Site ingress name
        name: String,
        /// Listening port
        #[arg(long)]
        port: u16,
        /// Protocol: `http`
        #[arg(long)]
        protocol: String,
        /// Redirect destination URL (must start with `http://` or `https://`)
        #[arg(long)]
        to: String,
        /// HTTP redirect status code (301, 302, 307, 308). Defaults to 307.
        #[arg(long, default_value_t = 307)]
        code: u16,
        /// Send the URL verbatim instead of preserving the request path
        #[arg(long)]
        no_preserve_path: bool,
    },
    /// Remove an attachment from a site ingress
    Detach {
        /// Site ingress name
        name: String,
        /// Listening port
        #[arg(long)]
        port: u16,
        /// Protocol
        #[arg(long)]
        protocol: String,
    },
    /// Inspect discovery providers (Tailscale, ...)
    Discovery {
        #[command(subcommand)]
        command: DiscoveryCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum DiscoveryCommand {
    /// Show what each discovery provider has populated
    Status,
    /// Start a poll of every discovery provider now, without waiting for the next
    Refresh,
}

pub(super) async fn dispatch(client: &OiClient, cmd: IngressesCommand) {
    match cmd {
        IngressesCommand::Site { command } => dispatch_site(client, command).await,
    }
}

async fn dispatch_site(client: &OiClient, cmd: SiteCommand) {
    match cmd {
        SiteCommand::List => {
            print_result(client.request("/ingresses/site/list", json!({})).await);
        }
        SiteCommand::Show { name } => {
            print_result(
                client
                    .request("/ingresses/site/show", json!({ "name": name }))
                    .await,
            );
        }
        SiteCommand::Create {
            name,
            hostname,
            description,
            tls,
        } => {
            let mut body = json!({
                "name": name,
                "hostname": hostname,
                "tls_provider": tls,
            });
            if let Some(desc) = description {
                body["description"] = Value::String(desc);
            }
            print_result(client.request("/ingresses/site/create", body).await);
        }
        SiteCommand::Delete { name } => {
            print_result(
                client
                    .request("/ingresses/site/delete", json!({ "name": name }))
                    .await,
            );
        }
        SiteCommand::Update {
            name,
            description,
            tls,
            clear_description,
        } => {
            let mut body = json!({ "name": name });
            // Absent, empty and cleared are three different things on the
            // wire: omitting the key leaves the description alone, a string
            // sets it, and JSON null clears it. The help used to say an empty
            // `--description` cleared it, but the server stores `""` as an
            // empty description — `--clear-description` is the only thing
            // that sends null, and it is `conflicts_with` the other flag so
            // the two can never disagree.
            if clear_description {
                body["description"] = Value::Null;
            } else if let Some(desc) = description {
                body["description"] = Value::String(desc);
            }
            if let Some(t) = tls {
                body["tls_provider"] = Value::String(t);
            }
            print_result(client.request("/ingresses/site/update", body).await);
        }
        SiteCommand::Attach {
            name,
            port,
            protocol,
            to,
        } => {
            let (app, service) = match parse_app_service(&to) {
                Ok(p) => p,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    std::process::exit(1);
                }
            };
            print_result(
                client
                    .request(
                        "/ingresses/site/attach/forward",
                        json!({
                            "name": name,
                            "port": port,
                            "protocol": protocol,
                            "target_app": app,
                            "target_service": service,
                        }),
                    )
                    .await,
            );
        }
        SiteCommand::AttachRedirect {
            name,
            port,
            protocol,
            to,
            code,
            no_preserve_path,
        } => {
            print_result(
                client
                    .request(
                        "/ingresses/site/attach/redirect",
                        json!({
                            "name": name,
                            "port": port,
                            "protocol": protocol,
                            "redirect_url": to,
                            "redirect_code": code,
                            "redirect_preserve_path": !no_preserve_path,
                        }),
                    )
                    .await,
            );
        }
        SiteCommand::Detach {
            name,
            port,
            protocol,
        } => {
            print_result(
                client
                    .request(
                        "/ingresses/site/detach",
                        json!({
                            "name": name,
                            "port": port,
                            "protocol": protocol,
                        }),
                    )
                    .await,
            );
        }
        SiteCommand::Discovery { command } => match command {
            DiscoveryCommand::Status => {
                print_result(
                    client
                        .request("/ingresses/site/discovery/status", json!({}))
                        .await,
                );
            }
            DiscoveryCommand::Refresh => {
                print_result(
                    client
                        .request("/ingresses/site/discovery/refresh", json!({}))
                        .await,
                );
            }
        },
    }
}

/// Parse an `<app>/<service>` shorthand (used by the attach forward command).
fn parse_app_service(s: &str) -> Result<(String, String), String> {
    let (app, service) = s
        .split_once('/')
        .ok_or_else(|| format!("invalid forward target {s:?}: expected <app>/<service>"))?;
    if app.is_empty() || service.is_empty() {
        return Err(format!(
            "invalid forward target {s:?}: neither part may be empty"
        ));
    }
    Ok((app.to_owned(), service.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: SITE#tls-provisioning-modes
    #[test]
    fn a_site_ingress_takes_the_manual_tls_modes() {
        use clap::{CommandFactory, Parser};

        #[derive(Parser)]
        struct SiteCli {
            #[command(subcommand)]
            _cmd: SiteCommand,
        }
        let command = SiteCli::command();
        for subcommand in ["create", "update"] {
            let tls = command
                .find_subcommand(subcommand)
                .and_then(|c| c.get_arguments().find(|a| a.get_id() == "tls"))
                .expect("takes a TLS mode");
            let values: Vec<String> = tls
                .get_possible_values()
                .iter()
                .map(|v| v.get_name().to_owned())
                .collect();
            assert_eq!(
                values,
                ["auto", "canopy", "acme", "http01", "internal", "none"]
            );
        }
    }

    #[test]
    fn parse_app_service_round_trip() {
        let (a, s) = parse_app_service("api-app/api").unwrap();
        assert_eq!(a, "api-app");
        assert_eq!(s, "api");
    }

    #[test]
    fn parse_app_service_rejects_missing_slash() {
        assert!(parse_app_service("solo").is_err());
    }

    #[test]
    fn parse_app_service_rejects_empty_parts() {
        assert!(parse_app_service("/api").is_err());
        assert!(parse_app_service("api/").is_err());
    }

    // spec: SITE#sources
    // The two flags mean different things on the wire, so they must not both
    // be accepted — the help used to claim an empty `--description` cleared
    // the description, which it does not.
    #[test]
    fn clear_description_conflicts_with_description() {
        use clap::Parser;

        #[derive(Parser)]
        struct TestCli {
            #[command(subcommand)]
            cmd: IngressesCommand,
        }

        assert!(
            TestCli::try_parse_from([
                "test",
                "site",
                "update",
                "portal",
                "--description",
                "",
                "--clear-description",
            ])
            .is_err(),
            "the flags must be mutually exclusive"
        );
        assert!(
            TestCli::try_parse_from(["test", "site", "update", "portal", "--clear-description"])
                .is_ok(),
            "clearing on its own is fine"
        );
    }
}
