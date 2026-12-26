use std::{
    convert::Infallible,
    sync::{Arc, Mutex, PoisonError},
};

use jiff::Timestamp;
use serde::Serialize;
use tokio::sync::broadcast::{
    self,
    error::{RecvError, TryRecvError},
};

use self::mesh::{MeshChange, MeshEvent};
use crate::{
    actor::Actor,
    names::{
        ActionName, AppName, AppServiceName, ExternalServiceName, ExternalVolumeName, ForwardId,
        GateName, HeldDatabaseId, HeldVolumeId, ParamName, PostgresClusterName, ServiceRef,
        SessionId, ShellName, SiteIngressName, TemplateName, VolumeRef,
    },
};

pub mod mesh;

/// One parameter whose stored value a change moved. An absent value is an
/// unset one; an entry for a secret parameter carries neither value and sets
/// `redacted`.
// spec: EVT#app-events
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParamChangeEntry {
    pub name: ParamName,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_value: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub redacted: bool,
}

impl ParamChangeEntry {
    pub fn new(name: ParamName, previous_value: Option<String>, new_value: Option<String>) -> Self {
        Self {
            name,
            previous_value,
            new_value,
            redacted: false,
        }
    }

    pub fn redacted(name: ParamName) -> Self {
        Self {
            name,
            previous_value: None,
            new_value: None,
            redacted: true,
        }
    }
}

/// What a lifecycle operation runs: an action's closure, or a gate run.
// spec: EVT#operation-events
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationTarget {
    Action(ActionName),
    Gate(GateName),
}

impl OperationTarget {
    pub fn action(&self) -> Option<&ActionName> {
        match self {
            Self::Action(action) => Some(action),
            Self::Gate(_) => None,
        }
    }

    pub fn gate(&self) -> Option<&GateName> {
        match self {
            Self::Action(_) => None,
            Self::Gate(gate) => Some(gate),
        }
    }

    /// The action's or gate's name, for a log line or a label.
    pub fn name(&self) -> &str {
        match self {
            Self::Action(action) => action.as_str(),
            Self::Gate(gate) => gate.as_str(),
        }
    }
}

impl std::fmt::Display for OperationTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Action(action) => write!(f, "{action}"),
            Self::Gate(gate) => write!(f, "gate {gate}"),
        }
    }
}

impl From<ActionName> for OperationTarget {
    fn from(action: ActionName) -> Self {
        Self::Action(action)
    }
}

impl From<GateName> for OperationTarget {
    fn from(gate: GateName) -> Self {
        Self::Gate(gate)
    }
}

// spec: EVT#event-types
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum OiEvent {
    // spec: EVT#event-types
    AppRegistered {
        timestamp: Timestamp,
        app: AppName,
        generation: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    AppDeregistered {
        timestamp: Timestamp,
        app: AppName,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#event-types
    AppSeedRotated {
        timestamp: Timestamp,
        app: AppName,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#event-types
    AppUpdated {
        timestamp: Timestamp,
        app: AppName,
        generation: u64,
        previous_generation: Option<u64>,
        /// The new definition's provenance.
        definition: serde_json::Value,
        /// The parameters changed alongside the definition, in ascending
        /// order of name; absent when none changed.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        changes: Vec<ParamChangeEntry>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#event-types
    /// Emitted on every transition of `AppPhase`. Phase is one of
    /// `"not_installed"`, `"installed"`, `"uninstalling"`.
    /// The WebUI relies on this to refresh after uninstall completes,
    /// because uninstall is not driven by a BSL operation and therefore
    /// does not emit OperationStarted/OperationCompleted.
    AppPhaseChanged {
        timestamp: Timestamp,
        app: AppName,
        phase: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#app-events
    ParamsChanged {
        timestamp: Timestamp,
        app: AppName,
        changes: Vec<ParamChangeEntry>,
        generation: u64,
        previous_generation: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: OPS#initiating-events
    // spec: EVT#event-types
    OperationStarted {
        timestamp: Timestamp,
        app: AppName,
        #[serde(skip_serializing_if = "Option::is_none")]
        action_name: Option<ActionName>,
        #[serde(skip_serializing_if = "Option::is_none")]
        gate: Option<GateName>,
        operation_id: String,
        operation_generation: u64,
        trigger: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: OPS#initiating-events
    OperationCompleted {
        timestamp: Timestamp,
        app: AppName,
        #[serde(skip_serializing_if = "Option::is_none")]
        action_name: Option<ActionName>,
        #[serde(skip_serializing_if = "Option::is_none")]
        gate: Option<GateName>,
        operation_id: String,
        operation_generation: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: OPS#initiating-events
    OperationFailed {
        timestamp: Timestamp,
        app: AppName,
        #[serde(skip_serializing_if = "Option::is_none")]
        action_name: Option<ActionName>,
        #[serde(skip_serializing_if = "Option::is_none")]
        gate: Option<GateName>,
        operation_id: String,
        operation_generation: u64,
        error: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: OPS#cancellation
    OperationCancelled {
        timestamp: Timestamp,
        app: AppName,
        #[serde(skip_serializing_if = "Option::is_none")]
        action_name: Option<ActionName>,
        #[serde(skip_serializing_if = "Option::is_none")]
        gate: Option<GateName>,
        operation_id: String,
        operation_generation: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    FaultFiled {
        timestamp: Timestamp,
        id: String,
        app: AppName,
        resource_type: Option<String>,
        resource_name: Option<String>,
        instance_id: Option<String>,
        kind: String,
        description: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    FaultCleared {
        timestamp: Timestamp,
        id: String,
        app: AppName,
        /// Kind of the fault that was cleared. Mirrors
        /// [`FaultFiled::kind`] so UIs can render a useful summary without
        /// having to remember every fault ID they saw.
        kind: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    ResourceStateChanged {
        timestamp: Timestamp,
        app: AppName,
        resource_type: String,
        resource_name: Option<String>,
        instance_id: String,
        state: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: APPS#resources
    InstanceHealthChanged {
        timestamp: Timestamp,
        app: AppName,
        resource_type: String,
        resource_name: Option<String>,
        instance_id: String,
        health: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    ShellStarted {
        timestamp: Timestamp,
        session_id: SessionId,
        app: AppName,
        name: ShellName,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    ShellExited {
        timestamp: Timestamp,
        session_id: SessionId,
        exit_code: i32,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    ForwardStarted {
        timestamp: Timestamp,
        forward_id: ForwardId,
        app: AppName,
        service: String,
        port: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    ForwardStopped {
        timestamp: Timestamp,
        forward_id: ForwardId,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    ScaleChanged {
        timestamp: Timestamp,
        app: AppName,
        deployment: String,
        scale: u16,
        /// `None` where the effective scale before the change cannot be read.
        // spec: EVT#app-events
        previous_scale: Option<u16>,
        bounds_low: u16,
        bounds_high: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: CTL#app-priority
    AppPriorityChanged {
        timestamp: Timestamp,
        app: AppName,
        priority: String,
        previous_priority: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: CTL#deployment-restart
    DeploymentRestarted {
        timestamp: Timestamp,
        app: AppName,
        deployment: String,
        restart_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: CTL#resource-stop
    ResourceStopped {
        timestamp: Timestamp,
        app: AppName,
        kind: String,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: CTL#resource-stop
    ResourceUnstopped {
        timestamp: Timestamp,
        app: AppName,
        kind: String,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#app-events
    GateStateChanged {
        timestamp: Timestamp,
        app: AppName,
        gate: GateName,
        state: String,
        previous_state: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    ServerBusy {
        timestamp: Timestamp,
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    /// Written to one subscriber in place of events it fell too far behind to
    /// receive. `skipped` is absent when the number is unknown.
    // spec: EVT#gaps
    EventsDropped {
        timestamp: Timestamp,
        #[serde(skip_serializing_if = "Option::is_none")]
        skipped: Option<u64>,
    },
    // spec: CNPM#enrolling
    // spec: CNPM#importing
    CanopyEnrolled {
        timestamp: Timestamp,
        server_id: String,
        /// `enrol` or `import`, naming how the registration was made.
        via: CanopyEnrolledVia,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: CNPM#unenrolling
    CanopyUnenrolled {
        timestamp: Timestamp,
        /// The server identifier of the registration discarded.
        server_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: CNPM#exporting
    CanopyExported {
        timestamp: Timestamp,
        server_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: CNPM#changing-dns-settings
    CanopyDnsChanged {
        timestamp: Timestamp,
        /// Whether DNS publishing is on after the change.
        enabled: bool,
        /// The DNS addresses after the change.
        addresses: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: BKPM#run-events
    BackupStarted {
        timestamp: Timestamp,
        backup_type: String,
        run_id: String,
        trigger: crate::backups::Trigger,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: BKPM#run-events
    BackupEnded {
        timestamp: Timestamp,
        backup_type: String,
        run_id: String,
        outcome: crate::backups::Ending,
    },
    HeldVolumeCreated {
        timestamp: Timestamp,
        held_id: HeldVolumeId,
        app: AppName,
        volume_name: String,
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    HeldVolumeDeleted {
        timestamp: Timestamp,
        held_id: HeldVolumeId,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#postgres-events
    PostgresClusterCreated {
        timestamp: Timestamp,
        cluster: PostgresClusterName,
        major: u32,
        base_image: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#postgres-events
    PostgresClusterUpdated {
        timestamp: Timestamp,
        cluster: PostgresClusterName,
        /// Each member of the change set, keyed as the request names it, with
        /// its new value.
        changes: serde_json::Map<String, serde_json::Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#postgres-events
    PostgresClusterRestarted {
        timestamp: Timestamp,
        cluster: PostgresClusterName,
        /// `operator`, or `base_image` for a restart a base image change made.
        cause: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#postgres-events
    PostgresBudgetUpdated {
        timestamp: Timestamp,
        /// Each member the request named, with its new value, `null` for one
        /// returned to its default.
        changes: serde_json::Map<String, serde_json::Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#postgres-events
    PostgresClusterDeleted {
        timestamp: Timestamp,
        cluster: PostgresClusterName,
        /// The held volume holding the cluster's data, `None` where the data
        /// had no storage to hold.
        held_id: Option<HeldVolumeId>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#postgres-events
    PostgresCatalogChanged {
        timestamp: Timestamp,
        /// `base` or `extension`.
        kind: String,
        major: u32,
        /// The extension image's name, absent for a base image.
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// The image added, absent where an entry was removed.
        #[serde(skip_serializing_if = "Option::is_none")]
        image: Option<String>,
        /// An added extension entry's library directories.
        #[serde(skip_serializing_if = "Option::is_none")]
        library_dirs: Option<Vec<String>>,
        /// An added extension entry's environment variables.
        #[serde(skip_serializing_if = "Option::is_none")]
        env: Option<std::collections::BTreeMap<String, String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#postgres-events
    PostgresDatabaseMapped {
        timestamp: Timestamp,
        app: AppName,
        database: String,
        cluster: PostgresClusterName,
        /// Whether the mapping took over a database the cluster held.
        adopted: bool,
        /// The held database the mapping restored, where it did.
        #[serde(skip_serializing_if = "Option::is_none")]
        restored: Option<HeldDatabaseId>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#postgres-events
    PostgresDatabaseRemapped {
        timestamp: Timestamp,
        app: AppName,
        database: String,
        cluster: PostgresClusterName,
        previous_cluster: PostgresClusterName,
        /// The held database left on the previous cluster.
        #[serde(skip_serializing_if = "Option::is_none")]
        held_database_id: Option<HeldDatabaseId>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#postgres-events
    PostgresDatabaseUnmapped {
        timestamp: Timestamp,
        app: AppName,
        database: String,
        cluster: PostgresClusterName,
        #[serde(skip_serializing_if = "Option::is_none")]
        held_database_id: Option<HeldDatabaseId>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#postgres-events
    PostgresDatabaseHeld {
        timestamp: Timestamp,
        held_database_id: HeldDatabaseId,
        app: AppName,
        database: String,
        cluster: PostgresClusterName,
        /// Why it was held, for a person to read.
        description: String,
        /// Absent where the runtime held it of its own accord, as an
        /// uninstall's teardown does.
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#postgres-events
    PostgresHeldDatabaseDropped {
        timestamp: Timestamp,
        held_database_id: HeldDatabaseId,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: ACTU#held-volumes
    HeldVolumeRestored {
        timestamp: Timestamp,
        held_id: HeldVolumeId,
        /// Name of the new managed site volume the held data became.
        site_name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#site-volumes
    SiteVolumeCreated {
        timestamp: Timestamp,
        name: String,
        /// "managed" or "bind".
        kind: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        host_path: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#site-volumes
    SiteVolumeDeleted {
        timestamp: Timestamp,
        name: String,
        /// "managed", "bind", or "snapshot".
        kind: String,
        /// Set when the deletion routed through the held-volume mechanism;
        /// absent for bind site volumes whose host path is left untouched.
        #[serde(skip_serializing_if = "Option::is_none")]
        held_id: Option<HeldVolumeId>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#site-volume-snapshots
    SiteVolumeSnapshotted {
        timestamp: Timestamp,
        name: String,
        source: VolumeRef,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#snapshot-promotion
    SiteVolumePromoted {
        timestamp: Timestamp,
        name: String,
        source: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#external-mappings
    ExternalVolumeMapped {
        timestamp: Timestamp,
        app: AppName,
        external_name: ExternalVolumeName,
        target: VolumeRef,
        read_only: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#external-mappings
    ExternalVolumeUnmapped {
        timestamp: Timestamp,
        app: AppName,
        external_name: ExternalVolumeName,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#external-mappings
    ExternalVolumeRemapped {
        timestamp: Timestamp,
        app: AppName,
        external_name: ExternalVolumeName,
        target: VolumeRef,
        read_only: bool,
        previous_target: VolumeRef,
        previous_read_only: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#site-service-lifecycle
    SiteServiceCreated {
        timestamp: Timestamp,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#site-service-lifecycle
    SiteServiceDeleted {
        timestamp: Timestamp,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#site-service-lifecycle
    SiteServiceEndpointAdded {
        timestamp: Timestamp,
        name: String,
        service_port: u16,
        protocol: String,
        remote_host: String,
        remote_port: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#site-service-lifecycle
    SiteServiceEndpointRemoved {
        timestamp: Timestamp,
        name: String,
        service_port: u16,
        protocol: String,
        remote_host: String,
        remote_port: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#external-mappings
    ExternalServiceMapped {
        timestamp: Timestamp,
        app: AppName,
        external_name: ExternalServiceName,
        target: ServiceRef,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#external-mappings
    ExternalServiceUnmapped {
        timestamp: Timestamp,
        app: AppName,
        external_name: ExternalServiceName,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#external-mappings
    ExternalServiceRemapped {
        timestamp: Timestamp,
        app: AppName,
        external_name: ExternalServiceName,
        target: ServiceRef,
        previous_target: ServiceRef,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#attachments
    SiteIngressCreated {
        timestamp: Timestamp,
        name: SiteIngressName,
        hostname: String,
        /// "manual" | "discovered"
        source: String,
        /// Provider id when source is "discovered" (e.g. "tailscale").
        #[serde(skip_serializing_if = "Option::is_none")]
        discovered_provider: Option<String>,
        /// "acme" | "tailscale" | "internal" | "none"
        tls_provider: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#attachments
    SiteIngressUpdated {
        timestamp: Timestamp,
        name: SiteIngressName,
        /// New hostname (may be unchanged from prior state).
        hostname: String,
        /// New TLS provider (may be unchanged from prior state).
        tls_provider: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#attachments
    SiteIngressDeleted {
        timestamp: Timestamp,
        name: SiteIngressName,
        /// "manual" | "discovered"
        source: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#attachments
    SiteIngressAttachmentAdded {
        timestamp: Timestamp,
        name: SiteIngressName,
        port: u16,
        protocol: String,
        /// The target the attachment has, or had when it was removed.
        #[serde(flatten)]
        target: AttachmentTargetFields,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#attachments
    SiteIngressAttachmentUpdated {
        timestamp: Timestamp,
        name: SiteIngressName,
        port: u16,
        protocol: String,
        /// The target the attachment has, or had when it was removed.
        #[serde(flatten)]
        target: AttachmentTargetFields,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: SITE#attachments
    SiteIngressAttachmentRemoved {
        timestamp: Timestamp,
        name: SiteIngressName,
        port: u16,
        protocol: String,
        /// The target the attachment has, or had when it was removed.
        #[serde(flatten)]
        target: AttachmentTargetFields,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: AUD#entries
    TemplateCreated {
        timestamp: Timestamp,
        name: TemplateName,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: AUD#entries
    TemplateUpdated {
        timestamp: Timestamp,
        name: TemplateName,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: AUD#entries
    TemplateRemoved {
        timestamp: Timestamp,
        name: TemplateName,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: AUD#entries
    TemplateInstantiated {
        timestamp: Timestamp,
        template: TemplateName,
        app: AppName,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<Arc<Actor>>,
    },
    // spec: EVT#mesh-events
    #[serde(untagged)]
    Mesh(MeshEvent),
}

/// A change to the host catalog, as `PostgresCatalogChanged` reports it.
#[derive(Debug, Clone)]
pub struct PostgresCatalogChange {
    /// `base` or `extension`.
    pub kind: String,
    pub major: u32,
    /// The extension image's name, `None` for a base image.
    pub name: Option<String>,
    /// The entry added, `None` where one was removed.
    pub added: Option<PostgresCatalogImage>,
}

/// The image of an entry added to the host catalog.
#[derive(Debug, Clone)]
pub struct PostgresCatalogImage {
    pub image: String,
    pub library_dirs: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
}

/// The target of a site ingress attachment, as an event reports it.
#[derive(Debug, Clone, Copy)]
pub enum AttachmentTargetRef<'a> {
    Forward {
        app: &'a AppName,
        service: &'a AppServiceName,
    },
    Redirect {
        url: &'a str,
        code: u16,
        preserve_path: bool,
    },
}

/// The members of an attachment's target that its events carry.
#[derive(Debug, Clone, Serialize)]
pub struct AttachmentTargetFields {
    target_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_app: Option<AppName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_service: Option<AppServiceName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    redirect_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    redirect_code: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    redirect_preserve_path: Option<bool>,
}

impl From<AttachmentTargetRef<'_>> for AttachmentTargetFields {
    fn from(target: AttachmentTargetRef<'_>) -> Self {
        match target {
            AttachmentTargetRef::Forward { app, service } => Self {
                target_kind: "forward".to_owned(),
                target_app: Some(app.clone()),
                target_service: Some(service.clone()),
                redirect_url: None,
                redirect_code: None,
                redirect_preserve_path: None,
            },
            AttachmentTargetRef::Redirect {
                url,
                code,
                preserve_path,
            } => Self {
                target_kind: "redirect".to_owned(),
                target_app: None,
                target_service: None,
                redirect_url: Some(url.to_owned()),
                redirect_code: Some(code),
                redirect_preserve_path: Some(preserve_path),
            },
        }
    }
}

/// An event as the host publishes it, with the identifier that places it among
/// the host's other events.
// spec: EVT#event-objects
#[derive(Debug, Clone, Serialize)]
pub struct PublishedEvent {
    pub event_id: u64,
    /// Whether it was in the event history before it was published.
    #[serde(skip)]
    pub recorded: bool,
    #[serde(flatten)]
    pub event: OiEvent,
}

/// Publishes events, through its event-emission methods, to every receiver
/// subscribed.
#[derive(Clone, Debug)]
pub struct EventSender {
    tx: broadcast::Sender<PublishedEvent>,
    /// The identifier last given out. Held while the event is sent, so that
    /// receivers see events in the order of their identifiers.
    last_id: Arc<Mutex<u64>>,
}

/// Receives the events published since it subscribed.
#[derive(Debug)]
pub struct EventReceiver(broadcast::Receiver<PublishedEvent>);

impl EventReceiver {
    pub async fn recv(&mut self) -> Result<OiEvent, RecvError> {
        Ok(self.recv_published().await?.event)
    }

    pub fn try_recv(&mut self) -> Result<OiEvent, TryRecvError> {
        Ok(self.try_recv_published()?.event)
    }

    pub async fn recv_published(&mut self) -> Result<PublishedEvent, RecvError> {
        self.0.recv().await
    }

    pub fn try_recv_published(&mut self) -> Result<PublishedEvent, TryRecvError> {
        self.0.try_recv()
    }
}

/// How a Canopy registration was made, as `CanopyEnrolled` reports it.
// spec: EVT#server-events
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CanopyEnrolledVia {
    Enrol,
    Import,
}

/// How many events a receiver may fall behind by before it misses some.
pub const DEFAULT_CAPACITY: usize = 256;

/// A channel for a host that has published no event before.
pub fn new_event_channel() -> EventSender {
    event_channel(DEFAULT_CAPACITY, 0)
}

/// A channel on which a receiver may fall `capacity` events behind, and whose
/// every event has an identifier greater than `last_id`, the greatest the host
/// has given out so far as it knows.
// spec: EVT#event-objects
pub fn event_channel(capacity: usize, last_id: u64) -> EventSender {
    let (tx, _) = broadcast::channel(capacity);
    EventSender {
        tx,
        last_id: Arc::new(Mutex::new(last_id)),
    }
}

fn now() -> Timestamp {
    Timestamp::now()
}

impl OiEvent {
    pub fn events_dropped(skipped: Option<u64>) -> Self {
        Self::EventsDropped {
            timestamp: now(),
            skipped,
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Snapshot of an external volume mapping's target. Used to emit remap
/// events without forcing the caller to stringify fields twice.
#[derive(Clone, Debug)]
pub struct ExternalMappingSnapshot<'a> {
    pub target: &'a VolumeRef,
    pub read_only: bool,
}

/// Snapshot of an external service mapping's target, used by the remap
/// event emitter to carry both the new and previous target in a single
/// call.
#[derive(Clone, Debug)]
pub struct ExternalServiceMappingSnapshot<'a> {
    pub target: &'a ServiceRef,
}

impl EventSender {
    pub fn subscribe(&self) -> EventReceiver {
        EventReceiver(self.tx.subscribe())
    }

    /// Publish the event `stamp` builds, under the next identifier, at the
    /// time that identifier is taken.
    ///
    /// Identifiers follow the clock, in microseconds, wherever it has moved on
    /// from the last one. An event that was published and never recorded, so
    /// that a restart knows nothing of it, still has a lesser identifier than
    /// the events after the restart.
    ///
    /// An event occurs when its identifier is taken, so that an event's
    /// identifier is never below when it occurred, events that go one way by
    /// identifier never go the other way by time, and a restart under a clock
    /// put back since stamps nothing before the last event published, whose
    /// identifier the host carries over.
    // spec: EVT#event-objects
    // spec: EVT#ordering
    fn emit_with(&self, stamp: impl FnOnce(Timestamp) -> OiEvent) {
        let Ok(()) = self.emit_after(stamp, false, |_| Ok::<_, Infallible>(()));
    }

    /// Publish an event as [`Self::emit_with`] does once `first` has been done
    /// with it, and not at all where that fails.
    fn emit_after<E>(
        &self,
        stamp: impl FnOnce(Timestamp) -> OiEvent,
        recorded: bool,
        first: impl FnOnce(&PublishedEvent) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut last_id = self.last_id.lock().unwrap_or_else(PoisonError::into_inner);
        let now = u64::try_from(now().as_microsecond()).unwrap_or(0);
        let event_id = now.max(*last_id + 1);
        let at = i64::try_from(event_id)
            .ok()
            .and_then(|at| Timestamp::from_microsecond(at).ok())
            .unwrap_or(Timestamp::MAX);
        let event = PublishedEvent {
            event_id,
            recorded,
            event: stamp(at),
        };
        first(&event)?;
        *last_id = event_id;
        let _ = self.tx.send(event);
        Ok(())
    }

    // spec: EVT#mesh-events
    pub fn mesh(&self, what: MeshChange, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| {
            OiEvent::Mesh(MeshEvent {
                what,
                timestamp,
                actor,
            })
        });
    }

    /// Publish a mesh event that `record` puts in the event history first, so
    /// that it's there together with whatever else is recorded of it.
    ///
    /// No other event is published until that returns, so it must wait for
    /// nothing that may publish one.
    // spec: MPRC#reports
    pub fn mesh_recorded<E>(
        &self,
        what: MeshChange,
        actor: Option<Arc<Actor>>,
        record: impl FnOnce(&PublishedEvent) -> Result<(), E>,
    ) -> Result<(), E> {
        let stamp = |timestamp| {
            OiEvent::Mesh(MeshEvent {
                what,
                timestamp,
                actor,
            })
        };
        self.emit_after(stamp, true, record)
    }

    pub fn app_registered(&self, app: &AppName, generation: u64, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::AppRegistered {
            timestamp,
            app: app.clone(),
            generation,
            actor,
        });
    }

    pub fn app_deregistered(&self, app: &AppName, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::AppDeregistered {
            timestamp,
            app: app.clone(),
            actor,
        });
    }

    pub fn app_seed_rotated(&self, app: &AppName, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::AppSeedRotated {
            timestamp,
            app: app.clone(),
            actor,
        });
    }

    pub fn app_updated(
        &self,
        app: &AppName,
        generation: u64,
        previous_generation: Option<u64>,
        definition: serde_json::Value,
        changes: Vec<ParamChangeEntry>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::AppUpdated {
            timestamp,
            app: app.clone(),
            generation,
            previous_generation,
            definition,
            changes,
            actor,
        });
    }

    // spec: PRM#parameter-changes
    pub fn params_changed(
        &self,
        app: &AppName,
        changes: Vec<ParamChangeEntry>,
        generation: u64,
        previous_generation: u64,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::ParamsChanged {
            timestamp,
            app: app.clone(),
            changes,
            generation,
            previous_generation,
            actor,
        });
    }

    /// Emit `AppPhaseChanged`. `phase` is the lowercase snake-case phase name
    /// matching [`crate::events::OiEvent::AppPhaseChanged::phase`].
    pub fn app_phase_changed(&self, app: &AppName, phase: &str, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::AppPhaseChanged {
            timestamp,
            app: app.clone(),
            phase: phase.to_owned(),
            actor,
        });
    }

    // spec: CTL#app-priority
    /// Emit an app-priority-change event.
    pub fn app_priority_changed(
        &self,
        app: &AppName,
        priority: &str,
        previous_priority: &str,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::AppPriorityChanged {
            timestamp,
            app: app.clone(),
            priority: priority.to_owned(),
            previous_priority: previous_priority.to_owned(),
            actor,
        });
    }

    /// Build a context for scale-change events.
    /// Captures the deployment identity and bounds; call `.changed(new, prev)` to emit.
    pub fn scale(
        &self,
        app: AppName,
        deployment: impl Into<String>,
        bounds_low: u16,
        bounds_high: u16,
        actor: Option<Arc<Actor>>,
    ) -> ScaleEventCtx {
        ScaleEventCtx {
            tx: self.clone(),
            app,
            deployment: deployment.into(),
            bounds_low,
            bounds_high,
            actor,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "three optional resource qualifier fields mirror OiEvent::FaultFiled and cannot be meaningfully collapsed"
    )]
    pub fn fault_filed(
        &self,
        id: &str,
        app: &AppName,
        resource_type: Option<&str>,
        resource_name: Option<&str>,
        instance_id: Option<&str>,
        kind: &str,
        description: &str,
    ) {
        self.emit_with(|timestamp| OiEvent::FaultFiled {
            timestamp,
            id: id.to_owned(),
            app: app.clone(),
            resource_type: resource_type.map(str::to_owned),
            resource_name: resource_name.map(str::to_owned),
            instance_id: instance_id.map(str::to_owned),
            kind: kind.to_owned(),
            description: description.to_owned(),
            actor: None,
        });
    }

    pub fn fault_cleared(&self, id: &str, app: &AppName, kind: &str, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::FaultCleared {
            timestamp,
            id: id.to_owned(),
            app: app.clone(),
            kind: kind.to_owned(),
            actor,
        });
    }

    pub fn resource_state_changed(
        &self,
        app: &AppName,
        resource_type: &str,
        resource_name: Option<&str>,
        instance_id: &str,
        state: &str,
    ) {
        self.emit_with(|timestamp| OiEvent::ResourceStateChanged {
            timestamp,
            app: app.clone(),
            resource_type: resource_type.to_owned(),
            resource_name: resource_name.map(str::to_owned),
            instance_id: instance_id.to_owned(),
            state: state.to_owned(),
            actor: None,
        });
    }

    // spec: APPS#resources
    pub fn instance_health_changed(
        &self,
        app: &AppName,
        resource_type: &str,
        resource_name: Option<&str>,
        instance_id: &str,
        health: Option<&str>,
    ) {
        self.emit_with(|timestamp| OiEvent::InstanceHealthChanged {
            timestamp,
            app: app.clone(),
            resource_type: resource_type.to_owned(),
            resource_name: resource_name.map(str::to_owned),
            instance_id: instance_id.to_owned(),
            health: health.map(str::to_owned),
            actor: None,
        });
    }

    // spec: SHL#session-events
    pub fn shell_started(
        &self,
        session_id: SessionId,
        app: &AppName,
        name: &ShellName,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::ShellStarted {
            timestamp,
            session_id,
            app: app.clone(),
            name: name.clone(),
            actor,
        });
    }

    // spec: SHL#session-end
    pub fn shell_exited(&self, session_id: SessionId, exit_code: i32, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::ShellExited {
            timestamp,
            session_id,
            exit_code,
            actor,
        });
    }

    // spec: FWD#forward-events
    pub fn forward_started(
        &self,
        forward_id: ForwardId,
        app: &AppName,
        service: &str,
        port: u16,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::ForwardStarted {
            timestamp,
            forward_id,
            app: app.clone(),
            service: service.to_owned(),
            port,
            actor,
        });
    }

    // spec: FWD#forward-events
    pub fn forward_stopped(&self, forward_id: ForwardId, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::ForwardStopped {
            timestamp,
            forward_id,
            actor,
        });
    }

    // spec: CNPM#enrolling
    // spec: CNPM#importing
    pub fn canopy_enrolled(
        &self,
        server_id: &str,
        via: CanopyEnrolledVia,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::CanopyEnrolled {
            timestamp,
            server_id: server_id.to_owned(),
            via,
            actor,
        });
    }

    // spec: CNPM#unenrolling
    pub fn canopy_unenrolled(&self, server_id: &str, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::CanopyUnenrolled {
            timestamp,
            server_id: server_id.to_owned(),
            actor,
        });
    }

    // spec: CNPM#exporting
    pub fn canopy_exported(&self, server_id: &str, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::CanopyExported {
            timestamp,
            server_id: server_id.to_owned(),
            actor,
        });
    }

    // spec: CNPM#changing-dns-settings
    pub fn canopy_dns_changed(
        &self,
        enabled: bool,
        addresses: Vec<String>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::CanopyDnsChanged {
            timestamp,
            enabled,
            addresses,
            actor,
        });
    }

    // spec: BKPM#run-events
    pub fn backup_started(
        &self,
        backup_type: &str,
        run_id: &str,
        trigger: crate::backups::Trigger,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::BackupStarted {
            timestamp,
            backup_type: backup_type.to_owned(),
            run_id: run_id.to_owned(),
            trigger,
            actor,
        });
    }

    // spec: BKPM#run-events
    pub fn backup_ended(&self, backup_type: &str, run_id: &str, outcome: crate::backups::Ending) {
        self.emit_with(|timestamp| OiEvent::BackupEnded {
            timestamp,
            backup_type: backup_type.to_owned(),
            run_id: run_id.to_owned(),
            outcome,
        });
    }

    pub fn server_busy(&self, reason: &str) {
        self.emit_with(|timestamp| OiEvent::ServerBusy {
            timestamp,
            reason: reason.to_owned(),
            actor: None,
        });
    }

    // spec: ACTU#held-volumes
    pub fn held_volume_created(
        &self,
        held_id: HeldVolumeId,
        app: &AppName,
        volume_name: &str,
        reason: &str,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::HeldVolumeCreated {
            timestamp,
            held_id,
            app: app.clone(),
            volume_name: volume_name.to_owned(),
            reason: reason.to_owned(),
            actor,
        });
    }

    // spec: ACTU#held-volumes
    pub fn held_volume_deleted(&self, held_id: HeldVolumeId, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::HeldVolumeDeleted {
            timestamp,
            held_id,
            actor,
        });
    }

    // spec: EVT#postgres-events
    pub fn postgres_cluster_created(
        &self,
        cluster: &PostgresClusterName,
        major: u32,
        base_image: &str,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::PostgresClusterCreated {
            timestamp,
            cluster: cluster.clone(),
            major,
            base_image: base_image.to_owned(),
            actor,
        });
    }

    // spec: EVT#postgres-events
    pub fn postgres_cluster_updated(
        &self,
        cluster: &PostgresClusterName,
        changes: serde_json::Map<String, serde_json::Value>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::PostgresClusterUpdated {
            timestamp,
            cluster: cluster.clone(),
            changes,
            actor,
        });
    }

    // spec: EVT#postgres-events
    pub fn postgres_cluster_restarted(
        &self,
        cluster: &PostgresClusterName,
        cause: &str,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::PostgresClusterRestarted {
            timestamp,
            cluster: cluster.clone(),
            cause: cause.to_owned(),
            actor,
        });
    }

    // spec: EVT#postgres-events
    pub fn postgres_budget_updated(
        &self,
        changes: serde_json::Map<String, serde_json::Value>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::PostgresBudgetUpdated {
            timestamp,
            changes,
            actor,
        });
    }

    // spec: EVT#postgres-events
    pub fn postgres_cluster_deleted(
        &self,
        cluster: &PostgresClusterName,
        held_id: Option<HeldVolumeId>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::PostgresClusterDeleted {
            timestamp,
            cluster: cluster.clone(),
            held_id,
            actor,
        });
    }

    // spec: EVT#postgres-events
    pub fn postgres_catalog_changed(
        &self,
        change: PostgresCatalogChange,
        actor: Option<Arc<Actor>>,
    ) {
        let PostgresCatalogChange {
            kind,
            major,
            name,
            added,
        } = change;
        let (image, library_dirs, env) = match added {
            None => (None, None, None),
            Some(added) => {
                let extension = name.is_some();
                (
                    Some(added.image),
                    extension.then_some(added.library_dirs),
                    extension.then_some(added.env),
                )
            }
        };
        self.emit_with(|timestamp| OiEvent::PostgresCatalogChanged {
            timestamp,
            kind,
            major,
            name,
            image,
            library_dirs,
            env,
            actor,
        });
    }

    // spec: EVT#postgres-events
    pub fn postgres_database_mapped(
        &self,
        app: &AppName,
        database: &str,
        cluster: &PostgresClusterName,
        adopted: bool,
        restored: Option<HeldDatabaseId>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::PostgresDatabaseMapped {
            timestamp,
            app: app.clone(),
            database: database.to_owned(),
            cluster: cluster.clone(),
            adopted,
            restored,
            actor,
        });
    }

    // spec: EVT#postgres-events
    pub fn postgres_database_remapped(
        &self,
        app: &AppName,
        database: &str,
        cluster: &PostgresClusterName,
        previous_cluster: &PostgresClusterName,
        held_database_id: Option<HeldDatabaseId>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::PostgresDatabaseRemapped {
            timestamp,
            app: app.clone(),
            database: database.to_owned(),
            cluster: cluster.clone(),
            previous_cluster: previous_cluster.clone(),
            held_database_id,
            actor,
        });
    }

    // spec: EVT#postgres-events
    pub fn postgres_database_unmapped(
        &self,
        app: &AppName,
        database: &str,
        cluster: &PostgresClusterName,
        held_database_id: Option<HeldDatabaseId>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::PostgresDatabaseUnmapped {
            timestamp,
            app: app.clone(),
            database: database.to_owned(),
            cluster: cluster.clone(),
            held_database_id,
            actor,
        });
    }

    // spec: EVT#postgres-events
    pub fn postgres_database_held(
        &self,
        held_database_id: HeldDatabaseId,
        app: &AppName,
        database: &str,
        cluster: &PostgresClusterName,
        description: &str,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::PostgresDatabaseHeld {
            timestamp,
            held_database_id,
            app: app.clone(),
            database: database.to_owned(),
            cluster: cluster.clone(),
            description: description.to_owned(),
            actor,
        });
    }

    // spec: EVT#postgres-events
    pub fn postgres_held_database_dropped(
        &self,
        held_database_id: HeldDatabaseId,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::PostgresHeldDatabaseDropped {
            timestamp,
            held_database_id,
            actor,
        });
    }

    // spec: ACTU#held-volumes
    pub fn held_volume_restored(
        &self,
        held_id: HeldVolumeId,
        site_name: &str,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::HeldVolumeRestored {
            timestamp,
            held_id,
            site_name: site_name.to_owned(),
            actor,
        });
    }

    // spec: SITE#site-volumes
    pub fn site_volume_created(
        &self,
        name: &str,
        kind: &str,
        host_path: Option<&str>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteVolumeCreated {
            timestamp,
            name: name.to_owned(),
            kind: kind.to_owned(),
            host_path: host_path.map(str::to_owned),
            actor,
        });
    }

    // spec: SITE#site-volumes
    pub fn site_volume_deleted(
        &self,
        name: &str,
        kind: &str,
        held_id: Option<HeldVolumeId>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteVolumeDeleted {
            timestamp,
            name: name.to_owned(),
            kind: kind.to_owned(),
            held_id,
            actor,
        });
    }

    // spec: SITE#site-volume-snapshots
    pub fn site_volume_snapshotted(
        &self,
        name: &str,
        source: &VolumeRef,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteVolumeSnapshotted {
            timestamp,
            name: name.to_owned(),
            source: source.clone(),
            actor,
        });
    }

    // spec: SITE#snapshot-promotion
    pub fn site_volume_promoted(&self, name: &str, source: &str, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::SiteVolumePromoted {
            timestamp,
            name: name.to_owned(),
            source: source.to_owned(),
            actor,
        });
    }

    // spec: SITE#external-mappings
    pub fn external_volume_mapped(
        &self,
        app: &AppName,
        external_name: &ExternalVolumeName,
        target: &VolumeRef,
        read_only: bool,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::ExternalVolumeMapped {
            timestamp,
            app: app.clone(),
            external_name: external_name.clone(),
            target: target.clone(),
            read_only,
            actor,
        });
    }

    // spec: SITE#external-mappings
    pub fn external_volume_unmapped(
        &self,
        app: &AppName,
        external_name: &ExternalVolumeName,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::ExternalVolumeUnmapped {
            timestamp,
            app: app.clone(),
            external_name: external_name.clone(),
            actor,
        });
    }

    // spec: SITE#external-mappings
    pub fn external_volume_remapped(
        &self,
        app: &AppName,
        external_name: &ExternalVolumeName,
        new: ExternalMappingSnapshot<'_>,
        previous: ExternalMappingSnapshot<'_>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::ExternalVolumeRemapped {
            timestamp,
            app: app.clone(),
            external_name: external_name.clone(),
            target: new.target.clone(),
            read_only: new.read_only,
            previous_target: previous.target.clone(),
            previous_read_only: previous.read_only,
            actor,
        });
    }

    // spec: SITE#site-service-lifecycle
    pub fn site_service_created(
        &self,
        name: &str,
        description: Option<&str>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteServiceCreated {
            timestamp,
            name: name.to_owned(),
            description: description.map(str::to_owned),
            actor,
        });
    }

    // spec: SITE#site-service-lifecycle
    pub fn site_service_deleted(&self, name: &str, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::SiteServiceDeleted {
            timestamp,
            name: name.to_owned(),
            actor,
        });
    }

    // spec: SITE#site-service-lifecycle
    #[allow(clippy::too_many_arguments)]
    pub fn site_service_endpoint_added(
        &self,
        name: &str,
        service_port: u16,
        protocol: &str,
        remote_host: &str,
        remote_port: u16,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteServiceEndpointAdded {
            timestamp,
            name: name.to_owned(),
            service_port,
            protocol: protocol.to_owned(),
            remote_host: remote_host.to_owned(),
            remote_port,
            actor,
        });
    }

    // spec: SITE#site-service-lifecycle
    #[allow(clippy::too_many_arguments)]
    pub fn site_service_endpoint_removed(
        &self,
        name: &str,
        service_port: u16,
        protocol: &str,
        remote_host: &str,
        remote_port: u16,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteServiceEndpointRemoved {
            timestamp,
            name: name.to_owned(),
            service_port,
            protocol: protocol.to_owned(),
            remote_host: remote_host.to_owned(),
            remote_port,
            actor,
        });
    }

    // spec: SITE#external-mappings
    pub fn external_service_mapped(
        &self,
        app: &AppName,
        external_name: &ExternalServiceName,
        target: &ServiceRef,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::ExternalServiceMapped {
            timestamp,
            app: app.clone(),
            external_name: external_name.clone(),
            target: target.clone(),
            actor,
        });
    }

    // spec: SITE#external-mappings
    pub fn external_service_unmapped(
        &self,
        app: &AppName,
        external_name: &ExternalServiceName,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::ExternalServiceUnmapped {
            timestamp,
            app: app.clone(),
            external_name: external_name.clone(),
            actor,
        });
    }

    // spec: SITE#external-mappings
    pub fn external_service_remapped(
        &self,
        app: &AppName,
        external_name: &ExternalServiceName,
        new: ExternalServiceMappingSnapshot<'_>,
        previous: ExternalServiceMappingSnapshot<'_>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::ExternalServiceRemapped {
            timestamp,
            app: app.clone(),
            external_name: external_name.clone(),
            target: new.target.clone(),
            previous_target: previous.target.clone(),
            actor,
        });
    }

    // spec: SITE#attachments
    #[allow(clippy::too_many_arguments)]
    pub fn site_ingress_created(
        &self,
        name: &SiteIngressName,
        hostname: &str,
        source: &str,
        discovered_provider: Option<&str>,
        tls_provider: &str,
        description: Option<&str>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteIngressCreated {
            timestamp,
            name: name.clone(),
            hostname: hostname.to_owned(),
            source: source.to_owned(),
            discovered_provider: discovered_provider.map(str::to_owned),
            tls_provider: tls_provider.to_owned(),
            description: description.map(str::to_owned),
            actor,
        });
    }

    // spec: SITE#attachments
    pub fn site_ingress_updated(
        &self,
        name: &SiteIngressName,
        hostname: &str,
        tls_provider: &str,
        description: Option<&str>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteIngressUpdated {
            timestamp,
            name: name.clone(),
            hostname: hostname.to_owned(),
            tls_provider: tls_provider.to_owned(),
            description: description.map(str::to_owned),
            actor,
        });
    }

    // spec: SITE#attachments
    pub fn site_ingress_deleted(
        &self,
        name: &SiteIngressName,
        source: &str,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteIngressDeleted {
            timestamp,
            name: name.clone(),
            source: source.to_owned(),
            actor,
        });
    }

    // spec: SITE#attachments
    pub fn site_ingress_attachment_added(
        &self,
        name: &SiteIngressName,
        port: u16,
        protocol: &str,
        target: AttachmentTargetRef<'_>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteIngressAttachmentAdded {
            timestamp,
            name: name.clone(),
            port,
            protocol: protocol.to_owned(),
            target: target.into(),
            actor,
        });
    }

    // spec: SITE#attachments
    pub fn site_ingress_attachment_updated(
        &self,
        name: &SiteIngressName,
        port: u16,
        protocol: &str,
        target: AttachmentTargetRef<'_>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteIngressAttachmentUpdated {
            timestamp,
            name: name.clone(),
            port,
            protocol: protocol.to_owned(),
            target: target.into(),
            actor,
        });
    }

    // spec: SITE#attachments
    pub fn site_ingress_attachment_removed(
        &self,
        name: &SiteIngressName,
        port: u16,
        protocol: &str,
        target: AttachmentTargetRef<'_>,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::SiteIngressAttachmentRemoved {
            timestamp,
            name: name.clone(),
            port,
            protocol: protocol.to_owned(),
            target: target.into(),
            actor,
        });
    }

    // spec: CTL#deployment-restart
    pub fn deployment_restarted(
        &self,
        app: &AppName,
        deployment: &str,
        restart_id: &str,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::DeploymentRestarted {
            timestamp,
            app: app.clone(),
            deployment: deployment.to_owned(),
            restart_id: restart_id.to_owned(),
            actor,
        });
    }

    // spec: CTL#resource-stop
    pub fn resource_stopped(
        &self,
        app: &AppName,
        kind: &str,
        name: &str,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::ResourceStopped {
            timestamp,
            app: app.clone(),
            kind: kind.to_owned(),
            name: name.to_owned(),
            actor,
        });
    }

    // spec: EVT#app-events
    pub fn gate_state_changed(
        &self,
        app: &AppName,
        gate: &GateName,
        state: &str,
        previous_state: &str,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::GateStateChanged {
            timestamp,
            app: app.clone(),
            gate: gate.clone(),
            state: state.to_owned(),
            previous_state: previous_state.to_owned(),
            actor,
        });
    }

    // spec: CTL#resource-stop
    pub fn resource_unstopped(
        &self,
        app: &AppName,
        kind: &str,
        name: &str,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::ResourceUnstopped {
            timestamp,
            app: app.clone(),
            kind: kind.to_owned(),
            name: name.to_owned(),
            actor,
        });
    }

    /// Build a context for the three operation lifecycle events.
    /// The context is `Clone + Send + 'static` and can cross the blocking thread boundary.
    // spec: WIRE#actor-attribution
    pub fn operation(
        &self,
        app: AppName,
        target: OperationTarget,
        operation_id: impl Into<String>,
        operation_generation: u64,
        actor: Option<Arc<Actor>>,
    ) -> OperationEventCtx {
        OperationEventCtx {
            tx: self.clone(),
            app,
            target,
            operation_id: operation_id.into(),
            operation_generation,
            actor,
        }
    }

    // spec: AUD#entries
    pub fn template_created(&self, name: &TemplateName, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::TemplateCreated {
            timestamp,
            name: name.clone(),
            actor,
        });
    }

    // spec: AUD#entries
    pub fn template_updated(&self, name: &TemplateName, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::TemplateUpdated {
            timestamp,
            name: name.clone(),
            actor,
        });
    }

    // spec: AUD#entries
    pub fn template_removed(&self, name: &TemplateName, actor: Option<Arc<Actor>>) {
        self.emit_with(|timestamp| OiEvent::TemplateRemoved {
            timestamp,
            name: name.clone(),
            actor,
        });
    }

    // spec: AUD#entries
    pub fn template_instantiated(
        &self,
        template: &TemplateName,
        app: &AppName,
        actor: Option<Arc<Actor>>,
    ) {
        self.emit_with(|timestamp| OiEvent::TemplateInstantiated {
            timestamp,
            template: template.clone(),
            app: app.clone(),
            actor,
        });
    }
}

/// An `EventSender` bound to a specific actor for the duration of an OI request.
/// All audit-trail event methods are available without passing actor at each call site.
#[derive(Clone, Debug)]
pub struct EventSenderWithActor {
    inner: EventSender,
    pub actor: Arc<Actor>,
}

impl EventSenderWithActor {
    pub fn new(inner: EventSender, actor: Arc<Actor>) -> Self {
        Self { inner, actor }
    }

    pub fn app_registered(&self, app: &AppName, generation: u64) {
        self.inner
            .app_registered(app, generation, Some(Arc::clone(&self.actor)));
    }

    // spec: CNPM#enrolling
    // spec: CNPM#importing
    pub fn canopy_enrolled(&self, server_id: &str, via: CanopyEnrolledVia) {
        self.inner
            .canopy_enrolled(server_id, via, Some(Arc::clone(&self.actor)));
    }

    // spec: CNPM#unenrolling
    pub fn canopy_unenrolled(&self, server_id: &str) {
        self.inner
            .canopy_unenrolled(server_id, Some(Arc::clone(&self.actor)));
    }

    // spec: CNPM#exporting
    pub fn canopy_exported(&self, server_id: &str) {
        self.inner
            .canopy_exported(server_id, Some(Arc::clone(&self.actor)));
    }

    // spec: CNPM#changing-dns-settings
    pub fn canopy_dns_changed(&self, enabled: bool, addresses: Vec<String>) {
        self.inner
            .canopy_dns_changed(enabled, addresses, Some(Arc::clone(&self.actor)));
    }

    pub fn app_deregistered(&self, app: &AppName) {
        self.inner
            .app_deregistered(app, Some(Arc::clone(&self.actor)));
    }

    pub fn app_seed_rotated(&self, app: &AppName) {
        self.inner
            .app_seed_rotated(app, Some(Arc::clone(&self.actor)));
    }

    // spec: EVT#event-objects
    pub fn fault_cleared(&self, id: &str, app: &AppName, kind: &str) {
        self.inner
            .fault_cleared(id, app, kind, Some(Arc::clone(&self.actor)));
    }

    // spec: SHL#session-events
    pub fn shell_started(&self, session_id: SessionId, app: &AppName, name: &ShellName) {
        self.inner
            .shell_started(session_id, app, name, Some(Arc::clone(&self.actor)));
    }

    // spec: SHL#session-end
    pub fn shell_exited(&self, session_id: SessionId, exit_code: i32) {
        self.inner
            .shell_exited(session_id, exit_code, Some(Arc::clone(&self.actor)));
    }

    // spec: FWD#forward-events
    pub fn forward_started(&self, forward_id: ForwardId, app: &AppName, service: &str, port: u16) {
        self.inner.forward_started(
            forward_id,
            app,
            service,
            port,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: FWD#forward-events
    pub fn forward_stopped(&self, forward_id: ForwardId) {
        self.inner
            .forward_stopped(forward_id, Some(Arc::clone(&self.actor)));
    }

    pub fn app_updated(
        &self,
        app: &AppName,
        generation: u64,
        previous_generation: Option<u64>,
        definition: serde_json::Value,
        changes: Vec<ParamChangeEntry>,
    ) {
        self.inner.app_updated(
            app,
            generation,
            previous_generation,
            definition,
            changes,
            Some(Arc::clone(&self.actor)),
        );
    }

    pub fn app_phase_changed(&self, app: &AppName, phase: &str) {
        self.inner
            .app_phase_changed(app, phase, Some(Arc::clone(&self.actor)));
    }

    // spec: CTL#app-priority
    pub fn app_priority_changed(&self, app: &AppName, priority: &str, previous_priority: &str) {
        self.inner.app_priority_changed(
            app,
            priority,
            previous_priority,
            Some(Arc::clone(&self.actor)),
        );
    }

    pub fn scale(
        &self,
        app: AppName,
        deployment: impl Into<String>,
        bounds_low: u16,
        bounds_high: u16,
    ) -> ScaleEventCtx {
        self.inner.scale(
            app,
            deployment,
            bounds_low,
            bounds_high,
            Some(Arc::clone(&self.actor)),
        )
    }

    // spec: WIRE#actor-attribution
    pub fn operation(
        &self,
        app: AppName,
        target: OperationTarget,
        operation_id: impl Into<String>,
        operation_generation: u64,
    ) -> OperationEventCtx {
        self.inner.operation(
            app,
            target,
            operation_id,
            operation_generation,
            Some(Arc::clone(&self.actor)),
        )
    }

    // spec: PRM#parameter-changes
    pub fn params_changed(
        &self,
        app: &AppName,
        changes: Vec<ParamChangeEntry>,
        generation: u64,
        previous_generation: u64,
    ) {
        self.inner.params_changed(
            app,
            changes,
            generation,
            previous_generation,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: CTL#deployment-restart
    pub fn deployment_restarted(&self, app: &AppName, deployment: &str, operation_id: &str) {
        self.inner.deployment_restarted(
            app,
            deployment,
            operation_id,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: CTL#resource-stop
    pub fn resource_stopped(&self, app: &AppName, kind: &str, name: &str) {
        self.inner
            .resource_stopped(app, kind, name, Some(Arc::clone(&self.actor)));
    }

    // spec: CTL#resource-stop
    pub fn resource_unstopped(&self, app: &AppName, kind: &str, name: &str) {
        self.inner
            .resource_unstopped(app, kind, name, Some(Arc::clone(&self.actor)));
    }

    // spec: EVT#app-events
    pub fn gate_state_changed(&self, app: &AppName, gate: &GateName, state: &str, previous: &str) {
        self.inner
            .gate_state_changed(app, gate, state, previous, Some(Arc::clone(&self.actor)));
    }

    // spec: ACTU#held-volumes
    pub fn held_volume_created(
        &self,
        held_id: HeldVolumeId,
        app: &AppName,
        volume_name: &str,
        reason: &str,
    ) {
        self.inner.held_volume_created(
            held_id,
            app,
            volume_name,
            reason,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: ACTU#held-volumes
    pub fn held_volume_deleted(&self, held_id: HeldVolumeId) {
        self.inner
            .held_volume_deleted(held_id, Some(Arc::clone(&self.actor)));
    }

    // spec: EVT#postgres-events
    pub fn postgres_cluster_created(
        &self,
        cluster: &PostgresClusterName,
        major: u32,
        base_image: &str,
    ) {
        self.inner.postgres_cluster_created(
            cluster,
            major,
            base_image,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: EVT#postgres-events
    pub fn postgres_cluster_updated(
        &self,
        cluster: &PostgresClusterName,
        changes: serde_json::Map<String, serde_json::Value>,
    ) {
        self.inner
            .postgres_cluster_updated(cluster, changes, Some(Arc::clone(&self.actor)));
    }

    // spec: EVT#postgres-events
    pub fn postgres_budget_updated(&self, changes: serde_json::Map<String, serde_json::Value>) {
        self.inner
            .postgres_budget_updated(changes, Some(Arc::clone(&self.actor)));
    }

    // spec: EVT#postgres-events
    pub fn postgres_cluster_restarted(&self, cluster: &PostgresClusterName, cause: &str) {
        self.inner
            .postgres_cluster_restarted(cluster, cause, Some(Arc::clone(&self.actor)));
    }

    // spec: EVT#postgres-events
    pub fn postgres_cluster_deleted(
        &self,
        cluster: &PostgresClusterName,
        held_id: Option<HeldVolumeId>,
    ) {
        self.inner
            .postgres_cluster_deleted(cluster, held_id, Some(Arc::clone(&self.actor)));
    }

    // spec: EVT#postgres-events
    pub fn postgres_catalog_changed(&self, change: PostgresCatalogChange) {
        self.inner
            .postgres_catalog_changed(change, Some(Arc::clone(&self.actor)));
    }

    // spec: EVT#postgres-events
    pub fn postgres_database_mapped(
        &self,
        app: &AppName,
        database: &str,
        cluster: &PostgresClusterName,
        adopted: bool,
        restored: Option<HeldDatabaseId>,
    ) {
        self.inner.postgres_database_mapped(
            app,
            database,
            cluster,
            adopted,
            restored,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: EVT#postgres-events
    pub fn postgres_database_remapped(
        &self,
        app: &AppName,
        database: &str,
        cluster: &PostgresClusterName,
        previous_cluster: &PostgresClusterName,
        held_database_id: Option<HeldDatabaseId>,
    ) {
        self.inner.postgres_database_remapped(
            app,
            database,
            cluster,
            previous_cluster,
            held_database_id,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: EVT#postgres-events
    pub fn postgres_database_unmapped(
        &self,
        app: &AppName,
        database: &str,
        cluster: &PostgresClusterName,
        held_database_id: Option<HeldDatabaseId>,
    ) {
        self.inner.postgres_database_unmapped(
            app,
            database,
            cluster,
            held_database_id,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: EVT#postgres-events
    pub fn postgres_database_held(
        &self,
        held_database_id: HeldDatabaseId,
        app: &AppName,
        database: &str,
        cluster: &PostgresClusterName,
        description: &str,
    ) {
        self.inner.postgres_database_held(
            held_database_id,
            app,
            database,
            cluster,
            description,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: EVT#postgres-events
    pub fn postgres_held_database_dropped(&self, held_database_id: HeldDatabaseId) {
        self.inner
            .postgres_held_database_dropped(held_database_id, Some(Arc::clone(&self.actor)));
    }

    // spec: ACTU#held-volumes
    pub fn held_volume_restored(&self, held_id: HeldVolumeId, site_name: &str) {
        self.inner
            .held_volume_restored(held_id, site_name, Some(Arc::clone(&self.actor)));
    }

    // spec: SITE#site-volumes
    pub fn site_volume_created(&self, name: &str, kind: &str, host_path: Option<&str>) {
        self.inner
            .site_volume_created(name, kind, host_path, Some(Arc::clone(&self.actor)));
    }

    // spec: SITE#site-volumes
    pub fn site_volume_deleted(&self, name: &str, kind: &str, held_id: Option<HeldVolumeId>) {
        self.inner
            .site_volume_deleted(name, kind, held_id, Some(Arc::clone(&self.actor)));
    }

    // spec: SITE#site-volume-snapshots
    pub fn site_volume_snapshotted(&self, name: &str, source: &VolumeRef) {
        self.inner
            .site_volume_snapshotted(name, source, Some(Arc::clone(&self.actor)));
    }

    // spec: SITE#snapshot-promotion
    pub fn site_volume_promoted(&self, name: &str, source: &str) {
        self.inner
            .site_volume_promoted(name, source, Some(Arc::clone(&self.actor)));
    }

    // spec: SITE#external-mappings
    pub fn external_volume_mapped(
        &self,
        app: &AppName,
        external_name: &ExternalVolumeName,
        target: &VolumeRef,
        read_only: bool,
    ) {
        self.inner.external_volume_mapped(
            app,
            external_name,
            target,
            read_only,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: SITE#external-mappings
    pub fn external_volume_unmapped(&self, app: &AppName, external_name: &ExternalVolumeName) {
        self.inner
            .external_volume_unmapped(app, external_name, Some(Arc::clone(&self.actor)));
    }

    // spec: SITE#external-mappings
    pub fn external_volume_remapped(
        &self,
        app: &AppName,
        external_name: &ExternalVolumeName,
        new: ExternalMappingSnapshot<'_>,
        previous: ExternalMappingSnapshot<'_>,
    ) {
        self.inner.external_volume_remapped(
            app,
            external_name,
            new,
            previous,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: SITE#site-service-lifecycle
    pub fn site_service_created(&self, name: &str, description: Option<&str>) {
        self.inner
            .site_service_created(name, description, Some(Arc::clone(&self.actor)));
    }

    // spec: SITE#site-service-lifecycle
    pub fn site_service_deleted(&self, name: &str) {
        self.inner
            .site_service_deleted(name, Some(Arc::clone(&self.actor)));
    }

    // spec: SITE#site-service-lifecycle
    pub fn site_service_endpoint_added(
        &self,
        name: &str,
        service_port: u16,
        protocol: &str,
        remote_host: &str,
        remote_port: u16,
    ) {
        self.inner.site_service_endpoint_added(
            name,
            service_port,
            protocol,
            remote_host,
            remote_port,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: SITE#site-service-lifecycle
    pub fn site_service_endpoint_removed(
        &self,
        name: &str,
        service_port: u16,
        protocol: &str,
        remote_host: &str,
        remote_port: u16,
    ) {
        self.inner.site_service_endpoint_removed(
            name,
            service_port,
            protocol,
            remote_host,
            remote_port,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: SITE#external-mappings
    pub fn external_service_mapped(
        &self,
        app: &AppName,
        external_name: &ExternalServiceName,
        target: &ServiceRef,
    ) {
        self.inner.external_service_mapped(
            app,
            external_name,
            target,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: SITE#external-mappings
    pub fn external_service_unmapped(&self, app: &AppName, external_name: &ExternalServiceName) {
        self.inner
            .external_service_unmapped(app, external_name, Some(Arc::clone(&self.actor)));
    }

    // spec: SITE#external-mappings
    pub fn external_service_remapped(
        &self,
        app: &AppName,
        external_name: &ExternalServiceName,
        new: ExternalServiceMappingSnapshot<'_>,
        previous: ExternalServiceMappingSnapshot<'_>,
    ) {
        self.inner.external_service_remapped(
            app,
            external_name,
            new,
            previous,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: SITE#attachments
    #[allow(clippy::too_many_arguments)]
    pub fn site_ingress_created(
        &self,
        name: &SiteIngressName,
        hostname: &str,
        source: &str,
        discovered_provider: Option<&str>,
        tls_provider: &str,
        description: Option<&str>,
    ) {
        self.inner.site_ingress_created(
            name,
            hostname,
            source,
            discovered_provider,
            tls_provider,
            description,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: SITE#attachments
    pub fn site_ingress_updated(
        &self,
        name: &SiteIngressName,
        hostname: &str,
        tls_provider: &str,
        description: Option<&str>,
    ) {
        self.inner.site_ingress_updated(
            name,
            hostname,
            tls_provider,
            description,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: SITE#attachments
    pub fn site_ingress_deleted(&self, name: &SiteIngressName, source: &str) {
        self.inner
            .site_ingress_deleted(name, source, Some(Arc::clone(&self.actor)));
    }

    // spec: SITE#attachments
    pub fn site_ingress_attachment_added(
        &self,
        name: &SiteIngressName,
        port: u16,
        protocol: &str,
        target: AttachmentTargetRef<'_>,
    ) {
        self.inner.site_ingress_attachment_added(
            name,
            port,
            protocol,
            target,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: SITE#attachments
    pub fn site_ingress_attachment_updated(
        &self,
        name: &SiteIngressName,
        port: u16,
        protocol: &str,
        target: AttachmentTargetRef<'_>,
    ) {
        self.inner.site_ingress_attachment_updated(
            name,
            port,
            protocol,
            target,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: SITE#attachments
    pub fn site_ingress_attachment_removed(
        &self,
        name: &SiteIngressName,
        port: u16,
        protocol: &str,
        target: AttachmentTargetRef<'_>,
    ) {
        self.inner.site_ingress_attachment_removed(
            name,
            port,
            protocol,
            target,
            Some(Arc::clone(&self.actor)),
        );
    }

    // spec: AUD#entries
    pub fn template_created(&self, name: &TemplateName) {
        self.inner
            .template_created(name, Some(Arc::clone(&self.actor)));
    }

    // spec: AUD#entries
    pub fn template_updated(&self, name: &TemplateName) {
        self.inner
            .template_updated(name, Some(Arc::clone(&self.actor)));
    }

    // spec: AUD#entries
    pub fn template_removed(&self, name: &TemplateName) {
        self.inner
            .template_removed(name, Some(Arc::clone(&self.actor)));
    }

    // spec: AUD#entries
    pub fn template_instantiated(&self, template: &TemplateName, app: &AppName) {
        self.inner
            .template_instantiated(template, app, Some(Arc::clone(&self.actor)));
    }
}

/// Context for operation lifecycle events (started / completed / failed).
/// Carries common fields so each call site only supplies what differs.
#[derive(Clone)]
pub struct OperationEventCtx {
    tx: EventSender,
    pub app: AppName,
    pub target: OperationTarget,
    pub operation_id: String,
    pub operation_generation: u64,
    actor: Option<Arc<Actor>>,
}

impl OperationEventCtx {
    pub fn started(&self, trigger: &str) {
        self.tx.emit_with(|timestamp| OiEvent::OperationStarted {
            timestamp,
            app: self.app.clone(),
            action_name: self.target.action().cloned(),
            gate: self.target.gate().cloned(),
            operation_id: self.operation_id.clone(),
            operation_generation: self.operation_generation,
            trigger: trigger.to_owned(),
            actor: self.actor.clone(),
        });
    }

    pub fn completed(&self) {
        self.tx.emit_with(|timestamp| OiEvent::OperationCompleted {
            timestamp,
            app: self.app.clone(),
            action_name: self.target.action().cloned(),
            gate: self.target.gate().cloned(),
            operation_id: self.operation_id.clone(),
            operation_generation: self.operation_generation,
            actor: self.actor.clone(),
        });
    }

    // spec: OPS#cancellation
    pub fn cancelled(&self) {
        self.tx.emit_with(|timestamp| OiEvent::OperationCancelled {
            timestamp,
            app: self.app.clone(),
            action_name: self.target.action().cloned(),
            gate: self.target.gate().cloned(),
            operation_id: self.operation_id.clone(),
            operation_generation: self.operation_generation,
            actor: self.actor.clone(),
        });
    }

    pub fn failed(&self, error: &str) {
        self.tx.emit_with(|timestamp| OiEvent::OperationFailed {
            timestamp,
            app: self.app.clone(),
            action_name: self.target.action().cloned(),
            gate: self.target.gate().cloned(),
            operation_id: self.operation_id.clone(),
            operation_generation: self.operation_generation,
            error: error.to_owned(),
            actor: self.actor.clone(),
        });
    }
}

/// Context for scale-change events.
/// Captures deployment identity and bounds; call `.changed(new, prev)` to emit.
#[derive(Clone)]
pub struct ScaleEventCtx {
    tx: EventSender,
    app: AppName,
    deployment: String,
    bounds_low: u16,
    bounds_high: u16,
    actor: Option<Arc<Actor>>,
}

impl ScaleEventCtx {
    pub fn changed(&self, scale: u16, previous_scale: Option<u16>) {
        self.tx.emit_with(|timestamp| OiEvent::ScaleChanged {
            timestamp,
            app: self.app.clone(),
            deployment: self.deployment.clone(),
            scale,
            previous_scale,
            bounds_low: self.bounds_low,
            bounds_high: self.bounds_high,
            actor: self.actor.clone(),
        });
    }
}

#[cfg(test)]
mod tests;
