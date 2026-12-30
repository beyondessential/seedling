import type { SeedlingEvent, ServiceRef, VolumeRef } from "./types";

// spec: UI#events-page
/** The kinds the operator can narrow events by, each with its event types. */
export const EVENT_KINDS = {
  Apps: [
    "AppRegistered",
    "AppDeregistered",
    "AppUpdated",
    "AppPhaseChanged",
    "AppPriorityChanged",
    "AppSeedRotated",
    "ParamsChanged",
    "ScaleChanged",
    "DeploymentRestarted",
    "ResourceStopped",
    "ResourceUnstopped",
    "GateStateChanged",
  ],
  Operations: [
    "OperationStarted",
    "OperationCompleted",
    "OperationFailed",
    "OperationCancelled",
  ],
  Faults: ["FaultFiled", "FaultCleared"],
  Resources: ["ResourceStateChanged", "InstanceHealthChanged"],
  Site: [
    "HeldVolumeCreated",
    "HeldVolumeDeleted",
    "HeldVolumeRestored",
    "SiteVolumeCreated",
    "SiteVolumeDeleted",
    "SiteVolumeSnapshotted",
    "SiteVolumePromoted",
    "ExternalVolumeMapped",
    "ExternalVolumeUnmapped",
    "ExternalVolumeRemapped",
    "SiteServiceCreated",
    "SiteServiceDeleted",
    "SiteServiceEndpointAdded",
    "SiteServiceEndpointRemoved",
    "ExternalServiceMapped",
    "ExternalServiceUnmapped",
    "ExternalServiceRemapped",
    "SiteIngressCreated",
    "SiteIngressUpdated",
    "SiteIngressDeleted",
    "SiteIngressAttachmentAdded",
    "SiteIngressAttachmentUpdated",
    "SiteIngressAttachmentRemoved",
    "TemplateCreated",
    "TemplateUpdated",
    "TemplateRemoved",
    "TemplateInstantiated",
  ],
  Postgres: [
    "PostgresClusterCreated",
    "PostgresClusterUpdated",
    "PostgresClusterRestarted",
    "PostgresClusterUpgraded",
    "PostgresClusterUpgradeFailed",
    "PostgresClusterDeleted",
    "PostgresBudgetUpdated",
    "PostgresCatalogChanged",
    "PostgresDatabaseMapped",
    "PostgresDatabaseRemapped",
    "PostgresDatabaseUnmapped",
    "PostgresDatabaseHeld",
    "PostgresHeldDatabaseDropped",
  ],
  Mesh: [
    "MeshInviteIssued",
    "MeshInviteCancelled",
    "MeshNodeAdmitted",
    "MeshJoined",
    "MeshLeft",
    "MeshNodeRemoved",
    "MeshRemovalUndone",
    "MeshRemovalPending",
    "MeshRemovalDismissed",
    "MeshDescriptionChanged",
    "MeshNamesChanged",
    "MeshPeerAddressesChanged",
    "MeshRelayingChanged",
    "MeshSecretRotated",
    "MeshFormerSecretsEnded",
    "MeshPrimaryIdentityChanged",
    "MeshIdentityGivenUp",
    "MeshServiceExposed",
    "MeshServiceChanged",
    "MeshServiceUnexposed",
    "MeshProcessReplaced",
  ],
  Sessions: [
    "ShellStarted",
    "ShellExited",
    "ForwardStarted",
    "ForwardStopped",
    "WebSessionStarted",
    "WebSessionStopped",
    "WebSessionModeChanged",
  ],
  System: [
    "ServerBusy",
    "EventsDropped",
    "CanopyEnrolled",
    "CanopyUnenrolled",
    "CanopyExported",
    "CanopyDnsChanged",
    "BackupStarted",
    "BackupEnded",
  ],
} as const;

export type EventKind = keyof typeof EVENT_KINDS;

export const ALL_EVENT_KINDS = Object.keys(EVENT_KINDS) as EventKind[];

/** The mark of events that are missing. */
export const GAP = "EventsDropped";

export interface EventFilter {
  /** Absent for every type. */
  types?: string[];
  app?: string;
  actor?: { kind: string; id: string };
  text?: string;
}

function contains(value: unknown, text: string): boolean {
  if (typeof value === "string") return value.toLowerCase().includes(text);
  if (Array.isArray(value)) return value.some((v) => contains(v, text));
  if (value !== null && typeof value === "object") {
    return Object.values(value).some((v) => contains(v, text));
  }
  return false;
}

// spec: EVT#event-history
/** Whether an event meets a filter, by the rule `/events/list` applies to the
 *  events it returns. */
export function meetsFilter(ev: SeedlingEvent, filter: EventFilter): boolean {
  if (ev.type === GAP) return true;
  if (filter.types && !filter.types.includes(ev.type)) return false;
  if (filter.app !== undefined && ev.app !== filter.app) return false;
  if (
    filter.actor &&
    (ev.actor?.kind !== filter.actor.kind || ev.actor?.id !== filter.actor.id)
  ) {
    return false;
  }
  return !filter.text || contains(ev, filter.text.toLowerCase());
}

/** An event type as words: `GateStateChanged` as "Gate State Changed". */
export function eventTitle(type: string): string {
  return type.replace(/([A-Z])/g, " $1").trim();
}

export function eventColor(
  type: string,
  outcome?: string,
): "default" | "success" | "error" | "warning" | "info" {
  if (type === "BackupEnded") {
    if (outcome === "success") return "success";
    return outcome === "failure" ? "warning" : "default";
  }
  if (type === "FaultCleared") return "success";
  if (type === "ResourceUnstopped") return "success";
  if (type.includes("Fault")) return "error";
  if (type === "ResourceStopped" || type === GAP || type === "ServerBusy") return "warning";
  if (type.includes("Failed") || type.includes("Exited")) return "warning";
  if (type.includes("Completed") || type.includes("Registered")) return "success";
  if (type === "DeploymentRestarted") return "info";
  if (type.includes("Started") || type.includes("Changed") || type.includes("State")) return "info";
  return "default";
}

function operationLabel(ev: SeedlingEvent): string {
  if (ev.gate) return `gate ${ev.gate}`;
  return ev.action_name ?? "operation";
}

function targetLabel(target: VolumeRef | ServiceRef | string | undefined): string {
  if (target === undefined) return "?";
  if (typeof target === "string") return target;
  switch (target.kind) {
    case "site":
      return target.name;
    case "app":
      return `${target.app}/${"volume" in target ? target.volume : target.service}`;
    case "held":
      return target.id;
  }
}

function changedNames(changes: SeedlingEvent["changes"]): string {
  const names = Array.isArray(changes) ? changes.map((c) => c.name) : Object.keys(changes ?? {});
  return names.join(", ");
}

function endpoint(ev: SeedlingEvent): string {
  return `${ev.name}:${ev.service_port}/${ev.protocol} → ${ev.remote_host}:${ev.remote_port}`;
}

function attachment(ev: SeedlingEvent): string {
  const target =
    ev.target_kind === "redirect" ? ev.redirect_url : `${ev.target_app}/${ev.target_service}`;
  return `${ev.name}:${ev.port}/${ev.protocol} → ${target}`;
}

function exposed(ev: SeedlingEvent): string {
  const listed = ev.nodes?.length ?? 0;
  const users = {
    all: "every node",
    hosts: "every server",
    nodes: listed === 0 ? "no node" : listed === 1 ? "1 node" : `${listed} nodes`,
  };
  const to = `${targetLabel(ev.target)}:${ev.target_port}`;
  return `${ev.name} ${ev.port}/${ev.protocol} → ${to}, for ${users[ev.access ?? "nodes"]}`;
}

function resource(ev: SeedlingEvent): string {
  return `${ev.resource_type}/${ev.resource_name ?? ev.instance_id}`;
}

function backup(ev: SeedlingEvent): string {
  return ev.instance ? `${ev.backup_type} ${ev.instance}` : `${ev.backup_type}`;
}

// spec: UI#events-page
/** What an event says beyond its type and its app, on one line. */
export function eventSummary(ev: SeedlingEvent): string {
  switch (ev.type) {
    case "AppRegistered":
      return `registered (gen ${ev.generation})`;
    case "AppDeregistered":
      return "deregistered";
    case "AppSeedRotated":
      return "seed rotated";
    case "AppUpdated": {
      const params = changedNames(ev.changes);
      return `updated to gen ${ev.generation}${params ? `, params ${params} changed` : ""}`;
    }
    case "AppPhaseChanged":
      return `phase → ${ev.phase}`;
    case "AppPriorityChanged":
      return `priority ${ev.previous_priority} → ${ev.priority}`;
    case "ParamsChanged":
      return `params ${changedNames(ev.changes)} changed`;
    case "ScaleChanged":
      return `${ev.deployment} scaled to ${ev.scale}`;
    case "DeploymentRestarted":
      return `${ev.deployment} restarted`;
    case "ResourceStopped":
      return `${ev.kind}/${ev.name} stopped`;
    case "ResourceUnstopped":
      return `${ev.kind}/${ev.name} unstopped`;
    case "GateStateChanged":
      return `gate ${ev.gate}: ${ev.previous_state} → ${ev.state}`;
    case "OperationStarted":
      return `${operationLabel(ev)} started`;
    case "OperationCompleted":
      return `${operationLabel(ev)} completed`;
    case "OperationFailed":
      return `${operationLabel(ev)} failed: ${ev.error}`;
    case "OperationCancelled":
      return `${operationLabel(ev)} cancelled`;
    case "FaultFiled":
      return `${ev.kind}: ${ev.description}`;
    case "FaultCleared":
      return `${ev.kind} cleared`;
    case "ResourceStateChanged":
      return `${resource(ev)} → ${ev.state}`;
    case "InstanceHealthChanged":
      return `${resource(ev)} → ${ev.health ?? "no health"}`;
    case "ShellStarted":
      return `shell ${ev.name} started`;
    case "ShellExited":
      return `shell exited (${ev.exit_code})`;
    case "ForwardStarted":
      return `forward ${ev.service}:${ev.port} started`;
    case "ForwardStopped":
      return "forward stopped";
    case "WebSessionStarted":
      return `web session opened (${ev.safety_mode} mode)`;
    case "WebSessionStopped":
      return "web session closed";
    case "WebSessionModeChanged":
      return `web session in ${ev.safety_mode} mode`;
    case "HeldVolumeCreated":
      return `volume ${ev.volume_name} held: ${ev.reason}`;
    case "HeldVolumeDeleted":
      return `held volume ${ev.held_id} deleted`;
    case "HeldVolumeRestored":
      return `held volume ${ev.held_id} restored as ${ev.site_name}`;
    case "SiteVolumeCreated":
      return `${ev.kind} volume ${ev.name}${ev.host_path ? ` at ${ev.host_path}` : ""}`;
    case "SiteVolumeDeleted":
      return `${ev.kind} volume ${ev.name}${ev.held_id ? `, held as ${ev.held_id}` : ""}`;
    case "SiteVolumeSnapshotted":
      return `${ev.name} from ${targetLabel(ev.source)}`;
    case "SiteVolumePromoted":
      return `${ev.name} from ${targetLabel(ev.source)}`;
    case "ExternalVolumeMapped":
    case "ExternalVolumeRemapped":
      return `${ev.external_name} → ${targetLabel(ev.target)}${ev.read_only ? " (read-only)" : ""}`;
    case "ExternalServiceMapped":
    case "ExternalServiceRemapped":
      return `${ev.external_name} → ${targetLabel(ev.target)}`;
    case "ExternalVolumeUnmapped":
    case "ExternalServiceUnmapped":
      return `${ev.external_name} unmapped`;
    case "SiteServiceEndpointAdded":
      return `${endpoint(ev)} added`;
    case "SiteServiceEndpointRemoved":
      return `${endpoint(ev)} removed`;
    case "SiteIngressCreated":
    case "SiteIngressUpdated":
      return `${ev.name}: ${ev.hostname} (TLS ${ev.tls_provider})`;
    case "SiteIngressAttachmentAdded":
      return `${attachment(ev)} added`;
    case "SiteIngressAttachmentUpdated":
      return `${attachment(ev)} updated`;
    case "SiteIngressAttachmentRemoved":
      return `${attachment(ev)} removed`;
    case "SiteServiceCreated":
    case "SiteServiceDeleted":
    case "SiteIngressDeleted":
    case "TemplateCreated":
    case "TemplateUpdated":
    case "TemplateRemoved":
      return ev.name ?? "";
    case "TemplateInstantiated":
      return `from ${ev.template}`;
    case "PostgresClusterCreated":
      return `cluster ${ev.cluster} (Postgres ${ev.major})`;
    case "PostgresClusterUpdated":
      return `cluster ${ev.cluster}: ${changedNames(ev.changes)} changed`;
    case "PostgresClusterRestarted":
      return `cluster ${ev.cluster} restarted`;
    case "PostgresClusterUpgraded":
      return `cluster ${ev.cluster}: Postgres ${ev.previous_major} → ${ev.major}`;
    case "PostgresClusterUpgradeFailed":
      return `cluster ${ev.cluster} to Postgres ${ev.major}: ${ev.description}`;
    case "PostgresClusterDeleted":
      return `cluster ${ev.cluster}, held as ${ev.held_id}`;
    case "PostgresBudgetUpdated":
      return `budget ${changedNames(ev.changes)} changed`;
    case "PostgresCatalogChanged":
      return `Postgres ${ev.major} ${ev.name ?? ev.kind} ${ev.image ? `→ ${ev.image}` : "removed"}`;
    case "PostgresDatabaseMapped":
      return `${ev.database} → cluster ${ev.cluster}${ev.restored ? `, restored from ${ev.restored}` : ""}`;
    case "PostgresDatabaseRemapped":
      return `${ev.database}: cluster ${ev.previous_cluster} → ${ev.cluster}`;
    case "PostgresDatabaseUnmapped":
      return `${ev.database} from cluster ${ev.cluster}`;
    case "PostgresDatabaseHeld":
      return `${ev.database} on cluster ${ev.cluster}, held as ${ev.held_database_id}`;
    case "PostgresHeldDatabaseDropped":
      return `held database ${ev.held_database_id} dropped`;
    case "MeshServiceExposed":
    case "MeshServiceChanged":
      return exposed(ev);
    case "MeshServiceUnexposed":
      return ev.name ?? "";
    case "ServerBusy":
      return ev.reason ?? "";
    case GAP:
      return ev.skipped == null ? "events missed" : `${ev.skipped} events missed`;
    case "CanopyEnrolled":
      return ev.via === "import" ? "registration imported" : "enrolled";
    case "CanopyUnenrolled":
      return "unenrolled";
    case "CanopyExported":
      return "registration exported";
    case "CanopyDnsChanged":
      return `DNS publishing ${ev.enabled ? "on" : "off"}`;
    case "BackupStarted":
      return `${backup(ev)} started (${ev.trigger})`;
    case "BackupEnded":
      return `${backup(ev)}: ${ev.outcome}`;
    default:
      return "";
  }
}
