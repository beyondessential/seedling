use std::collections::BTreeMap;

use seedling_protocol::names::AppName;
use serde_json::{Value, json};

use crate::{
    defs::service::{ResolvedRouteProxy, ServiceId},
    system::{
        caddy::config::{build_caddy_config, render},
        types::{
            HttpServiceRef, L4Proto, L4Route, ProxyConfig, ProxyListener, ProxyListenerProto,
            ProxyRoute, ProxyRouteHandler, RedirectSegment, RouteHeaderOps, RouteProxy,
            ServiceListener, VirtualHost,
        },
    },
};

fn web() -> HttpServiceRef {
    HttpServiceRef {
        app: AppName::new_unchecked("shop"),
        service: ServiceId::named("web"),
    }
}

fn proxied(prefix: &str, upstreams: &[&str], request: RouteHeaderOps) -> ProxyRoute {
    let mut proxy = RouteProxy::unlimited(ResolvedRouteProxy::default());
    proxy.headers.request = request;
    ProxyRoute {
        prefix: prefix.to_owned(),
        handler: ProxyRouteHandler::ReverseProxy {
            upstreams: upstreams.iter().map(|u| format!("http://{u}")).collect(),
            proxy: Box::new(proxy),
        },
    }
}

fn l4(port: u16, hostname: Option<&str>) -> L4Route {
    L4Route {
        port,
        proto: L4Proto::Tcp,
        upstreams: vec!["[::1]:61000".to_owned()],
        http_service: Some(web()),
        terminate_tls: hostname.is_some(),
        hostname: hostname.map(str::to_owned),
    }
}

/// An HTTP service with a plain and a TLS ingress, whose routes go to pods
/// that say which they are.
fn served() -> ProxyConfig {
    let ops = |op: &str| {
        let value = BTreeMap::from([("X-Forwarded-For".to_owned(), vec!["203.0.113.9".into()])]);
        match op {
            "add" => RouteHeaderOps {
                add: value,
                ..Default::default()
            },
            "replace" => RouteHeaderOps {
                replace: value,
                ..Default::default()
            },
            _ => RouteHeaderOps {
                remove: vec!["X-Forwarded-For".to_owned()],
                ..Default::default()
            },
        }
    };
    ProxyConfig {
        service_listeners: vec![ServiceListener {
            service: web(),
            port: 61000,
            service_port: 80,
            routes: vec![
                proxied("/", &["[::1]:9001"], Default::default()),
                proxied("/api", &["[::1]:9002"], Default::default()),
                proxied("/idle", &[], Default::default()),
                proxied("/add", &["[::1]:9002"], ops("add")),
                proxied("/replace", &["[::1]:9002"], ops("replace")),
                proxied("/remove", &["[::1]:9002"], ops("remove")),
                ProxyRoute {
                    prefix: "/old".to_owned(),
                    handler: ProxyRouteHandler::RouteRedirect {
                        target: vec![RedirectSegment::Literal("/new".into())],
                        code: 308,
                        headers: Default::default(),
                    },
                },
            ],
        }],
        l4_routes: vec![l4(8080, None), l4(8443, Some("web.internal"))],
        warm_cert_hostnames: ["web.internal".to_owned()].into(),
        ..Default::default()
    }
}

// spec: PRX#http-service-serving
#[test]
fn a_listener_answers_for_its_service_alone_whatever_name_is_asked_for() {
    let json = build_caddy_config(&served());
    let server = &json["apps"]["http"]["servers"]["seedling_service_61000"];
    assert_eq!(server["listen"], json!(["tcp6/:61000"]));
    assert_eq!(server["protocols"], json!(["h1"]));
    assert_eq!(server["automatic_https"], json!({ "disable": true }));
    assert_eq!(server["listener_wrappers"][0]["allow"], json!(["::1/128"]));
    assert!(
        !server.to_string().contains("\"host\""),
        "no route is picked by name"
    );
    let paths: Vec<&Value> = server["routes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["terminal"] == true)
        .map(|r| &r["match"][0]["path"][0])
        .collect();
    assert_eq!(paths.last(), Some(&&Value::Null), "`/` comes last");
    assert!(paths.contains(&&json!("/api*")) && paths.contains(&&json!("/old")));
}

// spec: ING#declaration
// spec: PRX#forwarding-fields
#[test]
fn an_ingress_on_an_http_service_is_handed_to_its_listener_with_the_client() {
    let json = build_caddy_config(&served());
    let servers = &json["apps"]["layer4"]["servers"];
    let handed = json!({
        "handler": "proxy",
        "upstreams": [{ "dial": ["[::1]:61000"] }],
        "proxy_protocol": "v2",
    });
    assert_eq!(servers["l4_tcp_8080"]["routes"][0]["handle"][0], handed);
    assert_eq!(servers["l4_tcp_8443"]["routes"][0]["handle"][1], handed);
}

// spec: PRX#http-service-serving
#[test]
fn a_listener_s_port_is_among_those_the_document_binds() {
    let mut config = served();
    assert!(render(&config).conflicting_binds().is_empty());
    config.listeners.push(ProxyListener {
        port: 61000,
        proto: ProxyListenerProto::Http,
    });
    config.l4_routes.push(l4(61000, None));
    assert_eq!(render(&config).conflicting_binds().len(), 1);
}

// spec: PRX#proxy-upgrades
#[test]
fn a_configuration_cached_before_listeners_existed_loads_and_round_trips_since() {
    let mut doc = serde_json::to_value(served()).unwrap();
    let back = crate::system::caddy::startup::parse_cached_proxy_config(&doc.to_string())
        .expect("round-trips");
    assert_eq!(back.service_listeners[0].service, web());
    assert_eq!(back.l4_routes[0].http_service, Some(web()));

    doc.as_object_mut().unwrap().remove("service_listeners");
    for route in doc["l4_routes"].as_array_mut().unwrap() {
        route.as_object_mut().unwrap().remove("http_service");
        route["upstreams"] = json!(["[fd5e::1]:80"]);
    }
    let old = crate::system::caddy::startup::parse_cached_proxy_config(&doc.to_string())
        .expect("an older document loads");
    assert!(old.service_listeners.is_empty());
    let json = build_caddy_config(&old);
    assert_eq!(
        json["apps"]["layer4"]["servers"]["l4_tcp_8080"]["routes"][0]["handle"][0],
        json!({ "handler": "proxy", "upstreams": [{ "dial": ["[fd5e::1]:80"] }] })
    );
}

/// A pod that answers with its name and the forwarding fields it was sent.
fn pod(name: &str, port: u16) -> Value {
    let fields: String = super::forwarding_fields()
        .iter()
        .map(|(field, _)| format!("{field}=[{{http.request.header.{field}}}]\n"))
        .collect();
    json!({
        "listen": [format!("tcp6/:{port}")],
        "automatic_https": { "disable": true },
        "routes": [{ "handle": [{
            "handler": "static_response",
            "body": format!("pod={name}\n{fields}"),
        }]}],
    })
}

/// What one request was answered with, by the script [`ask`] runs.
struct Answer(String);

impl Answer {
    fn status(&self) -> &str {
        self.0.split(' ').nth(1).unwrap_or_default()
    }

    fn line(&self, name: &str) -> &str {
        self.0
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_else(|| panic!("no {name} in {}", self.0))
    }

    fn fields(&self) -> [&str; 6] {
        super::forwarding_fields().map(|(field, _)| {
            self.line(field)
                .strip_prefix('[')
                .and_then(|v| v.strip_suffix(']'))
                .expect("bracketed")
        })
    }
}

/// Run the proxy image over `config` with no network, and have `requests`
/// made inside it: each a shell command writing the response.
fn ask(config: &Value, requests: &[(&str, String)]) -> BTreeMap<String, Answer> {
    let image = std::env::var("SEEDLING_CADDY_IMAGE")
        .unwrap_or_else(|_| crate::system::caddy::startup::CADDY_IMAGE.to_owned());
    let runtime = std::env::var("CONTAINER_RUNTIME").unwrap_or_else(|_| "podman".to_owned());
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("caddy.json"), config.to_string()).expect("write config");
    let mut script = "mkdir -p /run/caddy-admin && \
                      caddy start --config /cfg/caddy.json >/tmp/log 2>&1 || cat /tmp/log\n"
        .to_owned();
    for (name, command) in requests {
        script.push_str(&format!("echo; echo '==> {name}'; {command}\n"));
    }
    std::fs::write(dir.path().join("ask.sh"), script).expect("write script");
    let output = std::process::Command::new(&runtime)
        .args(["run", "--rm", "--network", "none"])
        .args(["--sysctl", "net.ipv6.conf.all.disable_ipv6=0"])
        .args(["--sysctl", "net.ipv6.conf.lo.disable_ipv6=0"])
        .args(["--add-host", "web.internal:127.0.0.1", "-v"])
        .arg(format!("{}:/cfg:ro,Z", dir.path().display()))
        .arg(&image)
        .args(["sh", "/cfg/ask.sh"])
        .output()
        .unwrap_or_else(|e| panic!("could not run `{runtime}`: {e}"));
    let said = String::from_utf8_lossy(&output.stdout).replace('\r', "");
    let answers: BTreeMap<String, Answer> = said
        .split("==> ")
        .skip(1)
        .filter_map(|part| part.split_once('\n'))
        .map(|(name, answer)| (name.to_owned(), Answer(answer.to_owned())))
        .collect();
    assert_eq!(
        answers.len(),
        requests.len(),
        "{said}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    answers
}

/// A request for `path` to `port` at `addr`, carrying `fields`, whose client
/// stays for the answer: the proxy drops a request whose client has gone.
fn request(addr: &str, port: u16, path: &str, fields: &[&str]) -> String {
    let fields: String = fields.iter().map(|f| format!("{f}\\r\\n")).collect();
    format!(
        "(printf 'GET {path} HTTP/1.1\\r\\nHost: any.example:8\\r\\n{fields}Connection: close\\r\\n\\r\\n'; sleep 0.5) \
         | nc -w 5 {addr} {port}"
    )
}

/// What the configuration means is the proxy's to say, so the way requests
/// are told apart and forwarded is tried against the proxy itself.
// spec: PRX#http-service-serving
// spec: PRX#route-selection
// spec: PRX#forwarding-fields
// spec: PRX#header-operations
#[test]
#[ignore = "needs a container runtime and the proxy image; run by the caddy-config workflow"]
fn requests_reach_their_route_with_their_forwarding_fields_in_the_proxy_image() {
    let mut served = served();
    // The same routes at ingresses the proxy terminates HTTP for.
    for (hostname, port, tls_acme) in [("any.example", 8, false), ("web.internal", 9443, true)] {
        served.listeners.push(ProxyListener {
            port,
            proto: if tls_acme {
                ProxyListenerProto::Https
            } else {
                ProxyListenerProto::Http
            },
        });
        served.virtual_hosts.push(VirtualHost {
            hostname: hostname.to_owned(),
            port,
            tls_acme,
            redirect: None,
            routes: served.service_listeners[0].routes.clone(),
        });
    }
    let mut config = build_caddy_config(&served);
    config["apps"]["http"]["servers"]["site"] = pod("site", 9001);
    config["apps"]["http"]["servers"]["api"] = pod("api", 9002);

    let direct = |path: &str, fields: &[&str]| request("::1", 61000, path, fields);
    let ingress = |path: &str, fields: &[&str]| request("127.0.0.1", 8, path, fields);
    let over_tls = |port: u16| {
        format!(
            "for i in 1 2 3 4 5; do wget -q -O - --no-check-certificate \
             --header 'X-Forwarded-For: 198.51.100.7' https://web.internal:{port}/api \
             2>/tmp/err && break; sleep 1; done; cat /tmp/err"
        )
    };
    let forged = [
        "X-Forwarded-For: 198.51.100.7",
        "X-Real-IP: 198.51.100.7",
        "X-Forwarded-Proto: gopher",
    ];
    let answers = ask(
        &config,
        &[
            ("root", direct("/page", &[])),
            ("api", direct("/api/items", &[])),
            ("idle", direct("/idle", &[])),
            ("old", direct("/old", &[])),
            ("forwarded", direct("/", &forged[..2])),
            (
                "braces",
                direct("/", &["X-Forwarded-Host: {http.request.uri}"]),
            ),
            ("add", direct("/add", &[])),
            ("add-to", direct("/add", &["X-Forwarded-For: 198.51.100.7"])),
            ("add-beside", direct("/add", &["X-Real-IP: 198.51.100.7"])),
            ("replace", direct("/replace", &["X-Real-IP: 198.51.100.7"])),
            ("remove", direct("/remove", &[])),
            ("plain", request("127.0.0.1", 8080, "/api", &forged)),
            ("tls", over_tls(8443)),
            ("http", ingress("/api", &forged)),
            ("http-add", ingress("/add", &forged)),
            ("http-replace", ingress("/replace", &forged)),
            ("http-remove", ingress("/remove", &forged)),
            ("https", over_tls(9443)),
            ("v4", request("127.0.0.1", 61000, "/", &[])),
        ],
    );

    let own = [
        "::1",
        "http",
        "any.example:8",
        "80",
        "",
        "for=\"[::1]\";proto=\"http\";host=\"any.example:8\"",
    ];
    assert_eq!(answers["root"].line("pod"), "site");
    assert_eq!(answers["root"].fields(), own);
    assert_eq!(answers["api"].line("pod"), "api");
    assert_eq!(answers["idle"].status(), "503");
    assert_eq!(answers["old"].status(), "308");
    assert_eq!(
        answers["forwarded"].fields(),
        ["198.51.100.7", "", "", "", "198.51.100.7", ""],
        "exactly those the pod sent"
    );
    assert_eq!(
        answers["braces"].fields(),
        ["", "", "{http.request.uri}", "", "", ""]
    );

    assert_eq!(answers["add"].fields()[0], "::1, 203.0.113.9");
    assert_eq!(answers["add-to"].fields()[0], "198.51.100.7, 203.0.113.9");
    assert_eq!(answers["add-beside"].fields()[0], "203.0.113.9");
    assert_eq!(answers["replace"].fields()[0], "203.0.113.9");
    assert_eq!(answers["remove"].fields()[0], "");
    assert_eq!(answers["remove"].fields()[1..], own[1..]);

    assert_eq!(answers["plain"].line("pod"), "api");
    assert_eq!(
        answers["plain"].fields(),
        [
            "127.0.0.1",
            "http",
            "any.example:8",
            "8080",
            "",
            "for=\"127.0.0.1\";proto=\"http\";host=\"any.example:8\"",
        ],
        "none of what the client of an ingress sent"
    );
    assert_eq!(answers["tls"].line("pod"), "api");
    assert_eq!(answers["tls"].fields()[..2], ["127.0.0.1", "https"]);
    assert_eq!(answers["tls"].fields()[3], "8443");

    let http = [
        "127.0.0.1",
        "http",
        "any.example:8",
        "8",
        "",
        "for=\"127.0.0.1\";proto=\"http\";host=\"any.example:8\"",
    ];
    assert_eq!(answers["http"].line("pod"), "api");
    assert_eq!(answers["http"].fields(), http);
    // Field lines are joined here with a comma alone, so this is two of them.
    for (name, client) in [
        ("http-add", "127.0.0.1,203.0.113.9"),
        ("http-replace", "203.0.113.9"),
        ("http-remove", ""),
    ] {
        assert_eq!(answers[name].fields()[0], client, "{name}");
        assert_eq!(answers[name].fields()[1..], http[1..], "{name}");
    }
    assert_eq!(answers["https"].line("pod"), "api");
    assert_eq!(
        answers["https"].fields(),
        [
            "127.0.0.1",
            "https",
            "web.internal:9443",
            "9443",
            "",
            "for=\"127.0.0.1\";proto=\"https\";host=\"web.internal:9443\"",
        ]
    );

    assert!(
        !answers["v4"].0.contains("pod="),
        "nothing answers at the proxy's IPv4 address: {}",
        answers["v4"].0
    );
}

/// When the pod below says it answers.
const POD_DATE: &str = "Sun, 06 Nov 1994 08:49:37 GMT";

/// A pod that answers with each line of the request's fields in `names`, and
/// with two lines of its own in `X-Multi`.
fn pod_showing_lines(port: u16, names: &[&str]) -> Value {
    let lines: String = names
        .iter()
        .map(|name| {
            format!("{name}={{{{range index .Req.Header \"{name}\"}}}}[{{{{.}}}}]{{{{end}}}}\n")
        })
        .collect();
    json!({
        "listen": [format!("tcp6/:{port}")],
        "automatic_https": { "disable": true },
        "routes": [{ "handle": [
            { "handler": "templates" },
            {
                "handler": "static_response",
                "headers": { "Content-Type": ["text/plain"], "X-Multi": ["pod", "pod2"], "Date": [POD_DATE] },
                "body": lines,
            },
        ]}],
    })
}

// spec: PRX#header-operations
#[test]
#[ignore = "needs a container runtime and the proxy image; run by the caddy-config workflow"]
fn header_operations_reach_the_other_side_as_declared_in_the_proxy_image() {
    let several = |fields: &[&str]| RouteHeaderOps {
        replace: fields
            .iter()
            .map(|field| ((*field).to_owned(), vec!["a".to_owned(), "b".to_owned()]))
            .collect(),
        ..Default::default()
    };
    let replaced = ["X-Multi", "X-Forwarded-For", "X-Forwarded-Port", "Via"];
    let mut multi = proxied("/", &["[::1]:9001"], several(&replaced));
    let ProxyRouteHandler::ReverseProxy { proxy, .. } = &mut multi.handler else {
        unreachable!("built as a proxied route")
    };
    proxy.headers.response = several(&["X-Multi"]);
    // Fields the proxy's HTTP client would supply where there are none.
    let supplied = ["User-Agent", "Accept-Encoding"];
    let removed = RouteHeaderOps {
        remove: supplied.map(str::to_owned).into(),
        ..Default::default()
    };
    let mut removing_both = proxied("/removed", &["[::1]:9001"], removed);
    let ProxyRouteHandler::ReverseProxy { proxy, .. } = &mut removing_both.handler else {
        unreachable!("built as a proxied route")
    };
    proxy.headers.response.remove = ["Date", "Server", "Via", "X-Multi"]
        .map(str::to_owned)
        .into();
    let routes = vec![
        multi,
        removing_both,
        ProxyRoute {
            prefix: "/old".to_owned(),
            handler: ProxyRouteHandler::RouteRedirect {
                target: vec![RedirectSegment::Literal("/new".into())],
                code: 308,
                headers: several(&["X-Multi"]),
            },
        },
    ];

    let mut config = build_caddy_config(&ProxyConfig {
        listeners: vec![ProxyListener {
            port: 8,
            proto: ProxyListenerProto::Http,
        }],
        virtual_hosts: vec![VirtualHost {
            hostname: "any.example".to_owned(),
            port: 8,
            tls_acme: false,
            redirect: None,
            routes: routes.clone(),
        }],
        service_listeners: vec![ServiceListener {
            service: web(),
            port: 61000,
            service_port: 80,
            routes,
        }],
        ..Default::default()
    });
    config["apps"]["http"]["servers"]["pod"] =
        pod_showing_lines(9001, &[&replaced[..], &supplied].concat());

    let sent = ["X-Multi: client", "X-Forwarded-For: 198.51.100.7"];
    // The proxy drops the fields a client names here before it forwards.
    let dropping = ["Connection: X-Multi"];
    let removing = ["User-Agent: client", "Accept-Encoding: br"];
    let answers = ask(
        &config,
        &[
            ("direct", request("::1", 61000, "/", &sent)),
            ("direct-old", request("::1", 61000, "/old", &[])),
            ("ingress", request("127.0.0.1", 8, "/", &sent)),
            ("ingress-old", request("127.0.0.1", 8, "/old", &[])),
            ("dropping", request("127.0.0.1", 8, "/", &dropping)),
            ("removed", request("127.0.0.1", 8, "/removed", &removing)),
            ("removed-none", request("::1", 61000, "/removed", &[])),
        ],
    );

    for name in ["removed", "removed-none"] {
        for field in supplied {
            assert_eq!(answers[name].line(field), "", "{name}: {field}");
        }
        let received = &answers[name].0;
        for field in ["Server: ", "Via: ", "X-Multi: "] {
            assert!(
                !received.lines().any(|line| line.starts_with(field)),
                "{name}: {received}"
            );
        }
        let dates: Vec<&str> = received
            .lines()
            .filter_map(|line| line.strip_prefix("Date: "))
            .collect();
        assert!(
            dates.len() == 1 && dates[0] != POD_DATE,
            "the proxy's own, in {name}: {received}"
        );
    }
    for (name, answer) in answers.iter().filter(|(n, _)| !n.starts_with("removed")) {
        let received: Vec<&str> = answer
            .0
            .lines()
            .filter(|line| line.starts_with("X-Multi: "))
            .collect();
        assert_eq!(
            received,
            ["X-Multi: a", "X-Multi: b"],
            "{name}: {}",
            answer.0
        );
    }
    for name in ["direct", "ingress", "dropping"] {
        let answer = &answers[name];
        assert_eq!(answer.line("X-Multi"), "[a][b]", "{name}");
        assert_eq!(answer.line("X-Forwarded-Port"), "[a][b]", "{name}");
        // The proxy writes these itself, so their values are joined.
        assert_eq!(answer.line("X-Forwarded-For"), "[a,b]", "{name}");
        assert_eq!(answer.line("Via"), "[a,b]", "{name}");
    }
}
