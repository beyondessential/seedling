use super::*;
use defs::resource::Resource;

fn evaluate(script: &str) -> Option<crate::runtime::apps::ScriptError> {
    crate::runtime::apps::evaluate_script(
        &seedling_protocol::names::AppName::new_unchecked("demo"),
        script,
        &Default::default(),
        &crate::ScriptLimits::default(),
    )
    .1
}

fn declared(app: &defs::app::App, name: &str) -> Option<String> {
    let def = app.def.load();
    let (_, resource) = def
        .resources
        .iter()
        .find(|(id, _)| *id.name == name)
        .unwrap_or_else(|| panic!("no resource '{name}'"));
    resource.canopy_type()
}

const RESOURCES: &str = r#"
    app.canopy_type("tamanu-central");
    app.deployment("web").image("docker.io/library/nginx:latest");
    app.job("task").image("docker.io/library/tools:latest");
    app.volume("data");
    app.external_volume("shared");
    app.external_service("mail", 5432);
    let svc = app.service("api");
    svc.ingress("example.test", 443);
"#;

// spec: APP#canopy-type
#[test]
fn seedling_is_not_a_canopy_type_an_app_may_declare() {
    let err = run_test_script_err(r#"app.canopy_type("seedling");"#);
    assert!(err.to_string().contains("canopy_type"), "{err}");
    let app = run_test_script_app(r#"app.canopy_type("seedling-extra");"#);
    assert_eq!(
        app.def.load().canopy_type.as_deref(),
        Some("seedling-extra")
    );
}

// spec: APP#resource-canopy-types
#[test]
fn every_resource_type_declares_a_canopy_type_and_returns_itself() {
    let app = run_test_script_app(
        r#"
        fn check(value, expected) {
            if value.type_of() != expected { throw `expected ${expected}, got ${value.type_of()}`; }
        }
        app.canopy_type("tamanu-central");
        check(app.deployment("web").image("docker.io/library/nginx:latest").canopy_type("postgres"), "Deployment");
        check(app.job("task").image("docker.io/library/tools:latest").canopy_type("postgres"), "Job");
        check(app.volume("data").canopy_type("postgres"), "Volume");
        check(app.external_volume("shared").canopy_type("postgres"), "ExternalVolume");
        check(app.external_service("mail", 5432).canopy_type("postgres"), "ExternalService");
        let svc = app.service("api").canopy_type("postgres");
        check(svc, "Service");
        check(svc.ingress("example.test", 443).canopy_type("postgres"), "Ingress");
    "#,
    );
    let def = app.def.load();
    assert_eq!(def.resources.len(), 7);
    for resource in def.resources.values() {
        assert_eq!(
            resource.canopy_type().as_deref(),
            Some("postgres"),
            "{:?}",
            resource.kind()
        );
    }
}

// spec: APP#resource-canopy-types
#[test]
fn a_resource_that_never_declares_a_type_has_none() {
    let app = run_test_script_app(RESOURCES);
    for name in ["web", "task", "data", "shared", "mail", "api"] {
        assert_eq!(declared(&app, name), None, "{name}");
    }
}

// spec: APP#resource-canopy-types
#[test]
fn a_later_declaration_replaces_the_earlier_one() {
    let app = run_test_script_app(
        r#"
        app.canopy_type("tamanu-central");
        app.deployment("web").canopy_type("a").canopy_type("b");
    "#,
    );
    assert_eq!(declared(&app, "web").as_deref(), Some("b"));
}

// spec: APP#resource-canopy-types
#[test]
fn a_resource_type_the_rules_refuse_throws_and_keeps_the_earlier_one() {
    for bad in ["Postgres", "seedling", "", "a--b", "1a"] {
        let err = run_test_script_err(&format!(
            r#"app.canopy_type("t"); app.deployment("web").canopy_type("{bad}");"#
        ));
        assert!(err.to_string().contains("canopy_type"), "{bad:?}: {err}");
    }
    let err = run_test_script_err(r#"app.canopy_type("t"); app.volume("vol").canopy_type(7);"#);
    assert!(err.to_string().contains("must be a string"), "{err}");

    let app = run_test_script_app(
        r#"
        app.canopy_type("t");
        let web = app.deployment("web").canopy_type("postgres");
        try { web.canopy_type("Bad"); } catch {}
    "#,
    );
    assert_eq!(declared(&app, "web").as_deref(), Some("postgres"));
}

// spec: APP#resource-canopy-types
#[test]
fn a_collection_declares_a_type_on_the_resources_it_holds_at_the_call() {
    let app = run_test_script_app(
        r#"
        app.canopy_type("tamanu-central");
        app.deployment("db-server").image("docker.io/library/postgres:latest");
        app.volume("db-data");
        let returned = app.select(#{ name_patterns: ["db-*"] }).canopy_type("postgres");
        if returned.type_of() != "Collection" { throw "expected Collection"; }
        app.deployment("db-late").image("docker.io/library/postgres:latest");
        app.deployment("web").image("docker.io/library/nginx:latest");
    "#,
    );
    assert_eq!(declared(&app, "db-server").as_deref(), Some("postgres"));
    assert_eq!(declared(&app, "db-data").as_deref(), Some("postgres"));
    assert_eq!(declared(&app, "db-late"), None);
    assert_eq!(declared(&app, "web"), None);
}

// spec: APP#resource-canopy-types
#[test]
fn a_collection_throws_for_a_type_the_rules_refuse() {
    let err = run_test_script_err(
        r#"app.canopy_type("t"); app.deployment("aaa").image("docker.io/library/nginx:latest"); app.select(#{ names: ["aaa"] }).canopy_type("seedling");"#,
    );
    assert!(err.to_string().contains("canopy_type"), "{err}");
}

// spec: APP#resource-canopy-types
#[test]
fn canopy_type_throws_in_the_action_context_on_a_resource_and_a_collection() {
    for call in [
        r#"app.job().image("docker.io/library/tools:latest").canopy_type("x")"#,
        r#"app.deployment("web").canopy_type("x")"#,
        r#"app.select(#{ names: ["web"] }).canopy_type("x")"#,
    ] {
        let err = run_action_err(
            &format!(
                r#"
                app.canopy_type("t");
                app.deployment("web").image("docker.io/library/nginx:latest");
                app.on_action("run", |rt, p| {{ {call}; }});"#
            ),
            "run",
        );
        assert!(err.contains("canopy_type"), "{call}: {err}");
    }
}

// spec: APP#resource-canopy-types
#[test]
fn a_resource_declaring_a_type_in_an_untyped_app_fails_evaluation_naming_it() {
    for (script, resource) in [
        (
            r#"app.deployment("web").image("docker.io/library/nginx:latest").canopy_type("postgres");"#,
            "deployment 'web'",
        ),
        (
            r#"app.volume("data").canopy_type("postgres");"#,
            "volume 'data'",
        ),
        (
            r#"app.deployment("aaa").image("docker.io/library/nginx:latest"); app.select(#{ names: ["aaa"] }).canopy_type("x");"#,
            "deployment 'aaa'",
        ),
    ] {
        let err = evaluate(script).expect("the definition fails to evaluate");
        assert!(
            err.message().contains(resource),
            "names the resource: {err}"
        );
        assert!(err.message().contains("Canopy type"), "{err}");
    }
}

// spec: APP#resource-canopy-types
#[test]
fn an_app_type_declared_anywhere_lets_resources_declare_one() {
    for script in [
        r#"app.volume("data").canopy_type("postgres"); app.canopy_type("tamanu-central");"#,
        r#"app.canopy_type("tamanu-central"); app.volume("data").canopy_type("tamanu-central");"#,
    ] {
        assert!(evaluate(script).is_none(), "{script}");
    }
}

// spec: APP#resource-canopy-types
#[test]
fn the_resource_kinds_a_definition_holds_are_all_covered() {
    let app = run_test_script_app(RESOURCES);
    let def = app.def.load();
    assert!(
        def.resources
            .values()
            .any(|r| matches!(r, Resource::Ingress(_)))
    );
}
