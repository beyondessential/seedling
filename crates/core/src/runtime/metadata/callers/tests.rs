use parking_lot::Mutex;
use seedling_protocol::names::SessionId;
use serde_json::json;

use super::*;
use crate::{
    defs::job::{Job, JobDef},
    oi::{
        shells::{ShellSession, StopSignal},
        test_support::TestOi,
    },
    runtime::{
        OperationProgress,
        desired::{DynamicCreator, insert_dynamic_resource},
        history::insert_instance,
        identity::{InstanceId, InstanceVariant, ResourceInstance},
        pod_networks::{allocated_prefix, release},
    },
};

const SCRIPT: &str = r#"
    app.canopy_type("tamanu-central");
    app.deployment("web").image("docker.io/library/nginx:1.30").canopy_oidc(["a", "b"]);
    app.job("report").image("docker.io/library/busybox:1.37");
"#;

fn oi_with(script: &str) -> TestOi {
    let oi = TestOi::new();
    register(&oi, "demo", script);
    oi
}

fn register(oi: &TestOi, app: &str, script: &str) {
    oi.call("/apps/create", json!({ "app": app, "script": script }))
        .expect("register app");
}

fn update(oi: &TestOi, script: &str) {
    oi.call("/apps/update", json!({ "app": "demo", "script": script }))
        .expect("update app");
}

fn table(oi: &TestOi) -> CallerTable {
    CallerTable::new(
        oi.state.db.clone(),
        Arc::clone(&oi.state.registry),
        Arc::clone(&oi.state.shells),
        oi.state.node_prefix,
    )
}

/// An address in `prefix`, as a container on its network has.
fn within(prefix: Ipv6Net) -> Ipv6Addr {
    let mut segments = prefix.network().segments();
    segments[7] = 5;
    Ipv6Addr::from(segments)
}

/// Allocate `instance`'s pod network, as starting it would, and return an
/// address on it.
fn connect(oi: &TestOi, instance: &ResourceInstance) -> Ipv6Addr {
    let (node_prefix, network, kind) = (
        oi.state.node_prefix,
        pod_network_name(instance),
        instance.kind,
    );
    within(
        oi.state
            .db
            .call(move |db| allocated_prefix(db, &node_prefix, &network, kind))
            .unwrap(),
    )
}

/// A declared pod's instance, recorded and on its pod network.
fn declared(oi: &TestOi, app: &str, kind: ResourceKind, name: &str) -> Ipv6Addr {
    let instance = ResourceInstance::new_singleton(AppName::new_unchecked(app), kind, name);
    let recorded = instance.clone();
    oi.state
        .db
        .call(move |db| insert_instance(db, &recorded))
        .unwrap();
    connect(oi, &instance)
}

/// A dynamic job's instance, as an action closure names it.
fn dynamic_job(app: &str) -> ResourceInstance {
    ResourceInstance::new_anonymous(AppName::new_unchecked(app), ResourceKind::Job)
}

fn job_declaring(canopy_oidc: Option<CanopyOidc>, instance: &ResourceInstance) -> Resource {
    let pod = PodDef {
        canopy_oidc,
        ..PodDef::default()
    };
    pod.container.lock().image = Some("docker.io/library/busybox:1.37".to_owned());
    Resource::Job(Job {
        name: Arc::new(String::new()),
        def: Arc::new(Mutex::new(JobDef {
            pod: Arc::new(Mutex::new(pod)),
            ..JobDef::default()
        })),
        frozen: true,
        anon_id: Some(instance.id),
    })
}

fn audiences(listed: &[&str]) -> Option<CanopyOidc> {
    Some(CanopyOidc::Audiences(
        listed.iter().map(|a| (*a).to_owned()).collect(),
    ))
}

fn found(canopy_oidc: Option<CanopyOidc>) -> Lookup<Caller> {
    found_in("demo", canopy_oidc, Some("tamanu-central"))
}

fn found_in(
    app: &str,
    canopy_oidc: Option<CanopyOidc>,
    canopy_type: Option<&str>,
) -> Lookup<Caller> {
    found_declaring(app, canopy_oidc, false, canopy_type)
}

fn found_declaring(
    app: &str,
    canopy_oidc: Option<CanopyOidc>,
    reports_checks: bool,
    canopy_type: Option<&str>,
) -> Lookup<Caller> {
    Lookup::Found(Caller {
        app: Some(AppCaller {
            name: AppName::new_unchecked(app),
            pod: unnamed_pod(),
            canopy_oidc,
            reports_checks,
            canopy_type: canopy_type.map(str::to_owned),
        }),
    })
}

/// The pod every lookup answered by [`lookup_unpodded`] is given, which the
/// tests that are not about the pod's identity do not compare.
fn unnamed_pod() -> PodKey {
    PodKey {
        kind: ResourceKind::Job,
        name: String::new(),
        anonymous: false,
    }
}

/// The lookup of `source`, with the pod of the caller found set aside.
async fn lookup_unpodded(table: &CallerTable, source: Ipv6Addr) -> Lookup<Caller> {
    match table.lookup(source).await {
        Lookup::Found(mut caller) => {
            if let Some(app) = caller.app.as_mut() {
                app.pod = unnamed_pod();
            }
            Lookup::Found(caller)
        }
        other => other,
    }
}

fn is_undetermined(lookup: &Lookup<Caller>) -> bool {
    matches!(lookup, Lookup::Undetermined(_))
}

// spec: META#callers
#[test]
fn a_declared_pod_is_found_and_an_address_on_no_pod_network_is_unknown() {
    let oi = oi_with(SCRIPT);
    let web = declared(&oi, "demo", ResourceKind::Deployment, "web");
    let report = declared(&oi, "demo", ResourceKind::Job, "report");
    let table = table(&oi);

    assert_eq!(
        oi.block_on(lookup_unpodded(&table, web)),
        found(audiences(&["a", "b"]))
    );
    assert_eq!(oi.block_on(lookup_unpodded(&table, report)), found(None));
    let nowhere = within("fd5e:ed11:9000:4ff::/64".parse().unwrap());
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, nowhere)),
        Lookup::Unknown
    );
}

// spec: META#callers
#[test]
fn a_pod_of_an_app_not_registered_is_unknown() {
    let oi = oi_with(SCRIPT);
    let gone = declared(&oi, "gone", ResourceKind::Deployment, "web");
    assert_eq!(
        oi.block_on(lookup_unpodded(&table(&oi), gone)),
        Lookup::Unknown
    );
}

// spec: META#callers
#[test]
fn a_pod_network_allocated_after_the_table_was_built_is_found() {
    let oi = oi_with(SCRIPT);
    let table = table(&oi);
    oi.block_on(table.rebuild());
    let web = declared(&oi, "demo", ResourceKind::Deployment, "web");
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, web)),
        found(audiences(&["a", "b"]))
    );
}

#[test]
fn lookups_from_callers_the_table_does_not_know_rebuild_it_at_most_once_an_interval() {
    let oi = oi_with(SCRIPT);
    let interval = Duration::from_millis(300);
    let table = table(&oi).with_rebuild_interval(interval);
    let nowhere = within("fd5e:ed11:9000:4ff::/64".parse().unwrap());

    let first = Instant::now();
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, nowhere)),
        Lookup::Unknown
    );
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, nowhere)),
        Lookup::Unknown
    );
    assert!(
        first.elapsed() >= interval,
        "the second lookup waited for the interval to pass before building again"
    );

    let web = declared(&oi, "demo", ResourceKind::Deployment, "web");
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, web)),
        found(audiences(&["a", "b"])),
        "a pod allocated within the interval is still found"
    );
}

// spec: META#callers
#[test]
fn a_prefix_passed_to_another_pod_is_attributed_to_that_pod() {
    let oi = oi_with(SCRIPT);
    register(
        &oi,
        "other",
        r#"app.deployment("web").image("docker.io/library/nginx:1.30");"#,
    );
    let table = table(&oi);
    let first = declared(&oi, "demo", ResourceKind::Deployment, "web");
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, first)),
        found(audiences(&["a", "b"]))
    );

    oi.state
        .db
        .call(|db| release(db, "seedling-demo-web"))
        .unwrap();
    let second = declared(&oi, "other", ResourceKind::Deployment, "web");
    assert_eq!(first, second, "the freed prefix is allocated again");
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, second)),
        found_in("other", None, None)
    );
}

// spec: META#callers
#[test]
fn a_failed_build_leaves_callers_undetermined_rather_than_unknown() {
    let oi = oi_with(SCRIPT);
    let web = declared(&oi, "demo", ResourceKind::Deployment, "web");
    let table = table(&oi);
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, web)),
        found(audiences(&["a", "b"]))
    );

    oi.state
        .db
        .call(|db| db.conn.execute_batch("DROP TABLE pod_networks"))
        .unwrap();
    assert!(is_undetermined(&oi.block_on(lookup_unpodded(&table, web))));
    let nowhere = within("fd5e:ed11:9000:4ff::/64".parse().unwrap());
    assert!(
        is_undetermined(&oi.block_on(lookup_unpodded(&table, nowhere))),
        "a table that could not be built knows of no caller it can call unknown"
    );
    oi.block_on(table.rebuild());
    assert!(is_undetermined(
        &oi.block_on(lookup_unpodded(&table, nowhere))
    ));
}

// spec: META#governing-declaration
#[test]
fn a_declared_pod_is_held_to_the_current_definition() {
    let oi = oi_with(SCRIPT);
    let web = declared(&oi, "demo", ResourceKind::Deployment, "web");
    let table = table(&oi);
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, web)),
        found(audiences(&["a", "b"]))
    );

    update(
        &oi,
        r#"
        app.canopy_type("tamanu-central");
        app.deployment("web").image("docker.io/library/nginx:1.30").canopy_oidc(["a"]);
        "#,
    );
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, web)),
        found(audiences(&["a"])),
        "a narrowed declaration applies at once"
    );

    update(
        &oi,
        r#"
        app.canopy_type("tamanu-central");
        app.deployment("web").image("docker.io/library/nginx:1.30");
        "#,
    );
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, web)),
        found(None),
        "a withdrawn declaration applies at once"
    );

    update(
        &oi,
        r#"
        app.canopy_type("tamanu-central");
        app.deployment("api").image("docker.io/library/nginx:1.30").canopy_oidc();
        "#,
    );
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, web)),
        found(None),
        "a pod the definition no longer declares declares nothing"
    );

    update(
        &oi,
        r#"app.deployment("web").image("docker.io/library/nginx:1.30");"#,
    );
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, web)),
        found_in("demo", None, None),
        "an app whose definition drops its Canopy type stops relying on Canopy"
    );
}

// spec: META#governing-declaration
#[test]
fn an_action_job_is_held_to_its_own_evaluation_s_declaration() {
    let oi = oi_with(SCRIPT);
    let job = dynamic_job("demo");
    let mut progress = OperationProgress::new();
    progress.started_dynamic(job.clone(), job_declaring(audiences(&["x"]), &job));
    *oi.state
        .registry
        .read()
        .get("demo")
        .unwrap()
        .active_progress
        .write() = Some(progress);
    let address = connect(&oi, &job);
    let table = table(&oi);
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, address)),
        found(audiences(&["x"]))
    );

    update(
        &oi,
        r#"
        app.canopy_type("tamanu-central");
        app.job("report").image("docker.io/library/busybox:1.37").canopy_oidc();
        "#,
    );
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, address)),
        found(audiences(&["x"])),
        "a change of definition leaves the job's own declaration in force"
    );
}

// spec: META#governing-declaration
#[test]
fn a_dynamic_job_whose_declaration_is_not_held_is_undetermined_until_it_is() {
    let oi = oi_with(SCRIPT);
    let job = dynamic_job("demo");
    let recorded = job.clone();
    oi.state
        .db
        .call(move |db| {
            insert_dynamic_resource(db, &recorded, "operation", DynamicCreator::Operation, None)
        })
        .unwrap();
    let address = connect(&oi, &job);
    let table = table(&oi);
    assert!(
        is_undetermined(&oi.block_on(lookup_unpodded(&table, address))),
        "an operation awaiting replay holds no declaration yet"
    );

    let mut progress = OperationProgress::new();
    progress.started_dynamic(job.clone(), job_declaring(Some(CanopyOidc::Any), &job));
    *oi.state
        .registry
        .read()
        .get("demo")
        .unwrap()
        .active_progress
        .write() = Some(progress);
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, address)),
        found(Some(CanopyOidc::Any)),
        "the replayed operation's declaration is found"
    );
}

// spec: META#governing-declaration
#[test]
fn a_dynamic_job_held_only_by_its_teardown_stand_in_is_undetermined() {
    let oi = oi_with(SCRIPT);
    let job = dynamic_job("demo");
    let mut progress = OperationProgress::new();
    assert!(progress.stopped_undeclared(job.clone()));
    *oi.state
        .registry
        .read()
        .get("demo")
        .unwrap()
        .active_progress
        .write() = Some(progress);
    let address = connect(&oi, &job);
    assert!(is_undetermined(
        &oi.block_on(lookup_unpodded(&table(&oi), address))
    ));
}

/// The display name of the job instance [`session_on`] starts.
const SESSION_JOB: &str = "demo-tools-5e55";

/// A session of `app`, starting, with its job about to start on `network`.
fn session_on(
    oi: &TestOi,
    app: &str,
    network: Ipv6Net,
    canopy_oidc: Option<CanopyOidc>,
    volume: bool,
) -> SessionId {
    let id = SessionId::generate();
    let session = ShellSession::starting(
        id,
        AppName::new_unchecked(app),
        "tools".to_owned(),
        None,
        (24, 80),
        StopSignal::new(),
    );
    oi.state
        .shells
        .insert(if volume { session.volume() } else { session });
    assert!(oi.state.shells.prepare(
        &id,
        network,
        SESSION_JOB.to_owned(),
        Declarations {
            canopy_oidc,
            reports_checks: false,
        }
    ));
    id
}

// spec: META#callers
// spec: META#governing-declaration
#[test]
fn a_shell_session_s_job_is_held_to_its_own_evaluation_s_declaration() {
    let oi = oi_with(SCRIPT);
    let network: Ipv6Net = "fd5e:ed11:9000:401::/64".parse().unwrap();
    let id = session_on(&oi, "demo", network, audiences(&["x"]), false);
    let table = table(&oi);
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, within(network))),
        found(audiences(&["x"])),
        "the current definition's report job declares nothing"
    );
    // spec: APPS#reporters
    let Lookup::Found(Caller { app: Some(caller) }) = oi.block_on(table.lookup(within(network)))
    else {
        panic!("the session's job is found as its app's");
    };
    assert_eq!(
        caller.pod,
        PodKey {
            kind: ResourceKind::Job,
            name: SESSION_JOB.to_owned(),
            anonymous: true,
        },
        "the job is named by its instance's display name"
    );

    oi.state.shells.detach(&id);
    assert_eq!(
        oi.block_on(lookup_unpodded(&table, within(network))),
        Lookup::Unknown
    );
}

// spec: META#callers
#[test]
fn a_volume_shell_belongs_to_no_app() {
    let oi = oi_with(SCRIPT);
    let network: Ipv6Net = "fd5e:ed11:9000:402::/64".parse().unwrap();
    session_on(&oi, "_volumes", network, None, true);
    assert_eq!(
        oi.block_on(lookup_unpodded(&table(&oi), within(network))),
        Lookup::Found(Caller { app: None })
    );
}
