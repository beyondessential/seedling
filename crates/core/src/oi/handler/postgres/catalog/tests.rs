use std::{collections::BTreeMap, sync::Arc, time::Duration};

use seedling_protocol::events::OiEvent;
use serde_json::{Value, json};

use crate::{
    defs::resource::Resource,
    oi::test_support::TestOi,
    runtime::{
        faults,
        postgres::catalog::{self, Entry, Key},
        restart_gens,
    },
    system::{stub::StubContainerRuntime, types::ExecOutput},
};

const PG18_1: &str = "ghcr.io/cloudnative-pg/postgresql:18.1-minimal-trixie";
const PG18_7: &str = "ghcr.io/cloudnative-pg/postgresql:18.7-202612070809-minimal-trixie";
const PG19_0: &str = "ghcr.io/cloudnative-pg/postgresql:19.0-202612070809-minimal-trixie";
const POSTGIS: &str = "ghcr.io/cloudnative-pg/postgis-extension:3.7.0-18-trixie";
const KEY: &str = "_postgres/main";

fn with_containers() -> (TestOi, Arc<StubContainerRuntime>) {
    let dir = tempfile::tempdir().unwrap();
    let containers = Arc::new(StubContainerRuntime::new(dir.keep().join("vols")));
    (
        TestOi::with_container_runtime(containers.clone()),
        containers,
    )
}

fn probe(version: &str) -> ExecOutput {
    ExecOutput::ok(format!("postgres (PostgreSQL) {version}\n26\n26\n"))
}

fn base(major: u32, image: &str) -> Entry {
    Entry {
        key: Key::base(major),
        image: image.to_owned(),
        library_dirs: Vec::new(),
        env: BTreeMap::new(),
    }
}

/// Store a fetched catalog with 18.7 and 19.0, and postgis for 18.
fn fetched(oi: &TestOi) {
    let entries = vec![
        base(18, PG18_7),
        base(19, PG19_0),
        Entry {
            key: Key::extension(18, "postgis"),
            image: POSTGIS.to_owned(),
            library_dirs: vec!["system".to_owned()],
            env: BTreeMap::from([(
                "GDAL_DATA".to_owned(),
                "${image_root}/share/gdal".to_owned(),
            )]),
        },
    ];
    oi.state
        .db
        .call(move |db| catalog::replace_fetched(db, &entries, "2026-12-14T00:00:00Z"))
        .unwrap();
}

fn entries(oi: &TestOi) -> Vec<Value> {
    oi.call("/postgres/catalog/list", json!({})).unwrap()["entries"]
        .as_array()
        .unwrap()
        .clone()
}

fn entry<'a>(entries: &'a [Value], kind: &str, major: u32, name: Option<&str>) -> &'a Value {
    entries
        .iter()
        .find(|e| e["kind"] == kind && e["major"] == major && e["name"] == json!(name))
        .unwrap_or_else(|| panic!("no {kind} entry for {major} {name:?} in {entries:?}"))
}

fn cluster(oi: &TestOi) -> Value {
    oi.call("/postgres/clusters/list", json!({})).unwrap()[0].clone()
}

fn events_of(events: &mut tokio::sync::broadcast::Receiver<OiEvent>, kind: &str) -> Vec<Value> {
    std::iter::from_fn(|| events.try_recv().ok())
        .map(|e| serde_json::to_value(e).unwrap())
        .filter(|e| e["type"] == kind)
        .collect()
}

fn deployment_image(oi: &TestOi) -> Option<String> {
    let reg = oi.state.registry.read();
    let def = reg.get(KEY).unwrap().app.def.load();
    def.resources.values().find_map(|r| match r {
        Resource::Deployment(d) => d.def.lock().pod.lock().container.lock().image.clone(),
        _ => None,
    })
}

// spec: PGM#host-catalog
#[test]
fn before_any_fetch_the_catalog_is_empty_and_unfetched() {
    let oi = TestOi::new();
    let listed = oi.call("/postgres/catalog/list", json!({})).unwrap();
    assert_eq!(listed, json!({ "fetched_at": null, "entries": [] }));
}

// spec: PGM#host-catalog
// spec: PGCL#fetching-the-catalog
#[test]
fn an_added_entry_is_listed_as_the_operators_and_announced() {
    let oi = TestOi::new();
    let mut events = oi.state.event_tx.subscribe();
    oi.call(
        "/postgres/catalog/add",
        json!({ "kind": "base", "major": 18, "image": PG18_7 }),
    )
    .unwrap();
    oi.call(
        "/postgres/catalog/add",
        json!({
            "kind": "extension", "major": 18, "name": "postgis", "image": POSTGIS,
            "library_dirs": ["system"], "env": { "PROJ_DATA": "${image_root}/share/proj" },
        }),
    )
    .unwrap();

    let listed = entries(&oi);
    assert_eq!(
        entry(&listed, "base", 18, None),
        &json!({
            "kind": "base", "major": 18, "name": null, "image": PG18_7,
            "library_dirs": [], "env": {}, "source": "operator", "replaces": null,
        })
    );
    let postgis = entry(&listed, "extension", 18, Some("postgis"));
    assert_eq!(postgis["library_dirs"], json!(["system"]));
    assert_eq!(
        postgis["env"],
        json!({ "PROJ_DATA": "${image_root}/share/proj" })
    );

    let changed = events_of(&mut events, "PostgresCatalogChanged");
    assert_eq!(changed.len(), 2);
    assert_eq!(changed[0]["image"], PG18_7);
    assert!(changed[0].get("name").is_none());
    assert!(changed[0].get("library_dirs").is_none());
    assert_eq!(changed[1]["name"], "postgis");
    assert_eq!(changed[1]["library_dirs"], json!(["system"]));
}

// spec: PGCL#extensions
// spec: PGM#host-catalog
#[test]
fn an_extension_given_neither_takes_the_fetched_entrys_library_dirs_and_env() {
    let oi = TestOi::new();
    fetched(&oi);
    let mine = "ghcr.io/example/postgis:3.7.1-18-trixie";
    oi.call(
        "/postgres/catalog/add",
        json!({ "kind": "extension", "major": 18, "name": "postgis", "image": mine }),
    )
    .unwrap();
    let listed = entries(&oi);
    let postgis = entry(&listed, "extension", 18, Some("postgis"));
    assert_eq!(postgis["image"], mine);
    assert_eq!(postgis["source"], "operator");
    assert_eq!(postgis["replaces"], POSTGIS);
    assert_eq!(postgis["library_dirs"], json!(["system"]));
    assert_eq!(
        postgis["env"],
        json!({ "GDAL_DATA": "${image_root}/share/gdal" })
    );

    // Given one of them, the entry holds what it was given.
    oi.call(
        "/postgres/catalog/add",
        json!({ "kind": "extension", "major": 18, "name": "postgis", "image": mine, "env": {} }),
    )
    .unwrap();
    let listed = entries(&oi);
    let postgis = entry(&listed, "extension", 18, Some("postgis"));
    assert_eq!(postgis["library_dirs"], json!([]));
    assert_eq!(postgis["env"], json!({}));
}

// spec: PGM#host-catalog
// spec: PGM#requests
#[test]
fn entries_breaking_the_rules_are_refused_and_change_nothing() {
    let oi = TestOi::new();
    let mut events = oi.state.event_tx.subscribe();
    let cases = [
        (
            json!({ "kind": "base", "major": 18, "image": PG18_7, "env": {} }),
            "requirements_invalid",
        ),
        (
            json!({ "kind": "base", "major": 18, "name": "x", "image": PG18_7 }),
            "requirements_invalid",
        ),
        (
            json!({ "kind": "extension", "major": 18, "image": POSTGIS }),
            "requirements_invalid",
        ),
        (
            json!({ "kind": "extension", "major": 18, "name": "PostGIS", "image": POSTGIS }),
            "requirements_invalid",
        ),
        (
            json!({ "kind": "extension", "major": 18, "name": "postgis", "image": POSTGIS,
                    "library_dirs": ["lib/../../etc"] }),
            "requirements_invalid",
        ),
        (
            json!({ "kind": "extension", "major": 18, "name": "postgis", "image": POSTGIS,
                    "library_dirs": ["/usr/lib"] }),
            "requirements_invalid",
        ),
        (
            json!({ "kind": "extension", "major": 18, "name": "postgis", "image": POSTGIS,
                    "env": { "9LIVES": "x" } }),
            "requirements_invalid",
        ),
        (
            json!({ "kind": "plugin", "major": 18, "image": PG18_7 }),
            "requirements_invalid",
        ),
        (
            json!({ "kind": "base", "major": 0, "image": PG18_7 }),
            "requirements_invalid",
        ),
        (
            json!({ "kind": "base", "major": 18, "image": "postgres:18" }),
            "requirements_invalid",
        ),
        (
            json!({ "kind": "base", "major": 18, "image": "registry.example.com/postgres:18.7" }),
            "registry_not_allowed",
        ),
    ];
    for (params, expected) in cases {
        let (code, message) = oi
            .call("/postgres/catalog/add", params.clone())
            .unwrap_err();
        assert_eq!(code, expected, "{params}: {message}");
    }
    let (_, message) = oi
        .call(
            "/postgres/catalog/add",
            json!({ "kind": "base", "major": 18, "image": "registry.example.com/postgres:18.7" }),
        )
        .unwrap_err();
    assert!(message.contains("registry.example.com"), "{message}");
    assert!(entries(&oi).is_empty());
    assert!(events_of(&mut events, "PostgresCatalogChanged").is_empty());
}

// spec: PGM#host-catalog
#[test]
fn removing_brings_back_the_fetched_entry_and_removing_none_is_not_found() {
    let oi = TestOi::new();
    fetched(&oi);
    let (code, _) = oi
        .call(
            "/postgres/catalog/remove",
            json!({ "kind": "base", "major": 18 }),
        )
        .unwrap_err();
    assert_eq!(code, "not_found");

    let mine = "docker.io/library/postgres:18.7";
    oi.call(
        "/postgres/catalog/add",
        json!({ "kind": "base", "major": 18, "image": mine }),
    )
    .unwrap();
    let mut events = oi.state.event_tx.subscribe();
    oi.call(
        "/postgres/catalog/remove",
        json!({ "kind": "base", "major": 18 }),
    )
    .unwrap();
    let listed = entries(&oi);
    let pg18 = entry(&listed, "base", 18, None);
    assert_eq!(pg18["image"], PG18_7);
    assert_eq!(pg18["source"], "fetched");

    let removed = events_of(&mut events, "PostgresCatalogChanged");
    assert_eq!(removed.len(), 1);
    assert!(removed[0].get("image").is_none());
    assert_eq!(removed[0]["kind"], "base");
    assert_eq!(removed[0]["major"], 18);
}

// spec: PGM#creating-a-cluster
// spec: PGCL#clusters
#[test]
fn a_cluster_takes_the_latest_major_and_its_catalog_image_by_default() {
    let (oi, containers) = with_containers();
    fetched(&oi);
    containers.set_one_shot_output(probe("19.0"));
    oi.call("/postgres/clusters/create", json!({ "name": "main" }))
        .unwrap();
    let main = cluster(&oi);
    assert_eq!(main["major"], 19);
    assert_eq!(main["base_image"], PG19_0);
}

// spec: PGM#creating-a-cluster
// spec: PGCL#images
#[test]
fn a_cluster_of_a_named_major_takes_its_catalog_image() {
    let (oi, containers) = with_containers();
    fetched(&oi);
    containers.set_one_shot_output(probe("18.7"));
    oi.call(
        "/postgres/clusters/create",
        json!({ "name": "main", "major": 18 }),
    )
    .unwrap();
    assert_eq!(cluster(&oi)["base_image"], PG18_7);

    let (code, message) = oi
        .call(
            "/postgres/clusters/create",
            json!({ "name": "other", "major": 20 }),
        )
        .unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("major version 20"), "{message}");
}

// spec: PGCL#images
// spec: PGM#requests
#[test]
fn a_cluster_of_an_image_outside_the_allowlist_is_refused_naming_its_registry() {
    let oi = TestOi::new();
    let (code, message) = oi
        .call(
            "/postgres/clusters/create",
            json!({ "name": "main", "base_image": "registry.example.com/postgres:18.1" }),
        )
        .unwrap_err();
    assert_eq!(code, "registry_not_allowed");
    assert!(message.contains("registry.example.com"), "{message}");
    assert!(
        oi.call("/postgres/clusters/list", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
}

// spec: PGCL#images
// spec: PGM#listing-clusters
#[test]
fn a_cluster_is_behind_where_the_catalog_carries_a_later_version() {
    let oi = TestOi::new();
    oi.call(
        "/postgres/clusters/create",
        json!({ "name": "main", "base_image": PG18_1 }),
    )
    .unwrap();
    let main = cluster(&oi);
    assert_eq!(main["behind"], Value::Null);
    assert_eq!(main["behind_known"], false);

    fetched(&oi);
    let main = cluster(&oi);
    assert_eq!(main["behind"], "18.7");
    assert_eq!(main["behind_known"], true);
}

/// Change the cluster's base image, the probe reporting `version`.
fn update_base_image(
    oi: &TestOi,
    containers: &StubContainerRuntime,
    version: &str,
    base_image: Value,
) -> Result<Value, (String, String)> {
    containers.set_one_shot_output(probe(version));
    oi.call(
        "/postgres/clusters/update",
        json!({ "name": "main", "base_image": base_image }),
    )
}

// spec: PGM#changing-a-cluster
// spec: PGCL#images
#[test]
fn a_null_base_image_takes_the_catalogs_and_the_cluster_is_restarted_on_it() {
    let (oi, containers) = with_containers();
    oi.call(
        "/postgres/clusters/create",
        json!({ "name": "main", "base_image": PG18_1 }),
    )
    .unwrap();
    fetched(&oi);
    let key = seedling_protocol::names::AppName::new_unchecked(KEY);
    let generation_before = oi
        .state
        .db
        .call({
            let key = key.clone();
            move |db| crate::runtime::generations::current(db, &key)
        })
        .unwrap()
        .unwrap();
    let mut events = oi.state.event_tx.subscribe();

    update_base_image(&oi, &containers, "18.7", Value::Null).unwrap();

    let main = cluster(&oi);
    assert_eq!(main["base_image"], PG18_7);
    assert_eq!(main["behind"], Value::Null);
    assert_eq!(main["behind_known"], true);
    assert_eq!(deployment_image(&oi).as_deref(), Some(PG18_7));
    let generation_after = oi
        .state
        .db
        .call({
            let key = key.clone();
            move |db| crate::runtime::generations::current(db, &key)
        })
        .unwrap()
        .unwrap();
    assert!(generation_after > generation_before);
    let restart = oi
        .state
        .db
        .call(move |db| restart_gens::load_restart_gen(db, &key, "postgres"))
        .unwrap();
    assert_eq!(restart, 1, "the change records a restart");

    let updated = events_of(&mut events, "PostgresClusterUpdated");
    assert_eq!(updated[0]["changes"], json!({ "base_image": PG18_7 }));
}

// spec: PGCL#images
#[test]
fn a_base_image_of_another_major_or_outside_the_allowlist_changes_nothing() {
    let (oi, containers) = with_containers();
    oi.call(
        "/postgres/clusters/create",
        json!({ "name": "main", "base_image": PG18_1 }),
    )
    .unwrap();

    let (code, message) = update_base_image(&oi, &containers, "19.0", json!(PG19_0)).unwrap_err();
    assert_eq!(code, "requirements_invalid");
    assert!(message.contains("19.0"), "{message}");

    let (code, _) = update_base_image(
        &oi,
        &containers,
        "18.7",
        json!("registry.example.com/postgres:18.7"),
    )
    .unwrap_err();
    assert_eq!(code, "registry_not_allowed");

    // No catalog yet, so no image for `null` to take.
    let (code, _) = update_base_image(&oi, &containers, "18.7", Value::Null).unwrap_err();
    assert_eq!(code, "requirements_invalid");

    // The image it already runs is no change.
    let (code, _) = update_base_image(&oi, &containers, "18.1", json!(PG18_1)).unwrap_err();
    assert_eq!(code, "requirements_invalid");

    let main = cluster(&oi);
    assert_eq!(main["base_image"], PG18_1);
    assert_eq!(deployment_image(&oi).as_deref(), Some(PG18_1));
}

fn disallowed_registry_held(oi: &TestOi) -> Option<String> {
    oi.state.db.call(|db| {
        faults::list_active_faults(
            db,
            Some(&seedling_protocol::names::AppName::new_unchecked(KEY)),
        )
        .unwrap()
        .into_iter()
        .find(|f| f.kind == "disallowed_registry")
        .map(|f| f.description)
    })
}

// spec: PGCL#images
// spec: FLT#app-faults
#[test]
fn a_cluster_holds_disallowed_registry_while_its_images_registry_is_off_the_allowlist() {
    let oi = TestOi::new();
    oi.call(
        "/postgres/clusters/create",
        json!({ "name": "main", "base_image": PG18_1 }),
    )
    .unwrap();
    assert!(disallowed_registry_held(&oi).is_none());

    oi.call("/registries/remove", json!({ "registry": "ghcr.io" }))
        .unwrap();
    let held = disallowed_registry_held(&oi).expect("the fault is held against the cluster");
    assert!(held.contains("ghcr.io"), "{held}");

    oi.call("/registries/add", json!({ "registry": "ghcr.io" }))
        .unwrap();
    assert!(disallowed_registry_held(&oi).is_none());
}

/// Let a pull spawned in the background run.
fn settle() {
    std::thread::sleep(Duration::from_millis(100));
}

// spec: PGCL#images
// spec: CTR#registry-allowlist
#[test]
fn a_cluster_pulls_nothing_from_a_registry_off_the_allowlist_and_an_app_still_does() {
    let oi = TestOi::new();
    oi.call(
        "/postgres/clusters/create",
        json!({ "name": "main", "base_image": PG18_1 }),
    )
    .unwrap();
    oi.call("/registries/remove", json!({ "registry": "ghcr.io" }))
        .unwrap();
    let actuator = crate::system::actuator::Actuator::new(
        Arc::clone(&oi.state.driver),
        oi.state.node_prefix,
        Arc::new(crate::runtime::registry::DbInstanceRegistry::new(
            oi.state.db.clone(),
        )),
        Vec::new(),
        oi.state.db.clone(),
        oi.state.event_tx.clone(),
    );
    let runtime = Arc::clone(&oi.state.driver.container);
    let key = seedling_protocol::names::AppName::new_unchecked(KEY);
    let app = seedling_protocol::names::AppName::new("web").unwrap();

    // An image already on the host runs on.
    oi.block_on(runtime.pull_image(PG18_1)).unwrap();
    assert!(
        oi.block_on(actuator.ensure_image_available_for(&key, PG18_1))
            .is_ok()
    );

    let missing = "ghcr.io/cloudnative-pg/postgresql:18.9-minimal-trixie";
    assert!(
        oi.block_on(actuator.ensure_image_available_for(&key, missing))
            .is_err()
    );
    settle();
    assert!(!oi.block_on(runtime.image_exists(missing)).unwrap());

    let _ = oi.block_on(actuator.ensure_image_available_for(&app, missing));
    settle();
    assert!(oi.block_on(runtime.image_exists(missing)).unwrap());
}
