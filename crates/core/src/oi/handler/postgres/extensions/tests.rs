use std::collections::BTreeSet;

use serde_json::json;

use super::*;
use crate::{
    oi::test_support::TestOi,
    runtime::postgres::clusters::{self},
    system::stub::StubContainerRuntime,
};

const BASE: &str = "ghcr.io/cloudnative-pg/postgresql:18.1-minimal-trixie";
const POSTGIS: &str = "ghcr.io/cloudnative-pg/postgis-extension:3.5";

fn names(of: &[&str]) -> BTreeSet<String> {
    of.iter().map(|n| (*n).to_owned()).collect()
}

fn setup(extension: &str) -> TestOi {
    setup_with_containers(extension).0
}

/// [`setup`], keeping the container runtime under it so a test can govern
/// what a listing run answers.
fn setup_with_containers(extension: &str) -> (TestOi, std::sync::Arc<StubContainerRuntime>) {
    let containers = std::sync::Arc::new(StubContainerRuntime::new(
        tempfile::tempdir().unwrap().keep().join("vols"),
    ));
    let oi = TestOi::with_container_runtime(containers.clone());
    oi.call(
        "/postgres/clusters/create",
        json!({ "name": "main", "base_image": BASE }),
    )
    .expect("the cluster is created");
    oi.call(
        "/postgres/catalog/add",
        json!({
            "kind": "extension", "major": 18, "name": "postgis", "image": POSTGIS,
            "library_dirs": ["lib"], "env": { "PROJ_DATA": "${image_root}/share/proj" },
        }),
    )
    .expect("the catalog entry is added");
    oi.call(
        "/apps/create",
        json!({
            "app": "shop",
            "script": format!(r#"app.postgres("orders").extension("{extension}");"#),
        }),
    )
    .expect("registers");
    oi.install("shop");
    oi.call(
        "/postgres/databases/map",
        json!({ "app": "shop", "database": "orders", "cluster": "main" }),
    )
    .expect("maps");
    oi.state.db.call(|db| {
        extensions::index(db, BASE, None, &names(&["citext", "plpgsql"])).unwrap();
        extensions::index(db, POSTGIS, None, &names(&["postgis"])).unwrap();
    });
    (oi, containers)
}

fn record(oi: &TestOi) -> ClusterRecord {
    oi.state.db.call(|db| {
        clusters::get(db, &"main".parse().unwrap())
            .unwrap()
            .unwrap()
    })
}

// spec: PGCL#extensions
#[test]
fn an_extension_the_base_image_lacks_is_run_from_the_catalogs_image() {
    let oi = setup("postgis");
    let _entered = oi.entered();

    let images = plan_images(&oi.state, &record(&oi)).expect("planned");

    assert_eq!(images.len(), 1);
    assert_eq!(images[0].name, "postgis");
    assert_eq!(images[0].image, POSTGIS);
    assert_eq!(images[0].library_dirs, ["lib"]);
}

// spec: PGCL#extensions
#[test]
fn an_extension_the_base_image_holds_needs_no_image() {
    let oi = setup("citext");
    let _entered = oi.entered();

    assert!(plan_images(&oi.state, &record(&oi)).unwrap().is_empty());
}

// spec: PGCL#extensions
#[test]
fn a_cluster_runs_the_images_it_started_with_until_a_restart_works_them_out_again() {
    let oi = setup("postgis");
    let _entered = oi.entered();
    assert!(record(&oi).extension_images.is_empty());

    let state = std::sync::Arc::clone(&oi.state);
    let images = plan_images(&state, &record(&oi)).unwrap();
    apply_images(&state, &record(&oi), images).expect("applied");

    let applied = record(&oi);
    assert_eq!(applied.extension_images.len(), 1);
    let key = applied.key();
    let reg = oi.state.registry.read();
    let def = reg.get(key.as_str()).unwrap().app.def.load_full();
    assert!(def.resources.values().any(|r| matches!(
        r,
        crate::defs::resource::Resource::ExternalVolume(v) if v.name.as_str() == "ext1"
    )));
}

/// Add a catalog entry for an image no listing can read, sorting before
/// `postgis`, and make every listing that actually runs fail.
fn unreadable_entry(oi: &TestOi, containers: &StubContainerRuntime) {
    oi.call(
        "/postgres/catalog/add",
        json!({
            "kind": "extension", "major": 18, "name": "bloom",
            "image": "ghcr.io/example/bloom-extension:1",
        }),
    )
    .expect("the catalog entry is added");
    // The base image's own listing is served from the index, as it is for a
    // cluster that has run: only an entry's listing is left to fail.
    use crate::system::ContainerRuntime as _;
    let id = oi.block_on(containers.local_image_id(BASE)).unwrap();
    let base = names(&["citext", "plpgsql"]);
    oi.state
        .db
        .call(move |db| extensions::index(db, BASE, id.as_deref(), &base).unwrap());
    containers.set_one_shot_output(crate::system::types::ExecOutput {
        exit_code: 1,
        stdout: Vec::new(),
        stderr: b"no such file or directory".to_vec(),
    });
}

// spec: PGCL#extensions
#[test]
fn an_entry_that_cannot_be_listed_does_not_block_a_plan_the_rest_covers() {
    let (oi, containers) = setup_with_containers("postgis");
    let _entered = oi.entered();
    unreadable_entry(&oi, &containers);

    let images = plan_images(&oi.state, &record(&oi)).expect("planned");

    assert_eq!(images.len(), 1);
    assert_eq!(images[0].name, "postgis");
}

// spec: PGCL#extensions
#[test]
fn an_extension_left_over_where_an_entry_could_not_be_listed_is_an_error_naming_it() {
    let (oi, containers) = setup_with_containers("vector");
    let _entered = oi.entered();
    unreadable_entry(&oi, &containers);

    let refused = plan_images(&oi.state, &record(&oi)).expect_err("the plan comes up short");

    // What the unlisted image supplies is unknown, so the extension is not
    // reported as one no image supplies.
    assert!(
        refused.message.contains("vector") && refused.message.contains("bloom-extension"),
        "{}",
        refused.message
    );
}

// spec: PGCL#extensions
// spec: CTR#registry-allowlist
#[test]
fn a_catalog_entry_on_a_registry_outside_the_allowlist_is_not_considered() {
    let oi = setup("postgis");
    let _entered = oi.entered();
    assert_eq!(plan_images(&oi.state, &record(&oi)).unwrap().len(), 1);

    oi.state
        .db
        .call(|db| crate::runtime::registries::remove_allowed_registry(db, "ghcr.io").unwrap());

    assert!(plan_images(&oi.state, &record(&oi)).unwrap().is_empty());
}

// spec: PGCL#extensions
#[test]
fn what_the_catalog_cannot_supply_is_left_out_not_guessed() {
    let oi = setup("vector");
    let _entered = oi.entered();

    assert!(plan_images(&oi.state, &record(&oi)).unwrap().is_empty());
}

// spec: PGCL#extensions
// spec: CTR#registry-allowlist
#[test]
fn an_extension_image_outside_the_allowlist_holds_the_registry_fault() {
    let oi = setup("postgis");
    let _entered = oi.entered();
    let state = std::sync::Arc::clone(&oi.state);
    let outside = RunningImage {
        name: "postgis".to_owned(),
        image: "unlisted.example.net/postgis-extension:3.5".to_owned(),
        supplies: vec!["postgis".to_owned()],
        library_dirs: Vec::new(),
        env: std::collections::BTreeMap::new(),
    };

    apply_images(&state, &record(&oi), vec![outside]).unwrap();

    let key = record(&oi).key();
    let faults = oi
        .state
        .db
        .call(move |db| crate::runtime::faults::list_active_faults(db, Some(&key)).unwrap());
    let fault = faults
        .iter()
        .find(|f| f.kind == "disallowed_registry")
        .expect("the registry is not allowed");
    assert!(
        fault.description.contains("unlisted.example.net"),
        "{}",
        fault.description
    );
}
