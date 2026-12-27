---
id: EVT
---

# Event feed

Applies to the event feed, through which the [Operator Interface](../overview.md#operator-interface) pushes a [host](../overview.md#host)'s changes to subscribed clients, and to the methods that read past events.

## Subscription

`/events/subscribe` is a [subscription request](wire.md#subscription-requests) that takes no parameters.
On success the result is `{}`, and the server then delivers events on a server-initiated unidirectional stream as [event stream framing](wire.md#subscription-requests) specifies, for as long as the connection lasts.

## Event objects

An event is a JSON object.
Every event MUST carry these members:

| member | type | meaning |
| --- | --- | --- |
| `type` | string | the event's type, from the [event types](#event-types) |
| `timestamp` | string | when the event occurred, as an [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) timestamp |
| `event_id` | integer | the event's identifier; greater than that of every event the host published before it, across restarts of the daemon, and at most 9,007,199,254,740,991 |

An `EventsDropped` event the server writes to a subscriber's stream MUST NOT carry `event_id`.

When a request on the Operator Interface causes an event, the event MUST carry an `actor` member holding the [actor](wire.md#actor-attribution) resolved from that request.

An event the runtime causes on its own MUST NOT carry `actor`.
The events the runtime causes on its own include:

- the events of an operation with the trigger `gate` or `schedule`;
- the events an operation emits after the runtime resumes it by [replay](../runtime/suspension.md#replay), whatever its trigger;
- the events a [discovery provider](../runtime/site-resources.md#discovery-provider)'s poll causes, including a poll that [`/ingresses/site/discovery/refresh`](site-ingresses.md#discovery-refresh) started.

A client MUST ignore members it does not recognise, and SHOULD ignore events whose `type` it does not recognise.

## Common members

Each member in the table below has the same type and meaning in every event type this spec lists that carries it.

| member | type | meaning |
| --- | --- | --- |
| `app` | string | an [app](../overview.md#app)'s name |
| `generation` | integer | an app's [generation](../overview.md#generation) after the change |
| `previous_generation` | integer or null | an app's generation before the change, or `null` where the app had none |
| `operation_generation` | integer | an operation's [operation generation](../runtime/operations.md#operation-generation) |
| `action_name` | string | the name of the action an operation runs |
| `gate` | string | the name of a [gate](../language/gate.md) |
| `operation_id` | string | a [lifecycle operation](../overview.md#lifecycle-operation)'s identifier |
| `session_id` | string | a [shell session](shells.md#shell-session)'s identifier |
| `forward_id` | string | a [port forward](port-forwards.md#port-forward)'s identifier |
| `server_id` | string | a Canopy [registration](../runtime/canopy.md#registration)'s server identifier |
| `held_id` | string | a [held volume](../runtime/actuation.md#held-volume)'s identifier |
| `held_database_id` | string | a [held database](../runtime/postgres/databases.md#held-database)'s identifier |
| `cluster` | string | a [Postgres cluster](../overview.md#postgres-cluster)'s name |
| `database` | string | the name of a [Postgres database](../overview.md#postgres-database) in its app's definition |
| `name` | string | the name of the thing the event is about |
| `external_name` | string | the name of an app's external volume or external service slot |
| `deployment` | string | a deployment's name |
| `description` | string | text for an operator to read |
| `node_id` | string | the [node ID](../mesh/identity.md#node-id) of a [mesh node](../overview.md#mesh-node) |
| `invite_id` | string | an [invite](mesh.md#listing-invites)'s identifier |

A volume target is a [volume reference](volumes.md#volume-reference) with `kind` `"site"` or `"app"`.
A service target is the object that [service targets](services.md#service-targets) defines.

## Event types

The event types and their members beyond `type`, `timestamp` and `actor` are below.
A member marked "optional" is absent where it has no value.

### App events

| `type` | members | emitted |
| --- | --- | --- |
| `AppRegistered` | `app`, `generation` | as [registration](apps.md#registration) specifies |
| `AppDeregistered` | `app` | as [deregistration](apps.md#removal) specifies |
| `AppUpdated` | `app`, `generation`, `previous_generation`, `definition` (object), `changes` (array, optional) | as [definition update](apps.md#update) specifies |
| `AppPhaseChanged` | `app`, `phase` | on every change of an app's [install phase](../overview.md#install-phase) |
| `AppPriorityChanged` | `app`, `priority` (string), `previous_priority` (string) | as [priority change](app-control.md#app-priority) specifies |
| `AppSeedRotated` | `app` | as [seed rotation](app-control.md#seed-rotation) specifies |
| `ParamsChanged` | `app`, `changes` (array), `generation`, `previous_generation` | as [parameter changes](params.md#parameter-changes) specify |
| `ScaleChanged` | `app`, `deployment`, `scale` (integer), `previous_scale` (integer or null), `bounds_low`, `bounds_high` (integers) | when a deployment's scale changes, by [operator request](app-control.md#scaling) or [autonomously](../runtime/autonomous.md#scale) |
| `DeploymentRestarted` | `app`, `deployment`, `restart_id` (string) | as [deployment restart](app-control.md#deployment-restart) specifies |
| `ResourceStopped` | `app`, `kind` (string), `name` | as [stopping a resource](app-control.md#resource-stop) specifies |
| `ResourceUnstopped` | `app`, `kind` (string), `name` | as [unstopping a resource](app-control.md#resource-stop) specifies |
| `GateStateChanged` | `app`, `gate`, `state` (string), `previous_state` (string) | whenever the `state` [`/apps/show`](apps.md#gates) reports for a gate changes |

`previous_scale` in `ScaleChanged` is the deployment's effective scale before the change, and `null` where it cannot be read.
`restart_id` in `DeploymentRestarted` is the restart's identifier, as [deployment restart](app-control.md#deployment-restart) defines it.
`definition` in `AppUpdated` is the [definition provenance](definitions.md#provenance-reporting) of the new definition.
`phase` in `AppPhaseChanged` is one of `"not_installed"`, `"installed"` and `"uninstalling"`.
`changes` in `ParamsChanged` and `AppUpdated` holds one entry for each parameter whose stored value the change moved, in ascending order of name, and is absent from an `AppUpdated` that changed no parameter.
Each entry has the members `name`, `previous_value` (string, optional), `new_value` (string, optional) and `redacted` (`true`, optional), where an absent value is an unset one.
An entry for a secret parameter MUST carry `redacted` `true` and no `previous_value` or `new_value`, as [secret parameter events](../runtime/secrets.md#generation-history) require.
So MUST an entry either of whose values contains a [sensitive value](../runtime/secrets.md#sensitive-value) of the app, as [redaction](../runtime/secrets.md#redaction) requires.

### Operation events

| `type` | members | emitted |
| --- | --- | --- |
| `OperationStarted` | `app`, `action_name` (optional), `gate` (optional), `operation_id`, `operation_generation`, `trigger` (string) | when a lifecycle operation starts |
| `OperationCompleted` | `app`, `action_name` (optional), `gate` (optional), `operation_id`, `operation_generation` | when a lifecycle operation completes successfully |
| `OperationFailed` | `app`, `action_name` (optional), `gate` (optional), `operation_id`, `operation_generation`, `error` (string) | when a lifecycle operation fails |
| `OperationCancelled` | `app`, `action_name` (optional), `gate` (optional), `operation_id`, `operation_generation` | when a lifecycle operation ends [cancelled](../runtime/operations.md#cancellation) |

An operation event MUST carry `gate` for a [gate run](../runtime/gates.md), and `action_name` for any other operation, and never both.
`trigger` is the operation's [initiating trigger](../runtime/operations.md#initiating-events).

### Fault and resource events

| `type` | members | emitted |
| --- | --- | --- |
| `FaultFiled` | `id`, `app`, `resource_type`, `resource_name`, `instance_id`, `kind`, `description` | when a fault is filed |
| `FaultCleared` | `id`, `app`, `kind` | when a fault is cleared |
| `ResourceStateChanged` | `app`, `resource_type` (string), `resource_name` (string or null), `instance_id` (string), `state` (string) | when a resource instance's derived lifecycle state changes |
| `InstanceHealthChanged` | `app`, `resource_type` (string), `resource_name` (string or null), `instance_id` (string), `health` (string or null) | as [app description](apps.md#resources) specifies |

`FaultFiled` carries the members of a [fault record](faults.md#fault-records), and its `timestamp` is the record's.
In `ResourceStateChanged` and `InstanceHealthChanged`, `resource_name` is the resource's name, and `null` for an [anonymous resource](../language/app.md#anonymous-resource).
In `ResourceStateChanged`, `resource_type` is the resource's [type name](wire.md#resource-type-names), and `state` is the instance's new [lifecycle state](../overview.md#lifecycle-state), named as the lifecycle states are.
In `InstanceHealthChanged`, `resource_type` is the resource's type name, and `health` is the instance's new `health`, as [app description](apps.md#resources) reports it.

### Session events

| `type` | members | emitted |
| --- | --- | --- |
| `ShellStarted` | `session_id`, `app`, `name` | as [shell session events](shells.md#session-events) specifies |
| `ShellExited` | `session_id`, `exit_code` (integer) | as [shell session events](shells.md#session-events) specifies |
| `ForwardStarted` | `forward_id`, `app`, `service` (string), `port` (integer) | as [forward events](port-forwards.md#forward-events) specifies |
| `ForwardStopped` | `forward_id` | as [forward events](port-forwards.md#forward-events) specifies |

> [!NOTE]
> The web interface adds its own web session events to the feed it relays, as [session tracking](../web/serving.md#session-tracking) specifies.

### Site resource events

| `type` | members | emitted |
| --- | --- | --- |
| `HeldVolumeCreated` | `held_id`, `app`, `volume_name` (string), `reason` (string) | as [held volumes](../runtime/actuation.md#held-volumes) specifies |
| `HeldVolumeDeleted` | `held_id` | as [held volumes](../runtime/actuation.md#held-volumes) specifies |
| `HeldVolumeRestored` | `held_id`, `site_name` (string) | as [held volumes](../runtime/actuation.md#held-volumes) specifies |
| `SiteVolumeCreated` | `name`, `kind` (string), `host_path` (string, optional) | as [site volume events](../runtime/site-resources.md#site-volumes) specifies |
| `SiteVolumeDeleted` | `name`, `kind` (string), `held_id` (optional) | as [site volume events](../runtime/site-resources.md#site-volumes) specifies |
| `SiteVolumeSnapshotted` | `name`, `source` (volume target) | as [snapshot events](../runtime/site-resources.md#site-volume-snapshots) specifies |
| `SiteVolumePromoted` | `name`, `source` (string) | as [promotion events](../runtime/site-resources.md#snapshot-promotion) specifies |
| `ExternalVolumeMapped` | `app`, `external_name`, `target` (volume target), `read_only` (boolean) | as [external volume mapping events](../runtime/site-resources.md#external-mappings) specifies |
| `ExternalVolumeUnmapped` | `app`, `external_name` | as [external volume mapping events](../runtime/site-resources.md#external-mappings) specifies |
| `ExternalVolumeRemapped` | `app`, `external_name`, `target` (volume target), `read_only` (boolean), `previous_target` (volume target), `previous_read_only` (boolean) | as [external volume mapping events](../runtime/site-resources.md#external-mappings) specifies |
| `SiteServiceCreated` | `name`, `description` (optional) | as [site service events](../runtime/site-resources.md#site-service-lifecycle) specifies |
| `SiteServiceDeleted` | `name` | as [site service events](../runtime/site-resources.md#site-service-lifecycle) specifies |
| `SiteServiceEndpointAdded` | `name`, `service_port` (integer), `protocol` (string), `remote_host` (string), `remote_port` (integer), `node_id` (optional) | as [site service events](../runtime/site-resources.md#site-service-lifecycle) specifies |
| `SiteServiceEndpointRemoved` | `name`, `service_port` (integer), `protocol` (string), `remote_host` (string), `remote_port` (integer), `node_id` (optional) | as [site service events](../runtime/site-resources.md#site-service-lifecycle) specifies |
| `ExternalServiceMapped` | `app`, `external_name`, `target` (service target) | as [external service mapping events](../runtime/site-resources.md#external-mappings) specifies |
| `ExternalServiceUnmapped` | `app`, `external_name` | as [external service mapping events](../runtime/site-resources.md#external-mappings) specifies |
| `ExternalServiceRemapped` | `app`, `external_name`, `target` (service target), `previous_target` (service target) | as [external service mapping events](../runtime/site-resources.md#external-mappings) specifies |
| `SiteIngressCreated` | `name`, `hostname` (string), `source` (string), `discovered_provider` (string, optional), `tls_provider` (string), `description` (optional) | as [site ingress events](../runtime/site-resources.md#attachments) specifies |
| `SiteIngressUpdated` | `name`, `hostname` (string), `tls_provider` (string), `description` (optional) | as [site ingress events](../runtime/site-resources.md#attachments) specifies |
| `SiteIngressDeleted` | `name`, `source` (string) | as [site ingress events](../runtime/site-resources.md#attachments) specifies |
| `SiteIngressAttachmentAdded` | `name`, `port` (integer), `protocol` (string), `target_kind` (string), `target_app` (string, optional), `target_service` (string, optional), `redirect_url` (string, optional), `redirect_code` (integer, optional), `redirect_preserve_path` (boolean, optional) | as [site ingress events](../runtime/site-resources.md#attachments) specifies |
| `SiteIngressAttachmentUpdated` | as `SiteIngressAttachmentAdded` | as [site ingress events](../runtime/site-resources.md#attachments) specifies |
| `SiteIngressAttachmentRemoved` | `name`, `port` (integer), `protocol` (string), `target_kind` (string), `target_app` (string, optional), `target_service` (string, optional), `redirect_url` (string, optional), `redirect_code` (integer, optional), `redirect_preserve_path` (boolean, optional) | as [site ingress events](../runtime/site-resources.md#attachments) specifies |
| `TemplateCreated` | `name` | as [template creation](templates.md#creation) specifies |
| `TemplateUpdated` | `name` | as [template update](templates.md#update) specifies |
| `TemplateRemoved` | `name` | as [template removal](templates.md#removal) specifies |
| `TemplateInstantiated` | `template` (string), `app` | as [template instantiation](templates.md#instantiation) specifies |

In `SiteVolumeCreated`, `kind` is `"managed"` or `"bind"`, and `host_path` is present for a bind site volume.
In `SiteVolumeDeleted`, `kind` is `"managed"`, `"bind"` or `"snapshot"`, and `held_id` is present where the deletion made a held volume.
In the site service endpoint events, `node_id` is present for a [link](../mesh/services.md#links), giving the node it goes to.
In the site ingress events, `source` is `"manual"` or `"discovered"`, `discovered_provider` is present for a discovered ingress, and `tls_provider` is `"acme"`, `"tailscale"`, `"internal"` or `"none"`.
In the attachment events, `target_kind` is `"forward"` or `"redirect"`.
A forward attachment's event carries `target_app` and `target_service`, and a redirect attachment's event carries `redirect_url`, `redirect_code` and `redirect_preserve_path`.
`redirect_preserve_path` is whether the redirect target keeps the request's path and query, as [attachments](../runtime/site-resources.md#attachments) specifies.

### Postgres events

| `type` | members | emitted |
| --- | --- | --- |
| `PostgresClusterCreated` | `cluster`, `major` (integer), `base_image` (string) | as [clusters](../runtime/postgres/clusters.md#clusters) specifies |
| `PostgresClusterUpdated` | `cluster`, `changes` (object) | as [clusters](../runtime/postgres/clusters.md#clusters) specifies |
| `PostgresClusterRestarted` | `cluster`, `cause` (string) | as [clusters](../runtime/postgres/clusters.md#clusters) specifies |
| `PostgresClusterUpgraded` | `cluster`, `major` (integer), `previous_major` (integer), `held_id` | as [major upgrades](../runtime/postgres/clusters.md#major-upgrades) specifies |
| `PostgresClusterUpgradeFailed` | `cluster`, `major` (integer), `description` | as [major upgrades](../runtime/postgres/clusters.md#major-upgrades) specifies |
| `PostgresClusterDeleted` | `cluster`, `held_id` | as [cluster deletion](../runtime/postgres/clusters.md#cluster-deletion) specifies |
| `PostgresBudgetUpdated` | `changes` (object) | an operator sets or clears the host's [Postgres budget](../runtime/postgres/clusters.md#resource-parts) |
| `PostgresCatalogChanged` | `kind` (string), `major` (integer), `name` (string, optional), `image` (string, optional), `library_dirs` (array, optional), `env` (object, optional) | as [host catalog](../runtime/postgres/clusters.md#host-catalog) specifies |
| `PostgresDatabaseMapped` | `app`, `database`, `cluster`, `adopted` (boolean), `restored` (string, optional) | as [mappings](../runtime/postgres/databases.md#mappings) specifies |
| `PostgresDatabaseRemapped` | `app`, `database`, `cluster`, `previous_cluster` (string), `held_database_id` | as [mappings](../runtime/postgres/databases.md#mappings) specifies |
| `PostgresDatabaseUnmapped` | `app`, `database`, `cluster`, `held_database_id` (optional) | as [mappings](../runtime/postgres/databases.md#mappings) specifies |
| `PostgresDatabaseHeld` | `held_database_id`, `app`, `database`, `cluster`, `description` | as [held databases](../runtime/postgres/databases.md#held-databases) specifies |
| `PostgresHeldDatabaseDropped` | `held_database_id` | as [held databases](../runtime/postgres/databases.md#held-databases) specifies |

In `PostgresClusterUpdated`, `changes` holds each member the change set, keyed as the [update](postgres.md#changing-a-cluster) and [settings](postgres.md#overriding-settings) requests name them, with its new value, and `null` for an override removed.
In `PostgresBudgetUpdated`, `changes` holds each member the [set](postgres.md#setting-the-budget) request names, with its new value, and `null` for a value returned to its default.
In `PostgresClusterRestarted`, `cause` is `operator` for a restart an operator asked for, or `base_image` for one a change of base image made.
In `PostgresCatalogChanged`, `name` is present for an extension image, and `image` is present where an entry was added, and absent where one was removed; `library_dirs` and `env` are present where an extension image's entry was added, holding the entry's.
In `PostgresDatabaseMapped`, `restored` is present where the mapping restored a held database, giving that held database's identifier.

### Mesh events

| `type` | members | emitted |
| --- | --- | --- |
| `MeshInviteIssued` | `invite_id`, `node_type` (string), `expires_at` (string) | when an operator [issues an invite](mesh.md#issuing-an-invite) |
| `MeshInviteCancelled` | `invite_id` | when an invite is [cancelled](mesh.md#cancelling-an-invite), by an operator or because the host [left its mesh](mesh.md#leaving) or [changed its primary identity](mesh.md#identities) |
| `MeshNodeAdmitted` | `node_id`, `node_type` (string), `invite_id` (optional) | when the host [admits](../mesh/joining.md#admission) a node, or an operator adds an [identity](mesh.md#identities) |
| `MeshJoined` | `node_id`, `node_type` (string) | when the host [joins another](../mesh/joining.md#joining-two-hosts) by redeeming a ticket |
| `MeshLeft` | `node_id`, `previous_node_id` (string, optional) | when the host [leaves its mesh](mesh.md#leaving), or [discards](mesh.md#discarding-an-unreadable-node) a node it cannot read |
| `MeshNodeRemoved` | `node_id`, `signer` (string), `reason` (string or null) | when the host starts to go by a [removal](../mesh/trust.md#removal), of a node that it trusted or by its own node |
| `MeshRemovalUndone` | `node_id`, `signer` (string) | when the host trusts a device node again because it has [revoked](../mesh/trust.md#revoking-a-signer) the signer that removed it |
| `MeshRemovalPending` | `node_id`, `signer` (string), `reason` (string or null) | when a removal of a host node comes to [await an operator](../mesh/trust.md#removing-a-host-node) of the host |
| `MeshRemovalDismissed` | `node_id` | when an operator [dismisses](mesh.md#dismissing-a-removal) one |
| `MeshDescriptionChanged` | `text` (string or null) | when an operator changes the host's [description](mesh.md#setting-the-description) |
| `MeshNamesChanged` | `names` (array of string) | when an operator changes the [DNS names](mesh.md#setting-the-names-the-host-announces) the host announces |
| `MeshPeerAddressesChanged` | `node_id`, `addresses` (array of string) | when an operator changes a [peer's further addresses](mesh.md#setting-a-peers-addresses) |
| `MeshRelayingChanged` | `enabled` (boolean), `limit` (integer or null) | when an operator changes [how the host relays](mesh.md#setting-how-the-host-relays), with what it is after the change |
| `MeshSecretRotated` | none | when an operator [rotates](mesh.md#rotating-the-stealth-secret) the stealth secret on this host |
| `MeshFormerSecretsEnded` | `count` (integer) | when an operator [ends the former stealth secrets](mesh.md#rotating-the-stealth-secret) |
| `MeshPrimaryIdentityChanged` | `node_id` | when an operator [makes an identity primary](mesh.md#identities) |
| `MeshIdentityGivenUp` | `node_id` | when an operator [gives an identity up](mesh.md#identities) |
| `MeshServiceExposed` | `name`, `port` (integer), `protocol` (string), `tags` (array of string), `target` (service target), `target_port` (integer), `access` (string), `nodes` (array of string), `compression` (boolean, optional) | when an operator [exposes a service](mesh.md#exposing-a-service) |
| `MeshServiceChanged` | as `MeshServiceExposed` | when an operator [changes an exposed service](mesh.md#changing-an-exposed-service), with what it is after the change |
| `MeshServiceUnexposed` | `name` | when the host [stops exposing a service](mesh.md#stopping-exposing-a-service), because an operator asked or because it [left its mesh](../mesh/joining.md#leaving) or discarded its node |
| `MeshProcessReplaced` | `version` (string), `previous_version` (string or null) | when the mesh process is [replaced](../mesh/process.md#versions) by another version |

`node_id` in `MeshJoined` is the host whose ticket was redeemed, and `node_type` is the type it admitted this host with.
`node_id` in `MeshLeft` is the host's new node ID, and `previous_node_id` the one it had, absent for a host that could not read it.
`reason` is `retired` or `revoked`, and `null` where the removed node was not a signer.
`nodes` in the exposed service events is the node IDs of the nodes listed, and empty where `access` is not `nodes`.
The server MUST NOT emit an event for a connection to a service, which the [connection log](../mesh/services.md#connection-log) records.

### Server events

| `type` | members | emitted |
| --- | --- | --- |
| `ServerBusy` | `reason` (string) | when the server refuses a stream at its [stream limit](wire.md#stream-limit) |
| `EventsDropped` | `skipped` (integer, optional) | as [gaps](#gaps) specifies |
| `CanopyEnrolled` | `server_id`, `via` (string) | as [enrolling](canopy.md#enrolling) and [importing](canopy.md#importing) specify |
| `CanopyUnenrolled` | `server_id` | as [unenrolling](canopy.md#unenrolling) specifies |
| `CanopyExported` | `server_id` | as [exporting](canopy.md#exporting) specifies |
| `CanopyDnsChanged` | `enabled` (boolean), `addresses` (array of string) | as [changing DNS settings](canopy.md#changing-dns-settings) specifies |
| `BackupStarted` | `backup_type`, `run_id`, `trigger` (strings), `instance` (string, optional) | as [run events](backups.md#run-events) specifies |
| `BackupEnded` | `backup_type`, `run_id`, `outcome` (strings), `instance` (string, optional) | as [run events](backups.md#run-events) specifies |

`reason` in `ServerBusy` is `"stream concurrency limit reached"`.
`via` in `CanopyEnrolled` is `"enrol"` or `"import"`, naming how the registration was made.
`server_id` in `CanopyUnenrolled` is that of the registration discarded.
`enabled` and `addresses` in `CanopyDnsChanged` are DNS publishing and the DNS addresses after the change.
`instance` is present for a run of a [Postgres cluster](../runtime/postgres/clusters.md#backups)'s backup source, giving the source's instance.
`trigger` in `BackupStarted` is as `running` carries it in the [backup status](backups.md#status), and `outcome` in `BackupEnded` is `"success"`, `"failure"`, `"skipped"` or `"cancelled"`.

## Ordering

The server MUST deliver the events on one connection's event stream in the order they occurred.
The server MUST NOT give an event a `timestamp` before that of an event it published earlier.

> [!NOTE]
> Events on separate connections carry no ordering relative to each other.
>
> A host's clock can be put back, by its operator or by time synchronisation, and events whose times went back with it would sit out of order in the [event history](#event-history) and be missed by a search from a time.

## Gaps

When a subscriber falls far enough behind that the server skips events rather than deliver them, the server MUST write an `EventsDropped` event to that subscriber's stream at the point of the gap.
`skipped` MUST give the number of events skipped where the server knows it.
The server MUST write `EventsDropped` only to the subscriber that fell behind.
A subscriber that receives `EventsDropped` MUST treat any state it keeps current from the feed as stale and read that state afresh.

## Event history

`/events/list` lists events from the [event history](../runtime/history.md#event-history), most recent first.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `limit` | integer | no, default `100` | the most events to return |
| `before` | integer | no | return only events whose `event_id` is less than this |
| `from` | string | no | return only events that occurred at or after this time, an RFC 3339 timestamp |
| `to` | string | no | return only events that occurred before this time, an RFC 3339 timestamp |
| `types` | array of string | no | return only events whose `type` is one of these |
| `app` | string | no | return only events whose `app` is this |
| `actor` | object | no | return only events whose actor has this `kind` and `id` |
| `text` | string | no | return only events that contain this text |

The server MUST return only events that meet every condition given.
An `EventsDropped` event in the event history, which marks where events went [unrecorded](../runtime/history.md#published-events), meets every condition on type, app, actor and text.
The server MUST treat a `limit` below 1 as 1, and a `limit` above 500 as 500.
The server MUST refuse, with `requirements_invalid`, a `from` or `to` that is not a timestamp, and an `actor` without both `kind` and `id`.
The server MUST accept an `app` that names no registered app, and a type it does not recognise.

An event contains a text when one of its string values, at any depth, holds the text, ignoring case.
The server MUST compare the text with the event as the response would carry it, after [masking](../runtime/secrets.md#responses-and-events).

The server MUST leave out of the result an event whose app's [sensitive values](../runtime/secrets.md#sensitive-value) cannot be read, as the [event stream](#subscription) withholds such an event, and MUST return the events it can.

> [!NOTE]
> The events a gap stands for could have met any of those conditions, so a narrowed list shows the gap too.
>
> Matching against the unmasked event would let a client confirm a sensitive value by searching for it.
>
> One app whose sensitive values cannot be read would otherwise leave the whole history unreadable.

The result is an object with these members.

| member | type | meaning |
| --- | --- | --- |
| `events` | array of object | the [event objects](#event-objects), as the event feed carries them |
| `more` | boolean | whether older events meet the conditions |

A client joins the history to the feed by subscribing first and then listing, and leaves out each event whose `event_id` it already holds.

### Event filters

`/events/filters` takes no parameters and returns what the event history can be narrowed by.

| member | type | meaning |
| --- | --- | --- |
| `apps` | array of string | each distinct `app` the event history's events carry, in ascending order |
| `actors` | array of object | each distinct actor with both a `kind` and an `id` that the event history's events carry, with those and the `display` of the most recent event that gave one |
