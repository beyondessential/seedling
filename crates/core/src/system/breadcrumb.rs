//! Inject Seedling-side action breadcrumbs into the host's system journal so
//! they appear in `apps logs` alongside container output.
//!
//! Each breadcrumb is a single journal record carrying the same
//! `SEEDLING_APP` / `SEEDLING_RESOURCE` / `SEEDLING_INSTANCE` fields the
//! containers' stdout/stderr already get tagged with, plus a
//! `SEEDLING_RT_CALL` field naming the rt.* primitive (or a synthetic
//! kind for unit creation and replay markers). The journal source picks
//! them up via the same field-match logic, so an
//! operator running `seedling-ctl apps logs <app>` sees the closure's
//! call sequence interleaved with the container output it produced.
//!
//! Breadcrumbs are emitted on the *first fresh execution* of a call, not
//! on subsequent replays, so a barrier-suspended operation doesn't flood
//! the journal. Replay-pass boundaries surface as a single
//! [`BreadcrumbKind::Replay`] line at the top of each replay attempt.

use std::path::Path;

use seedling_protocol::names::{ActionName, AppName};
use serde_json::Map as JsonMap;
use serde_json::Value as JsonValue;

use crate::defs::resource::Resource;
use crate::runtime::ResourceInstance;
use crate::runtime::barrier::VolumeWriteTarget;
use crate::runtime::redact::SensitiveValues;

/// Names the rt.* call (or synthetic event) for the journal record.
///
/// Each variant maps to a `SEEDLING_RT_CALL` value and a human-readable
/// `MESSAGE`. The kind also drives which `SEEDLING_RESOURCE` /
/// `SEEDLING_INSTANCE` tags (if any) get attached, so that filtering
/// `apps logs --resource X` shows the breadcrumbs that touch X.
pub enum BreadcrumbKind<'a> {
    Start {
        resources: &'a [ResourceInstance],
        /// Optional definitions parallel to `resources`, used to surface
        /// a human-readable summary (description() or image+command head)
        /// for anonymous resources that have no operator-facing name.
        defs: &'a [Option<&'a Resource>],
    },
    Stop {
        resources: &'a [ResourceInstance],
    },
    Query {
        resources: &'a [ResourceInstance],
    },
    WarmCerts {
        resources: &'a [ResourceInstance],
    },
    WarmImages {
        refs: &'a [String],
    },
    Restart {
        /// The deployment's BSL name. `rt.restart` operates on a named
        /// Deployment without resolving to specific instances (the
        /// reconciler then rotates each replica per on_update), so the
        /// breadcrumb names the deployment rather than a single replica.
        deployment: &'a str,
    },
    Exec {
        target: &'a ResourceInstance,
        argv: &'a [String],
    },
    Signal {
        target: &'a ResourceInstance,
        signal: &'a str,
    },
    Write {
        target: &'a VolumeWriteTarget,
        path: &'a str,
        len: usize,
    },
    SubAction {
        name: &'a ActionName,
        params: &'a JsonMap<String, JsonValue>,
    },
    /// One per systemd unit Seedling creates. `source_call` describes
    /// the rt.* call that produced the unit (e.g. `Start(api)` or
    /// `Start(<DB provisioning>)` for an anonymous resource).
    UnitCreate {
        unit: &'a str,
        source_call: &'a str,
    },
    /// One at the top of each replay pass through `run_operation`.
    Replay {
        operation_id: &'a str,
        committed_len: usize,
    },
    /// A declared path of a named tmpfs volume that a pass left holding
    /// contents other than its declared ones. `path` is masked by the
    /// caller, which holds the app's sensitive values.
    // spec: ACTU#bringing-a-directory-in-line
    VolumeWriteWithheld {
        volume: &'a str,
        path: &'a str,
    },
}

/// Fields carried with every breadcrumb.
pub struct Breadcrumb<'a> {
    pub app: Option<&'a AppName>,
    pub kind: BreadcrumbKind<'a>,
    /// Source position from Rhai when the rt.* call site is known.
    /// Format: `<file>:<line>:<col>`.
    pub script_pos: Option<rhai::Position>,
}

impl Breadcrumb<'_> {
    /// Send the breadcrumb to the journal. Silently no-ops if there is no
    /// journal to take it.
    // spec: ACTU#breadcrumbs
    pub fn emit(&self) {
        // Build the per-target record set. Each target produces one
        // journal entry with its SEEDLING_RESOURCE / SEEDLING_INSTANCE
        // tags so per-resource log queries pick the breadcrumb up.
        let targets: Vec<Target<'_>> = match &self.kind {
            BreadcrumbKind::Start { resources, .. }
            | BreadcrumbKind::Stop { resources }
            | BreadcrumbKind::Query { resources }
            | BreadcrumbKind::WarmCerts { resources } => {
                resources.iter().map(Target::for_instance).collect()
            }
            BreadcrumbKind::Restart { deployment } => vec![Target {
                resource: Some(deployment),
                resource_kind: Some("deployment"),
                instance: None,
            }],
            BreadcrumbKind::Exec { target, .. } | BreadcrumbKind::Signal { target, .. } => {
                vec![Target::for_instance(target)]
            }
            BreadcrumbKind::Write { target, .. } => match target {
                VolumeWriteTarget::NamedVolume { name, .. } => vec![Target {
                    resource: Some(name.as_str()),
                    resource_kind: Some("volume"),
                    instance: None,
                }],
                VolumeWriteTarget::AnonymousVolume { .. }
                | VolumeWriteTarget::ExternalBound { .. } => vec![Target::empty()],
            },
            BreadcrumbKind::WarmImages { .. }
            | BreadcrumbKind::SubAction { .. }
            | BreadcrumbKind::Replay { .. } => vec![Target::empty()],
            BreadcrumbKind::UnitCreate { unit, .. } => vec![Target {
                resource: None,
                resource_kind: None,
                instance: Some(unit),
            }],
            BreadcrumbKind::VolumeWriteWithheld { volume, .. } => vec![Target {
                resource: Some(volume),
                resource_kind: Some("volume"),
                instance: None,
            }],
        };

        let call = self.kind.rt_call();
        // spec: ACTU#breadcrumbs
        // A breadcrumb that records a value is written by an operation's or
        // a shell session's closure, whose scope holds the values to mask.
        let sensitive = crate::runtime::seeds::operation_scope()
            .map(|scope| scope.values())
            .unwrap_or_default();
        let message = self.kind.message(&sensitive);
        let pos = self.script_pos.and_then(|p| {
            if p.is_none() {
                None
            } else {
                Some(format!(
                    "{}:{}",
                    p.line().unwrap_or(0),
                    p.position().unwrap_or(0)
                ))
            }
        });

        for t in targets {
            send_record(self.app, &t, call, &message, pos.as_deref());
        }
    }
}

struct Target<'a> {
    resource: Option<&'a str>,
    resource_kind: Option<&'a str>,
    instance: Option<&'a str>,
}

impl<'a> Target<'a> {
    fn empty() -> Self {
        Self {
            resource: None,
            resource_kind: None,
            instance: None,
        }
    }

    fn for_instance(inst: &'a ResourceInstance) -> Self {
        let resource_kind = inst.kind.type_name();
        Self {
            // For named resources we use the BSL-level name; for
            // anonymous resources we fall back to the display name so
            // operators can still match on `--resource <display>` or
            // pivot from the unit-create breadcrumb.
            resource: Some(inst.name.as_deref().unwrap_or(&inst.display_name)),
            resource_kind: Some(resource_kind),
            instance: Some(&inst.display_name),
        }
    }
}

impl BreadcrumbKind<'_> {
    fn rt_call(&self) -> &'static str {
        match self {
            BreadcrumbKind::Start { .. } => "start",
            BreadcrumbKind::Stop { .. } => "stop",
            BreadcrumbKind::Query { .. } => "query",
            BreadcrumbKind::WarmCerts { .. } => "warm_certs",
            BreadcrumbKind::WarmImages { .. } => "warm_images",
            BreadcrumbKind::Restart { .. } => "restart",
            BreadcrumbKind::Exec { .. } => "exec",
            BreadcrumbKind::Signal { .. } => "signal",
            BreadcrumbKind::Write { .. } => "write",
            BreadcrumbKind::SubAction { .. } => "sub_action",
            BreadcrumbKind::UnitCreate { .. } => "unit_create",
            BreadcrumbKind::Replay { .. } => "replay",
            BreadcrumbKind::VolumeWriteWithheld { .. } => "volume_write_withheld",
        }
    }

    // spec: ACTU#breadcrumbs
    // spec: SEC#withheld-values
    /// The breadcrumb's message, with each occurrence of a value in
    /// `sensitive` masked.
    fn message(&self, sensitive: &SensitiveValues) -> String {
        let message = self.unmasked_message(sensitive);
        sensitive.mask(&message).into_owned()
    }

    /// The message before masking. A sub-action's params are masked one by
    /// one here, since serialising them escapes characters a sensitive value
    /// may hold, and the whole message would then no longer contain it.
    fn unmasked_message(&self, sensitive: &SensitiveValues) -> String {
        match self {
            BreadcrumbKind::Start { resources, defs } => {
                format!("rt.start{}", fmt_resources_with_defs(resources, defs))
            }
            BreadcrumbKind::Stop { resources } => {
                format!("rt.stop{}", fmt_resources(resources))
            }
            BreadcrumbKind::Query { resources } => {
                format!("rt.query{}", fmt_resources(resources))
            }
            BreadcrumbKind::WarmCerts { resources } => {
                format!("rt.warm_certs{}", fmt_resources(resources))
            }
            BreadcrumbKind::WarmImages { refs } => {
                format!("rt.warm_images([{}])", refs.join(", "))
            }
            BreadcrumbKind::Restart { deployment } => {
                format!("rt.restart({deployment})")
            }
            BreadcrumbKind::Exec { target, argv } => format!(
                "rt.exec({}, [{}])",
                target_label(target),
                argv.iter()
                    .map(|s| quote_short(s))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            BreadcrumbKind::Signal { target, signal } => {
                format!("rt.signal({}, {})", target_label(target), signal)
            }
            BreadcrumbKind::Write { target, path, len } => {
                format!(
                    "rt.write({}, {}, len={})",
                    fmt_write_target(target),
                    path,
                    len
                )
            }
            BreadcrumbKind::SubAction { name, params } => {
                let summary = if params.is_empty() {
                    String::new()
                } else {
                    let masked: JsonMap<String, JsonValue> = params
                        .iter()
                        .map(|(k, v)| (k.clone(), sensitive.mask_json(v)))
                        .collect();
                    format!(
                        " {}",
                        serde_json::to_string(&masked).unwrap_or_else(|_| "{}".into())
                    )
                };
                format!("Action.invoke({}){summary}", name.as_str())
            }
            BreadcrumbKind::UnitCreate { unit, source_call } => {
                format!("created unit {unit} from {source_call}")
            }
            BreadcrumbKind::Replay {
                operation_id,
                committed_len,
            } => {
                format!("replay pass: op={operation_id} committed={committed_len}")
            }
            BreadcrumbKind::VolumeWriteWithheld { volume, path } => format!(
                "declared write withheld: volume {volume} path {path} holds the app's contents"
            ),
        }
    }
}

fn fmt_resources(resources: &[ResourceInstance]) -> String {
    if resources.is_empty() {
        return "()".into();
    }
    let names: Vec<String> = resources.iter().map(target_label).collect();
    format!("({})", names.join(", "))
}

fn fmt_resources_with_defs(resources: &[ResourceInstance], defs: &[Option<&Resource>]) -> String {
    if resources.is_empty() {
        return "()".into();
    }
    let labels: Vec<String> = resources
        .iter()
        .enumerate()
        .map(|(i, inst)| {
            // Named resources get their BSL name; anonymous resources
            // borrow from the def: prefer description(), fall back to a
            // composed "image + cmd-head" so the operator can recognise
            // the container without cross-referencing display names.
            if let Some(name) = &inst.name {
                name.clone()
            } else {
                let summary = defs.get(i).copied().flatten().and_then(anon_summary);
                match summary {
                    Some(s) => format!("<{s}>"),
                    None => inst.display_name.clone(),
                }
            }
        })
        .collect();
    format!("({})", labels.join(", "))
}

/// Build a short description for an anonymous resource. Prefers the
/// operator-set `description()` and falls back to "image: <ref>; cmd:
/// <argv[0]>" so the operator can correlate the breadcrumb with a
/// container they recognise.
pub fn anon_summary(resource: &Resource) -> Option<String> {
    if let Some(desc) = resource.description() {
        return Some(desc);
    }
    use crate::defs::resource::Resource as R;
    let pod = match resource {
        R::Job(j) => j.def.lock().pod.clone(),
        R::Deployment(d) => d.def.lock().pod.clone(),
        _ => return None,
    };
    let container = pod.lock().container.clone();
    let container = container.lock();
    let image = container.image.as_deref()?;
    let short = image.rsplit('/').next().unwrap_or(image);
    let cmd_head = container
        .command
        .as_ref()
        .and_then(|argv| argv.first())
        .cloned();
    Some(match cmd_head {
        Some(c) => format!("image: {short}; cmd: {c}"),
        None => format!("image: {short}"),
    })
}

fn target_label(inst: &ResourceInstance) -> String {
    inst.name
        .clone()
        .unwrap_or_else(|| inst.display_name.clone())
}

fn fmt_write_target(target: &VolumeWriteTarget) -> String {
    match target {
        VolumeWriteTarget::NamedVolume { name, .. } => name.clone(),
        VolumeWriteTarget::AnonymousVolume { anon_id, .. } => format!("<anon:{anon_id}>"),
        VolumeWriteTarget::ExternalBound { host_path } => {
            // Trim the path prefix for readability; operators see the
            // tail in journals already (the volume mount path).
            Path::new(host_path)
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| host_path.display().to_string())
        }
    }
}

fn quote_short(s: &str) -> String {
    // Single-quote only when whitespace or commas would confuse the
    // bracket render. Keep the breadcrumb readable in plain output.
    if s.chars().any(|c| c.is_whitespace() || c == ',') {
        format!("'{s}'")
    } else {
        s.to_owned()
    }
}

fn send_record(
    app: Option<&AppName>,
    target: &Target<'_>,
    rt_call: &str,
    message: &str,
    pos: Option<&str>,
) {
    use crate::system::journal::{
        APP_FIELD, INSTANCE_FIELD, JournalRecord, LogLevel, RESOURCE_FIELD, RESOURCE_KIND_FIELD,
        RT_CALL_FIELD, SCRIPT_POS_FIELD,
    };

    let mut fields = vec![(RT_CALL_FIELD.to_owned(), rt_call.to_owned())];
    if let Some(app) = app {
        fields.push((APP_FIELD.to_owned(), app.to_string()));
    }
    if let Some(r) = target.resource {
        fields.push((RESOURCE_FIELD.to_owned(), r.to_owned()));
    }
    if let Some(rk) = target.resource_kind {
        fields.push((RESOURCE_KIND_FIELD.to_owned(), rk.to_owned()));
    }
    if let Some(i) = target.instance {
        fields.push((INSTANCE_FIELD.to_owned(), i.to_owned()));
    }
    if let Some(p) = pos {
        fields.push((SCRIPT_POS_FIELD.to_owned(), p.to_owned()));
    }
    // Informational: Seedling-side flow sits at the same level as the
    // supervisor's own unit transitions, and faults stay at theirs through
    // the fault path. A journal that cannot take the entry is not surfaced:
    // dev environments without one just lose the breadcrumbs, which is
    // harmless.
    let _ = crate::system::journal::send(&JournalRecord {
        level: LogLevel::Info,
        message: message.to_owned(),
        fields,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::resource::ResourceKind;
    use crate::runtime::ResourceInstance;
    use seedling_protocol::names::AppName;

    fn app() -> AppName {
        AppName::new("tamanu").unwrap()
    }

    fn deployment_inst(name: &str) -> ResourceInstance {
        ResourceInstance::new_singleton(app(), ResourceKind::Deployment, name)
    }

    fn anon_job_inst() -> ResourceInstance {
        ResourceInstance::new_anonymous(app(), ResourceKind::Job)
    }

    fn none() -> SensitiveValues {
        SensitiveValues::default()
    }

    fn holding(values: &[&str]) -> SensitiveValues {
        let mut sensitive = SensitiveValues::default();
        for value in values {
            sensitive.insert(value);
        }
        sensitive
    }

    #[test]
    fn rt_call_names_are_stable() {
        let r = deployment_inst("api");
        let resources = [r];
        let defs: [Option<&Resource>; 1] = [None];
        assert_eq!(
            BreadcrumbKind::Start {
                resources: &resources,
                defs: &defs
            }
            .rt_call(),
            "start"
        );
        assert_eq!(
            BreadcrumbKind::Stop {
                resources: &resources
            }
            .rt_call(),
            "stop"
        );
        assert_eq!(
            BreadcrumbKind::Query {
                resources: &resources
            }
            .rt_call(),
            "query"
        );
        assert_eq!(
            BreadcrumbKind::Restart { deployment: "api" }.rt_call(),
            "restart"
        );
        assert_eq!(
            BreadcrumbKind::WarmCerts {
                resources: &resources
            }
            .rt_call(),
            "warm_certs"
        );
        let refs: [String; 0] = [];
        assert_eq!(
            BreadcrumbKind::WarmImages { refs: &refs }.rt_call(),
            "warm_images"
        );
        assert_eq!(
            BreadcrumbKind::Replay {
                operation_id: "x",
                committed_len: 0
            }
            .rt_call(),
            "replay"
        );
    }

    #[test]
    fn start_message_uses_named_resources() {
        let r = deployment_inst("api");
        let resources = [r];
        let defs: [Option<&Resource>; 1] = [None];
        assert_eq!(
            BreadcrumbKind::Start {
                resources: &resources,
                defs: &defs
            }
            .message(&none()),
            "rt.start(api)",
        );
    }

    #[test]
    fn start_message_falls_back_to_display_name_for_anon_with_no_def() {
        let inst = anon_job_inst();
        let display = inst.display_name.clone();
        let resources = [inst];
        let defs: [Option<&Resource>; 1] = [None];
        assert_eq!(
            BreadcrumbKind::Start {
                resources: &resources,
                defs: &defs
            }
            .message(&none()),
            format!("rt.start({display})"),
        );
    }

    #[test]
    fn exec_message_quotes_args_with_whitespace() {
        let r = deployment_inst("api");
        let argv = vec!["echo".to_owned(), "hello world".to_owned()];
        assert_eq!(
            BreadcrumbKind::Exec {
                target: &r,
                argv: &argv
            }
            .message(&none()),
            "rt.exec(api, [echo, 'hello world'])",
        );
    }

    // spec: ACTU#breadcrumbs
    #[test]
    fn exec_message_masks_each_sensitive_value_in_place() {
        let r = deployment_inst("db");
        let argv = vec![
            "psql".to_owned(),
            "-c".to_owned(),
            "ALTER USER app PASSWORD 'hunter2'".to_owned(),
            "--token=Xy7Qz9".to_owned(),
        ];
        assert_eq!(
            BreadcrumbKind::Exec {
                target: &r,
                argv: &argv
            }
            .message(&holding(&["hunter2", "Xy7Qz9"])),
            "rt.exec(db, [psql, -c, 'ALTER USER app PASSWORD '<redacted>'', --token=<redacted>])",
        );
    }

    // spec: ACTU#breadcrumbs
    #[test]
    fn sub_action_message_masks_a_value_its_serialising_would_escape() {
        use seedling_protocol::names::ActionName;
        let name = ActionName::new("migrate").unwrap();
        let mut params = JsonMap::new();
        params.insert(
            "dsn".into(),
            JsonValue::String(r#"password="p\w" host=db"#.into()),
        );
        params.insert("attempts".into(), JsonValue::from(31337));
        let msg = BreadcrumbKind::SubAction {
            name: &name,
            params: &params,
        }
        .message(&holding(&[r#""p\w""#, "31337"]));
        assert_eq!(
            msg,
            r#"Action.invoke(migrate) {"dsn":"password=<redacted> host=db","attempts":"<redacted>"}"#,
        );
    }

    // spec: ACTU#breadcrumbs
    #[test]
    fn unit_create_message_masks_its_source_call() {
        assert_eq!(
            BreadcrumbKind::UnitCreate {
                unit: "seedling-tamanu-anon.service",
                source_call: "rt.start(<image: psql; cmd: --password=hunter2>)",
            }
            .message(&holding(&["hunter2"])),
            "created unit seedling-tamanu-anon.service from rt.start(<image: psql; cmd: --password=<redacted>>)",
        );
    }

    #[test]
    fn signal_message_includes_signal_name() {
        let r = deployment_inst("api");
        assert_eq!(
            BreadcrumbKind::Signal {
                target: &r,
                signal: "SIGHUP"
            }
            .message(&none()),
            "rt.signal(api, SIGHUP)",
        );
    }

    #[test]
    fn warm_images_message_lists_refs() {
        let refs = vec![
            "ghcr.io/example/api:v1".to_owned(),
            "ghcr.io/example/worker:v1".to_owned(),
        ];
        assert_eq!(
            BreadcrumbKind::WarmImages { refs: &refs }.message(&none()),
            "rt.warm_images([ghcr.io/example/api:v1, ghcr.io/example/worker:v1])",
        );
    }

    #[test]
    fn sub_action_message_formats_params() {
        use seedling_protocol::names::ActionName;
        let name = ActionName::new("warm-images").unwrap();
        let mut params = JsonMap::new();
        params.insert("target-version".into(), JsonValue::String("v2.53.3".into()));
        let msg = BreadcrumbKind::SubAction {
            name: &name,
            params: &params,
        }
        .message(&none());
        assert!(
            msg.starts_with("Action.invoke(warm-images) "),
            "expected leading invoke + name, got: {msg}",
        );
        assert!(msg.contains(r#""target-version":"v2.53.3""#));
    }

    #[test]
    fn sub_action_message_omits_params_when_empty() {
        use seedling_protocol::names::ActionName;
        let name = ActionName::new("warm-images").unwrap();
        let params = JsonMap::new();
        assert_eq!(
            BreadcrumbKind::SubAction {
                name: &name,
                params: &params
            }
            .message(&none()),
            "Action.invoke(warm-images)",
        );
    }

    #[test]
    fn unit_create_message_names_unit_and_source() {
        assert_eq!(
            BreadcrumbKind::UnitCreate {
                unit: "seedling-tamanu-api-abc12345.service",
                source_call: "rt.start(deployment/api)",
            }
            .message(&none()),
            "created unit seedling-tamanu-api-abc12345.service from rt.start(deployment/api)",
        );
    }

    #[test]
    fn replay_message_records_operation_and_size() {
        assert_eq!(
            BreadcrumbKind::Replay {
                operation_id: "abc-123",
                committed_len: 7
            }
            .message(&none()),
            "replay pass: op=abc-123 committed=7",
        );
    }

    #[test]
    fn write_message_includes_path_and_length() {
        let target = VolumeWriteTarget::NamedVolume {
            name: "config".into(),
            tmpfs: false,
            writes: Default::default(),
        };
        assert_eq!(
            BreadcrumbKind::Write {
                target: &target,
                path: "/etc/config",
                len: 42
            }
            .message(&none()),
            "rt.write(config, /etc/config, len=42)",
        );
    }
}
