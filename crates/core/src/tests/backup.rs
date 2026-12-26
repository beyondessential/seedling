use super::*;
use defs::backup::BackupDef;

fn declared(script: &str) -> std::collections::BTreeMap<String, BackupDef> {
    run_test_script_app(script).def.load().declared_backups()
}

/// The error a whole evaluation of `script` fails with.
fn failure(script: &str) -> Option<String> {
    crate::runtime::apps::evaluate_script(
        &seedling_protocol::names::AppName::new_unchecked("demo"),
        script,
        &Default::default(),
        &crate::ScriptLimits::default(),
    )
    .1
    .map(|e| e.to_string())
}

fn names(of: &std::collections::BTreeSet<String>) -> Vec<&str> {
    of.iter().map(String::as_str).collect()
}

// spec: BKD#declaration
// spec: BKD#builder-methods
#[test]
fn a_backup_covers_the_volumes_it_is_given_each_once() {
    let backups = declared(
        r#"
        let data = app.volume("data");
        let attached = app.external_volume("shared");
        app.backup("tamanu-files").volume(data).volume(attached).volume(data);
        app.backup("tamanu-files").volume(app.volume("more"));
        app.backup("media2").volume(data);
    "#,
    );
    assert_eq!(backups.len(), 2, "one backup for each type");
    let files = &backups["tamanu-files"];
    assert_eq!(names(&files.volumes), ["data", "more"]);
    assert_eq!(names(&files.external_volumes), ["shared"]);
    assert_eq!(names(&backups["media2"].volumes), ["data"]);
}

// spec: BKD#declaration
#[test]
fn a_backup_type_outside_the_rules_throws() {
    for ty in [
        "",
        "Media",
        "2media",
        "-media",
        "media-",
        "me--dia",
        "me_dia",
        "media.files",
    ] {
        let err = run_test_script_err(&format!(r#"app.backup("{ty}");"#)).to_string();
        assert!(err.contains("backup type"), "for {ty:?}, got: {err}");
    }
    for ty in ["seedling-config", "seedling-logs", "postgres"] {
        let err = run_test_script_err(&format!(r#"app.backup("{ty}");"#)).to_string();
        assert!(err.contains("reserved"), "for {ty:?}, got: {err}");
    }
    let err = run_test_script_err(r#"app.backup("bestool-sql-audit-logs");"#).to_string();
    assert!(err.contains("reserved"), "{err}");
    let err = run_test_script_err("app.backup(5);").to_string();
    assert!(err.contains("must be a string"), "{err}");
}

// spec: BKD#declaration
#[test]
fn a_backup_type_is_at_most_63_characters_long() {
    let longest = "m".repeat(63);
    let backups = declared(&format!(
        r#"app.backup("{longest}").volume(app.volume("data"));"#
    ));
    assert!(backups.contains_key(&longest));
    let err = run_test_script_err(&format!(r#"app.backup("{longest}m");"#)).to_string();
    assert!(err.contains("longer than 63 characters"), "{err}");
}

// spec: BKD#builder-methods
#[test]
fn a_tmpfs_volume_is_refused_whether_it_is_made_one_before_or_after() {
    let err = run_test_script_err(r#"app.backup("media").volume(app.volume("scratch").tmpfs());"#)
        .to_string();
    assert!(err.contains("scratch"), "{err}");

    let err = failure(
        r#"
        let scratch = app.volume("scratch");
        app.backup("media").volume(scratch);
        scratch.tmpfs();
    "#,
    )
    .expect("the evaluation fails");
    assert!(err.contains("scratch") && err.contains("media"), "{err}");
}

// spec: BKD#builder-methods
#[test]
fn a_backup_covering_no_volume_fails_the_evaluation() {
    let err = failure(r#"app.backup("media");"#).expect("the evaluation fails");
    assert!(err.contains("media"), "{err}");
    assert_eq!(
        failure(r#"app.backup("media").volume(app.volume("data"));"#),
        None
    );
}

// spec: BKD#declaration
// spec: BKD#builder-methods
#[test]
fn a_backup_is_not_declared_or_changed_in_an_action() {
    let err = run_action_err(
        r#"app.on_action("take", |_rt, _params| { app.backup("media"); });"#,
        "take",
    );
    assert!(err.contains("app.backup"), "{err}");
    let err = run_action_err(
        r#"
        let data = app.volume("data");
        let media = app.backup("media").volume(data);
        app.on_action("take", |_rt, _params| { media.volume(app.volume("data")); });
    "#,
        "take",
    );
    assert!(err.contains("backup.volume"), "{err}");
}

// spec: BKD#declaration
// spec: BKD#builder-methods
#[test]
fn a_backup_is_not_declared_or_changed_by_a_validator() {
    let (engine, mut scope, _app, _ast) = run_test_script(
        r#"
        let data = app.volume("data");
        let attached = app.external_volume("shared");
        let media = app.backup("media").volume(data);
    "#,
    );
    let _frame = crate::defs::app::ValidatorFrame::enter();

    for statement in [
        r#"app.backup("media")"#,
        r#"app.backup("other")"#,
        r#"media.volume(data)"#,
        r#"media.volume(attached)"#,
    ] {
        let err = engine
            .eval_with_scope::<rhai::Dynamic>(&mut scope, statement)
            .expect_err(statement);
        assert!(
            err.to_string().contains("a validator must not change"),
            "{statement}: {err}"
        );
    }
}
