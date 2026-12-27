use super::*;
use defs::resource::ResourceKind;

// spec: JOB#instances
// spec: JOB#deadline
// spec: CTR#command-and-arguments
#[test]
fn job_with_deadline() {
    let app = run_test_script_app(
        r#"
        app.job("migrate")
            .image("docker.io/library/db-tools:1.0")
            .command("migrate")
            .deadline("300s");
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Job && &*id.name == "migrate")
        .unwrap();
    if let defs::resource::Resource::Job(job) = &def.resources[id] {
        let job_def = job.def.lock();
        assert_eq!(job_def.deadline, Some(300));
    } else {
        panic!("expected Job");
    }
}

// spec: JOB#declaration
#[test]
fn job_implements_pod_interface() {
    let app = run_test_script_app(
        r#"
        let svc = app.service("ctrl", 9090);
        app.job("setup")
            .image("docker.io/library/tools:1")
            .command("setup")
            .arg("--verbose")
            .env("MODE", "init")
            .tcp(9090, svc);
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Job && &*id.name == "setup")
        .unwrap();
    if let defs::resource::Resource::Job(job) = &def.resources[id] {
        let job_def = job.def.lock();
        let pod = job_def.pod.lock();
        assert_eq!(pod.tcp_bindings.len(), 1);
        let container = pod.container.lock();
        assert_eq!(
            container.image.as_deref(),
            Some("docker.io/library/tools:1")
        );
        assert_eq!(
            container.command.as_deref(),
            Some(&["setup".to_string()][..])
        );
        assert_eq!(
            container.args.as_deref(),
            Some(&["--verbose".to_string()][..])
        );
        assert_eq!(container.env.len(), 1);
    } else {
        panic!("expected Job");
    }
}

// spec: JOB#deadline
#[test]
fn job_deadline_rejects_zero() {
    let _ = run_test_script_err(
        r#"
        app.job("bad").deadline("0s");
    "#,
    );
}

// spec: JOB#deadline
#[test]
fn job_deadline_rejects_negative() {
    let _ = run_test_script_err(
        r#"
        app.job("bad").deadline("-10s");
    "#,
    );
}

// spec: JOB#deadline
// spec: DUR#duration-arguments
#[test]
fn job_deadline_rejects_a_number_and_a_fraction_of_a_second() {
    let number = run_test_script_err(r#"app.job("bad").deadline(10);"#).to_string();
    assert!(number.contains("`deadline`"), "{number}");
    let fraction = run_test_script_err(r#"app.job("bad").deadline("1500ms");"#).to_string();
    assert!(fraction.contains("whole number of seconds"), "{fraction}");
}
