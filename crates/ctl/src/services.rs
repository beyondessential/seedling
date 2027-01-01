use std::net::SocketAddr;

use clap::Subcommand;
use seedling_protocol::{
    client::OiClient,
    mesh::{Node, NodesResult},
    names::ServiceRef,
};

use super::{print_result, request};

#[derive(Subcommand)]
pub(super) enum ServicesCommand {
    /// List services apps have marked `service.exported()`
    Exported {
        #[command(subcommand)]
        command: ExportedCommand,
    },
    /// List every named app service on the site
    App {
        #[command(subcommand)]
        command: AppCommand,
    },
    /// Site service management
    Site {
        #[command(subcommand)]
        command: SiteCommand,
    },
    /// External-service mapping (operator wires up `app.external_service(...)` slots)
    External {
        #[command(subcommand)]
        command: ExternalCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum ExportedCommand {
    /// List exported services
    List,
}

#[derive(Subcommand)]
pub(super) enum AppCommand {
    /// List every named app service, with an `exported` flag
    List,
}

#[derive(Subcommand)]
pub(super) enum SiteCommand {
    /// Create a site service, with the endpoints given or none
    ///
    /// Each `--endpoint` is `<service_port>/<protocol>=<remote>`, with the
    /// remote in the shapes `add-port` takes, e.g. `5432/tcp=10.0.0.1:5432`.
    /// More endpoints can be added afterwards with `add-port`.
    Create {
        /// Site service name
        name: String,
        /// Operator-facing description
        #[arg(long)]
        description: Option<String>,
        /// An endpoint, `<service_port>/<protocol>=<remote>`; repeat for more
        #[arg(long = "endpoint", value_name = "ENDPOINT")]
        endpoints: Vec<String>,
    },
    /// List site services with their endpoints
    List,
    /// Delete a site service (refused while any external-service slot still maps to it)
    Delete {
        /// Site service name
        name: String,
    },
    /// Add an endpoint to a site service
    ///
    /// The remote address is given as `[ipv6]:port`, `<ipv4>:port`, or
    /// `<host>:port`. DNS names are resolved at runtime by the daemon;
    /// IPv4 and A-only DNS endpoints route via NAT64 when active.
    ///
    /// A node's mesh name with the port of a service it exposes links to that
    /// service: `mesh services offered <node>` lists them.
    AddPort {
        /// Site service name
        name: String,
        /// Service-side port the site service exposes
        service_port: u16,
        /// Protocol: tcp, udp, or http
        protocol: String,
        /// Remote backend, e.g. `[2001:db8::1]:8080`, `10.0.0.1:5432`,
        /// or `db.example.com:5432`
        remote: String,
    },
    /// Remove an endpoint from a site service
    RemovePort {
        /// Site service name
        name: String,
        /// Service-side port
        service_port: u16,
        /// Protocol: tcp, udp, or http
        protocol: String,
        /// Remote backend, same shapes as `add-port`
        remote: String,
    },
    /// Show the daemon's site-service DNS resolver cache
    Resolver {
        /// Refresh continuously, printing the cache every 5 seconds
        #[arg(long)]
        watch: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum ExternalCommand {
    /// Map an app's external-service slot to a concrete target
    ///
    /// Targets use the `_site/<name>` / `<app>/<service>` shorthand, e.g.
    /// `_site/postgres-prod` or `api-app/api`.
    Map {
        /// App declaring the slot
        app: String,
        /// Slot name (from `app.external_service(...)`)
        slot: String,
        /// Target reference
        target: String,
    },
    /// Remove an external-service mapping
    Unmap {
        /// App declaring the slot
        app: String,
        /// Slot name
        slot: String,
    },
    /// Retarget an existing external-service mapping
    Remap {
        /// App declaring the slot
        app: String,
        /// Slot name
        slot: String,
        /// New target reference
        target: String,
    },
    /// List external-service mappings
    List {
        /// Filter to a single app
        #[arg(long)]
        app: Option<String>,
    },
    /// List every external-service slot declared across apps
    Declared,
}

pub(super) async fn dispatch(client: &OiClient, cmd: ServicesCommand) {
    match cmd {
        ServicesCommand::Exported { command } => match command {
            ExportedCommand::List => {
                print_result(
                    client
                        .request("/services/exported/list", serde_json::json!({}))
                        .await,
                );
            }
        },
        ServicesCommand::App { command } => match command {
            AppCommand::List => {
                print_result(
                    client
                        .request("/services/app/list", serde_json::json!({}))
                        .await,
                );
            }
        },
        ServicesCommand::Site { command } => dispatch_site(client, command).await,
        ServicesCommand::External { command } => dispatch_external(client, command).await,
    }
}

async fn dispatch_site(client: &OiClient, cmd: SiteCommand) {
    match cmd {
        SiteCommand::Create {
            name,
            description,
            endpoints,
        } => {
            let endpoints: Vec<serde_json::Value> = endpoints
                .iter()
                .map(|e| {
                    parse_endpoint(e).unwrap_or_else(|msg| {
                        eprintln!("error: {msg}");
                        std::process::exit(1);
                    })
                })
                .collect();
            let mut body = serde_json::json!({ "name": name, "endpoints": endpoints });
            if let Some(desc) = description {
                body["description"] = serde_json::Value::String(desc);
            }
            print_result(client.request("/services/site/create", body).await);
        }
        SiteCommand::List => {
            let mut listed = client
                .request("/services/site/list", serde_json::json!({}))
                .await;
            if let Ok(services) = &mut listed {
                name_nodes(client, services).await;
            }
            print_result(listed);
        }
        SiteCommand::Delete { name } => {
            print_result(
                client
                    .request("/services/site/delete", serde_json::json!({ "name": name }))
                    .await,
            );
        }
        SiteCommand::AddPort {
            name,
            service_port,
            protocol,
            remote,
        } => {
            let (remote_host, remote_port) = match parse_remote(&remote) {
                Ok(pair) => pair,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    std::process::exit(1);
                }
            };
            print_result(
                client
                    .request(
                        "/services/site/endpoint/add",
                        serde_json::json!({
                            "name": name,
                            "service_port": service_port,
                            "protocol": protocol,
                            "remote_host": remote_host,
                            "remote_port": remote_port,
                        }),
                    )
                    .await,
            );
        }
        SiteCommand::RemovePort {
            name,
            service_port,
            protocol,
            remote,
        } => {
            let (remote_host, remote_port) = match parse_remote(&remote) {
                Ok(pair) => pair,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    std::process::exit(1);
                }
            };
            print_result(
                client
                    .request(
                        "/services/site/endpoint/remove",
                        serde_json::json!({
                            "name": name,
                            "service_port": service_port,
                            "protocol": protocol,
                            "remote_host": remote_host,
                            "remote_port": remote_port,
                        }),
                    )
                    .await,
            );
        }
        SiteCommand::Resolver { watch } => {
            if !watch {
                print_result(
                    client
                        .request("/services/site/resolver-status", serde_json::json!({}))
                        .await,
                );
                return;
            }
            // 5-second cadence matches the daemon's resolver tick, so each
            // refresh shows new state at most once per loop iteration.
            loop {
                print_result(
                    client
                        .request("/services/site/resolver-status", serde_json::json!({}))
                        .await,
                );
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        }
    }
}

async fn dispatch_external(client: &OiClient, cmd: ExternalCommand) {
    match cmd {
        ExternalCommand::Map { app, slot, target } => {
            let target_json = match parse_target(&target) {
                Ok(t) => t,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    std::process::exit(1);
                }
            };
            print_result(
                client
                    .request(
                        "/services/external/map",
                        serde_json::json!({
                            "app": app,
                            "external_name": slot,
                            "target": target_json,
                        }),
                    )
                    .await,
            );
        }
        ExternalCommand::Unmap { app, slot } => {
            print_result(
                client
                    .request(
                        "/services/external/unmap",
                        serde_json::json!({
                            "app": app,
                            "external_name": slot,
                        }),
                    )
                    .await,
            );
        }
        ExternalCommand::Remap { app, slot, target } => {
            let target_json = match parse_target(&target) {
                Ok(t) => t,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    std::process::exit(1);
                }
            };
            print_result(
                client
                    .request(
                        "/services/external/remap",
                        serde_json::json!({
                            "app": app,
                            "external_name": slot,
                            "target": target_json,
                        }),
                    )
                    .await,
            );
        }
        ExternalCommand::List { app } => {
            let body = match app {
                Some(a) => serde_json::json!({ "app": a }),
                None => serde_json::json!({}),
            };
            print_result(client.request("/services/external/list", body).await);
        }
        ExternalCommand::Declared => {
            print_result(
                client
                    .request("/services/external/declared", serde_json::json!({}))
                    .await,
            );
        }
    }
}

/// Parse a site-service remote address into `(host, port)`. Accepted shapes:
///
/// - `[ipv6]:port` — IPv6 literal (brackets required).
/// - `<ipv4>:port` — IPv4 literal.
/// - `<dns-name>:port` — bare DNS name.
///
/// IPv6 literals must be bracketed even when no port-disambiguating colon
/// appears in the address, mirroring URL syntax. The daemon validates the
/// host string further at the OI layer (rejecting `localhost`, underscore
/// labels, etc).
fn parse_remote(s: &str) -> Result<(String, u16), String> {
    if let Ok(addr) = s.parse::<SocketAddr>() {
        return match addr {
            SocketAddr::V6(v6) => Ok((v6.ip().to_string(), v6.port())),
            SocketAddr::V4(v4) => Ok((v4.ip().to_string(), v4.port())),
        };
    }
    let (host, port) = s
        .rsplit_once(':')
        .ok_or_else(|| format!("invalid remote {s:?}: expected <host>:<port>"))?;
    if host.is_empty() {
        return Err(format!("invalid remote {s:?}: host must not be empty"));
    }
    let port: u16 = port
        .parse()
        .map_err(|e| format!("invalid remote {s:?}: bad port: {e}"))?;
    // Strip surrounding brackets if the operator wrote `[host]:port` for a
    // bare DNS name (URL-style); the host string we send to the OI doesn't
    // carry brackets.
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    Ok((host.to_owned(), port))
}

/// Parse `<service_port>/<protocol>=<remote>` into an endpoint object.
fn parse_endpoint(s: &str) -> Result<serde_json::Value, String> {
    let invalid = || {
        format!(
            "invalid endpoint {s:?}: expected <service_port>/<protocol>=<remote>, e.g. 5432/tcp=10.0.0.1:5432"
        )
    };
    let (front, remote) = s.split_once('=').ok_or_else(invalid)?;
    let (port, protocol) = front.split_once('/').ok_or_else(invalid)?;
    let service_port: u16 = port
        .parse()
        .map_err(|e| format!("invalid endpoint {s:?}: bad service port: {e}"))?;
    let (remote_host, remote_port) = parse_remote(remote)?;
    Ok(serde_json::json!({
        "service_port": service_port,
        "protocol": protocol,
        "remote_host": remote_host,
        "remote_port": remote_port,
    }))
}

/// Parse an external-service target in the `_site/<name>` or `<app>/<service>`
/// form into the JSON shape the OI expects for `ServiceRef`.
fn parse_target(s: &str) -> Result<serde_json::Value, String> {
    let (prefix, tail) = s
        .split_once('/')
        .ok_or_else(|| format!("invalid target {s:?}: expected _site/<name> or <app>/<service>"))?;
    if prefix.is_empty() || tail.is_empty() {
        return Err(format!("invalid target {s:?}: neither part may be empty"));
    }
    if prefix == "_site" {
        Ok(serde_json::json!({ "kind": "site", "name": tail }))
    } else {
        Ok(serde_json::json!({ "kind": "app", "app": prefix, "service": tail }))
    }
}

/// A target in the shorthand that every command takes.
pub(crate) fn target_of(text: &str) -> Result<ServiceRef, String> {
    serde_json::from_value(parse_target(text)?).map_err(|e| format!("invalid target {text:?}: {e}"))
}

/// Say beside each link which node it goes to, as people know the node.
// spec: MADR#descriptions
async fn name_nodes(client: &OiClient, services: &mut serde_json::Value) {
    let is_linked = |service: &serde_json::Value| {
        let endpoints = service["endpoints"].as_array();
        endpoints.is_some_and(|all| all.iter().any(|endpoint| endpoint["node_id"].is_string()))
    };
    if !services
        .as_array()
        .is_some_and(|all| all.iter().any(is_linked))
    {
        return;
    }
    let listed: NodesResult = match request(client, "/mesh/nodes/list", serde_json::json!({})).await
    {
        Ok(listed) => listed,
        Err(e) => {
            eprintln!("warning: the servers that links go to cannot be described: {e}");
            return;
        }
    };
    add_descriptions(services, &listed.nodes);
}

fn add_descriptions(services: &mut serde_json::Value, nodes: &[Node]) {
    let endpoints = services
        .as_array_mut()
        .into_iter()
        .flatten()
        .filter_map(|service| service["endpoints"].as_array_mut())
        .flatten();
    for endpoint in endpoints {
        let node = nodes
            .iter()
            .find(|node| endpoint["node_id"] == node.node.node_id.as_str());
        if let Some(node) = node {
            endpoint["node_description"] = serde_json::json!(node.node.description);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_remote_accepts_bracketed_ipv6() {
        let (host, port) = parse_remote("[2001:db8::1]:3000").unwrap();
        assert_eq!(host, "2001:db8::1");
        assert_eq!(port, 3000);
    }

    #[test]
    fn parse_remote_accepts_ipv4() {
        let (host, port) = parse_remote("10.0.0.1:80").unwrap();
        assert_eq!(host, "10.0.0.1");
        assert_eq!(port, 80);
    }

    #[test]
    fn parse_remote_accepts_dns_name() {
        let (host, port) = parse_remote("db.example.com:5432").unwrap();
        assert_eq!(host, "db.example.com");
        assert_eq!(port, 5432);
    }

    #[test]
    fn parse_remote_strips_optional_brackets_around_dns_name() {
        // URL-style brackets are tolerated for ergonomic consistency with
        // IPv6 input, but the OI sees the unbracketed host.
        let (host, port) = parse_remote("[host.example]:80").unwrap();
        assert_eq!(host, "host.example");
        assert_eq!(port, 80);
    }

    #[test]
    fn parse_remote_rejects_missing_port() {
        assert!(parse_remote("example.com").is_err());
    }

    #[test]
    fn parse_remote_rejects_empty_host() {
        assert!(parse_remote(":80").is_err());
    }

    #[test]
    fn parse_endpoint_reads_port_protocol_and_remote() {
        let v = parse_endpoint("5432/tcp=[2001:db8::1]:15432").unwrap();
        assert_eq!(v["service_port"], 5432);
        assert_eq!(v["protocol"], "tcp");
        assert_eq!(v["remote_host"], "2001:db8::1");
        assert_eq!(v["remote_port"], 15432);
    }

    #[test]
    fn parse_endpoint_rejects_malformed_input() {
        assert!(parse_endpoint("5432").is_err());
        assert!(parse_endpoint("5432/tcp").is_err());
        assert!(parse_endpoint("tcp=10.0.0.1:80").is_err());
        assert!(parse_endpoint("x/tcp=10.0.0.1:80").is_err());
        assert!(parse_endpoint("80/tcp=nohostport").is_err());
    }

    #[test]
    fn parse_target_site_shorthand() {
        let v = parse_target("_site/postgres-prod").unwrap();
        assert_eq!(v["kind"], "site");
        assert_eq!(v["name"], "postgres-prod");
    }

    #[test]
    fn parse_target_app_shorthand() {
        let v = parse_target("api-app/api").unwrap();
        assert_eq!(v["kind"], "app");
        assert_eq!(v["app"], "api-app");
        assert_eq!(v["service"], "api");
    }

    // spec: MADR#descriptions
    #[test]
    fn a_link_is_listed_with_the_description_of_its_node() {
        let node = |id: &str, description| {
            serde_json::json!({
                "node_id": id, "mesh_name": format!("{id}.mesh.internal"),
                "description": description, "node_type": "host_signer", "dormant": false,
            })
        };
        let mut far = node("far", Some("Central"));
        let more = serde_json::json!({
            "mesh_address": "fd6d:6573:6800::1", "route": "direct", "relays": [], "last_connected_at": null,
            "last_heard_at": null, "admitted_by": node("a", None), "admitted_by_revoked": false,
            "addresses": [],
        });
        far.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let nodes: Vec<Node> = vec![serde_json::from_value(far).unwrap()];
        let mut listed = serde_json::json!([{"endpoints": [
            {"remote_host": "192.0.2.4"}, {"node_id": "far"}, {"node_id": "gone"},
        ]}]);
        add_descriptions(&mut listed, &nodes);
        let endpoints = &listed[0]["endpoints"];
        assert_eq!(endpoints[1]["node_description"], "Central");
        for other in [&endpoints[0], &endpoints[2]] {
            assert!(other.get("node_description").is_none());
        }
    }

    #[test]
    fn parse_target_rejects_missing_slash() {
        assert!(parse_target("justaname").is_err());
    }
}
