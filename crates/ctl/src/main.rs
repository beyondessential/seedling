use std::{io::Write, net::SocketAddr};

use clap::{CommandFactory, Parser, Subcommand};
use lloggs::LoggingArgs;
use seedling_protocol::{
    actor::Actor,
    client::{ClientAuth, ClientError, OiClient},
    keys::ClientIdentity,
};

mod about;
mod app_checks;
mod apps;
mod backups;
mod canopy;
mod client;
mod definition;
mod events;
mod forward;
mod host;
mod infra;
mod ingresses;
mod input;
mod known_hosts;
mod logs;
mod mesh;
mod metrics;
mod op;
mod output;
mod postgres;
mod range;
mod restarts;
mod services;
mod shell;
mod signals;
mod subscribe;
mod templates;
mod tls;
mod volumes;

#[derive(Parser)]
#[command(
    name = "seedling-ctl",
    version,
    about = "Seedling operator interface CLI"
)]
struct Cli {
    /// OI server address as `host:port` (a hostname, e.g. a MagicDNS name, or a
    /// literal IP). Resolved via DNS at startup.
    #[arg(long, default_value = "[::1]:7891")]
    endpoint: String,

    /// SHA-256 SPKI fingerprint (hex) to pin
    #[arg(long)]
    #[cfg_attr(debug_assertions, arg(conflicts_with = "trust_any"))]
    fingerprint: Option<String>,

    /// Skip server key verification (development only)
    #[cfg(debug_assertions)]
    #[arg(long, conflicts_with = "fingerprint")]
    trust_any: bool,

    // spec: CLI#client-identity-key
    /// Path to the client identity key file. Defaults to a per-user state
    /// directory. Override to use a distinct identity, or to pre-generate a
    /// key at a chosen path (e.g. with `client fingerprint`) so it can be
    /// authorised before first use.
    #[arg(long)]
    key_file: Option<std::path::PathBuf>,

    #[command(flatten)]
    logging: LoggingArgs,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Manage apps
    Apps {
        #[command(subcommand)]
        command: apps::AppsCommand,
    },
    /// Volume management (held, site)
    Volumes {
        #[command(subcommand)]
        command: volumes::VolumesCommand,
    },
    /// Service management (exported, app, site, external)
    Services {
        #[command(subcommand)]
        command: services::ServicesCommand,
    },
    /// Site ingress management (manual + Tailscale-discovered)
    Ingresses {
        #[command(subcommand)]
        command: ingresses::IngressesCommand,
    },
    /// Proxy management
    Proxy {
        #[command(subcommand)]
        command: op::ProxyCommand,
    },
    /// DNS resolver management
    Dns {
        #[command(subcommand)]
        command: op::DnsCommand,
    },
    /// The mesh this host is in: its nodes, invites and removals, and joining
    /// and leaving it
    Mesh {
        #[command(subcommand)]
        command: mesh::MeshCommand,
    },
    /// The proxy, resolver, NAT64 translator, daemon, web interface and mesh
    Infra {
        #[command(subcommand)]
        command: infra::InfraCommand,
    },
    /// Shell session management
    Shells {
        #[command(subcommand)]
        command: op::ShellsCommand,
    },
    /// Port forward management
    Forwards {
        #[command(subcommand)]
        command: op::ForwardsCommand,
    },
    /// Container registry allowlist
    Registries {
        #[command(subcommand)]
        command: op::RegistriesCommand,
    },
    /// Container image management
    Images {
        #[command(subcommand)]
        command: op::ImagesCommand,
    },
    /// Definitions on this machine, before they reach a server
    Definitions {
        #[command(subcommand)]
        command: definition::DefinitionsCommand,
    },
    /// BSL script templates
    Templates {
        #[command(subcommand)]
        command: templates::TemplatesCommand,
    },
    /// The runtime's own backups: status, and running one now
    Backups {
        #[command(subcommand)]
        command: backups::BackupsCommand,
    },
    /// Canopy enrolment: status, enrolling and unenrolling the host, moving
    /// its registration to another host, and publishing its DNS names
    Canopy {
        #[command(subcommand)]
        command: canopy::CanopyCommand,
    },
    /// TLS certificate management (DNS providers, policies, certs)
    Tls {
        #[command(subcommand)]
        command: tls::TlsCommand,
    },
    /// User/key management
    User {
        #[command(subcommand)]
        command: op::UserCommand,
    },
    /// Show server status
    Status,
    /// Show the host facts and checks, as the server last determined them
    Host,
    /// List faults
    Faults {
        #[arg(long)]
        app: Option<String>,
    },
    /// Clear all active faults for an app, a Postgres cluster's key, `_system`
    /// or `seedling`
    ClearFaults { app: String },
    /// The metrics the server samples
    Metrics {
        #[command(subcommand)]
        command: metrics::MetricsCommand,
    },
    /// Postgres clusters
    Postgres {
        #[command(subcommand)]
        command: postgres::PostgresCommand,
    },
    /// Container restart history and the crash-loop rate derived from it
    Restarts {
        #[command(subcommand)]
        command: restarts::RestartsCommand,
    },
    /// Subscribe to event feed (streams JSON to stdout), or read back past events
    Events {
        #[command(subcommand)]
        command: Option<events::EventsCommand>,
    },
    /// Client info (fingerprint)
    Client {
        #[command(subcommand)]
        command: client::ClientCommand,
    },
    /// Seedling's version, source and licence, and the packages in it (no
    /// server connection needed)
    About {
        #[command(subcommand)]
        command: Option<about::AboutCommand>,
    },
}

/// Resolve an `host:port` endpoint (hostname — e.g. a MagicDNS name — or a
/// literal IP) to a socket address. Returns the first resolved address.
async fn resolve_endpoint(endpoint: &str) -> Result<SocketAddr, String> {
    tokio::net::lookup_host(endpoint)
        .await
        .map_err(|e| format!("could not resolve endpoint '{endpoint}': {e}"))?
        .next()
        .ok_or_else(|| format!("endpoint '{endpoint}' resolved to no addresses"))
}

#[tokio::main]
async fn main() {
    let mut _guard = lloggs::PreArgs::parse_with_env("SEEDLING_LOG")
        .setup()
        .unwrap_or_else(|e| {
            tracing::warn!("logging setup: {e}");
            None
        });

    let cli = Cli::parse();

    if _guard.is_none() {
        _guard = cli
            .logging
            .setup(|v| match v {
                0 => "seedling=info,seedling_ctl=info,warn",
                1 => "seedling=debug,seedling_ctl=debug,warn",
                2 => "info",
                3 => "seedling=debug,seedling_ctl=debug,info",
                4 => "debug",
                5 => "seedling=trace,seedling_ctl=trace,debug",
                _ => "trace",
            })
            .map(Some)
            .unwrap_or_else(|e| {
                tracing::warn!("logging setup: {e}");
                None
            });
    }

    seedling_protocol::tls::install_default_provider();

    if std::env::var_os("SSLKEYLOGFILE").is_some() {
        tracing::warn!("SSLKEYLOGFILE is set — TLS session keys are being logged to disk");
    }

    // Packing reads only local files and GitHub, so it neither needs a server
    // nor makes a client key.
    if let Some(Command::Definitions { command }) = &cli.command {
        definition::dispatch(command).await;
        return;
    }

    // spec: CLI#about
    if let Some(Command::About { command }) = &cli.command {
        about::dispatch(command.as_ref());
        return;
    }

    // Load (or generate) the client identity early; `client fingerprint` needs it
    // before any server connection is attempted.
    // spec: CLI#client-identity-key
    let key_path = cli
        .key_file
        .clone()
        .unwrap_or_else(ClientIdentity::default_path);
    let (identity, is_new) = ClientIdentity::load_or_generate(&key_path).unwrap_or_else(|e| {
        tracing::error!(
            "could not load/generate client key at {}: {e}",
            key_path.display()
        );
        std::process::exit(1);
    });
    if is_new {
        tracing::info!(
            path = %key_path.display(),
            fingerprint = %identity.fingerprint,
            "generated new client key"
        );
    }

    let top_cmd = match cli.command {
        Some(cmd) => cmd,
        None => {
            print_tree(&Cli::command());
            return;
        }
    };

    if let Command::Client { command } = &top_cmd {
        client::dispatch(command, &identity, &key_path);
        return;
    }
    if let Command::Apps { command } = &top_cmd {
        apps::refuse_unconfirmed(command);
    }

    // spec: WIRE#actor-attribution
    let actor = {
        let username = whoami::username().unwrap_or_else(|_| String::from("unknown"));
        let hostname = whoami::devicename().unwrap_or_else(|_| String::from("unknown"));
        Actor {
            kind: Some("ctl".to_owned()),
            id: Some(username.clone()),
            display: Some(format!("{username} on {hostname}")),
            session: Some(identity.fingerprint[..8].to_owned()),
        }
    };

    // Resolve the endpoint (hostname:port → SocketAddr) so MagicDNS names and
    // other hostnames work, not just literal IPs. The known-hosts key keeps the
    // user-supplied string so it stays stable across IP changes.
    let endpoint_addr = resolve_endpoint(&cli.endpoint).await.unwrap_or_else(|e| {
        tracing::error!("{e}");
        std::process::exit(1);
    });

    let client;

    #[cfg(debug_assertions)]
    let trust_any = cli.trust_any;
    #[cfg(not(debug_assertions))]
    let trust_any = false;

    // How the first connection authenticated, so `events` can reconnect on
    // the same terms. A bare `String` could not express "trust any": the
    // `--trust-any` path left it empty and every reconnect then pinned
    // `Fingerprint("")`, which no 64-hex server fingerprint matches.
    let resolved_auth: ClientAuth;

    if trust_any {
        resolved_auth = ClientAuth::TrustAny;
        client = OiClient::connect(
            endpoint_addr,
            ClientAuth::TrustAny,
            &identity,
            actor.clone(),
        )
        .await
        .unwrap_or_else(|e| {
            tracing::error!("{e}");
            std::process::exit(1);
        });
    } else if let Some(fp) = cli.fingerprint {
        client = OiClient::connect(
            endpoint_addr,
            ClientAuth::Fingerprint(fp.clone()),
            &identity,
            actor.clone(),
        )
        .await
        .unwrap_or_else(|e| {
            tracing::error!("{e}");
            std::process::exit(1);
        });
        resolved_auth = ClientAuth::Fingerprint(fp);
    } else {
        let kh_path = known_hosts::KnownHosts::default_path();
        // spec: CLI#server-trust
        // Refused rather than read as empty, which would ask to trust a server
        // afresh and then overwrite every entry the file held.
        let mut kh = known_hosts::KnownHosts::load(&kh_path).unwrap_or_else(|e| {
            eprintln!(
                "cannot read the known hosts file {}: {e}",
                kh_path.display()
            );
            std::process::exit(1);
        });

        let fp = OiClient::probe_fingerprint(endpoint_addr)
            .await
            .unwrap_or_else(|e| {
                tracing::error!("{e}");
                std::process::exit(1);
            });

        let ep = cli.endpoint.to_string();
        match kh.check(&ep, &fp) {
            known_hosts::Status::Match => {}
            known_hosts::Status::Unknown => {
                let mut stderr = std::io::stderr();
                writeln!(
                    stderr,
                    "The authenticity of host '{ep}' can't be established."
                )
                .ok();
                writeln!(stderr, "Fingerprint: {fp}").ok();
                write!(stderr, "Continue connecting? (yes/no) ").ok();
                stderr.flush().ok();

                if read_terminal_line().trim() != "yes" {
                    eprintln!("Aborted.");
                    std::process::exit(1);
                }

                kh.add(&ep, &fp);
                match kh.save() {
                    Ok(()) => eprintln!(
                        "Permanently added '{ep}' to known hosts ({}).",
                        kh_path.display()
                    ),
                    Err(e) => tracing::warn!("could not save known hosts: {e}"),
                }
            }
            known_hosts::Status::Mismatch { expected } => {
                let bar = "@".repeat(60);
                eprintln!("{bar}");
                eprintln!("@ WARNING: REMOTE HOST FINGERPRINT HAS CHANGED!            @");
                eprintln!("{bar}");
                eprintln!("Someone could be eavesdropping on you right now!");
                eprintln!("Expected fingerprint for '{ep}':");
                eprintln!("  {expected}");
                eprintln!("Received:");
                eprintln!("  {fp}");
                eprintln!(
                    "Remove the stale entry from {} to proceed.",
                    kh_path.display()
                );
                std::process::exit(1);
            }
        }

        client = OiClient::connect(
            endpoint_addr,
            ClientAuth::Fingerprint(fp.clone()),
            &identity,
            actor,
        )
        .await
        .unwrap_or_else(|e| {
            tracing::error!("{e}");
            std::process::exit(1);
        });
        resolved_auth = ClientAuth::Fingerprint(fp);
    }

    match top_cmd {
        Command::Apps { command } => apps::dispatch(&client, command).await,
        Command::Volumes { command } => volumes::dispatch(&client, command).await,
        Command::Services { command } => services::dispatch(&client, command).await,
        Command::Ingresses { command } => ingresses::dispatch(&client, command).await,
        Command::Proxy { command } => op::dispatch_proxy(&client, command).await,
        Command::Dns { command } => op::dispatch_dns(&client, command).await,
        Command::Infra { command } => exit_on_error(infra::dispatch(&client, command).await),
        Command::Mesh { command } => exit_on_error(mesh::dispatch(&client, command).await),
        Command::Shells { command } => op::dispatch_shells(&client, command).await,
        Command::Forwards { command } => op::dispatch_forwards(&client, command).await,
        Command::Registries { command } => op::dispatch_registries(&client, command).await,
        Command::Images { command } => op::dispatch_images(&client, command).await,
        Command::Templates { command } => templates::dispatch(&client, command).await,
        Command::Backups { command } => backups::dispatch(&client, command).await,
        Command::Canopy { command } => canopy::dispatch(&client, command).await,
        Command::Tls { command } => tls::dispatch(&client, command).await,
        Command::User { command } => op::dispatch_user(&client, command).await,
        Command::Status => {
            print_result(
                client
                    .request("/server/status", serde_json::json!({}))
                    .await,
            );
        }
        // spec: CLI#host-checks
        Command::Host => host::show(&client).await,
        Command::Faults { app } => {
            print_result(
                client
                    .request("/faults/list", serde_json::json!({ "app": app }))
                    .await,
            );
        }
        Command::ClearFaults { app } => {
            print_result(
                client
                    .request("/faults/clear", serde_json::json!({ "app": app }))
                    .await,
            );
        }
        Command::Metrics { command } => {
            exit_on_error(metrics::dispatch(&client, command).await);
        }
        Command::Postgres { command } => postgres::dispatch(&client, command).await,
        Command::Restarts { command } => restarts::dispatch(&client, command).await,
        Command::Events {
            command: Some(command),
        } => exit_on_error(events::dispatch(&client, command).await),
        Command::Events { command: None } => {
            op::dispatch_events(
                endpoint_addr,
                resolved_auth,
                &identity,
                client.actor().clone(),
            )
            .await;
        }
        Command::Client { .. } | Command::Definitions { .. } | Command::About { .. } => {
            unreachable!("handled before connect")
        }
    }
}

/// Make a request of `client` whose answer is read as a `T`.
pub(crate) async fn request<T: serde::de::DeserializeOwned>(
    client: &OiClient,
    method: &str,
    params: impl serde::Serialize,
) -> Result<T, String> {
    let params = serde_json::to_value(params).map_err(|e| e.to_string())?;
    let value = client
        .request(method, params)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_value(value).map_err(|e| format!("unreadable answer from the server: {e}"))
}

/// Say why nothing was done, and exit as having failed.
fn refuse(notice: &str) -> ! {
    eprintln!("{notice}");
    std::process::exit(1);
}

/// Go no further with what an operator hasn't confirmed, saying what it would
/// do.
fn needs_yes(yes: bool, consequence: &str, doing: &str) {
    if !yes {
        refuse(&format!("{consequence} Run again with --yes to {doing}."));
    }
}

fn exit_on_error(result: Result<(), String>) {
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

pub(crate) fn print_result(result: Result<serde_json::Value, ClientError>) {
    match result {
        Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
        Err(e) => {
            tracing::error!("{e}");
            std::process::exit(1);
        }
    }
}

fn print_tree(root: &clap::Command) {
    let mut top: Vec<_> = root
        .get_subcommands()
        .filter(|s| !s.is_hide_set())
        .collect();
    top.sort_by_key(|s| s.get_name());
    for sub in top {
        print_subtree(sub, 0);
    }
}

fn print_subtree(cmd: &clap::Command, indent: usize) {
    let pad = "  ".repeat(indent);
    let mut subs: Vec<_> = cmd.get_subcommands().filter(|s| !s.is_hide_set()).collect();
    subs.sort_by_key(|s| s.get_name());

    if subs.is_empty() {
        let args = leaf_args(cmd);
        if args.is_empty() {
            println!("{}{}", pad, cmd.get_name());
        } else {
            println!("{}{} {}", pad, cmd.get_name(), args);
        }
    } else {
        println!("{}{}", pad, cmd.get_name());
        for sub in subs {
            print_subtree(sub, indent + 1);
        }
    }
}

fn leaf_args(cmd: &clap::Command) -> String {
    let mut parts: Vec<String> = Vec::new();

    // Required named options, excluding clap builtins.
    for arg in cmd.get_opts() {
        let id = arg.get_id().as_str();
        if matches!(id, "help" | "version") {
            continue;
        }
        if arg.is_required_set() {
            let long = arg.get_long().unwrap_or(id);
            let val = arg
                .get_value_names()
                .and_then(|v| v.first())
                .map(|n| format!(" <{n}>"))
                .unwrap_or_default();
            parts.push(format!("--{long}{val}"));
        }
    }

    // Required positionals in declaration order.
    for arg in cmd.get_positionals() {
        if !arg.is_required_set() {
            continue;
        }
        let name = arg
            .get_value_names()
            .and_then(|v| v.first())
            .map(|n| format!("<{n}>"))
            .unwrap_or_else(|| format!("<{}>", arg.get_id().as_str().to_uppercase()));
        parts.push(name);
    }

    parts.join(" ")
}

/// Reads one line from the controlling terminal, so input piped to the command
/// (a ticket or export) is not taken as the answer. Falls back to standard
/// input where there is no terminal to open.
fn read_terminal_line() -> String {
    use std::io::BufRead;

    #[cfg(unix)]
    const TERMINAL: &str = "/dev/tty";
    #[cfg(windows)]
    const TERMINAL: &str = "CONIN$";

    let mut line = String::new();
    match std::fs::File::open(TERMINAL) {
        Ok(tty) => std::io::BufReader::new(tty).read_line(&mut line).ok(),
        Err(_) => std::io::stdin().read_line(&mut line).ok(),
    };
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resolves_literal_addresses() {
        // Literals resolve without touching DNS.
        assert_eq!(
            resolve_endpoint("[::1]:7891").await.expect("v6 literal"),
            "[::1]:7891".parse().unwrap()
        );
        assert_eq!(
            resolve_endpoint("127.0.0.1:7891")
                .await
                .expect("v4 literal"),
            "127.0.0.1:7891".parse().unwrap()
        );
    }

    #[tokio::test]
    async fn rejects_input_without_a_port() {
        assert!(resolve_endpoint("example.invalid").await.is_err());
    }
}
