use std::collections::BTreeMap;
use std::sync::Arc;

use seedling_protocol::names::{AppName, ParamName};
use tokio::sync::Notify;

use super::params::load_params_for_app;
use super::*;
use crate::runtime::db::Db;

fn app(s: &str) -> AppName {
    AppName::new(s).unwrap()
}

fn param(s: &str) -> ParamName {
    ParamName::new_unchecked(s)
}

// spec: APPS#status-derivation, ACI#install
#[test]
fn phase_encode_round_trip() {
    use super::{decode_phase, encode_phase};
    for phase in [
        AppPhase::NotInstalled,
        AppPhase::Installed,
        AppPhase::Uninstalling,
    ] {
        let (installed, uninstalling) = encode_phase(&phase);
        let decoded = decode_phase(installed, uninstalling);
        assert_eq!(decoded, phase, "round-trip for {phase:?}");
    }
}

// spec: APPS#status-derivation
#[test]
fn decode_phase_prefers_uninstalling_over_conflicts() {
    use super::decode_phase;
    // Both bits set: uninstalling wins because teardown is the highest-
    // priority in-flight state.
    assert_eq!(decode_phase(true, true), AppPhase::Uninstalling);
}

// spec: PRM#parameter-storage
#[test]
fn upsert_and_load_params_round_trip() {
    let db = Db::open_in_memory().expect("open");
    upsert_param(&db, &app("myapp"), &param("host"), "example.com").expect("upsert");
    upsert_param(&db, &app("myapp"), &param("port"), "8080").expect("upsert");

    let params = load_params_for_app(&db, &app("myapp")).expect("load");
    assert_eq!(params.get("host").map(String::as_str), Some("example.com"));
    assert_eq!(params.get("port").map(String::as_str), Some("8080"));
}

// spec: PRM#parameter-storage
#[test]
fn upsert_param_replaces_existing_value() {
    let db = Db::open_in_memory().expect("open");
    upsert_param(&db, &app("myapp"), &param("host"), "old.example.com").expect("first upsert");
    upsert_param(&db, &app("myapp"), &param("host"), "new.example.com").expect("second upsert");

    let params = load_params_for_app(&db, &app("myapp")).expect("load");
    assert_eq!(
        params.get("host").map(String::as_str),
        Some("new.example.com")
    );
    assert_eq!(params.len(), 1);
}

fn make_entry(name: &str, script_error: Option<&str>) -> AppEntry {
    AppEntry {
        name: app(name),
        kind: crate::runtime::apps::AppKind::Operator,
        bundle: Arc::default(),
        source: Source::unknown_push(),
        app: crate::defs::app::App::default(),
        provisional: false,
        phase: Arc::new(parking_lot::Mutex::new(AppPhase::NotInstalled)),
        active_progress: Arc::new(parking_lot::RwLock::new(None)),
        sessions: Default::default(),
        checks: Default::default(),
        tick_notify: Arc::new(Notify::new()),
        script_error: script_error
            .map(|msg| (super::ScriptError::failed(msg.to_owned()), Timestamp::now())),
        current_generation: 0,
        install_seq: None,
        seed: crate::runtime::seeds::AppSeed::for_tests(),
        unreadable: None,
    }
}

// spec: FLTS#listing-faults
#[test]
fn sync_clears_fault_on_successful_reload() {
    let db = Db::open_in_memory().expect("open");

    let entry = make_entry("myapp", Some("has_value not found"));
    sync_script_error_fault(
        &db,
        &entry.name,
        entry.script_error.as_ref().map(|(e, _)| e),
        &AppPhase::NotInstalled,
    );
    assert_eq!(
        crate::runtime::faults::list_active_faults(&db, Some(&app("myapp")))
            .unwrap()
            .len(),
        1
    );

    let entry = make_entry("myapp", None);
    sync_script_error_fault(
        &db,
        &entry.name,
        entry.script_error.as_ref().map(|(e, _)| e),
        &AppPhase::NotInstalled,
    );
    assert!(
        crate::runtime::faults::list_active_faults(&db, Some(&app("myapp")))
            .unwrap()
            .is_empty(),
        "fault should be cleared after successful reload"
    );
}

// spec: FLTS#listing-faults
#[test]
fn sync_replaces_fault_when_error_changes() {
    let db = Db::open_in_memory().expect("open");

    let entry = make_entry("myapp", Some("has_value not found"));
    sync_script_error_fault(
        &db,
        &entry.name,
        entry.script_error.as_ref().map(|(e, _)| e),
        &AppPhase::NotInstalled,
    );
    let faults = crate::runtime::faults::list_active_faults(&db, Some(&app("myapp"))).unwrap();
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].description, "has_value not found");
    let old_id = faults[0].id.clone();

    let entry = make_entry("myapp", Some("different error"));
    sync_script_error_fault(
        &db,
        &entry.name,
        entry.script_error.as_ref().map(|(e, _)| e),
        &AppPhase::NotInstalled,
    );
    let faults = crate::runtime::faults::list_active_faults(&db, Some(&app("myapp"))).unwrap();
    assert_eq!(
        faults.len(),
        1,
        "should still have exactly one active fault"
    );
    assert_eq!(faults[0].description, "different error");
    assert_ne!(faults[0].id, old_id, "should be a new fault record");
}

// spec: FLTS#listing-faults
#[test]
fn sync_is_idempotent_for_same_error() {
    let db = Db::open_in_memory().expect("open");

    let entry = make_entry("myapp", Some("parse failed"));
    sync_script_error_fault(
        &db,
        &entry.name,
        entry.script_error.as_ref().map(|(e, _)| e),
        &AppPhase::NotInstalled,
    );
    let first = crate::runtime::faults::list_active_faults(&db, Some(&app("myapp"))).unwrap();
    assert_eq!(first.len(), 1);
    let first_id = first[0].id.clone();

    sync_script_error_fault(
        &db,
        &entry.name,
        entry.script_error.as_ref().map(|(e, _)| e),
        &AppPhase::NotInstalled,
    );
    let second = crate::runtime::faults::list_active_faults(&db, Some(&app("myapp"))).unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(
        second[0].id, first_id,
        "same error should keep the same fault"
    );
}

// spec: PRM#parameter-storage
#[test]
fn load_params_scoped_to_app() {
    let db = Db::open_in_memory().expect("open");
    upsert_param(&db, &app("app-a"), &param("key"), "val-a").expect("upsert a");
    upsert_param(&db, &app("app-b"), &param("key"), "val-b").expect("upsert b");

    let params_a = load_params_for_app(&db, &app("app-a")).expect("load a");
    let params_b = load_params_for_app(&db, &app("app-b")).expect("load b");

    assert_eq!(params_a.get("key").map(String::as_str), Some("val-a"));
    assert_eq!(params_b.get("key").map(String::as_str), Some("val-b"));
}

// spec: PRM#parameter-storage
#[test]
fn load_params_returns_empty_for_unknown_app() {
    let db = Db::open_in_memory().expect("open");
    let params = load_params_for_app(&db, &app("nonexistent")).expect("load");
    assert!(params.is_empty());
}

// spec: PRM#parameter-storage
#[test]
fn delete_app_params_removes_only_that_apps_params() {
    let db = Db::open_in_memory().expect("open");
    upsert_param(&db, &app("app-a"), &param("key"), "val-a").expect("upsert a");
    upsert_param(&db, &app("app-b"), &param("key"), "val-b").expect("upsert b");

    delete_app_params(&db, &app("app-a")).expect("delete");

    assert!(
        load_params_for_app(&db, &app("app-a"))
            .expect("load a")
            .is_empty()
    );
    assert_eq!(
        load_params_for_app(&db, &app("app-b"))
            .expect("load b")
            .get("key")
            .map(String::as_str),
        Some("val-b")
    );
}

// spec: PRM#parameter-storage
#[test]
fn evaluate_script_injects_params_into_stored() {
    let mut params = BTreeMap::new();
    params.insert("hostname".to_owned(), "prod.example.com".to_owned());

    let (app_def, err) = evaluate_script(
        &app("test-app"),
        r#"let h = app.param("hostname");"#,
        &params,
        &crate::ScriptLimits::default(),
    );
    assert!(err.is_none(), "unexpected script error: {err:?}");

    assert!(
        app_def.def.load().params.contains_key("hostname"),
        "hostname should be in declared params"
    );
    assert_eq!(
        app_def.stored.lock().get("hostname").map(String::as_str),
        Some("prod.example.com"),
        "stored param value should be accessible via app.stored"
    );
}

// spec: PRM#parameter-storage
#[test]
fn evaluate_script_absent_param_has_no_stored_value() {
    let params = BTreeMap::new();
    let (app_def, err) = evaluate_script(
        &app("test-app"),
        r#"let h = app.param("hostname");"#,
        &params,
        &crate::ScriptLimits::default(),
    );
    assert!(err.is_none(), "unexpected script error: {err:?}");

    assert!(
        app_def.def.load().params.contains_key("hostname"),
        "hostname should be recorded as declared"
    );
    assert!(
        app_def.stored.lock().get("hostname").is_none(),
        "absent param should have no stored value"
    );
}

// Regression test: when a param is declared with kind("password") (implying
// is_secret=true) and its value is stored in secret_params, `load_all_params_for_app`
// must decrypt it into app.stored so scripts can read it back.
#[test]
fn reload_after_secret_param_set_populates_stored() {
    use secrecy::SecretString;

    let db = Db::open_in_memory().expect("open");
    let cipher = crate::runtime::secrets::Cipher::for_tests();

    let script = r#"
        app.param("apikey").kind("password");
    "#;

    secret_params::upsert_secret_param(
        &db,
        &cipher,
        &app("myapp"),
        &param("apikey"),
        &SecretString::new("sekret123".to_owned().into()),
    )
    .expect("upsert secret");

    let loaded = load_all_params_for_app(&db, &cipher, &app("myapp")).expect("load");
    let (app_def, err) = evaluate_script(
        &app("myapp"),
        script,
        &loaded,
        &crate::ScriptLimits::default(),
    );
    assert!(err.is_none(), "script error: {err:?}");

    assert_eq!(
        app_def.stored.lock().get("apikey").map(String::as_str),
        Some("sekret123"),
        "secret param must be decrypted into app.stored after reload"
    );
}

// Regression test for the "install says secret param isn't set" bug.
// The OLD `load_params_for_app` only reads the plaintext `params` table,
// so reload paths that used it (script update, registry re-eval) would
// silently drop all secret values, leaving `app.stored` empty.
// All reload paths must use `load_all_params_for_app`.
#[test]
fn load_params_for_app_alone_misses_secrets() {
    use secrecy::SecretString;

    let db = Db::open_in_memory().expect("open");
    let cipher = crate::runtime::secrets::Cipher::for_tests();

    secret_params::upsert_secret_param(
        &db,
        &cipher,
        &app("myapp"),
        &param("apikey"),
        &SecretString::new("sekret".to_owned().into()),
    )
    .expect("upsert secret");

    let plaintext_only = load_params_for_app(&db, &app("myapp")).expect("load");
    assert!(
        !plaintext_only.contains_key("apikey"),
        "plaintext-only loader must not surface secrets (confirms the trap)"
    );

    let merged = load_all_params_for_app(&db, &cipher, &app("myapp")).expect("load");
    assert_eq!(
        merged.get("apikey").map(String::as_str),
        Some("sekret"),
        "merged loader must surface secrets for reload paths"
    );
}

// spec: PRM#parameter-storage
#[test]
fn registry_load_from_db_restores_params() {
    let db = Db::open_in_memory().expect("open");

    db.conn
        .execute(
            "INSERT INTO registered_apps (name, installed, uninstalling, current_generation) \
             VALUES ('myapp', 0, 0, 0)",
            [],
        )
        .expect("insert app");

    crate::runtime::generations::register_script(
        &db,
        &app("myapp"),
        r#"let h = app.param("hostname");"#,
    )
    .expect("bump register");

    upsert_param(
        &db,
        &app("myapp"),
        &param("hostname"),
        "restored.example.com",
    )
    .expect("upsert");
    // The handler would also bump generation for the param — for this test
    // (purely about load_from_db), we set the current_generation directly.
    db.conn
        .execute(
            "UPDATE registered_apps SET current_generation = 1 WHERE name = 'myapp'",
            [],
        )
        .expect("set current_generation");

    let cipher = crate::runtime::secrets::Cipher::for_tests();
    let registry = AppRegistry::load_from_db(
        &db,
        &cipher,
        Arc::new(Notify::new()),
        &crate::ScriptLimits::default(),
    )
    .expect("load registry");
    let entry = registry.get("myapp").expect("app should be registered");

    assert!(
        entry.app.def.load().params.contains_key("hostname"),
        "hostname should be in declared params after load"
    );
    assert_eq!(
        entry.app.stored.lock().get("hostname").map(String::as_str),
        Some("restored.example.com"),
        "param value should be restored into app.stored on startup"
    );
}

// -----------------------------------------------------------------------
// AppRegistry — in-memory CRUD
// -----------------------------------------------------------------------

fn trivial_script() -> &'static str {
    r#"app.deployment("web").image("docker.io/library/nginx:latest");"#
}

fn bundle_of(script: &str) -> Arc<Bundle> {
    Arc::new(Bundle::from_stored_script(script))
}

fn script_text(bundle: &Bundle) -> &str {
    bundle.script().unwrap().text()
}

fn script_at(db: &Db, name: &str, generation: u64) -> Option<String> {
    definition_at_generation(db, &app(name), generation)
        .expect("read definition")
        .map(|(b, _)| script_text(&b).to_owned())
}

// spec: APPS#registration
#[test]
fn register_adds_entry_and_makes_it_discoverable() {
    let mut reg = AppRegistry::new();
    let notify = Arc::new(Notify::new());
    reg.register(
        app("myapp"),
        bundle_of(trivial_script()),
        Source::unknown_push(),
        Arc::clone(&notify),
        &crate::ScriptLimits::default(),
    )
    .unwrap();
    assert!(reg.is_registered("myapp"));
    assert!(reg.get("myapp").is_some());
}

// spec: APPS#registration
#[test]
fn register_persists_script_verbatim_for_later_replay() {
    let mut reg = AppRegistry::new();
    let notify = Arc::new(Notify::new());
    reg.register(
        app("myapp"),
        bundle_of(trivial_script()),
        Source::unknown_push(),
        notify,
        &crate::ScriptLimits::default(),
    )
    .unwrap();
    let entry = reg.get("myapp").unwrap();
    assert_eq!(script_text(&entry.bundle), trivial_script());
    assert_eq!(entry.current_generation, 0);
}

// spec: APPS#removal
#[test]
fn deregister_removes_entry() {
    let mut reg = AppRegistry::new();
    let notify = Arc::new(Notify::new());
    reg.register(
        app("myapp"),
        bundle_of(trivial_script()),
        Source::unknown_push(),
        notify,
        &crate::ScriptLimits::default(),
    )
    .unwrap();
    assert!(reg.deregister("myapp"));
    assert!(!reg.is_registered("myapp"));
    assert!(reg.get("myapp").is_none());
}

// spec: APPS#removal
#[test]
fn deregister_unknown_returns_false() {
    let mut reg = AppRegistry::new();
    assert!(!reg.deregister("nonexistent"));
}

// spec: APPS#listing
#[test]
fn list_returns_registered_apps_sorted() {
    let mut reg = AppRegistry::new();
    let notify = Arc::new(Notify::new());
    for name in ["zeta-app", "alpha-app", "mu-app"] {
        reg.register(
            app(name),
            bundle_of(trivial_script()),
            Source::unknown_push(),
            Arc::clone(&notify),
            &crate::ScriptLimits::default(),
        )
        .unwrap();
    }
    let names = reg.names();
    assert_eq!(names, vec!["alpha-app", "mu-app", "zeta-app"]);
}

// spec: APPS#update
#[test]
fn replace_definition_installs_bundle_and_source() {
    let mut reg = AppRegistry::new();
    let notify = Arc::new(Notify::new());
    reg.register(
        app("myapp"),
        bundle_of(trivial_script()),
        Source::unknown_push(),
        notify,
        &crate::ScriptLimits::default(),
    )
    .unwrap();

    let new_script = r#"app.deployment("api").image("ghcr.io/acme/api:1.0");"#;
    let bundle = bundle_of(new_script);
    let (evaluated, err) = evaluate(
        &app("myapp"),
        &bundle,
        &BTreeMap::new(),
        &crate::runtime::seeds::AppSeed::for_tests(),
        Allocations::placeholders(),
        &crate::ScriptLimits::default(),
    );
    assert!(err.is_none());
    let source = Source::Fetched {
        reference: "ghcr.io/acme/api-def:1".into(),
        digest: "sha256:abc".into(),
    };
    assert!(reg.replace_definition(&app("myapp"), bundle, source.clone(), evaluated, None, 2));
    let entry = reg.get("myapp").unwrap();
    assert_eq!(script_text(&entry.bundle), new_script);
    assert_eq!(entry.source, source);
    assert_eq!(entry.current_generation, 2);
    assert!(entry.script_error.is_none());
}

// -----------------------------------------------------------------------
// Persistence — registered_apps round-trips
// -----------------------------------------------------------------------

// spec: APPS#persistence
#[test]
fn persist_and_load_round_trips_phase_and_generation() {
    let db = Db::open_in_memory().expect("open");
    let generation =
        generations::register_script(&db, &app("myapp"), trivial_script()).expect("bump register");

    let mut entry = make_entry("myapp", None);
    entry.bundle = bundle_of(trivial_script());
    entry.current_generation = generation;
    *entry.phase.lock() = AppPhase::Installed;
    AppRegistry::persist_app(&db, &entry).expect("persist");

    let cipher = crate::runtime::secrets::Cipher::for_tests();
    let registry = AppRegistry::load_from_db(
        &db,
        &cipher,
        Arc::new(Notify::new()),
        &crate::ScriptLimits::default(),
    )
    .expect("load registry");

    let loaded = registry.get("myapp").expect("app present after reload");
    assert_eq!(*loaded.phase.lock(), AppPhase::Installed);
    assert_eq!(loaded.current_generation, generation);
    assert_eq!(script_text(&loaded.bundle), trivial_script());
    assert_eq!(loaded.source, Source::unknown_push());
}

// spec: APPS#persistence
#[test]
fn load_from_db_skips_apps_without_a_generation() {
    let db = Db::open_in_memory().expect("open");
    db.conn
        .execute(
            "INSERT INTO registered_apps (name, installed, uninstalling, current_generation) \
             VALUES ('broken', 0, 0, 0)",
            [],
        )
        .expect("insert app");

    let cipher = crate::runtime::secrets::Cipher::for_tests();
    let registry = AppRegistry::load_from_db(
        &db,
        &cipher,
        Arc::new(Notify::new()),
        &crate::ScriptLimits::default(),
    )
    .expect("load registry");
    assert!(!registry.is_registered("broken"));
}

// spec: APPS#removal
#[test]
fn remove_app_deletes_persisted_row() {
    let db = Db::open_in_memory().expect("open");
    let generation =
        generations::register_script(&db, &app("myapp"), trivial_script()).expect("bump register");
    let mut entry = make_entry("myapp", None);
    entry.current_generation = generation;
    AppRegistry::persist_app(&db, &entry).expect("persist");

    AppRegistry::remove_app(&db, &app("myapp")).expect("remove");

    let count: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM registered_apps WHERE name = 'myapp'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(count, 0);
}

// spec: APPS#status-derivation
#[test]
fn transition_phase_updates_shared_state_and_db() {
    let db = Db::open_in_memory().expect("open");
    let entry = make_entry("myapp", None);
    AppRegistry::persist_app(&db, &entry).expect("persist");

    transition_phase(&entry.phase, AppPhase::Installed, &db, &app("myapp")).expect("persist");

    assert_eq!(*entry.phase.lock(), AppPhase::Installed);
    let (installed, uninstalling): (bool, bool) = db
        .conn
        .query_row(
            "SELECT installed, uninstalling FROM registered_apps WHERE name = 'myapp'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("row");
    assert_eq!((installed, uninstalling), (true, false));
}

// spec: ACI#uninstall
#[test]
fn a_phase_that_cannot_be_persisted_is_not_observable() {
    let db = Db::open_in_memory().expect("open");
    let entry = make_entry("myapp", None);
    AppRegistry::persist_app(&db, &entry).expect("persist");
    db.conn
        .execute_batch("DROP TABLE registered_apps;")
        .expect("break the table");

    transition_phase(&entry.phase, AppPhase::Uninstalling, &db, &app("myapp"))
        .expect_err("the write fails");

    assert_ne!(*entry.phase.lock(), AppPhase::Uninstalling);
}

// spec: APPS#generations
#[test]
fn script_retrieval_tracks_generation_bumps() {
    let db = Db::open_in_memory().expect("open");
    db.conn
        .execute(
            "INSERT INTO registered_apps (name, installed, uninstalling, current_generation) \
             VALUES ('myapp', 0, 0, 0)",
            [],
        )
        .expect("insert app");
    let old_script = r#"app.deployment("web").image("docker.io/library/nginx:1.25");"#;
    let new_script = r#"app.deployment("web").image("docker.io/library/nginx:1.26");"#;

    let first = generations::register_script(&db, &app("myapp"), old_script).expect("bump 1");
    let second = generations::update_script(&db, &app("myapp"), new_script).expect("bump 2");
    assert!(second > first, "generations are monotonic");

    assert_eq!(script_at(&db, "myapp", first).as_deref(), Some(old_script));
    assert_eq!(script_at(&db, "myapp", second).as_deref(), Some(new_script));
}

// spec: APPS#generations
#[test]
fn script_retrieval_returns_none_for_unknown_app() {
    let db = Db::open_in_memory().expect("open");
    assert!(script_at(&db, "ghost", 1).is_none());
}

// spec: GEN#reconstruction
#[test]
fn script_at_param_change_generation_resolves_to_most_recent_script() {
    // Param-set bumps do not change the script, so the script "at" such a
    // generation is the most recent Register/ScriptUpdate at or before it.
    let db = Db::open_in_memory().expect("open");
    let cipher = crate::runtime::secrets::Cipher::for_tests();
    generations::register_script(&db, &app("myapp"), trivial_script()).expect("bump");
    let site = param("site");
    generations::bump_param_change(
        &db,
        &app("myapp"),
        &[generations::ParamChange {
            name: &site,
            previous: None,
            new_value: Some("prod"),
            is_secret: false,
            previous_is_secret: false,
        }],
        &cipher,
    )
    .expect("param bump");
    assert_eq!(
        script_at(&db, "myapp", 2).as_deref(),
        Some(trivial_script())
    );
}

// spec: APPS#definition-retrieval
#[test]
fn script_at_nonexistent_generation_is_none() {
    let db = Db::open_in_memory().expect("open");
    generations::register_script(&db, &app("myapp"), trivial_script()).expect("bump");
    assert_eq!(script_at(&db, "myapp", 5), None);
}

// spec: APPS#update
// A script that throws part-way leaves a partially-populated App behind.
// Publishing it would tell every downstream diff — volume hold, scaling
// bounds, forwards, schedules — that the resources declared after the throw
// were deleted from the app.
#[test]
fn failed_reload_keeps_the_previous_definition() {
    let mut reg = AppRegistry::new();
    let notify = Arc::new(Notify::new());
    // Declares the deployment, then throws before reaching the volume when
    // `mode` is `broken`: the partial evaluation looks exactly like "the
    // operator removed the volume".
    let script = r#"
        app.deployment("api").image("ghcr.io/acme/api:1.0");
        let mode = app.param("mode");
        if mode.is_set() && mode.value() == "broken" { throw "boom"; }
        app.volume("data");
    "#;
    reg.register(
        app("myapp"),
        bundle_of(script),
        Source::unknown_push(),
        notify,
        &crate::ScriptLimits::default(),
    )
    .unwrap();

    let Reevaluated::Done(outcome) = reg.reevaluate(
        &app("myapp"),
        &BTreeMap::from([("mode".to_owned(), "broken".to_owned())]),
        Allocations::placeholders(),
        &Declarations::new(),
        &crate::ScriptLimits::default(),
    ) else {
        panic!("a definition that proposes no Postgres names is not held back for recording");
    };

    assert!(
        matches!(outcome, ReloadOutcome::KeptPrevious(_)),
        "a throwing script must not be reported as applied"
    );
    let entry = reg.get("myapp").unwrap();
    let def = entry.app.def.load();
    assert!(
        def.resources
            .keys()
            .any(|id| id.kind == crate::defs::resource::ResourceKind::Volume
                && id.name.as_str() == "data"),
        "the previous definition's volume must still be present"
    );
    assert!(entry.script_error.is_some());
}

// spec: AUTO#clamping
#[test]
fn a_reload_that_moves_a_deployments_bounds_clamps_its_stored_scale() {
    let script = r#"
        let top = app.param("top");
        let high = if top.is_set() { parse_int(top.value()) } else { 10 };
        app.deployment("web").image("docker.io/library/nginx:1.29").scale(1..=high);
    "#;
    let registry = RwLock::new(AppRegistry::new());
    registry
        .write()
        .register(
            app("myapp"),
            bundle_of(script),
            Source::unknown_push(),
            Arc::new(Notify::new()),
            &crate::ScriptLimits::default(),
        )
        .unwrap();
    let db = crate::runtime::db::DbHandle::from_db(Db::open_in_memory().expect("open"));
    db.call(|db| scaling::save_scaling_decision(db, &app("myapp"), "web", 8))
        .unwrap();
    let cipher = Arc::new(crate::runtime::secrets::Cipher::for_tests());

    let outcome = reload(
        &registry,
        &db,
        &cipher,
        &app("myapp"),
        &BTreeMap::from([("top".to_owned(), "4".to_owned())]),
        &crate::ScriptLimits::default(),
    );

    assert!(outcome.is_applied());
    let stored = db
        .call(|db| scaling::load_scaling_decision(db, &app("myapp"), "web"))
        .unwrap();
    assert_eq!(stored, Some(4), "lowered to the new upper bound");
}

// spec: LIM#breakers
// spec: FLT#app-faults
#[test]
fn a_definition_that_runs_away_trips_its_breaker_until_its_inputs_change() {
    let script = r#"
        let spin = app.param("spin");
        if spin.is_set() && spin.value() == "yes" { loop {} }
        app.deployment("api").image("ghcr.io/acme/api:1.0");
    "#;
    let limits = crate::ScriptLimits {
        max_operations: 0,
        max_evaluation_time: 1,
        ..crate::ScriptLimits::default()
    };
    let registry = RwLock::new(AppRegistry::new());
    registry
        .write()
        .register(
            app("myapp"),
            bundle_of(script),
            Source::unknown_push(),
            Arc::new(Notify::new()),
            &limits,
        )
        .unwrap();
    let db = crate::runtime::db::DbHandle::from_db(Db::open_in_memory().expect("open"));
    let cipher = Arc::new(crate::runtime::secrets::Cipher::for_tests());
    let spinning = BTreeMap::from([("spin".to_owned(), "yes".to_owned())]);
    let kinds = || {
        db.call(|db| crate::runtime::faults::list_active_faults(db, Some(&app("myapp"))))
            .unwrap()
            .into_iter()
            .map(|f| f.kind)
            .collect::<Vec<_>>()
    };

    let outcome = reload(&registry, &db, &cipher, &app("myapp"), &spinning, &limits);
    assert!(
        matches!(
            outcome,
            ReloadOutcome::KeptPrevious(ScriptError::Runaway(_))
        ),
        "{outcome:?}"
    );
    assert_eq!(kinds(), vec!["evaluation_runaway".to_owned()]);

    // The same definition and inputs are not evaluated again.
    let started = cpu_time::ThreadTime::now();
    let outcome = reload(&registry, &db, &cipher, &app("myapp"), &spinning, &limits);
    assert!(matches!(
        outcome,
        ReloadOutcome::KeptPrevious(ScriptError::Runaway(_))
    ));
    assert!(started.elapsed() < std::time::Duration::from_millis(500));

    // Other inputs evaluate as usual, and finishing in time resets it.
    let outcome = reload(
        &registry,
        &db,
        &cipher,
        &app("myapp"),
        &BTreeMap::new(),
        &limits,
    );
    assert!(outcome.is_applied(), "{outcome:?}");
    assert!(kinds().is_empty(), "{:?}", kinds());
}

// spec: APPS#update
#[test]
fn reload_of_unknown_app_is_noop() {
    let mut reg = AppRegistry::new();
    // No panic, no registration — and not reported as applied, since a caller
    // gating destructive work on `is_applied` must not be told the registry
    // holds a definition it never stored.
    let Reevaluated::Done(outcome) = reg.reevaluate(
        &app("ghost"),
        &BTreeMap::new(),
        Allocations::placeholders(),
        &Declarations::new(),
        &crate::ScriptLimits::default(),
    ) else {
        panic!("an unregistered app has nothing to record");
    };
    assert!(matches!(outcome, ReloadOutcome::NotRegistered));
    assert!(!outcome.is_applied());
    assert!(!reg.is_registered("ghost"));
}

// spec: APPS#persistence
// A definition stored under one Seedling that no longer evaluates under the
// next is still loaded, and is faulted rather than silently dropped.
#[test]
fn a_stored_definition_that_no_longer_evaluates_is_faulted_on_reload() {
    let db = Db::open_in_memory().expect("open");
    let generation = generations::register_script(&db, &app("myapp"), "throw \"no longer valid\";")
        .expect("bump register");
    let mut entry = make_entry("myapp", None);
    entry.current_generation = generation;
    AppRegistry::persist_app(&db, &entry).expect("persist");

    let cipher = crate::runtime::secrets::Cipher::for_tests();
    let registry = AppRegistry::load_from_db(
        &db,
        &cipher,
        Arc::new(Notify::new()),
        &crate::ScriptLimits::default(),
    )
    .expect("load registry");
    let loaded = registry.get("myapp").expect("still registered");
    assert!(loaded.script_error.is_some());
    sync_script_error_fault(
        &db,
        &loaded.name,
        loaded.script_error.as_ref().map(|(e, _)| e),
        &AppPhase::NotInstalled,
    );
    let faults = crate::runtime::faults::list_active_faults(&db, Some(&app("myapp"))).unwrap();
    assert!(
        faults.iter().any(|f| f.kind == "script_error"),
        "{faults:?}"
    );
}

// spec: APPS#persistence
// spec: PRM#validation
#[test]
fn reload_runs_no_validators() {
    let db = Db::open_in_memory().expect("open");
    let script = r#"app.param("mode").validate(|v, all| { throw "always rejects"; });"#;
    let generation =
        generations::register_script(&db, &app("myapp"), script).expect("bump register");
    upsert_param(&db, &app("myapp"), &param("mode"), "stored").expect("store a value");
    let mut entry = make_entry("myapp", None);
    entry.current_generation = generation;
    AppRegistry::persist_app(&db, &entry).expect("persist");

    let cipher = crate::runtime::secrets::Cipher::for_tests();
    let registry = AppRegistry::load_from_db(
        &db,
        &cipher,
        Arc::new(Notify::new()),
        &crate::ScriptLimits::default(),
    )
    .expect("load registry");
    let loaded = registry.get("myapp").expect("registered");
    assert!(loaded.script_error.is_none(), "{:?}", loaded.script_error);
}

// spec: ING#claims-across-apps
#[test]
fn installs_are_ordered_as_they_complete_and_the_order_survives_a_reload() {
    let db = Db::open_in_memory().expect("open");
    for name in ["alpha", "bravo"] {
        let generation =
            generations::register_script(&db, &app(name), trivial_script()).expect("register");
        let mut entry = make_entry(name, None);
        entry.current_generation = generation;
        AppRegistry::persist_app(&db, &entry).expect("persist");
    }

    let bravo = AppRegistry::record_install_completed(&db, &app("bravo")).unwrap();
    let alpha = AppRegistry::record_install_completed(&db, &app("alpha")).unwrap();
    assert!(bravo < alpha, "bravo completed first");

    let reloaded = AppRegistry::load_from_db(
        &db,
        &crate::runtime::secrets::Cipher::for_tests(),
        Arc::new(Notify::new()),
        &crate::ScriptLimits::default(),
    )
    .unwrap();
    assert_eq!(reloaded.get("bravo").unwrap().install_seq, Some(bravo));
    assert_eq!(reloaded.get("alpha").unwrap().install_seq, Some(alpha));
}

// spec: PARAM#values
#[test]
fn a_param_table_that_cannot_be_read_fails_the_load_rather_than_reading_as_unset() {
    let db = Db::open_in_memory().expect("open");
    let cipher = crate::runtime::secrets::Cipher::for_tests();
    upsert_param(&db, &app("myapp"), &param("greeting"), "hello").expect("upsert");

    db.conn
        .execute_batch("DROP TABLE secret_params;")
        .expect("drop");
    assert!(
        load_all_params_for_app(&db, &cipher, &app("myapp")).is_err(),
        "the plaintext half must not stand in for both"
    );
}

fn evaluated(script: &str) -> App {
    let (app, err) = evaluate_script(
        &app("myapp"),
        script,
        &BTreeMap::new(),
        &crate::ScriptLimits::default(),
    );
    assert!(err.is_none(), "{err:?}");
    app
}

// spec: SEC#migration
#[test]
fn a_param_moves_between_storages_as_its_secret_flag_changes() {
    let db = Db::open_in_memory().expect("open");
    let cipher = crate::runtime::secrets::Cipher::for_tests();
    let name = app("myapp");
    upsert_param(&db, &name, &param("token"), "the-value").expect("upsert");

    let secret = evaluated(r#"app.param("token").secret(true);"#);
    migrate_param_storage(&db, &cipher, &name, &secret, true);
    assert!(load_params_for_app(&db, &name).unwrap().is_empty());
    assert!(secret_params::is_stored_secret(&db, &name, &param("token")).unwrap());

    let plain = evaluated(r#"app.param("token").secret(false);"#);
    migrate_param_storage(&db, &cipher, &name, &plain, true);
    assert_eq!(
        load_params_for_app(&db, &name)
            .unwrap()
            .get("token")
            .map(String::as_str),
        Some("the-value")
    );
    assert!(!secret_params::is_stored_secret(&db, &name, &param("token")).unwrap());
}

// spec: SEC#migration
#[test]
fn a_definition_that_threw_part_way_moves_no_value_out_of_secret_storage() {
    let db = Db::open_in_memory().expect("open");
    let cipher = crate::runtime::secrets::Cipher::for_tests();
    let name = app("myapp");
    secret_params::upsert_secret_param(
        &db,
        &cipher,
        &name,
        &param("token"),
        &secrecy::SecretString::new("the-value".to_owned().into()),
    )
    .expect("upsert");

    let declared_only = evaluated(r#"app.param("token");"#);
    migrate_param_storage(&db, &cipher, &name, &declared_only, false);
    assert!(secret_params::is_stored_secret(&db, &name, &param("token")).unwrap());
}

fn script_error_at(files: &[(&str, &str)]) -> ScriptError {
    let bundle = Bundle::from_files(
        files
            .iter()
            .map(|(p, c)| ((*p).to_owned(), c.as_bytes().to_vec())),
    )
    .unwrap();
    let (_, err) = evaluate(
        &app("positions"),
        &Arc::new(bundle),
        &BTreeMap::new(),
        &crate::runtime::seeds::AppSeed::for_tests(),
        Allocations::placeholders(),
        &crate::ScriptLimits::default(),
    );
    err.expect("the script throws")
}

// spec: CLI#check-results
#[test]
fn a_script_error_lies_at_its_own_file_and_line() {
    let err = script_error_at(&[
        (
            "seedling.toml",
            "script = [\"first.rhai\", \"second.rhai\"]\n",
        ),
        ("first.rhai", "let a = 1;\nlet b = 2;\n"),
        ("second.rhai", "let c = 3;\nthrow \"broken\";\n"),
    ]);
    assert_eq!(err.at(), Some(&("second.rhai".to_owned(), 2)), "{err}");
}

// spec: CLI#check-results
#[test]
fn a_script_error_in_a_function_lies_where_it_was_raised() {
    let err = script_error_at(&[(
        "app.seed.rhai",
        "fn fail() {\n    throw \"broken\";\n}\n\nfail();\n",
    )]);
    assert_eq!(err.at(), Some(&("app.seed.rhai".to_owned(), 2)), "{err}");
}

// spec: CLI#check-results
#[test]
fn an_error_with_no_position_in_a_function_is_not_placed_at_its_call() {
    let bundle = seedling_bundle::Bundle::from_files([(
        "app.seed.rhai".to_owned(),
        b"fn fail() {}\nfail();\n".to_vec(),
    )])
    .unwrap();
    let cause = rhai::EvalAltResult::ErrorRuntime("broken".into(), rhai::Position::NONE);
    let e = rhai::EvalAltResult::ErrorInFunctionCall(
        "fail".into(),
        String::new(),
        cause.into(),
        rhai::Position::new(2, 1),
    );
    let err = ScriptError::raised(bundle.script().unwrap(), &e);
    assert_eq!(err.at(), None, "{err}");
}

// spec: CLI#check-results
#[test]
fn a_syntax_error_lies_at_its_line() {
    let err = script_error_at(&[("app.seed.rhai", "let a = 1;\nlet = ;\n")]);
    assert_eq!(err.at(), Some(&("app.seed.rhai".to_owned(), 2)), "{err}");
}

// spec: PGDA#declarations
#[test]
fn an_evaluation_whose_declarations_differ_from_those_recorded_is_handed_back() {
    let mut reg = AppRegistry::new();
    reg.register(
        app("myapp"),
        bundle_of(r#"app.postgres("main");"#),
        Source::unknown_push(),
        Arc::new(Notify::new()),
        &crate::ScriptLimits::default(),
    )
    .unwrap();

    let evaluated = reg.reevaluate(
        &app("myapp"),
        &BTreeMap::new(),
        Allocations::placeholders(),
        &Declarations::new(),
        &crate::ScriptLimits::default(),
    );

    assert!(
        matches!(evaluated, Reevaluated::Unrecorded(_)),
        "declarations nothing recorded are held back for recording"
    );
}

// spec: PGDA#declarations
#[test]
fn an_evaluation_declaring_what_is_recorded_is_published_at_once() {
    let mut reg = AppRegistry::new();
    reg.register(
        app("myapp"),
        bundle_of(r#"app.postgres("main");"#),
        Source::unknown_push(),
        Arc::new(Notify::new()),
        &crate::ScriptLimits::default(),
    )
    .unwrap();
    let Reevaluated::Unrecorded(first) = reg.reevaluate(
        &app("myapp"),
        &BTreeMap::new(),
        Allocations::placeholders(),
        &Declarations::new(),
        &crate::ScriptLimits::default(),
    ) else {
        panic!("declarations nothing recorded are held back for recording");
    };
    let recording = Recording::of(&first.app, true);
    let allocations = Allocations {
        postgres: crate::runtime::postgres::names::Names::new(
            "myapp",
            recording.postgres.proposals.clone(),
            Default::default(),
            Default::default(),
        ),
        ports: Default::default(),
    };

    let evaluated = reg.reevaluate(
        &app("myapp"),
        &BTreeMap::new(),
        allocations,
        &recording.postgres.declarations.expect("it declares"),
        &crate::ScriptLimits::default(),
    );

    assert!(matches!(
        evaluated,
        Reevaluated::Done(ReloadOutcome::Applied)
    ));
}

// spec: SVC#assigned-ports
#[test]
fn a_port_taken_before_it_is_recorded_is_given_up_for_another() {
    let db = Db::open_in_memory().expect("open");
    let cipher = crate::runtime::secrets::Cipher::for_tests();
    let myapp = app("myapp");
    let bundle = bundle_of(r#"app.service("web").http();"#);
    stored(&db, &myapp, &bundle);
    let mut reg = AppRegistry::new();
    reg.register(
        myapp.clone(),
        bundle,
        Source::unknown_push(),
        Arc::new(Notify::new()),
        &crate::ScriptLimits::default(),
    )
    .unwrap();
    let evaluate = |reg: &mut AppRegistry| {
        let Reevaluated::Unrecorded(evaluated) = reg.reevaluate(
            &myapp,
            &BTreeMap::new(),
            Allocations::recorded(&db, &cipher, &myapp).unwrap(),
            &Declarations::new(),
            &crate::ScriptLimits::default(),
        ) else {
            panic!("a proposed port is held back for recording");
        };
        let recording = Recording::of(&evaluated.app, true);
        let port = recording.ports.proposals()["web"];
        (port, recording, *evaluated)
    };

    let (first, recording, _) = evaluate(&mut reg);
    // Another evaluation of the app, by a definition with one more service,
    // gets there first.
    db.conn
        .execute(
            "INSERT INTO service_ports (app, service, port) VALUES (?1, 'rival', ?2)",
            rusqlite::params![myapp, first],
        )
        .unwrap();
    assert!(matches!(
        recording.record_all(&db, &cipher, &myapp),
        Err(RecordError::Taken { .. })
    ));

    let (second, recording, evaluated) = evaluate(&mut reg);
    assert_ne!(second, first);
    recording.record_all(&db, &cipher, &myapp).unwrap();
    assert!(matches!(
        reg.adopt_recorded(&myapp, evaluated),
        ReloadOutcome::Applied
    ));
    assert_eq!(
        crate::runtime::service_ports::recorded(&db, &myapp).unwrap(),
        BTreeMap::from([("rival".to_owned(), first), ("web".to_owned(), second)])
    );
}

/// Load the registry from `db`, as the daemon does when it starts.
fn restarted(db: &Db) -> AppRegistry {
    AppRegistry::load_from_db(
        db,
        &crate::runtime::secrets::Cipher::for_tests(),
        Arc::new(Notify::new()),
        &crate::ScriptLimits::default(),
    )
    .expect("load registry")
}

/// Register `name` in `db` with `bundle` at its first generation.
fn stored(db: &Db, name: &AppName, bundle: &Bundle) {
    db.conn
        .execute(
            "INSERT INTO registered_apps (name, installed, uninstalling, current_generation) \
             VALUES (?1, 1, 0, 0)",
            [name],
        )
        .expect("insert app");
    let generation =
        generations::bump_register(db, name, bundle, &Source::built_in()).expect("register");
    db.conn
        .execute(
            "UPDATE registered_apps SET current_generation = ?2 WHERE name = ?1",
            rusqlite::params![name, generation as i64],
        )
        .expect("set current_generation");
}

fn service_ports_of(registry: &AppRegistry, name: &AppName) -> BTreeMap<String, u16> {
    registry
        .get(name.as_str())
        .expect("registered")
        .app
        .def
        .load()
        .resources
        .values()
        .filter_map(|r| match r {
            crate::defs::resource::Resource::Service(s) => {
                Some((s.name.as_str().to_owned(), s.port.get()))
            }
            _ => None,
        })
        .collect()
}

// spec: SVC#assigned-ports
#[test]
fn a_restart_keeps_the_ports_assigned_and_records_those_that_were_not() {
    let db = Db::open_in_memory().expect("open");
    let name = app("myapp");
    stored(
        &db,
        &name,
        &bundle_of(r#"app.service("web"); app.service("api");"#),
    );
    service_ports::record(&db, &name, &BTreeMap::from([("web".to_owned(), 50000)])).unwrap();

    let first = service_ports_of(&restarted(&db), &name);
    assert_eq!(first["web"], 50000);
    assert_eq!(service_ports::recorded(&db, &name).unwrap(), first);
    assert_eq!(service_ports_of(&restarted(&db), &name), first);
}

// spec: RCN#applying-absolute-state, APPS#persistence
#[test]
fn an_app_whose_assigned_ports_cannot_be_read_is_loaded_as_not_evaluated() {
    let db = Db::open_in_memory().expect("open");
    let name = app("myapp");
    stored(&db, &name, &bundle_of(r#"app.service("web");"#));
    db.conn
        .execute(
            "INSERT INTO service_ports (app, service, port) VALUES (?1, 'web', 'garbled')",
            [&name],
        )
        .expect("insert unreadable port");

    let registry = restarted(&db);

    let entry = registry.get("myapp").expect("registered");
    let (error, _) = entry.script_error.as_ref().expect("evaluation failed");
    assert!(error.to_string().contains("ports"), "{error}");
    assert!(
        entry.provisional,
        "what it declares is unknown, not nothing"
    );
    assert_eq!(*entry.phase.lock(), AppPhase::Installed);
    assert_eq!(entry.current_generation, 1);
}

// spec: RCN#applying-absolute-state, APPS#persistence
#[test]
fn an_app_with_a_record_that_cannot_be_read_is_loaded_as_not_evaluated() {
    let cases = [
        (
            "definition",
            "UPDATE generations SET provenance = 'garbled'",
        ),
        ("bundle", "UPDATE definition_bundles SET contents = x'00'"),
        (
            "parameters",
            "INSERT INTO params (app_name, param_name, value) VALUES ('myapp', 'p', x'ff')",
        ),
        (
            "seed",
            "INSERT INTO app_seeds (app_name, ciphertext) VALUES ('myapp', 'garbled')",
        ),
    ];
    for (what, garble) in cases {
        let db = Db::open_in_memory().expect("open");
        let name = app("myapp");
        stored(&db, &name, &bundle_of(r#"app.service("web");"#));
        db.conn.execute(garble, []).expect("garble a record");

        let registry = restarted(&db);

        let entry = registry.get("myapp").expect(what);
        let (error, _) = entry.script_error.as_ref().expect(what);
        assert!(error.to_string().contains(what), "{what}: {error}");
        assert!(entry.provisional, "{what}");
        assert_eq!(*entry.phase.lock(), AppPhase::Installed, "{what}");
        assert_eq!(entry.current_generation, 1, "{what}");
        assert!(service_ports::recorded(&db, &name).unwrap().is_empty());
    }
}

// spec: RCN#applying-absolute-state
#[test]
fn an_app_whose_definition_could_not_be_loaded_stays_unevaluated_on_reload() {
    let db = Db::open_in_memory().expect("open");
    let name = app("myapp");
    stored(&db, &name, &bundle_of(trivial_script()));
    db.conn
        .execute("DELETE FROM definition_bundles", [])
        .expect("lose the bundle");
    let registry = RwLock::new(restarted(&db));
    let db = crate::runtime::db::DbHandle::from_db(db);

    let outcome = reload(
        &registry,
        &db,
        &Arc::new(crate::runtime::secrets::Cipher::for_tests()),
        &name,
        &BTreeMap::new(),
        &crate::ScriptLimits::default(),
    );

    // spec: APPS#unreadable-records
    // The error is what could not be read, not what evaluating the stand-in
    // for the definition would report of the stand-in.
    let ReloadOutcome::KeptPrevious(why) = &outcome else {
        panic!("{outcome:?}");
    };
    assert!(
        why.to_string().contains("definition could not be read"),
        "{why}"
    );
    let registry = registry.read();
    let entry = registry.get("myapp").unwrap();
    assert!(entry.provisional);
    assert!(entry.declarations_unknown().is_some());
    assert_eq!(
        entry.script_error.as_ref().map(|(e, _)| e.to_string()),
        Some(why.to_string())
    );
}

// spec: PGCL#clusters
#[test]
fn a_cluster_whose_definition_cannot_be_read_is_not_given_a_new_one() {
    let db = Db::open_in_memory().expect("open");
    let record = ClusterRecord::for_tests("main");
    let name = record.key();
    crate::runtime::postgres::clusters::insert(&db, &record).unwrap();
    stored(&db, &name, &bundle_of(trivial_script()));
    db.conn
        .execute("UPDATE definition_bundles SET contents = x'00'", [])
        .expect("garble the bundle");

    let registry = restarted(&db);

    let entry = registry.get(name.as_str()).expect("registered");
    assert!(entry.script_error.is_some());
    assert_eq!(entry.current_generation, 1);
}

// spec: PGCL#clusters
#[test]
fn a_cluster_whose_stored_definition_no_longer_evaluates_is_given_a_new_one() {
    let db = Db::open_in_memory().expect("open");
    let record = ClusterRecord::for_tests("main");
    let name = record.key();
    crate::runtime::postgres::clusters::insert(&db, &record).unwrap();
    // The form an earlier release wrote.
    stored(
        &db,
        &name,
        &bundle_of(r#"let postgres = app.service("postgres"); postgres.port(5432);"#),
    );

    for _ in 0..2 {
        let registry = restarted(&db);
        let entry = registry.get(name.as_str()).expect("registered");
        assert!(entry.script_error.is_none(), "{:?}", entry.script_error);
        assert_eq!(entry.current_generation, 2, "rebuilt once, not each start");
        assert_eq!(
            entry.bundle.hash(),
            crate::runtime::postgres::definition::bundle(&record).hash()
        );
        assert!(!entry.app.def.load().resources.is_empty());
    }
}

// spec: RCN#applying-absolute-state
#[test]
fn an_operators_definition_that_no_longer_evaluates_is_left_as_it_is() {
    let db = Db::open_in_memory().expect("open");
    let name = app("myapp");
    stored(&db, &name, &bundle_of(r#"app.service("web").port(80);"#));
    let registry = restarted(&db);
    let entry = registry.get("myapp").expect("registered");
    assert!(entry.script_error.is_some());
    assert_eq!(entry.current_generation, 1);
}

// spec: PGCL#clusters
#[test]
fn a_cluster_whose_rebuilt_definition_cannot_be_recorded_keeps_the_one_it_loaded() {
    let db = Db::open_in_memory().expect("open");
    let record = ClusterRecord::for_tests("main");
    let name = record.key();
    crate::runtime::postgres::clusters::insert(&db, &record).unwrap();
    // The form an earlier release wrote, which this one rebuilds.
    let old = bundle_of(r#"let postgres = app.service("postgres"); postgres.port(5432);"#);
    stored(&db, &name, &old);
    db.conn
        .execute(
            "CREATE TRIGGER no_new_generations BEFORE INSERT ON generations \
             BEGIN SELECT RAISE(ABORT, 'the generation cannot be recorded'); END",
            [],
        )
        .expect("refuse new generations");

    let registry = restarted(&db);

    let entry = registry
        .get(name.as_str())
        .expect("the daemon starts, with the cluster registered");
    assert_eq!(entry.current_generation, 1, "no generation was recorded");
    assert_eq!(entry.bundle.hash(), old.hash());
    assert!(entry.script_error.is_some());
}

// spec: APPS#unreadable-records
#[test]
fn an_app_whose_allocations_cannot_be_recorded_at_load_declares_nothing_known() {
    let db = Db::open_in_memory().expect("open");
    let name = app("myapp");
    stored(&db, &name, &bundle_of(r#"app.service("web");"#));
    db.conn
        .execute_batch(
            "CREATE TRIGGER refuse_ports BEFORE INSERT ON service_ports \
             BEGIN SELECT RAISE(ABORT, 'no room'); END",
        )
        .expect("refuse the recording");

    let registry = restarted(&db);

    let entry = registry.get("myapp").expect("registered");
    let why = entry
        .declarations_unknown()
        .expect("what it declares is unknown, not nothing");
    assert!(why.to_string().contains("recorded"), "{why}");
    assert!(entry.definition_unread().is_none());
}
