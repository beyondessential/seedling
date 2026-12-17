use super::*;
use crate::runtime::postgres::catalog::{Entry, Key};

fn names(of: &[&str]) -> BTreeSet<String> {
    of.iter().map(|n| (*n).to_owned()).collect()
}

fn candidate(name: &str, supplies: &[&str], dirs: &[&str], env: &[(&str, &str)]) -> Candidate {
    Candidate {
        entry: Entry {
            key: Key::extension(18, name),
            image: format!("ghcr.io/example/{name}:1"),
            library_dirs: dirs.iter().map(|d| (*d).to_owned()).collect(),
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        },
        supplies: names(supplies),
    }
}

fn running(candidate: &Candidate) -> RunningImage {
    plan(
        &candidate.supplies,
        &BTreeSet::new(),
        std::slice::from_ref(candidate),
    )
    .images
    .remove(0)
}

// spec: PGCL#extensions
#[test]
fn an_extension_the_base_image_holds_needs_no_image() {
    let plan = plan(
        &names(&["citext", "postgis"]),
        &names(&["citext", "plpgsql"]),
        &[candidate("postgis", &["postgis"], &[], &[])],
    );
    assert_eq!(plan.images.len(), 1);
    assert_eq!(plan.images[0].name, "postgis");
    assert!(plan.missing.is_empty());
}

// spec: PGCL#extensions
#[test]
fn an_extension_no_image_supplies_is_missing() {
    let plan = plan(
        &names(&["vector"]),
        &names(&["citext"]),
        &[candidate("postgis", &["postgis"], &[], &[])],
    );
    assert!(plan.images.is_empty());
    assert_eq!(plan.missing, names(&["vector"]));
}

// spec: PGCL#extensions
#[test]
fn one_image_supplying_several_extensions_runs_once() {
    let plan = plan(
        &names(&["postgis", "postgis_topology"]),
        &BTreeSet::new(),
        &[candidate(
            "postgis",
            &["postgis", "postgis_topology"],
            &[],
            &[],
        )],
    );
    assert_eq!(plan.images.len(), 1);
}

// spec: PGCL#extensions
#[test]
fn an_extension_two_images_supply_comes_from_the_first_by_name() {
    let plan = plan(
        &names(&["shared"]),
        &BTreeSet::new(),
        &[
            candidate("zeta", &["shared"], &[], &[]),
            candidate("alpha", &["shared"], &[], &[]),
        ],
    );
    assert_eq!(plan.images[0].name, "alpha");
}

// spec: PGCL#extensions
#[test]
fn each_image_is_on_the_search_paths_under_its_own_mount_point() {
    let images = vec![
        running(&candidate("alpha", &["a"], &["lib", "lib/extra"], &[])),
        running(&candidate("beta", &["b"], &["lib"], &[])),
    ];
    assert_eq!(
        control_path(&images).as_deref(),
        Some("/extensions/alpha/share:/extensions/beta/share:$system")
    );
    assert_eq!(
        library_path(&images).as_deref(),
        Some("/extensions/alpha/lib:/extensions/alpha/lib/extra:/extensions/beta/lib:$libdir")
    );
    assert_eq!(control_path(&[]), None);
    assert_eq!(library_path(&[]), None);
}

// spec: PGCL#extensions
#[test]
fn the_image_root_is_written_wherever_a_value_holds_it() {
    let images = vec![running(&candidate(
        "alpha",
        &["a"],
        &["lib"],
        &[("PROJ_DATA", "${image_root}/share/proj")],
    ))];
    let env = environment(&images).unwrap();
    assert_eq!(env["PROJ_DATA"], "/extensions/alpha/share/proj");
    assert_eq!(env["LD_LIBRARY_PATH"], "/extensions/alpha/lib");
}

// spec: PGCL#extensions
#[test]
fn two_images_setting_a_variable_differently_are_a_conflict_naming_both() {
    let images = vec![
        running(&candidate("alpha", &["a"], &[], &[("GDAL_DATA", "/one")])),
        running(&candidate("beta", &["b"], &[], &[("GDAL_DATA", "/two")])),
    ];
    let conflict = environment(&images).unwrap_err();
    assert_eq!(conflict.variable, "GDAL_DATA");
    let message = conflict.to_string();
    assert!(
        message.contains("alpha") && message.contains("beta"),
        "{message}"
    );
    assert!(message.contains("GDAL_DATA"), "{message}");
}

// spec: PGCL#extensions
#[test]
fn two_images_setting_a_variable_to_the_same_value_agree() {
    let images = vec![
        running(&candidate("alpha", &["a"], &[], &[("GDAL_DATA", "/same")])),
        running(&candidate("beta", &["b"], &[], &[("GDAL_DATA", "/same")])),
    ];
    assert_eq!(environment(&images).unwrap()["GDAL_DATA"], "/same");
}

// spec: PGCL#extensions
#[test]
fn a_listing_of_control_files_names_the_extensions() {
    let output = ExecOutput::ok("citext--1.6.sql\ncitext.control\nplpgsql.control\n");
    assert_eq!(
        parse_listing(&output).unwrap(),
        names(&["citext", "plpgsql"])
    );
    let failed = ExecOutput {
        exit_code: 1,
        stdout: Vec::new(),
        stderr: b"no such directory".to_vec(),
    };
    assert!(
        parse_listing(&failed)
            .unwrap_err()
            .contains("no such directory")
    );
}

// spec: PGCL#extensions
#[test]
fn an_extension_images_listing_runs_in_the_runner_with_the_image_mounted_read_only() {
    let spec = list_spec(
        "runner:1",
        Some("ghcr.io/example/alpha:1"),
        IMAGE_CONTROL_DIR,
    );
    assert_eq!(spec.image, "runner:1");
    assert_eq!(spec.network, "none");
    assert_eq!(spec.entrypoint.last().unwrap(), "/ext/share/extension");
    assert!(
        matches!(&spec.mounts[0].source, MountSource::Image(i) if i == "ghcr.io/example/alpha:1")
    );
    assert!(spec.mounts[0].read_only);
}

#[test]
fn an_index_is_kept_per_image_and_replaced_by_a_later_read() {
    let db = Db::open_in_memory().unwrap();
    assert_eq!(indexed(&db, "img", None).unwrap(), None);
    index(&db, "img", None, &names(&["a"])).unwrap();
    index(&db, "img", None, &names(&["a", "b"])).unwrap();
    assert_eq!(indexed(&db, "img", None).unwrap(), Some(names(&["a", "b"])));
}

#[test]
fn an_index_is_not_taken_for_an_image_whose_local_copy_has_changed() {
    let db = Db::open_in_memory().unwrap();
    index(&db, "img", Some("sha256:one"), &names(&["a"])).unwrap();
    assert_eq!(
        indexed(&db, "img", Some("sha256:one")).unwrap(),
        Some(names(&["a"]))
    );
    assert_eq!(indexed(&db, "img", Some("sha256:two")).unwrap(), None);
    assert_eq!(indexed(&db, "img", None).unwrap(), None);
}
