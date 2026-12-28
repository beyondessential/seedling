//! The console address: where Tailscale Serve exposes the web interface's HTTP
//! listener on the host's tailnet.
//
// spec: HOST#console-address

use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
    path::PathBuf,
};

use futures_util::FutureExt;
use serde::Deserialize;

use super::{StatusPayload, TailscaleError, get_json, parse_identity};
use crate::{runtime::host::ConsoleSource, system::BoxFuture};

/// Tailscale Serve's configuration, as the local API reports it, reduced to
/// what the console address depends on.
#[derive(Debug, Default, Deserialize)]
pub(super) struct ServeConfig {
    /// The port handlers, by port.
    #[serde(rename = "TCP", default)]
    tcp: Option<BTreeMap<String, TcpHandler>>,
    /// The web servers, by the `<name>:<port>` they serve on.
    #[serde(rename = "Web", default)]
    web: Option<BTreeMap<String, WebServer>>,
}

#[derive(Debug, Default, Deserialize)]
struct TcpHandler {
    #[serde(rename = "HTTPS", default)]
    https: bool,
}

#[derive(Debug, Default, Deserialize)]
struct WebServer {
    /// The handlers, by the path they are mounted at.
    #[serde(rename = "Handlers", default)]
    handlers: Option<BTreeMap<String, Handler>>,
}

#[derive(Debug, Default, Deserialize)]
struct Handler {
    #[serde(rename = "Proxy", default)]
    proxy: Option<String>,
}

/// The console address, from Tailscale Serve's configuration `serve`, the host's
/// name on the tailnet `name`, and the HTTP listener addresses `listeners` the
/// connected web interfaces report.
///
/// `None` where no HTTPS handler on `name` proxies to one of `listeners`.
// spec: HOST#console-address
pub(super) fn console_address(
    serve: &ServeConfig,
    name: &str,
    listeners: &BTreeSet<SocketAddr>,
) -> Option<String> {
    let https_ports: BTreeSet<u16> = serve
        .tcp
        .iter()
        .flatten()
        .filter(|(_, handler)| handler.https)
        .filter_map(|(port, _)| port.parse().ok())
        .collect();

    let mut matching = Vec::new();
    for (served_on, server) in serve.web.iter().flatten() {
        let Some((host, port)) = served_on.rsplit_once(':') else {
            continue;
        };
        let Ok(port) = port.parse::<u16>() else {
            continue;
        };
        if !host.eq_ignore_ascii_case(name) || !https_ports.contains(&port) {
            continue;
        }
        for (mount, handler) in server.handlers.iter().flatten() {
            let Some(path) = mount.strip_prefix('/') else {
                continue;
            };
            let proxies_to_a_listener = handler
                .proxy
                .as_deref()
                .is_some_and(|target| proxies_to(target, listeners));
            if proxies_to_a_listener {
                let path = path.trim_end_matches('/');
                let path = if path.is_empty() {
                    String::new()
                } else {
                    format!("/{path}")
                };
                matching.push(format!("https://{name}:{port}{path}"));
            }
        }
    }
    matching.into_iter().min()
}

/// Whether a Tailscale Serve proxy `target` is one of `listeners`, an HTTP
/// listener, with `localhost` standing for any loopback address on its port
/// and a wildcard listener accepting any loopback target on its port.
// spec: HOST#console-address
fn proxies_to(target: &str, listeners: &BTreeSet<SocketAddr>) -> bool {
    let authority = match target.split_once("://") {
        Some(("http", rest)) => rest,
        Some(_) => return false,
        None => target,
    };
    let (authority, path) = authority
        .split_once('/')
        .map_or((authority, ""), |(authority, path)| (authority, path));
    if !path.is_empty() {
        return false;
    }
    if let Ok(address) = authority.parse::<SocketAddr>() {
        return listeners.iter().any(|l| {
            l.port() == address.port()
                && (l.ip() == address.ip()
                    || (l.ip().is_unspecified() && is_loopback(address.ip())))
        });
    }
    let Some((host, port)) = authority.rsplit_once(':') else {
        return false;
    };
    let Ok(port) = port.parse::<u16>() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return listeners
            .iter()
            .any(|l| (is_loopback(l.ip()) || l.ip().is_unspecified()) && l.port() == port);
    }
    false
}

fn is_loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

/// Where the Tailscale daemon's local API is read for the console address.
pub struct TailscaleConsole {
    socket_path: PathBuf,
}

impl TailscaleConsole {
    pub fn new(socket_path: PathBuf) -> Self {
        Self { socket_path }
    }

    /// The console address, read from the local API at `socket`.
    ///
    /// `Ok(None)` where nothing is reported to link to, or where Tailscale
    /// serves nothing that proxies to a listener; `Err` where the local API
    /// cannot be read.
    // spec: HOST#console-address
    async fn read(
        socket: PathBuf,
        listeners: BTreeSet<SocketAddr>,
    ) -> Result<Option<String>, TailscaleError> {
        if listeners.is_empty() {
            return Ok(None);
        }
        let status: StatusPayload = get_json(&socket, "/localapi/v0/status").await?;
        let identity = parse_identity(&status).ok_or_else(|| {
            TailscaleError::Decode("tailscaled reports no name for this node".to_owned())
        })?;
        if !identity.backend_running {
            return Ok(None);
        }
        let serve: Option<ServeConfig> = get_json(&socket, "/localapi/v0/serve-config").await?;
        Ok(serve.and_then(|serve| console_address(&serve, &identity.hostname, &listeners)))
    }
}

impl ConsoleSource for TailscaleConsole {
    fn console_address(
        &self,
        listeners: BTreeSet<SocketAddr>,
    ) -> BoxFuture<'static, Result<Option<String>, String>> {
        let socket = self.socket_path.clone();
        async move {
            Self::read(socket, listeners)
                .await
                .map_err(|e| e.to_string())
        }
        .boxed()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use serde_json::json;

    use super::*;

    const NAME: &str = "host.tailnet.ts.net";

    fn addrs(list: &[&str]) -> BTreeSet<SocketAddr> {
        list.iter().map(|a| a.parse().unwrap()).collect()
    }

    fn serve(value: serde_json::Value) -> ServeConfig {
        serde_json::from_value(value).unwrap()
    }

    /// A configuration serving HTTPS on 443 with `handlers`, mount path to
    /// proxy target.
    fn https_on_443(handlers: &[(&str, &str)]) -> ServeConfig {
        let handlers: serde_json::Map<_, _> = handlers
            .iter()
            .map(|(path, proxy)| ((*path).to_owned(), json!({ "Proxy": proxy })))
            .collect();
        serve(json!({
            "TCP": { "443": { "HTTPS": true } },
            "Web": { format!("{NAME}:443"): { "Handlers": handlers } },
        }))
    }

    // spec: HOST#console-address
    #[test]
    fn a_handler_proxying_to_a_reported_address_gives_the_console_address() {
        let config = https_on_443(&[("/", "http://127.0.0.1:7894")]);
        assert_eq!(
            console_address(&config, NAME, &addrs(&["127.0.0.1:7894"])),
            Some("https://host.tailnet.ts.net:443".to_owned())
        );
    }

    // spec: HOST#console-address
    #[test]
    fn the_address_has_the_handlers_port_and_its_mount_path_without_a_trailing_slash() {
        let config = serve(json!({
            "TCP": { "8443": { "HTTPS": true } },
            "Web": { format!("{NAME}:8443"): { "Handlers": {
                "/console/": { "Proxy": "http://127.0.0.1:7894" },
            } } },
        }));
        assert_eq!(
            console_address(&config, NAME, &addrs(&["127.0.0.1:7894"])),
            Some("https://host.tailnet.ts.net:8443/console".to_owned())
        );
    }

    // spec: HOST#console-address
    #[test]
    fn localhost_matches_a_reported_loopback_address_on_the_same_port() {
        let config = https_on_443(&[("/", "http://localhost:7894")]);
        for listeners in [
            &["127.0.0.1:7894"][..],
            &["[::1]:7894"],
            &["127.0.0.2:7894"],
        ] {
            assert_eq!(
                console_address(&config, NAME, &addrs(listeners)),
                Some("https://host.tailnet.ts.net:443".to_owned()),
                "{listeners:?}"
            );
        }
    }

    // spec: HOST#console-address
    #[test]
    fn localhost_does_not_match_another_port_or_an_address_that_is_not_loopback() {
        let config = https_on_443(&[("/", "http://localhost:7894")]);
        for listeners in [
            &["127.0.0.1:7895"][..],
            &["100.64.0.5:7894"],
            &["0.0.0.0:7895"],
            &[],
        ] {
            assert_eq!(
                console_address(&config, NAME, &addrs(listeners)),
                None,
                "{listeners:?}"
            );
        }
    }

    // spec: HOST#console-address
    #[test]
    fn a_wildcard_listener_matches_a_loopback_target_on_its_port() {
        for target in [
            "http://localhost:7894",
            "http://127.0.0.1:7894",
            "http://[::1]:7894",
        ] {
            let config = https_on_443(&[("/", target)]);
            for listeners in [&["0.0.0.0:7894"][..], &["[::]:7894"]] {
                assert_eq!(
                    console_address(&config, NAME, &addrs(listeners)),
                    Some("https://host.tailnet.ts.net:443".to_owned()),
                    "{target} {listeners:?}"
                );
            }
        }
        let elsewhere = https_on_443(&[("/", "http://100.64.0.5:7894")]);
        assert_eq!(
            console_address(&elsewhere, NAME, &addrs(&["0.0.0.0:7894"])),
            None
        );
    }

    // spec: HOST#console-address
    #[test]
    fn an_address_target_matches_only_that_address_and_port() {
        let config = https_on_443(&[("/", "http://[::1]:7894")]);
        assert_eq!(
            console_address(&config, NAME, &addrs(&["127.0.0.1:7894"])),
            None
        );
        assert_eq!(
            console_address(&config, NAME, &addrs(&["[::1]:7895"])),
            None
        );
        assert!(console_address(&config, NAME, &addrs(&["[::1]:7894"])).is_some());
    }

    // spec: HOST#console-address
    #[test]
    fn where_several_handlers_match_the_first_url_in_byte_order_is_taken() {
        let config = serve(json!({
            "TCP": { "443": { "HTTPS": true }, "8443": { "HTTPS": true } },
            "Web": {
                format!("{NAME}:8443"): { "Handlers": {
                    "/": { "Proxy": "http://127.0.0.1:7894" },
                } },
                format!("{NAME}:443"): { "Handlers": {
                    "/z": { "Proxy": "http://127.0.0.1:7894" },
                    "/b": { "Proxy": "http://localhost:7894" },
                    "/a": { "Proxy": "http://127.0.0.1:1" },
                } },
            },
        }));
        assert_eq!(
            console_address(&config, NAME, &addrs(&["127.0.0.1:7894"])),
            Some("https://host.tailnet.ts.net:443/b".to_owned())
        );
    }

    // spec: HOST#console-address
    #[test]
    fn a_handler_on_a_port_that_is_not_https_is_not_one() {
        let plain = serve(json!({
            "TCP": { "80": { "HTTP": true } },
            "Web": { format!("{NAME}:80"): { "Handlers": {
                "/": { "Proxy": "http://127.0.0.1:7894" },
            } } },
        }));
        let unlisted = serve(json!({
            "Web": { format!("{NAME}:443"): { "Handlers": {
                "/": { "Proxy": "http://127.0.0.1:7894" },
            } } },
        }));
        for config in [plain, unlisted] {
            assert_eq!(
                console_address(&config, NAME, &addrs(&["127.0.0.1:7894"])),
                None
            );
        }
    }

    // spec: HOST#console-address
    #[test]
    fn handlers_that_do_not_proxy_to_a_listener_or_serve_another_name_are_ignored() {
        let listeners = addrs(&["127.0.0.1:7894"]);
        let serving = |target: serde_json::Value| {
            serve(json!({
                "TCP": { "443": { "HTTPS": true } },
                "Web": { format!("{NAME}:443"): { "Handlers": { "/": target } } },
            }))
        };
        for target in [
            json!({ "Text": "hello" }),
            json!({ "Path": "/srv" }),
            json!({ "Redirect": "https://example.com" }),
            json!({ "Proxy": "https://127.0.0.1:7894" }),
            json!({ "Proxy": "http://127.0.0.1:7894/app" }),
            json!({ "Proxy": "http://example.com:7894" }),
            json!({ "Proxy": "127.0.0.1" }),
            json!({ "Proxy": "http://127.0.0.1:notaport" }),
        ] {
            assert_eq!(
                console_address(&serving(target.clone()), NAME, &listeners),
                None,
                "{target}"
            );
        }

        let other_name = serve(json!({
            "TCP": { "443": { "HTTPS": true } },
            "Web": { "other.tailnet.ts.net:443": { "Handlers": {
                "/": { "Proxy": "http://127.0.0.1:7894" },
            } } },
        }));
        assert_eq!(console_address(&other_name, NAME, &listeners), None);
    }

    // spec: HOST#console-address
    #[test]
    fn an_empty_or_null_configuration_gives_none() {
        let listeners = addrs(&["127.0.0.1:7894"]);
        assert_eq!(console_address(&serve(json!({})), NAME, &listeners), None);
        assert_eq!(
            console_address(
                &serve(json!({ "TCP": null, "Web": null })),
                NAME,
                &listeners
            ),
            None
        );
    }

    /// A stand-in for tailscaled's local API on a Unix socket, answering the
    /// status and serve configuration reads with the given bodies.
    #[cfg(unix)]
    pub(in crate::runtime::tailscale) mod local_api {
        use std::path::Path;

        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::UnixListener,
        };

        pub fn serve(
            socket: &Path,
            status: &'static str,
            serve_config: &'static str,
        ) -> tokio::task::JoinHandle<()> {
            let listener = UnixListener::bind(socket).unwrap();
            tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        return;
                    };
                    tokio::spawn(async move {
                        let mut request = Vec::new();
                        let mut chunk = [0u8; 1024];
                        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                            match stream.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => request.extend_from_slice(&chunk[..n]),
                            }
                        }
                        let request = String::from_utf8_lossy(&request);
                        let (code, body) = if request.starts_with("GET /localapi/v0/status ") {
                            ("200 OK", status)
                        } else if request.starts_with("GET /localapi/v0/serve-config ") {
                            ("200 OK", serve_config)
                        } else {
                            ("404 Not Found", "{}")
                        };
                        let response = format!(
                            "HTTP/1.1 {code}\r\ncontent-type: application/json\r\n\
                             content-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    });
                }
            })
        }
    }

    #[cfg(unix)]
    const STATUS: &str = r#"{
        "BackendState": "Running",
        "Self": { "ID": "n-1", "DNSName": "host.tailnet.ts.net." }
    }"#;
    #[cfg(unix)]
    const SERVE: &str = r#"{
        "TCP": { "443": { "HTTPS": true } },
        "Web": { "host.tailnet.ts.net:443": { "Handlers": {
            "/": { "Proxy": "http://127.0.0.1:7894" }
        } } }
    }"#;

    // spec: HOST#console-address
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_live_read_names_the_host_by_its_tailnet_name_and_finds_the_handler() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("tailscaled.sock");
        let api = local_api::serve(&socket, STATUS, SERVE);

        let source = TailscaleConsole::new(socket);
        assert_eq!(
            source.console_address(addrs(&["127.0.0.1:7894"])).await,
            Ok(Some("https://host.tailnet.ts.net:443".to_owned()))
        );
        assert_eq!(
            source.console_address(addrs(&["127.0.0.1:1"])).await,
            Ok(None),
            "no handler matches"
        );
        api.abort();
    }

    // spec: HOST#console-address
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn without_a_connected_web_interface_nothing_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let source = TailscaleConsole::new(dir.path().join("no-such.sock"));
        assert_eq!(source.console_address(BTreeSet::new()).await, Ok(None));
    }

    // spec: HOST#console-address
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_local_api_that_cannot_be_reached_is_an_error_not_an_absent_address() {
        let dir = tempfile::tempdir().unwrap();
        let source = TailscaleConsole::new(dir.path().join("no-such.sock"));
        assert!(
            source
                .console_address(addrs(&["127.0.0.1:7894"]))
                .await
                .is_err()
        );
    }

    // spec: HOST#console-address
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_local_api_that_cannot_be_read_is_an_error_not_an_absent_address() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("broken.sock");
        let api = local_api::serve(&socket, STATUS, "not json");
        let source = TailscaleConsole::new(socket);
        assert!(
            source
                .console_address(addrs(&["127.0.0.1:7894"]))
                .await
                .is_err()
        );
        api.abort();
    }

    // spec: HOST#console-address
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_logged_out_node_has_no_console_address() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("tailscaled.sock");
        let api = local_api::serve(
            &socket,
            r#"{ "BackendState": "NeedsLogin", "Self": { "ID": "n-1", "DNSName": "host.ts.net." } }"#,
            SERVE,
        );
        let source = TailscaleConsole::new(socket);
        assert_eq!(
            source.console_address(addrs(&["127.0.0.1:7894"])).await,
            Ok(None)
        );
        api.abort();
    }
}
