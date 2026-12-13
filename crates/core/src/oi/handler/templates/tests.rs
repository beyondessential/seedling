use serde_json::json;

use crate::oi::test_support::TestOi;

const TEMPLATE_BODY: &str = r#"
    app.description("demo template");
    app.volume("data");
"#;

// spec: TPL#creation
// spec: TPL#listing
// spec: TPL#inspection
#[test]
fn template_create_list_show_roundtrip() {
    let oi = TestOi::new();
    assert_eq!(oi.call("/templates/list", json!({})).unwrap(), json!([]));

    let created = oi
        .call(
            "/templates/create",
            json!({ "name": "demo", "body": TEMPLATE_BODY, "description": "a demo" }),
        )
        .unwrap();
    assert_eq!(created["name"], "demo");
    assert!(created["created_at"].is_string());

    let list = oi.call("/templates/list", json!({})).unwrap();
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["name"], "demo");
    assert_eq!(list[0]["description"], "a demo");

    let shown = oi
        .call("/templates/show", json!({ "name": "demo" }))
        .unwrap();
    assert_eq!(shown["body"], TEMPLATE_BODY);
    assert_eq!(shown["description"], "a demo");

    let (code, _) = oi
        .call("/templates/show", json!({ "name": "ghost" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
    let (code, _) = oi
        .call("/templates/bundle", json!({ "name": "ghost" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: TPL#creation
// spec: TPL#template-names
#[test]
fn template_create_rejects_duplicates_and_bad_names() {
    let oi = TestOi::new();
    oi.call("/templates/create", json!({ "name": "demo", "body": "1;" }))
        .unwrap();

    let (code, msg) = oi
        .call("/templates/create", json!({ "name": "demo", "body": "2;" }))
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("already exists"), "{msg}");

    let (code, _) = oi
        .call(
            "/templates/create",
            json!({ "name": "_bad name!", "body": "1;" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
}

// spec: TPL#update
#[test]
fn template_update_body_and_description() {
    let oi = TestOi::new();
    oi.call(
        "/templates/create",
        json!({ "name": "demo", "body": "1;", "description": "before" }),
    )
    .unwrap();

    assert_eq!(
        oi.call("/templates/update", json!({ "name": "demo", "body": "2;" }),)
            .unwrap()["updated"],
        true
    );
    let shown = oi
        .call("/templates/show", json!({ "name": "demo" }))
        .unwrap();
    assert_eq!(shown["body"], "2;");
    assert_eq!(shown["description"], "before", "absent field keeps value");

    // An explicit null clears the description.
    oi.call(
        "/templates/update",
        json!({ "name": "demo", "description": null }),
    )
    .unwrap();
    let shown = oi
        .call("/templates/show", json!({ "name": "demo" }))
        .unwrap();
    assert_eq!(shown["description"], json!(null));

    let (code, _) = oi
        .call(
            "/templates/update",
            json!({ "name": "ghost", "body": "2;" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: TPL#update
#[test]
fn an_update_with_origin_but_no_definition_is_refused() {
    let oi = TestOi::new();
    oi.call("/templates/create", json!({ "name": "demo", "body": "1;" }))
        .unwrap();
    let (code, _) = oi
        .call(
            "/templates/update",
            json!({ "name": "demo", "origin": { "url": "u", "revision": "r" } }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    let shown = oi
        .call("/templates/show", json!({ "name": "demo" }))
        .unwrap();
    assert_eq!(shown["body"], "1;");
}

// spec: TPL#removal
#[test]
fn template_remove_deletes_once() {
    let oi = TestOi::new();
    oi.call("/templates/create", json!({ "name": "demo", "body": "1;" }))
        .unwrap();

    assert_eq!(
        oi.call("/templates/remove", json!({ "name": "demo" }))
            .unwrap()["removed"],
        true
    );
    assert_eq!(oi.call("/templates/list", json!({})).unwrap(), json!([]));

    let (code, _) = oi
        .call("/templates/remove", json!({ "name": "demo" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: TPL#preview
#[test]
fn template_preview_from_body_and_name() {
    let oi = TestOi::new();

    let (code, msg) = oi
        .call(
            "/templates/preview",
            json!({ "name": "demo", "body": TEMPLATE_BODY }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("exactly one"), "{msg}");

    let (code, _) = oi.call("/templates/preview", json!({})).unwrap_err();
    assert_eq!(code, "requirements_invalid");

    let preview = oi
        .call("/templates/preview", json!({ "body": TEMPLATE_BODY }))
        .unwrap();
    assert_eq!(preview["description"], "demo template");
    assert_eq!(preview["script_error"], json!(null));
    let resources = preview["resources"].as_array().unwrap();
    assert!(
        resources
            .iter()
            .any(|r| r["name"] == "data" && r["type"] == "volume"),
        "{resources:?}"
    );

    oi.call(
        "/templates/create",
        json!({ "name": "demo", "body": TEMPLATE_BODY }),
    )
    .unwrap();
    let preview = oi
        .call("/templates/preview", json!({ "name": "demo" }))
        .unwrap();
    assert_eq!(preview["description"], "demo template");

    let broken = oi
        .call("/templates/preview", json!({ "body": "app.nonsense();" }))
        .unwrap();
    assert!(broken["script_error"].is_string(), "{broken}");

    let (code, _) = oi
        .call("/templates/preview", json!({ "name": "ghost" }))
        .unwrap_err();
    assert_eq!(code, "not_found");
}

// spec: TPL#instantiation
#[test]
fn template_instantiate_registers_app() {
    let oi = TestOi::new();

    let (code, _) = oi
        .call(
            "/templates/instantiate",
            json!({ "template": "ghost", "app": "demo-app" }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");

    oi.call(
        "/templates/create",
        json!({ "name": "demo", "body": TEMPLATE_BODY }),
    )
    .unwrap();
    let result = oi
        .call(
            "/templates/instantiate",
            json!({ "template": "demo", "app": "demo-app" }),
        )
        .unwrap();
    assert_eq!(result["app"], "demo-app");
    assert_eq!(result["generation"], 1);

    let apps = oi.call("/apps/list", json!({})).unwrap();
    assert!(
        apps.to_string().contains("demo-app"),
        "app list should contain the instantiated app: {apps}"
    );

    let (code, msg) = oi
        .call(
            "/templates/instantiate",
            json!({ "template": "demo", "app": "demo-app" }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(msg.contains("already registered"), "{msg}");
}

// spec: TPL#preview
#[test]
fn a_template_preview_reports_each_param_range_and_options() {
    let oi = TestOi::new();
    let body = r#"
        app.param("port").kind(#{ name: "integer", range: 1..=65535 }).required(false);
        app.param("tier").kind(#{ name: "choice", options: ["small", "large"] }).required(false);
        app.param("ttl").kind(#{ name: "duration", min: "1s", max: "1h", precision: "ms" }).required(false);
        app.volume("data");
    "#;
    let preview = oi
        .call("/templates/preview", json!({ "body": body }))
        .unwrap();
    let param = |name: &str| {
        preview["params"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("{name} previewed"))
            .clone()
    };
    assert_eq!(param("port")["range"], json!({ "min": 1, "max": 65535 }));
    assert_eq!(param("port")["options"], json!(null));
    assert_eq!(param("tier")["options"], json!(["small", "large"]));
    assert_eq!(param("tier")["range"], json!(null));
    assert_eq!(param("ttl")["range"], json!({ "min": "1s", "max": "1h" }));
    assert_eq!(param("ttl")["precision"], "ms");
    assert_eq!(param("tier")["precision"], json!(null));
}

// spec: TPL#preview
#[test]
fn a_template_preview_reports_each_ip_param_family() {
    let oi = TestOi::new();
    let body = r#"
        app.param("pool").kind(#{ name: "ip-range", family: 6 }).required(false);
        app.param("proxy").kind("ip-address").required(false);
        app.volume("data");
    "#;
    let preview = oi
        .call("/templates/preview", json!({ "body": body }))
        .unwrap();
    let param = |name: &str| {
        preview["params"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("{name} previewed"))
            .clone()
    };
    assert_eq!(param("pool")["family"], json!(6));
    assert_eq!(param("proxy")["family"], json!(null));
}

// spec: TPL#preview
#[test]
fn a_preview_withholds_what_holds_a_sensitive_value() {
    let oi = TestOi::new();
    let script = r#"
        let key = app.param("api-key").kind("password").required(false).default_value("Moa-Kettle-12");
        let pw = std::random_string("pw", 24, "abcdefghijklmnopqrstuvwxyz");
        app.description("seeded with " + pw);
        app.deployment("web")
            .image("docker.io/library/nginx:1.29")
            .env("KEY", "k=" + key.value())
            .env("PLAIN", "visible");
    "#;
    let preview = oi
        .call("/templates/preview", json!({ "body": script }))
        .unwrap();
    assert_eq!(preview["description"], json!(null), "{preview}");
    assert_eq!(
        preview["params"][0]["default_value"],
        json!(null),
        "{preview}"
    );
    let env = &preview["resources"][0]["def"]["container"]["env"];
    assert_eq!(env["KEY"], json!(null), "{env}");
    assert_eq!(env["PLAIN"], json!("visible"), "{env}");
    assert!(!preview.to_string().contains("Moa-Kettle-12"), "{preview}");
}

// spec: TPL#preview
#[test]
fn template_preview_reports_an_awaited_parameter_rather_than_an_error() {
    let oi = TestOi::new();
    let preview = oi
        .call(
            "/templates/preview",
            json!({ "body": r#"
                app.param("first");
                let v = app.param("version").required(true).value();
                app.param("later");
            "# }),
        )
        .unwrap();
    assert_eq!(preview["script_error"], json!(null), "{preview}");
    assert_eq!(preview["awaiting_param"], "version");
    assert_eq!(preview["params"].as_array().unwrap().len(), 2);

    let preview = oi
        .call("/templates/preview", json!({ "body": TEMPLATE_BODY }))
        .unwrap();
    assert_eq!(preview["awaiting_param"], json!(null));
}
