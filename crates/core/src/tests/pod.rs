use super::*;
use defs::resource::ResourceKind;

// spec: POD#pod-interface
#[test]
fn pod_is_an_interface_on_deployment_and_job() {
    run_test_script_app(
        r#"
        let svc = app.service("ctrl");
        let sp = svc.port(8080);

        app.deployment("web")
            .image("docker.io/library/nginx:latest")
            .mount(sp)
            .tcp(8080, svc)
            .http(3000, svc.http(80));

        app.job("task")
            .image("docker.io/library/tools:latest")
            .mount(sp)
            .tcp(9090, svc);
    "#,
    );
}

// spec: POD#service-mounts
#[test]
fn pod_mount_serviceport() {
    let app = run_test_script_app(
        r#"
        let svc = app.service("ctrl");
        let sp = svc.port(5432);
        app.deployment("web")
            .image("docker.io/library/nginx:latest")
            .mount(sp);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Deployment && &*id.name == "web")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        let pod = dep_def.pod.lock();
        assert_eq!(pod.service_mounts.len(), 1);
    } else {
        panic!("expected Deployment");
    }
}

// spec: POD#service-mounts
#[test]
fn mounting_a_second_service_port_on_the_same_number_throws_and_keeps_the_first() {
    let err = run_test_script_err(
        r#"
        app.deployment("web")
            .image("docker.io/library/nginx:latest")
            .mount(app.service("primary").port(5432))
            .mount(app.service("replica").port(5432));
    "#,
    );
    assert!(
        err.to_string().contains("already mounts port 5432"),
        "{err}"
    );

    let app = run_test_script_app(
        r#"
        let web = app.deployment("web").image("docker.io/library/nginx:latest");
        web.mount(app.service("primary").port(5432));
        try { web.mount(app.service("replica").port(5432)); } catch {}
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Deployment && &*id.name == "web")
        .unwrap();
    let defs::resource::Resource::Deployment(dep) = &def.resources[id] else {
        panic!("expected Deployment");
    };
    let dep_def = dep.def.lock();
    let pod = dep_def.pod.lock();
    assert_eq!(pod.service_mounts.len(), 1);
    assert_eq!(pod.service_mounts[0].service.name().as_str(), "primary");
}

// spec: POD#port-bindings
// spec: HTTP#routes
#[test]
fn pod_http_route_binding() {
    let app = run_test_script_app(
        r#"
        let traffic = app.service("public").http(80);
        app.deployment("api")
            .http(3000, traffic.route("/api"));
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Deployment && &*id.name == "api")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        let pod = dep_def.pod.lock();
        assert_eq!(pod.http_bindings.len(), 1);
        assert_eq!(pod.http_bindings[0].pod_port, 3000);
        assert_eq!(pod.http_bindings[0].route.prefix, "/api");
    } else {
        panic!("expected Deployment");
    }
}

// spec: POD#port-bindings
#[test]
fn pod_http_service_defaults_to_root_route() {
    let app = run_test_script_app(
        r#"
        let traffic = app.service("public").http(80);
        app.deployment("web")
            .http(3000, traffic);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Deployment && &*id.name == "web")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        let pod = dep_def.pod.lock();
        assert_eq!(pod.http_bindings.len(), 1);
        assert_eq!(pod.http_bindings[0].route.prefix, "/");
    } else {
        panic!("expected Deployment");
    }
}

// spec: POD#port-bindings
#[test]
fn pod_tcp_binding() {
    let app = run_test_script_app(
        r#"
        let svc = app.service("ctrl");
        app.deployment("web")
            .tcp(8080, svc);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Deployment && &*id.name == "web")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        let pod = dep_def.pod.lock();
        assert_eq!(pod.tcp_bindings.len(), 1);
        assert_eq!(pod.tcp_bindings[0].pod_port, 8080);
    } else {
        panic!("expected Deployment");
    }
}

// spec: POD#port-bindings
#[test]
fn pod_tcp_with_service_port() {
    let app = run_test_script_app(
        r#"
        let svc = app.service("ctrl");
        let sp = svc.port(5432);
        app.deployment("web")
            .tcp(5432, sp);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Deployment && &*id.name == "web")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        let pod = dep_def.pod.lock();
        assert_eq!(pod.tcp_bindings.len(), 1);
        assert_eq!(pod.tcp_bindings[0].pod_port, 5432);
    } else {
        panic!("expected Deployment");
    }
}

// spec: POD#port-bindings
#[test]
fn pod_udp_binding_with_service() {
    let app = run_test_script_app(
        r#"
        let svc = app.service("dns");
        app.deployment("resolver")
            .udp(53, svc);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Deployment && &*id.name == "resolver")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        let pod = dep_def.pod.lock();
        assert_eq!(pod.udp_bindings.len(), 1);
        assert_eq!(pod.udp_bindings[0].pod_port, 53);
    } else {
        panic!("expected Deployment");
    }
}

// spec: POD#port-bindings
#[test]
fn pod_udp_binding_with_service_port() {
    let app = run_test_script_app(
        r#"
        let svc = app.service("dns");
        let sp = svc.port(53);
        app.deployment("resolver")
            .udp(53, sp);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Deployment && &*id.name == "resolver")
        .unwrap();
    if let defs::resource::Resource::Deployment(dep) = &def.resources[id] {
        let dep_def = dep.def.lock();
        let pod = dep_def.pod.lock();
        assert_eq!(pod.udp_bindings.len(), 1);
        assert_eq!(pod.udp_bindings[0].pod_port, 53);
    } else {
        panic!("expected Deployment");
    }
}

/// The pod of the Deployment or Job `name` that `app` declares.
fn declared_pod(app: &defs::app::App, name: &str) -> defs::pod::PodDef {
    let def = app.def.load();
    let (_, resource) = def
        .resources
        .iter()
        .find(|(id, _)| *id.name == name)
        .unwrap_or_else(|| panic!("no resource '{name}'"));
    match resource {
        defs::resource::Resource::Deployment(d) => d.def.lock().pod.lock().clone(),
        defs::resource::Resource::Job(j) => j.def.lock().pod.lock().clone(),
        _ => panic!("'{name}' is not a pod"),
    }
}

fn audiences(names: &[&str]) -> defs::pod::CanopyOidc {
    defs::pod::CanopyOidc::Audiences(names.iter().map(|n| (*n).to_owned()).collect())
}

// spec: POD#identity-tokens
#[test]
fn canopy_oidc_declares_any_audience_or_the_listed_ones_trimmed() {
    let app = run_test_script_app(
        r#"
        app.canopy_type("tamanu-central");
        app.deployment("web").image("docker.io/library/nginx:latest").canopy_oidc();
        app.job("task")
            .image("docker.io/library/tools:latest")
            .canopy_oidc(["  https://a.example ", "b", "b "]);
        app.deployment("plain").image("docker.io/library/nginx:latest");
    "#,
    );
    assert_eq!(
        declared_pod(&app, "web").canopy_oidc,
        Some(defs::pod::CanopyOidc::Any)
    );
    assert_eq!(
        declared_pod(&app, "task").canopy_oidc,
        Some(audiences(&["https://a.example", "b"]))
    );
    assert_eq!(declared_pod(&app, "plain").canopy_oidc, None);
}

// spec: POD#identity-tokens
#[test]
fn a_later_canopy_oidc_replaces_the_earlier_declaration() {
    let app = run_test_script_app(
        r#"
        app.canopy_type("tamanu-central");
        app.deployment("narrowed").canopy_oidc().canopy_oidc(["a"]);
        app.deployment("widened").canopy_oidc(["a", "b"]).canopy_oidc();
        app.deployment("changed").canopy_oidc(["a", "b"]).canopy_oidc(["c"]);
    "#,
    );
    assert_eq!(
        declared_pod(&app, "narrowed").canopy_oidc,
        Some(audiences(&["a"]))
    );
    assert_eq!(
        declared_pod(&app, "widened").canopy_oidc,
        Some(defs::pod::CanopyOidc::Any)
    );
    assert_eq!(
        declared_pod(&app, "changed").canopy_oidc,
        Some(audiences(&["c"]))
    );
}

// spec: POD#identity-tokens
#[test]
fn canopy_oidc_throws_for_anything_but_a_list_of_audiences() {
    for (argument, expected) in [
        (r#""https://a.example""#, "must be an array"),
        ("#{ audience: \"a\" }", "must be an array"),
        ("[]", "at least one audience"),
        (r#"["a", 7]"#, "element 1 is a i64"),
        (r#"["a", ""]"#, "element 1 is empty"),
        (r#"["a", " \t "]"#, "element 1 is empty"),
    ] {
        let err = run_test_script_err(&format!(
            r#"app.canopy_type("tamanu-central");
            app.deployment("web").canopy_oidc({argument});"#
        ));
        assert!(err.to_string().contains(expected), "{argument}: {err}");
    }
}

// spec: POD#identity-tokens
#[test]
fn a_refused_canopy_oidc_keeps_the_earlier_declaration() {
    let app = run_test_script_app(
        r#"
        app.canopy_type("tamanu-central");
        let web = app.deployment("web").canopy_oidc(["a"]);
        try { web.canopy_oidc([]); } catch {}
    "#,
    );
    assert_eq!(
        declared_pod(&app, "web").canopy_oidc,
        Some(audiences(&["a"]))
    );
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

// spec: POD#identity-tokens
#[test]
fn a_pod_declaring_identity_tokens_in_an_untyped_app_fails_evaluation_naming_it() {
    for (script, pod) in [
        (
            r#"app.deployment("web").image("docker.io/library/nginx:latest").canopy_oidc();"#,
            "deployment 'web'",
        ),
        (
            r#"app.job("task").image("docker.io/library/tools:latest").canopy_oidc(["a"]);"#,
            "job 'task'",
        ),
    ] {
        let err = evaluate(script).expect("the definition fails to evaluate");
        assert!(err.message().contains(pod), "names the pod: {err}");
        assert!(err.message().contains("Canopy type"), "{err}");
    }
}

// spec: POD#identity-tokens
#[test]
fn a_canopy_type_declared_anywhere_in_the_definition_lets_pods_declare_identity_tokens() {
    for script in [
        r#"app.deployment("web").image("docker.io/library/nginx:latest").canopy_oidc();
        app.canopy_type("tamanu-central");"#,
        r#"app.canopy_type("tamanu-central");
        app.deployment("web").image("docker.io/library/nginx:latest").canopy_oidc(["a"]);"#,
        r#"app.deployment("web").image("docker.io/library/nginx:latest");"#,
    ] {
        assert!(evaluate(script).is_none(), "{script}");
    }
}

// spec: POD#identity-tokens
#[test]
fn canopy_oidc_in_the_action_context_throws_for_an_untyped_app() {
    for call in ["canopy_oidc()", r#"canopy_oidc(["a"])"#] {
        let err = run_action_err(
            &format!(
                r#"app.on_action("mint", |rt, p| {{
                    rt.start(app.job().image("docker.io/library/tools:latest").{call});
                }});"#
            ),
            "mint",
        );
        assert!(err.contains("Canopy type"), "{call}: {err}");
    }
}

// spec: POD#identity-tokens
#[test]
fn a_job_started_in_the_action_context_carries_its_declaration() {
    use crate::runtime::barrier::replay::OperationResult;

    let progress = std::sync::Arc::new(parking_lot::RwLock::new(None));
    let result = run_action_with(
        r#"
        app.canopy_type("tamanu-central");
        app.on_action("mint", |rt, p| {
            rt.start(app.job().image("docker.io/library/tools:latest").canopy_oidc([" a "]));
        });
    "#,
        &[],
        "mint",
        None,
        ActionHooks {
            active_progress: Some(std::sync::Arc::clone(&progress)),
            ..Default::default()
        },
    );
    assert!(
        matches!(result, OperationResult::Completed),
        "expected Completed, got {result:?}"
    );
    let progress = progress.read().clone().expect("progress is set");
    let declarations: Vec<_> = progress
        .dynamic_defs
        .values()
        .map(|resource| match resource {
            defs::resource::Resource::Job(j) => j.def.lock().pod.lock().canopy_oidc.clone(),
            other => panic!("expected a Job, got {:?}", other.kind()),
        })
        .collect();
    assert_eq!(declarations, [Some(audiences(&["a"]))]);
}

// spec: POD#check-reports
#[test]
fn reports_checks_declares_check_reports_and_returns_the_pod() {
    let app = run_test_script_app(
        r#"
        app.canopy_type("tamanu-central");
        let web = app.deployment("web").image("docker.io/library/nginx:latest").reports_checks();
        if web.type_of() != "Deployment" { throw "expected Deployment"; }
        app.job("task").image("docker.io/library/tools:latest").reports_checks().reports_checks();
        app.deployment("plain").image("docker.io/library/nginx:latest");
    "#,
    );
    assert!(declared_pod(&app, "web").reports_checks);
    assert!(declared_pod(&app, "task").reports_checks);
    assert!(!declared_pod(&app, "plain").reports_checks);
}

// spec: POD#check-reports
#[test]
fn a_pod_declaring_check_reports_in_an_untyped_app_fails_evaluation_naming_it() {
    for (script, pod) in [
        (
            r#"app.deployment("web").image("docker.io/library/nginx:latest").reports_checks();"#,
            "deployment 'web'",
        ),
        (
            r#"app.job("task").image("docker.io/library/tools:latest").reports_checks();"#,
            "job 'task'",
        ),
    ] {
        let err = evaluate(script).expect("the definition fails to evaluate");
        assert!(err.message().contains(pod), "names the pod: {err}");
        assert!(err.message().contains("Canopy type"), "{err}");
    }
    assert!(
        evaluate(
            r#"app.deployment("web").image("docker.io/library/nginx:latest").reports_checks();
            app.canopy_type("tamanu-central");"#
        )
        .is_none()
    );
}

// spec: POD#check-reports
#[test]
fn reports_checks_in_the_action_context_throws_for_an_untyped_app() {
    let err = run_action_err(
        r#"app.on_action("run", |rt, p| {
            rt.start(app.job().image("docker.io/library/tools:latest").reports_checks());
        });"#,
        "run",
    );
    assert!(err.contains("Canopy type"), "{err}");
}
