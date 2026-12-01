//! Definitions end to end through the OI: sources, fetching, refusals,
//! validation, atomic updates, provenance, and templates.

use std::sync::atomic::Ordering;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Value, json};

use crate::oi::test_support::{MINIMAL_SCRIPT, TestOi};

const REPO: &str = "ghcr.io/org/app-def";

fn wire(files: &[(&str, &[u8])]) -> Value {
    let map: serde_json::Map<String, Value> = files
        .iter()
        .map(|(p, c)| ((*p).to_owned(), json!(BASE64.encode(c))))
        .collect();
    Value::Object(map)
}

fn publish(oi: &TestOi, tag: &str, files: &[(&str, &[u8])]) -> String {
    let digest = oi.registry.push_definition(REPO, files, None);
    oi.registry.tag(REPO, tag, &digest);
    digest
}

fn show(oi: &TestOi, app: &str) -> Value {
    oi.call("/apps/show", json!({ "app": app })).unwrap()
}

fn faults_of(oi: &TestOi, app: &str) -> Vec<String> {
    show(oi, app)["faults"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["kind"].as_str().unwrap().to_owned())
        .collect()
}

fn err_code(r: Result<Value, (String, String)>) -> String {
    r.expect_err("the request must be refused").0
}

/// A definition whose `version` parameter accepts only `v2.12`.
const DEF_B: &str = r#"
    let version = app.param("version");
    version.validate(|value, all| {
        if value != "v2.12" { throw `definition B runs v2.12 only, not ${value}`; }
    });
    app.deployment("web").image("docker.io/library/nginx:1.29");
"#;

const DEF_A: &str = r#"
    app.param("version");
    app.deployment("web").image("docker.io/library/nginx:1.29");
"#;

// spec: DEFN#fetching
// spec: DEFN#provenance-reporting
#[test]
fn a_fetched_definition_registers_with_its_reference_and_digest() {
    let oi = TestOi::new();
    let digest = publish(&oi, "1", &[("app.seed.rhai", MINIMAL_SCRIPT.as_bytes())]);
    oi.call(
        "/apps/create",
        json!({ "app": "web", "reference": format!("{REPO}:1") }),
    )
    .unwrap();
    let def = &show(&oi, "web")["definition"];
    assert_eq!(def["kind"], "fetched");
    assert_eq!(def["reference"], format!("{REPO}:1"));
    assert_eq!(def["digest"], digest);
    assert!(def["content_hash"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(def["metadata"], json!({}));
}

// spec: DEFN#provenance-reporting
// spec: APPS#generation-history
#[test]
fn the_metadata_table_is_reported_alike_by_the_app_and_its_history() {
    let oi = TestOi::new();
    publish(
        &oi,
        "2.71.4",
        &[
            ("app.seed.rhai", MINIMAL_SCRIPT.as_bytes()),
            (
                "seedling.toml",
                b"[metadata]\nversion = \"2.71.4\"\nreleased = 2026-11-24\nimages = { tag = \"2.71.4\" }",
            ),
        ],
    );
    oi.call(
        "/apps/create",
        json!({ "app": "web", "reference": format!("{REPO}:2.71.4") }),
    )
    .unwrap();
    let def = &show(&oi, "web")["definition"];
    assert_eq!(
        def["metadata"],
        json!({ "version": "2.71.4", "released": "2026-11-24", "images": { "tag": "2.71.4" } })
    );
    let history = oi
        .call("/apps/generations", json!({ "app": "web" }))
        .unwrap();
    assert_eq!(history[0]["definition"], *def);
}

// spec: DEFN#fetching
#[test]
fn a_definition_from_an_index_entry_records_the_entry_digest() {
    let oi = TestOi::new();
    let image = oi.registry.push_image(REPO);
    let def =
        oi.registry
            .push_definition(REPO, &[("app.seed.rhai", MINIMAL_SCRIPT.as_bytes())], None);
    let index = oi.registry.push_index(
        REPO,
        &[
            (&image, None, None),
            (&def, Some(seedling_bundle::ARTIFACT_TYPE), None),
        ],
    );
    oi.registry.tag(REPO, "2", &index);
    oi.call(
        "/apps/create",
        json!({ "app": "web", "reference": format!("{REPO}:2") }),
    )
    .unwrap();
    assert_eq!(show(&oi, "web")["definition"]["digest"], def);
}

// spec: DEFN#fetching
#[test]
fn a_reference_naming_no_definition_registers_nothing() {
    let oi = TestOi::new();
    let image = oi.registry.push_image(REPO);
    oi.registry.tag(REPO, "img", &image);
    let code = err_code(oi.call(
        "/apps/create",
        json!({ "app": "web", "reference": format!("{REPO}:img") }),
    ));
    assert_eq!(code, "fetch_failed");
    assert!(
        oi.call("/apps/list", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
}

// spec: DEFN#registry-access
#[test]
fn a_registry_off_the_allowlist_is_never_contacted() {
    let oi = TestOi::new();
    let code = err_code(oi.call(
        "/apps/create",
        json!({ "app": "web", "reference": "registry.example.com/org/def:1" }),
    ));
    assert_eq!(code, "registry_not_allowed");
    assert_eq!(oi.registry.requests.load(Ordering::SeqCst), 0);
}

// spec: DEFN#definition-sources
#[test]
fn exactly_one_definition_source_is_accepted() {
    let oi = TestOi::new();
    for params in [
        json!({ "app": "web" }),
        json!({ "app": "web", "script": MINIMAL_SCRIPT, "reference": format!("{REPO}:1") }),
        json!({ "app": "web", "reference": format!("{REPO}:1"), "origin": {"url": "u", "revision": "r"} }),
        json!({ "app": "web", "reference": "app-def:1" }),
    ] {
        assert_eq!(
            err_code(oi.call("/apps/create", params)),
            "requirements_invalid"
        );
    }
}

// spec: APPS#update
#[test]
fn an_update_whose_fetch_fails_changes_nothing() {
    let oi = TestOi::with_app("web");
    let before = show(&oi, "web");
    oi.registry.set_unreachable(true);
    let code = err_code(oi.call(
        "/apps/update",
        json!({ "app": "web", "reference": format!("{REPO}:1") }),
    ));
    assert_eq!(code, "fetch_failed");
    let after = show(&oi, "web");
    assert_eq!(after["generation"], before["generation"]);
    assert_eq!(after["definition"], before["definition"]);
    assert!(faults_of(&oi, "web").is_empty());
}

// spec: DEFN#repository-tags
#[test]
fn tags_are_listed_for_allowed_repositories_only() {
    let oi = TestOi::new();
    publish(&oi, "1", &[("app.seed.rhai", b"")]);
    publish(&oi, "2", &[("app.seed.rhai", b"// 2")]);
    let tags = oi
        .call("/registries/tags", json!({ "repository": REPO }))
        .unwrap();
    assert_eq!(tags["tags"], json!(["1", "2"]));
    let code = err_code(oi.call(
        "/registries/tags",
        json!({ "repository": "registry.example.com/org/def" }),
    ));
    assert_eq!(code, "registry_not_allowed");
}

// spec: DEFN#bundle-rules
#[test]
fn a_pushed_bundle_breaking_the_rules_is_refused() {
    let oi = TestOi::new();
    let code = err_code(oi.call(
        "/apps/create",
        json!({ "app": "web", "bundle": wire(&[("app.seed.rhai", b""), ("../escape", b"x")]) }),
    ));
    assert_eq!(code, "bundle_invalid");
    let code = err_code(oi.call(
        "/apps/create",
        json!({ "app": "web", "bundle": wire(&[("seedling.toml", b"surprise = 1"), ("app.seed.rhai", b"")]) }),
    ));
    assert_eq!(code, "bundle_invalid");
    let code = err_code(oi.call(
        "/apps/create",
        json!({ "app": "web", "bundle": wire(&[("seedling.toml", b"[metadata]\nratio = nan"), ("app.seed.rhai", b"")]) }),
    ));
    assert_eq!(code, "bundle_invalid");
}

// spec: DEFN#seedling-version-support
#[test]
fn a_definition_for_another_seedling_is_refused() {
    let oi = TestOi::new();
    let code = err_code(oi.call(
        "/apps/create",
        json!({ "app": "web", "bundle": wire(&[
            ("seedling.toml", b"seedling = \">=99\"\nfuture = true"),
            ("app.seed.rhai", MINIMAL_SCRIPT.as_bytes()),
        ]) }),
    ));
    assert_eq!(code, "unsupported_seedling");
    let oi = TestOi::with_app("web");
    let code = err_code(oi.call(
        "/apps/update",
        json!({ "app": "web", "bundle": wire(&[
            ("seedling.toml", b"seedling = \"<0.1\""),
            ("app.seed.rhai", MINIMAL_SCRIPT.as_bytes()),
        ]) }),
    ));
    assert_eq!(code, "unsupported_seedling");
}

// spec: BND#script-formation
#[test]
fn several_script_files_evaluate_as_one_and_report_errors_by_file() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "web", "bundle": wire(&[
            ("seedling.toml", b"script = [\"lib.rhai\", \"app.seed.rhai\"]"),
            ("lib.rhai", b"fn image() { \"docker.io/library/nginx:1.29\" }\n"),
            ("app.seed.rhai", b"app.deployment(\"web\").image(image());\n"),
        ]) }),
    )
    .unwrap();
    let script = oi.call("/apps/script", json!({ "app": "web" })).unwrap();
    assert_eq!(script["files"], json!(["lib.rhai", "app.seed.rhai"]));

    let (code, message) = oi
        .call(
            "/apps/update",
            json!({ "app": "web", "bundle": wire(&[
                ("seedling.toml", b"script = [\"lib.rhai\", \"app.seed.rhai\"]"),
                ("lib.rhai", b"let a = 1;\nlet b = 2;\n"),
                ("app.seed.rhai", b"let c = 3;\nthrow \"bad\";\n"),
            ]) }),
        )
        .unwrap_err();
    assert_eq!(code, "script_error");
    assert!(message.contains("app.seed.rhai line 2"), "{message}");
}

// spec: DEFN#content-hash-computation
// spec: GEN#bundle-storage
#[test]
fn pushed_and_fetched_copies_of_one_folder_share_a_hash_and_a_row() {
    let oi = TestOi::new();
    let files: &[(&str, &[u8])] = &[
        ("app.seed.rhai", MINIMAL_SCRIPT.as_bytes()),
        ("pages/500.html", b"<h1>oops</h1>"),
    ];
    oi.call(
        "/apps/create",
        json!({ "app": "pushed", "bundle": wire(files) }),
    )
    .unwrap();
    publish(&oi, "1", files);
    oi.call(
        "/apps/create",
        json!({ "app": "fetched", "reference": format!("{REPO}:1") }),
    )
    .unwrap();
    assert_eq!(
        show(&oi, "pushed")["definition"]["content_hash"],
        show(&oi, "fetched")["definition"]["content_hash"]
    );
    let rows: i64 = oi
        .state
        .db
        .call(|db| {
            db.conn
                .query_row("SELECT COUNT(*) FROM definition_bundles", [], |r| r.get(0))
        })
        .unwrap();
    assert_eq!(rows, 1);
}

// spec: APPS#update
#[test]
fn a_refused_update_stores_nothing_and_leaves_faults_alone() {
    let oi = TestOi::with_app("web");
    // A failed param set leaves a script_error standing.
    oi.call(
        "/apps/update",
        json!({ "app": "web", "script": r#"
            let mode = app.param("mode");
            if mode.is_set() && mode.value() == "broken" { throw "boom"; }
            app.deployment("web").image("docker.io/library/nginx:1.29");
        "# }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "mode": "broken" } }),
    )
    .unwrap();
    assert_eq!(faults_of(&oi, "web"), vec!["script_error"]);
    let before = show(&oi, "web");
    let rows_before: i64 = oi
        .state
        .db
        .call(|db| {
            db.conn
                .query_row("SELECT COUNT(*) FROM definition_bundles", [], |r| r.get(0))
        })
        .unwrap();

    let code = err_code(oi.call(
        "/apps/update",
        json!({ "app": "web", "script": "throw \"still broken\";" }),
    ));
    assert_eq!(code, "script_error");
    let after = show(&oi, "web");
    assert_eq!(after["generation"], before["generation"]);
    assert_eq!(after["definition"], before["definition"]);
    assert_eq!(after["resources"], before["resources"]);
    assert_eq!(
        faults_of(&oi, "web"),
        vec!["script_error"],
        "not cleared, not refiled"
    );
    let rows_after: i64 = oi
        .state
        .db
        .call(|db| {
            db.conn
                .query_row("SELECT COUNT(*) FROM definition_bundles", [], |r| r.get(0))
        })
        .unwrap();
    assert_eq!(rows_after, rows_before, "no bundle stored");

    // A successful update clears the standing fault.
    oi.call(
        "/apps/update",
        json!({ "app": "web", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();
    assert!(faults_of(&oi, "web").is_empty());
}

// spec: PRM#parameter-changes
// spec: PARAM#validators
// spec: PRM#validation
#[test]
fn a_param_set_the_validator_rejects_is_refused() {
    let oi = TestOi::new();
    oi.call("/apps/create", json!({ "app": "web", "script": DEF_B }))
        .unwrap();
    let before = show(&oi, "web")["generation"].clone();
    let (code, message) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "web", "params": { "version": "v2.11" } }),
        )
        .unwrap_err();
    assert_eq!(code, "validation_failed");
    assert!(
        message.contains("version") && message.contains("v2.12 only, not v2.11"),
        "{message}"
    );
    let after = show(&oi, "web");
    assert_eq!(after["generation"], before);
    let version = after["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "version")
        .unwrap()
        .clone();
    assert_eq!(version["is_set"], false);

    oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "version": "v2.12" } }),
    )
    .unwrap();
}

// spec: PARAM#validators
#[test]
fn a_validator_that_errors_by_accident_rejects() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "web", "script": r#"
            app.param("knob").validate(|v, all| { no_such_function(v); });
        "# }),
    )
    .unwrap();
    let code = err_code(oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "knob": "1" } }),
    ));
    assert_eq!(code, "validation_failed");
}

// spec: PARAM#validators
// spec: PRM#validation
#[test]
fn an_unset_param_passes_and_registration_runs_no_validators() {
    let oi = TestOi::new();
    oi.call("/apps/create", json!({ "app": "web", "script": DEF_B }))
        .expect("registration with `version` unset succeeds");
}

// spec: PRM#parameter-changes
// spec: PRM#validation
#[test]
fn an_unset_another_validator_rejects_is_refused() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "web", "script": r#"
            app.param("tls");
            app.param("port").validate(|v, all| {
                if v == "443" && !("tls" in all) { throw "port 443 needs tls"; }
            });
        "# }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "tls": "on" } }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "port": "443" } }),
    )
    .unwrap();
    let code = err_code(oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "tls": null } }),
    ));
    assert_eq!(code, "validation_failed");
}

const FALLBACK_SCRIPT: &str = r#"
    let mode = app.param("mode");
    mode.validate(|v, all| { if v == "forbidden" { throw "mode may not be forbidden"; } });
    if mode.is_set() && mode.value() != "ok" { throw "unsupported mode"; }
"#;

// spec: PRM#validation
// spec: PRM#parameter-changes
#[test]
fn a_failing_evaluation_falls_back_to_the_last_good_validators() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "web", "script": FALLBACK_SCRIPT }),
    )
    .unwrap();
    // Fails to evaluate, passes the last good validators: stored, faulted.
    let result = oi
        .call(
            "/apps/params/set",
            json!({ "app": "web", "params": { "mode": "odd" } }),
        )
        .unwrap();
    assert!(result["generation"].as_u64().unwrap() > 1);
    assert_eq!(faults_of(&oi, "web"), vec!["script_error"]);
    // Fails to evaluate and fails the last good validators: refused.
    let code = err_code(oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "mode": "forbidden" } }),
    ));
    assert_eq!(code, "validation_failed");
}

// spec: PRM#validation
#[test]
fn a_conditional_validator_is_found_under_the_proposed_values() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "web", "script": r#"
            let strict = app.param("strict");
            let name = app.param("name");
            if strict.is_set() {
                name.validate(|v, all| { if v.len() > 3 { throw "too long under strict"; } });
            }
        "# }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "name": "lengthy" } }),
    )
    .unwrap();
    let code = err_code(oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "strict": "yes" } }),
    ));
    assert_eq!(code, "validation_failed");
}

// spec: PARAM#validators
#[test]
fn a_validator_defining_a_resource_rejects() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "web", "script": r#"
            app.param("knob").validate(|v, all| { app.volume("sneaky"); });
        "# }),
    )
    .unwrap();
    let (code, message) = oi
        .call(
            "/apps/params/set",
            json!({ "app": "web", "params": { "knob": "1" } }),
        )
        .unwrap_err();
    assert_eq!(code, "validation_failed");
    assert!(message.contains("must not change the app"), "{message}");
}

// spec: APPS#update
// spec: GEN#reconstruction
// spec: OPS#changes-to-an-app
#[test]
fn a_regime_change_is_one_atomic_definition_and_param_update() {
    let oi = TestOi::new();
    oi.call("/apps/create", json!({ "app": "web", "script": DEF_A }))
        .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "version": "v2.11" } }),
    )
    .unwrap();
    oi.install("web");
    let before = show(&oi, "web")["generation"].as_u64().unwrap();

    // B alone is refused: the stored v2.11 fails B's validator.
    let code = err_code(oi.call("/apps/update", json!({ "app": "web", "script": DEF_B })));
    assert_eq!(code, "validation_failed");
    assert_eq!(show(&oi, "web")["generation"].as_u64().unwrap(), before);

    // B with v2.12 in the same step succeeds in one generation, and starts
    // no operation.
    let result = oi
        .call(
            "/apps/update",
            json!({ "app": "web", "script": DEF_B, "params": { "version": "v2.12" } }),
        )
        .unwrap();
    let generation = result["generation"].as_u64().unwrap();
    assert_eq!(generation, before + 1);
    assert!(oi.state.scheduler.lock().active().is_none());
    assert_eq!(oi.state.scheduler.lock().queue_iter().count(), 0);

    // The previous generation is A at v2.11; the new one is B at v2.12.
    let app = seedling_protocol::names::AppName::new("web").unwrap();
    let cipher = std::sync::Arc::clone(&oi.state.cipher);
    let limits = oi.state.script_limits.clone();
    let (old, new) = oi.state.db.call(move |db| {
        use crate::runtime::generations::reconstruct_app_def;
        (
            reconstruct_app_def(db, &app, generation - 1, &limits, &cipher).unwrap(),
            reconstruct_app_def(db, &app, generation, &limits, &cipher).unwrap(),
        )
    });
    assert_eq!(
        old.stored.lock().get("version").map(String::as_str),
        Some("v2.11")
    );
    assert!(old.def.load().validators.is_empty(), "old is definition A");
    assert_eq!(
        new.stored.lock().get("version").map(String::as_str),
        Some("v2.12")
    );
    assert!(!new.def.load().validators.is_empty(), "new is definition B");

    let history = oi
        .call("/apps/generations", json!({ "app": "web" }))
        .unwrap();
    let entry = &history[0];
    assert_eq!(entry["kind"], "script_update");
    assert_eq!(
        entry["params"],
        json!([{ "name": "version", "previous_value": "v2.11", "new_value": "v2.12" }])
    );
    assert_eq!(entry["definition"]["kind"], "pushed");
}

// spec: PRM#validation
#[test]
fn another_validator_sees_the_proposed_values_during_an_atomic_update() {
    let oi = TestOi::new();
    oi.call("/apps/create", json!({ "app": "web", "script": DEF_A }))
        .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "version": "v2.11" } }),
    )
    .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "database": "pg16" } }),
    )
    .unwrap();
    let def = r#"
        app.param("version");
        app.param("database").validate(|v, all| {
            if all["version"] != "v2.12" { throw `database sees ${all["version"]}`; }
        });
    "#;
    oi.call(
        "/apps/update",
        json!({ "app": "web", "script": def, "params": { "version": "v2.12" } }),
    )
    .expect("the database validator sees the proposed v2.12");
}

// spec: DEFN#provenance-reporting
// spec: DEFN#definition-sources
// spec: APPS#generation-history
#[test]
fn a_push_records_the_actor_and_the_reported_origin() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({
            "app": "web",
            "script": MINIMAL_SCRIPT,
            "origin": { "url": "https://github.com/o/r/tree/main/web", "revision": "abc123" },
        }),
    )
    .unwrap();
    let def = &show(&oi, "web")["definition"];
    assert_eq!(def["kind"], "pushed");
    assert_eq!(def["pushed_by"]["id"], "test-suite");
    assert_eq!(def["reported_origin"]["revision"], "abc123");
    let history = oi
        .call("/apps/generations", json!({ "app": "web" }))
        .unwrap();
    assert_eq!(history[0]["definition"], *def);
}

// spec: APPS#definition-retrieval
#[test]
fn every_generation_bundle_is_retrievable() {
    let oi = TestOi::new();
    let first: &[(&str, &[u8])] = &[
        ("app.seed.rhai", MINIMAL_SCRIPT.as_bytes()),
        ("pages/500.html", &[0xde, 0xad, 0xbe, 0xef]),
    ];
    oi.call(
        "/apps/create",
        json!({ "app": "web", "bundle": wire(first) }),
    )
    .unwrap();
    oi.call(
        "/apps/update",
        json!({ "app": "web", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();
    let old = oi
        .call("/apps/bundle", json!({ "app": "web", "generation": 1 }))
        .unwrap();
    assert_eq!(old["bundle"], wire(first));
    assert_eq!(old["provenance"]["kind"], "pushed");
    let current = oi.call("/apps/bundle", json!({ "app": "web" })).unwrap();
    assert_eq!(current["generation"], 2);
    assert_eq!(
        current["bundle"],
        wire(&[("app.seed.rhai", MINIMAL_SCRIPT.as_bytes())])
    );
    let script = oi
        .call("/apps/script", json!({ "app": "web", "generation": 1 }))
        .unwrap();
    assert_eq!(script["script"], MINIMAL_SCRIPT);
    assert_eq!(script["files"], json!(["app.seed.rhai"]));
}

// spec: GEN#lineage
#[test]
fn deregistering_deletes_bundles_only_that_app_referenced() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "one", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();
    oi.call(
        "/apps/create",
        json!({ "app": "two", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();
    oi.call("/apps/update", json!({ "app": "one", "script": DEF_A }))
        .unwrap();
    let count = |oi: &TestOi| -> i64 {
        oi.state
            .db
            .call(|db| {
                db.conn
                    .query_row("SELECT COUNT(*) FROM definition_bundles", [], |r| r.get(0))
            })
            .unwrap()
    };
    assert_eq!(count(&oi), 2);
    oi.call("/apps/remove", json!({ "app": "one" })).unwrap();
    assert_eq!(count(&oi), 1, "MINIMAL_SCRIPT is still referenced by `two`");
}

// spec: PRM#change-planning
// spec: PRM#validation
#[test]
fn the_plan_reports_validator_rejections_for_a_proposed_definition() {
    let oi = TestOi::new();
    oi.call("/apps/create", json!({ "app": "web", "script": DEF_A }))
        .unwrap();
    oi.call(
        "/apps/params/set",
        json!({ "app": "web", "params": { "version": "v2.11" } }),
    )
    .unwrap();
    oi.install("web");
    publish(&oi, "b", &[("app.seed.rhai", DEF_B.as_bytes())]);
    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "web", "proposed_reference": format!("{REPO}:b") }),
        )
        .unwrap();
    assert_eq!(plan["rejections"][0]["name"], "version");
    let plan = oi
        .call(
            "/apps/plan",
            json!({
                "app": "web",
                "proposed_reference": format!("{REPO}:b"),
                "proposed_params": { "version": "v2.12" },
            }),
        )
        .unwrap();
    assert_eq!(plan["rejections"], json!([]));
    assert_eq!(plan["gates_would_run"], json!([]));
    let code = err_code(oi.call(
        "/apps/plan",
        json!({ "app": "web", "proposed_reference": "registry.example.com/x/y:1" }),
    ));
    assert_eq!(code, "registry_not_allowed");
}

// spec: FLT#app-faults
#[test]
fn an_unsupported_stored_definition_faults_until_replaced() {
    // Derive the versions from the running one so the test survives a
    // release bump: the definition supports this release but not the next.
    let running = crate::runtime::definition::version::running();
    let next = semver::Version::new(running.major, running.minor + 1, 0);
    let manifest = format!("seedling = \"<{next}\"");
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "web", "bundle": wire(&[
            ("seedling.toml", manifest.as_bytes()),
            ("app.seed.rhai", MINIMAL_SCRIPT.as_bytes()),
        ]) }),
    )
    .unwrap();
    let app = seedling_protocol::names::AppName::new("web").unwrap();
    let bundle = std::sync::Arc::clone(&oi.state.registry.read().get("web").unwrap().bundle);
    // As if the runtime had restarted as the next minor release.
    let (a, b) = (app.clone(), std::sync::Arc::clone(&bundle));
    oi.state.db.call(move |db| {
        crate::runtime::definition::faults::sync_unsupported(
            db,
            &a,
            &b,
            &next,
        );
    });
    assert_eq!(faults_of(&oi, "web"), vec!["definition_unsupported"]);
    // The app still runs its definition.
    assert!(!show(&oi, "web")["resources"].as_array().unwrap().is_empty());
    // Restarting as a supported version clears it.
    let (a, b) = (app.clone(), std::sync::Arc::clone(&bundle));
    oi.state.db.call(move |db| {
        crate::runtime::definition::faults::sync_unsupported(
            db,
            &a,
            &b,
            &running,
        );
    });
    assert!(faults_of(&oi, "web").is_empty());
    // So does replacing the definition with a supported one.
    let (a, b) = (app.clone(), bundle);
    oi.state.db.call(move |db| {
        crate::runtime::definition::faults::sync_unsupported(
            db,
            &a,
            &b,
            &next,
        );
    });
    assert_eq!(faults_of(&oi, "web"), vec!["definition_unsupported"]);
    oi.call(
        "/apps/update",
        json!({ "app": "web", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();
    assert!(faults_of(&oi, "web").is_empty());
}

// spec: APPS#generation-history
// spec: GEN#history-entries
#[test]
fn a_secret_changed_alongside_a_definition_is_redacted_in_history() {
    let oi = TestOi::new();
    let def = r#"app.param("api-key").kind("password");"#;
    oi.call("/apps/create", json!({ "app": "web", "script": def }))
        .unwrap();
    oi.call(
        "/apps/update",
        json!({ "app": "web", "script": def, "params": { "api-key": "hunter2-Gravel-Otter-91" } }),
    )
    .unwrap();
    let history = oi
        .call("/apps/generations", json!({ "app": "web" }))
        .unwrap();
    let entry = &history[0];
    assert_eq!(entry["kind"], "script_update");
    assert_eq!(
        entry["params"],
        json!([{ "name": "api-key", "redacted": true }])
    );
    assert!(!history.to_string().contains("hunter2-Gravel-Otter-91"));
}

// spec: TPL#template-definitions
// spec: TPL#instantiation
#[test]
fn a_template_from_a_reference_passes_its_provenance_and_files_on() {
    let oi = TestOi::new();
    let digest = publish(
        &oi,
        "1",
        &[
            (
                "app.seed.rhai",
                br#"app.volume("pages").write("/500.html", app.file("pages/500.html"));"#,
            ),
            ("pages/500.html", b"<h1>oops</h1>"),
        ],
    );
    oi.call(
        "/templates/create",
        json!({ "name": "pages", "reference": format!("{REPO}:1") }),
    )
    .unwrap();
    let t = oi
        .call("/templates/show", json!({ "name": "pages" }))
        .unwrap();
    assert_eq!(t["provenance"]["kind"], "fetched");
    assert_eq!(t["provenance"]["digest"], digest);
    assert_eq!(t["supported"], true);
    // spec: TPL#inspection
    let b = oi
        .call("/templates/bundle", json!({ "name": "pages" }))
        .unwrap();
    assert_eq!(b["provenance"], t["provenance"]);
    assert_eq!(
        b["bundle"]["pages/500.html"],
        json!(BASE64.encode(b"<h1>oops</h1>"))
    );
    oi.call(
        "/templates/instantiate",
        json!({ "template": "pages", "app": "site" }),
    )
    .unwrap();
    let def = &show(&oi, "site")["definition"];
    assert_eq!(def["kind"], "fetched");
    assert_eq!(def["digest"], digest);
}

// spec: TPL#creation
// spec: TPL#listing
// spec: TPL#instantiation
#[test]
fn an_unsupported_template_is_stored_but_not_instantiated() {
    let oi = TestOi::new();
    oi.call(
        "/templates/create",
        json!({ "name": "future", "bundle": wire(&[
            ("seedling.toml", b"seedling = \">=99\"\nnew_field = 1\n[metadata]\nversion = \"9.0\""),
            ("app.seed.rhai", b""),
        ]) }),
    )
    .unwrap();
    let list = oi.call("/templates/list", json!({})).unwrap();
    assert_eq!(list[0]["supported"], false);
    // A field this Seedling does not know leaves a table it can read.
    let shown = oi
        .call("/templates/show", json!({ "name": "future" }))
        .unwrap();
    assert_eq!(shown["provenance"]["metadata"], json!({ "version": "9.0" }));
    // spec: TPL#inspection
    let bundle = oi
        .call("/templates/bundle", json!({ "name": "future" }))
        .unwrap();
    assert_eq!(bundle["bundle"]["app.seed.rhai"], "");
    let code = err_code(oi.call(
        "/templates/instantiate",
        json!({ "template": "future", "app": "web" }),
    ));
    assert_eq!(code, "unsupported_seedling");
}

// spec: EVT#event-types
#[test]
fn app_updated_carries_the_provenance_and_the_param_change() {
    let oi = TestOi::new();
    oi.call("/apps/create", json!({ "app": "web", "script": DEF_A }))
        .unwrap();
    let mut rx = oi.state.event_tx.subscribe();
    oi.call(
        "/apps/update",
        json!({ "app": "web", "script": DEF_A, "params": { "version": "v3" } }),
    )
    .unwrap();
    let event = loop {
        let e = rx.try_recv().expect("an AppUpdated event");
        let v = serde_json::to_value(&e).unwrap();
        if v["type"] == "AppUpdated" {
            break v;
        }
    };
    assert_eq!(event["definition"]["kind"], "pushed");
    assert_eq!(
        event["changes"],
        json!([{ "name": "version", "new_value": "v3" }])
    );
}

const GATED: &str = r#"
    app.gate("migrate").key(1).run(|rt, last| {
        rt.warm_images(app.job().image("ghcr.io/example/first:1")).ready();
    });
"#;

// spec: IMGM#image-discovery
#[test]
fn discovery_probes_a_proposed_bundle_or_reference() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "web", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();
    publish(&oi, "gated", &[("app.seed.rhai", GATED.as_bytes())]);
    for proposed in [
        json!({ "proposed_bundle": wire(&[("app.seed.rhai", GATED.as_bytes())]) }),
        json!({ "proposed_reference": format!("{REPO}:gated") }),
    ] {
        let mut params = json!({ "app": "web" });
        params
            .as_object_mut()
            .unwrap()
            .extend(proposed.as_object().unwrap().clone());
        let result = oi.call("/apps/images/discover", params).unwrap();
        assert_eq!(
            result["all_images"],
            json!(["ghcr.io/example/first:1"]),
            "{proposed}"
        );
    }
}

// spec: IMGM#image-discovery
#[test]
fn discovery_takes_at_most_one_proposed_definition() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "web", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();
    let code = err_code(oi.call(
        "/apps/images/discover",
        json!({
            "app": "web",
            "proposed_script": GATED,
            "proposed_reference": format!("{REPO}:gated"),
        }),
    ));
    assert_eq!(code, "requirements_invalid");
}

// spec: IMGM#image-discovery
#[test]
fn a_proposed_script_for_discovery_is_a_whole_definition() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "web", "bundle": wire(&[
            ("seedling.toml", b"script = [\"a.rhai\", \"b.rhai\"]\n"),
            ("a.rhai", b"let x = 1;\n"),
            ("b.rhai", b"let y = 2;\n"),
        ]) }),
    )
    .unwrap();
    let result = oi
        .call(
            "/apps/images/discover",
            json!({ "app": "web", "proposed_script": GATED }),
        )
        .unwrap();
    assert_eq!(result["all_images"], json!(["ghcr.io/example/first:1"]));
}

// spec: PRM#change-planning
#[test]
fn a_plan_reports_its_definitions_images_from_one_fetch() {
    let oi = TestOi::new();
    oi.call(
        "/apps/create",
        json!({ "app": "web", "script": MINIMAL_SCRIPT }),
    )
    .unwrap();
    publish(&oi, "gated", &[("app.seed.rhai", GATED.as_bytes())]);
    let before = oi.registry.requests.load(Ordering::SeqCst);
    let plan = oi
        .call(
            "/apps/plan",
            json!({
                "app": "web",
                "proposed_reference": format!("{REPO}:gated"),
                "discover_images": true,
            }),
        )
        .unwrap();
    assert_eq!(
        plan["images"]["all_images"],
        json!(["ghcr.io/example/first:1"]),
        "{plan}"
    );
    let after_plan = oi.registry.requests.load(Ordering::SeqCst);
    // The same plan without images makes as many registry requests: the
    // images come from the definition the plan already fetched.
    oi.call(
        "/apps/plan",
        json!({ "app": "web", "proposed_reference": format!("{REPO}:gated") }),
    )
    .unwrap();
    let after_second = oi.registry.requests.load(Ordering::SeqCst);
    assert_eq!(after_plan - before, after_second - after_plan);
}

// spec: PRM#change-planning
#[test]
fn a_plan_reports_images_only_when_asked() {
    let oi = TestOi::new();
    oi.call("/apps/create", json!({ "app": "web", "script": GATED }))
        .unwrap();
    let plan = oi.call("/apps/plan", json!({ "app": "web" })).unwrap();
    assert!(plan.get("images").is_none(), "{plan}");
    let plan = oi
        .call(
            "/apps/plan",
            json!({ "app": "web", "discover_images": true }),
        )
        .unwrap();
    assert_eq!(
        plan["images"]["all_images"],
        json!(["ghcr.io/example/first:1"]),
        "{plan}"
    );
}
