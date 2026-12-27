use super::*;
use defs::resource::ResourceKind;

// spec: SVC#declaration
#[test]
fn service_creates_resource() {
    let app = run_test_script_app(r#"let s = app.service("web");"#);
    let def = app.def.load();
    assert!(
        def.resources
            .keys()
            .any(|id| id.kind == ResourceKind::Service && &*id.name == "web")
    );
}

fn declared_port(app: &defs::app::App, kind: ResourceKind, name: &str) -> u16 {
    app.def
        .load()
        .resources
        .iter()
        .find(|(id, _)| id.kind == kind && id.name.as_str() == name)
        .map(|(_, resource)| match resource {
            defs::resource::Resource::Service(s) => s.port.get(),
            defs::resource::Resource::ExternalService(s) => s.port.get(),
            other => panic!("not a service: {other:?}"),
        })
        .expect("the service is declared")
}

// spec: SVC#service-ports
#[test]
fn a_service_has_the_port_its_first_declaration_gives() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 8080);
        if web.port() != 8080 { throw "port() is the number"; }
        if app.service("web").port() != 8080 { throw "naming it again keeps the port"; }
        if app.service("web", 8080).port() != 8080 { throw "so does giving the same port"; }
        if web.http().port() != 8080 { throw "an HTTP service has its service's port"; }
        let db = app.external_service("postgres", 5432);
        if db.port() != 5432 || app.external_service("postgres").port() != 5432 {
            throw "as for a service";
        }
    "#,
    );
    assert_eq!(declared_port(&app, ResourceKind::Service, "web"), 8080);
    assert_eq!(
        declared_port(&app, ResourceKind::ExternalService, "postgres"),
        5432
    );
}

// spec: SVC#service-ports
// spec: SVC#external-services
#[test]
fn a_port_other_than_the_one_a_service_has_throws() {
    for script in [
        r#"app.service("web", 80); app.service("web", 8080);"#,
        r#"app.service("web"); app.service("web", 8080);"#,
        r#"app.external_service("web", 80); app.external_service("web", 8080);"#,
    ] {
        let err = run_test_script_err(script).to_string();
        assert!(
            err.contains("'web'") && err.contains("8080"),
            "{script}: {err}"
        );
    }
    for declaration in ["service", "external_service"] {
        let msg = run_action_err(
            &format!(
                r#"
                app.{declaration}("web", 80);
                app.on_action("run-it", |rt, _param| {{ app.{declaration}("web", 8080); }});
                "#
            ),
            "run-it",
        );
        assert!(msg.contains("'web'") && msg.contains("8080"), "{msg}");
    }
}

// spec: SVC#external-services
#[test]
fn an_external_service_declared_without_a_port_throws() {
    let err = run_test_script_err(r#"app.external_service("upstream");"#).to_string();
    assert!(err.contains("'upstream' has no port"), "{err}");
}

// spec: SVC#service-ports
// spec: HTTP#declaration
#[test]
fn a_port_given_to_a_method_that_takes_none_says_where_it_goes() {
    for (script, declaration) in [
        (
            r#"app.service("web").port(80);"#,
            r#"app.service("web", 80)"#,
        ),
        (
            r#"app.service("web").http(80);"#,
            r#"app.service("web", 80)"#,
        ),
        (
            r#"app.service("web").http().port(80);"#,
            r#"app.service("web", 80)"#,
        ),
        (
            r#"app.external_service("db", 1).port(80);"#,
            r#"app.external_service("db", 80)"#,
        ),
    ] {
        let script = script.replace("\"db\"", "\"data\"");
        let declaration = declaration.replace("\"db\"", "\"data\"");
        let err = run_test_script_err(&script).to_string();
        assert!(err.contains(&declaration), "{script}: {err}");
    }
}

// spec: SVC#assigned-ports
#[test]
fn services_without_ports_are_assigned_different_ones_in_the_range() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web").http();
        let db = app.service("database");
        app.service("given", 80);
        if web.port() == db.port() { throw "two services share an assigned port"; }
        // Different numbers, so a pod can mount both.
        app.deployment("app").mount(web).mount(db);
    "#,
    );
    for name in ["web", "database"] {
        let port = declared_port(&app, ResourceKind::Service, name);
        assert!(
            crate::runtime::service_ports::ASSIGNED.contains(&port),
            "{name}: {port}"
        );
    }
    assert_eq!(declared_port(&app, ResourceKind::Service, "given"), 80);
}

// spec: SVC#assigned-ports
#[test]
fn an_anonymous_service_is_given_a_port_or_assigned_one() {
    let result = run_action(
        r#"
        let web = app.service("web");
        app.on_action("run-it", |rt, _param| {
            if app.service(8080).port() != 8080 { throw "the port given"; }
            let one = app.service();
            let two = app.service();
            if one.port() != one.port() { throw "one port for its lifetime"; }
            let ports = [one.port(), two.port(), web.port()];
            for (port, i) in ports {
                if port < 49152 { throw `${port} is out of the range`; }
                if ports.index_of(port) != i { throw `${port} is assigned twice`; }
            }
        });
    "#,
        "run-it",
    );
    assert!(matches!(result, OperationResult::Completed), "{result:?}");
}

// spec: SVC#service-ports
#[test]
fn service_port_rejects_invalid() {
    for declaration in ["service", "external_service"] {
        for port in ["0", "65536", "-1", r#""80""#, "80.0"] {
            let _ = run_test_script_err(&format!(r#"app.{declaration}("web", {port});"#));
        }
    }
}

// spec: HTTP#http-service-traffic
#[test]
fn a_raw_binding_to_an_http_service_fails_evaluation_whichever_is_declared_first() {
    for (script, workload) in [
        (
            r#"let s = app.service("web").http();
            app.deployment("site").image("docker.io/library/nginx:1").tcp(80, app.service("web"));"#,
            "deployment 'site'",
        ),
        (
            r#"let s = app.service("web");
            app.job("batch").image("docker.io/library/nginx:1").udp(80, s);
            s.http();"#,
            "job 'batch'",
        ),
        (
            r#"let s = app.service("web");
            app.deployment("site").image("docker.io/library/nginx:1").http(80, s.http()).tcp(80, s);"#,
            "deployment 'site'",
        ),
    ] {
        let (_, err) = crate::runtime::apps::evaluate_script(
            &seedling_protocol::names::AppName::new_unchecked("demo"),
            script,
            &std::collections::BTreeMap::new(),
            &crate::ScriptLimits::default(),
        );
        let err = err.unwrap_or_else(|| panic!("fails: {script}"));
        assert!(
            err.message().contains(workload) && err.message().contains("service 'web'"),
            "names the workload and the service: {err}"
        );
    }
}

// spec: HTTP#http-service-traffic
#[test]
fn a_raw_binding_to_an_http_service_throws_in_an_action() {
    for body in [
        r#"app.job().tcp(80, app.service("web"));"#,
        r#"app.job().udp(80, app.service("web"));"#,
        r#"let s = app.service(); s.http(); app.job().tcp(80, s);"#,
        r#"let s = app.service(); app.job().tcp(80, s); s.http();"#,
    ] {
        let msg = run_action_err(
            &format!(
                r#"app.service("web").http();
                app.on_action("run-it", |rt, _param| {{ {body} }});"#
            ),
            "run-it",
        );
        assert!(msg.contains("an HTTP service"), "{body}: {msg}");
    }
}

// spec: SVC#routing
#[test]
fn service_accepts_tcp_and_udp_routing() {
    run_test_script_app(
        r#"
        let svc = app.service("web");
        app.deployment("web")
            .tcp(8080, svc)
            .udp(9090, svc);
    "#,
    );
}

// spec: HTTP#declaration
#[test]
fn service_http_specialisation() {
    let app = run_test_script_app(
        r#"
        let h = app.service("api", 8080).http();
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Service && &*id.name == "api")
        .unwrap();
    if let defs::resource::Resource::Service(svc) = &def.resources[id] {
        assert!(svc.def.lock().http.is_some());
    } else {
        panic!("expected Service");
    }
}

// spec: HTTP#routes
#[test]
fn http_service_route() {
    run_test_script_app(
        r#"
        let h = app.service("web", 80).http();
        let r = h.route("/api");
    "#,
    );
}

// spec: HTTP#routes
#[test]
fn http_service_route_rejects_empty() {
    let _ = run_test_script_err(
        r#"
        let h = app.service("web", 80).http();
        h.route("");
    "#,
    );
}

// spec: HTTP#routes
#[test]
fn http_service_route_rejects_no_slash() {
    let _ = run_test_script_err(
        r#"
        let h = app.service("web", 80).http();
        h.route("api");
    "#,
    );
}

// spec: HTTP#routes
#[test]
fn http_service_route_rejects_a_brace_and_control_characters_but_not_a_tab() {
    for bad in [
        "/a{id}",
        "/{",
        "/a\\nb",
        "/a\\u0000b",
        "/a\\u007fb",
        "/a\\rb",
    ] {
        let err = run_test_script_err(&format!(
            r#"let h = app.service("web", 80).http(); h.route("{bad}");"#
        ));
        assert!(err.to_string().contains("route prefix"), "{bad:?}: {err}");
    }
    run_test_script_app(r#"let h = app.service("web", 80).http(); h.route("/a\tb");"#);
}

// spec: SVC#export
#[test]
fn service_exported_marks_service() {
    let app = run_test_script_app(r#"app.service("web").exported();"#);
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Service && &*id.name == "web")
        .unwrap();
    let defs::resource::Resource::Service(svc) = &def.resources[id] else {
        panic!("expected Service");
    };
    let svc_def = svc.def.lock();
    let opts = svc_def
        .exported
        .as_ref()
        .expect("service should be exported");
    assert!(opts.description.is_none());
}

// spec: SVC#export
#[test]
fn service_exported_with_description() {
    let app =
        run_test_script_app(r#"app.service("api").exported(#{ description: "main HTTP API" });"#);
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Service && &*id.name == "api")
        .unwrap();
    let defs::resource::Resource::Service(svc) = &def.resources[id] else {
        panic!("expected Service");
    };
    let svc_def = svc.def.lock();
    let desc = svc_def
        .exported
        .as_ref()
        .and_then(|o| o.description.as_deref())
        .unwrap();
    assert_eq!(desc, "main HTTP API");
}

// spec: SVC#external-services
#[test]
fn external_service_creates_resource() {
    let app = run_test_script_app(r#"let s = app.external_service("api", 5432);"#);
    let def = app.def.load();
    assert!(
        def.resources
            .keys()
            .any(|id| id.kind == ResourceKind::ExternalService && &*id.name == "api")
    );
}

// spec: SVC#external-services
#[test]
fn external_service_rejects_invalid_name() {
    let _ = run_test_script_err(r#"app.external_service("_bad");"#);
    let _ = run_test_script_err(r#"app.external_service("a");"#);
}

// spec: HTTP#compression
// spec: HTTP#balancing
#[test]
fn http_service_accepts_compress_and_balance() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http()
            .compress(#{ minimum_length: 1024 })
            .balance(#{ policy: "least_conn" });
        web.route("/api").balance(#{ try_duration: "10s" });
        web.route("/v1").compress(false);
    "#,
    );
    let def = app.def.load();
    let svc = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "web" => Some(s.clone()),
            _ => None,
        })
        .expect("web service");
    let service_def = svc.def.lock().clone();
    let http = service_def.http.clone().expect("http def");
    let service_level = service_def.proxy_settings();

    // Balancing is service-wide, not part of the HTTP surface.
    assert_eq!(
        service_def.balance.policy,
        Some(defs::service::LbPolicy::LeastConn)
    );
    assert!(http.compress.is_some());
    assert_eq!(
        http.settings("/api")
            .and_then(|r| r.balance.try_duration_secs),
        Some(10.0)
    );
    assert_eq!(
        http.settings("/v1").and_then(|r| r.compress.clone()),
        Some(defs::service::CompressDecl::Disabled)
    );

    // The route that named only a try duration keeps the service's policy.
    let api = defs::service::resolve(&service_level, http.settings("/api"));
    assert_eq!(api.balance.policy, defs::service::LbPolicy::LeastConn);
    assert_eq!(api.balance.try_duration_secs, 10.0);
    assert_eq!(api.compress.expect("on").minimum_length, 1024);

    // The route that switched compression off keeps the service's policy too.
    let v1 = defs::service::resolve(&service_level, http.settings("/v1"));
    assert!(v1.compress.is_none());
    assert_eq!(v1.balance.policy, defs::service::LbPolicy::LeastConn);
}

// spec: HTTP#compression
#[test]
fn compress_rejects_unknown_encoding() {
    let _ =
        run_test_script_err(r#"app.service("web", 80).http().compress(#{ encodings: ["br"] });"#);
}

// spec: HTTP#balancing
#[test]
fn balance_rejects_unknown_policy() {
    let _ = run_test_script_err(r#"app.service("web", 80).http().balance(#{ policy: "sticky" });"#);
}

// spec: HTTP#balancing
#[test]
fn balance_rejects_spinning_interval() {
    let _ = run_test_script_err(r#"app.service("web", 80).http().balance(#{ interval: "0s" });"#);
}

fn evaluate(script: &str) -> Option<crate::runtime::apps::ScriptError> {
    crate::runtime::apps::evaluate_script(
        &seedling_protocol::names::AppName::new_unchecked("demo"),
        script,
        &Default::default(),
        &crate::ScriptLimits::default(),
    )
    .1
}

// spec: HTTP#balancing
#[test]
fn a_route_resolving_to_a_spinning_balance_fails_evaluation_naming_the_route() {
    for script in [
        r#"let web = app.service("web", 80).http()
            .balance(#{ try_duration: "0s", interval: "0s" });
        web.route("/api").balance(#{ try_duration: "10s" });"#,
        r#"let web = app.service("web", 80).http();
        web.route("/api").balance(#{ interval: "0s", try_duration: "0s" });
        web.balance(#{ interval: "0s", try_duration: "0s" });
        web.route("/api").balance(#{ try_duration: "3s" });"#,
    ] {
        let err = evaluate(script).expect("the definition fails to evaluate");
        assert!(err.message().contains("route `/"), "names the route: {err}");
        assert!(err.message().contains("'web'"), "names the service: {err}");
    }
}

// spec: HTTP#balancing
#[test]
fn a_route_resolving_to_a_balance_that_does_not_spin_evaluates() {
    for script in [
        r#"let web = app.service("web", 80).http()
            .balance(#{ try_duration: "0s", interval: "0s" });
        web.route("/api").balance(#{ try_duration: "10s", interval: "1s" });"#,
        r#"let web = app.service("web", 80).http()
            .balance(#{ try_duration: "0s", interval: "0s" });
        web.route("/api").compress(false);"#,
        r#"app.service("web", 80).http().balance(#{ try_duration: "7s" });"#,
    ] {
        assert!(evaluate(script).is_none(), "{script}");
    }
}

// spec: APPS#proxy-settings
// spec: PRX#settings-inspection
#[test]
fn service_summary_reports_resolved_routes() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http()
            .compress(#{ minimum_length: 1024 })
            .balance(#{ policy: "least_conn" });
        web.route("/");
        web.route("/api").balance(#{ try_duration: "10s" });
        web.route("/v1").compress(false);
    "#,
    );
    let def = app.def.load();
    let summary = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "web" => Some(s.summary(&def)),
            _ => None,
        })
        .expect("web service");

    // The service-wide policy is reported on the def itself.
    assert_eq!(summary.balance.policy, "least_conn");

    let routes = summary.routes.expect("http service reports routes");
    let prefixes: Vec<&str> = routes.iter().map(|r| r.prefix.as_str()).collect();
    assert_eq!(prefixes, vec!["/", "/api", "/v1"]);

    // Defaults are reported, not omitted.
    let root = &routes[0];
    let compress = root.compress.as_ref().expect("compression on");
    assert_eq!(compress.encodings, vec!["zstd", "gzip"]);
    assert_eq!(compress.minimum_length, 1024);
    assert!(compress.content_types.contains(&"text/*".to_string()));
    assert_eq!(root.balance.policy, "least_conn");
    assert_eq!(root.balance.try_duration, 5.0);
    assert_eq!(root.balance.interval, 0.25);

    // The route that overrode one field reports the resolved result.
    assert_eq!(routes[1].balance.try_duration, 10.0);
    assert_eq!(routes[1].balance.policy, "least_conn");

    // Compression off reports as null rather than a default-valued object.
    assert!(routes[2].compress.is_none());
    assert_eq!(routes[2].balance.policy, "least_conn");
}

// spec: APPS#proxy-settings
#[test]
fn http_service_without_bindings_reports_a_single_root_route() {
    let app = run_test_script_app(r#"app.service("web", 80).http();"#);
    let def = app.def.load();
    let summary = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "web" => Some(s.summary(&def)),
            _ => None,
        })
        .expect("web service");
    let routes = summary.routes.expect("http service reports routes");
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].prefix, "/");
}

// spec: APPS#proxy-settings
#[test]
fn non_http_service_reports_no_routes_but_still_reports_balance() {
    let app = run_test_script_app(r#"app.service("postgres").balance(#{ policy: "least_conn" });"#);
    let def = app.def.load();
    let summary = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "postgres" => Some(s.summary(&def)),
            _ => None,
        })
        .expect("postgres service");

    // Balancing is service-wide, so a TCP-only service still reports it.
    assert_eq!(summary.balance.policy, "least_conn");
    assert!(summary.routes.is_none());
}

// spec: HTTP#rate-limiting
#[test]
fn http_service_and_routes_accept_rate_limit() {
    // The chained form the app definitions use: a limit declared on the route
    // returned by `route()`, which must return the route for `.http()` to bind.
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http()
            .rate_limit(#{ max_events: 1000, window: "1s" });
        web.route("/api/login").rate_limit(#{ max_events: 10, window: "1s" });
        web.route("/health").rate_limit(false);
        web.route("/v1");
    "#,
    );
    let def = app.def.load();
    let svc = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "web" => Some(s.clone()),
            _ => None,
        })
        .expect("web service");
    let service_def = svc.def.lock().clone();
    let http = service_def.http.clone().expect("http def");
    let service_level = service_def.proxy_settings();

    // The service's limit reaches a route that declared none.
    let v1 = defs::service::resolve(&service_level, http.settings("/v1"));
    let v1_limit = v1.rate_limit.expect("service limit carries to the route");
    assert_eq!(v1_limit.settings.max_events, 1000);

    // The tighter route limit replaces it outright.
    let login = defs::service::resolve(&service_level, http.settings("/api/login"));
    assert_eq!(
        login.rate_limit.expect("route limit").settings.max_events,
        10
    );

    // And a route can opt out of the service's limit entirely.
    let health = defs::service::resolve(&service_level, http.settings("/health"));
    assert_eq!(health.rate_limit, None);
}

// spec: HTTP#rate-limiting
#[test]
fn rate_limit_is_off_unless_declared() {
    let app = run_test_script_app(r#"app.service("web", 80).http().route("/api");"#);
    let def = app.def.load();
    let svc = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "web" => Some(s.clone()),
            _ => None,
        })
        .expect("web service");
    let service_def = svc.def.lock().clone();
    let http = service_def.http.clone().expect("http def");
    let resolved = defs::service::resolve(&service_def.proxy_settings(), http.settings("/api"));
    assert_eq!(resolved.rate_limit, None);
}

// spec: HTTP#rate-limiting
#[test]
fn rate_limit_rejects_incomplete_and_invalid_declarations() {
    let _ =
        run_test_script_err(r#"app.service("web", 80).http().rate_limit(#{ max_events: 10 });"#);
    let _ = run_test_script_err(r#"app.service("web", 80).http().rate_limit(#{ window: "1s" });"#);
    let _ = run_test_script_err(
        r#"app.service("web", 80).http().rate_limit(#{ max_events: 0, window: "1s" });"#,
    );
    let _ = run_test_script_err(
        r#"app.service("web", 80).http().rate_limit(#{ max_events: 10, window: "0s" });"#,
    );
    // A limit has no default, so there is nothing for `true` to turn on.
    let _ = run_test_script_err(r#"app.service("web", 80).http().rate_limit(true);"#);
}

// spec: APPS#proxy-settings
// spec: PRX#settings-inspection
#[test]
fn service_summary_reports_resolved_rate_limits() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http()
            .rate_limit(#{ max_events: 1000, window: "1s" });
        web.route("/api");
        web.route("/api/login").rate_limit(#{ max_events: 10, window: "60s" });
        web.route("/health").rate_limit(false);
    "#,
    );
    let def = app.def.load();
    let summary = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "web" => Some(s.summary(&def)),
            _ => None,
        })
        .expect("web service");

    let routes = summary.routes.expect("http service reports routes");
    let prefixes: Vec<&str> = routes.iter().map(|r| r.prefix.as_str()).collect();
    assert_eq!(prefixes, vec!["/api", "/api/login", "/health"]);

    // Inherited from the service, reported resolved rather than absent.
    let api = routes[0].rate_limit.as_ref().expect("inherited limit");
    assert_eq!(api.max_events, 1000);
    assert_eq!(api.window, 1.0);
    assert!(
        api.shared,
        "an inherited limit is the service's budget, and an operator reading \
         the route needs to know it is shared rather than the route's own"
    );

    let login = routes[1].rate_limit.as_ref().expect("route limit");
    assert!(!login.shared, "a route's own declaration is its own budget");
    assert_eq!(login.max_events, 10);
    assert_eq!(login.window, 60.0);

    // Not limited reports as null rather than a zero-valued object.
    assert!(routes[2].rate_limit.is_none());
}

// spec: APPS#proxy-settings
#[test]
fn a_route_no_pod_binds_reports_that_it_is_not_served() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http();
        app.deployment("api").http(3000, web.route("/api"));
        // Declared with a limit, but bound by nothing: requests to /api/login
        // are served by the /api route under its settings, not this one.
        web.route("/api/login").rate_limit(#{ max_events: 10, window: "1s" });
    "#,
    );
    let def = app.def.load();
    let summary = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "web" => Some(s.summary(&def)),
            _ => None,
        })
        .expect("web service");
    let routes = summary.routes.expect("http service reports routes");

    let api = routes.iter().find(|r| r.prefix == "/api").expect("/api");
    assert!(api.served, "a bound prefix is served");

    let login = routes
        .iter()
        .find(|r| r.prefix == "/api/login")
        .expect("/api/login");
    assert!(
        !login.served,
        "a limit on a prefix nothing binds must not read as a control in force"
    );
    assert!(
        login.rate_limit.is_some(),
        "the declaration is still reported"
    );
}

// spec: HTTP#header-operations
// spec: HTTP#resolution
#[test]
fn http_service_and_route_accept_headers() {
    // The three requirements this surface exists for, as an app would write
    // them: a `Host` override to the pods, a cache policy on one prefix, and
    // nothing at all about keep-alive, which is served without being asked.
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http()
            .headers(#{
                request: #{ replace: #{ "Host": "central.internal" } },
                response: #{ remove: ["Server"] },
            });
        web.route("/assets").headers(#{
            response: #{ replace: #{ "Cache-Control": "public, max-age=31536000, immutable" } },
        });
        web.route("/api");
    "#,
    );
    let def = app.def.load();
    let svc = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "web" => Some(s.clone()),
            _ => None,
        })
        .expect("web service");
    let service_def = svc.def.lock().clone();
    let http = service_def.http.clone().expect("http def");
    let service_level = service_def.proxy_settings();

    let grouped = |prefix: &str| {
        let r = defs::service::resolve(&service_level, http.settings(prefix));
        (
            r.headers.request.into_grouped(),
            r.headers.response.into_grouped(),
        )
    };

    // The prefix with a cache policy of its own keeps the service's `Host`
    // override and its `Server` removal: a route adds to the service's
    // headers rather than replacing them.
    let (request, response) = grouped("/assets");
    assert_eq!(
        request.replace.get("Host").map(Vec::as_slice),
        Some(["central.internal".to_string()].as_slice())
    );
    assert_eq!(response.remove, vec!["Server".to_string()]);
    assert_eq!(
        response.replace.get("Cache-Control").map(Vec::as_slice),
        Some(["public, max-age=31536000, immutable".to_string()].as_slice())
    );

    // The prefix that declared nothing takes the service's headers, and does
    // not pick up the cache policy the other prefix declared.
    let (request, response) = grouped("/api");
    assert!(request.replace.contains_key("Host"));
    assert_eq!(response.remove, vec!["Server".to_string()]);
    assert!(response.replace.is_empty());
}

// spec: HTTP#header-operations
#[test]
fn http_service_headers_rejects_a_proxy_owned_header() {
    // Keep-alive is a platform guarantee, so an app asking for it is refused
    // rather than silently emitting a header that is illegal on HTTP/2.
    let err = run_test_script_err(
        r#"
        app.service("web", 80).http().headers(#{
            response: #{ replace: #{ "Connection": "keep-alive" } },
        });
    "#,
    );
    assert!(
        format!("{err}").contains("belongs to the proxy"),
        "unexpected error: {err}"
    );
}

// spec: APPS#proxy-settings
// spec: PRX#settings-inspection
#[test]
fn service_summary_reports_resolved_headers() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http()
            .headers(#{ response: #{ replace: #{ "Cache-Control": "no-store" } } });
        web.route("/");
        web.route("/assets").headers(#{
            response: #{
                replace: #{ "cache-control": "public, max-age=600" },
                add: #{ "Set-Cookie": ["a=1", "b=2"] },
            },
        });
    "#,
    );
    let def = app.def.load();
    let summary = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "web" => Some(s.summary(&def)),
            _ => None,
        })
        .expect("web service");
    let routes = summary.routes.expect("http service reports routes");

    // The route that declared nothing reports what it inherits, so an
    // operator reads the headers in force rather than the ones declared here.
    let root = &routes[0];
    assert_eq!(
        root.headers.response.replace.get("Cache-Control"),
        Some(&vec!["no-store".to_string()])
    );
    // A direction with nothing declared reports its operations empty rather
    // than absent, so routes compare like with like.
    assert!(root.headers.request.replace.is_empty());
    assert!(root.headers.request.add.is_empty());
    assert!(root.headers.request.remove.is_empty());

    // The overriding route reports its own value under its own spelling, and
    // a value written as a bare string still reads back as an array.
    let assets = &routes[1];
    assert_eq!(
        assets.headers.response.replace.get("cache-control"),
        Some(&vec!["public, max-age=600".to_string()])
    );
    assert!(
        !assets
            .headers
            .response
            .replace
            .contains_key("Cache-Control")
    );
    assert_eq!(
        assets.headers.response.add.get("Set-Cookie"),
        Some(&vec!["a=1".to_string(), "b=2".to_string()])
    );
}

// spec: HTTP#header-operations
#[test]
fn a_second_headers_call_layers_over_the_first() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http()
            .headers(#{ response: #{ remove: ["Server"] } })
            .headers(#{ response: #{ replace: #{ "Cache-Control": "no-store" } } });
    "#,
    );
    let def = app.def.load();
    let svc = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "web" => Some(s.clone()),
            _ => None,
        })
        .expect("web service");
    let http = svc.def.lock().http.clone().expect("http def");
    let grouped = http.headers.response.clone().into_grouped();
    // The second call added its header without discarding the first's.
    assert_eq!(grouped.remove, vec!["Server".to_string()]);
    assert!(grouped.replace.contains_key("Cache-Control"));
}

// ---------------------------------------------------------------------------
// Route redirects
// ---------------------------------------------------------------------------

fn http_def(app: &defs::app::App, service: &str) -> defs::service::HttpServiceDef {
    let def = app.def.load();
    def.resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if *s.name == *service => {
                s.def.lock().http.clone()
            }
            _ => None,
        })
        .expect("service has an http surface")
}

fn redirect_of(app: &defs::app::App, service: &str, prefix: &str) -> defs::service::RouteRedirect {
    http_def(app, service)
        .redirect(prefix)
        .cloned()
        .unwrap_or_else(|| panic!("`{prefix}` is declared as a redirect"))
}

// spec: HTTP#route-redirects
// The card's own case: one path inside a vhost that otherwise proxies.
#[test]
fn the_positional_forms_carry_the_tail_and_query_and_default_to_307() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http();
        web.route("/v1/login").redirect("/api/login", 308);
        web.route("/v1/legacy").redirect("/api/legacy");
    "#,
    );
    use defs::service::RedirectSegment::{Literal, Query, Tail};

    let login = redirect_of(&app, "web", "/v1/login");
    assert_eq!(login.code, 308);
    assert_eq!(
        login.target,
        vec![Literal("/api/login".into()), Tail, Query],
        "the positional forms are the map form with the tail and query appended"
    );

    assert_eq!(redirect_of(&app, "web", "/v1/legacy").code, 307);
}

// spec: HTTP#route-redirects
#[test]
fn the_map_form_is_served_exactly_as_it_was_written() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http();
        web.route("/v1/login").redirect(#{ to: "/api/login" });
        web.route("/search").redirect(#{ to: "/find<tail><query>", code: 301 });
    "#,
    );
    use defs::service::RedirectSegment::{Literal, Query, Tail};

    // Naming no token means every request under the prefix lands on exactly
    // this target, whatever followed the prefix.
    assert_eq!(
        redirect_of(&app, "web", "/v1/login").target,
        vec![Literal("/api/login".into())]
    );

    let search = redirect_of(&app, "web", "/search");
    assert_eq!(search.code, 301);
    assert_eq!(search.target, vec![Literal("/find".into()), Tail, Query]);
}

// spec: SVC#external-services
// Nothing would serve them: a mount forwards an external service's
// connections untouched, and no ingress can be declared on one.
#[test]
fn an_external_service_takes_no_http_view_or_balancing() {
    for script in [
        r#"app.external_service("upstream", 5432).http();"#,
        r#"app.external_service("upstream", 80).http();"#,
        r#"app.external_service("upstream", 5432).balance(#{ policy: "first" });"#,
    ] {
        let err = run_test_script_err(script).to_string();
        assert!(err.contains("Function not found"), "{script}: {err}");
    }
}

// spec: HTTP#route-redirects
#[test]
fn a_second_redirect_replaces_the_first() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http();
        web.route("/v1/login").redirect("/api/login", 307).redirect("/api/login", 308);
    "#,
    );
    // The route is a redirect either way, so there is nothing for the two to
    // contradict each other about.
    assert_eq!(redirect_of(&app, "web", "/v1/login").code, 308);
}

// spec: HTTP#route-redirects
#[test]
fn a_target_that_is_neither_a_path_nor_an_absolute_url_is_refused() {
    for target in ["api/login", "", "example.com/login"] {
        let e = run_test_script_err(&format!(
            r#"app.service("web", 80).http().route("/v1").redirect("{target}");"#
        ))
        .to_string();
        assert!(e.contains("must be a path starting with `/`"), "{e}");
    }

    // `//host` reads as a path while naming another host, so it is refused
    // rather than quietly meaning the opposite of what it looks like.
    let e = run_test_script_err(
        r#"app.service("web", 80).http().route("/v1").redirect("//evil.example.com/login");"#,
    )
    .to_string();
    assert!(e.contains("names another host"), "{e}");
}

// spec: HTTP#route-redirects
// The proxy substitutes a braced word from its own state, its environment
// among it, and the target is served as a `Location`. A header value is
// refused a brace for that same reason.
#[test]
fn a_target_written_in_the_proxys_placeholder_syntax_is_refused() {
    let e = run_test_script_err(
        r#"app.service("web", 80).http().route("/v1").redirect("/api/{env.SECRET}");"#,
    )
    .to_string();
    assert!(e.contains("must not contain `{`"), "{e}");
    assert!(
        e.contains("<tail>"),
        "the error names what to write instead: {e}"
    );
}

// spec: HTTP#route-redirects
#[test]
fn a_token_naming_nothing_is_refused_rather_than_served_to_a_client() {
    let e = run_test_script_err(
        r#"app.service("web", 80).http().route("/v1").redirect(#{ to: "/api/<path>" });"#,
    )
    .to_string();
    assert!(e.contains("<path>"), "{e}");
    assert!(e.contains("<tail>") && e.contains("<query>"), "{e}");

    // A stray `<` is a character a URL carries percent-encoded, so there is
    // nothing for it to have meant either.
    let e = run_test_script_err(
        r#"app.service("web", 80).http().route("/v1").redirect(#{ to: "/api/a<b" });"#,
    )
    .to_string();
    assert!(e.contains("%3C"), "{e}");
}

// spec: HTTP#route-redirects
#[test]
fn a_code_that_is_not_a_redirect_a_browser_follows_is_refused() {
    for code in ["200", "303", "404"] {
        let e = run_test_script_err(&format!(
            r#"app.service("web", 80).http().route("/v1").redirect("/api", {code});"#
        ))
        .to_string();
        assert!(e.contains("301, 302, 307, or 308"), "{e}");
    }
}

// spec: HTTP#route-redirects
#[test]
fn the_map_form_refuses_a_field_it_does_not_carry() {
    let e = run_test_script_err(
        r#"app.service("web", 80).http().route("/v1").redirect(#{ to: "/api", status: 308 });"#,
    )
    .to_string();
    assert!(e.contains("unknown") && e.contains("status"), "{e}");

    let e = run_test_script_err(r#"app.service("web", 80).http().route("/v1").redirect(#{});"#)
        .to_string();
    assert!(e.contains("requires `to`"), "{e}");
}

// spec: HTTP#route-redirects
// Retiring a hostname is a site ingress redirect attachment, an operator's to
// make rather than an app's.
#[test]
fn a_redirect_on_the_root_prefix_is_refused() {
    let e = run_test_script_err(r#"app.service("web", 80).http().route("/").redirect("/api");"#)
        .to_string();
    assert!(e.contains("whole hostname"), "{e}");
}

// spec: HTTP#route-redirects
// A prefix is either redirected or proxied, and which of the two was written
// first must not decide whether the clash is caught.
#[test]
fn a_prefix_cannot_be_both_redirected_and_bound_by_a_pod() {
    let redirect_first = run_test_script_err(
        r#"
        let web = app.service("web", 80).http();
        web.route("/v1/login").redirect("/api/login");
        app.deployment("api").image("ghcr.io/example/api:1").http(8080, web.route("/v1/login"));
    "#,
    )
    .to_string();
    assert!(
        redirect_first.contains("either redirected or proxied"),
        "{redirect_first}"
    );

    let binding_first = run_test_script_err(
        r#"
        let web = app.service("web", 80).http();
        app.deployment("api").image("ghcr.io/example/api:1").http(8080, web.route("/v1/login"));
        web.route("/v1/login").redirect("/api/login");
    "#,
    )
    .to_string();
    assert!(
        binding_first.contains("either redirected or proxied"),
        "{binding_first}"
    );
}

// spec: HTTP#route-redirects
#[test]
fn a_setting_a_redirect_leaves_nothing_to_act_on_is_refused_either_way_round() {
    for setting in [
        "compress(true)",
        "compress(#{ minimum_length: 1024 })",
        "balance(#{ policy: \"least_conn\" })",
        "rate_limit(#{ max_events: 10, window: \"1s\" })",
        "rate_limit(false)",
    ] {
        let after = run_test_script_err(&format!(
            r#"app.service("web", 80).http().route("/v1").redirect("/api").{setting};"#
        ))
        .to_string();
        assert!(
            after.contains("has nothing to act on"),
            "{setting}: {after}"
        );

        let before = run_test_script_err(&format!(
            r#"app.service("web", 80).http().route("/v1").{setting}.redirect("/api");"#
        ))
        .to_string();
        assert!(
            before.contains("has nothing to act on"),
            "{setting}: {before}"
        );
    }
}

// spec: HTTP#route-redirects
// The same setting declared on the Service is ignored rather than refused, so
// a service-wide declaration need not be written around the redirect routes.
#[test]
fn a_service_wide_setting_is_ignored_on_a_redirect_route_rather_than_refused() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http()
            .compress(true)
            .rate_limit(#{ max_events: 10, window: "1s" })
            .headers(#{ request: #{ replace: #{ "Host": "internal" } } });
        web.route("/v1/login").redirect("/api/login", 308);
    "#,
    );
    assert_eq!(redirect_of(&app, "web", "/v1/login").code, 308);
}

// spec: HTTP#route-redirects
#[test]
fn a_redirect_route_takes_response_header_operations_and_no_others() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http();
        web.route("/v1/login")
            .redirect("/api/login", 308)
            .headers(#{ response: #{ replace: #{ "Cache-Control": "no-store" } } });
    "#,
    );
    let http = http_def(&app, "web");
    let grouped = http
        .settings("/v1/login")
        .expect("the route is declared")
        .headers
        .response
        .clone()
        .into_grouped();
    assert!(grouped.replace.contains_key("Cache-Control"));

    // A redirect sends no request onward, so there is nothing to shape.
    for script in [
        r#"app.service("web", 80).http().route("/v1").redirect("/api")
               .headers(#{ request: #{ replace: #{ "Host": "internal" } } });"#,
        r#"app.service("web", 80).http().route("/v1")
               .headers(#{ request: #{ replace: #{ "Host": "internal" } } }).redirect("/api");"#,
    ] {
        let e = run_test_script_err(script).to_string();
        assert!(e.contains("nothing to shape"), "{e}");
    }

    // `Location` is the target the redirect computed, so an operation naming
    // it would leave the route not serving what `to` declares.
    for script in [
        r#"app.service("web", 80).http().route("/v1").redirect("/api")
               .headers(#{ response: #{ replace: #{ "location": "/elsewhere" } } });"#,
        r#"app.service("web", 80).http().route("/v1")
               .headers(#{ response: #{ remove: ["Location"] } }).redirect("/api");"#,
    ] {
        let e = run_test_script_err(script).to_string();
        assert!(e.contains("Location"), "{e}");
    }
}

// spec: APPS#proxy-settings
// spec: PRX#redirect-routes
#[test]
fn a_redirect_route_reports_its_target_and_carries_no_settings() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http()
            .rate_limit(#{ max_events: 10, window: "1s" });
        web.route("/v1/login").redirect("/api/login", 308);
        app.deployment("api").image("ghcr.io/example/api:1").http(8080, web.route("/"));
    "#,
    );
    let def = app.def.load();
    let summary = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if &*s.name == "web" => Some(s.summary(&def)),
            _ => None,
        })
        .expect("web service");
    let routes = summary.routes.expect("http service reports routes");
    let login = routes
        .iter()
        .find(|r| r.prefix == "/v1/login")
        .expect("the redirect route is reported");

    let redirect = login.redirect.as_ref().expect("reports its redirect");
    assert_eq!(redirect.to, "/api/login<tail><query>");
    assert_eq!(redirect.code, 308);
    // Served without a pod binding it.
    assert!(login.served);
    // The service's limit reaches no pod here, and reporting it would read as
    // a control that is in force.
    assert!(login.rate_limit.is_none());
    assert!(login.compress.is_none());

    // The proxied route alongside it still reports the service's limit.
    let root = routes.iter().find(|r| r.prefix == "/").expect("root route");
    assert!(root.redirect.is_none());
    assert!(root.rate_limit.is_some());
}

// spec: HTTP#route-redirects
// The `/` a path target opens with says "within the hostname the request
// arrived on". A second slash after it says the opposite, and a browser reads
// a backslash there as a slash.
#[test]
fn a_target_composing_into_another_host_is_refused() {
    // Written as rhai source: the backslash case needs it escaped there too.
    for target in [r#""//evil.example.com""#, r#""/\\evil.example.com""#] {
        let e = run_test_script_err(&format!(
            r#"app.service("web", 80).http().route("/v1").redirect(#{{ to: {target} }});"#
        ))
        .to_string();
        assert!(e.contains("names another host"), "{target}: {e}");
    }

    // A tab is stripped by a client before the target is read, so `/<tab>/host`
    // reaches where `//host` does while walking past the check above.
    let e = run_test_script_err(
        r#"app.service("web", 80).http().route("/v1").redirect(#{ to: "/\tevil.example.com" });"#,
    )
    .to_string();
    assert!(e.contains("tab"), "{e}");
}

// spec: HTTP#route-redirects
// Each token brings its own separator. `/` followed by the tail composes into
// `//` plus whatever the request carried — the same protocol-relative URL,
// assembled where no declaration check can see it.
#[test]
fn a_literal_running_into_a_tokens_own_separator_is_refused() {
    let slash = run_test_script_err(
        r#"app.service("web", 80).http().route("/v1").redirect(#{ to: "/<tail>" });"#,
    )
    .to_string();
    assert!(slash.contains("doubled `/`"), "{slash}");

    let nested = run_test_script_err(
        r#"app.service("web", 80).http().route("/v1").redirect(#{ to: "/api/<tail>" });"#,
    )
    .to_string();
    assert!(nested.contains("doubled `/`"), "{nested}");

    let query = run_test_script_err(
        r#"app.service("web", 80).http().route("/v1").redirect(#{ to: "/api?<query>" });"#,
    )
    .to_string();
    assert!(query.contains("doubled `?`"), "{query}");
}

// spec: HTTP#route-redirects
// The positional forms append the tail and query for themselves, so a target
// naming one would carry it twice without saying so.
#[test]
fn the_positional_form_refuses_a_target_that_names_a_request_part() {
    let e = run_test_script_err(
        r#"app.service("web", 80).http().route("/v1").redirect("/api/login<tail>");"#,
    )
    .to_string();
    assert!(e.contains("names a part of the request"), "{e}");
    assert!(e.contains("to:"), "the error points at the map form: {e}");
}

// spec: HTTP#routes
// spec: HTTP#route-redirects
// A trailing slash carries no meaning in a prefix, so two spellings of one
// prefix must not pass the either-redirected-or-proxied check as two prefixes
// and then emit two routes claiming the same requests.
#[test]
fn a_prefix_is_the_same_prefix_however_its_trailing_slash_is_written() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http();
        web.route("/v1/login/").redirect("/api/login", 308);
    "#,
    );
    assert_eq!(redirect_of(&app, "web", "/v1/login").code, 308);

    let clash = run_test_script_err(
        r#"
        let web = app.service("web", 80).http();
        web.route("/v1/login/").redirect("/api/login");
        app.deployment("api").image("ghcr.io/example/api:1").http(8080, web.route("/v1/login"));
    "#,
    )
    .to_string();
    assert!(clash.contains("either redirected or proxied"), "{clash}");
}

// spec: HTTP#route-redirects
// `//` trims to nothing, which as a matcher answers every request on the
// hostname — the whole-hostname redirect this rule reserves for an operator.
#[test]
fn every_spelling_of_the_root_is_refused_a_redirect() {
    for prefix in ["/", "//", "///"] {
        let e = run_test_script_err(&format!(
            r#"app.service("web", 80).http().route("{prefix}").redirect("/api");"#
        ))
        .to_string();
        assert!(e.contains("whole hostname"), "{prefix}: {e}");
    }
}

// spec: PRX#redirect-routes
// A service may declare a `Location` operation for its proxied routes. Layered
// over a redirect it would displace the target the redirect computed, so it is
// ignored there rather than refused on the service.
#[test]
fn a_service_level_location_operation_does_not_reach_a_redirect_route() {
    let app = run_test_script_app(
        r#"
        let web = app.service("web", 80).http()
            .headers(#{ response: #{ replace: #{ "Location": "https://elsewhere.example" } } });
        web.route("/v1/login").redirect("/api/login", 308);
        app.deployment("api").image("ghcr.io/example/api:1").http(8080, web.route("/"));
    "#,
    );
    let def = app.def.load();
    let summary = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Service(s) if *s.name == *"web" => Some(s.summary(&def)),
            _ => None,
        })
        .expect("web service");
    let routes = summary.routes.expect("http service reports routes");

    let login = routes
        .iter()
        .find(|r| r.prefix == "/v1/login")
        .expect("the redirect route is reported");
    assert!(
        !login.headers.response.replace.contains_key("Location"),
        "a redirect route reports no operation on the header it computes"
    );

    // The proxied route alongside it still carries it.
    let root = routes.iter().find(|r| r.prefix == "/").expect("root route");
    assert!(root.headers.response.replace.contains_key("Location"));
}

// spec: SVC#external-services
// spec: APP#named-resources
// A typo in an action closure used to register a fresh, unmapped slot instead
// of failing at the line that caused it.
#[test]
fn external_service_unknown_in_action_throws() {
    let msg = run_action_err(
        r#"
        app.external_service("postgres", 5432);
        app.on_action("run-it", |rt, _param| {
            app.external_service("postgers");
        });
    "#,
        "run-it",
    );
    assert!(msg.contains("no static external service"), "got: {msg}");
}

// spec: SVC#external-services
#[test]
fn external_service_static_resolves_in_action() {
    let result = run_action(
        r#"
        app.external_service("postgres", 5432);
        app.on_action("run-it", |rt, _param| {
            app.external_service("postgres", 5432).port();
            app.external_service("postgres").port();
        });
    "#,
        "run-it",
    );
    assert!(
        matches!(
            result,
            crate::runtime::barrier::replay::OperationResult::Completed
        ),
        "expected Completed, got {result:?}"
    );
}

// spec: SVC#external-services
// spec: APP#static-resource-immutability
#[test]
fn external_service_static_is_immutable_in_action() {
    for body in [
        r#"app.external_service("postgres", 5432).description("x");"#,
        r#"db.description("x");"#,
    ] {
        let source = format!(
            r#"
            let db = app.external_service("postgres", 5432);
            app.on_action("run-it", |rt, _param| {{ {body} }});
        "#
        );
        let msg = run_action_err(&source, "run-it");
        assert!(
            msg.contains("cannot modify") || msg.contains("static"),
            "`{body}` should be refused as immutable, got: {msg}"
        );
    }
}

// spec: APP#named-resources
// `resources` is keyed by kind and name together, so a name held by another
// kind misses the lookup exactly as an undeclared one does. The error says
// which kind has it rather than sending the author after a typo.
#[test]
fn static_ref_names_the_kind_that_holds_the_name() {
    let msg = run_action_err(
        r#"
        app.service("database");
        app.on_action("run-it", |rt, _param| {
            app.external_service("database");
        });
    "#,
        "run-it",
    );
    assert!(
        msg.contains("no static external service named 'database'")
            && msg.contains("it is a service"),
        "got: {msg}"
    );
}

// spec: SVC#service-ports
#[test]
fn service_port_is_an_instance_method_a_static_service_offers_in_an_action() {
    // It threw: `port` refused a frozen static service like a builder method.
    let result = crate::tests::run_action(
        r#"
        app.service("database");
        app.on_action("run-it", |rt, _param| {
            app.service("database").port();
        });
    "#,
        "run-it",
    );
    assert!(
        matches!(result, OperationResult::Completed),
        "port must be callable on a static service in the action context: {result:?}"
    );
}

// spec: APP#static-resource-immutability
#[test]
fn a_static_external_volume_cannot_be_modified_in_an_action() {
    let msg = crate::tests::run_action_err(
        r#"
        app.external_volume("data");
        app.on_action("run-it", |rt, _param| {
            app.external_volume("data").description("changed");
        });
    "#,
        "run-it",
    );
    assert!(
        msg.contains("cannot modify a static resource"),
        "got: {msg}"
    );
}

// spec: APP#named-resources
#[test]
fn static_ref_reports_an_undeclared_name_as_missing() {
    let msg = run_action_err(
        r#"
        app.on_action("run-it", |rt, _param| {
            app.deployment("nowhere");
        });
    "#,
        "run-it",
    );
    assert!(
        msg.contains("no static deployment named 'nowhere'"),
        "got: {msg}"
    );
    assert!(!msg.contains("it is a"), "got: {msg}");
}

// spec: POD#port-bindings
// spec: SVC#external-services
#[test]
fn binding_a_pod_to_an_external_service_throws() {
    for binding in [
        r#"app.deployment("web").tcp(5432, ext)"#,
        r#"app.deployment("web").udp(53, ext)"#,
    ] {
        let err = run_test_script_err(&format!(
            r#"let ext = app.external_service("upstream", 5432); {binding};"#
        ));
        assert!(
            err.to_string().contains("external service"),
            "{binding}: {err}"
        );
    }
}
