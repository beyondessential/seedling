use super::config::build_caddy_config;
use crate::system::translate::proxy::build_proxy_config;
use crate::system::types::{
    HttpRedirect, ProxyConfig, ProxyListener, ProxyListenerProto, ProxyRoute, ProxyRouteHandler,
    RedirectSegment, RouteRateLimit, RouteZone, VirtualHost,
};

fn default_proxy() -> crate::system::types::RouteProxy {
    crate::system::types::RouteProxy::unlimited(crate::defs::service::ResolvedRouteProxy::default())
}

fn http_vhost(hostname: &str, upstream: &str) -> VirtualHost {
    VirtualHost {
        hostname: hostname.to_string(),
        tls_acme: false,
        port: 80,
        redirect: None,
        routes: vec![ProxyRoute {
            prefix: "/".to_string(),
            handler: ProxyRouteHandler::ReverseProxy {
                upstreams: vec![format!("http://{upstream}")],
                proxy: Box::new(default_proxy()),
            },
        }],
    }
}

fn https_vhost(hostname: &str, upstream: &str) -> VirtualHost {
    VirtualHost {
        hostname: hostname.to_string(),
        tls_acme: true,
        port: 443,
        redirect: Some(HttpRedirect {
            from_port: 80,
            to_port: 443,
            code: 308,
        }),
        routes: vec![ProxyRoute {
            prefix: "/".to_string(),
            handler: ProxyRouteHandler::ReverseProxy {
                upstreams: vec![format!("http://{upstream}")],
                proxy: Box::new(default_proxy()),
            },
        }],
    }
}

#[test]
fn empty_config_produces_empty_servers() {
    let config = ProxyConfig::default();
    let json = build_caddy_config(&config);
    let servers = &json["apps"]["http"]["servers"];
    assert!(servers.as_object().is_none_or(|m| m.is_empty()));
}

#[test]
fn http_only_vhost_goes_in_http_server() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 80,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![http_vhost("example.com", "[fd5e::1]:3000")],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let servers = &json["apps"]["http"]["servers"];
    assert!(servers["seedling_http_80"].is_object());
    assert!(servers["seedling_https_443"].is_null());
}

#[test]
fn https_vhost_goes_in_https_server_redirect_in_http() {
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Https,
            },
            ProxyListener {
                port: 80,
                proto: ProxyListenerProto::Http,
            },
        ],
        virtual_hosts: vec![https_vhost("example.com", "[fd5e::1]:3000")],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let servers = &json["apps"]["http"]["servers"];
    assert!(
        servers["seedling_https_443"].is_object(),
        "missing https server"
    );
    assert!(
        servers["seedling_http_80"].is_object(),
        "missing http server"
    );

    // https server should have proxy routes
    let https_routes = &servers["seedling_https_443"]["routes"];
    assert!(https_routes.as_array().is_some_and(|r| !r.is_empty()));

    // http server should have redirect route
    let http_routes = &servers["seedling_http_80"]["routes"];
    let redirect = &http_routes[0];
    assert_eq!(redirect["handle"][0]["handler"], "static_response");
    assert_eq!(redirect["handle"][0]["status_code"], 308);
}

// spec: TLS#acme-dns-01-issuance
// spec: TLS#policies
#[test]
fn tls_acme_subjects_appear_in_automation() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![VirtualHost {
            hostname: "secure.example.com".to_string(),
            tls_acme: true,
            port: 443,
            redirect: None,
            routes: vec![ProxyRoute {
                prefix: "/".to_string(),
                handler: ProxyRouteHandler::ReverseProxy {
                    upstreams: vec!["http://[fd5e::1]:3000".to_string()],
                    proxy: Box::new(default_proxy()),
                },
            }],
        }],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let subjects = &json["apps"]["tls"]["automation"]["policies"][0]["subjects"];
    assert_eq!(subjects[0], "secure.example.com");
}

// spec: RT#certificate-warming
#[test]
fn warm_cert_only_emits_certificates_automate_and_policy() {
    let mut config = ProxyConfig::default();
    config
        .warm_cert_hostnames
        .insert("warm.example.com".to_string());
    let json = build_caddy_config(&config);

    // No HTTP server is created — there are no routes.
    assert!(
        json["apps"]["http"]["servers"]
            .as_object()
            .is_none_or(|m| m.is_empty())
    );

    // The hostname appears in both the automation policy and certificates.automate.
    let subjects = &json["apps"]["tls"]["automation"]["policies"][0]["subjects"];
    assert_eq!(subjects[0], "warm.example.com");
    let automate = &json["apps"]["tls"]["certificates"]["automate"];
    assert_eq!(automate[0], "warm.example.com");
}

// spec: RT#certificate-warming
#[test]
fn warm_cert_skipped_when_already_routed() {
    let mut config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![VirtualHost {
            hostname: "shared.example.com".to_string(),
            tls_acme: true,
            port: 443,
            redirect: None,
            routes: vec![ProxyRoute {
                prefix: "/".to_string(),
                handler: ProxyRouteHandler::ReverseProxy {
                    upstreams: vec!["http://[fd5e::1]:3000".to_string()],
                    proxy: Box::new(default_proxy()),
                },
            }],
        }],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    // Asking to warm a hostname that's already routed should be a no-op
    // (the hostname is already covered by lazy acquisition via the server block).
    config
        .warm_cert_hostnames
        .insert("shared.example.com".to_string());
    let json = build_caddy_config(&config);

    // Subjects appear once in the policy.
    let subjects = json["apps"]["tls"]["automation"]["policies"][0]["subjects"]
        .as_array()
        .expect("subjects array")
        .iter()
        .filter(|s| s.as_str() == Some("shared.example.com"))
        .count();
    assert_eq!(subjects, 1, "subject should not be duplicated");

    // certificates.automate is absent (or doesn't include the routed hostname).
    let automate = &json["apps"]["tls"]["certificates"];
    assert!(
        automate.is_null(),
        "certificates.automate should not be set when all warm hostnames are already routed"
    );
}

#[test]
fn dial_strips_http_scheme() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![VirtualHost {
            hostname: "x.com".to_string(),
            tls_acme: true,
            port: 443,
            redirect: None,
            routes: vec![ProxyRoute {
                prefix: "/".to_string(),
                handler: ProxyRouteHandler::ReverseProxy {
                    upstreams: vec!["http://[fd5e:ed12:3456:0100::3]:3000".to_string()],
                    proxy: Box::new(default_proxy()),
                },
            }],
        }],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let handle = json["apps"]["http"]["servers"]["seedling_https_443"]["routes"][0]["handle"]
        .as_array()
        .expect("a handler chain");
    let dial = &handler(handle, "reverse_proxy")["upstreams"][0]["dial"];
    assert_eq!(dial, "[fd5e:ed12:3456:0100::3]:3000");
}

#[test]
fn https_server_includes_quic_listener() {
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Https,
            },
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Quic,
            },
        ],
        virtual_hosts: vec![VirtualHost {
            hostname: "h3.example.com".to_string(),
            tls_acme: true,
            port: 443,
            redirect: None,
            routes: vec![ProxyRoute {
                prefix: "/".to_string(),
                handler: ProxyRouteHandler::ReverseProxy {
                    upstreams: vec!["http://[fd5e::1]:3000".to_string()],
                    proxy: Box::new(default_proxy()),
                },
            }],
        }],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let listen = &json["apps"]["http"]["servers"]["seedling_https_443"]["listen"];
    let listen_strs: Vec<&str> = listen
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(listen_strs.contains(&":443"));
    assert_eq!(
        listen_strs.len(),
        1,
        "QUIC port duplicates HTTPS port, dedup should collapse them"
    );
}

// spec: TLS#serving
// spec: CHAIN#default-chain
#[test]
fn cert_endpoint_url_is_emitted_inside_automation_policy() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![https_vhost("example.com", "[fd5e::1]:3000")],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: Some("http://[fd5e::ff:1]:8443/get".to_string()),
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    // Per Caddy's schema, get_certificate is a per-policy field, not
    // a top-level tls.certificates field.
    let policy = &json["apps"]["tls"]["automation"]["policies"][0];
    let getters = &policy["get_certificate"];
    let arr = getters
        .as_array()
        .expect("get_certificate must be an array");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["via"], "http");
    assert_eq!(arr[0]["url"], "http://[fd5e::ff:1]:8443/get");
    assert_eq!(policy["subjects"][0], "example.com");
    // For the public bucket we do NOT pin `issuers`: Caddy's default
    // chain (ACME) is correct here. The internal bucket pins
    // `issuers: [{module: internal}]`; see the dedicated test.
    assert!(
        policy["issuers"].is_null(),
        "issuers must be left unset on the public policy so the default ACME chain applies"
    );
    assert!(
        json["apps"]["tls"]["certificates"]["get_certificate"].is_null(),
        "get_certificate must not appear under tls.certificates"
    );
}

// spec: CHAIN#default-chain
#[test]
fn internal_hostnames_pin_caddy_internal_issuer() {
    // `node.localhost` cannot be issued by a public CA. With a single
    // unpinned policy Caddy would fail with
    // "subject does not qualify for a public certificate"; splitting the
    // policy so that internal hostnames carry an explicit `internal`
    // issuer is what makes Caddy reach for its self-signed CA instead.
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![
            https_vhost("public.example.com", "[fd5e::1]:3000"),
            https_vhost("node.localhost", "[fd5e::1]:3001"),
        ],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let policies = json["apps"]["tls"]["automation"]["policies"]
        .as_array()
        .expect("policies array");
    assert_eq!(policies.len(), 2, "one policy per bucket");

    let public = policies
        .iter()
        .find(|p| p["subjects"].as_array().unwrap()[0] == "public.example.com")
        .expect("public policy");
    assert!(
        public["issuers"].is_null(),
        "public bucket leaves issuers unset"
    );

    let internal = policies
        .iter()
        .find(|p| p["subjects"].as_array().unwrap()[0] == "node.localhost")
        .expect("internal policy");
    let issuers = internal["issuers"].as_array().expect("issuers array");
    assert_eq!(issuers.len(), 1);
    assert_eq!(issuers[0]["module"], "internal");
}

// spec: CHAIN#default-chain
#[test]
fn only_internal_hostnames_emit_just_internal_policy() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![https_vhost("node.localhost", "[fd5e::1]:3000")],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let policies = json["apps"]["tls"]["automation"]["policies"]
        .as_array()
        .expect("policies array");
    assert_eq!(policies.len(), 1, "one bucket only");
    assert_eq!(policies[0]["issuers"][0]["module"], "internal");
    assert_eq!(policies[0]["subjects"][0], "node.localhost");
}

// spec: PRX#route-emission
#[test]
fn vhost_with_multiple_prefixes_emits_per_prefix_routes_longest_first() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![VirtualHost {
            hostname: "example.com".to_string(),
            tls_acme: true,
            port: 443,
            redirect: None,
            // Caddy is order-sensitive within a server's routes; the
            // builder must emit `/api` before `/` so the API path matches
            // first. We assert that order regardless of how the input
            // was constructed.
            routes: vec![
                ProxyRoute {
                    prefix: "/".to_string(),
                    handler: ProxyRouteHandler::ReverseProxy {
                        upstreams: vec!["http://[fd5e::1]:3000".to_string()],
                        proxy: Box::new(default_proxy()),
                    },
                },
                ProxyRoute {
                    prefix: "/api".to_string(),
                    handler: ProxyRouteHandler::ReverseProxy {
                        upstreams: vec!["http://[fd5e::2]:3000".to_string()],
                        proxy: Box::new(default_proxy()),
                    },
                },
            ],
        }],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let routes = own_routes(&json["apps"]["http"]["servers"]["seedling_https_443"]);
    assert_eq!(routes.len(), 2);
    // Each route's match should carry the right host + path.
    assert_eq!(routes[0]["match"][0]["path"][0], "/api*");
    assert_eq!(routes[0]["match"][0]["host"][0], "example.com");
    // `/` route has no `path` matcher (just host).
    assert_eq!(routes[1]["match"][0]["host"][0], "example.com");
    assert!(routes[1]["match"][0]["path"].is_null());
}

#[test]
fn cert_endpoint_url_without_subjects_emits_no_tls_app() {
    // Without any TLS-terminating vhosts there is no automation policy
    // to attach get_certificate to and no SNI traffic to serve, so the
    // tls app is omitted entirely. Once an ingress declares a hostname
    // the next reconciler tick rebuilds the config with the policy +
    // get_certificate wired in.
    let config = ProxyConfig {
        listeners: vec![],
        virtual_hosts: vec![],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: Some("http://[fd5e::ff:1]:8443/get".to_string()),
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    assert!(json["apps"]["tls"].is_null());
}

fn tls_route(port: u16, hostname: &str, upstream: &str) -> crate::system::types::L4Route {
    crate::system::types::L4Route {
        port,
        proto: crate::system::types::L4Proto::Tcp,
        upstreams: vec![upstream.to_string()],
        http_service: None,
        terminate_tls: true,
        hostname: Some(hostname.to_string()),
    }
}

fn pass_through_route(
    port: u16,
    proto: crate::system::types::L4Proto,
    upstream: &str,
) -> crate::system::types::L4Route {
    crate::system::types::L4Route {
        port,
        proto,
        upstreams: vec![upstream.to_string()],
        http_service: None,
        terminate_tls: false,
        hostname: None,
    }
}

fn dtls_route(port: u16, hostname: &str) -> crate::system::types::DtlsRoute {
    crate::system::types::DtlsRoute {
        port,
        hostname: hostname.to_string(),
        upstream: "[fd5e::9]:5684".to_string(),
        ingress: format!("{hostname}:{port}"),
    }
}

// spec: ING#termination
#[test]
fn an_l4_route_terminating_tls_runs_the_tls_handler_before_the_proxy() {
    let config = ProxyConfig {
        l4_routes: vec![tls_route(5432, "db.example.com", "[fd5e::1]:5432")],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let route = &json["apps"]["layer4"]["servers"]["l4_tcp_5432"]["routes"][0];
    assert_eq!(route["handle"][0]["handler"], "tls");
    assert_eq!(route["handle"][1]["handler"], "proxy");
}

// spec: ING#termination
#[test]
fn a_tls_route_accepts_both_tls_versions_by_name() {
    let config = ProxyConfig {
        l4_routes: vec![tls_route(5432, "db.example.com", "[fd5e::1]:5432")],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let handler = &json["apps"]["layer4"]["servers"]["l4_tcp_5432"]["routes"][0]["handle"][0];
    let policy = &handler["connection_policies"][0];
    assert_eq!(policy["protocol_min"], "tls1.2");
    assert_eq!(policy["protocol_max"], "tls1.3");
}

// spec: PRX#shared-ports
#[test]
fn a_lone_tls_route_answers_only_to_its_own_hostname() {
    let config = ProxyConfig {
        l4_routes: vec![tls_route(5432, "db.example.com", "[fd5e::1]:5432")],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let routes = json["apps"]["layer4"]["servers"]["l4_tcp_5432"]["routes"]
        .as_array()
        .unwrap();
    assert_eq!(routes.len(), 1, "no route to catch a handshake naming none");
    assert_eq!(routes[0]["match"][0]["tls"]["sni"][0], "db.example.com");
}

// spec: PRX#shared-ports
#[test]
fn tls_routes_for_different_hostnames_share_a_port_by_sni() {
    let config = ProxyConfig {
        l4_routes: vec![
            tls_route(5432, "a.example.com", "[fd5e::1]:5432"),
            tls_route(5432, "b.example.com", "[fd5e::2]:5432"),
        ],
        ..Default::default()
    };
    assert!(
        super::config::render(&config)
            .conflicting_binds()
            .is_empty()
    );
    let json = build_caddy_config(&config);
    let servers = json["apps"]["layer4"]["servers"].as_object().unwrap();
    assert_eq!(servers.len(), 1, "one server for the port");
    let routes = servers["l4_tcp_5432"]["routes"].as_array().unwrap();
    let snis: Vec<_> = routes
        .iter()
        .map(|r| r["match"][0]["tls"]["sni"][0].as_str().unwrap())
        .collect();
    assert_eq!(snis, ["a.example.com", "b.example.com"]);
    assert_eq!(
        routes[1]["handle"][1]["upstreams"][0]["dial"][0],
        "[fd5e::2]:5432"
    );
}

// spec: PRX#shared-ports
#[test]
fn a_tls_route_beside_an_https_server_is_wrapped_ahead_of_its_tls() {
    let mut https = https_vhost("web.example.com", "[fd5e::1]:8080");
    https.redirect = None;
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Https,
            },
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Quic,
            },
        ],
        virtual_hosts: vec![https],
        l4_routes: vec![tls_route(443, "db.example.com", "[fd5e::2]:5432")],
        ..Default::default()
    };
    assert!(
        super::config::render(&config)
            .conflicting_binds()
            .is_empty()
    );
    let json = build_caddy_config(&config);
    assert!(
        json["apps"]["layer4"].is_null(),
        "the HTTPS server takes the port, so no layer 4 server binds it"
    );
    let server = &json["apps"]["http"]["servers"]["seedling_https_443"];
    let wrappers = server["listener_wrappers"].as_array().unwrap();
    assert_eq!(wrappers[0]["wrapper"], "layer4");
    assert_eq!(
        wrappers[1]["wrapper"], "tls",
        "named, so the layer 4 module reads the hello and not ciphertext"
    );
    let route = &wrappers[0]["routes"][0];
    assert_eq!(route["match"][0]["tls"]["sni"][0], "db.example.com");
    assert_eq!(route["handle"][0]["handler"], "tls");
    assert_eq!(
        route["handle"][1]["upstreams"][0]["dial"][0],
        "[fd5e::2]:5432"
    );
}

// spec: ING#termination
#[test]
fn an_https_server_accepts_both_tls_versions_by_name() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![https_vhost("web.example.com", "[fd5e::1]:8080")],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let policy =
        &json["apps"]["http"]["servers"]["seedling_https_443"]["tls_connection_policies"][0];
    assert_eq!(policy["protocol_min"], "tls1.2");
    assert_eq!(policy["protocol_max"], "tls1.3");
    assert!(
        json["apps"]["http"]["servers"]["seedling_https_443"]["listener_wrappers"].is_null(),
        "nothing shares the port, so nothing reads the hello ahead of it"
    );
}

// spec: PRX#dtls-terminating-ingresses
#[test]
fn a_dtls_route_is_emitted_as_a_server_of_the_dtls_app_and_not_of_layer4() {
    let config = ProxyConfig {
        dtls_routes: vec![dtls_route(5684, "voip.example.com")],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    assert!(json["apps"]["layer4"].is_null());
    let server = &json["apps"]["seedling_dtls"]["servers"]["dtls_5684"];
    assert_eq!(server["listen"][0], ":5684");
    assert_eq!(server["hostname"], "voip.example.com");
    assert_eq!(server["upstream"], "[fd5e::9]:5684");
    assert_eq!(server["ingress"], "voip.example.com:5684");
}

// spec: PRX#dtls-terminating-ingresses
#[test]
fn no_dtls_routes_means_no_dtls_app() {
    let json = build_caddy_config(&ProxyConfig::default());
    assert!(json["apps"]["seedling_dtls"].is_null());
}

// spec: PRX#shared-ports
#[test]
fn dtls_beside_pass_through_udp_is_reported_as_a_double_bind() {
    use crate::system::types::L4Proto;

    let config = ProxyConfig {
        l4_routes: vec![pass_through_route(5684, L4Proto::Udp, "[fd5e::1]:5684")],
        dtls_routes: vec![dtls_route(5684, "voip.example.com")],
        ..Default::default()
    };
    let conflicts = super::config::render(&config).conflicting_binds();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].to_string(), "udp/5684");
}

// spec: PRX#shared-ports
#[test]
fn dtls_beside_http3_is_reported_as_a_double_bind() {
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Https,
            },
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Quic,
            },
        ],
        virtual_hosts: vec![https_vhost("web.example.com", "[fd5e::1]:8080")],
        dtls_routes: vec![dtls_route(443, "voip.example.com")],
        ..Default::default()
    };
    let conflicts = super::config::render(&config).conflicting_binds();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].to_string(), "udp/443");
}

// spec: PRX#shared-ports
#[test]
fn pass_through_beside_a_tls_route_is_reported_as_a_double_bind() {
    use crate::system::types::L4Proto;

    // Both routes are rendered into one server per port and transport, so the
    // double bind that matters is against an HTTP server on that port.
    let mut plain = http_vhost("plain.example.com", "[fd5e::1]:8080");
    plain.port = 5432;
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 5432,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![plain],
        l4_routes: vec![pass_through_route(5432, L4Proto::Tcp, "[fd5e::2]:5432")],
        ..Default::default()
    };
    let conflicts = super::config::render(&config).conflicting_binds();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].to_string(), "tcp/5432");
}

#[test]
fn l4_routes_emit_layer4_servers_per_port_and_proto() {
    use crate::system::types::{L4Proto, L4Route};

    let config = ProxyConfig {
        listeners: vec![],
        virtual_hosts: vec![],
        l4_routes: vec![
            L4Route {
                port: 5432,
                proto: L4Proto::Tcp,
                upstreams: vec!["[fd5e::1]:5432".to_string()],
                http_service: None,
                terminate_tls: false,
                hostname: None,
            },
            L4Route {
                port: 514,
                proto: L4Proto::Udp,
                upstreams: vec!["[fd5e::2]:514".to_string(), "[fd5e::3]:514".to_string()],
                http_service: None,
                terminate_tls: false,
                hostname: None,
            },
        ],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);

    let tcp = &json["apps"]["layer4"]["servers"]["l4_tcp_5432"];
    assert_eq!(tcp["listen"][0], "tcp/:5432");
    assert_eq!(
        tcp["routes"][0]["handle"][0]["handler"], "proxy",
        "layer4 uses the generic proxy handler"
    );
    assert_eq!(
        tcp["routes"][0]["handle"][0]["upstreams"][0]["dial"][0],
        "[fd5e::1]:5432"
    );

    assert_eq!(
        tcp["routes"][0]["handle"].as_array().unwrap().len(),
        1,
        "a route that terminates nothing passes the stream through"
    );

    let udp = &json["apps"]["layer4"]["servers"]["l4_udp_514"];
    assert_eq!(udp["listen"][0], "udp/:514");
    let upstreams = udp["routes"][0]["handle"][0]["upstreams"]
        .as_array()
        .expect("upstreams array");
    assert_eq!(upstreams.len(), 2);
}

#[test]
fn no_l4_routes_means_no_layer4_app() {
    let json = build_caddy_config(&ProxyConfig::default());
    assert!(json["apps"]["layer4"].is_null());
}

// spec: SITE#attachments
#[test]
fn redirect_handler_emits_static_response_with_and_without_path_preservation() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![VirtualHost {
            hostname: "old.example.com".to_string(),
            tls_acme: true,
            port: 443,
            redirect: None,
            routes: vec![
                ProxyRoute {
                    prefix: "/".to_string(),
                    handler: ProxyRouteHandler::Redirect {
                        url: "https://new.example.com/".to_string(),
                        code: 308,
                        preserve_path: true,
                    },
                },
                ProxyRoute {
                    prefix: "/legacy".to_string(),
                    handler: ProxyRouteHandler::Redirect {
                        url: "https://archive.example.com/page".to_string(),
                        code: 302,
                        preserve_path: false,
                    },
                },
            ],
        }],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let routes = json["apps"]["http"]["servers"]["seedling_https_443"]["routes"]
        .as_array()
        .expect("routes");

    // Longest prefix first: /legacy before /.
    let legacy = &routes[0]["handle"][0];
    assert_eq!(legacy["handler"], "static_response");
    assert_eq!(legacy["status_code"], 302);
    assert_eq!(
        legacy["headers"]["Location"][0], "https://archive.example.com/page",
        "verbatim redirect must not append the request path"
    );

    let root = &routes[1]["handle"][0];
    assert_eq!(root["status_code"], 308);
    assert_eq!(
        root["headers"]["Location"][0], "https://new.example.com{http.request.uri}",
        "path-preserving redirect appends the request URI after trimming the trailing slash"
    );
}

// spec: ING#redirect-to-https
#[test]
fn http_to_https_redirect_targets_nonstandard_https_port() {
    let mut vhost = https_vhost("example.com", "[fd5e::1]:3000");
    vhost.port = 8443;
    vhost.redirect = Some(HttpRedirect {
        from_port: 8080,
        to_port: 8443,
        code: 308,
    });
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 8443,
                proto: ProxyListenerProto::Https,
            },
            ProxyListener {
                port: 8080,
                proto: ProxyListenerProto::Http,
            },
        ],
        virtual_hosts: vec![vhost],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let redirect = &json["apps"]["http"]["servers"]["seedling_http_8080"]["routes"][0]["handle"][0];
    assert_eq!(
        redirect["headers"]["Location"][0],
        "https://{http.request.host}:8443{http.request.uri}"
    );
}

fn redirecting_tls_ingress(hostname: &str, port: u16) -> crate::defs::ingress::IngressDef {
    use crate::defs::{
        Port,
        ingress::{HttpTermination, RedirectDef},
    };
    crate::defs::ingress::IngressDef {
        hostname: hostname.to_string(),
        port: Port::new(i64::from(port)).unwrap(),
        tls: true,
        dtls: false,
        http_terminate: Some(HttpTermination::Http1),
        redirect: Some(RedirectDef {
            port: Port::new(80).unwrap(),
            code: 307,
        }),
        description: None,
        canopy_type: None,
    }
}

// spec: ING#redirect-to-https
// The redirect used to target the node's lowest HTTPS port, which sent the
// 8443 hostname's clients to 443 and only worked because the TLS server
// happened to serve every hostname on every port.
#[test]
fn each_redirect_targets_its_own_ingress_port() {
    let config = build_proxy_config(
        &[
            (
                redirecting_tls_ingress("low.example.com", 443),
                service_upstream(3000),
            ),
            (
                redirecting_tls_ingress("high.example.com", 8443),
                service_upstream(3001),
            ),
        ],
        &[],
    );
    let json = build_caddy_config(&config);
    let routes = json["apps"]["http"]["servers"]["seedling_http_80"]["routes"]
        .as_array()
        .expect("the plaintext server has the redirects");

    let location_for = |host: &str| {
        routes
            .iter()
            .find(|r| r["match"][0]["host"][0] == host)
            .map(|r| r["handle"][0]["headers"]["Location"][0].clone())
            .unwrap_or_else(|| panic!("no redirect for {host}"))
    };
    assert_eq!(
        location_for("low.example.com"),
        "https://{http.request.host}{http.request.uri}"
    );
    assert_eq!(
        location_for("high.example.com"),
        "https://{http.request.host}:8443{http.request.uri}"
    );
}

// ── Plaintext ingress serving ────────────────────────────────────────────────

fn plaintext_ingress(hostname: &str, port: u16) -> crate::defs::ingress::IngressDef {
    use crate::defs::{Port, ingress::HttpTermination};
    // The shape reconcile::site_proxy builds for an HTTP attachment on a site
    // ingress whose TLS provisioning mode is `none`.
    crate::defs::ingress::IngressDef {
        hostname: hostname.to_string(),
        port: Port::new(i64::from(port)).unwrap(),
        tls: false,
        dtls: false,
        http_terminate: Some(HttpTermination::Http1),
        redirect: None,
        description: None,
        canopy_type: None,
    }
}

fn service_upstream(port: u16) -> crate::system::translate::proxy::ServiceUpstream {
    crate::system::translate::proxy::ServiceUpstream {
        routes: vec![crate::system::translate::proxy::HttpForwardRoute {
            prefix: "/".to_owned(),
            upstreams: vec![format!("[fd5e:ed12:3456:200::1]:{port}")],
            proxy: default_proxy(),
        }],
        redirects: vec![],
    }
}

// spec: PRX#plaintext-ingresses
#[test]
fn plaintext_only_config_requests_no_certificate() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 80,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![http_vhost("clinic.local", "[fd5e::1]:80")],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);

    assert!(
        json["apps"]["tls"].is_null(),
        "a plaintext-only config must request no certificate, got {}",
        json["apps"]["tls"]
    );
}

// spec: PRX#plaintext-ingresses
#[test]
fn plaintext_vhost_gets_no_redirect_route() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 80,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![http_vhost("clinic.local", "[fd5e::1]:80")],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let routes = own_routes(&json["apps"]["http"]["servers"]["seedling_http_80"]);

    // A redirect is a route answering for itself; the forwarding guard's
    // refusal sits inside a proxied route, behind a matcher.
    for route in routes {
        let names = chain_names(route["handle"].as_array().expect("a handler chain"));
        assert!(
            !names.contains(&"static_response"),
            "plaintext vhost declares no redirect, so none should be emitted: {route}"
        );
    }
    assert!(!routes.iter().any(|r| r.to_string().contains("Location")));
}

// spec: PRX#plaintext-ingresses
#[test]
fn plaintext_ingress_is_served_end_to_end() {
    // Translate then render, so this covers the whole path a `.local` host
    // takes: site ingress with no TLS, HTTP attachment on :80, forwarding to
    // an app service. Previously this produced an empty Caddy config.
    let proxy = build_proxy_config(
        &[(plaintext_ingress("clinic.local", 80), service_upstream(80))],
        &[],
    );
    let json = build_caddy_config(&proxy);
    let servers = &json["apps"]["http"]["servers"];

    assert!(
        servers["seedling_http_80"].is_object(),
        "plaintext host must be served over HTTP, got {}",
        serde_json::to_string(&json).unwrap()
    );
    assert_eq!(servers["seedling_http_80"]["listen"][0], ":80");
    let routes = servers["seedling_http_80"]["routes"].to_string();
    assert!(
        routes.contains("clinic.local"),
        "host matcher missing: {routes}"
    );
    assert!(
        routes.contains("fd5e:ed12:3456:200::1"),
        "upstream missing: {routes}"
    );
    assert!(
        json["apps"]["tls"].is_null(),
        "no certificate should be requested for a plaintext host"
    );
}

/// The routes of a server ahead of the one that answers what none claims.
// spec: PRX#route-selection
fn own_routes(server: &serde_json::Value) -> &[serde_json::Value] {
    let (last, own) = server["routes"]
        .as_array()
        .and_then(|routes| routes.split_last())
        .expect("a server has routes");
    assert_eq!(
        *last,
        serde_json::json!({ "handle": [{ "handler": "static_response", "status_code": 404 }] }),
        "a request no route claims is answered 404"
    );
    own
}

// spec: PRX#route-selection
#[test]
fn an_ingress_with_no_routes_still_answers_404_on_its_port() {
    let nothing = || crate::system::translate::proxy::ServiceUpstream {
        routes: vec![],
        redirects: vec![],
    };
    let mut secure = plaintext_ingress("clinic.local", 443);
    secure.tls = true;
    let proxy = build_proxy_config(
        &[
            (plaintext_ingress("clinic.local", 80), nothing()),
            (secure, nothing()),
        ],
        &[],
    );
    let rendered = super::config::render(&proxy);
    let servers = &rendered.json["apps"]["http"]["servers"];

    for server in ["seedling_http_80", "seedling_https_443"] {
        assert!(
            own_routes(&servers[server]).is_empty(),
            "{server}: {}",
            rendered.json
        );
    }
    assert_eq!(
        servers["seedling_https_443"]["tls_connection_policies"][0]["match"],
        serde_json::json!({ "sni": ["clinic.local"] })
    );
    assert!(rendered.conflicting_binds().is_empty());
}

// spec: PRX#plaintext-ingresses
#[test]
fn mixed_termination_on_one_hostname_serves_each_from_its_own_listener() {
    let mut secure = plaintext_ingress("clinic.local", 443);
    secure.tls = true;

    let proxy = build_proxy_config(
        &[
            (plaintext_ingress("clinic.local", 80), service_upstream(80)),
            (secure, service_upstream(80)),
        ],
        &[],
    );
    let json = build_caddy_config(&proxy);
    let servers = &json["apps"]["http"]["servers"];

    assert!(
        servers["seedling_http_80"].is_object(),
        "the plaintext route must still be served over HTTP: {}",
        serde_json::to_string(&json).unwrap()
    );
    assert!(
        servers["seedling_https_443"].is_object(),
        "the TLS route must be served over HTTPS"
    );
    assert_eq!(servers["seedling_http_80"]["listen"][0], ":80");
    assert_eq!(
        own_routes(&servers["seedling_https_443"]).len(),
        1,
        "only the TLS-terminating vhost belongs in the HTTPS server"
    );
}

// spec: PRX#compression
#[test]
fn reverse_proxy_routes_compress_ahead_of_the_proxy() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 80,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![http_vhost("app.example.com", "http://[fd5e::1]:3000")],
        ..Default::default()
    };
    let handle = handle_for(&config);

    // encode must wrap the proxy, so it comes first in the chain.
    assert_eq!(chain_names(&handle)[0], "encode");
    assert_eq!(chain_names(&handle).last(), Some(&"reverse_proxy"));

    let encode = handler(&handle, "encode");
    assert!(encode["encodings"]["zstd"].is_object());
    assert!(encode["encodings"]["gzip"].is_object());
    assert_eq!(encode["prefer"][0], "zstd");
    assert_eq!(encode["minimum_length"], 512);
    // Left out so the proxy applies its own text-like content-type matcher.
    assert!(encode["match"].is_null());
}

// spec: PRX#balancing
#[test]
fn reverse_proxy_routes_carry_balancing_defaults() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 80,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![http_vhost("app.example.com", "http://[fd5e::1]:3000")],
        ..Default::default()
    };
    let handle = handle_for(&config);
    let lb = &handler(&handle, "reverse_proxy")["load_balancing"];

    assert_eq!(lb["selection_policy"]["policy"], "round_robin");
    // Caddy durations as nanoseconds: 5s and 250ms.
    assert_eq!(lb["try_duration"], 5_000_000_000i64);
    assert_eq!(lb["try_interval"], 250_000_000i64);
}

// spec: PRX#compression
// spec: PRX#balancing
#[test]
fn redirect_routes_are_emitted_bare() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 80,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![VirtualHost {
            hostname: "old.example.com".to_string(),
            tls_acme: false,
            port: 80,
            redirect: None,
            routes: vec![ProxyRoute {
                prefix: "/".to_string(),
                handler: ProxyRouteHandler::Redirect {
                    url: "https://new.example.com".to_string(),
                    code: 308,
                    preserve_path: true,
                },
            }],
        }],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let handle = &json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][0]["handle"];

    // A redirect has nothing to compress and no pool to balance across.
    assert_eq!(handle[0]["handler"], "static_response");
    assert!(handle[1].is_null());
}

// spec: PRX#compression
#[test]
fn compression_can_be_switched_off_for_a_route() {
    use crate::system::types::{RouteBalance, RouteProxy};

    let proxy = RouteProxy {
        compress: None,
        balance: RouteBalance {
            policy: "least_conn".to_string(),
            try_duration_secs: 10.0,
            interval_secs: 0.25,
        },
        rate_limit: None,
        headers: Default::default(),
    };
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 80,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![VirtualHost {
            hostname: "app.example.com".to_string(),
            tls_acme: false,
            port: 80,
            redirect: None,
            routes: vec![ProxyRoute {
                prefix: "/".to_string(),
                handler: ProxyRouteHandler::ReverseProxy {
                    upstreams: vec!["http://[fd5e::1]:3000".to_string()],
                    proxy: Box::new(proxy),
                },
            }],
        }],
        ..Default::default()
    };
    let handle = handle_for(&config);
    let proxy = handler(&handle, "reverse_proxy");
    assert_eq!(
        proxy["load_balancing"]["selection_policy"]["policy"],
        "least_conn"
    );
    assert_eq!(proxy["load_balancing"]["try_duration"], 10_000_000_000i64);
}

/// A reverse-proxy route at `prefix` carrying `rate_limit`.
fn limited_route(prefix: &str, rate_limit: Option<RouteRateLimit>) -> ProxyRoute {
    use crate::system::types::{RouteBalance, RouteProxy};

    ProxyRoute {
        prefix: prefix.to_string(),
        handler: ProxyRouteHandler::ReverseProxy {
            upstreams: vec!["http://[fd5e::1]:3000".to_string()],
            proxy: Box::new(RouteProxy {
                compress: None,
                balance: RouteBalance {
                    policy: "round_robin".to_string(),
                    try_duration_secs: 5.0,
                    interval_secs: 0.25,
                },
                rate_limit,
                headers: Default::default(),
            }),
        },
    }
}

fn vhost_with(hostname: &str, routes: Vec<ProxyRoute>) -> ProxyConfig {
    ProxyConfig {
        listeners: vec![ProxyListener {
            port: 80,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![VirtualHost {
            hostname: hostname.to_string(),
            tls_acme: false,
            port: 80,
            redirect: None,
            routes,
        }],
        ..Default::default()
    }
}

// spec: PRX#rate-limiting
#[test]
fn a_limited_route_carries_the_rate_limit_handler() {
    let config = vhost_with(
        "app.example.com",
        vec![limited_route(
            "/api",
            Some(RouteRateLimit {
                zone: RouteZone("demo/web/api".to_string()),
                max_events: 1000,
                window_secs: 1.0,
            }),
        )],
    );
    let handle = handle_for(&config);

    // First in the chain, so the excess never reaches the proxy.
    assert_eq!(chain_names(&handle)[0], "rate_limit");
    assert_eq!(chain_names(&handle).last(), Some(&"reverse_proxy"));

    let zone = &handler(&handle, "rate_limit")["rate_limits"]["demo/web/api"];
    assert_eq!(zone["max_events"], 1000);
    // Caddy durations as nanoseconds: 1s.
    assert_eq!(zone["window"], 1_000_000_000i64);
    assert_eq!(zone["key"], "{http.request.client_ip}");
}

// spec: PRX#rate-limiting
#[test]
fn an_unlimited_route_carries_no_rate_limit_handler() {
    let config = vhost_with("app.example.com", vec![limited_route("/api", None)]);
    let json = build_caddy_config(&config);
    let handle = &json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][0]["handle"];

    assert!(
        handle
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["handler"] != "rate_limit")
    );
}

// spec: PRX#rate-limiting
// spec: PRX#proxy-image
#[test]
fn emitted_zone_uses_only_fields_the_pinned_module_declares() {
    use super::image::{RATE_LIMIT_HANDLER_FIELDS, RATE_LIMIT_ZONE_FIELDS};

    let config = vhost_with(
        "app.example.com",
        vec![limited_route(
            "/api",
            Some(RouteRateLimit {
                zone: RouteZone("demo/web/api".to_string()),
                max_events: 10,
                window_secs: 1.0,
            }),
        )],
    );
    let json = build_caddy_config(&config);
    let handler = &json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][0]["handle"][0];
    let zone = &handler["rate_limits"]["demo/web/api"];

    // Both levels: an unknown key fails the document wherever it sits.
    let unknown_at_handler: Vec<&String> = handler
        .as_object()
        .expect("handler is an object")
        .keys()
        .filter(|k| !RATE_LIMIT_HANDLER_FIELDS.contains(&k.as_str()))
        .collect();
    assert!(
        unknown_at_handler.is_empty(),
        "emitted rate-limit handler fields not declared by the pinned \
         caddy-ratelimit tag: {unknown_at_handler:?}"
    );

    // Caddy decodes module config strictly, so a field the pinned tag does not
    // declare fails the whole document and drops ingress for every vhost on
    // the host, not merely the route that declared the limit. `ipv4_prefix`
    // and `ipv6_prefix` are the live example: they exist upstream but in no
    // released version, so emitting them would have been a host-wide outage
    // that no assertion on our own JSON would have caught.
    let emitted = zone.as_object().expect("zone is an object");
    let unknown: Vec<&String> = emitted
        .keys()
        .filter(|k| !RATE_LIMIT_ZONE_FIELDS.contains(&k.as_str()))
        .collect();
    assert!(
        unknown.is_empty(),
        "emitted rate-limit zone fields not declared by the pinned \
         caddy-ratelimit tag: {unknown:?}"
    );
}

// spec: PRX#rate-limiting
// spec: PRX#route-emission
#[test]
fn a_longer_prefix_carries_its_own_zone_ahead_of_the_shorter_one() {
    let config = vhost_with(
        "app.example.com",
        vec![
            limited_route(
                "/api",
                Some(RouteRateLimit {
                    zone: RouteZone("demo/web/api".to_string()),
                    max_events: 1000,
                    window_secs: 1.0,
                }),
            ),
            limited_route(
                "/api/login",
                Some(RouteRateLimit {
                    zone: RouteZone("demo/web/api/login".to_string()),
                    max_events: 10,
                    window_secs: 1.0,
                }),
            ),
        ],
    );
    let json = build_caddy_config(&config);
    let routes = &json["apps"]["http"]["servers"]["seedling_http_80"]["routes"];

    // Longest prefix first, and terminal, so a login request is counted
    // against the tighter zone alone.
    assert_eq!(routes[0]["match"][0]["path"][0], "/api/login*");
    assert_eq!(routes[0]["terminal"], true);
    assert_eq!(routes[1]["match"][0]["path"][0], "/api*");

    // Distinct zone names: the module pools zones by name process-wide, so a
    // shared name would put both prefixes in one bucket.
    let tight = &routes[0]["handle"][0]["rate_limits"];
    let loose = &routes[1]["handle"][0]["rate_limits"];
    assert_eq!(tight["demo/web/api/login"]["max_events"], 10);
    assert_eq!(loose["demo/web/api"]["max_events"], 1000);
    assert!(tight["demo/web/api"].is_null());
}

// spec: PRX#rate-limiting
#[test]
fn redirect_routes_are_never_rate_limited() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 80,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![VirtualHost {
            hostname: "old.example.com".to_string(),
            tls_acme: false,
            port: 80,
            redirect: None,
            routes: vec![ProxyRoute {
                prefix: "/".to_string(),
                handler: ProxyRouteHandler::Redirect {
                    url: "https://new.example.com".to_string(),
                    code: 308,
                    preserve_path: true,
                },
            }],
        }],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let handle = &json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][0]["handle"];

    assert_eq!(handle[0]["handler"], "static_response");
    assert!(handle[1].is_null());
}
// spec: PRX#proxy-upgrades
#[test]
fn old_cached_config_without_rate_limit_still_deserialises() {
    // The proxy config is cached as JSON and read back on startup, so a
    // document written by an older build must still load: a field added here
    // that is not optional on the wire would strand the cache and, with it,
    // the upgrade path that depends on it.
    let old = r#"{
      "listeners":[{"port":80,"proto":"Http"}],
      "virtual_hosts":[{"hostname":"app.example.com","tls_acme":false,"redirect":null,
        "routes":[{"prefix":"/","handler":{"ReverseProxy":{
          "upstreams":["http://[fd5e::1]:3000"],
          "proxy":{"compress":null,"balance":{"policy":"round_robin","try_duration_secs":5.0,"interval_secs":0.25}}
        }}}]}],
      "l4_routes":[],"warm_cert_hostnames":[],"cert_endpoint_url":null
    }"#;
    let cfg = super::startup::parse_cached_proxy_config(old)
        .expect("a cached config from before rate limiting must still load");
    let crate::system::types::ProxyRouteHandler::ReverseProxy { proxy, .. } =
        &cfg.virtual_hosts[0].routes[0].handler
    else {
        panic!("expected reverse proxy")
    };
    assert_eq!(proxy.rate_limit, None);
}

// spec: PRX#proxy-upgrades
// A document cached before redirects recorded their target is replayed as the
// daemon that wrote it rendered it: to the first HTTPS listener it lists.
#[test]
fn old_cached_redirect_without_a_target_port_replays_as_it_was_rendered() {
    let old = r#"{
      "listeners":[{"port":80,"proto":"Http"},{"port":8443,"proto":"Https"},{"port":9443,"proto":"Https"}],
      "virtual_hosts":[{"hostname":"app.example.com","tls_acme":true,
        "redirect":{"from_port":80,"code":308},"routes":[]}],
      "l4_routes":[],"warm_cert_hostnames":[],"cert_endpoint_url":null
    }"#;
    let cfg = super::startup::parse_cached_proxy_config(old)
        .expect("a cached redirect from before target ports must still load");
    let redirect = cfg.virtual_hosts[0].redirect.as_ref().unwrap();
    assert_eq!(redirect.to_port, 8443);
    assert_eq!(redirect.code, 308);
}

// spec: PRX#proxy-upgrades
#[test]
fn cached_redirect_keeps_its_recorded_target_port() {
    let mut vhost = https_vhost("app.example.com", "[fd5e::1]:3000");
    vhost.redirect = Some(HttpRedirect {
        from_port: 80,
        to_port: 9443,
        code: 308,
    });
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 8443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![vhost],
        ..Default::default()
    };
    let json = serde_json::to_string(&config).unwrap();
    let back = super::startup::parse_cached_proxy_config(&json).expect("round-trips");
    assert_eq!(
        back.virtual_hosts[0].redirect.as_ref().unwrap().to_port,
        9443
    );
}

// spec: PRX#rate-limiting
#[test]
fn a_zone_reaches_the_emitted_document_unchanged() {
    // Which routes should share a budget is `zone_for`'s decision, tested in
    // reconcile::proxy. This is the emitter's half of it: a zone is carried
    // through verbatim, so routes given one zone still name one zone once
    // emitted — including across separate vhosts, which land in separate
    // servers when their termination differs.
    let shared = |prefix: &str| {
        limited_route(
            prefix,
            Some(RouteRateLimit {
                zone: RouteZone("demo/web".to_string()),
                max_events: 1000,
                window_secs: 1.0,
            }),
        )
    };
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 80,
                proto: ProxyListenerProto::Http,
            },
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Https,
            },
        ],
        virtual_hosts: vec![
            VirtualHost {
                hostname: "app.example.com".to_string(),
                tls_acme: false,
                port: 80,
                redirect: None,
                routes: vec![shared("/api"), shared("/v1")],
            },
            VirtualHost {
                hostname: "app.example.com".to_string(),
                tls_acme: true,
                port: 443,
                redirect: None,
                routes: vec![shared("/api")],
            },
        ],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let plain = &json["apps"]["http"]["servers"]["seedling_http_80"]["routes"];
    let tls = &json["apps"]["http"]["servers"]["seedling_https_443"]["routes"];

    for zones in [
        &plain[0]["handle"][0]["rate_limits"],
        &plain[1]["handle"][0]["rate_limits"],
        &tls[0]["handle"][0]["rate_limits"],
    ] {
        assert_eq!(zones["demo/web"]["max_events"], 1000);
        assert!(zones["demo/web/api"].is_null());
    }
}

// spec: PRX#rate-limiting
#[test]
fn ipv6_clients_are_counted_per_64_and_ipv4_per_address() {
    let config = vhost_with(
        "app.example.com",
        vec![limited_route(
            "/api",
            Some(RouteRateLimit {
                zone: RouteZone("demo/web/api".to_string()),
                max_events: 10,
                window_secs: 1.0,
            }),
        )],
    );
    let json = build_caddy_config(&config);
    let zone = &json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][0]["handle"][0]["rate_limits"]
        ["demo/web/api"];

    // A party holds its whole /64, so counting addresses within it separately
    // would give it a budget each and the limit would not bind it.
    assert_eq!(zone["ipv6_prefix"], 64);
    // Left unset, which the module reads as "count IPv4 addresses
    // individually" rather than as a /0 that would put every IPv4 client in
    // one bucket and let one of them exhaust everyone else's budget.
    assert!(zone["ipv4_prefix"].is_null());
}

// spec: PRX#plaintext-ingresses
// Caddy refuses a config where two servers bind one address, and the admin
// POST is all-or-nothing — so a single conflicting pair used to invalidate
// every route and cert policy on the node, not just the offending ingress.
#[test]
fn a_port_declared_as_both_plaintext_and_tls_is_reported() {
    let mut plain = http_vhost("plain.example.com", "[fd5e::1]:8080");
    plain.port = 8443;
    let mut tls = https_vhost("web.example.com", "[fd5e::2]:8080");
    tls.port = 8443;
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 8443,
                proto: ProxyListenerProto::Http,
            },
            ProxyListener {
                port: 8443,
                proto: ProxyListenerProto::Https,
            },
        ],
        virtual_hosts: vec![plain, tls],
        ..Default::default()
    };
    let conflicts = super::config::render(&config).conflicting_binds();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].to_string(), "tcp/8443");
}

// spec: PRX#plaintext-ingresses
#[test]
fn distinct_ports_per_protocol_do_not_conflict() {
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 80,
                proto: ProxyListenerProto::Http,
            },
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Https,
            },
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Quic,
            },
        ],
        virtual_hosts: vec![
            http_vhost("plain.example.com", "[fd5e::1]:8080"),
            https_vhost("web.example.com", "[fd5e::2]:8080"),
        ],
        ..Default::default()
    };
    assert!(
        super::config::render(&config)
            .conflicting_binds()
            .is_empty()
    );
}

// ---------------------------------------------------------------------------
// Header manipulation
// ---------------------------------------------------------------------------

/// A reverse-proxy route at `prefix` carrying `headers`, and optionally a limit.
fn headed_route(
    prefix: &str,
    headers: crate::system::types::RouteHeaders,
    rate_limit: Option<RouteRateLimit>,
) -> ProxyRoute {
    let ProxyRoute { handler, .. } = limited_route(prefix, rate_limit);
    let ProxyRouteHandler::ReverseProxy { upstreams, proxy } = handler else {
        unreachable!("limited_route builds a reverse proxy")
    };
    ProxyRoute {
        prefix: prefix.to_string(),
        handler: ProxyRouteHandler::ReverseProxy {
            upstreams,
            proxy: Box::new(crate::system::types::RouteProxy { headers, ..*proxy }),
        },
    }
}

fn ops(
    replace: &[(&str, &[&str])],
    add: &[(&str, &[&str])],
    remove: &[&str],
) -> crate::system::types::RouteHeaderOps {
    let collect = |pairs: &[(&str, &[&str])]| {
        pairs
            .iter()
            .map(|(k, vs)| {
                (
                    (*k).to_string(),
                    vs.iter().map(|v| (*v).to_string()).collect(),
                )
            })
            .collect()
    };
    crate::system::types::RouteHeaderOps {
        replace: collect(replace),
        add: collect(add),
        remove: remove.iter().map(|r| (*r).to_string()).collect(),
    }
}

fn handle_for(config: &ProxyConfig) -> Vec<serde_json::Value> {
    let json = build_caddy_config(config);
    json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][0]["handle"]
        .as_array()
        .expect("a handler chain")
        .clone()
}

// spec: PRX#header-operations
#[test]
fn each_operation_is_emitted_in_the_proxys_own_vocabulary() {
    let config = vhost_with(
        "app.example.com",
        vec![headed_route(
            "/",
            crate::system::types::RouteHeaders {
                request: ops(&[("Host", &["central.internal"])], &[], &[]),
                response: ops(
                    &[("Cache-Control", &["no-store"])],
                    &[("Set-Cookie", &["a=1", "b=2"])],
                    &["Server"],
                ),
            },
            None,
        )],
    );
    let handle = handle_for(&config);
    let headers = &handle[0];
    assert_eq!(headers["handler"], "headers");

    // `replace` is assignment, which the proxy calls `set`. Its own `replace`
    // is a substring substitution and would mean something else entirely.
    assert_eq!(
        headers["response"]["set"]["Cache-Control"],
        serde_json::json!(["no-store"])
    );
    assert!(headers["response"].get("replace").is_none());

    // Several values reach the other side as several rather than folded.
    assert_eq!(
        headers["response"]["add"]["Set-Cookie"],
        serde_json::json!(["a=1", "b=2"])
    );
    assert_eq!(headers["response"]["delete"], serde_json::json!(["Server"]));

    // The upstream `Host` override travels as a request operation on the
    // proxy itself, which is what makes the pods observe the name the route
    // set.
    let proxy = handler(&handle, "reverse_proxy");
    assert_eq!(proxy["handler"], "reverse_proxy");
    assert_eq!(
        proxy["headers"]["request"]["set"]["Host"],
        serde_json::json!(["central.internal"])
    );
    assert!(headers.get("request").is_none());
}

// spec: PRX#header-operations
#[test]
fn a_replacement_with_several_values_is_discarded_and_then_added() {
    // The proxy joins several values it is given to `set` into one line, and
    // writes one line for each it is given to `add`.
    let several = ops(
        &[("X-Multi", &["a", "b"]), ("X-Single", &["c"])],
        &[("X-Added", &["d", "e"])],
        &["X-Gone"],
    );
    let config = vhost_with(
        "app.example.com",
        vec![headed_route(
            "/",
            crate::system::types::RouteHeaders {
                request: several.clone(),
                response: several,
            },
            None,
        )],
    );
    let handle = handle_for(&config);
    let applied = serde_json::json!({
        "set": { "X-Single": ["c"] },
        "add": { "X-Multi": ["a", "b"], "X-Added": ["d", "e"] },
        "delete": ["X-Gone"],
    });

    // Deferred operations are applied from the last handler to the first.
    let mut deferred = applied.clone();
    deferred["deferred"] = serde_json::json!(true);
    assert_eq!(handle[0]["response"], deferred);
    assert_eq!(
        handle[1],
        serde_json::json!({
            "handler": "headers",
            "response": { "delete": ["X-Multi"], "deferred": true },
        })
    );

    let [.., discard, proxy] = &handle[..] else {
        panic!("a handler ahead of the proxy")
    };
    assert_eq!(
        *discard,
        serde_json::json!({
            "handler": "headers",
            "request": { "delete": ["X-Multi"] },
        })
    );
    assert_eq!(proxy["headers"]["request"], applied);
}

// spec: PRX#header-operations
#[test]
fn a_request_field_the_proxy_writes_is_still_set_when_given_several_values() {
    // Discarding one ahead of the proxy would leave what the proxy then wrote
    // beside what the app declared, and a `Host` set ahead of it would change
    // the host the proxy reports as the client's.
    let values: &[&str] = &["a", "b"];
    let config = vhost_with(
        "app.example.com",
        vec![headed_route(
            "/",
            crate::system::types::RouteHeaders {
                request: ops(&[("host", values), ("x-forwarded-for", values)], &[], &[]),
                response: ops(&[("Via", values)], &[], &[]),
            },
            None,
        )],
    );
    let handle = handle_for(&config);
    assert_eq!(
        handler(&handle, "reverse_proxy")["headers"]["request"],
        serde_json::json!({ "set": { "host": values, "x-forwarded-for": values } })
    );
    // Only on a request: nothing is written to a response after its operations.
    assert_eq!(
        handle[0]["response"]["add"]["Via"],
        serde_json::json!(values)
    );
}

// spec: PRX#header-operations
#[test]
fn a_removed_request_field_the_proxy_would_supply_is_kept_from_coming_back() {
    let handle = |request| {
        handle_for(&vhost_with(
            "app.example.com",
            vec![headed_route(
                "/",
                crate::system::types::RouteHeaders {
                    request,
                    response: ops(&[], &[], &["User-Agent"]),
                },
                None,
            )],
        ))
    };
    let removed = handle(ops(&[], &[], &["user-agent", "accept-encoding"]));
    let proxy = handler(&removed, "reverse_proxy");
    assert_eq!(
        proxy["headers"]["request"],
        serde_json::json!({ "set": { "user-agent": [""] }, "delete": ["accept-encoding"] })
    );
    assert_eq!(
        proxy["transport"],
        serde_json::json!({ "protocol": "http", "compression": false })
    );
    // A response has no such default.
    assert_eq!(
        removed[0]["response"]["delete"],
        serde_json::json!(["User-Agent"])
    );

    let other = handle(ops(&[], &[], &["X-Internal"]));
    assert!(handler(&other, "reverse_proxy").get("transport").is_none());
}

// spec: PRX#header-operations
#[test]
fn response_operations_are_deferred_and_ordered_ahead_of_the_limiter() {
    // A route declaring that nothing under it may be cached must have that
    // hold for the responses the proxy produces in the upstream's place —
    // a rate-limit rejection above all. That needs the handler ahead of the
    // limiter in the chain, with its response operations applied on the way
    // out rather than on the way in.
    let config = vhost_with(
        "app.example.com",
        vec![headed_route(
            "/api",
            crate::system::types::RouteHeaders {
                request: Default::default(),
                response: ops(&[("Cache-Control", &["no-store"])], &[], &[]),
            },
            Some(RouteRateLimit {
                zone: RouteZone("demo/web/api".to_string()),
                max_events: 10,
                window_secs: 1.0,
            }),
        )],
    );
    let handle = handle_for(&config);
    assert_eq!(handle[0]["handler"], "headers");
    assert_eq!(handle[1]["handler"], "rate_limit");
    assert_eq!(handle[0]["response"]["deferred"], serde_json::json!(true));
}

// spec: PRX#header-operations
#[test]
fn a_direction_with_no_operations_is_left_out_entirely() {
    let config = vhost_with(
        "app.example.com",
        vec![headed_route(
            "/",
            crate::system::types::RouteHeaders {
                request: ops(&[], &[], &["X-Internal"]),
                response: Default::default(),
            },
            None,
        )],
    );
    let handle = handle_for(&config);
    // No response operations, so no handler ahead of the proxy's own chain.
    assert_eq!(
        handle
            .iter()
            .map(|h| h["handler"].clone())
            .collect::<Vec<_>>(),
        ["map", "headers", "reverse_proxy"]
    );
    let request = &handler(&handle, "reverse_proxy")["headers"]["request"];
    // Only the operation declared is named, so the emitted document says
    // nothing about the two that were not.
    assert_eq!(request["delete"], serde_json::json!(["X-Internal"]));
    assert!(request.get("set").is_none());
    assert!(request.get("add").is_none());
}

// spec: PRX#header-operations
#[test]
fn a_route_declaring_no_headers_carries_no_operations_of_its_own() {
    let config = vhost_with("app.example.com", vec![limited_route("/", None)]);
    let handle = handle_for(&config);
    let proxy = handler(&handle, "reverse_proxy");
    assert_eq!(proxy["handler"], "reverse_proxy");
    assert!(proxy.get("headers").is_none());
    assert!(handle.iter().all(|h| h["response"].is_null()));
}

// spec: PRX#proxy-upgrades
#[test]
fn old_cached_config_without_headers_still_deserialises() {
    // As for rate limiting: the config is cached as JSON and read back on
    // startup, so a document written before header manipulation existed must
    // still load rather than stranding the cache and the upgrade path with it.
    let old = r#"{
      "listeners":[{"port":80,"proto":"Http"}],
      "virtual_hosts":[{"hostname":"app.example.com","tls_acme":false,"redirect":null,
        "routes":[{"prefix":"/","handler":{"ReverseProxy":{
          "upstreams":["http://[fd5e::1]:3000"],
          "proxy":{"compress":null,"balance":{"policy":"round_robin","try_duration_secs":5.0,"interval_secs":0.25}}
        }}}]}],
      "l4_routes":[],"warm_cert_hostnames":[],"cert_endpoint_url":null
    }"#;
    let cfg = super::startup::parse_cached_proxy_config(old)
        .expect("a cached config from before header rules must still load");
    let crate::system::types::ProxyRouteHandler::ReverseProxy { proxy, .. } =
        &cfg.virtual_hosts[0].routes[0].handler
    else {
        panic!("expected reverse proxy")
    };
    assert!(proxy.headers.is_empty());
}

// spec: PRX#persistent-connections
#[test]
fn no_server_takes_away_the_proxys_default_keep_alive() {
    // HTTP/1.1 reuse is reached by saying nothing: the proxy keeps connections
    // alive by default. Each of these keys would take that away silently, so
    // a server object naming one is the failure this guards against.
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 80,
                proto: ProxyListenerProto::Http,
            },
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Https,
            },
        ],
        virtual_hosts: vec![
            VirtualHost {
                hostname: "plain.example.com".to_string(),
                tls_acme: false,
                port: 80,
                redirect: None,
                routes: vec![limited_route("/", None)],
            },
            VirtualHost {
                hostname: "tls.example.com".to_string(),
                tls_acme: true,
                port: 443,
                redirect: None,
                routes: vec![limited_route("/", None)],
            },
        ],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let servers = json["apps"]["http"]["servers"]
        .as_object()
        .expect("servers");
    assert_eq!(servers.len(), 2, "both terminations are exercised");
    for (name, server) in servers {
        for key in [
            "idle_timeout",
            "keepalive_interval",
            "keepalive_idle",
            "keepalive_count",
        ] {
            assert!(
                server.get(key).is_none(),
                "server {name} sets {key}, which changes connection reuse away from the default"
            );
        }
    }
}

// spec: PRX#proxy-upgrades
#[test]
fn a_route_with_no_headers_serialises_as_it_did_before() {
    // The config is cached as JSON and compared on startup. A route declaring
    // no headers must serialise exactly as it did before the field existed,
    // so an upgrade does not rewrite every cached route to say nothing.
    let config = vhost_with("app.example.com", vec![limited_route("/", None)]);
    let json = serde_json::to_value(&config).expect("serialises");
    let route = &json["virtual_hosts"][0]["routes"][0]["handler"]["ReverseProxy"]["proxy"];
    assert!(
        route.get("headers").is_none(),
        "an empty header set must not be written into the cached config: {route}"
    );

    // One that does declare them still round-trips.
    let config = vhost_with(
        "app.example.com",
        vec![headed_route(
            "/",
            crate::system::types::RouteHeaders {
                request: Default::default(),
                response: ops(&[("Cache-Control", &["no-store"])], &[], &[]),
            },
            None,
        )],
    );
    let json = serde_json::to_string(&config).expect("serialises");
    let back: ProxyConfig = serde_json::from_str(&json).expect("round-trips");
    let ProxyRouteHandler::ReverseProxy { proxy, .. } = &back.virtual_hosts[0].routes[0].handler
    else {
        panic!("expected reverse proxy")
    };
    assert_eq!(
        proxy.headers.response.replace.get("Cache-Control"),
        Some(&vec!["no-store".to_string()])
    );
}

// ---------------------------------------------------------------------------
// Route redirects
// ---------------------------------------------------------------------------

fn redirect_route_at(prefix: &str, target: Vec<RedirectSegment>, code: u16) -> ProxyRoute {
    ProxyRoute {
        prefix: prefix.to_string(),
        handler: ProxyRouteHandler::RouteRedirect {
            target,
            code,
            headers: Default::default(),
        },
    }
}

fn handlers(json: &serde_json::Value, index: usize) -> Vec<String> {
    json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][index]["handle"]
        .as_array()
        .expect("route has a handler chain")
        .iter()
        .map(|h| h["handler"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn location(json: &serde_json::Value, index: usize, handler: usize) -> String {
    json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][index]["handle"][handler]["headers"]
        ["Location"][0]
        .as_str()
        .expect("a Location is set")
        .to_string()
}

// spec: PRX#redirect-routes
// The production case: a prefix moves and everything under it comes along.
#[test]
fn a_tail_carrying_redirect_cuts_the_rest_of_the_request_line_into_the_target() {
    let config = vhost_with(
        "app.example.com",
        vec![redirect_route_at(
            "/v1/login",
            vec![
                RedirectSegment::Literal("/api/login".into()),
                RedirectSegment::Tail,
                RedirectSegment::Query,
            ],
            308,
        )],
    );
    let json = build_caddy_config(&config);
    assert_eq!(handlers(&json, 0), vec!["map", "static_response"]);
    let route = &json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][0];
    assert_eq!(route["handle"][1]["status_code"], 308);
    assert_eq!(
        location(&json, 0, 1),
        "/api/login{seedling.redirect.tail}{seedling.redirect.query}"
    );

    // Matched on segment boundaries, so `/v1/login.example.net` is not a
    // request under this prefix and contributes no tail to the target.
    assert_eq!(route["match"][0]["path"][0], "/v1/login");
    assert_eq!(route["match"][0]["path"][1], "/v1/login/*");
    assert_eq!(route["terminal"], true);

    let map = &route["handle"][0];
    assert_eq!(map["source"], "{http.request.uri}");
    assert_eq!(
        map["destinations"],
        serde_json::json!(["{seedling.redirect.tail}", "{seedling.redirect.query}"])
    );
    assert_eq!(map["defaults"], serde_json::json!(["", ""]));
}

// spec: PRX#redirect-routes
// The request line is read in its escaped form, and only where it is the shape
// the route claimed: a request the pattern does not match contributes nothing
// rather than contributing text nothing checked.
#[test]
fn the_request_parts_pattern_is_case_insensitive_and_refuses_braces() {
    let config = vhost_with(
        "app.example.com",
        vec![redirect_route_at(
            "/v1/login",
            vec![
                RedirectSegment::Literal("/api/login".into()),
                RedirectSegment::Tail,
            ],
            308,
        )],
    );
    let json = build_caddy_config(&config);
    let pattern =
        json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][0]["handle"][0]["mappings"]
            [0]["input_regexp"]
            .as_str()
            .expect("the mapping carries a pattern");

    // The path matcher that chose this route compares without regard to case,
    // so a pattern that did not would match the route and drop the tail.
    assert!(pattern.starts_with("(?i)"), "{pattern}");
    // A braced word in a `Location` is substituted from the proxy's own
    // state, and the request line is written by a client.
    assert!(pattern.contains("[^?{}]"), "{pattern}");
    assert!(pattern.contains(r"(\?[^{}]*)?"), "{pattern}");
}

// spec: PRX#redirect-routes
#[test]
fn a_prefix_carrying_pattern_metacharacters_is_matched_literally() {
    let config = vhost_with(
        "app.example.com",
        vec![redirect_route_at(
            "/v1.0/log+in",
            vec![
                RedirectSegment::Literal("/api".into()),
                RedirectSegment::Tail,
            ],
            308,
        )],
    );
    let json = build_caddy_config(&config);
    let pattern =
        json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][0]["handle"][0]["mappings"]
            [0]["input_regexp"]
            .as_str()
            .expect("the mapping carries a pattern");
    assert!(pattern.contains(r"\/v1\.0\/log\+in"), "{pattern}");
}

// spec: PRX#redirect-routes
#[test]
fn a_target_naming_nothing_is_one_handler_serving_it_as_declared() {
    let config = vhost_with(
        "app.example.com",
        vec![redirect_route_at(
            "/old",
            vec![RedirectSegment::Literal("https://example.com/new".into())],
            307,
        )],
    );
    let json = build_caddy_config(&config);
    // No prefix to take off and no query to map: the request contributes
    // nothing to the target, so nothing is emitted to read it.
    assert_eq!(handlers(&json, 0), vec!["static_response"]);
    assert_eq!(location(&json, 0, 0), "https://example.com/new");
}

// spec: PRX#redirect-routes
// The query carries its leading `?` only when there is one, and the proxy
// offers the query without it and no way to test it inline.
#[test]
fn a_query_carried_on_its_own_is_mapped_so_an_absent_one_adds_nothing() {
    let config = vhost_with(
        "app.example.com",
        vec![redirect_route_at(
            "/search",
            vec![
                RedirectSegment::Literal("/find".into()),
                RedirectSegment::Query,
            ],
            307,
        )],
    );
    let json = build_caddy_config(&config);
    assert_eq!(handlers(&json, 0), vec!["map", "static_response"]);
    let map = &json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][0]["handle"][0];
    // The query is cut out carrying its `?`, so a request without one
    // contributes nothing rather than a bare `?`.
    assert_eq!(map["mappings"][0]["outputs"][1], "${2}");
    assert_eq!(map["defaults"][1], "");
    assert_eq!(location(&json, 0, 1), "/find{seedling.redirect.query}");
}

// spec: PRX#redirect-routes
// A tail on its own drops the query rather than smuggling it through the
// placeholder that spells path and query together.
#[test]
fn a_tail_carried_on_its_own_leaves_the_query_behind() {
    let config = vhost_with(
        "app.example.com",
        vec![redirect_route_at(
            "/v1",
            vec![
                RedirectSegment::Literal("/api".into()),
                RedirectSegment::Tail,
            ],
            307,
        )],
    );
    let json = build_caddy_config(&config);
    assert_eq!(location(&json, 0, 1), "/api{seedling.redirect.tail}");
}

// spec: PRX#header-operations
// spec: PRX#redirect-routes
#[test]
fn a_redirect_route_carries_its_response_header_operations_first() {
    let mut route = redirect_route_at(
        "/v1/login",
        vec![
            RedirectSegment::Literal("/api/login".into()),
            RedirectSegment::Tail,
        ],
        308,
    );
    let ProxyRouteHandler::RouteRedirect { headers, .. } = &mut route.handler else {
        panic!("expected a route redirect")
    };
    *headers = ops(&[("Cache-Control", &["no-store"])], &[], &[]);

    let json = build_caddy_config(&vhost_with("app.example.com", vec![route]));
    // Ahead of everything else, because its operations are deferred to when
    // the response headers are written: that is what puts them on the
    // response this route itself serves.
    assert_eq!(
        handlers(&json, 0),
        vec!["headers", "map", "static_response"]
    );
    let handler = &json["apps"]["http"]["servers"]["seedling_http_80"]["routes"][0]["handle"][0];
    assert_eq!(handler["response"]["deferred"], true);
    assert_eq!(handler["response"]["set"]["Cache-Control"][0], "no-store");
}

// spec: PRX#redirect-routes
// spec: PRX#route-emission
#[test]
fn a_redirect_takes_its_place_in_the_longest_prefix_ordering() {
    let config = vhost_with(
        "app.example.com",
        vec![
            limited_route("/", None),
            redirect_route_at(
                "/v1/login",
                vec![RedirectSegment::Literal("/api/login".into())],
                308,
            ),
        ],
    );
    let json = build_caddy_config(&config);
    // The redirect answers for its own path while the shorter proxied prefix
    // serves the rest, which is the whole of what this card is for.
    assert_eq!(handlers(&json, 0), vec!["static_response"]);
    assert_eq!(handlers(&json, 1), vec!["map", "headers", "reverse_proxy"]);
}

// spec: PRX#redirect-routes
// A plaintext request under a redirect route's prefix is sent to HTTPS first
// and meets the redirect on arrival, rather than being handed a target it
// would reach without ever having been moved to TLS.
#[test]
fn an_ingress_redirect_answers_ahead_of_a_redirect_route_on_the_plaintext_vhost() {
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Https,
            },
            ProxyListener {
                port: 80,
                proto: ProxyListenerProto::Http,
            },
        ],
        virtual_hosts: vec![VirtualHost {
            hostname: "app.example.com".to_string(),
            tls_acme: true,
            port: 443,
            redirect: Some(HttpRedirect {
                from_port: 80,
                to_port: 443,
                code: 308,
            }),
            routes: vec![redirect_route_at(
                "/v1/login",
                vec![RedirectSegment::Literal("/api/login".into())],
                308,
            )],
        }],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);

    let http = own_routes(&json["apps"]["http"]["servers"]["seedling_http_80"]);
    assert_eq!(http.len(), 1, "the redirect route must not be emitted here");
    assert_eq!(
        http[0]["handle"][0]["headers"]["Location"][0],
        "https://{http.request.host}{http.request.uri}"
    );
    assert!(
        http[0]["match"][0]["path"].is_null(),
        "the ingress redirect answers every path"
    );

    // It is served on the TLS side, where the client arrives after the hop.
    let https = json["apps"]["http"]["servers"]["seedling_https_443"]["routes"]
        .as_array()
        .expect("the TLS server has routes");
    assert_eq!(https[0]["match"][0]["path"][0], "/v1/login");
}

// spec: PRX#redirect-routes
#[test]
fn a_redirect_route_round_trips_through_the_cached_document() {
    let config = vhost_with(
        "app.example.com",
        vec![redirect_route_at(
            "/v1/login",
            vec![
                RedirectSegment::Literal("/api/login".into()),
                RedirectSegment::Tail,
                RedirectSegment::Query,
            ],
            308,
        )],
    );
    let json = serde_json::to_string(&config).expect("serialises");
    let back: ProxyConfig = serde_json::from_str(&json).expect("round-trips");
    let ProxyRouteHandler::RouteRedirect { target, code, .. } =
        &back.virtual_hosts[0].routes[0].handler
    else {
        panic!("expected a route redirect")
    };
    assert_eq!(*code, 308);
    assert_eq!(target.len(), 3);
    assert_eq!(target[1], RedirectSegment::Tail);
}

// spec: CHAIN#proxy-strategies
#[test]
fn a_hostname_held_back_from_renewing_gets_a_policy_of_its_own() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![
            https_vhost("plain.example.com", "[fd5e::1]:3000"),
            https_vhost("held.example.com", "[fd5e::1]:3001"),
            https_vhost("also-held.example.com", "[fd5e::1]:3002"),
            https_vhost("later.example.com", "[fd5e::1]:3003"),
        ],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: Some("http://[fd5e::ff:1]:8443/get".to_string()),
        renewal_ratios: std::collections::BTreeMap::from([
            ("held.example.com".to_owned(), 0.1666),
            ("also-held.example.com".to_owned(), 0.1666),
            ("later.example.com".to_owned(), 0.05),
        ]),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let policies = json["apps"]["tls"]["automation"]["policies"]
        .as_array()
        .expect("policies array");
    assert_eq!(policies.len(), 3, "the default, and one per distinct ratio");

    let default = policies
        .iter()
        .find(|p| p["subjects"][0] == "plain.example.com")
        .expect("the default policy");
    assert!(
        default["renewal_window_ratio"].is_null(),
        "a hostname with no ratio renews on the proxy's own schedule"
    );
    assert_eq!(default["subjects"].as_array().unwrap().len(), 1);

    let shared = policies
        .iter()
        .find(|p| p["renewal_window_ratio"] == 0.1666)
        .expect("a policy for the shared ratio");
    let mut subjects: Vec<&str> = shared["subjects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    subjects.sort();
    assert_eq!(subjects, ["also-held.example.com", "held.example.com"]);
    for policy in policies {
        assert_eq!(
            policy["get_certificate"][0]["url"], "http://[fd5e::ff:1]:8443/get",
            "every policy still asks the daemon first"
        );
        assert!(policy["issuers"].is_null(), "and still orders over HTTP-01");
    }
}

// spec: CHAIN#proxy-strategies
#[test]
fn a_public_name_moved_to_the_internal_ca_is_ordered_from_it() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![
            https_vhost("public.example.com", "[fd5e::1]:3000"),
            https_vhost("private.example.com", "[fd5e::1]:3001"),
        ],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: Some("http://[fd5e::ff:1]:8443/get".to_string()),
        renewal_ratios: Default::default(),
        internal_ca: ["private.example.com".to_owned()].into(),
    };
    let json = build_caddy_config(&config);
    let policies = json["apps"]["tls"]["automation"]["policies"]
        .as_array()
        .expect("policies array");
    let of = |hostname: &str| {
        policies
            .iter()
            .find(|p| p["subjects"] == serde_json::json!([hostname]))
            .expect("a policy of its own")
    };
    assert_eq!(
        of("private.example.com")["issuers"],
        serde_json::json!([{ "module": "internal" }])
    );
    assert_eq!(
        of("private.example.com")["get_certificate"][0]["url"],
        "http://[fd5e::ff:1]:8443/get",
        "a stored certificate still comes first"
    );
    assert!(of("public.example.com")["issuers"].is_null());
}

// spec: CHAIN#proxy-strategies
#[test]
fn a_ratio_for_a_hostname_the_proxy_does_not_serve_is_ignored() {
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![https_vhost("plain.example.com", "[fd5e::1]:3000")],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: std::collections::BTreeMap::from([("gone.example.com".to_owned(), 0.1)]),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let policies = json["apps"]["tls"]["automation"]["policies"]
        .as_array()
        .unwrap();
    assert_eq!(policies.len(), 1);
    assert!(policies[0]["renewal_window_ratio"].is_null());
}

// spec: PRX#port-scope
// Two ingresses for one hostname on different ports used to merge into one
// route list, so the public site answered on the admin port and the admin
// service was unreachable.
#[test]
fn same_hostname_on_two_ports_keeps_each_ingress_apart() {
    let config = build_proxy_config(
        &[
            (
                plaintext_ingress("x.example.com", 80),
                service_upstream(3000),
            ),
            (
                plaintext_ingress("x.example.com", 8080),
                service_upstream(4000),
            ),
        ],
        &[],
    );
    let json = build_caddy_config(&config);
    let servers = &json["apps"]["http"]["servers"];

    let dial = |server: &str| -> String {
        servers[server]["routes"][0]["handle"]
            .as_array()
            .and_then(|h| h.iter().find(|h| h["handler"] == "reverse_proxy"))
            .map(|h| h["upstreams"][0]["dial"].to_string())
            .unwrap_or_default()
    };
    assert_eq!(
        servers["seedling_http_80"]["listen"],
        serde_json::json!([":80"])
    );
    assert_eq!(
        servers["seedling_http_8080"]["listen"],
        serde_json::json!([":8080"])
    );
    assert!(dial("seedling_http_80").contains(":3000"), "{json}");
    assert!(dial("seedling_http_8080").contains(":4000"), "{json}");
}

// spec: PRX#port-scope
#[test]
fn tls_ingresses_on_two_ports_get_their_own_servers() {
    let mut a = https_vhost("x.example.com", "[fd5e::1]:3000");
    a.redirect = None;
    let mut b = https_vhost("x.example.com", "[fd5e::2]:4000");
    b.port = 8443;
    b.redirect = None;
    let config = ProxyConfig {
        listeners: [443, 8443]
            .into_iter()
            .flat_map(|port| {
                [ProxyListenerProto::Https, ProxyListenerProto::Quic]
                    .map(|proto| ProxyListener { port, proto })
            })
            .collect(),
        virtual_hosts: vec![a, b],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let servers = &json["apps"]["http"]["servers"];

    assert_eq!(
        servers["seedling_https_443"]["listen"],
        serde_json::json!([":443"])
    );
    assert_eq!(
        servers["seedling_https_8443"]["listen"],
        serde_json::json!([":8443"])
    );
    for (server, upstream) in [
        ("seedling_https_443", ":3000"),
        ("seedling_https_8443", ":4000"),
    ] {
        let routes = own_routes(&servers[server]);
        assert_eq!(routes.len(), 1, "{server} serves only its own ingress");
        assert!(routes[0].to_string().contains(upstream), "{server}");
    }
}

// spec: PRX#port-scope
#[test]
fn a_redirect_answers_only_on_the_port_it_names() {
    let mut vhost = https_vhost("x.example.com", "[fd5e::1]:3000");
    vhost.redirect = Some(HttpRedirect {
        from_port: 80,
        to_port: 443,
        code: 308,
    });
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 80,
                proto: ProxyListenerProto::Http,
            },
            ProxyListener {
                port: 8080,
                proto: ProxyListenerProto::Http,
            },
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Https,
            },
        ],
        virtual_hosts: vec![vhost],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let servers = &json["apps"]["http"]["servers"];
    assert!(servers["seedling_http_80"].is_object());
    assert!(
        servers["seedling_http_8080"].is_null(),
        "another plaintext port must not answer for the redirect"
    );
}

// spec: PRX#proxy-upgrades
// A document cached before vhosts carried a port is replayed as the daemon
// that wrote it served it: each vhost on every port of its protocol.
#[test]
fn old_cached_vhosts_without_a_port_replay_on_every_port_of_their_class() {
    let old = r#"{
      "listeners":[{"port":80,"proto":"Http"},{"port":8080,"proto":"Http"},
                   {"port":443,"proto":"Https"},{"port":443,"proto":"Quic"}],
      "virtual_hosts":[
        {"hostname":"plain.example.com","tls_acme":false,"redirect":null,"routes":[]},
        {"hostname":"app.example.com","tls_acme":true,"redirect":null,"routes":[]}],
      "l4_routes":[],"warm_cert_hostnames":[],"cert_endpoint_url":null
    }"#;
    let cfg = super::startup::parse_cached_proxy_config(old)
        .expect("a cached config from before vhosts carried a port must still load");
    let served: Vec<(&str, u16)> = cfg
        .virtual_hosts
        .iter()
        .map(|vh| (vh.hostname.as_str(), vh.port))
        .collect();
    assert_eq!(
        served,
        [
            ("plain.example.com", 80),
            ("plain.example.com", 8080),
            ("app.example.com", 443)
        ]
    );
}

// spec: PRX#plaintext-ingresses
// The proxy makes any server off its HTTP port TLS unless told not to, so a
// plaintext ingress on :8080 answered plain HTTP clients with an error.
#[test]
fn plaintext_servers_on_any_port_opt_out_of_automatic_https() {
    let config = build_proxy_config(
        &[
            (
                plaintext_ingress("x.example.com", 80),
                service_upstream(3000),
            ),
            (
                plaintext_ingress("x.example.com", 8080),
                service_upstream(4000),
            ),
        ],
        &[],
    );
    let json = build_caddy_config(&config);
    for server in ["seedling_http_80", "seedling_http_8080"] {
        assert_eq!(
            json["apps"]["http"]["servers"][server]["automatic_https"]["disable"], true,
            "{server}"
        );
    }
}

// spec: PRX#plaintext-ingresses
#[test]
fn tls_servers_keep_automatic_https() {
    let mut vhost = https_vhost("x.example.com", "[fd5e::1]:3000");
    vhost.port = 8443;
    vhost.redirect = None;
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 8443,
            proto: ProxyListenerProto::Https,
        }],
        virtual_hosts: vec![vhost],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    assert!(json["apps"]["http"]["servers"]["seedling_https_8443"]["automatic_https"].is_null());
}

// spec: PRX#route-selection
#[test]
fn a_proxied_route_with_no_upstreams_answers_503() {
    let mut vhost = http_vhost("example.com", "[fd5e::1]:3000");
    vhost.routes[0].handler = ProxyRouteHandler::ReverseProxy {
        upstreams: vec![],
        proxy: Box::new(default_proxy()),
    };
    let config = ProxyConfig {
        listeners: vec![ProxyListener {
            port: 80,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![vhost],
        l4_routes: vec![],
        dtls_routes: vec![],
        service_listeners: vec![],
        warm_cert_hostnames: Default::default(),
        cert_endpoint_url: None,
        renewal_ratios: Default::default(),
        internal_ca: Default::default(),
    };
    let json = build_caddy_config(&config);
    let routes = json["apps"]["http"]["servers"]["seedling_http_80"]["routes"]
        .as_array()
        .unwrap();
    let route = routes
        .iter()
        .find(|r| r["match"][0]["host"][0] == "example.com")
        .expect("the route is still emitted");
    let handlers: Vec<&serde_json::Value> = route["handle"].as_array().unwrap().iter().collect();
    assert!(handlers.iter().all(|h| h["handler"] != "reverse_proxy"));
    let last = handlers.last().unwrap();
    assert_eq!(last["handler"], "static_response");
    assert_eq!(last["status_code"], 503);
}

// spec: PRX#proxy-upgrades
#[test]
fn a_cached_config_from_before_dtls_termination_still_parses_and_renders_as_it_did() {
    // A TLS route without a hostname, and a UDP route, which is what a DTLS
    // ingress was cached as, since its datagrams were passed through.
    let cached = r#"{
      "listeners":[],"virtual_hosts":[],
      "l4_routes":[
        {"port":5432,"proto":"Tcp","upstreams":["[fd5e::1]:5432"],"terminate_tls":true},
        {"port":5684,"proto":"Udp","upstreams":["[fd5e::2]:5684"]}
      ],
      "warm_cert_hostnames":[],"cert_endpoint_url":null
    }"#;
    let config = crate::system::caddy::startup::parse_cached_proxy_config(cached)
        .expect("the old shape still parses");
    assert!(config.dtls_routes.is_empty());

    let json = build_caddy_config(&config);
    let servers = &json["apps"]["layer4"]["servers"];
    let tls = &servers["l4_tcp_5432"]["routes"][0];
    assert!(tls["match"].is_null(), "no name to route by was recorded");
    assert_eq!(tls["handle"][0]["handler"], "tls");
    assert_eq!(
        servers["l4_udp_5684"]["routes"][0]["handle"][0]["handler"],
        "proxy"
    );
    assert!(json["apps"]["seedling_dtls"].is_null());
}

// spec: PRX#shared-ports
#[test]
fn an_https_server_answers_only_to_the_names_it_serves() {
    let mut other = https_vhost("other.example.com", "[fd5e::2]:8080");
    other.redirect = None;
    let mut elsewhere = https_vhost("elsewhere.example.com", "[fd5e::3]:8080");
    elsewhere.port = 8443;
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Https,
            },
            ProxyListener {
                port: 8443,
                proto: ProxyListenerProto::Https,
            },
        ],
        virtual_hosts: vec![
            https_vhost("web.example.com", "[fd5e::1]:8080"),
            other,
            elsewhere,
        ],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let policies =
        &json["apps"]["http"]["servers"]["seedling_https_443"]["tls_connection_policies"];
    assert_eq!(
        policies.as_array().unwrap().len(),
        1,
        "no policy to fall back to"
    );
    assert_eq!(
        policies[0]["match"]["sni"],
        serde_json::json!(["other.example.com", "web.example.com"]),
        "a name served on another port is not answered here"
    );
}

/// Whether the route matcher `matcher` lets a request through whose `Host`
/// header is `host`, by its header pattern as the proxy applies it.
fn host_header_passes(matcher: &serde_json::Value, host: &str) -> bool {
    let pattern = matcher["header_regexp"]["Host"]["pattern"]
        .as_str()
        .unwrap();
    regex_automata::meta::Regex::new(pattern)
        .unwrap()
        .is_match(host)
}

// spec: PRX#port-scope
#[test]
fn a_route_matches_a_host_header_with_no_port_or_the_listeners_port_only() {
    let matcher = super::config::host_match("Web.example", 8443, []);
    for host in ["web.example", "WEB.Example", "web.example:8443"] {
        assert!(host_header_passes(&matcher, host), "{host}");
    }
    for host in [
        "web.example:8444",
        "web.example:",
        "web.example:84430",
        "web.example:0",
        "xweb.example",
        "web.example.evil.example",
        "webxexample",
        "web.example:8443:8443",
    ] {
        assert!(!host_header_passes(&matcher, host), "{host}");
    }
    assert_eq!(matcher["host"][0], "Web.example");
}

// spec: PRX#port-scope
#[test]
fn an_ip_literal_hostname_matches_with_or_without_brackets() {
    let matcher = super::config::host_match("2001:db8::1", 443, []);
    for host in ["[2001:db8::1]", "[2001:db8::1]:443", "2001:db8::1"] {
        assert!(host_header_passes(&matcher, host), "{host}");
    }
    assert!(!host_header_passes(&matcher, "[2001:db8::1]:444"));
}

// spec: PRX#port-scope
#[test]
fn every_emitted_route_applies_the_host_port_check() {
    let mut shop = https_vhost("shop.example", "10.0.0.1:80");
    shop.routes.push(ProxyRoute {
        prefix: "/api".to_string(),
        handler: shop.routes[0].handler.clone(),
    });
    let config = ProxyConfig {
        listeners: vec![
            ProxyListener {
                port: 80,
                proto: ProxyListenerProto::Http,
            },
            ProxyListener {
                port: 443,
                proto: ProxyListenerProto::Https,
            },
        ],
        virtual_hosts: vec![shop, http_vhost("plain.example", "10.0.0.2:80")],
        ..Default::default()
    };
    let json = build_caddy_config(&config);
    let mut checked = 0;
    for server in json["apps"]["http"]["servers"]
        .as_object()
        .unwrap()
        .values()
    {
        for route in server["routes"].as_array().unwrap() {
            for set in route["match"].as_array().into_iter().flatten() {
                if set.get("host").is_some() {
                    assert!(set["header_regexp"]["Host"]["pattern"].is_string(), "{set}");
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 0);
}

/// The handler names of a chain, in order.
fn chain_names(handle: &[serde_json::Value]) -> Vec<&str> {
    handle
        .iter()
        .map(|h| h["handler"].as_str().unwrap_or_default())
        .collect()
}

/// The one handler named `name` in a chain, wherever it sits.
fn handler<'a>(handle: &'a [serde_json::Value], name: &str) -> &'a serde_json::Value {
    let mut found = handle.iter().filter(|h| h["handler"] == name);
    let one = found
        .next()
        .unwrap_or_else(|| panic!("no {name} in {:?}", chain_names(handle)));
    assert!(
        found.next().is_none(),
        "several {name} in {:?}",
        chain_names(handle)
    );
    one
}

// spec: PRX#forwarding-fields
#[test]
fn a_proxied_route_of_an_ingress_sets_every_forwarding_field() {
    let handle = handle_for(&vhost_with(
        "app.example.com",
        vec![limited_route("/", None)],
    ));
    assert_eq!(chain_names(&handle), ["map", "headers", "reverse_proxy"]);

    let map = handler(&handle, "map");
    assert_eq!(map["source"], "{http.request.remote.host}");
    assert_eq!(
        map["destinations"],
        serde_json::json!(["{seedling.forwarded.for}"])
    );

    assert_eq!(
        handler(&handle, "headers")["request"],
        serde_json::json!({
            "set": {
                "X-Forwarded-For": ["{http.request.remote.host}"],
                "X-Forwarded-Proto": ["{http.request.scheme}"],
                "X-Forwarded-Host": ["{http.request.hostport}"],
                "X-Forwarded-Port": ["{http.request.local.port}"],
                "Forwarded": [
                    "for={seedling.forwarded.for};proto=\"{http.request.scheme}\";host=\"{http.request.hostport}\""
                ],
            },
            "delete": ["X-Real-IP"],
        })
    );
}

// spec: PRX#forwarding-fields
#[test]
fn the_forwarded_for_parameter_brackets_an_ipv6_address_only() {
    let handle = handle_for(&vhost_with(
        "app.example.com",
        vec![limited_route("/", None)],
    ));
    let map = handler(&handle, "map");
    let mapping = &map["mappings"][0];
    let regex =
        regex_automata::meta::Regex::new(mapping["input_regexp"].as_str().unwrap()).unwrap();
    assert_eq!(mapping["outputs"], serde_json::json!(["\"[${1}]\""]));
    // Expanded as the proxy expands it: `${1}` is the first capture.
    let bracketed = |peer: &str| {
        let mut caps = regex.create_captures();
        regex.captures(peer, &mut caps);
        caps.get_group(1)
            .map(|group| format!("\"[{}]\"", &peer[group.range()]))
    };
    for peer in ["2001:db8::1", "::1", "::ffff:192.0.2.1", "fd5e:0:0:ff00::2"] {
        assert_eq!(bracketed(peer), Some(format!("\"[{peer}]\"")), "{peer}");
    }
    assert_eq!(bracketed("192.0.2.1"), None);
    assert_eq!(
        map["defaults"],
        serde_json::json!(["\"{http.request.remote.host}\""])
    );
}

// spec: PRX#forwarding-fields
// spec: PRX#header-operations
#[test]
fn an_apps_request_operation_on_a_forwarding_field_prevails() {
    let handle = handle_for(&vhost_with(
        "app.example.com",
        vec![headed_route(
            "/",
            crate::system::types::RouteHeaders {
                request: ops(
                    &[("X-Forwarded-For", &["203.0.113.9"])],
                    &[],
                    &["Forwarded"],
                ),
                response: Default::default(),
            },
            None,
        )],
    ));
    // The proxy applies its own request operations after setting its
    // forwarding fields, and after every handler ahead of it, so the app's
    // operations go there and are the last word.
    let proxy = handler(&handle, "reverse_proxy");
    assert_eq!(proxy["handler"], "reverse_proxy");
    assert_eq!(
        proxy["headers"]["request"]["set"]["X-Forwarded-For"],
        serde_json::json!(["203.0.113.9"])
    );
    assert_eq!(
        proxy["headers"]["request"]["delete"],
        serde_json::json!(["Forwarded"])
    );
}

// spec: PRX#forwarding-fields
// spec: PRX#route-selection
#[test]
fn a_route_with_no_upstreams_forwards_nothing() {
    let mut route = limited_route("/", None);
    let ProxyRouteHandler::ReverseProxy { upstreams, .. } = &mut route.handler else {
        panic!("expected a reverse proxy route")
    };
    upstreams.clear();
    let handle = handle_for(&vhost_with("app.example.com", vec![route]));
    assert_eq!(chain_names(&handle), ["static_response"]);
}

// spec: PRX#forwarding-fields
// spec: PRX#proxy-upgrades
#[test]
fn a_configuration_persisted_before_the_forwarding_fields_renders_with_them() {
    let old = r#"{
      "listeners":[{"port":80,"proto":"Http"}],
      "virtual_hosts":[{"hostname":"app.example.com","tls_acme":false,"redirect":null,
        "routes":[{"prefix":"/","handler":{"ReverseProxy":{
          "upstreams":["http://[fd5e::1]:3000"],
          "proxy":{"compress":null,"balance":{"policy":"round_robin","try_duration_secs":5.0,"interval_secs":0.25}}
        }}}]}],
      "l4_routes":[],"warm_cert_hostnames":[],"cert_endpoint_url":null
    }"#;
    let cfg = super::startup::parse_cached_proxy_config(old).expect("the old config loads");
    assert_eq!(
        chain_names(&handle_for(&cfg)),
        ["map", "headers", "reverse_proxy"]
    );
}
