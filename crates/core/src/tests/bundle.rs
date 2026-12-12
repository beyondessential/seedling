use std::sync::Arc;

use super::*;
use crate::defs::resource::Resource;

fn volume_writes(app: &defs::app::App, name: &str) -> Vec<(String, Vec<u8>)> {
    let def = app.def.load();
    def.resources
        .values()
        .find_map(|r| match r {
            Resource::Volume(v) if v.name.as_deref().map(|n| n.as_str()) == Some(name) => Some(
                v.def
                    .lock()
                    .writes
                    .iter()
                    .map(|(p, c)| (p.clone(), c.to_vec()))
                    .collect(),
            ),
            _ => None,
        })
        .expect("volume exists")
}

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x00, 0xff];

// spec: VOL#declared-file-writes
// spec: BND#bundle-files
#[test]
fn write_dir_copies_a_folder_byte_for_byte() {
    let (_, _, app, _) = run_test_script_in(
        r#"app.volume("pages").write_dir("/errors", app.dir("pages"));"#,
        &[
            ("pages/500.html", b"<h1>oops</h1>"),
            ("pages/img/logo.png", PNG),
            ("other.txt", b"not copied"),
        ],
    )
    .unwrap();
    assert_eq!(
        volume_writes(&app, "pages"),
        vec![
            ("/errors/500.html".to_owned(), b"<h1>oops</h1>".to_vec()),
            ("/errors/img/logo.png".to_owned(), PNG.to_vec()),
        ]
    );
}

// spec: VOL#declared-file-writes
#[test]
fn write_dir_may_target_the_volume_root() {
    let (_, _, app, _) = run_test_script_in(
        r#"app.volume("pages").write_dir("/", app.dir("pages"));"#,
        &[("pages/500.html", b"x")],
    )
    .unwrap();
    assert_eq!(
        volume_writes(&app, "pages"),
        vec![("/500.html".to_owned(), b"x".to_vec())]
    );
    let Err(err) = run_test_script_in(
        r#"app.volume("pages").write_dir("/../x", app.dir("pages"));"#,
        &[("pages/500.html", b"x")],
    ) else {
        panic!("escaping the volume root throws");
    };
    assert!(err.to_string().contains("escape"), "{err}");
}

// spec: VOL#declared-file-writes
// spec: BND#bundle-files
#[test]
fn volume_write_with_a_file_writes_its_bytes() {
    let (_, _, app, _) = run_test_script_in(
        r#"app.volume("img").write("/logo.png", app.file("assets/./logo.png"));"#,
        &[("assets/logo.png", PNG)],
    )
    .unwrap();
    assert_eq!(
        volume_writes(&app, "img"),
        vec![("/logo.png".to_owned(), PNG.to_vec())]
    );
}

// spec: BND#bundle-files
#[test]
fn file_text_reads_utf8_and_throws_otherwise() {
    run_test_script_in(
        r#"if app.file("hello.txt").text() != "héllo" { throw "wrong text"; }"#,
        &[("hello.txt", "héllo".as_bytes())],
    )
    .unwrap();
    let Err(err) = run_test_script_in(r#"app.file("logo.png").text();"#, &[("logo.png", PNG)])
    else {
        panic!("invalid UTF-8 throws");
    };
    assert!(err.to_string().contains("not valid UTF-8"), "{err}");
}

// spec: BND#bundle-files
#[test]
fn bundle_paths_are_confined_and_must_exist() {
    for (script, needle) in [
        (r#"app.file("/etc/passwd");"#, "absolute"),
        (r#"app.file("../outside");"#, "escapes"),
        (r#"app.file("missing.txt");"#, "no file"),
        (r#"app.dir("empty");"#, "no files beneath"),
    ] {
        let err = run_test_script_in(script, &[("present.txt", b"x")])
            .err()
            .unwrap_or_else(|| panic!("{script} must throw"));
        assert!(err.to_string().contains(needle), "{script}: {err}");
    }
}

// spec: BND#bundle-files
#[test]
fn old_reads_the_previous_generations_bundle() {
    use seedling_bundle::Bundle;

    use crate::runtime::{db::Db, definition::Source, generations};
    let db = Db::open_in_memory().unwrap();
    let name = seedling_protocol::names::AppName::new("web").unwrap();
    db.conn
        .execute(
            "INSERT INTO registered_apps (name, installed, uninstalling, current_generation) VALUES ('web', 0, 0, 0)",
            [],
        )
        .unwrap();
    let bundle = |page: &[u8]| {
        Bundle::from_files([
            (
                "app.seed.rhai".to_owned(),
                b"let p = app.file(\"page.html\");".to_vec(),
            ),
            ("page.html".to_owned(), page.to_vec()),
        ])
        .unwrap()
    };
    generations::bump_register(&db, &name, &bundle(b"old"), &Source::unknown_push()).unwrap();
    let g =
        generations::bump_script_update(&db, &name, &bundle(b"new"), &Source::unknown_push(), None)
            .unwrap();
    let cipher = crate::runtime::secrets::Cipher::for_tests();
    let limits = crate::ScriptLimits::default();
    let old = generations::reconstruct_app_def(&db, &name, g - 1, &limits, &cipher).unwrap();
    let new = generations::reconstruct_app_def(&db, &name, g, &limits, &cipher).unwrap();
    assert_eq!(old.bundle.file("page.html").unwrap().as_ref(), b"old");
    assert_eq!(new.bundle.file("page.html").unwrap().as_ref(), b"new");
}

// spec: PARAM#validators
#[test]
fn validate_is_top_level_only_and_once_per_param() {
    let err = run_test_script_err(
        r#"
        let p = app.param("mode");
        p.validate(|v, all| {});
        p.validate(|v, all| {});
        "#,
    );
    assert!(err.to_string().contains("already attached"), "{err}");

    let (engine, mut scope, app, _) = run_test_script(r#"app.param("mode");"#);
    let _guard = crate::runtime::barrier::runtime::ActionClosureGuard::new(
        Arc::clone(&app.def),
        "op".to_owned(),
        Default::default(),
    );
    let err = engine
        .run_with_scope(&mut scope, r#"app.param("mode").validate(|v, all| {});"#)
        .expect_err("validate inside an action closure throws");
    assert!(err.to_string().contains("action closure"), "{err}");
}

// spec: RT#volume-writes
#[test]
fn rt_write_with_a_file_writes_its_bytes() {
    use crate::runtime::barrier::replay::{InMemoryActionLog, OperationResult};
    let writer = Arc::new(super::volume::RecordingVolumeWriter::default());
    let log = InMemoryActionLog::new();
    let result = super::volume::run_action_with_writer_in(
        r#"
        let img = app.volume("img");
        app.on_action("seed", |rt, _param| {
            rt.write(img, "/logo.png", app.file("logo.png"));
        });
        "#,
        &[("logo.png", PNG)],
        "seed",
        Arc::clone(&writer),
        &log,
    );
    assert!(matches!(result, OperationResult::Completed), "{result:?}");
    let writes = writer.writes.lock();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].contents, PNG);
}

// spec: RT#volume-writes
#[test]
fn rt_write_with_a_blob_writes_its_bytes() {
    use crate::runtime::barrier::replay::{InMemoryActionLog, OperationResult};
    let writer = Arc::new(super::volume::RecordingVolumeWriter::default());
    let log = InMemoryActionLog::new();
    let result = super::volume::run_action_with_writer_in(
        r#"
        let keys = app.volume("keys");
        app.on_action("seed", |rt, _param| {
            rt.write(keys, "/key", std::decode_hex("89504e4700ff"));
        });
        "#,
        &[],
        "seed",
        Arc::clone(&writer),
        &log,
    );
    assert!(matches!(result, OperationResult::Completed), "{result:?}");
    let writes = writer.writes.lock();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].contents, PNG);
}

// spec: VOL#declared-file-writes
#[test]
fn volume_write_with_a_blob_writes_its_bytes() {
    let (_, _, app, _) = run_test_script_in(
        r#"app.volume("keys").write("/key", std::decode_hex("89504e4700ff"));"#,
        &[],
    )
    .unwrap();
    assert_eq!(
        volume_writes(&app, "keys"),
        vec![("/key".to_owned(), PNG.to_vec())]
    );
}

const METADATA: &[u8] =
    b"[metadata]\nversion = \"2.71.4\"\nimages = { tag = \"2.71.4-dev.abc1234\" }";

// spec: BND#metadata-table
#[test]
fn metadata_reads_the_table_and_gives_unit_for_a_missing_key() {
    run_test_script_in(
        r#"
        let m = app.metadata();
        if m.version != "2.71.4" { throw `version is ${m.version}`; }
        if m.images.tag != "2.71.4-dev.abc1234" { throw "nested tables are maps"; }
        if m.missing != () { throw "a missing key is not the unit value"; }
        "#,
        &[("seedling.toml", METADATA)],
    )
    .unwrap();
    run_test_script_in(
        r#"if app.metadata().len() != 0 { throw "the table is not empty"; }"#,
        &[],
    )
    .unwrap();
}

// spec: BND#metadata-table
#[test]
fn changing_the_returned_map_changes_nothing_else() {
    run_test_script_in(
        r#"
        let m = app.metadata();
        m.version = "changed";
        m.images.tag = "changed";
        let again = app.metadata();
        if again.version != "2.71.4" || again.images.tag != "2.71.4-dev.abc1234" {
            throw "the table changed";
        }
        "#,
        &[("seedling.toml", METADATA)],
    )
    .unwrap();
}

// spec: BND#metadata-table
#[test]
fn metadata_is_readable_in_the_action_and_validator_contexts() {
    let (engine, mut scope, app, _) =
        run_test_script_in("", &[("seedling.toml", METADATA)]).unwrap();
    let read = |engine: &rhai::Engine, scope: &mut rhai::Scope| {
        engine
            .eval_with_scope::<String>(scope, "app.metadata().version")
            .unwrap()
    };
    {
        let _guard = crate::runtime::barrier::runtime::ActionClosureGuard::new(
            Arc::clone(&app.def),
            "op".to_owned(),
            Default::default(),
        );
        assert_eq!(read(&engine, &mut scope), "2.71.4");
    }
    let _frame = crate::defs::app::ValidatorFrame::enter();
    assert_eq!(read(&engine, &mut scope), "2.71.4");
}
