export type AppStatus =
  | "awaiting_params"
  | "not_installed"
  | "installing"
  | "uninstalling"
  | "operating"
  | "running"
  | "degraded"
  | "faulted";

/// Operator-set standing of an app against the other apps on the host.
export type AppPriority = "high" | "normal" | "low";

/// Level a Deployment declares in its app's definition.
export type DeploymentPriority = "critical" | "elevated" | "normal" | "low";

export interface AppSummary {
  name: string;
  status: AppStatus;
  action_name?: string;
  /** Present while the running operation is a gate run. */
  gate?: string;
  has_stopped_resources?: boolean;
  fault_count?: number;
  priority?: AppPriority;
  description?: string | null;
  /** The app's Canopy applications, its own type first and the rest in
   *  ascending order of type; empty where the app does not rely on Canopy. */
  canopy_applications?: AppCanopyApplication[];
}

/** One of an app's Canopy applications, with its status. */
export interface AppCanopyApplication {
  type: string;
  status: AppStatus;
}

export interface FaultRecord {
  id: string;
  app?: string;
  kind: string;
  resource_type?: string | null;
  resource_name?: string | null;
  instance_id?: string | null;
  timestamp: string;
  description: string;
}

export interface ResourceInstance {
  id: string;
  display_name: string;
  lifecycle: string;
  transition_time?: string;
  restarts?: RestartSummary | null;
  /** The instance's health check state, `null` where none has been observed.
   *  Absent from a server that predates it. */
  health?: InstanceHealth | null;
}

export type InstanceHealth = "starting" | "passing" | "failing";

export type RestartCause = "recovery" | "deliberate";

export type RestartExitKind = "exited" | "signalled" | "dumped";

export interface RestartRecord {
  id: number;
  app: string;
  instance_id: string;
  resource_type?: string | null;
  resource_name?: string | null;
  generation?: number | null;
  timestamp: string;
  cause: RestartCause;
  exit_code?: number | null;
  exit_kind?: RestartExitKind | null;
}

export interface RestartSettings {
  threshold: number;
  window_secs: number;
}

export interface RestartSummary {
  recent: number;
  window_secs: number;
  total: number;
  last_at?: string | null;
  last_exit_code?: number | null;
  last_exit_kind?: RestartExitKind | null;
}

export interface ScaleBounds {
  low: number;
  high: number;
  /** The operator's chosen scale, clamped to the bounds. Null where the
   * daemon could not read the decision: unknown, not zero and not the floor,
   * so nothing may be computed relative to it. */
  current: number | null;
}

export interface ContainerSummary {
  image: string | null;
  command: string[] | null;
  args: string[] | null;
  env: Record<string, string>;
  volume_mounts: Record<string, { kind: "volume"; name: string | null } | { kind: "external_volume"; name: string }>;
  on_exit: string;
  /** The memory limit, in bytes. */
  memory: number | null;
  cpus: number | null;
  extra_caps: string[];
  writable_rootfs: boolean;
  pids_limit: number | null;
  workdir: string | null;
  healthcheck: HealthcheckSummary | null;
}

export interface HealthcheckSummary {
  kind: "command";
  cmd: string[] | null;
  interval_secs: number;
  timeout_secs: number;
  retries: number;
  start_period_secs: number;
  on_failure: "replace" | "monitor";
}

export interface PodSummary {
  service_mounts: string[];
  http_bindings: string[];
  tcp_bindings: string[];
  udp_bindings: string[];
}

export interface BalanceSummary {
  policy: string;
  try_duration: number;
  interval: number;
}

export interface CompressSummary {
  encodings: string[];
  minimum_length: number;
  content_types: string[];
}

export interface RateLimitSummary {
  max_events: number;
  window: number;
  /** True when the budget is the service's, shared with every route inheriting it. */
  shared: boolean;
}

export interface RouteSummary {
  prefix: string;
  /** Whether a pod binds this prefix, and so whether the proxy serves it. */
  served: boolean;
  /** Null when compression is off for this route. */
  compress: CompressSummary | null;
  balance: BalanceSummary;
  /** Null when this route is not rate limited. */
  rate_limit: RateLimitSummary | null;
  /** Header operations in force, resolved against the service's. */
  headers: HeadersSummary;
  /** What this route redirects to, or null when it is proxied to a pod. */
  redirect: RouteRedirectSummary | null;
}

export interface RouteRedirectSummary {
  /** The target as declared, with `<tail>` and `<query>` still spelled out. */
  to: string;
  code: number;
}

export interface HeaderOpsSummary {
  /** Header name to the values it is set to, discarding what was carried. */
  replace: Record<string, string[]>;
  /** Header name to values added alongside what was carried. */
  add: Record<string, string[]>;
  /** Header names discarded entirely. */
  remove: string[];
}

/**
 * Both directions are always present, each with its three operations, so a
 * route with nothing declared reports them empty rather than absent.
 */
export interface HeadersSummary {
  request: HeaderOpsSummary;
  response: HeaderOpsSummary;
}

export type ResourceDef =
  | { kind: "service"; http: boolean; description?: string | null; balance: BalanceSummary; routes: RouteSummary[] | null }
  | { kind: "ingress"; service: string; hostname: string; port: number; tls: boolean; dtls: boolean; http_terminate: "http1" | "http2" | null; redirect: { port: number; code: number } | null; description?: string | null }
  | { kind: "deployment"; container: ContainerSummary; pod: PodSummary; scale: { low: number; high: number }; on_update: string; on_terminate: string; description?: string | null }
  | { kind: "job"; container: ContainerSummary; pod: PodSummary; deadline: number | null; description?: string | null }
  | { kind: "volume"; readonly: boolean; tmpfs: boolean; owner: { uid: number; gid: number }; writes: Record<string, string>; exported: boolean; export_description: string | null; description?: string | null }
  | { kind: "external_volume"; description?: string | null }
  | { kind: "external_service"; description?: string | null };

export interface StoppedResource {
  kind: string;
  name: string;
}

export interface AppResource {
  name: string;
  type: string;
  instances: ResourceInstance[];
  faults: FaultRecord[];
  scale?: ScaleBounds;
  /** Level the Deployment declares in the app's definition. Deployments only. */
  priority?: DeploymentPriority;
  def?: ResourceDef;
  stopped?: boolean;
  /** Names of the gates whose holds keep the resource stopped, ascending. */
  held_by?: string[];
  /** The Canopy type the resource declares, or null where it belongs to the
   *  app's own Canopy application. */
  canopy_type?: string | null;
  /** Deployments and Jobs only: the targets its starts wait on that are not
   *  ready, and the satisfied gates whose check must pass before it starts. */
  waiting_on?: WaitTarget[];
  /** True for entries returned via `dynamic_resources` (jobs / volumes etc.
   * created inside an action closure). Anonymous dynamic resources have a
   * generated `name` (the display_name) and no BSL-level identifier. */
  dynamic?: boolean;
  /** True for dynamic resources without a BSL name (`app.job()` / `app.volume()`
   * with no name argument). Set alongside `dynamic`. */
  anonymous?: boolean;
  /** Operation that created this dynamic resource — useful for grouping when
   * multiple actions are queued. Set alongside `dynamic`; `null` where a shell
   * session created it. */
  operation_id?: string | null;
  /** Shell session that created this dynamic resource. Set alongside
   * `dynamic`; `null` where an operation created it. */
  session_id?: string | null;
  /** Free-form description set via `resource.description(...)`. For static
   * resources this also lives at `def.description`; dynamic resources only
   * carry it at the top level because their persisted record has no
   * full def attached. */
  description?: string | null;
}

/** An `integer` kind's least and greatest values, null where unbounded. */
export interface IntRange {
  min: number | null;
  max: number | null;
}

/** A `duration` kind's shortest and longest values in their text form, null
 *  where unbounded. */
export interface DurationRange {
  min: string | null;
  max: string | null;
}

export interface AppParam {
  name: string;
  value: string | null;
  is_set: boolean;
  secret: boolean;
  kind: string;
  range: IntRange | DurationRange | null;
  options: string[] | null;
  family: 4 | 6 | null;
  precision: string | null;
  required: boolean;
  description: string | null;
  default_value: string | null;
}

export interface ActionSchedule {
  cronexpr: string;
  last_fired_at: string | null;
  next_fire_at: string | null;
}

export interface AppAction {
  name: string;
  description: string | null;
  kind: "action" | "shell";
  params: Record<string, ParamSchema>;
  schedules: ActionSchedule[];
}

export type GateState =
  | "satisfied"
  | "unsatisfied"
  | "running"
  | "paused"
  | "undetermined";

/** What a gate or a workload is ordered after. */
export interface GateTarget {
  kind: "gate" | "deployment" | "job";
  name: string;
}

/** What a workload's starts wait on: a target, or a satisfied gate's check,
 *  named by the gate. */
export type WaitTarget = GateTarget | { kind: "check"; name: string };

export interface AppGate {
  name: string;
  state: GateState;
  last_success_generation: number | null;
  holds_exclusive: boolean;
  /** When the runtime next runs an unsatisfied gate whose last run failed. */
  next_run_at: string | null;
  after: GateTarget[];
}

export interface CurrentOperation {
  /** The action an operation runs; absent for a gate run. */
  action_name?: string;
  /** The gate a gate run runs; absent for any other operation. */
  gate?: string;
  generation: number;
  barrier: {
    resources: string[];
    required_state: string;
    /** `null` when the barrier has no deadline (e.g. `.terminated_eventually()`). */
    deadline_secs: number | null;
    elapsed_secs: number;
  } | null;
}

export interface ParamSchema {
  kind: string;
  range: IntRange | DurationRange | null;
  options: string[] | null;
  family: 4 | 6 | null;
  precision: string | null;
  required: boolean;
  description: string;
  default_value: string | null;
  secret?: boolean;
}

/** Who pushed a definition, as the OI records the request's actor. */
export interface DefinitionActor {
  kind?: string;
  id?: string;
  display?: string;
  session?: string;
}

/** Where an app's definition came from. */
export type DefinitionProvenance = (
  | { kind: "fetched"; reference: string; digest: string }
  | {
      kind: "pushed";
      pushed_by: DefinitionActor | null;
      /** Where the client said it got the files; never verified. */
      reported_origin: { url: string; revision: string } | null;
    }
  | {
      kind: "built_in";
      /** The version of the Seedling that supplied the definition. */
      seedling_version: string;
    }
) & {
  content_hash: string;
  seedling_versions: string | null;
  /** The bundle's metadata table; null where this Seedling cannot read it. */
  metadata: Record<string, unknown> | null;
};

export type GenerationKind = "register" | "script_update" | "param_change";

/** What a generation did to one parameter. Both values are absent when
 *  `redacted`. */
export interface GenerationParam {
  name: string;
  previous_value?: string | null;
  new_value?: string | null;
  redacted?: boolean;
}

export interface GenerationEntry {
  generation: number;
  timestamp: string;
  kind: GenerationKind;
  definition?: DefinitionProvenance;
  /** The parameters the generation changed, in ascending order of name. */
  params?: GenerationParam[];
  script_changed: boolean;
}

export interface AppDetail {
  status: AppStatus;
  generation: number;
  definition: DefinitionProvenance;
  /** Operator-set standing of this app against the others on the host. */
  priority?: AppPriority;
  /** Free-form description set via `app.description(...)` in the BSL script. */
  description?: string | null;
  /** Canopy application type set via `app.canopy_type(...)` in the BSL
   *  script, or null when the app is not reported to Canopy. */
  canopy_type?: string | null;
  /** The app's Canopy applications, as in the apps list. */
  canopy_applications?: AppCanopyApplication[];
  faults: FaultRecord[];
  resources: AppResource[];
  /** Resources created inside an in-flight action closure (jobs, anonymous
   * services/volumes). Empty when no operation is running. The shape mirrors
   * `AppResource` so consumers can render them through the same UI. */
  dynamic_resources: AppResource[];
  stopped_resources: StoppedResource[];
  params: AppParam[];
  /** While `status` is `awaiting_params`, the parameter the app's latest
   *  evaluation awaits; null otherwise. */
  awaiting_param?: string | null;
  unknown_params: AppParam[];
  actions: AppAction[];
  gates: AppGate[];
  current_operation?: CurrentOperation;
}

export interface LogEntry {
  timestamp: string;
  message: string;
  unit: string;
  stream: "stdout" | "stderr";
  app?: string;
  resource_kind?: string;
  resource?: string;
  instance?: string;
  infra?: string;
}

export interface LogStreamParams {
  app?: string;
  infra?: string;
  resource?: string;
  instance?: string;
  follow?: boolean;
  tail?: number;
}

/** One parameter a `ParamsChanged` or `AppUpdated` event reports as moved. An
 *  absent value is an unset one; both are absent when `redacted`. */
export interface ParamChangeEntry {
  name: string;
  previous_value?: string;
  new_value?: string;
  redacted?: boolean;
}

/** The parameters a request changes: a string sets the parameter, `null`
 *  unsets it. */
export type ParamChanges = Record<string, string | null>;

/** An event as the feed and the event history carry it. Which members one has
 *  follows from its `type`. */
export interface SeedlingEvent {
  type: string;
  timestamp: string;
  /** Assigned by the daemon as it publishes; absent from the events the web
   *  interface originates. */
  event_id?: number;
  actor?: Actor;
  app?: string;
  name?: string;
  kind?: string;
  description?: string;
  // App events
  generation?: number;
  previous_generation?: number;
  phase?: string;
  /** Param changes in `ParamsChanged` and `AppUpdated`; the settings changed,
   *  by name, in the Postgres events. */
  changes?: ParamChangeEntry[] | Record<string, unknown>;
  deployment?: string;
  scale?: number;
  previous_scale?: number | null;
  bounds_low?: number;
  bounds_high?: number;
  priority?: AppPriority;
  previous_priority?: AppPriority;
  gate?: string;
  state?: string;
  previous_state?: string;
  // Operation events
  action_name?: string;
  operation_id?: string;
  operation_generation?: number;
  trigger?: string;
  error?: string;
  // Fault and resource events
  id?: string;
  resource_type?: string;
  resource_name?: string | null;
  instance_id?: string;
  health?: string | null;
  // Session events
  session_id?: string;
  exit_code?: number;
  forward_id?: string;
  service?: string;
  port?: number;
  safety_mode?: SafetyMode;
  // Site resource events
  held_id?: string;
  volume_name?: string;
  site_name?: string;
  external_name?: string;
  source?: string | VolumeRef;
  target?: VolumeRef | ServiceRef;
  read_only?: boolean;
  host_path?: string;
  hostname?: string;
  tls_provider?: string;
  service_port?: number;
  protocol?: string;
  remote_host?: string;
  remote_port?: number;
  target_kind?: string;
  target_app?: string;
  target_service?: string;
  redirect_url?: string;
  template?: string;
  // Postgres events
  cluster?: string;
  previous_cluster?: string;
  database?: string;
  major?: number;
  previous_major?: number;
  image?: string;
  restored?: string;
  held_database_id?: string;
  // Mesh events
  target_port?: number;
  access?: MeshAccess;
  nodes?: string[];
  // Server events
  reason?: string;
  /** Absent where the server could not tell how many it skipped. */
  skipped?: number;
  via?: string;
  enabled?: boolean;
  backup_type?: string;
  outcome?: string;
  instance?: string;
}

/** `/events/list`. */
export interface EventsPage {
  events: SeedlingEvent[];
  more: boolean;
}

/** `/events/filters`. */
export interface EventFilters {
  apps: string[];
  actors: { kind: string; id: string; display: string | null }[];
}

export type InfraComponentKey = "proxy" | "resolver" | "nat64" | "daemon" | "web" | "mesh";

export interface InfraInstance {
  name: string | null;
  serving: boolean | null;
  version: string | null;
  image: string | null;
  started_at: string | null;
  /** The libraries the mesh process uses that were updated since it started.
   *  `null` where that's unknown, and for every other component. */
  replaced_libraries: string[] | null;
}

/** A `null` member is one the daemon could not determine. */
export interface InfraComponent {
  state: "running" | "upgrading" | "stopped" | "inactive" | "disconnected" | null;
  software: string;
  version: string | null;
  image: string | null;
  instances: InfraInstance[] | null;
}

/** `/infra/status`. */
export type InfraStatus = Record<InfraComponentKey, InfraComponent>;

export type MeshNodeType = "host_signer" | "host_member" | "device_signer" | "device_member";

/** A node of the mesh, as every mesh method names one. */
export interface MeshNodeSummary {
  node_id: string;
  mesh_name: string;
  description: string | null;
  node_type: MeshNodeType | null;
  dormant: boolean;
}

export interface MeshIdentity {
  node_id: string;
  mesh_name: string;
  mesh_address: string;
  node_type: MeshNodeType | null;
  primary: boolean;
}

/** `/mesh/status`. */
export type MeshStatus = RunningMesh | StoppedMesh;

export interface RunningMesh {
  state: "running";
  description: string | null;
  alone: boolean;
  node_type: MeshNodeType | null;
  identities: MeshIdentity[];
  addresses: { address: string; learned: boolean; seen_at: string | null }[];
  names: string[];
  secret_behind: MeshNodeSummary[];
  /** How many more there are than the server had room to list, as for every
   *  `unlisted` and `_unlisted` of the mesh. */
  secret_behind_unlisted: number;
  canopy_nodes: MeshNodeSummary[];
  canopy_nodes_unlisted: number;
  former_secrets: number;
  secret_changed_at: string | null;
  relaying: MeshRelaying;
}

/** How the host relays for other nodes, and how fast it is relaying now. */
export interface MeshRelaying {
  enabled: boolean;
  /** The most it may relay, in bits per second, or null for no limit. */
  limit: number | null;
  /** How fast it is relaying for every pair together, in bits per second. */
  rate: number;
}

/** An entry of `/mesh/relaying/list`: two nodes the host carries traffic
 *  between. */
export interface MeshRelayedPair {
  nodes: [MeshNodeSummary, MeshNodeSummary];
  use: "in_use" | "backup";
  /** Over the last 10 seconds, in bits per second. */
  rate: number;
  /** Bytes over the last 24 hours. */
  carried: number;
}

/** A host with no node to show. Every other member but its description comes
 *  as `null`. */
export interface StoppedMesh {
  state: "unreadable" | "unusable" | "unavailable";
  problem: string;
}

/** `/mesh/nodes/list`. */
export interface MeshNodes {
  nodes: MeshNode[];
  unlisted: number;
}

/** An entry of `nodes` in `/mesh/nodes/list`. */
export interface MeshNode extends MeshNodeSummary {
  mesh_address: string;
  route: "direct" | "relayed" | "idle" | "none";
  /** The first relays it is reached through, in order from the host. Empty
   *  unless it is reached through relays. */
  relays: MeshNodeSummary[];
  relays_unlisted: number;
  last_connected_at: string | null;
  last_heard_at: string | null;
  admitted_by: MeshNodeSummary;
  admitted_by_revoked: boolean;
  /** Where else an operator has the host try it. */
  addresses: string[];
  /** For a host out of direct reach, the addresses it is not tried at, each
   *  with the network it leads over, the containers being the server's own. */
  addresses_left_out: { address: string; network: "tailscale" | "containers" }[];
  /** Let in by a later version, in a way that the host cannot read. */
  unread: boolean;
  /** The host and the node run versions that do not work together. */
  incompatible: boolean;
}

export interface MeshInvite {
  invite_id: string;
  node_type: MeshNodeType;
  issued_at: string;
  expires_at: string;
  held_for: MeshNodeSummary | null;
}

/** `/mesh/invites/issue`, the only answer that carries the ticket. */
export interface MeshIssuedInvite extends MeshInvite {
  ticket: string;
}

/** `/mesh/join`. */
export interface MeshJoinResult {
  outcome: "joined" | "renewed" | "unconfirmed";
  node: MeshNodeSummary;
  /** Those not agreed to yet first. */
  hosts: MeshNodeSummary[];
  hosts_unlisted: number;
  devices: number;
  removed: MeshNodeSummary[];
  removed_unlisted: number;
}

export type MeshRemovalReason = "retired" | "revoked";

/** `/mesh/removals/list`. */
export interface MeshRemovals {
  removals: MeshRemoval[];
  unlisted: number;
}

/** An entry of `removals` in `/mesh/removals/list`. */
export interface MeshRemoval {
  node: MeshNodeSummary;
  state: "pending" | "dismissed" | "removed" | "own";
  signers: MeshNodeSummary[];
  signers_unlisted: number;
  reason: MeshRemovalReason | null;
  keep: string[];
  undo: string[];
  choices_unlisted: number;
}

/** `/mesh/removals/review`. */
export interface MeshReview {
  review: string;
  node: MeshNodeSummary;
  /** Whether the node was let in in a way that the host cannot read. */
  node_is_unread: boolean;
  /** The unread nodes that would stop being ones. */
  unread: MeshNodeSummary[];
  unread_unlisted: number;
  admitted: (MeshNodeSummary & { admitted_by: MeshNodeSummary; kept: boolean })[];
  admitted_unlisted: number;
  removed: (MeshNodeSummary & {
    removed_by: MeshNodeSummary;
    undone: boolean;
    trusted_after: boolean;
  })[];
  removed_unlisted: number;
}

/** `/mesh/leave` and `/mesh/identities/give-up`: the peers that were told, or
 *  `null` where none is to be. */
export interface MeshLeaveResult {
  told: MeshNodeSummary[] | null;
  told_unlisted: number;
}

export type MeshProtocol = "tcp" | "udp";

/** Every node, every host node, or the nodes listed. */
export type MeshAccess = "all" | "hosts" | "nodes";

/** An entry of `/mesh/services/list`. */
export interface MeshExposedService {
  name: string;
  port: number;
  protocol: MeshProtocol;
  tags: string[];
  target: ServiceRef;
  target_port: number;
  access: MeshAccess;
  nodes: MeshNodeSummary[];
  /** `null` for `udp`, which is never compressed. */
  compression: boolean | null;
  target_missing: boolean;
}

/** `/mesh/services/offered`. */
export interface MeshOffered {
  services: MeshOfferedService[];
  unlisted: number;
}

/** An entry of `services` in `/mesh/services/offered`, in the words of the node
 *  asked. */
export interface MeshOfferedService {
  name: string;
  port: number;
  protocol: MeshProtocol;
  tags: string[];
}

/** An entry of `services` in `/mesh/services/find`. */
export interface MeshFoundService extends MeshOfferedService {
  node: MeshNodeSummary;
}

/** `/mesh/services/find`. */
export interface MeshFound {
  services: MeshFoundService[];
  /** The nodes that could offer such services all the same. */
  not_asked: MeshNodeSummary[];
  not_asked_unlisted: number;
  devices: boolean;
}

export type MeshRefusal =
  | "not_offered"
  | "target_refused"
  | "target_unreachable"
  | "node_unreachable"
  | "not_understood"
  | "given_up";

/** An entry of `/mesh/connections/list`. */
export interface MeshConnection {
  connection_id: number;
  direction: "in" | "out";
  node_id: string;
  mesh_name: string;
  description: string | null;
  service: string | null;
  port: number;
  protocol: MeshProtocol;
  state: "open" | "closed" | "lost" | "refused";
  reason: MeshRefusal | null;
  count: number;
  opened_at: string;
  closed_at: string | null;
  bytes_sent: number | null;
  bytes_received: number | null;
}

/** `/mesh/connections/list`. */
export interface MeshConnectionsPage {
  connections: MeshConnection[];
  more: boolean;
}

export interface Actor {
  kind?: string;
  id?: string;
  display?: string;
  session?: string;
}

export type SafetyMode = "read" | "write" | "dangerous";

export interface WebSession {
  id: string;
  connected_at: string;
  /**
   * RFC 3339 timestamp of the most recent heartbeat from this session.
   * Defaults to `connected_at` when no heartbeat has arrived yet. Sessions
   * older than the stale cutoff are reaped server-side and never appear here.
   */
  last_seen: string;
  actor_kind: string | null;
  actor_id: string | null;
  actor_display: string | null;
  /** Last safety mode the session reported via heartbeat. New sessions
   *  default to `read` until the browser's first heartbeat arrives. */
  safety_mode: SafetyMode;
}

export interface ShellSession {
  session_id: string;
  app: string;
  name: string;
  opened_at: string;
  actor?: Actor;
}

export interface ForwardSession {
  forward_id: string;
  app: string;
  service: string;
  port: number;
  proto: string;
  opened_at: string;
  actor?: Actor;
}

export interface ActorActivity {
  actor_kind: string;
  actor_id: string;
  actor_display: string | null;
  /** RFC 3339 timestamp of the most recent attributed event for this actor. */
  last_seen: string;
  /** Short human-readable summary of the most recent attributed event. */
  last_action: string;
}

export interface ConnectedClients {
  web: WebSession[];
  shells: ShellSession[];
  forwards: ForwardSession[];
  actors: ActorActivity[];
}

export interface AuthorizedKey {
  fingerprint: string;
  label: string;
  /** Unix timestamp in seconds. */
  added_at: number;
}

export interface SiteVolume {
  name: string;
  kind: "managed" | "bind" | "snapshot";
  created_at: string;
  host_path?: string;
  source?: string;
}

export interface ExportedVolume {
  app: string;
  volume_name: string;
  description?: string;
}

export interface AppVolume {
  app: string;
  volume_name: string;
  exported: boolean;
  description?: string;
}

export interface DeclaredExternalVolume {
  app: string;
  name: string;
  description?: string;
}

export interface ExternalMapping {
  app: string;
  external_name: string;
  read_only: boolean;
  target: Exclude<VolumeRef, { kind: "held" }>;
}

export interface HeldVolume {
  id: string;
  app: string;
  volume_name: string;
  display_name: string;
  reason: string;
  held_at: string;
}

export type VolumeRef =
  | { kind: "site"; name: string }
  | { kind: "app"; app: string; volume: string }
  | { kind: "held"; id: string };

export type SiteServiceProtocol = "tcp" | "udp" | "http";

export interface SiteServiceEndpoint {
  service_port: number;
  protocol: SiteServiceProtocol;
  remote_host: string;
  remote_port: number;
  /** The node a link goes to, absent from every other endpoint. */
  node_id?: string;
}

export interface SiteService {
  name: string;
  description?: string;
  created_at: string;
  endpoints: SiteServiceEndpoint[];
}

export interface SiteServiceResolverEntry {
  host: string;
  aaaa: string[];
  a: string[];
  last_attempt_failed: boolean;
  /// The record types whose most recent lookup failed, in ascending byte order.
  failed_families: ("A" | "AAAA")[];
  age_seconds: number;
  ttl_remaining_seconds: number;
}

export interface SiteServiceResolverStatus {
  entries: SiteServiceResolverEntry[];
}

export type AttachmentProtocol = "tcp" | "udp" | "http" | "http2";

export type SiteIngressTlsProvider = "acme" | "tailscale" | "internal" | "none";

export type SiteIngressSourceKind = "manual" | "discovered";

export type SiteIngressDiscoveredProvider = "tailscale";

export interface SiteIngressForwardAttachment {
  port: number;
  protocol: AttachmentProtocol;
  target_kind: "forward";
  target_app: string;
  target_service: string;
  created_at: string;
}

export interface SiteIngressRedirectAttachment {
  port: number;
  protocol: AttachmentProtocol;
  target_kind: "redirect";
  redirect_url: string;
  redirect_code: number;
  redirect_preserve_path: boolean;
  created_at: string;
}

export type SiteIngressAttachment =
  | SiteIngressForwardAttachment
  | SiteIngressRedirectAttachment;

export interface SiteIngress {
  name: string;
  hostname: string;
  description?: string;
  source: SiteIngressSourceKind;
  discovered_provider?: SiteIngressDiscoveredProvider;
  discovered_key?: string;
  tls_provider: SiteIngressTlsProvider;
  stale: boolean;
  created_at: string;
  attachments: SiteIngressAttachment[];
}

export interface SiteIngressDiscoveryEntry {
  name: string;
  provider: SiteIngressDiscoveredProvider;
  key: string;
  hostname: string;
  stale: boolean;
}

export interface SiteIngressDiscoveryIdentity {
  hostname: string;
  node_id: string;
  backend_running: boolean;
}

export interface SiteIngressDiscoveryProvider {
  name: string;
  /** `null` before the provider's first poll. */
  healthy: boolean | null;
  last_poll_at?: string;
  last_error?: string;
  identity?: SiteIngressDiscoveryIdentity;
  ingresses: SiteIngressDiscoveryEntry[];
}

export interface SiteIngressDiscoveryStatus {
  providers: SiteIngressDiscoveryProvider[];
}

/** A port of a service of an app, as its pods bind it. */
export interface AppServicePort {
  port: number;
  protocol: MeshProtocol;
}

export interface ExportedService {
  app: string;
  service_name: string;
  http: boolean;
  ports: AppServicePort[];
  description?: string;
}

export interface AppService {
  app: string;
  service_name: string;
  http: boolean;
  exported: boolean;
  ports: AppServicePort[];
  description?: string;
}

export interface DeclaredExternalService {
  app: string;
  name: string;
  description?: string;
}

export type ServiceRef =
  | { kind: "site"; name: string }
  | { kind: "app"; app: string; service: string };

export interface ExternalServiceMapping {
  app: string;
  external_name: string;
  target: ServiceRef;
}

export interface PlanDiffEntry {
  resource_type: string;
  resource_name: string;
  change: "added" | "removed" | "modified";
  fields?: string[];
}

export interface PlanRejection {
  name: string;
  reason: string;
}

export interface PlanResponse {
  diff?: PlanDiffEntry[];
  gates_would_run?: string[];
  errors?: string[];
  /** The parameter the evaluated definition awaits, or null. */
  awaiting_param?: string | null;
  /** Parameters whose validators reject the proposed values. */
  rejections?: PlanRejection[];
  /** Present when the plan was asked to discover images: what the evaluated
   *  definition's handlers might pull, or null where they could not be
   *  probed. */
  images?: DiscoverResponse | null;
}

export interface AppBundleResponse {
  generation: number;
  provenance: DefinitionProvenance;
  /** Bundle path to base64-encoded contents. */
  bundle: Record<string, string>;
}

export interface TemplateSummary {
  name: string;
  description: string | null;
  created_at: string;
}

export interface Template {
  name: string;
  body: string;
  description: string | null;
  created_at: string;
}

export interface TemplateBundleResponse {
  provenance: DefinitionProvenance;
  /** Bundle path to base64-encoded contents. */
  bundle: Record<string, string>;
}

export interface TemplatePreviewResource {
  name: string;
  type: string;
  def?: ResourceDef;
  scale?: { low: number; high: number };
  export?: { exported: boolean; description?: string };
}

export interface TemplatePreview {
  resources: TemplatePreviewResource[];
  params: AppParam[];
  actions: AppAction[];
  script_error: string | null;
  /** The parameter the evaluation awaits, or null. */
  awaiting_param?: string | null;
}

/**
 * `manifest`: the digest refers to this image's own image manifest.
 * `manifest_list`: the digest refers to the multi-arch manifest list the
 *   image was pulled from (so the same local image can reach that digest
 *   only by traversing the list).
 * `unknown`: the container runtime didn't report the image's own manifest
 *   digest, so we can't classify.
 */
export type ImageDigestKind = "manifest" | "manifest_list" | "unknown";

export interface ImageDigest {
  reference: string;
  kind: ImageDigestKind;
}

export interface ImageSummary {
  image_id: string;
  tags: string[];
  digests: ImageDigest[];
  /** The image's own manifest digest, as `"sha256:..."`, when known. */
  manifest_digest: string | null;
  size_bytes: number;
  created_at: string;
  last_used_at: string;
  in_use: boolean;
  pinned_by: string[];
}

export interface ImagePin {
  app: string;
  reference: string;
  pinned_at: string;
  /**
   * RFC 3339 timestamp when the reconciler will auto-delete this pin, or
   * `null` for an indefinite pin. Set by the post-update reconciliation
   * rule when the owning script's probe was dirty and couldn't confirm
   * the pin's reference.
   */
  expires_at: string | null;
}

export type HandlerKind = "action" | "shell" | "gate";

export interface HandlerProbe {
  name: string;
  kind: HandlerKind;
  images: string[];
  error: string | null;
  skipped_reason: string | null;
}

export interface DiscoverResponse {
  per_handler: HandlerProbe[];
  all_images: string[];
}

export interface ConnectRequest {
  token?: string;
  password?: string;
}

export interface ConnectResponse {
  token: string;
  actor: Actor;
  wt_url: string;
  cert_hashes: string[];
}

export interface OiRequest {
  method: string;
  actor?: Actor;
  params?: unknown;
}

export interface OiError {
  code: string;
  message: string;
}

export type OiResult =
  | { ok: true; value: unknown }
  | { ok: false; error: OiError };

// ---------------------------------------------------------------------------
// TLS certificate management
// ---------------------------------------------------------------------------

export type TlsDnsProviderKind = "route53";

export interface TlsDnsProvider {
  name: string;
  kind: TlsDnsProviderKind;
  created_at: number;
  updated_at: number;
}

export interface TlsDnsProvidersResponse {
  providers: TlsDnsProvider[];
}

export type TlsStrategy = "acme_dns" | "manual" | "canopy";

export interface TlsPolicyAcmeDns {
  hostname: string;
  strategy: "acme_dns";
  dns_provider: string;
  updated_at: number;
}

/** The Canopy-only policy: Canopy is the hostname's only source. */
export interface TlsPolicyCanopy {
  hostname: string;
  strategy: "canopy";
  updated_at: number;
}

export type TlsPolicy = TlsPolicyAcmeDns | TlsPolicyCanopy;

export interface TlsPoliciesResponse {
  policies: TlsPolicy[];
}

export type TlsCertState =
  | "csr_pending"
  | "active"
  | "superseded"
  | "failed"
  | "revoked";
export type TlsCertOrigin = "manual" | "csr" | "acme_dns" | "tailscale" | "canopy";
export type TlsKeyType = "ecdsa_p256" | "ecdsa_p384" | "ecdsa_p521" | "ed25519" | "rsa";

export interface TlsCertificate {
  id: number;
  /** A name the certificate covers, used as its label. What the certificate
   * serves is decided by its full SAN list, never by this field. */
  hostname: string;
  /** For CSR-derived rows, the hostnames the request was made for. May differ
   * from what the certificate covers when the CA signed a different name set. */
  requested_hostnames: string[] | null;
  /** The requested hostnames the stored certificate does not cover. Null when
   * there is nothing to decide, or when the runtime could not tell. */
  requested_not_covered: string[] | null;
  /** The DNS names in the stored certificate's SAN set. Null when there is no
   * certificate yet, or when the runtime could not parse it. */
  san_dns_names: string[] | null;
  /** For a CSR begun as a renewal, the certificate it renews. */
  renews: number | null;
  /** The id of this certificate's renewal CSR while it is pending. */
  pending_renewal: number | null;
  state: TlsCertState;
  origin: TlsCertOrigin;
  key_type: TlsKeyType;
  issuer: string | null;
  not_before: number | null;
  not_after: number | null;
  serial: string | null;
  self_signed: boolean;
  note: string | null;
  acme_account_id: number | null;
  created_at: number;
  updated_at: number;
}

export interface TlsCertificatesResponse {
  certificates: TlsCertificate[];
}

export interface TlsSettings {
  contact_email: string;
  /** ACME profile name forwarded to the CA on every order (e.g.
   * `shortlived` for Let's Encrypt's ~6-day certs). Null when unset; the
   * CA picks its default profile. */
  cert_profile: string | null;
  updated_at: number;
}

export type TlsAttemptTrigger = "on_demand" | "manual" | "renewal";
export type TlsAttemptOutcome = "pending" | "success" | "failure";

export interface TlsCertAttempt {
  id: number;
  hostname: string;
  triggered_by: TlsAttemptTrigger;
  started_at: number;
  finished_at: number | null;
  outcome: TlsAttemptOutcome;
  cert_id: number | null;
  error: string | null;
}

export interface TlsCertAttemptsResponse {
  attempts: TlsCertAttempt[];
}

export type TlsRetryBlockSource = "operator";

export interface TlsRetryBlock {
  hostname: string;
  set_at: number;
  set_by: TlsRetryBlockSource;
  reason: string | null;
}

export type TlsHostnameStatus =
  | "active"
  | "expired"
  | "error"
  | "pending"
  | "blocked"
  | "none";

export type TlsHostnamePolicy =
  | { strategy: "default" }
  | {
    strategy: "acme_dns";
    dns_provider: string;
    pattern: string;
    is_wildcard_match: boolean;
  }
  | {
    strategy: "canopy";
    pattern: string;
    is_wildcard_match: boolean;
  };

/** The strategy responsible for a hostname's certificate within its chain. */
export type TlsChainStrategy = "canopy" | "acme_http01" | "internal_ca";

/** Where a hostname stands in its strategy chain. */
export interface TlsHostnameChain {
  responsible: TlsChainStrategy;
  /** When the next strategy takes over, if there is one and it is known. */
  fall_through_at: number | null;
  /** When the next cycle starts, for a hostname holding a usable certificate. */
  next_cycle_at: number | null;
}

export interface TlsHostnameActiveCert {
  /** Null when the cert is held by the proxy rather than stored by the runtime. */
  id: number | null;
  /** `proxy` for certs the proxy holds itself; runtime-owned certs use the
   * narrower {@link TlsCertOrigin} values. */
  origin: TlsCertOrigin | "proxy";
  /** For `origin: "proxy"`: `local` (the proxy's internal CA), otherwise the
   * host of the ACME directory that issued it, such as
   * `acme-v02.api.letsencrypt.org`. */
  proxy_issuer?: string;
  issuer: string | null;
  not_before: number | null;
  not_after: number | null;
  self_signed: boolean;
  ari_window_start: number | null;
  ari_window_end: number | null;
}

export type TlsHostnameLastIssuance =
  | {
    kind: "manual";
    at: number;
    cert_id: number | null;
  }
  | {
    kind: "acme_dns";
    at: number;
    cert_id: number | null;
    provider: string | null;
  }
  | {
    kind: "csr";
    at: number;
    cert_id: number | null;
  }
  | {
    kind: "tailscale";
    at: number;
    cert_id: number | null;
  }
  | {
    kind: "canopy";
    at: number;
    cert_id: number | null;
  }
  | {
    kind: "proxy";
    at: number | null;
    cert_id: null;
    /** The `proxy_issuer` of the certificate. */
    provider: string;
  };

export type TlsNextIssuanceSource = "ari" | "fallback" | "immediate" | "debounce";

export interface TlsHostnameView {
  hostname: string;
  apps: string[];
  policy: TlsHostnamePolicy;
  /** Null where the runtime cannot tell. */
  status: TlsHostnameStatus | null;
  chain: TlsHostnameChain | null;
  active_cert: TlsHostnameActiveCert | null;
  last_issuance: TlsHostnameLastIssuance | null;
  last_error: string | null;
  retry_block: { set_at: number; reason: string | null } | null;
  force_retry_at: number | null;
  next_issuance_at: number | null;
  next_issuance_source: TlsNextIssuanceSource | null;
}

export interface TlsHostnamesResponse {
  hostnames: TlsHostnameView[];
}

export interface TlsCsrBeginResponse {
  id: number;
  csr_pem: string;
}

export interface TlsCsrGetResponse {
  id: number;
  csr_pem: string;
}

export interface TlsRetryBlocksResponse {
  blocks: TlsRetryBlock[];
}

// ---------------------------------------------------------------------------
// Canopy management
// ---------------------------------------------------------------------------

/** Outcome of a status report; `error` is present when `ok` is false. */
export interface CanopyReportOutcome {
  at: string;
  ok: boolean;
  error?: string;
}

/** The latest report of each kind, each null until one has been attempted. */
export interface CanopyLastReports {
  seedling: CanopyReportOutcome | null;
  host: CanopyReportOutcome | null;
  /** The latest report for each source one is due for, by source. */
  sources?: Record<string, CanopyReportOutcome>;
}

export interface CanopyApplication {
  app: string;
  type: string;
  /** The key the application is reported under. */
  key: string;
}

/** A check a pod reported, as the runtime sends it in an application. */
export interface ReportedCheck {
  source: string;
  check: string;
  /** Present for a check with a single result; `broken` once its report has
   *  expired. */
  result?: string;
  instances?: Record<string, { result: string; detail?: Record<string, unknown> }>;
  detail: Record<string, unknown>;
  pod: { type: string; name: string };
  reported_at: string;
  expired: boolean;
}

export interface ReportedApplication {
  type: string;
  key: string;
  status: AppStatus;
  checks: ReportedCheck[];
}

/** A pod that reports checks, or whose report the runtime still holds. */
export interface CheckReporter {
  type: string;
  name: string;
  anonymous: boolean;
  declared: boolean;
  reported_at: string | null;
  expires_at: string | null;
}

/** `/apps/checks`. */
export interface AppChecks {
  applications: ReportedApplication[];
  reporters: CheckReporter[];
}

/** `/canopy/status`. The registration fields are null unless enrolled;
 *  timestamps are RFC 3339. `unreadable` is a registration the host holds but
 *  cannot read, which is neither enrolled nor not. */
export interface CanopyStatus {
  state: "enrolled" | "not_enrolled" | "unreadable";
  server_id: string | null;
  device_id: string | null;
  api_url: string | null;
  enrolled_at: string | null;
  last_contact: string | null;
  last_reports: CanopyLastReports | null;
  applications: CanopyApplication[];
}

/** `/canopy/export`. */
export interface CanopyExport {
  export: string;
  passphrase: string;
}

export type CanopyDnsState =
  | "off"
  | "withdrawing"
  | "refused"
  | "unavailable"
  | "pending"
  | "publishing"
  | "published";

/** A hostname that is a candidate or an accepted name; timestamps are
 *  RFC 3339. */
export interface CanopyDnsName {
  hostname: string;
  apps: string[];
  state: CanopyDnsState;
  /** An accepted name, or one counting as such while its registration went
   *  unanswered. */
  held: boolean;
  accepted: {
    addresses: string[];
    application_type: string | null;
    at: string;
    published: boolean;
  } | null;
  last_attempt: {
    at: string;
    withdrawal: boolean;
    outcome: "accepted" | "refused" | "unavailable";
    reason: string | null;
  } | null;
  next_attempt: string | null;
}

/** `/canopy/dns/status`, and the result of the DNS methods that change it. */
export interface CanopyDnsStatus {
  enabled: boolean;
  addresses: { address: string; mismatched: boolean }[];
  updated_at: string | null;
  names: CanopyDnsName[];
}

/** `/canopy/dns/suggest`. */
export interface CanopyDnsSuggestions {
  public: string[];
  local: string[];
}

// ---------------------------------------------------------------------------
// Backups of the runtime's own state
// ---------------------------------------------------------------------------

/** What started a backup run. */
export type BackupTrigger = "canopy" | "change" | "operator";

/** How a backup run ended. `skipped` is Canopy having nowhere to put it yet. */
export type BackupOutcome = "success" | "failure" | "skipped";

/** How far a run's upload has got, each member null until measured. */
export interface BackupProgress {
  bytes_uploaded: number | null;
  bytes_estimated: number | null;
}

export interface BackupRunning {
  run_id: string;
  started_at: string;
  trigger: BackupTrigger;
  progress: BackupProgress;
}

/** The latest run to have ended. `error` is a failed run's failure, or the
 *  reason Canopy withheld the target of a skipped one. */
export interface BackupLastRun {
  run_id: string;
  started_at: string;
  ended_at: string;
  trigger: BackupTrigger;
  outcome: BackupOutcome;
  snapshot_id?: string;
  snapshot_taken_at?: string;
  error?: string;
}

export interface BackupTypeStatus {
  type: string;
  running: BackupRunning | null;
  last_run: BackupLastRun | null;
  last_success: string | null;
  retry_after: string | null;
  /** For `seedling-config`, whether a configuration change is waiting for a
   *  run; null for any other type. */
  change_pending: boolean | null;
  /** For `seedling-logs`, the journal log staging; null for any other type. */
  staging: BackupStaging | null;
}

/** The journal logs staged on the host for `seedling-logs`. */
export interface BackupStaging {
  /** When the journal recorded the oldest entry no backup holds yet. */
  oldest_entry: string | null;
  bytes: number;
  error: string | null;
}

/** `/backups/status`. */
export interface BackupsStatus {
  types: BackupTypeStatus[];
}

// ---------------------------------------------------------------------------
// Host facts and checks
// ---------------------------------------------------------------------------

export type CheckResult = "passed" | "warning" | "failed" | "broken" | "skipped";

/** One instance of a check graded across instances. */
export interface CheckInstance {
  result: CheckResult;
  label?: string;
  detail?: Record<string, unknown>;
}

/** A host check as the host report carries it: a single `result`, or
 *  `instances` keyed by instance key in its place. Detail members keep the
 *  report's snake_case names. */
export interface HostCheck {
  check: string;
  result?: CheckResult;
  detail?: Record<string, unknown>;
  instances?: Record<string, CheckInstance>;
}

/** The host facts, with the report's camelCase names. A fact the runtime has
 *  not determined is absent, never false, zero or empty. */
export interface HostFacts {
  hostname?: string;
  uptimeSecs?: number;
  osKind?: string;
  osName?: string;
  osVersion?: string;
  kernel?: string;
  arch?: string;
  cpuCores?: number;
  totalMemoryBytes?: number;
  osTimezone?: string;
  virtualised?: boolean;
  virtualisation?: string;
  filesystems?: { mountpoint: string; fsType: string }[];
  ipv4?: boolean;
  ipv6?: boolean;
  nat64?: boolean;
  lanIps?: string[];
  wanIpv4?: string;
  wanIpv6?: string;
  instanceTags?: Record<string, string>;
  munin?: boolean;
  metricsUrl?: string;
}

/** `/server/host`. `checked_at` is null, with no facts or checks, before the
 *  checks first run. */
export interface HostStatus {
  checked_at: string | null;
  facts: HostFacts;
  checks: HostCheck[];
}

export type MetricKind = "gauge" | "counter";

/** One entry of `/metrics/list`. */
export interface MetricInfo {
  name: string;
  kind: MetricKind;
  description: string;
  labels: string[];
}

export interface MetricsList {
  metrics: MetricInfo[];
}

/** Parameters of `/metrics/query`. `from` and `to` are RFC 3339 timestamps. */
export interface MetricsQueryParams {
  metric: string;
  labels?: Record<string, string>;
  from: string;
  to?: string;
  step?: number;
}

/** A point covers the interval starting at `at`. For a counter, `min`, `max`
 *  and `avg` are rates per second. An interval with no sample has no point. */
export interface MetricPoint {
  at: string;
  min: number;
  max: number;
  avg: number;
}

export interface MetricSeries {
  labels: Record<string, string>;
  points: MetricPoint[];
}

export interface MetricsQueryResult {
  metric: string;
  kind: MetricKind;
  step: number;
  series: MetricSeries[];
}

// ---------------------------------------------------------------------------
// Postgres clusters, databases and the host catalog
// ---------------------------------------------------------------------------

export type PostgresClusterState = "starting" | "running" | "stopped" | "failed" | "unknown";

export type PostgresPriority = "high" | "normal" | "low";

/** What waits for a cluster's restart: setting names, extension names, and
 *  whether its shared memory limit does, null where the server cannot tell. */
export interface PostgresAwaitingRestart {
  settings: string[];
  extensions: string[];
  shared_memory: boolean | null;
}

/** A cluster's connections. Null where the runtime has no tuning for it. */
export interface PostgresConnections {
  capacity: number;
  count: number;
  minimum: number;
}

/** A cluster's backup runs, as a backup type's status gives them. */
export interface PostgresClusterBackup {
  running: BackupRunning | null;
  last_run: BackupLastRun | null;
  last_success: string | null;
  retry_after: string | null;
}

/** One record of `/postgres/clusters/list`. */
export interface PostgresCluster {
  name: string;
  key: string;
  major: number;
  version: string | null;
  base_image: string;
  behind: string | null;
  behind_known: boolean;
  state: PostgresClusterState;
  budget_weight: number;
  priority: PostgresPriority;
  overrides: Record<string, string>;
  connections: PostgresConnections | null;
  awaiting_restart: PostgresAwaitingRestart | null;
  awaiting_restart_known: boolean;
  extensions: string[];
  databases: number;
  held_databases: number;
  backup: PostgresClusterBackup;
}

/** `/postgres/budget/get`. */
export interface PostgresBudget {
  memory: number;
  processors: number;
  default_memory: number;
  default_processors: number;
  set: boolean;
}

export interface PostgresDatabaseRole {
  /** The declared role name, null for the owner role. */
  role: string | null;
  name: string;
}

/** One record of `/postgres/databases/list`. */
export interface PostgresDatabase {
  app: string;
  database: string;
  declared: boolean;
  cluster: string | null;
  dbname: string;
  roles: PostgresDatabaseRole[];
  extensions: string[];
  min_major: number;
  ready: boolean;
  not_ready: string | null;
}

/** One record of `/postgres/held/list`. */
export interface PostgresHeldDatabase {
  id: string;
  cluster: string;
  app: string;
  database: string;
  dbname: string;
  /** Why it was held, for a person to read. */
  reason: string;
  held_at: string;
}

export type PostgresCatalogKind = "base" | "extension";

export interface PostgresCatalogEntry {
  kind: PostgresCatalogKind;
  major: number;
  name: string | null;
  image: string;
  library_dirs: string[];
  env: Record<string, string>;
  source: "fetched" | "operator";
  replaces: string | null;
}

/** `/postgres/catalog/list`. */
export interface PostgresCatalog {
  fetched_at: string | null;
  entries: PostgresCatalogEntry[];
}

// spec: WEB#about
export interface AboutResult {
  version: string;
  source: string;
  publisher: string;
  notice: string;
  licence: string;
  infrastructure: InfrastructureSoftware[];
  /** Null in a development build made without one. */
  listing: PackageListing | null;
}

export interface InfrastructureSoftware {
  name: string;
  /** Null where the host decides it. */
  version: string | null;
  licence: string;
  address: string;
}

export interface PackageListing {
  packages: LicensedPackage[];
  texts: string[];
}

export interface LicensedPackage {
  name: string;
  version: string;
  licence: string;
  address: string;
  /** Positions in the listing's `texts`. */
  texts: number[];
}
