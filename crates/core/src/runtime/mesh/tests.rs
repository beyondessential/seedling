use std::net::IpAddr;

use jiff::Timestamp;
use seedling_protocol::{
    events::{EventReceiver, OiEvent, new_event_channel},
    mesh::{NodeSummary, NodeType, Reason, Removal, RemovalState},
    names::AppName,
};
use serde_json::json;

use super::{
    control::{self, Blocked, REVISION},
    stub::StubMesh,
    *,
};
use crate::runtime::faults::list_active_faults;

struct Daemon {
    mesh: Arc<Mesh>,
    events: EventReceiver,
    following: tokio::task::JoinHandle<()>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.following.abort();
    }
}

impl Daemon {
    /// A daemon that takes up a database and a mesh process as they are.
    fn start(db: &DbHandle, process: &Arc<StubMesh>) -> Self {
        let events = new_event_channel();
        let heard = events.subscribe();
        let mesh = Mesh::new(process.clone(), Around::for_tests(db, events));
        Self {
            following: tokio::spawn(mesh.clone().keep_running()),
            events: heard,
            mesh,
        }
    }

    /// The next event of the mesh.
    async fn event(&mut self) -> (MeshChange, Option<Arc<Actor>>) {
        loop {
            let event = timeout(Duration::from_secs(60), self.events.recv());
            if let OiEvent::Mesh(event) = event.await.expect("an event").unwrap() {
                return (event.what, event.actor);
            }
        }
    }

    fn has_no_event(&mut self) -> bool {
        self.events.try_recv().is_err()
    }
}

fn db() -> DbHandle {
    DbHandle::open_in_memory().unwrap()
}

fn actor() -> Arc<Actor> {
    Arc::new(Actor {
        id: Some("operator".into()),
        ..Actor::default()
    })
}

fn node(id: &str, description: Option<&str>) -> NodeSummary {
    NodeSummary {
        node_id: id.into(),
        mesh_name: format!("{id}.mesh.internal"),
        description: description.map(str::to_owned),
        node_type: Some(NodeType::HostSigner),
        dormant: false,
    }
}

/// The kind, subject and description of each mesh fault that is held.
fn held(db: &DbHandle) -> Vec<(String, String, String)> {
    let system = AppName::new_unchecked("_system");
    let faults = db.call(move |db| list_active_faults(db, Some(&system)));
    let mut held: Vec<_> = faults
        .unwrap()
        .into_iter()
        .map(|fault| (fault.kind, fault.subject, fault.description))
        .collect();
    held.sort();
    held
}

async fn until(what: &str, so: impl Fn() -> bool) {
    let waited = timeout(Duration::from_secs(120), async {
        while !so() {
            sleep(Duration::from_millis(50)).await;
        }
    });
    assert!(waited.await.is_ok(), "never came: {what}");
}

// spec: MESH#mesh-process-lifetime
// spec: MPRC#unreadable-state
#[tokio::test(start_paused = true)]
async fn the_mesh_process_is_started_and_told_what_is_set() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    db.call(|db| store::set_names(db, &["clinic.example".into()]))
        .unwrap();
    let mut daemon = Daemon::start(&db, &process);
    assert!(daemon.mesh.running().is_err());
    until("it is told that a mesh of one was begun", || {
        process.now().told.is_some_and(|told| told.begun)
    })
    .await;
    assert!(db.call(store::begun).unwrap());
    let told = process.now().told.unwrap();
    assert_eq!(told.names, ["clinic.example"]);
    assert!(told.sealed);

    // spec: MSHM#setting-the-description
    let clinic = json!({"description": "Clinic"});
    let set = daemon.mesh.describe(clinic, &actor()).await;
    assert_eq!(set.unwrap(), json!({}));
    let told = process.now().told.unwrap();
    assert_eq!(told.description.as_deref(), Some("Clinic"));
    let changed = MeshChange::DescriptionChanged {
        text: Some("Clinic".into()),
    };
    assert_eq!(daemon.event().await, (changed, Some(actor())));
    let refused = daemon.mesh.describe(json!({}), &actor()).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::RequirementsInvalid);

    // Another that starts in its place hears it all as well.
    process.change(|so| so.running = None);
    until("it is told again", || {
        process.now().told.is_some_and(|told| {
            told.description.as_deref() == Some("Clinic") && told.names.len() == 1
        })
    })
    .await;
    assert!(held(&db).is_empty());
}

// spec: MPRC#versions
#[test]
fn one_that_would_not_understand_what_it_is_told_to_leave_out_is_not_directed() {
    assert!(!control::can_direct(2));
}

// spec: MPRC#excluded-interfaces
#[test]
fn what_an_earlier_form_was_told_to_leave_out_is_still_left_out() {
    let kept = r#"{"sealed":false,"begun":true,"own_networks":["fd12:3456:789a::/48"]}"#;
    let told: control::Told = serde_json::from_str(kept).unwrap();
    assert_eq!(
        told.container_networks,
        ["fd12:3456:789a::/48".parse::<IpNet>().unwrap()]
    );
}

// spec: MPRC#excluded-interfaces
// spec: LINUX#tailnet-interface
#[tokio::test(start_paused = true)]
async fn the_mesh_process_is_told_to_leave_the_tailnet_out() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    let tailnet = |address: &str| {
        let addresses = [address.parse().unwrap()].into();
        db.call(move |db| tailscale::addresses::replace(db, &addresses))
            .unwrap();
    };
    let told = |process: &StubMesh| {
        let told = process.now().told.unwrap_or_default();
        let addresses = told.tailnet_addresses.iter();
        addresses.map(IpAddr::to_string).collect::<Vec<_>>()
    };
    // What was reported before the runtime started stands from the first.
    tailnet("100.64.0.9");
    let events = new_event_channel();
    let around = Around {
        container_networks: vec!["fd12:3456:789a::/48".parse().unwrap()],
        ..Around::for_tests(&db, events)
    };
    let mesh = Mesh::new(process.clone(), around);
    let following = tokio::spawn(mesh.keep_running());
    until("it is told", || !told(&process).is_empty()).await;
    assert_eq!(told(&process), ["100.64.0.9"]);
    let networks = process.now().told.unwrap().container_networks;
    assert_eq!(networks, ["fd12:3456:789a::/48".parse::<IpNet>().unwrap()]);

    tailnet("fd7a:115c:a1e0::9");
    until("it is told of the change", || {
        told(&process) == ["fd7a:115c:a1e0::9"]
    })
    .await;

    // While it can't be read, the mesh process goes on by what it has.
    configure(&db, "UPDATE tailnet_addresses SET address = 'what'");
    sleep(Duration::from_secs(120)).await;
    assert_eq!(told(&process), ["fd7a:115c:a1e0::9"]);
    following.abort();
}

// spec: MPRC#reports
#[tokio::test(start_paused = true)]
async fn each_report_is_recorded_once_whoever_dies_in_between() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    let by = actor();
    process.change(|so| {
        so.report(Some((*by).clone()), MeshChange::SecretRotated);
        so.report(None, None::<MeshChange>);
        so.report(
            None,
            MeshChange::PrimaryIdentityChanged {
                node_id: "n".into(),
            },
        );
    });
    let kept = process.now().reports;
    let mut daemon = Daemon::start(&db, &process);
    assert_eq!(daemon.event().await, (MeshChange::SecretRotated, Some(by)));
    let (second, asked_by) = daemon.event().await;
    assert!(matches!(second, MeshChange::PrimaryIdentityChanged { .. }));
    assert_eq!(asked_by, None);
    until("they are taken", || process.now().reports.is_empty()).await;
    drop(daemon);

    // The daemon recorded them, and died before it said so.
    process.change(|so| so.reports.clone_from(&kept));
    let mut daemon = Daemon::start(&db, &process);
    until("they are taken again", || process.now().reports.is_empty()).await;
    assert!(daemon.has_no_event());

    // The numbers of another node's reports mean something else.
    process.change(|so| {
        so.series += 1;
        so.reports.clone_from(&kept);
    });
    assert_eq!(daemon.event().await.0, MeshChange::SecretRotated);
    let recorded: Vec<String> = db.call(|db| {
        let mut listed = db
            .conn
            .prepare("SELECT type FROM event_history ORDER BY event_id")
            .unwrap();
        let types = listed.query_map([], |r| r.get(0)).unwrap();
        types.collect::<rusqlite::Result<_>>().unwrap()
    });
    assert_eq!(
        recorded[..3],
        [
            "MeshSecretRotated",
            "MeshPrimaryIdentityChanged",
            "MeshSecretRotated"
        ]
    );
}

// spec: MPRC#reports
#[tokio::test(start_paused = true)]
async fn a_report_that_cannot_be_recorded_is_not_taken() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    process.change(|so| so.report(None, MeshChange::SecretRotated));
    let refuse = "CREATE TRIGGER refuse BEFORE INSERT ON event_history
                  BEGIN SELECT RAISE(ABORT, 'no room'); END";
    db.call(move |db| db.conn.execute_batch(refuse)).unwrap();
    let mut daemon = Daemon::start(&db, &process);
    until("it is up", || daemon.mesh.running().is_ok()).await;
    sleep(Duration::from_secs(300)).await;
    assert_eq!(process.now().reports.len(), 1);
    assert_eq!(db.call(store::taken).unwrap(), None);
    assert!(daemon.has_no_event());

    db.call(|db| db.conn.execute_batch("DROP TRIGGER refuse"))
        .unwrap();
    assert_eq!(daemon.event().await.0, MeshChange::SecretRotated);
    until("it is taken", || process.now().reports.is_empty()).await;
}

// spec: FLT#mesh-faults
#[tokio::test(start_paused = true)]
async fn the_faults_are_as_the_mesh_process_says_and_stay_while_it_cannot() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    let removal = |of: &str, state, signers| Removal {
        node: node(of, None),
        state,
        signers,
        signers_unlisted: 0,
        reason: Some(Reason::Revoked),
        keep: Vec::new(),
        undo: Vec::new(),
        choices_unlisted: 0,
    };
    let central = || node("signer", Some("Central"));
    process.change(|so| {
        so.conditions = control::Conditions {
            shared: vec![node("own", None)],
            pending: vec![removal("old", RemovalState::Pending, vec![central()])],
            removed: vec![removal(
                "own",
                RemovalState::Own,
                vec![central(), node("far", Some("Clinic"))],
            )],
            mixed: vec![
                node("canopy-a", Some("Canopy production")),
                node("canopy-b", Some("Canopy staging")),
            ],
            blocked: vec![Blocked {
                node: node("far", Some("Clinic")),
                address: "192.0.2.7:6374".into(),
            }],
            ..control::Conditions::default()
        };
    });
    let daemon = Daemon::start(&db, &process);
    until("the faults are held", || held(&db).len() == 5).await;
    let faults = held(&db);
    let subjects: Vec<_> = faults
        .iter()
        .map(|f| (f.0.as_str(), f.1.as_str()))
        .collect();
    assert_eq!(
        subjects,
        [
            ("mesh_environments_mixed", ""),
            ("mesh_identity_shared", "own"),
            ("mesh_port_blocked", "far"),
            ("mesh_removal_pending", "old"),
            ("mesh_removed", "own"),
        ]
    );
    let says = |n: usize, what: &str| assert!(faults[n].2.contains(what), "{}", faults[n].2);
    says(0, "Canopy production (canopy-a.mesh.internal)");
    says(0, "Canopy staging (canopy-b.mesh.internal)");
    says(0, "leave its mesh");
    says(1, "new identity");
    says(2, "Clinic (far.mesh.internal)");
    says(2, "192.0.2.7:6374");
    says(2, "UDP port 6374");
    says(2, "a version that this one cannot connect with");
    says(3, "Central (signer.mesh.internal)");
    says(3, "old.mesh.internal");
    says(3, "whatever it let in");
    says(
        4,
        "Central (signer.mesh.internal) and Clinic (far.mesh.internal)",
    );
    says(4, "only as a new node");

    // One that comes to hold differently says what it now is.
    process.change(|so| so.conditions.blocked[0].address = "192.0.2.8:6374".into());
    until("the fault says so", || {
        held(&db)[2].2.contains("192.0.2.8:6374")
    })
    .await;
    assert_eq!(held(&db).len(), 5);

    // One that has no room for them all has not said that the rest are over.
    // spec: MPRC#reports
    process.change(|so| {
        let so = &mut so.conditions;
        so.pending = vec![removal("other", RemovalState::Pending, vec![central()])];
        so.pending[0].signers_unlisted = 3;
        so.pending_unlisted = 1;
        so.blocked.clear();
        so.blocked_unlisted = 1;
        so.mixed_unlisted = 2;
    });
    until("the one that is named is held too", || held(&db).len() == 6).await;
    let faults = held(&db);
    let of = |n: usize| (faults[n].0.as_str(), faults[n].1.as_str());
    assert_eq!(of(2), ("mesh_port_blocked", "far"));
    assert_eq!(of(3), ("mesh_removal_pending", "old"));
    assert_eq!(of(4), ("mesh_removal_pending", "other"));
    assert!(faults[0].2.contains("(canopy-b.mesh.internal) and 2 more;"));
    assert!(
        faults[4]
            .2
            .starts_with("Central (signer.mesh.internal) and 3 more removed")
    );
    process.change(|so| {
        so.conditions.pending_unlisted = 0;
        so.conditions.blocked_unlisted = 0;
    });
    until("the others are over", || held(&db).len() == 4).await;

    // One that is gone, and stays gone, has not said that anything is over.
    process.change(|so| {
        so.running = None;
        so.conditions = control::Conditions::default();
        so.installed.1 = REVISION + 1;
    });
    until("it is out of reach", || held(&db).len() == 5).await;
    assert!(held(&db).iter().any(|f| f.0 == "mesh_unavailable"));
    assert!(daemon.mesh.running().is_err());
    let status = daemon.mesh.status().await.unwrap();
    assert_eq!(status["state"], "unavailable");
    let refused = daemon.mesh.ask("/mesh/nodes/list", Value::Null, None).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::MeshUnavailable);

    process.change(|so| {
        so.installed.1 = REVISION;
        so.running = None;
    });
    until("they clear", || held(&db).is_empty()).await;
    assert!(daemon.mesh.running().is_ok());
}

// spec: MPRC#unreadable-state
// spec: FLT#mesh-faults
#[tokio::test(start_paused = true)]
async fn what_cannot_be_read_is_named_and_says_nothing_of_the_rest() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    process.change(|so| so.conditions.shared = vec![node("own", None)]);
    let daemon = Daemon::start(&db, &process);
    until("a fault is held", || held(&db).len() == 1).await;
    process.change(|so| {
        so.conditions = control::Conditions::default();
        so.standing = Standing::Unreadable {
            file: "mesh.db".into(),
            problem: "it is damaged".into(),
        };
    });
    until("another is", || held(&db).len() == 2).await;
    let unreadable = held(&db)
        .into_iter()
        .find(|f| f.0 == "mesh_identity_unreadable");
    let (_, subject, description) = unreadable.unwrap();
    assert_eq!(subject, "mesh.db");
    assert!(description.contains("it is damaged"), "{description}");
    assert_eq!(daemon.mesh.status().await.unwrap()["state"], "unreadable");

    let discarded = daemon.mesh.ask("/mesh/discard", Value::Null, None).await;
    assert_eq!(discarded.unwrap(), json!({}));
    until("both clear", || held(&db).is_empty()).await;
}

// spec: MPRC#mesh-state-migrations
// spec: FLT#mesh-faults
#[tokio::test(start_paused = true)]
async fn an_unusable_state_has_a_fault_of_its_own() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    let daemon = Daemon::start(&db, &process);
    let kinds = |db: &DbHandle| -> Vec<(String, String)> {
        let mut kinds: Vec<_> = held(db).into_iter().map(|f| (f.0, f.1)).collect();
        kinds.sort();
        kinds
    };
    let unreadable = |file: &str| Standing::Unreadable {
        file: file.into(),
        problem: "it is damaged".into(),
    };
    let unusable = || Standing::Unusable {
        problem: "a later version wrote it".into(),
    };
    let of_state = ("mesh_identity_unreadable".to_owned(), "mesh.db".to_owned());
    let of_key = ("mesh_identity_unreadable".to_owned(), "a.key".to_owned());
    let of_use = ("mesh_state_unusable".to_owned(), String::new());

    process.change(|so| so.standing = unreadable("mesh.db"));
    until("the state is unreadable", || {
        kinds(&db) == [of_state.clone()]
    })
    .await;
    process.change(|so| so.standing = unusable());
    until("it is unusable", || kinds(&db) == [of_use.clone()]).await;
    let (_, _, description) = held(&db).remove(0);
    assert!(
        description.contains("a later version wrote it"),
        "{description}"
    );
    assert!(!description.contains("discard"), "{description}");
    assert_eq!(daemon.mesh.status().await.unwrap()["state"], "unusable");

    process.change(|so| so.standing = unreadable("a.key"));
    until("a key is unreadable", || kinds(&db) == [of_key.clone()]).await;
    // Nothing has been found out about the key since.
    process.change(|so| so.standing = unusable());
    until("both are held", || {
        kinds(&db) == [of_key.clone(), of_use.clone()]
    })
    .await;
    process.change(|so| so.standing = Standing::Running);
    until("both clear", || held(&db).is_empty()).await;
}

/// A process an operator or the package manager put in the place of another
/// answers on its own socket, so nothing breaks to say the first one has gone.
// spec: MPRC#versions
#[tokio::test(start_paused = true)]
async fn one_replaced_from_outside_is_followed_in_the_first_one_s_place() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    let daemon = Daemon::start(&db, &process);
    until("it is up", || daemon.mesh.running().is_ok()).await;
    let first = daemon.mesh.running().unwrap();

    process.change(|so| so.installed.0 = "9.9.9".into());
    MeshProcess::replace(&*process).await.unwrap();
    until("the one in its place is followed", || {
        daemon
            .mesh
            .running()
            .is_ok_and(|now| now.version == "9.9.9" && now.started_at != first.started_at)
    })
    .await;
}

// spec: MPRC#versions
#[tokio::test(start_paused = true)]
async fn only_one_that_cannot_be_directed_is_replaced_unasked() {
    for (revision, version, replaced) in [
        (REVISION, "0.1.0", false),
        (REVISION - 1, "0.1.0", true),
        (REVISION + 1, "9.0.0", true),
    ] {
        let (db, process) = (db(), Arc::new(StubMesh::default()));
        process.change(|so| {
            so.running = Some(Hello {
                version: version.into(),
                revision,
                started_at: Timestamp::UNIX_EPOCH,
                replaced_libraries: None,
            });
        });
        let mut daemon = Daemon::start(&db, &process);
        until("it is up", || daemon.mesh.running().is_ok()).await;
        let running = daemon.mesh.running().unwrap().version;
        let installed = daemon.mesh.installed().await.unwrap();
        if replaced {
            assert_eq!(running, installed);
            let event = MeshChange::ProcessReplaced {
                version: installed,
                previous_version: Some(version.into()),
            };
            assert_eq!(daemon.event().await, (event, None));
            continue;
        }
        assert_eq!(running, version);
        sleep(Duration::from_secs(300)).await;
        assert!(daemon.has_no_event());

        // spec: MSHM#replacing-the-mesh-process
        let answer = daemon.mesh.replace(&actor()).await.unwrap();
        assert_eq!(answer, json!({"version": installed}));
        assert_eq!(daemon.mesh.running().unwrap().version, installed);
        let (event, by) = daemon.event().await;
        assert!(matches!(event, MeshChange::ProcessReplaced { .. }));
        assert_eq!(by, Some(actor()));
        // The same version over again is not another.
        daemon.mesh.replace(&actor()).await.unwrap();
        assert!(daemon.has_no_event());
    }
}

// spec: MPRC#versions
// spec: MRLY#relaying
#[tokio::test(start_paused = true)]
async fn one_too_old_to_be_told_not_to_relay_is_replaced_and_told() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    db.call(|db| {
        store::set_relaying(
            db,
            RelayingParams {
                enabled: Some(false),
                limit: None,
            },
        )
    })
    .unwrap();
    process.change(|so| {
        so.running = Some(Hello {
            version: "0.1.0".into(),
            revision: REVISION - 1,
            started_at: Timestamp::UNIX_EPOCH,
            replaced_libraries: None,
        });
    });
    let daemon = Daemon::start(&db, &process);
    until("it is up", || daemon.mesh.running().is_ok()).await;
    let installed = daemon.mesh.installed().await.unwrap();
    assert_eq!(daemon.mesh.running().unwrap().version, installed);
    let told = process.now().told.expect("the one in its place is told");
    assert!(!told.relaying.enabled);
}

// spec: MPRC#direction
// spec: FLT#mesh-faults
#[tokio::test(start_paused = true)]
async fn while_the_relaying_setting_cannot_be_read_the_mesh_process_goes_by_what_it_has() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    let daemon = Daemon::start(&db, &process);
    until("it is up", || daemon.mesh.running().is_ok()).await;
    let off = json!({"enabled": false, "limit": 1_000_000});
    daemon.mesh.relay(off, &actor()).await.unwrap();
    let before = process.now().told.unwrap();
    assert!(!before.relaying.enabled);
    let started_at = process.now().running.unwrap().started_at;

    configure(&db, "UPDATE mesh_settings SET relays = 'unknown'");
    daemon.mesh.look_again();
    until("that is a fault", || {
        held(&db).iter().any(|f| f.0 == "mesh_unavailable")
    })
    .await;
    assert!(daemon.mesh.running().is_err());
    sleep(Duration::from_secs(300)).await;
    assert_eq!(process.now().told.unwrap(), before);
    assert_eq!(process.now().running.unwrap().started_at, started_at);

    configure(&db, "UPDATE mesh_settings SET relays = 0");
    daemon.mesh.look_again();
    until("the fault clears", || held(&db).is_empty()).await;
    assert_eq!(process.now().told.unwrap(), before);
}

// spec: MPRC#versions
#[tokio::test(start_paused = true)]
async fn an_installed_one_that_cannot_be_directed_is_left_running() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    process.change(|so| so.installed.1 = REVISION + 1);
    let daemon = Daemon::start(&db, &process);
    until("a fault is held", || held(&db).len() == 1).await;
    let started_at = process.now().running.unwrap().started_at;
    sleep(Duration::from_secs(600)).await;
    assert_eq!(process.now().running.unwrap().started_at, started_at);
    assert!(held(&db)[0].2.contains("cannot direct"));

    // spec: MSHM#replacing-the-mesh-process
    let refused = daemon.mesh.replace(&actor()).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::MeshUnavailable);
    assert!(refused.message.contains("cannot direct"), "{refused:?}");
}

/// Record what is linked to and exposed, as an operator has had it.
fn configure(db: &DbHandle, sql: &'static str) {
    db.call(move |db| db.conn.execute_batch(sql)).unwrap();
}

const FAR: &str = "7f0000000000000000000000000000000000000000000000000000000000000a";

/// A site service linked to a peer, and one that is exposed.
const LINKED_AND_EXPOSED: &str = "
    INSERT INTO site_services (name, created_at) VALUES ('central', 't'), ('files', 't');
    INSERT INTO site_service_endpoints
        (site_service, service_port, protocol, remote_host, remote_port, node_id)
    VALUES
        ('central', 80, 'tcp', 'far.mesh.internal', 8080,
         '7f0000000000000000000000000000000000000000000000000000000000000a'),
        ('files', 80, 'tcp', '192.0.2.4', 9000, NULL);
    INSERT INTO mesh_services
        (name, port, protocol, target_site, target_port, access, compression)
    VALUES ('files', 8080, 'tcp', 'files', 80, 'hosts', 1);";

// spec: MPRC#direction
#[tokio::test(start_paused = true)]
async fn the_mesh_process_is_told_what_is_exposed_and_what_is_linked() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    configure(&db, LINKED_AND_EXPOSED);
    let daemon = Daemon::start(&db, &process);
    until("it is told", || process.now().told.is_some()).await;
    let told = process.now().told.unwrap();
    assert_eq!(told.services[0].to, ["192.0.2.4:9000".parse().unwrap()]);
    assert!(told.services[0].outside);
    assert_eq!(told.links.len(), 1);
    assert_eq!(
        (told.links[0].node.as_str(), told.links[0].port),
        (FAR, 8080)
    );

    // spec: FLT#mesh-faults
    configure(
        &db,
        "UPDATE site_service_endpoints SET service_port = 81 WHERE site_service = 'files'",
    );
    daemon.mesh.look_again();
    until("the target is missing", || held(&db).len() == 1).await;
    let (kind, subject, description) = held(&db).remove(0);
    assert_eq!(
        (kind.as_str(), subject.as_str()),
        ("mesh_service_target_missing", "files")
    );
    assert!(
        description.contains("no tcp endpoint at port 80"),
        "{description}"
    );
    until("it goes nowhere", || {
        process
            .now()
            .told
            .is_some_and(|told| told.services[0].to.is_empty())
    })
    .await;
    configure(
        &db,
        "UPDATE site_service_endpoints SET service_port = 80 WHERE site_service = 'files'",
    );
    daemon.mesh.look_again();
    until("the target is back", || held(&db).is_empty()).await;
}

// spec: MPRC#direction
// spec: FLT#mesh-faults
#[tokio::test(start_paused = true)]
async fn while_the_services_cannot_be_read_the_mesh_process_goes_by_what_it_has() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    configure(&db, LINKED_AND_EXPOSED);
    let daemon = Daemon::start(&db, &process);
    until("it is told", || process.now().told.is_some()).await;
    let before = process.now().told.unwrap();
    configure(&db, "UPDATE mesh_services SET access = 'everyone'");
    daemon.mesh.look_again();
    until("that is a fault", || {
        held(&db).iter().any(|f| f.0 == "mesh_services_unreadable")
    })
    .await;
    sleep(Duration::from_secs(300)).await;
    assert_eq!(process.now().told.unwrap(), before);
    configure(&db, "UPDATE mesh_services SET access = 'all'");
    daemon.mesh.look_again();
    until("the fault clears", || held(&db).is_empty()).await;
}

// spec: SITE#endpoint-addressing
// spec: FLT#mesh-faults
#[tokio::test(start_paused = true)]
async fn what_is_found_of_links_and_the_log_wakes_the_runtime_and_is_a_fault() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    configure(&db, LINKED_AND_EXPOSED);
    let daemon = Daemon::start(&db, &process);
    until("something is found", || daemon.mesh.found().is_some()).await;
    daemon.mesh.tick_notify.notified().await;
    process.change(|so| {
        so.conditions.untrusted = [FAR.to_owned()].into();
        so.conditions.no_device = Some("there is no such device".into());
        so.conditions.log_failed = Some("it is damaged".into());
        so.conditions.refused = vec![control::RefusedLink {
            node: node(FAR, Some("Central")),
            port: 8080,
            protocol: seedling_protocol::mesh::services::Protocol::Tcp,
        }];
    });
    daemon.mesh.tick_notify.notified().await;
    let found = daemon.mesh.found().unwrap();
    assert!(found.untrusted.contains(FAR) && found.no_device.is_some());
    until("both are faults", || held(&db).len() == 2).await;
    let faults = held(&db);
    assert_eq!(faults[0].0, "mesh_connection_log_failed");
    assert_eq!(
        (faults[1].0.as_str(), faults[1].1.as_str()),
        ("site_service_endpoint_refused", "central")
    );
    assert!(faults[1].2.contains("Central"), "{}", faults[1].2);

    // One without a node says nothing of whom it trusts.
    process.change(|so| {
        so.conditions = control::Conditions::default();
        so.standing = Standing::Unusable {
            problem: "a later version wrote it".into(),
        };
    });
    until("it is unusable", || {
        held(&db).iter().any(|f| f.0 == "mesh_state_unusable")
    })
    .await;
    assert!(daemon.mesh.found().unwrap().untrusted.contains(FAR));
}

// spec: MPRC#connection-log-storage
// spec: BKP#connection-log-files
#[tokio::test(start_paused = true)]
async fn what_the_log_discards_is_recorded_once_and_is_no_fault_where_nothing_is_backed_up() {
    let (db, process) = (db(), Arc::new(StubMesh::default()));
    process.change(|so| {
        so.discards = Some(control::Discards {
            series: so.series,
            discarded: vec![control::Discarded {
                number: 3,
                oldest: Timestamp::UNIX_EPOCH,
                newest: Timestamp::now(),
            }],
        });
    });
    let _daemon = Daemon::start(&db, &process);
    until("they are taken", || process.now().discards.is_none()).await;
    let taken = Taken {
        series: 1,
        number: 3,
    };
    assert_eq!(db.call(store::discards_taken).unwrap(), Some(taken));
    let faults = db.call(|db| list_active_faults(db, None)).unwrap();
    assert!(faults.is_empty(), "{faults:?}");
}
