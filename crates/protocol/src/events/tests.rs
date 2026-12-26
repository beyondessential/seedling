use serde_json::{Value, json};

use super::*;
use crate::names::{AppVolumeName, SiteServiceName, SiteVolumeName};

fn test_actor() -> Arc<Actor> {
    Arc::new(Actor {
        kind: Some("ctl".into()),
        id: Some("fp123".into()),
        display: Some("Test Operator".into()),
        session: Some("sess-1".into()),
    })
}

fn capture(f: impl FnOnce(&EventSender)) -> Value {
    let tx = new_event_channel();
    let mut rx = tx.subscribe();
    f(&tx);
    let event = rx.try_recv().expect("exactly one event emitted");
    assert!(rx.try_recv().is_err(), "more than one event emitted");
    serde_json::to_value(&event).unwrap()
}

/// Capture a single emitted event and strip its timestamp (asserting one was
/// present) so tests can compare the rest of the wire shape exactly.
fn shape(f: impl FnOnce(&EventSender)) -> Value {
    let mut v = capture(f);
    let ts = v
        .as_object_mut()
        .unwrap()
        .remove("timestamp")
        .expect("event carries a timestamp");
    assert!(ts.is_string());
    v
}

fn app() -> AppName {
    AppName::new("web").unwrap()
}

// spec: EVT#event-types
#[test]
fn events_carry_rfc3339_timestamp() {
    let v = capture(|tx| tx.server_busy("draining"));
    let ts = v["timestamp"].as_str().expect("timestamp is a string");
    ts.parse::<Timestamp>()
        .expect("timestamp parses as RFC 3339");
}

#[test]
fn emit_without_subscribers_is_dropped_silently() {
    let tx = new_event_channel();
    tx.server_busy("nobody listening");
}

// spec: EVT#event-types
#[test]
fn app_lifecycle_events_wire_shape() {
    let app = app();

    assert_eq!(
        shape(|tx| tx.app_registered(&app, 1, Some(test_actor()))),
        json!({
            "type": "AppRegistered",
            "app": "web",
            "generation": 1,
            "actor": {
                "kind": "ctl",
                "id": "fp123",
                "display": "Test Operator",
                "session": "sess-1",
            },
        })
    );

    assert_eq!(
        shape(|tx| tx.app_deregistered(&app, None)),
        json!({"type": "AppDeregistered", "app": "web"})
    );

    assert_eq!(
        shape(|tx| tx.app_seed_rotated(&app, None)),
        json!({"type": "AppSeedRotated", "app": "web"})
    );

    let definition = json!({"kind": "pushed", "pushed_by": null, "reported_origin": null});
    assert_eq!(
        shape(|tx| tx.app_updated(&app, 3, Some(2), definition.clone(), vec![], None)),
        json!({
            "type": "AppUpdated",
            "app": "web",
            "generation": 3,
            "previous_generation": 2,
            "definition": definition,
        })
    );

    assert_eq!(
        shape(|tx| tx.app_updated(&app, 1, None, definition.clone(), vec![], None)),
        json!({
            "type": "AppUpdated",
            "app": "web",
            "generation": 1,
            "previous_generation": null,
            "definition": definition,
        })
    );

    assert_eq!(
        shape(|tx| tx.app_updated(
            &app,
            4,
            Some(3),
            definition.clone(),
            vec![
                ParamChangeEntry::new(ParamName::new("port").unwrap(), None, Some("8080".into()),),
                ParamChangeEntry::new(
                    ParamName::new("version").unwrap(),
                    Some("2.11".into()),
                    Some("2.12".into()),
                ),
                ParamChangeEntry::new(ParamName::new("workers").unwrap(), Some("4".into()), None,),
                ParamChangeEntry::redacted(ParamName::new("password").unwrap()),
            ],
            None,
        )),
        json!({
            "type": "AppUpdated",
            "app": "web",
            "generation": 4,
            "previous_generation": 3,
            "definition": definition,
            "changes": [
                {"name": "port", "new_value": "8080"},
                {"name": "version", "previous_value": "2.11", "new_value": "2.12"},
                {"name": "workers", "previous_value": "4"},
                {"name": "password", "redacted": true},
            ],
        })
    );

    assert_eq!(
        shape(|tx| tx.app_phase_changed(&app, "installed", None)),
        json!({"type": "AppPhaseChanged", "app": "web", "phase": "installed"})
    );
}

// spec: EVT#app-events
// spec: PRM#parameter-changes
#[test]
fn params_changed_event_wire_shape() {
    let app = app();
    let name = |n: &str| ParamName::new(n).unwrap();

    assert_eq!(
        shape(|tx| tx.params_changed(
            &app,
            vec![
                ParamChangeEntry::new(name("db-url"), Some("old".into()), Some("new".into())),
                ParamChangeEntry::new(name("port"), None, Some("5432".into())),
                ParamChangeEntry::new(name("tls"), Some("on".into()), None),
                ParamChangeEntry::redacted(name("password")),
            ],
            5,
            4,
            None,
        )),
        json!({
            "type": "ParamsChanged",
            "app": "web",
            "changes": [
                {"name": "db-url", "previous_value": "old", "new_value": "new"},
                {"name": "port", "new_value": "5432"},
                {"name": "tls", "previous_value": "on"},
                {"name": "password", "redacted": true},
            ],
            "generation": 5,
            "previous_generation": 4,
        })
    );
}

// spec: EVT#event-types
// spec: OPS#initiating-events
#[test]
fn operation_lifecycle_events_wire_shape() {
    let app = app();
    let action = ActionName::new("start").unwrap();

    assert_eq!(
        shape(|tx| tx
            .operation(app.clone(), action.clone().into(), "op-1", 3, None)
            .started("operator")),
        json!({
            "type": "OperationStarted",
            "app": "web",
            "action_name": "start",
            "operation_id": "op-1",
            "operation_generation": 3,
            "trigger": "operator",
        })
    );

    assert_eq!(
        shape(|tx| tx
            .operation(app.clone(), action.clone().into(), "op-1", 3, None)
            .completed()),
        json!({
            "type": "OperationCompleted",
            "app": "web",
            "action_name": "start",
            "operation_id": "op-1",
            "operation_generation": 3,
        })
    );

    assert_eq!(
        shape(|tx| tx
            .operation(app.clone(), action.clone().into(), "op-1", 3, None)
            .failed("container exploded")),
        json!({
            "type": "OperationFailed",
            "app": "web",
            "action_name": "start",
            "operation_id": "op-1",
            "operation_generation": 3,
            "error": "container exploded",
        })
    );
}

// spec: EVT#operation-events
#[test]
fn a_gate_runs_events_carry_the_gate_and_no_action() {
    let app = app();
    let gate = GateName::new("migrate").unwrap();

    assert_eq!(
        shape(|tx| tx
            .operation(app.clone(), gate.clone().into(), "op-2", 4, None)
            .started("gate")),
        json!({
            "type": "OperationStarted",
            "app": "web",
            "gate": "migrate",
            "operation_id": "op-2",
            "operation_generation": 4,
            "trigger": "gate",
        })
    );

    assert_eq!(
        shape(|tx| tx
            .operation(app.clone(), gate.clone().into(), "op-2", 4, None)
            .cancelled()),
        json!({
            "type": "OperationCancelled",
            "app": "web",
            "gate": "migrate",
            "operation_id": "op-2",
            "operation_generation": 4,
        })
    );
}

// spec: EVT#app-events
#[test]
fn gate_state_changed_wire_shape() {
    let app = app();
    let gate = GateName::new("migrate").unwrap();

    assert_eq!(
        shape(|tx| tx.gate_state_changed(&app, &gate, "satisfied", "running", None)),
        json!({
            "type": "GateStateChanged",
            "app": "web",
            "gate": "migrate",
            "state": "satisfied",
            "previous_state": "running",
        })
    );
}

// spec: EVT#event-types
#[test]
fn fault_and_resource_events_wire_shape() {
    let app = app();

    assert_eq!(
        shape(|tx| tx.fault_filed(
            "f1",
            &app,
            Some("deployment"),
            Some("srv"),
            Some("srv-0"),
            "health_check_failed",
            "no response",
        )),
        json!({
            "type": "FaultFiled",
            "id": "f1",
            "app": "web",
            "resource_type": "deployment",
            "resource_name": "srv",
            "instance_id": "srv-0",
            "kind": "health_check_failed",
            "description": "no response",
        })
    );

    assert_eq!(
        shape(|tx| tx.fault_filed("f2", &app, None, None, None, "script_error", "boom")),
        json!({
            "type": "FaultFiled",
            "id": "f2",
            "app": "web",
            "resource_type": null,
            "resource_name": null,
            "instance_id": null,
            "kind": "script_error",
            "description": "boom",
        })
    );

    assert_eq!(
        shape(|tx| tx.fault_cleared("f1", &app, "health_check_failed", None)),
        json!({
            "type": "FaultCleared",
            "id": "f1",
            "app": "web",
            "kind": "health_check_failed",
        })
    );

    assert_eq!(
        shape(|tx| tx.resource_state_changed(&app, "deployment", Some("srv"), "srv-0", "running")),
        json!({
            "type": "ResourceStateChanged",
            "app": "web",
            "resource_type": "deployment",
            "resource_name": "srv",
            "instance_id": "srv-0",
            "state": "running",
        })
    );

    assert_eq!(
        shape(|tx| tx.resource_state_changed(&app, "job", None, "job-0", "Ready")),
        json!({
            "type": "ResourceStateChanged",
            "app": "web",
            "resource_type": "job",
            "resource_name": null,
            "instance_id": "job-0",
            "state": "Ready",
        })
    );

    // spec: APPS#resources
    assert_eq!(
        shape(|tx| tx.instance_health_changed(
            &app,
            "deployment",
            Some("srv"),
            "srv-0",
            Some("failing")
        )),
        json!({
            "type": "InstanceHealthChanged",
            "app": "web",
            "resource_type": "deployment",
            "resource_name": "srv",
            "instance_id": "srv-0",
            "health": "failing",
        })
    );
    assert_eq!(
        shape(|tx| tx.instance_health_changed(&app, "deployment", None, "srv-0", None)),
        json!({
            "type": "InstanceHealthChanged",
            "app": "web",
            "resource_type": "deployment",
            "resource_name": null,
            "instance_id": "srv-0",
            "health": null,
        })
    );
}

// spec: SHL#session-events
// spec: SHL#session-end
#[test]
fn shell_events_wire_shape() {
    let app = app();
    let name = ShellName::new("psql").unwrap();
    let session = SessionId::generate();

    assert_eq!(
        shape(|tx| tx.shell_started(session, &app, &name, None)),
        json!({
            "type": "ShellStarted",
            "session_id": session.to_string(),
            "app": "web",
            "name": "psql",
        })
    );

    assert_eq!(
        shape(|tx| tx.shell_exited(session, 130, None)),
        json!({
            "type": "ShellExited",
            "session_id": session.to_string(),
            "exit_code": 130,
        })
    );
}

// spec: FWD#forward-events
#[test]
fn forward_events_wire_shape() {
    let app = app();
    let forward = ForwardId::generate();

    assert_eq!(
        shape(|tx| tx.forward_started(forward, &app, "api", 8080, None)),
        json!({
            "type": "ForwardStarted",
            "forward_id": forward.to_string(),
            "app": "web",
            "service": "api",
            "port": 8080,
        })
    );

    assert_eq!(
        shape(|tx| tx.forward_stopped(forward, None)),
        json!({"type": "ForwardStopped", "forward_id": forward.to_string()})
    );
}

// spec: EVT#event-types
#[test]
fn scale_and_server_busy_events_wire_shape() {
    let app = app();

    assert_eq!(
        shape(|tx| tx.scale(app.clone(), "srv", 1, 5, None).changed(3, Some(1))),
        json!({
            "type": "ScaleChanged",
            "app": "web",
            "deployment": "srv",
            "scale": 3,
            "previous_scale": 1,
            "bounds_low": 1,
            "bounds_high": 5,
        })
    );

    assert_eq!(
        shape(|tx| tx.server_busy("replay in progress")),
        json!({"type": "ServerBusy", "reason": "replay in progress"})
    );
}

// spec: CTL#deployment-restart
// spec: CTL#resource-stop
#[test]
fn deployment_restart_and_resource_stop_events_wire_shape() {
    let app = app();

    assert_eq!(
        shape(|tx| tx.deployment_restarted(&app, "srv", "op-9", None)),
        json!({
            "type": "DeploymentRestarted",
            "app": "web",
            "deployment": "srv",
            "restart_id": "op-9",
        })
    );

    assert_eq!(
        shape(|tx| tx.resource_stopped(&app, "deployment", "srv", None)),
        json!({
            "type": "ResourceStopped",
            "app": "web",
            "kind": "deployment",
            "name": "srv",
        })
    );

    assert_eq!(
        shape(|tx| tx.resource_unstopped(&app, "deployment", "srv", None)),
        json!({
            "type": "ResourceUnstopped",
            "app": "web",
            "kind": "deployment",
            "name": "srv",
        })
    );
}

// spec: ACTU#held-volumes
#[test]
fn held_volume_events_wire_shape() {
    let app = app();
    let held = HeldVolumeId::generate();

    assert_eq!(
        shape(|tx| tx.held_volume_created(held, &app, "data", "uninstall", None)),
        json!({
            "type": "HeldVolumeCreated",
            "held_id": held.to_string(),
            "app": "web",
            "volume_name": "data",
            "reason": "uninstall",
        })
    );

    assert_eq!(
        shape(|tx| tx.held_volume_deleted(held, None)),
        json!({"type": "HeldVolumeDeleted", "held_id": held.to_string()})
    );

    assert_eq!(
        shape(|tx| tx.held_volume_restored(held, "recovered-data", None)),
        json!({
            "type": "HeldVolumeRestored",
            "held_id": held.to_string(),
            "site_name": "recovered-data",
        })
    );
}

// spec: EVT#postgres-events
#[test]
fn held_database_events_wire_shape() {
    let app = app();
    let held = HeldDatabaseId::generate();
    let cluster = PostgresClusterName::new("main").unwrap();

    assert_eq!(
        shape(|tx| tx.postgres_database_held(held, &app, "orders", &cluster, "Unmapped", None)),
        json!({
            "type": "PostgresDatabaseHeld",
            "held_database_id": held.to_string(),
            "app": "web",
            "database": "orders",
            "cluster": "main",
            "description": "Unmapped",
        })
    );
    assert_eq!(
        shape(|tx| tx.postgres_held_database_dropped(held, None)),
        json!({
            "type": "PostgresHeldDatabaseDropped",
            "held_database_id": held.to_string(),
        })
    );
    assert_eq!(
        shape(|tx| tx.postgres_database_unmapped(&app, "orders", &cluster, Some(held), None)),
        json!({
            "type": "PostgresDatabaseUnmapped",
            "app": "web",
            "database": "orders",
            "cluster": "main",
            "held_database_id": held.to_string(),
        })
    );
}

// spec: SITE#site-volumes
#[test]
fn site_volume_lifecycle_events_wire_shape() {
    let held = HeldVolumeId::generate();

    assert_eq!(
        shape(|tx| tx.site_volume_created("backups", "managed", None, None)),
        json!({"type": "SiteVolumeCreated", "name": "backups", "kind": "managed"})
    );

    assert_eq!(
        shape(|tx| tx.site_volume_created("media", "bind", Some("/srv/media"), None)),
        json!({
            "type": "SiteVolumeCreated",
            "name": "media",
            "kind": "bind",
            "host_path": "/srv/media",
        })
    );

    assert_eq!(
        shape(|tx| tx.site_volume_deleted("backups", "managed", Some(held), None)),
        json!({
            "type": "SiteVolumeDeleted",
            "name": "backups",
            "kind": "managed",
            "held_id": held.to_string(),
        })
    );

    assert_eq!(
        shape(|tx| tx.site_volume_deleted("media", "bind", None, None)),
        json!({"type": "SiteVolumeDeleted", "name": "media", "kind": "bind"})
    );
}

// spec: SITE#site-volume-snapshots
// spec: SITE#snapshot-promotion
#[test]
fn site_volume_snapshot_and_promote_events_wire_shape() {
    let source = VolumeRef::App {
        app: app(),
        volume: AppVolumeName::new("data").unwrap(),
    };

    assert_eq!(
        shape(|tx| tx.site_volume_snapshotted("snap-1", &source, None)),
        json!({
            "type": "SiteVolumeSnapshotted",
            "name": "snap-1",
            "source": {"kind": "app", "app": "web", "volume": "data"},
        })
    );

    assert_eq!(
        shape(|tx| tx.site_volume_promoted("restored", "snap-1", None)),
        json!({
            "type": "SiteVolumePromoted",
            "name": "restored",
            "source": "snap-1",
        })
    );
}

// spec: SITE#external-mappings
#[test]
fn external_volume_mapping_events_wire_shape() {
    let app = app();
    let slot = ExternalVolumeName::new("data").unwrap();
    let site_target = VolumeRef::Site {
        name: SiteVolumeName::new("shared").unwrap(),
    };
    let previous_target = VolumeRef::Site {
        name: SiteVolumeName::new("old-shared").unwrap(),
    };

    assert_eq!(
        shape(|tx| tx.external_volume_mapped(&app, &slot, &site_target, true, None)),
        json!({
            "type": "ExternalVolumeMapped",
            "app": "web",
            "external_name": "data",
            "target": {"kind": "site", "name": "shared"},
            "read_only": true,
        })
    );

    assert_eq!(
        shape(|tx| tx.external_volume_unmapped(&app, &slot, None)),
        json!({
            "type": "ExternalVolumeUnmapped",
            "app": "web",
            "external_name": "data",
        })
    );

    assert_eq!(
        shape(|tx| tx.external_volume_remapped(
            &app,
            &slot,
            ExternalMappingSnapshot {
                target: &site_target,
                read_only: false,
            },
            ExternalMappingSnapshot {
                target: &previous_target,
                read_only: true,
            },
            None,
        )),
        json!({
            "type": "ExternalVolumeRemapped",
            "app": "web",
            "external_name": "data",
            "target": {"kind": "site", "name": "shared"},
            "read_only": false,
            "previous_target": {"kind": "site", "name": "old-shared"},
            "previous_read_only": true,
        })
    );
}

// spec: SITE#site-service-lifecycle
#[test]
fn site_service_events_wire_shape() {
    assert_eq!(
        shape(|tx| tx.site_service_created("postgres", Some("prod database"), None)),
        json!({
            "type": "SiteServiceCreated",
            "name": "postgres",
            "description": "prod database",
        })
    );

    assert_eq!(
        shape(|tx| tx.site_service_created("redis", None, None)),
        json!({"type": "SiteServiceCreated", "name": "redis"})
    );

    assert_eq!(
        shape(|tx| tx.site_service_deleted("postgres", None)),
        json!({"type": "SiteServiceDeleted", "name": "postgres"})
    );

    assert_eq!(
        shape(|tx| tx.site_service_endpoint_added("postgres", 5432, "tcp", "10.0.0.1", 5433, None)),
        json!({
            "type": "SiteServiceEndpointAdded",
            "name": "postgres",
            "service_port": 5432,
            "protocol": "tcp",
            "remote_host": "10.0.0.1",
            "remote_port": 5433,
        })
    );

    assert_eq!(
        shape(
            |tx| tx.site_service_endpoint_removed("postgres", 5432, "tcp", "10.0.0.1", 5433, None)
        ),
        json!({
            "type": "SiteServiceEndpointRemoved",
            "name": "postgres",
            "service_port": 5432,
            "protocol": "tcp",
            "remote_host": "10.0.0.1",
            "remote_port": 5433,
        })
    );
}

// spec: SITE#external-mappings
#[test]
fn external_service_mapping_events_wire_shape() {
    let app = app();
    let slot = ExternalServiceName::new("upstream").unwrap();
    let target = ServiceRef::Site {
        name: SiteServiceName::new("postgres").unwrap(),
    };
    let previous = ServiceRef::App {
        app: AppName::new("legacy").unwrap(),
        service: AppServiceName::new("api").unwrap(),
    };

    assert_eq!(
        shape(|tx| tx.external_service_mapped(&app, &slot, &target, None)),
        json!({
            "type": "ExternalServiceMapped",
            "app": "web",
            "external_name": "upstream",
            "target": {"kind": "site", "name": "postgres"},
        })
    );

    assert_eq!(
        shape(|tx| tx.external_service_unmapped(&app, &slot, None)),
        json!({
            "type": "ExternalServiceUnmapped",
            "app": "web",
            "external_name": "upstream",
        })
    );

    assert_eq!(
        shape(|tx| tx.external_service_remapped(
            &app,
            &slot,
            ExternalServiceMappingSnapshot { target: &target },
            ExternalServiceMappingSnapshot { target: &previous },
            None,
        )),
        json!({
            "type": "ExternalServiceRemapped",
            "app": "web",
            "external_name": "upstream",
            "target": {"kind": "site", "name": "postgres"},
            "previous_target": {"kind": "app", "app": "legacy", "service": "api"},
        })
    );
}

// spec: SITE#attachments
#[test]
fn site_ingress_events_wire_shape() {
    let app = app();
    let name = SiteIngressName::new("front").unwrap();
    let service = AppServiceName::new("api").unwrap();

    assert_eq!(
        shape(|tx| tx.site_ingress_created(
            &name,
            "example.com",
            "manual",
            None,
            "acme",
            Some("public entry"),
            None,
        )),
        json!({
            "type": "SiteIngressCreated",
            "name": "front",
            "hostname": "example.com",
            "source": "manual",
            "tls_provider": "acme",
            "description": "public entry",
        })
    );

    assert_eq!(
        shape(|tx| tx.site_ingress_created(
            &name,
            "host.tail.net",
            "discovered",
            Some("tailscale"),
            "tailscale",
            None,
            None,
        )),
        json!({
            "type": "SiteIngressCreated",
            "name": "front",
            "hostname": "host.tail.net",
            "source": "discovered",
            "discovered_provider": "tailscale",
            "tls_provider": "tailscale",
        })
    );

    assert_eq!(
        shape(|tx| tx.site_ingress_updated(&name, "example.org", "internal", None, None)),
        json!({
            "type": "SiteIngressUpdated",
            "name": "front",
            "hostname": "example.org",
            "tls_provider": "internal",
        })
    );

    assert_eq!(
        shape(|tx| tx.site_ingress_deleted(&name, "manual", None)),
        json!({"type": "SiteIngressDeleted", "name": "front", "source": "manual"})
    );

    assert_eq!(
        shape(|tx| tx.site_ingress_attachment_added(
            &name,
            443,
            "https",
            AttachmentTargetRef::Forward {
                app: &app,
                service: &service,
            },
            None,
        )),
        json!({
            "type": "SiteIngressAttachmentAdded",
            "name": "front",
            "port": 443,
            "protocol": "https",
            "target_kind": "forward",
            "target_app": "web",
            "target_service": "api",
        })
    );

    assert_eq!(
        shape(|tx| tx.site_ingress_attachment_updated(
            &name,
            443,
            "https",
            AttachmentTargetRef::Redirect {
                url: "https://example.org/",
                code: 301,
                preserve_path: false,
            },
            None,
        )),
        json!({
            "type": "SiteIngressAttachmentUpdated",
            "name": "front",
            "port": 443,
            "protocol": "https",
            "target_kind": "redirect",
            "redirect_url": "https://example.org/",
            "redirect_code": 301,
            "redirect_preserve_path": false,
        })
    );

    assert_eq!(
        shape(|tx| tx.site_ingress_attachment_removed(
            &name,
            443,
            "https",
            AttachmentTargetRef::Forward {
                app: &app,
                service: &service,
            },
            None,
        )),
        json!({
            "type": "SiteIngressAttachmentRemoved",
            "name": "front",
            "port": 443,
            "protocol": "https",
            "target_kind": "forward",
            "target_app": "web",
            "target_service": "api",
        })
    );
}

// spec: AUD#entries
#[test]
fn template_events_wire_shape() {
    let app = app();
    let name = TemplateName::new("postgres-stack").unwrap();

    assert_eq!(
        shape(|tx| tx.template_created(&name, None)),
        json!({"type": "TemplateCreated", "name": "postgres-stack"})
    );

    assert_eq!(
        shape(|tx| tx.template_updated(&name, None)),
        json!({"type": "TemplateUpdated", "name": "postgres-stack"})
    );

    assert_eq!(
        shape(|tx| tx.template_removed(&name, None)),
        json!({"type": "TemplateRemoved", "name": "postgres-stack"})
    );

    assert_eq!(
        shape(|tx| tx.template_instantiated(&name, &app, None)),
        json!({
            "type": "TemplateInstantiated",
            "template": "postgres-stack",
            "app": "web",
        })
    );
}

// spec: WIRE#actor-attribution
#[test]
fn event_sender_with_actor_attaches_actor_to_every_event() {
    let tx = new_event_channel();
    let mut rx = tx.subscribe();
    let sender = EventSenderWithActor::new(tx, test_actor());

    let app = app();
    let action = ActionName::new("start").unwrap();
    let param = ParamName::new("db-url").unwrap();
    let ext_vol = ExternalVolumeName::new("data").unwrap();
    let ext_svc = ExternalServiceName::new("upstream").unwrap();
    let ingress = SiteIngressName::new("front").unwrap();
    let template = TemplateName::new("postgres-stack").unwrap();
    let app_service = AppServiceName::new("api").unwrap();
    let vol_ref = VolumeRef::Site {
        name: SiteVolumeName::new("shared").unwrap(),
    };
    let svc_ref = ServiceRef::Site {
        name: SiteServiceName::new("postgres").unwrap(),
    };
    let held = HeldVolumeId::generate();

    sender.app_registered(&app, 1);
    sender.app_deregistered(&app);
    sender.app_seed_rotated(&app);
    sender.app_updated(&app, 2, Some(1), json!({"kind": "pushed"}), vec![]);
    sender.app_phase_changed(&app, "installed");
    sender.scale(app.clone(), "srv", 0, 4).changed(2, Some(1));
    sender
        .operation(app.clone(), action.clone().into(), "op-1", 1)
        .started("operator");
    sender.params_changed(
        &app,
        vec![ParamChangeEntry::new(param, None, Some("v".into()))],
        2,
        1,
    );
    sender.deployment_restarted(&app, "srv", "op-2");
    sender.resource_stopped(&app, "deployment", "srv");
    sender.resource_unstopped(&app, "deployment", "srv");
    sender.gate_state_changed(
        &app,
        &GateName::new("migrate").unwrap(),
        "satisfied",
        "running",
    );
    sender.held_volume_created(held, &app, "data", "uninstall");
    sender.held_volume_deleted(held);
    sender.held_volume_restored(held, "recovered");
    // spec: EVT#event-objects
    sender.fault_cleared("fault-1", &app, "crash_loop");
    let session = SessionId::generate();
    sender.shell_started(session, &app, &ShellName::new("psql").unwrap());
    sender.shell_exited(session, 0);
    let forward = ForwardId::generate();
    sender.forward_started(forward, &app, "db", 5432);
    sender.forward_stopped(forward);
    sender.site_volume_created("shared", "managed", None);
    sender.site_volume_deleted("shared", "managed", Some(held));
    sender.site_volume_snapshotted("snap-1", &vol_ref);
    sender.site_volume_promoted("restored", "snap-1");
    sender.external_volume_mapped(&app, &ext_vol, &vol_ref, false);
    sender.external_volume_unmapped(&app, &ext_vol);
    sender.external_volume_remapped(
        &app,
        &ext_vol,
        ExternalMappingSnapshot {
            target: &vol_ref,
            read_only: true,
        },
        ExternalMappingSnapshot {
            target: &vol_ref,
            read_only: false,
        },
    );
    sender.site_service_created("postgres", None);
    sender.site_service_deleted("postgres");
    sender.site_service_endpoint_added("postgres", 5432, "tcp", "10.0.0.1", 5432);
    sender.site_service_endpoint_removed("postgres", 5432, "tcp", "10.0.0.1", 5432);
    sender.external_service_mapped(&app, &ext_svc, &svc_ref);
    sender.external_service_unmapped(&app, &ext_svc);
    sender.external_service_remapped(
        &app,
        &ext_svc,
        ExternalServiceMappingSnapshot { target: &svc_ref },
        ExternalServiceMappingSnapshot { target: &svc_ref },
    );
    sender.site_ingress_created(&ingress, "example.com", "manual", None, "acme", None);
    sender.site_ingress_updated(&ingress, "example.com", "acme", None);
    sender.site_ingress_deleted(&ingress, "manual");
    let forward = AttachmentTargetRef::Forward {
        app: &app,
        service: &app_service,
    };
    sender.site_ingress_attachment_added(&ingress, 443, "https", forward);
    sender.site_ingress_attachment_updated(
        &ingress,
        443,
        "https",
        AttachmentTargetRef::Redirect {
            url: "https://example.org/",
            code: 301,
            preserve_path: true,
        },
    );
    sender.site_ingress_attachment_removed(&ingress, 443, "https", forward);
    sender.template_created(&template);
    sender.template_updated(&template);
    sender.template_removed(&template);
    sender.template_instantiated(&template, &app);

    let mut count = 0usize;
    while let Ok(event) = rx.try_recv() {
        let v = serde_json::to_value(&event).unwrap();
        assert_eq!(
            v["actor"]["id"], "fp123",
            "actor not attached on {} event",
            v["type"]
        );
        count += 1;
    }
    assert_eq!(count, 44, "every delegate emitted exactly one event");
}

// spec: EVT#server-events
// spec: EVT#common-members
#[test]
fn backup_events_wire_shape() {
    use crate::backups::{Ending, Trigger};

    let run = "6f8a2b1c-0000-4000-8000-000000000001";
    assert_eq!(
        shape(|tx| tx.backup_started("seedling-config", None, run, Trigger::Change, None)),
        json!({
            "type": "BackupStarted",
            "backup_type": "seedling-config",
            "run_id": run,
            "trigger": "change",
        })
    );
    let started = shape(|tx| {
        tx.backup_started(
            "seedling-logs",
            None,
            run,
            Trigger::Operator,
            Some(test_actor()),
        )
    });
    assert_eq!(started["actor"]["id"], "fp123");
    assert_eq!(
        shape(|tx| tx.backup_ended("seedling-logs", None, run, Ending::Skipped)),
        json!({
            "type": "BackupEnded",
            "backup_type": "seedling-logs",
            "run_id": run,
            "outcome": "skipped",
        })
    );
    assert_eq!(
        shape(|tx| tx.backup_ended("seedling-logs", None, run, Ending::Cancelled)),
        json!({
            "type": "BackupEnded",
            "backup_type": "seedling-logs",
            "run_id": run,
            "outcome": "cancelled",
        })
    );

    let app = Some("clinic");
    let started = shape(|tx| tx.backup_started("media", app, run, Trigger::Canopy, None));
    assert_eq!(started["instance"], "clinic");
    let ended = shape(|tx| tx.backup_ended("media", app, run, Ending::Success));
    assert_eq!(ended["instance"], "clinic");
}

// spec: EVT#server-events
// spec: EVT#common-members
#[test]
fn canopy_events_wire_shape() {
    let server = "6f8a2b1c-0000-4000-8000-000000000000";

    assert_eq!(
        shape(|tx| tx.canopy_enrolled(server, CanopyEnrolledVia::Enrol, None)),
        json!({"type": "CanopyEnrolled", "server_id": server, "via": "enrol"})
    );
    assert_eq!(
        shape(|tx| tx.canopy_enrolled(server, CanopyEnrolledVia::Import, None)),
        json!({"type": "CanopyEnrolled", "server_id": server, "via": "import"})
    );
    assert_eq!(
        shape(|tx| tx.canopy_unenrolled(server, None)),
        json!({"type": "CanopyUnenrolled", "server_id": server})
    );
    assert_eq!(
        shape(|tx| tx.canopy_exported(server, None)),
        json!({"type": "CanopyExported", "server_id": server})
    );
    assert_eq!(
        shape(|tx| tx.canopy_dns_changed(true, vec!["203.0.113.7".to_owned()], None)),
        json!({"type": "CanopyDnsChanged", "enabled": true, "addresses": ["203.0.113.7"]})
    );

    let enrolled = shape(|tx| {
        EventSenderWithActor::new(tx.clone(), test_actor())
            .canopy_enrolled(server, CanopyEnrolledVia::Enrol)
    });
    assert_eq!(enrolled["actor"]["id"], "fp123");
}

// spec: EVT#event-objects
#[test]
fn event_ids_increase_with_the_clock_and_past_the_last_one_known() {
    let before = u64::try_from(Timestamp::now().as_microsecond()).unwrap();
    let tx = new_event_channel();
    let mut rx = tx.subscribe();
    tx.server_busy("one");
    tx.server_busy("two");
    let first = rx.try_recv_published().unwrap().event_id;
    let second = rx.try_recv_published().unwrap().event_id;
    assert!(before <= first && first < second);

    // The clock has gone back an hour since the last event a host recorded.
    let recorded = first + 3_600_000_000;
    let tx = event_channel(DEFAULT_CAPACITY, recorded);
    let mut rx = tx.subscribe();
    tx.server_busy("after a restart");
    tx.server_busy("again");
    assert_eq!(rx.try_recv_published().unwrap().event_id, recorded + 1);
    assert_eq!(rx.try_recv_published().unwrap().event_id, recorded + 2);
}

// spec: EVT#ordering
#[test]
fn an_event_occurred_no_later_than_the_identifier_it_is_published_under() {
    let tx = new_event_channel();
    let mut rx = tx.subscribe();
    for n in 0..50 {
        tx.server_busy(&n.to_string());
    }
    let mut last = Timestamp::from_microsecond(0).unwrap();
    for _ in 0..50 {
        let published = rx.try_recv_published().unwrap();
        let occurred = occurred_at(&published);
        assert!(
            occurred >= last,
            "an event occurred before the one before it"
        );
        assert!(
            u64::try_from(occurred.as_microsecond()).unwrap() <= published.event_id,
            "an event occurred after the identifier it was published under"
        );
        last = occurred;
    }
}

/// When the event of `published` occurred, as the event itself gives it.
fn occurred_at(published: &PublishedEvent) -> Timestamp {
    serde_json::to_value(&published.event).unwrap()["timestamp"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

// spec: EVT#ordering
#[test]
fn a_restart_under_a_clock_put_back_stamps_nothing_before_the_last_event() {
    // As a host leaves behind whose clock has gone back an hour since the last
    // event it published.
    let published = u64::try_from(Timestamp::now().as_microsecond()).unwrap() + 3_600_000_000;
    let tx = event_channel(DEFAULT_CAPACITY, published);
    let mut rx = tx.subscribe();
    tx.server_busy("after a restart");
    let event = rx.try_recv_published().unwrap();
    assert!(event.event_id > published);
    assert!(u64::try_from(occurred_at(&event).as_microsecond()).unwrap() >= published);
}

// spec: EVT#ordering
#[test]
fn events_published_at_once_arrive_in_the_order_of_their_ids() {
    let tx = event_channel(4096, 0);
    let mut rx = tx.subscribe();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..200 {
                    tx.server_busy("busy");
                }
            });
        }
    });
    let published: Vec<_> = std::iter::from_fn(|| rx.try_recv_published().ok()).collect();
    assert_eq!(published.len(), 1600);
    let ids: Vec<u64> = published.iter().map(|e| e.event_id).collect();
    assert!(ids.is_sorted_by(|a, b| a < b));
    // Events out of order by time would list in the history out of order too.
    let times: Vec<Timestamp> = published.iter().map(occurred_at).collect();
    assert!(
        times.is_sorted(),
        "events published at once went back in time"
    );
}

// spec: EVT#event-objects
#[test]
fn a_published_event_carries_its_id_beside_its_own_members() {
    let tx = new_event_channel();
    let mut rx = tx.subscribe();
    tx.app_registered(&app(), 1, None);
    let published = rx.try_recv_published().unwrap();
    let value = serde_json::to_value(&published).unwrap();
    assert_eq!(value["event_id"], json!(published.event_id));
    assert_eq!(value["type"], "AppRegistered");
    assert_eq!(value["app"], "web");
    assert!(value["timestamp"].is_string());

    assert_eq!(
        serde_json::to_value(OiEvent::events_dropped(Some(3)))
            .unwrap()
            .get("event_id"),
        None
    );
}
