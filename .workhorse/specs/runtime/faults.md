---
id: FLT
---

# Faults

Applies to how the [runtime](../overview.md#runtime) records, files and clears faults, and to every fault kind it files.

## Terminology

### Fault

A record that one thing on a [host](../overview.md#host) is faulty in a named way and needs an [operator](../overview.md#operator)'s attention.

### Fault kind

The name of one way a thing can be faulty, such as `crash_loop`.

### Subject

The thing a fault is about, such as an instance, a resource, an image reference, a hostname, or nothing more specific than the app.

### Condition fault

A fault that is active exactly while a condition on the host holds.

### Event fault

A fault recording that something happened, active from that occurrence until a named clearing event.

### Latched fault

A fault deliberately kept active after its trigger has passed, until a named lifecycle event.

## Fault records

A fault is identified by its app, its kind and its subject.
The runtime MUST NOT hold more than one active fault for a given app, kind and subject.
Filing a fault whose key is already active MUST NOT create a second fault.

A fault's description MUST describe its condition as it stands.
Filing a fault whose key is already active, with a description that differs from the one the active fault holds, MUST replace that description.
It MUST leave the fault otherwise as it is, its identity and the time it was filed included.

> [!NOTE]
> A condition that holds throughout is one fault however its description changes, so the time it was filed is how long the condition has held.

A fault's subject MUST be the thing that is faulty, never a part of the fault's description.
A fault about an [app](../overview.md#app) as a whole has an empty subject.

The runtime MUST file a fault about the host rather than an app against the app name `_system`.
The runtime MUST file a fault about its own reporting to other systems against the app name `seedling`.
The runtime MUST file a fault about a [Postgres cluster](postgres/clusters.md#postgres-cluster), its workloads included, against the app name that is its [cluster key](postgres/clusters.md#cluster-key), other than a reporting fault.

The runtime MUST NOT pass a fault to a BSL script to handle.

The runtime MUST surface every active fault through the [Operator Interface](../overview.md#operator-interface), in the [fault record](../interface/faults.md#fault-records) shape.
The runtime MUST emit an [event](../interface/events.md) when it files a fault, when it replaces an active fault's description, and when it clears one.
The runtime SHOULD log an error when it files a fault or replaces its description.

## Filing and clearing

The runtime MUST clear a fault no more broadly than it files it.
An occurrence affecting one subject MUST NOT clear a fault held by another.
Within one iteration of the [reconciliation loop](reconciliation.md#reconciliation-loop), or one run of any other check that both files and clears faults, the faults the runtime files and the faults it clears MUST NOT share a key.

The runtime MUST determine whether a condition fault holds from durable state and from observations, never from state held only in memory, so that a condition fault is active exactly while its condition holds, across runtime restarts.
If the runtime cannot determine whether a fault's condition holds, it MUST neither file nor clear that fault.

Every active fault MUST be able to clear without a runtime restart, through its clearing condition or through an operator clearing it.
An operator MAY clear active faults through the Operator Interface, including faults filed against `_system` or `seedling`.
A condition fault an operator clears is filed again while its condition still holds.

When an app is deregistered, the runtime MUST clear every fault filed against it.
When a resource instance is removed, the runtime MUST clear every fault whose subject is that instance.

A fault on one resource MUST NOT prevent the runtime from managing other resources.

### Faults at the end of an uninstall

Before it moves an app to `NotInstalled` at the end of a [teardown](app-teardown.md#teardown), the runtime MUST clear every fault filed against the app, whatever the fault's clearing condition, other than a fault that outlasts the uninstall.

A fault that outlasts the uninstall is one about something the uninstall leaves in place:

| what is left in place | kinds |
| --- | --- |
| the app's definition | `script_error`, `disallowed_registry`, `definition_unsupported`, `definition_source_moved`, `definition_recheck_failed`, `canopy_not_enrolled`, `evaluation_runaway`, `breaker_state_unreadable` |
| the records of the app's schedules | `schedule_unreadable` |
| the dynamic resources of an ended operation, shell session or gate check | `operation_cleanup_stalled` |

The uninstall MUST leave such a fault as it is, to clear on its own clearing condition.
The runtime MUST nonetheless clear the `script_error` of an app whose definition awaits a parameter, as [app faults](#app-faults) specifies for an app that is `NotInstalled`.

> [!NOTE]
> Most clearing conditions wait on something the uninstall ends, such as an instance that stays running or a gate check that runs, so a fault left to its own condition would stay active until an operator cleared it.
> A definition that fails to evaluate still fails once the app is uninstalled, and an operator needs to know before installing it again.

## Workload faults

The runtime MUST file and clear the faults below against the app the instance belongs to.

| kind | subject | filed when | clears when | shape |
| --- | --- | --- | --- | --- |
| `image_pull_failed` | the image reference | an instance needs an image whose pull has failed 5 consecutive times, as [IMG](images.md#image-pulls) specifies | the image is present on the host | condition |
| `container_start_failed` | the instance | the instance's supervised unit is observed failed while the instance's desired state is running | the unit is observed active or starting | condition |
| `start_failed` | the instance | starting the instance fails for a reason no other kind names | the instance is observed running | event |
| `stop_failed` | the instance | stopping the instance fails | a later stop of the instance succeeds, or the instance is observed running | event |
| `observe_failed` | the instance | observing the instance fails on 3 consecutive iterations of the reconciliation loop | an observation of the instance succeeds | condition |
| `instance_identity_unreadable` | the instance | the runtime cannot read the instance's recorded [identity](identity.md) when starting it | the instance starts | event |
| `postgres_database_unavailable` | the instance | the instance mounts a [Postgres database](../language/postgres.md#mounting) that is not mapped, or not [ready](postgres/databases.md#readiness), other than while a [major upgrade](postgres/clusters.md#major-upgrades) keeps the instance stopped | the instance starts | condition |
| `external_volume_not_mapped` | the instance | the instance mounts an external volume that has no mapping, or whose mapping's target does not exist | the instance starts | condition |
| `volume_not_mappable` | the instance | the instance mounts a volume whose storage cannot be [mounted through an ID mapping](actuation.md#volume-mounts) | the instance starts, or no longer mounts such a volume | condition |
| `crash_loop` | the instance | the instance's restart rate reaches the [configured threshold](autonomous.md#crash-loop-detection), or its supervisor has [given up restarting it](autonomous.md#restart-pacing) | the instance has stayed running, with no recovery restart, for the [restart window](autonomous.md#crash-loop-detection), or an operator clears it | latched |
| `health_check_failed` | the instance | the instance has a [healthcheck](../language/deployment.md#health-checks) and has been unhealthy without a break for longer than `start_period` plus `retries` × `interval` | the instance is observed healthy, or is unscheduled | condition |
| `health_check_replace_failed` | the Deployment | the [replacement guard](autonomous.md#replacement-guard) trips for the Deployment | the app's [generation](../overview.md#generation) changes, or an operator clears it | latched |

An `image_pull_failed` fault MUST name the image reference.
An `external_volume_not_mapped` fault MUST name the external volume, and the runtime MUST NOT start the instance while the external volume is unmapped or its mapping's target does not exist.
A `postgres_database_unavailable` fault MUST name the Postgres database, and whether it is unmapped or not ready.
A `volume_not_mappable` fault MUST name the volume and the type of filesystem its storage is on.

A `crash_loop` fault MUST state which of its two triggers filed it.

A `health_check_replace_failed` fault MUST identify the failed replacement and the unhealthy original.

### Withholding faults

A withholding fault is one under which the runtime keeps back something the app needs until the fault clears: `external_volume_not_mapped`, `volume_not_mappable`, `postgres_database_unavailable`, `crash_loop` ([no automatic restart](autonomous.md#restart-pacing)), `health_check_replace_failed` ([no further replacements](autonomous.md#replacement-guard)), `gate_failed`, `gate_check_unavailable` and `gate_state_unreadable` (the gate's dependants [wait](../language/gate.md#start-order)), `volume_update_failed` (the app's gate runs, and its instances that mount the volume, [wait](actuation.md#ordering-and-workloads) until the volume is in line), and `evaluation_runaway` and `breaker_state_unreadable` with an empty subject or a gate as subject (the definition, or the gate's body, is [not evaluated](engine-limits.md#breakers) with the inputs that tripped it, or at all).
An app holding one is [`faulted`](../interface/apps.md#status-derivation) rather than `degraded`.

## Volume faults

The runtime MUST file and clear the faults below against the app the volume belongs to.

| kind | subject | filed when | clears when | shape |
| --- | --- | --- | --- | --- |
| `volume_create_failed` | the volume instance | creating the volume's storage fails | the volume's storage is created or observed present | event |
| `volume_remove_failed` | the volume instance | removing or holding the volume fails | a later removal of the volume succeeds | event |
| `volume_update_failed` | the volume instance | a pass bringing a named tmpfs volume's directory [in line](actuation.md#tmpfs-declared-write-changes) with its declared writes fails, or the directory's record cannot be read | a pass over the directory completes, or the directory is removed | event |
| `observe_failed` | the volume instance | observing the volume fails on 3 consecutive iterations of the reconciliation loop | an observation of the volume succeeds | condition |

## App faults

The runtime MUST file and clear the faults below against the app, with an empty subject except where the table names one.

| kind | subject | filed when | clears when | shape |
| --- | --- | --- | --- | --- |
| `script_error` | none | the app's stored definition fails to parse or evaluate outside an update request, other than by [awaiting a parameter](../language/parameter.md#awaiting-a-parameter) while the app is `NotInstalled`: at registration, on a parameter change, on a [seed rotation](../interface/app-control.md#seed-rotation), on a change to the registry allowlist, when an undetermined [host constant](../language/constants.md#determining-host-constants) is determined, or when the runtime starts | the definition next evaluates, or awaits a parameter while the app is `NotInstalled` | condition |
| `disallowed_registry` | none | an image a Deployment or Job declares is from a registry outside the [allowlist](../language/container.md#registry-allowlist), or, filed against a cluster's key, an image a [Postgres cluster](postgres/clusters.md#images) runs is | an evaluation finds no declared image outside the allowlist, or, for a cluster, none of its images is outside it | condition |
| `desired_state_unreadable` | none | the runtime cannot compute the app's [desired state](reconciliation.md#desired-state) from its stored records | the runtime next computes it | condition |
| `operation_failed` | none | a [lifecycle operation](../overview.md#lifecycle-operation) for the app fails, or its action closure does not compile | a later lifecycle operation for the app completes successfully | event |
| `operation_cancelled` | none | a lifecycle operation for the app is cancelled | a later lifecycle operation for the app completes successfully | event |
| `operation_cleanup_stalled` | the operation, [shell session](../interface/shells.md#shell-session) or [gate check](gates.md#checks) | the [dynamic resources](../language/app.md#dynamic-resource-lifetime) of an ended operation or shell session, or the Job instance of a gate check that has an outcome, are not all torn down within a minute of its end, or the runtime cannot read their records | every dynamic resource of the operation or session, or the check's Job instance, is torn down | condition |
| `gate_failed` | the gate | the gate is unsatisfied and its most recent [run](gates.md#retries) failed or was cancelled | the gate is satisfied or its next run starts, or the definition no longer declares the gate | condition |
| `gate_check_unavailable` | the gate | the gate's most recent [check](gates.md#checks) could not be run | a check of the gate next runs to an outcome, or the definition no longer declares a check for the gate or the gate itself | condition |
| `gate_state_unreadable` | the gate | the runtime cannot read the gate's [record](gates.md#gate-state) | the runtime next reads it, or the definition no longer declares the gate | condition |
| `teardown_identities_unreadable` | none | the runtime cannot read the app's recorded identities during its [teardown](app-teardown.md#uninstall-scope) | the runtime next reads them | condition |
| `uninstall_unidentifiable_units` | none | an uninstall of an app with no recorded identities finds resources on the host that may belong to it, as [uninstall scope](app-teardown.md#uninstall-scope) specifies | the app's teardown completes, or an operator clears it | latched |
| `definition_unsupported` | none | the running Seedling does not satisfy the app's [Seedling version requirement](../language/bundle.md#seedling-version-requirement) | the definition is replaced by one the running Seedling satisfies, or the runtime starts as a version that satisfies it | condition |
| `definition_source_moved` | none | a successful [re-check](definition-recheck.md#resolution) finds that the reference in the app's fetched definition selects a digest other than the running one | a successful re-check selects the running digest again, or the app's definition is replaced | condition |
| `definition_recheck_failed` | none | 5 consecutive [re-checks](definition-recheck.md#back-off) of the app's definition fail | a re-check succeeds, or the app's definition is replaced | condition |
| `schedule_params_invalid` | the action | a schedule of the action comes due and its run [fails param validation](../language/action.md#scheduled-actions) | a later scheduled run of the action passes validation, or the definition no longer schedules the action | event |
| `schedule_unreadable` | the action | the runtime cannot read the [record](scheduled-actions.md#schedule-records) of a schedule of the action, or cannot parse its last fire time | the runtime reads the record and parses its last fire time, or the definition no longer schedules the action | condition |
| `postgres_database_not_ready` | the Postgres database | a [live](postgres/databases.md#mappings) Postgres database is not [ready](postgres/databases.md#readiness), other than while its cluster is being upgraded; the description names why | the database is ready, is no longer live, or its cluster's upgrade begins | condition |
| `postgres_hold_failed` | the Postgres database | holding the Postgres database's database for an uninstall [fails](postgres/databases.md#held-databases) | the hold succeeds, or the uninstall no longer needs it | condition |
| `postgres_held_database_stalled` | the held database | filed against a cluster's key: work on a [held database](postgres/databases.md#held-databases) the runtime did not record as finished, a renaming, a restore or a drop, fails 5 consecutive times, other than a hold an uninstall waits on | the work finishes, or the held database's record is discarded | condition |
| `postgres_upgrade_failed` | none | filed against a cluster's key: a [major upgrade](postgres/clusters.md#major-upgrades) of the cluster is rolled back | a later upgrade of the cluster succeeds, or an operator clears it | event |
| `postgres_connections_unsustainable` | none | filed against a cluster's key: a change to the host's memory or processors, or a re-evaluation of an app's definition the runtime made of its own accord, leaves the cluster unable to sustain the sum of the connection minimums of the Postgres databases mapped to it, as [resource parts](postgres/clusters.md#resource-parts) specifies | the cluster can sustain that sum, or is deleted | condition |
| `postgres_upgrade_rollback_failed` | none | filed against a cluster's key: the rollback of a failed [major upgrade](postgres/clusters.md#major-upgrades) of the cluster fails | the cluster runs again after an operator restarts it | condition |
| `canopy_not_enrolled` | none | the app [relies on Canopy](canopy-reporting.md#relying-on-canopy) and the host is [not enrolled](canopy.md#not-enrolled-fault) in Canopy | the host is enrolled, or the app stops relying on Canopy | condition |
| `evaluation_runaway` | the action, shell or gate whose closure the breaker is for, or none for the definition | an evaluation trips its [breaker](engine-limits.md#breakers) | the breaker resets, the definition no longer declares the closure, or an operator clears it | latched |
| `breaker_state_unreadable` | the action, shell or gate whose closure the breaker is for, or none for the definition | the runtime cannot read whether the [breaker](engine-limits.md#breakers) is tripped | the runtime next reads it, or the definition no longer declares the closure | condition |

An `operation_failed` fault MUST carry the failure, and so MUST a `gate_failed` fault.
A `postgres_held_database_stalled` fault MUST name the held database's app, the Postgres database's name and which work is failing, and MUST carry the latest failure.
A `disallowed_registry` fault MUST name each disallowed registry.
An `evaluation_runaway` fault MUST identify the thing its breaker is for and the generation whose definition tripped it, and MUST give the likely cause.
It MUST NOT carry the value of any input.
Its subject MUST name the kind of thing as well as its name, so that an action and a gate of the same name are separate subjects.
The likely cause is judged against the last evaluation of the thing that finished within the [evaluation time limit](engine-limits.md#measuring-evaluation-time).
The fault MUST give the inputs as the likely cause when that evaluation had the same definition and different inputs.
The fault MUST give the definition as the likely cause when that evaluation had the same inputs and a different definition.
Otherwise, including when the runtime holds no record of such an evaluation, the fault MUST say that the likely cause is unknown.
Where the likely cause is the inputs, the fault MUST name each input that differs, such as a parameter by its name or the app seed, and never its value.
The runtime need not keep its record of the last evaluation that finished within the limit across a runtime restart.

An evaluation of the app's definition that fails at the evaluation time limit, or that a tripped [breaker](engine-limits.md#breakers) fails, MUST file `evaluation_runaway` in place of `script_error`, and MUST neither file nor clear `script_error`.

> [!NOTE]
> Leaving `script_error` as it stands is why both can be active at once: an evaluation stopped before it ran cannot say whether an earlier failure still holds. The two are only both active with the runaway as the later of them, so the requests that refuse under either name `evaluation_runaway` first, and an operator is told what is stopping the definition being evaluated at all rather than what it did last time it was.

A `definition_source_moved` fault's description MUST identify the reference, the digest the app runs, and the digest the reference now selects.
A re-check that fails MUST neither file nor clear it.

A `definition_unsupported` fault MUST identify the requirement and the running version.
The runtime MUST evaluate and maintain the app's definition as usual while the fault is active.

## Ingress and service faults

The runtime MUST file and clear the faults below against the app owning the ingress or service, or against `_system` for a site ingress or site service, except where this section names other apps.

| kind | subject | filed when | clears when | shape |
| --- | --- | --- | --- | --- |
| `ingress_conflict` | the app ingress or the site ingress | an app ingress and a site ingress attachment make [conflicting claims](proxy.md#shared-ports) on a port, or a site ingress attachment is left out because another site ingress's attachment makes a conflicting claim, as [SITE](site-resources.md#ingress-conflicts) specifies, or an app ingress is left out because another app's ingress makes [a conflicting claim](../language/ingress.md#claims-across-apps), or an ingress claims the [port reserved for the mesh](../mesh/connections.md#port-reservation) | the claims no longer conflict | condition |
| `proxy_apply_failed` | the app ingress or the site ingress | applying a proxy configuration that includes the ingress fails | a later proxy configuration is applied | condition |
| `dtls_session_refused` | the app ingress | the proxy has refused a session of the DTLS-terminating ingress for want of a flow to its Service, as [PRX](proxy.md#dtls-terminating-ingresses) specifies, within the last five minutes | no session of the ingress has been refused for five minutes, or the ingress is [stopped](../language/ingress.md#stopped-ingresses) or no longer exists | condition |
| `site_ingress_target_missing` | the site ingress attachment | a site ingress attachment forwards to an app service that does not exist, or that no pod of its app binds | the attachment's target exists, or the attachment is removed | condition |
| `service_degraded` | the service | the service's routing pool has [fallen back](lifecycle.md#routing-pool) to backends that are running but unhealthy | a backend in the pool is healthy, or the service is unscheduled | condition |
| `site_service_endpoint_unresolvable` | the site service | an endpoint of the site service is [unresolvable](site-resources.md#endpoint-addressing) | no endpoint of the site service is unresolvable | condition |
| `site_service_endpoint_unroutable` | the site service | an endpoint of the site service is [unroutable](site-resources.md#endpoint-addressing) | no endpoint of the site service is unroutable | condition |
| `site_service_endpoint_refused` | the site service | a peer [refuses a link](../mesh/services.md#links) of the site service because it exposes no such service to the host | no link of the site service is refused | condition |
| `canopy_dns_failed` | the hostname | Canopy has given only errors other than refusals, failures to make contact aside, to the host's requests about the hostname for a day, as [CDNS](canopy-dns.md#failure-fault) specifies | Canopy accepts or refuses a request about the hostname, a [deregistration](canopy.md#deregistration), or the runtime has no request left to make about the hostname | condition |

An `ingress_conflict` fault MUST identify the other party, the port and transport, and each claim's hostname where it has one.
A `proxy_apply_failed` fault MUST carry the most recent apply error.
A withheld apply, as [RCN](reconciliation.md#applying-absolute-state) specifies, MUST neither file nor clear `proxy_apply_failed`.
The runtime MUST file `canopy_dns_failed` against each app that makes the hostname a [candidate](canopy-dns.md#candidate), and against `_system` while no app does, and MUST clear it from an app, or from `_system`, once that no longer holds.
A site service fault MUST name the failing endpoints, and an unroutable one MUST state whether each needs NAT64, IPv6 egress or a trusted [mesh node](../overview.md#mesh-node).
A `site_service_endpoint_refused` fault MUST name each peer with its [description](../mesh/addresses.md#descriptions) and the port, and MUST say that the peer either does not expose the service or does not let this host use it.

## Certificate faults

| kind | app | subject | filed when | clears when | shape |
| --- | --- | --- | --- | --- | --- |
| `cert_acquisition_failed` | the ingress's app | the ingress instance | for any hostname of the ingress, no usable certificate has been observed [served](tls/certificates.md#served-certificate) 180 seconds after the hostname began to need one, while no acquisition is in progress for it | a usable certificate is observed served for every hostname of the ingress | condition |
| `cert_issue_failed` | `_system` | the hostname | issuing a certificate for the hostname through ACME with DNS validation or through Tailscale fails, or ACME issuance needs a contact email and none is set | a certificate for the hostname is issued, or no ingress needs one for it | event |
| `cert_expiring_soon` | the ingress's app | the ingress | a certificate the runtime cannot renew itself, [as TLS specifies](tls/certificates.md#expiring-certificates), expires within 14 days | the certificate selected for the hostname is no longer one the runtime cannot renew and expiring within 14 days, or the ingress no longer exists | condition |
| `canopy_certificate_failed` | the ingress's app | the ingress | the ingress's certificate cannot be obtained or replaced through Canopy, [as TCAN specifies](tls/canopy.md#faults) | none of the [conditions TCAN names](tls/canopy.md#faults) holds, or the ingress no longer exists | condition |

A `cert_acquisition_failed` fault MUST identify each failing hostname and its most recent acquisition error.
A `cert_issue_failed` fault MUST carry the failure.
If the runtime cannot read whether a usable certificate is served for a hostname, it MUST treat that hostname as neither failing nor served when it files or clears `cert_acquisition_failed`.

## Host faults

The runtime MUST file and clear the faults below against `_system`, with an empty subject except where this section names one.

| kind | filed when | clears when | shape |
| --- | --- | --- | --- |
| `container_runtime_unavailable` | the runtime is running without a working container runtime or process supervisor | a [probe](infrastructure.md#unavailable-backends) finds both reachable | condition |
| `user_namespaces_unavailable` | a [user namespace facility](actuation.md#user-namespace-facilities) is found missing | a determination finds neither facility missing | condition |
| `user_namespaces_undetermined` | neither user namespace facility is found missing, and either cannot be established | a determination establishes both | condition |
| `confinement_policy_missing` | the host enforces a mandatory access control policy and the runtime's own [confinement policy](actuation.md#container-confinement) is not confining containers | a determination finds the policy confining containers, or the host enforcing none | condition |
| `confinement_policy_undetermined` | whether the host enforces such a policy, or whether the runtime's own is loaded, cannot be established | a determination establishes both | condition |
| `id_ranges_unpublished` | the runtime cannot publish an [ID range](actuation.md#id-range) it holds, or cannot remove the publication of one it has released | every range it holds is published, and no publication it made remains for a released range | condition |
| `app_priorities_unreadable` | the runtime cannot read the stored [app priorities](priority.md#unreadable-priorities), or any one app's stored priority | the runtime next reads every stored priority | condition |
| `scaling_decisions_unreadable` | the runtime cannot read the stored operator scaling decisions | the runtime next reads them | condition |
| `slice_sync_failed` | applying the [resource-control groups](priority.md#resource-control-groups) has failed 5 consecutive times | the groups are next applied | condition |
| `nat64_setup_failed` | setting up the NAT64 translator fails, or an iteration finds a translator the runtime had set up no longer [set up](nat64.md#set-up-translator) while NAT64 is active and an app is installed | an iteration finds the translator set up, or the translator is torn down because no app is installed or NAT64 is not active | condition |
| `nat64_detection_failed` | [detecting](nat64.md#detection) existing NAT64 is undetermined | detection succeeds | condition |
| `nat64_state_undetermined` | whether the NAT64 translator is [set up](nat64.md#set-up-translator) cannot be established | an iteration establishes it | condition |
| `nat64_teardown_failed` | tearing down the NAT64 translator fails | a teardown succeeds, or the translator is next set up | condition |
| `metrics_unrecorded` | the runtime cannot store a sampling run's samples, roll them up or remove expired points | a later sampling run's samples are stored and its roll-ups and removals succeed | condition |
| `ipv6_egress_undetermined` | whether the host has [IPv6 egress](nat64.md#ipv6-egress) cannot be determined | the determination succeeds | condition |
| `ipv4_egress_undetermined` | whether the host has [IPv4 egress](../language/constants.md#host-constants) cannot be determined | the determination succeeds | condition |
| `timezone_undetermined` | the host's [local time zone](../language/constants.md#host-constants) cannot be determined | the determination succeeds | condition |
| `host_constant_undetermined` | the value of `AVAILABLE_THREADS`, `AVAILABLE_MEMORY`, `HAS_SNAPSHOTS` or `NODE_NAME` cannot be [determined](../language/constants.md#determining-host-constants); the description names each such constant | every one of them is determined | condition |
| `site_ingresses_unreadable` | the runtime cannot read the [site ingresses or their attachments](site-resources.md#unreadable-site-ingresses) | the runtime next reads them | condition |
| `site_services_unreadable` | the runtime cannot read the [site services or the external service mappings](site-resources.md#unreadable-site-services) | the runtime next reads them | condition |
| `schedules_unreadable` | the runtime cannot read the [schedule records](scheduled-actions.md#schedule-records) at all | the runtime next reads them | condition |
| `operation_state_unreadable` | the runtime cannot read the [persisted operation, its cancel, or the persisted queue](operations.md#unreadable-operation-state) | the read succeeds | condition |
| `dynamic_resources_unreadable` | the runtime cannot read the records of the [dynamic resources](suspension.md#abandoned-replay) that previous runs left to tear down | the runtime next reads them | condition |
| `resolver_failed` | starting the resolver fails or does not finish in time | an iteration finds the resolver running, or the resolver is stopped because no app is installed | condition |
| `caddy_failed` | bringing up the proxy fails or does not finish in time, or a [proxy upgrade](proxy.md#proxy-upgrades) is rejected | for a failed bring-up, an iteration finds the proxy healthy; for a rejected upgrade, an upgrade succeeds; in either case, the proxy is stopped because no app is installed | condition |
| `routes_failed` | applying the host's routes fails | the routes are next applied | condition |
| `packet_filter_failed` | applying the host's packet-filtering rules fails | the rules are next applied | condition |
| `metadata_endpoint_failed` | the runtime cannot serve the [metadata endpoint](infrastructure.md#metadata-endpoint-addressing) | the runtime next serves it | condition |
| `runtime_endpoint_unreachable` | three consecutive [checks](infrastructure.md#runtime-endpoint-checks) of a [runtime endpoint](infrastructure.md#runtime-endpoint) fail; the subject is the endpoint | a check of the endpoint succeeds, or the endpoint is no longer in use | condition |
| `proxy_failed` | applying the proxy configuration fails | a proxy configuration is next applied | condition |
| `tailscale_unreachable` | the Tailscale discovery provider has failed 5 consecutive polls | a poll succeeds | condition |
| `postgres_catalog_fetch_failed` | 5 consecutive fetches of the published [image catalog](postgres/clusters.md#host-catalog) fail | a fetch succeeds | condition |
| `reconciler_panic` | an iteration of the reconciliation loop panics | an operator clears it | event |

The runtime MUST file `app_priorities_unreadable` and `scaling_decisions_unreadable` on the first failed read.

> [!NOTE]
> The runtime holds back the affected apps while either fault is active, as [unreadable priorities](priority.md#unreadable-priorities) and [unreadable scale](autonomous.md#unreadable-scale) specify.

A withheld apply MUST neither file nor clear `routes_failed`, `packet_filter_failed` or `proxy_failed`.

When installing the rules that keep pod networks apart and limit who reaches the runtime endpoints, as [pod network sources](infrastructure.md#pod-network-sources), the [forwarding policy](infrastructure.md#forwarding-policy), [mesh addresses](infrastructure.md#mesh-addresses), [pod traffic to the host](infrastructure.md#pod-traffic-to-the-host) and [access to runtime endpoints](infrastructure.md#access-to-runtime-endpoints) set out, fails, the runtime MUST file `packet_filter_failed` with the subject `isolation`, and MUST clear it once those rules are installed.
Such a fault MUST state that no workloads or shell sessions will start until the rules are installed.
When following changes to the host's IPv4 addresses into the redirection of [pod traffic to the host](infrastructure.md#pod-traffic-to-the-host) fails, the runtime MUST file `packet_filter_failed` with the subject `host_addresses`, and MUST clear it once it follows them again.
When writing the translations of [shell sessions' mounts](infrastructure.md#mount-endpoint-addressing) fails other than while a session starts, the runtime MUST file `packet_filter_failed` with the subject `sessions`, and MUST clear it once the translations it holds are those the live sessions need.
A `metadata_endpoint_failed` fault MUST name the failure, and MUST state that no workloads or shell sessions will start until the endpoint is served.
A `container_runtime_unavailable` fault MUST name the unavailable backend and state that no workloads will be actuated until it is reachable.
A `user_namespaces_unavailable` fault MUST name each missing facility, and a `user_namespaces_undetermined` fault each facility that could not be established and why.
Either MUST state that no workloads, shell sessions, proxy or resolver will start until both facilities are established present.
A `confinement_policy_missing` fault MUST name the policy, and MUST say whether it is not loaded or loaded in a mode that denies containers nothing.
A `confinement_policy_undetermined` fault MUST say what could not be established and why.
Either MUST state what confines containers meanwhile: the container runtime's default policy, under which programs whose processes signal each other can hang, or the runtime's own policy denying them nothing.
An `id_ranges_unpublished` fault MUST name each range concerned and the container it belongs or belonged to.
A `resolver_failed` or `caddy_failed` fault MUST name the failure.
The subject of a `runtime_endpoint_unreachable` fault MUST be `certificates` for the certificate endpoint, `dns` for the DNS relay, `metadata` for the metadata endpoint, and `mesh` for the [mesh link endpoint](infrastructure.md#mesh-link-endpoint).
The fault MUST name the endpoint, the containers that cannot reach it, the host network interface their connections arrive on, and the address, port and protocol that failed.
It MUST say what stops working while the endpoint is unreachable, and whether the runtime, or for the mesh link endpoint the mesh process, is listening at the endpoint.
Where it is listening, the fault MUST name the host's firewall as a likely cause.

## Mesh faults

The runtime MUST file and clear the faults below against `_system`.

| kind | subject | filed when | clears when | shape |
| --- | --- | --- | --- | --- |
| `mesh_unavailable` | none | the runtime cannot start or reach the [mesh process](../mesh/overview.md#mesh-process-lifetime) | the runtime next reaches it | condition |
| `mesh_identity_unreadable` | the name of the file | the mesh process cannot read or unseal an [identity key](../mesh/identity.md#identity-keys), or the membership statements or stealth secrets it keeps beside one | the file is read, or an operator discards the identity | condition |
| `mesh_state_unusable` | none | the mesh state is intact but the mesh process [cannot bring it up to date](../mesh/process.md#mesh-state-migrations) | the mesh process brings it up to date, or no longer finds it | condition |
| `mesh_identity_shared` | the node ID of the host's identity | another machine [shares the identity](../mesh/identity.md#shared-identities) | the host gives the identity up, or no other machine has used it for 24 hours | condition |
| `mesh_removal_pending` | the node ID of the host node to be removed | another host's [removal of a host node](../mesh/trust.md#removing-a-host-node) awaits confirmation by an operator of this host | an operator confirms or dismisses it, or the host stops trusting that node or the signer of its removal | condition |
| `mesh_removed` | the node ID of the host's identity | a host that this one trusts has [removed](../mesh/trust.md#removing-a-host-node) the identity | the host gives the identity up, or stops trusting every host that removed it | condition |
| `mesh_environments_mixed` | none | the host trusts [Canopy nodes](../mesh/joining.md#canopy-nodes) of more than one environment, or its mesh is of another environment than the one Canopy [gives it a ticket for](../mesh/joining.md#bringing-hosts-together) | neither holds, or the host is no longer enrolled and trusts Canopy nodes of one environment at most | condition |
| `mesh_connection_excluded` | the node ID of the peer | the host has an [excluded connection](../mesh/process.md#excluded-connection) with the peer | it has none with the peer, as when the connection closes or moves to another path, or an operator gives the peer the address it runs to | condition |
| `mesh_port_blocked` | the node ID of the peer | the peer's address, or for a [Canopy node](../mesh/joining.md#canopy-nodes) Canopy's API address, can be reached and the peer's [mesh port](../mesh/connections.md#blocked-port) cannot | the peer answers at the mesh port, that address cannot be reached either, the host neither trusts it as a host node nor holds a ticket from it, it is [dormant](../mesh/trust.md#dormant-node) and not a Canopy node, or it is a Canopy node and the host is no longer enrolled | condition |
| `mesh_service_target_missing` | the exposed service's name | an [exposed service](../mesh/services.md#exposed-services)'s target is missing | it no longer is, or the host stops exposing the service | condition |
| `mesh_services_unreadable` | none | the runtime cannot read the [exposed services](../mesh/process.md#direction) | the runtime next reads them | condition |
| `mesh_connection_log_failed` | none | the mesh process cannot read or write the [connection log](../mesh/process.md#connection-log-storage) | it next does | condition |

A `mesh_service_target_missing` fault MUST name the service's target and target port.
In an iteration that cannot read an exposed service's target, whether a site service or an app's definition, the runtime MUST NOT file or clear a `mesh_service_target_missing` fault for it.
A `mesh_connection_log_failed` fault MUST name the file and the cause, and MUST say that connections go on without being recorded.
A `mesh_state_unusable` fault MUST name each migration concerned and the version running.
Where the mesh process does not carry a migration, the fault MUST name the version that applied it, and MUST say to install that version or a later one.
Where a migration failed, the fault MUST give the cause, and MUST say that the version last in use before the running one can still use the state.
A `mesh_identity_shared` fault MUST tell the operator to give one of the machines a new identity.
A `mesh_removal_pending` fault MUST name the node to be removed, what confirming does, and the node that signed the removal.
A `mesh_removed` fault MUST name the signer of the removal, and say that the host can return only as a new node.
A `mesh_environments_mixed` fault MUST name the environments' Canopy nodes that the host knows of, and MUST say either to move the host in Canopy or to have it [leave](../mesh/joining.md#leaving) its mesh.
A `mesh_port_blocked` fault MUST name the peer, the address, and the port and protocol a firewall has to allow.
A `mesh_connection_excluded` fault MUST name the peer and the address the connection runs to.
A `mesh_connection_excluded` fault MUST say that the mesh port may be blocked on the route meant for the mesh.
A `mesh_connection_excluded` fault MUST say that giving the peer that address is how an operator has the mesh use that route.
Each fault about a peer MUST give its [description](../mesh/addresses.md#descriptions) as well as its mesh name.

## Reporting faults

The runtime MUST file and clear the faults below against `seedling`, with an empty subject except where this section names one.

| kind | filed when | clears when | shape |
| --- | --- | --- | --- |
| `canopy_report_failed` | a [report](canopy-reporting.md#report-failure-fault) to Canopy fails other than for want of contact | a later report of the same kind succeeds, no report of that kind is due any longer, or a [deregistration](canopy.md#deregistration) | condition |
| `check_reports_unreadable` | the runtime cannot read the [reported checks](canopy-reporting.md#reported-checks) while putting together a report | the runtime next reads them, or a [deregistration](canopy.md#deregistration) | condition |
| `canopy_unreachable` | the host is enrolled and Canopy has not been contacted for the period [unreachable](canopy.md#unreachable-fault) specifies | the runtime makes contact with Canopy, or a [deregistration](canopy.md#deregistration) | latched |
| `canopy_registration_unreadable` | the runtime cannot read the [Canopy registration](canopy.md#unreadable-registration) or decrypt its device key | the runtime next reads it, or an enrolment, import or unenrolment replaces or discards it | condition |
| `backup_failed` | a [backup run](backups.md#failure-fault) fails | a run of the same type, or of the same backup source, succeeds, or a [deregistration](canopy.md#deregistration) | condition |
| `log_staging_failed` | the runtime cannot read the system journal or write the staging directory of [journal log files](backups.md#journal-log-files) | a later attempt to stage succeeds, finding entries or not | condition |
| `logs_culled` | log entries are lost before a backup holds them: disk pressure [removes staged entries](backups.md#staging-retention) no successful run's snapshot holds, or the journal [no longer holds](backups.md#journal-log-files) entries not yet staged, or the mesh process discards entries of the [connection log](backups.md#connection-log-files) for want of space | an operator clears it | event |
| `audit_lag` | the runtime [drops audit log entries](audit-log.md#write-failures) because it fell behind in writing them | an operator clears it | event |
| `audit_log_unavailable` | the runtime cannot open the [audit log](audit-log.md#write-failures), or cannot write an entry to it | the runtime next writes an entry | condition |
| `event_history_unavailable` | the runtime cannot record an event in the [event history](history.md#published-events) | the runtime next records an event | condition |

The runtime MUST file `canopy_report_failed` with the subject `seedling` for the Seedling report, `host` for the host report, and `source/` followed by the source for a [source report](canopy-reporting.md#source-reports).
A `canopy_report_failed` fault MUST carry the latest failure.
A `check_reports_unreadable` fault MUST carry the failure.
A `canopy_registration_unreadable` fault MUST carry the failure.
The runtime MUST file `backup_failed` with the backup type as its subject, or for a [Postgres cluster](postgres/clusters.md#backups)'s backup source with the source's instance, and the fault MUST carry the latest failure of that type or source.
A `canopy_unreachable` fault MUST say what [unreachable](canopy.md#unreachable-fault) requires.
An `audit_lag` fault MUST state how many events were dropped.
A `log_staging_failed` fault MUST carry the latest failure.
A `logs_culled` fault MUST state, for each loss while it was active, which log it was from, and the timestamps of the oldest and newest entries removed, or of the entries either side of a gap in the journal.
An `audit_log_unavailable` fault MUST state how many events went unwritten while it was active.
An `event_history_unavailable` fault MUST state how many events went unrecorded while it was active.
