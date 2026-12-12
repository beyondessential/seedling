use std::sync::Arc;

use super::*;
use defs::resource::ResourceKind;

// spec: VOL#declaration
#[test]
fn volume_named() {
    let app = run_test_script_app(
        r#"
        let v = app.volume("data");
    "#,
    );
    let def = app.def.load();
    assert!(
        def.resources
            .keys()
            .any(|id| id.kind == ResourceKind::Volume && &*id.name == "data")
    );
}

// spec: VOL#declaration
#[test]
fn volume_anonymous_disallowed_at_top_level() {
    let (engine, mut scope, _app) =
        crate::setup_language(&crate::ScriptLimits::default(), Default::default())
            .expect("the scope builds");
    let result = super::run_script(&engine, &mut scope, r#"let v = app.volume();"#);
    assert!(
        result.is_err(),
        "anonymous volume at top level should error"
    );
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("action closures"),
        "error should mention action closures, got: {err}"
    );
}

// spec: VOL#storage-options
#[test]
fn volume_tmpfs() {
    let app = run_test_script_app(r#"let v = app.volume("cache").tmpfs();"#);
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Volume && &*id.name == "cache")
        .unwrap();
    if let defs::resource::Resource::Volume(vol) = &def.resources[id] {
        assert!(vol.def.lock().tmpfs);
    } else {
        panic!("expected Volume");
    }
}

// spec: VOL#storage-options
#[test]
fn volume_tmpfs_defaults_false() {
    let app = run_test_script_app(r#"let v = app.volume("data");"#);
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Volume && &*id.name == "data")
        .unwrap();
    if let defs::resource::Resource::Volume(vol) = &def.resources[id] {
        assert!(!vol.def.lock().tmpfs);
    } else {
        panic!("expected Volume");
    }
}

// spec: VOL#export
#[test]
fn volume_exported_marks_export() {
    let app = run_test_script_app(r#"let v = app.volume("pub").exported();"#);
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Volume && &*id.name == "pub")
        .unwrap();
    if let defs::resource::Resource::Volume(vol) = &def.resources[id] {
        assert!(vol.def.lock().exported.is_some());
    } else {
        panic!("expected Volume");
    }
}

// spec: VOL#export
#[test]
fn volume_exported_with_description() {
    let app = run_test_script_app(
        r#"let v = app.volume("pub").exported(#{ description: "public data" });"#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Volume && &*id.name == "pub")
        .unwrap();
    if let defs::resource::Resource::Volume(vol) = &def.resources[id] {
        let vdef = vol.def.lock();
        let export = vdef.exported.as_ref().expect("should be exported");
        assert_eq!(export.description.as_deref(), Some("public data"));
    } else {
        panic!("expected Volume");
    }
}

// spec: VOL#storage-options
#[test]
fn volume_readonly() {
    let app = run_test_script_app(
        r#"
        let v = app.volume("cfg").readonly();
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Volume && &*id.name == "cfg")
        .unwrap();
    if let defs::resource::Resource::Volume(vol) = &def.resources[id] {
        assert!(vol.def.lock().read_only);
    } else {
        panic!("expected Volume");
    }
}

fn owner_of(source: &str, name: &str) -> crate::system::volume_store::VolumeOwner {
    let app = run_test_script_app(source);
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Volume && *id.name == name)
        .unwrap();
    match &def.resources[id] {
        defs::resource::Resource::Volume(vol) => vol.def.lock().owner,
        _ => panic!("expected Volume"),
    }
}

fn script_err(source: &str) -> String {
    let (engine, mut scope, _app) =
        crate::setup_language(&crate::ScriptLimits::default(), Default::default())
            .expect("the scope builds");
    super::run_script(&engine, &mut scope, source)
        .expect_err("the script throws")
        .to_string()
}

// spec: VOL#ownership
#[test]
fn volume_owner_defaults_to_root() {
    let owner = owner_of(r#"app.volume("cfg");"#, "cfg");
    assert_eq!((owner.uid, owner.gid), (0, 0));
}

// spec: VOL#ownership
#[test]
fn volume_owner_with_only_a_uid_takes_it_as_the_group() {
    let owner = owner_of(r#"app.volume("cfg").owner(10001);"#, "cfg");
    assert_eq!((owner.uid, owner.gid), (10001, 10001));
}

// spec: VOL#ownership
#[test]
fn volume_owner_with_a_uid_and_gid() {
    let owner = owner_of(r#"app.volume("cfg").owner(10001, 20);"#, "cfg");
    assert_eq!((owner.uid, owner.gid), (10001, 20));
}

// spec: VOL#ownership
#[test]
fn volume_owner_last_call_wins() {
    let owner = owner_of(r#"app.volume("cfg").owner(1).owner(65535, 0);"#, "cfg");
    assert_eq!((owner.uid, owner.gid), (65535, 0));
}

// spec: VOL#ownership
#[test]
fn volume_owner_outside_the_mapped_ids_throws() {
    for call in [
        "owner(65536)",
        "owner(-1)",
        "owner(1, 65536)",
        "owner(1, -1)",
        "owner(65536, 1)",
    ] {
        let err = script_err(&format!(r#"app.volume("cfg").{call};"#));
        assert!(
            err.contains("between 0 and 65535"),
            "{call} should name the range, got: {err}"
        );
    }
}

// spec: VOL#ownership
// spec: APP#static-resource-immutability
#[test]
fn frozen_static_volume_owner_cannot_be_changed_in_action() {
    let msg = run_action_err(
        r#"
        let v = app.volume("data");
        app.on_action("goo", |rt, _param| {
            app.volume("data").owner(10001);
        });
    "#,
        "goo",
    );
    assert!(
        msg.contains("cannot modify") || msg.contains("static"),
        "error should mention immutability, got: {msg}"
    );
}

// spec: VOL#declared-file-writes
#[test]
fn volume_write() {
    let app = run_test_script_app(
        r#"
        let v = app.volume("cfg");
        v.write("/app.conf", "key=value");
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Volume && &*id.name == "cfg")
        .unwrap();
    if let defs::resource::Resource::Volume(vol) = &def.resources[id] {
        let vol_def = vol.def.lock();
        assert_eq!(vol_def.writes.len(), 1);
        assert_eq!(vol_def.writes[0], ("/app.conf".into(), "key=value".into()));
    } else {
        panic!("expected Volume");
    }
}

// spec: VOL#write-paths
#[test]
fn volume_write_rejects_path_traversal() {
    let _ = run_test_script_err(
        r#"
        let v = app.volume("cfg");
        v.write("/../etc/passwd", "evil");
    "#,
    );
}

// spec: VOL#write-paths
#[test]
fn volume_write_rejects_dotdot_escape() {
    let _ = run_test_script_err(
        r#"
        let v = app.volume("cfg");
        v.write("/sub/../../escape", "evil");
    "#,
    );
}

// spec: VOL#write-paths
#[test]
fn volume_write_rejects_relative_path() {
    let _ = run_test_script_err(
        r#"
        let v = app.volume("cfg");
        v.write("relative.conf", "data");
    "#,
    );
}

// spec: VOL#write-paths
#[test]
fn volume_write_rejects_null_bytes() {
    let _ = run_test_script_err(
        r#"
        let v = app.volume("cfg");
        v.write("/app\0.conf", "data");
    "#,
    );
}

// spec: VOL#write-paths
#[test]
fn volume_write_rejects_root() {
    let _ = run_test_script_err(
        r#"
        let v = app.volume("cfg");
        v.write("/", "data");
    "#,
    );
}

// spec: VOL#write-paths
#[test]
fn volume_write_rejects_dotdot_to_root() {
    let _ = run_test_script_err(
        r#"
        let v = app.volume("cfg");
        v.write("/foo/..", "data");
    "#,
    );
}

// spec: VOL#write-paths
#[test]
fn volume_write_accepts_nested_paths() {
    run_test_script_app(
        r#"
        let v = app.volume("cfg");
        v.write("/app.conf", "key=value");
        v.write("/sub/dir/file.txt", "nested");
        v.write("/a/b/c/d.yaml", "deep");
    "#,
    );
}

// spec: VOL#declared-file-writes
#[test]
fn volume_write_multiple() {
    let app = run_test_script_app(
        r#"
        let v = app.volume("cfg");
        v.write("/a.conf", "aaa");
        v.write("/b.conf", "bbb");
    "#,
    );
    let def = app.def.load();
    let id = def
        .resources
        .keys()
        .find(|id| id.kind == ResourceKind::Volume && &*id.name == "cfg")
        .unwrap();
    if let defs::resource::Resource::Volume(vol) = &def.resources[id] {
        let vol_def = vol.def.lock();
        assert_eq!(vol_def.writes.len(), 2);
    } else {
        panic!("expected Volume");
    }
}

// spec: VOL#external-volumes
#[test]
fn external_volume_creates_resource() {
    let app = run_test_script_app(
        r#"
        let v = app.external_volume("pg-socket");
    "#,
    );
    let def = app.def.load();
    assert!(
        def.resources
            .keys()
            .any(|id| id.kind == ResourceKind::ExternalVolume && &*id.name == "pg-socket")
    );
}

// spec: VOL#external-volumes
#[test]
fn external_volume_can_be_mounted() {
    run_test_script_app(
        r#"
        let evol = app.external_volume("shared");
        app.deployment("web")
            .image("docker.io/library/nginx:latest")
            .mount("/shared", evol);
    "#,
    );
}

// ---------------------------------------------------------------------------
// Anonymous volume naming in action closures
// ---------------------------------------------------------------------------

fn run_action_with_volumes(
    script: &str,
    action_name: &str,
) -> crate::runtime::desired::OperationProgress {
    use crate::runtime::barrier::replay::OperationResult;

    let progress = Arc::new(parking_lot::RwLock::new(None));
    let result = run_action_with(
        script,
        &[],
        action_name,
        None,
        ActionHooks {
            active_progress: Some(Arc::clone(&progress)),
            ..Default::default()
        },
    );

    // The action should complete (no barriers in these tests).
    assert!(
        matches!(result, OperationResult::Completed),
        "expected Completed, got {result:?}"
    );

    progress.read().clone().expect("progress should be set")
}

// spec: APP#anonymous-resources
#[test]
fn anon_volume_in_action_gets_seedling_prefix() {
    let progress = run_action_with_volumes(
        r#"
        app.on_action("goo", |rt, _param| {
            let vol = app.volume();
            let j = app.job().image("docker.io/library/busybox:latest").mount("/data", vol);
            rt.start(j);
        });
    "#,
        "goo",
    );

    // The dynamic defs should contain the anonymous job.
    assert!(
        !progress.dynamic_defs.is_empty(),
        "expected dynamic defs from anonymous job"
    );

    // Check that the anonymous volume got a seedling-anon- prefixed name
    // by examining the job's container spec through the captured resource.
    for resource in progress.dynamic_defs.values() {
        if let defs::resource::Resource::Job(job) = resource {
            let def = job.def.lock();
            let pod = def.pod.lock();
            let container = pod.container.lock();
            for vm in container.volume_mounts.values() {
                if let defs::container::VolumeMount::Volume(v) = vm {
                    assert!(v.name.is_none(), "anonymous volume should have no BSL name");
                    let anon_id = v
                        .anon_id
                        .as_ref()
                        .expect("anonymous volume should have anon_id");
                    assert!(
                        anon_id.starts_with("seedling-anon-"),
                        "anon_id should start with seedling-anon-, got: {anon_id}"
                    );
                }
            }
        }
    }
}

// spec: APP#anonymous-resources
#[test]
fn shared_anon_volume_same_id_across_containers() {
    let progress = run_action_with_volumes(
        r#"
        app.on_action("goo", |rt, _param| {
            let vol = app.volume();
            vol.write("/config.txt", "hello");
            let j1 = app.job().image("docker.io/library/busybox:latest").mount("/a", vol);
            let j2 = app.job().image("docker.io/library/busybox:latest").mount("/b", vol);
            rt.start(j1);
            rt.start(j2);
        });
    "#,
        "goo",
    );

    // Collect the anon_ids from all volume mounts across all dynamic resources.
    let mut anon_ids: Vec<String> = Vec::new();
    for resource in progress.dynamic_defs.values() {
        if let defs::resource::Resource::Job(job) = resource {
            let def = job.def.lock();
            let pod = def.pod.lock();
            let container = pod.container.lock();
            for vm in container.volume_mounts.values() {
                if let defs::container::VolumeMount::Volume(v) = vm
                    && let Some(id) = &v.anon_id
                {
                    anon_ids.push(id.clone());
                }
            }
        }
    }

    assert_eq!(
        anon_ids.len(),
        2,
        "expected 2 volume mounts, got {anon_ids:?}"
    );
    assert_eq!(
        anon_ids[0], anon_ids[1],
        "same Volume object mounted on different containers should have the same anon_id"
    );
}

// spec: APP#anonymous-resources
#[test]
fn distinct_anon_volumes_get_distinct_ids() {
    let progress = run_action_with_volumes(
        r#"
        app.on_action("goo", |rt, _param| {
            let vol1 = app.volume();
            let vol2 = app.volume();
            let j = app.job().image("docker.io/library/busybox:latest").mount("/a", vol1).mount("/b", vol2);
            rt.start(j);
        });
    "#,
        "goo",
    );

    let mut anon_ids: Vec<String> = Vec::new();
    for resource in progress.dynamic_defs.values() {
        if let defs::resource::Resource::Job(job) = resource {
            let def = job.def.lock();
            let pod = def.pod.lock();
            let container = pod.container.lock();
            for vm in container.volume_mounts.values() {
                if let defs::container::VolumeMount::Volume(v) = vm
                    && let Some(id) = &v.anon_id
                {
                    anon_ids.push(id.clone());
                }
            }
        }
    }

    assert_eq!(
        anon_ids.len(),
        2,
        "expected 2 volume mounts, got {anon_ids:?}"
    );
    assert_ne!(
        anon_ids[0], anon_ids[1],
        "different Volume objects should get different anon_ids"
    );
}

// spec: APP#anonymous-resources
#[test]
fn anon_volume_writes_preserved_through_action() {
    let progress = run_action_with_volumes(
        r#"
        app.on_action("goo", |rt, _param| {
            let vol = app.volume();
            vol.write("/init.sql", "CREATE TABLE t;");
            vol.write("/seed.sql", "INSERT INTO t VALUES (1);");
            let j = app.job().image("docker.io/library/busybox:latest").mount("/docker-entrypoint-initdb.d", vol);
            rt.start(j);
        });
    "#,
        "goo",
    );

    let mut found_writes = false;
    for resource in progress.dynamic_defs.values() {
        if let defs::resource::Resource::Job(job) = resource {
            let def = job.def.lock();
            let pod = def.pod.lock();
            let container = pod.container.lock();
            for vm in container.volume_mounts.values() {
                if let defs::container::VolumeMount::Volume(v) = vm {
                    let vol_def = v.def.lock();
                    assert_eq!(vol_def.writes.len(), 2);
                    assert_eq!(vol_def.writes[0].0, "/init.sql");
                    assert_eq!(vol_def.writes[0].1, "CREATE TABLE t;");
                    assert_eq!(vol_def.writes[1].0, "/seed.sql");
                    assert_eq!(vol_def.writes[1].1, "INSERT INTO t VALUES (1);");
                    found_writes = true;
                }
            }
        }
    }
    assert!(found_writes, "should have found volume with writes");
}

// ---------------------------------------------------------------------------
// Operation-scoped external volume bindings
// ---------------------------------------------------------------------------

// spec: VOL#external-volumes
#[test]
fn external_volume_in_action_picks_up_operation_binding() {
    use crate::defs::container::VolumeMount;
    use crate::defs::volume::OperationVolumeBinding;
    use std::collections::HashMap;
    use std::path::PathBuf;

    let (engine, mut scope, app, ast) = run_test_script(
        r#"
        app.on_action("backup", |rt, _param| {
            let vol = app.external_volume("op-src-vol");
            let j = app.job().image("docker.io/library/busybox:latest").mount("/src", vol);
            rt.start(j);
        });
    "#,
    );

    let log = crate::runtime::barrier::replay::InMemoryActionLog::new();
    let progress = Arc::new(parking_lot::RwLock::new(None));

    // Populate the operation-scoped binding before running the action.
    let mut bindings = HashMap::new();
    bindings.insert(
        "op-src-vol".to_string(),
        OperationVolumeBinding {
            host_path: PathBuf::from("/btrfs/snapshots/abc123"),
            read_only: true,
        },
    );
    let result = crate::runtime::barrier::replay::run_operation(
        super::action_context(
            &engine,
            &ast,
            &app,
            "backup",
            &log,
            Arc::new(crate::runtime::TestWorldOracle::new()),
            ActionHooks {
                active_progress: Some(Arc::clone(&progress)),
                operation_volume_bindings: bindings,
                ..Default::default()
            },
        ),
        &mut scope,
    );

    assert!(
        matches!(
            result,
            crate::runtime::barrier::replay::OperationResult::Completed
                | crate::runtime::barrier::replay::OperationResult::Suspended(_)
        ),
        "expected Completed or Suspended, got {result:?}"
    );

    let prog = progress.read().clone().expect("progress should be set");
    for resource in prog.dynamic_defs.values() {
        if let defs::resource::Resource::Job(job) = resource {
            let def = job.def.lock();
            let pod = def.pod.lock();
            let container = pod.container.lock();
            for vm in container.volume_mounts.values() {
                if let VolumeMount::ExternalVolume(ev) = vm {
                    let binding = ev
                        .operation_binding
                        .as_ref()
                        .expect("operation_binding should be set for op-src-vol");
                    assert_eq!(
                        binding.host_path,
                        PathBuf::from("/btrfs/snapshots/abc123"),
                        "host_path should match injected binding"
                    );
                    assert!(binding.read_only, "read_only should be true");
                    return;
                }
            }
        }
    }
    panic!("expected Job with ExternalVolume mount in dynamic defs");
}

// spec: VOL#external-volumes
#[test]
fn external_volume_without_binding_has_no_operation_binding() {
    use crate::defs::container::VolumeMount;

    let progress = run_action_with_volumes(
        r#"
        app.on_action("no-binding", |rt, _param| {
            let vol = app.external_volume("static-vol");
            let j = app.job().image("docker.io/library/busybox:latest").mount("/mnt", vol);
            rt.start(j);
        });
    "#,
        "no-binding",
    );

    for resource in progress.dynamic_defs.values() {
        if let defs::resource::Resource::Job(job) = resource {
            let def = job.def.lock();
            let pod = def.pod.lock();
            let container = pod.container.lock();
            for vm in container.volume_mounts.values() {
                if let VolumeMount::ExternalVolume(ev) = vm {
                    assert!(
                        ev.operation_binding.is_none(),
                        "ExternalVolume without injected binding should have no operation_binding"
                    );
                    return;
                }
            }
        }
    }
    panic!("expected Job with ExternalVolume mount in dynamic defs");
}

// spec: VOL#external-volumes
#[test]
fn operation_bindings_cleared_after_guard_drops() {
    use crate::defs::volume::OperationVolumeBinding;
    use crate::runtime::barrier::runtime::{
        get_operation_volume_binding, set_operation_volume_bindings,
    };
    use std::collections::HashMap;
    use std::path::PathBuf;

    let mut bindings = HashMap::new();
    bindings.insert(
        "temp-vol".to_string(),
        OperationVolumeBinding {
            host_path: PathBuf::from("/tmp/snapshot"),
            read_only: false,
        },
    );
    set_operation_volume_bindings(bindings);
    assert!(
        get_operation_volume_binding("temp-vol").is_some(),
        "binding should be present after set"
    );

    {
        let _guard = crate::runtime::barrier::runtime::ActionClosureGuard::new(
            std::sync::Arc::new(arc_swap::ArcSwap::new(std::sync::Arc::new(
                crate::defs::app::AppDef::default(),
            ))),
            String::new(),
            std::collections::HashMap::new(),
        );
        // Guard replaces bindings with empty map on construction.
        assert!(
            get_operation_volume_binding("temp-vol").is_none(),
            "guard should replace bindings with its own map on construction"
        );
    }
    // After drop, bindings are cleared.
    assert!(
        get_operation_volume_binding("temp-vol").is_none(),
        "bindings should be cleared after guard drops"
    );
}

// spec: APP#named-resources
// spec: APP#static-resource-immutability
#[test]
fn frozen_static_volume_cannot_be_modified_in_action() {
    let msg = run_action_err(
        r#"
        let v = app.volume("data");
        app.on_action("goo", |rt, _param| {
            app.volume("data").write("/x", "y");
        });
    "#,
        "goo",
    );
    assert!(
        msg.contains("cannot modify") || msg.contains("static"),
        "error should mention immutability, got: {msg}"
    );
}

// spec: APP#static-resource-immutability
#[test]
fn captured_static_volume_cannot_be_modified_in_action() {
    use crate::runtime::barrier::replay::OperationResult;

    let (result, app) = run_action_on(
        r#"
        let vol = app.volume("foo");
        vol.write("/outside", "content");
        app.on_action("act", |_rt, _param| {
            vol.write("/inside", "content");
        });
    "#,
        &[],
        "act",
        None,
        ActionHooks::default(),
    );

    match result {
        OperationResult::Failed(e) => {
            let msg = e.to_string();
            assert!(
                msg.contains("cannot modify") || msg.contains("static"),
                "error should mention immutability, got: {msg}"
            );
        }
        other => panic!("expected Failed for captured static volume write, got {other:?}"),
    }

    // The static-context write outside the action must still take effect.
    let def = app.def.load();
    let vol_def = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Volume(v)
                if v.name.as_deref().map(|n| n.as_str()) == Some("foo") =>
            {
                Some(v.def.lock().clone())
            }
            _ => None,
        })
        .expect("foo volume should exist");
    assert_eq!(
        vol_def.writes,
        vec![("/outside".to_owned(), bytes::Bytes::from_static(b"content"))],
        "static-context write should be present, /inside must not be persisted"
    );
}

// ---------------------------------------------------------------------------
// rt.write — runtime-time write to a volume
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct RecordedWrite {
    pub target: crate::runtime::barrier::VolumeWriteTarget,
    pub path: String,
    pub contents: Vec<u8>,
}

#[derive(Default)]
pub(super) struct RecordingVolumeWriter {
    pub writes: parking_lot::Mutex<Vec<RecordedWrite>>,
    /// What the host's external volume mappings say each name resolves to.
    pub mappings: parking_lot::Mutex<
        std::collections::HashMap<String, crate::runtime::barrier::ResolvedExternalWrite>,
    >,
}

impl crate::runtime::barrier::VolumeWriter for RecordingVolumeWriter {
    fn write(
        &self,
        _app: &str,
        target: crate::runtime::barrier::VolumeWriteTarget,
        path: &str,
        contents: &[u8],
    ) -> Result<(), String> {
        self.writes.lock().push(RecordedWrite {
            target,
            path: path.to_owned(),
            contents: contents.to_vec(),
        });
        Ok(())
    }

    fn resolve_external(
        &self,
        _app: &str,
        name: &str,
    ) -> Result<Option<crate::runtime::barrier::ResolvedExternalWrite>, String> {
        Ok(self.mappings.lock().get(name).cloned())
    }
}

fn run_action_with_writer(
    script: &str,
    action_name: &str,
    writer: Arc<RecordingVolumeWriter>,
    log: &crate::runtime::barrier::replay::InMemoryActionLog,
) -> crate::runtime::barrier::replay::OperationResult {
    run_action_with_writer_in(script, &[], action_name, writer, log)
}

pub(super) fn run_action_with_writer_in(
    script: &str,
    files: &[(&str, &[u8])],
    action_name: &str,
    writer: Arc<RecordingVolumeWriter>,
    log: &crate::runtime::barrier::replay::InMemoryActionLog,
) -> crate::runtime::barrier::replay::OperationResult {
    run_action_with(
        script,
        files,
        action_name,
        Some(log),
        ActionHooks {
            volume_writer: Some(writer as Arc<dyn crate::runtime::barrier::VolumeWriter>),
            ..Default::default()
        },
    )
}

// spec: RT#volume-writes
#[test]
fn rt_write_named_volume_invokes_writer() {
    use crate::runtime::barrier::VolumeWriteTarget;
    use crate::runtime::barrier::replay::{InMemoryActionLog, OperationResult};

    let writer = Arc::new(RecordingVolumeWriter::default());
    let log = InMemoryActionLog::new();
    let result = run_action_with_writer(
        r#"
        let cfg = app.volume("cfg");
        app.on_action("seed", |rt, _param| {
            rt.write(cfg, "/etc/app.conf", "key=value");
        });
        "#,
        "seed",
        Arc::clone(&writer),
        &log,
    );
    assert!(matches!(result, OperationResult::Completed));

    let writes = writer.writes.lock().clone();
    assert_eq!(writes.len(), 1);
    let w = &writes[0];
    assert_eq!(w.path, "/etc/app.conf");
    assert_eq!(w.contents, b"key=value");
    match &w.target {
        VolumeWriteTarget::NamedVolume { name, tmpfs, .. } => {
            assert_eq!(name, "cfg");
            assert!(!tmpfs);
        }
        other => panic!("expected NamedVolume, got {other:?}"),
    }
}

// spec: RT#volume-writes
#[test]
fn rt_write_anonymous_volume_invokes_writer() {
    use crate::runtime::barrier::VolumeWriteTarget;
    use crate::runtime::barrier::replay::{InMemoryActionLog, OperationResult};

    let writer = Arc::new(RecordingVolumeWriter::default());
    let log = InMemoryActionLog::new();
    let result = run_action_with_writer(
        r#"
        app.on_action("seed", |rt, _param| {
            let scratch = app.volume();
            rt.write(scratch, "/work/note", "hi");
        });
        "#,
        "seed",
        Arc::clone(&writer),
        &log,
    );
    assert!(matches!(result, OperationResult::Completed));

    let writes = writer.writes.lock().clone();
    assert_eq!(writes.len(), 1);
    match &writes[0].target {
        VolumeWriteTarget::AnonymousVolume { anon_id, tmpfs, .. } => {
            assert!(anon_id.starts_with("seedling-anon-"));
            assert!(!tmpfs);
        }
        other => panic!("expected AnonymousVolume, got {other:?}"),
    }
}

/// The owner each `rt.write` in `script`'s `seed` action is told to give
/// its file, in the order of the writes.
fn rt_write_owners(script: &str) -> Vec<(u32, u32)> {
    use crate::runtime::barrier::replay::{InMemoryActionLog, OperationResult};

    let writer = Arc::new(RecordingVolumeWriter::default());
    writer.mappings.lock().insert(
        "incoming".to_owned(),
        crate::runtime::barrier::ResolvedExternalWrite {
            host_path: "/srv/incoming".into(),
            read_only: false,
        },
    );
    let result = run_action_with_writer(
        script,
        "seed",
        Arc::clone(&writer),
        &InMemoryActionLog::new(),
    );
    assert!(matches!(result, OperationResult::Completed), "{result:?}");
    writer
        .writes
        .lock()
        .iter()
        .map(|w| {
            let owner = w.target.owner();
            (owner.uid, owner.gid)
        })
        .collect()
}

// spec: RT#volume-writes
// spec: VOL#ownership
#[test]
fn rt_write_gives_the_file_its_volumes_owner() {
    let owners = rt_write_owners(
        r#"
        let cfg = app.volume("cfg").owner(10001, 20);
        let plain = app.volume("plain");
        let incoming = app.external_volume("incoming");
        app.on_action("seed", |rt, _param| {
            rt.write(cfg, "/a", "x");
            rt.write(app.volume().owner(10002), "/b", "x");
            rt.write(plain, "/c", "x");
            rt.write(incoming, "/d", "x");
        });
        "#,
    );
    assert_eq!(owners, [(10001, 20), (10002, 10002), (0, 0), (0, 0)]);
}

// spec: RT#volume-writes
#[test]
fn rt_write_tmpfs_volume_is_allowed() {
    use crate::runtime::barrier::VolumeWriteTarget;
    use crate::runtime::barrier::replay::{InMemoryActionLog, OperationResult};

    let writer = Arc::new(RecordingVolumeWriter::default());
    let log = InMemoryActionLog::new();
    let result = run_action_with_writer(
        r#"
        let scratch = app.volume("scratch").tmpfs();
        app.on_action("seed", |rt, _param| {
            rt.write(scratch, "/note", "ephemeral");
        });
        "#,
        "seed",
        Arc::clone(&writer),
        &log,
    );
    assert!(matches!(result, OperationResult::Completed));

    let writes = writer.writes.lock().clone();
    assert_eq!(writes.len(), 1);
    match &writes[0].target {
        VolumeWriteTarget::NamedVolume { tmpfs, .. } => assert!(tmpfs),
        other => panic!("expected NamedVolume tmpfs, got {other:?}"),
    }
}

// spec: RT#volume-writes
// `/../escape` leaves the volume, so it is still refused — what changed is
// that the rule is about escaping the root rather than about the `..`
// component appearing at all, so the message says so.
#[test]
fn rt_write_rejects_path_traversal() {
    use crate::runtime::barrier::replay::{InMemoryActionLog, OperationResult};

    let writer = Arc::new(RecordingVolumeWriter::default());
    let log = InMemoryActionLog::new();
    let result = run_action_with_writer(
        r#"
        let cfg = app.volume("cfg");
        app.on_action("seed", |rt, _param| {
            rt.write(cfg, "/../escape", "evil");
        });
        "#,
        "seed",
        Arc::clone(&writer),
        &log,
    );
    match result {
        OperationResult::Failed(e) => {
            let msg = e.to_string();
            assert!(
                msg.contains("escape the volume root"),
                "error should say the path escapes the root, got: {msg}"
            );
        }
        other => panic!("expected Failed for path traversal, got {other:?}"),
    }
    assert!(writer.writes.lock().is_empty());
}

/// Runs `script`'s `seed` action against a writer that maps the external
/// volume `incoming` to `/srv/incoming`, read-only if `read_only`.
fn seed_with_incoming_mapped(
    script: &str,
    mapping: Option<crate::runtime::barrier::ResolvedExternalWrite>,
) -> (
    crate::runtime::barrier::replay::OperationResult,
    Vec<RecordedWrite>,
) {
    let writer = Arc::new(RecordingVolumeWriter::default());
    if let Some(mapping) = mapping {
        writer
            .mappings
            .lock()
            .insert("incoming".to_owned(), mapping);
    }
    let log = crate::runtime::barrier::replay::InMemoryActionLog::new();
    let result = run_action_with_writer(script, "seed", Arc::clone(&writer), &log);
    let writes = writer.writes.lock().clone();
    (result, writes)
}

const SEED_INTO_INCOMING: &str = r#"
    let incoming = app.external_volume("incoming");
    app.on_action("seed", |rt, _param| {
        rt.write(incoming, "/hello", "world");
    });
"#;

// spec: RT#volume-writes
#[test]
fn rt_write_accepts_an_external_volume_the_host_maps() {
    use crate::runtime::barrier::{
        ResolvedExternalWrite, VolumeWriteTarget, replay::OperationResult,
    };

    let (result, writes) = seed_with_incoming_mapped(
        SEED_INTO_INCOMING,
        Some(ResolvedExternalWrite {
            host_path: "/srv/incoming".into(),
            read_only: false,
        }),
    );
    assert!(matches!(result, OperationResult::Completed), "{result:?}");
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].path, "/hello");
    assert_eq!(writes[0].contents, b"world");
    match &writes[0].target {
        VolumeWriteTarget::ExternalBound { host_path } => {
            assert_eq!(host_path, std::path::Path::new("/srv/incoming"));
        }
        other => panic!("expected ExternalBound, got {other:?}"),
    }
}

// spec: RT#volume-writes
#[test]
fn rt_write_throws_for_an_external_volume_that_resolves_to_nothing() {
    use crate::runtime::barrier::replay::OperationResult;

    let (result, writes) = seed_with_incoming_mapped(SEED_INTO_INCOMING, None);
    match result {
        OperationResult::Failed(e) => {
            assert!(e.to_string().contains("resolves to nothing"), "{e}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(writes.is_empty());
}

// spec: RT#volume-writes
#[test]
fn rt_write_throws_for_a_read_only_external_volume_mapping() {
    use crate::runtime::barrier::{ResolvedExternalWrite, replay::OperationResult};

    let (result, writes) = seed_with_incoming_mapped(
        SEED_INTO_INCOMING,
        Some(ResolvedExternalWrite {
            host_path: "/srv/incoming".into(),
            read_only: true,
        }),
    );
    match result {
        OperationResult::Failed(e) => assert!(e.to_string().contains("read-only"), "{e}"),
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(writes.is_empty());
}

// spec: RT#volume-writes
#[test]
fn rt_write_throws_for_a_volume_declared_read_only() {
    use crate::runtime::barrier::replay::{InMemoryActionLog, OperationResult};

    let writer = Arc::new(RecordingVolumeWriter::default());
    let result = run_action_with_writer(
        r#"
        let cfg = app.volume("cfg").readonly();
        app.on_action("seed", |rt, _param| {
            rt.write(cfg, "/etc/app.conf", "key=value");
        });
        "#,
        "seed",
        Arc::clone(&writer),
        &InMemoryActionLog::new(),
    );
    match result {
        OperationResult::Failed(e) => assert!(e.to_string().contains("read-only"), "{e}"),
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(writer.writes.lock().is_empty());
}

// spec: RT#volume-writes
#[test]
fn rt_write_outside_action_is_script_error() {
    let result = std::panic::catch_unwind(|| {
        let _ = run_test_script_app(
            r#"
            let cfg = app.volume("cfg");
            rt.write(cfg, "/foo", "bar");
            "#,
        );
    });
    assert!(
        result.is_err(),
        "rt.write at top level must error during script eval"
    );
}

// spec: CONST#idle-command
#[test]
fn idle_cmd_constant_usable_as_command() {
    let app = run_test_script_app(
        r#"
        app.deployment("idle-host")
            .image("docker.io/library/busybox:latest")
            .command(IDLE_CMD);
        "#,
    );
    let def = app.def.load();
    let dep = def
        .resources
        .values()
        .find_map(|r| match r {
            defs::resource::Resource::Deployment(d) if &*d.name == "idle-host" => Some(d.clone()),
            _ => None,
        })
        .expect("idle-host deployment");
    let pod = dep.def.lock().pod.clone();
    let cmd = pod.lock().container.lock().command.clone();
    assert_eq!(
        cmd,
        Some(vec![
            "sh".to_owned(),
            "-c".to_owned(),
            "trap 'exit 0' TERM INT; sleep infinity & wait".to_owned()
        ]),
        "IDLE_CMD must wire through to the container command"
    );
}

// spec: RT#volume-writes, SUSP#side-effecting-calls
#[test]
fn rt_write_skipped_on_replay() {
    use crate::runtime::barrier::CallKind;
    use crate::runtime::barrier::replay::{ActionLog, InMemoryActionLog, OperationResult};

    let writer = Arc::new(RecordingVolumeWriter::default());
    let log = InMemoryActionLog::new();
    let script = r#"
        let cfg = app.volume("cfg");
        app.on_action("seed", |rt, _param| {
            rt.write(cfg, "/a.conf", "first");
        });
    "#;

    let result = run_action_with_writer(script, "seed", Arc::clone(&writer), &log);
    assert!(matches!(result, OperationResult::Completed));
    assert_eq!(writer.writes.lock().len(), 1);

    let entries = log.load().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].call_kind, CallKind::Write);
    assert_eq!(entries[0].extra.as_deref(), Some("/a.conf"));

    // Second pass on the same log: the write must NOT be re-issued.
    let result2 = run_action_with_writer(script, "seed", Arc::clone(&writer), &log);
    assert!(matches!(result2, OperationResult::Completed));
    assert_eq!(
        writer.writes.lock().len(),
        1,
        "rt.write must be at-most-once across replays"
    );
}
