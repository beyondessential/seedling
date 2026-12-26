# Seedling Runtime Overview

Seedling is a runtime for single-node application orchestration.
A BSL script declares an application's resources (containers, services, ingress, volumes) and defines imperative action closures that control how those resources are brought up, upgraded, and managed.
The runtime takes that declaration, observes the real world, and continuously reconciles the two.

## Core Loop

The runtime operates as a reconciliation loop, conceptually similar to a Kubernetes operator but scoped to a single Linux host.
The loop runs continuously:

1. **Observe**: gather the current state of the world (containers, networks, ingress, volumes, sockets).
2. **Record**: append observations to the world observation history.
3. **Derive**: compute the lifecycle state of each resource from the observation history.
4. **Advance**: if a lifecycle operation is in progress and waiting on a barrier, check whether the derived states satisfy it. If so, resume the action closure, which may mutate the desired state further.
5. **Diff**: compare the desired state against the derived state. Produce a set of intended operations.
6. **Evaluate**: for each intended operation, consult the autonomous operations log. Has this been attempted before? How many times recently? Should the runtime back off, or declare a fault?
7. **Act**: execute the operations that pass evaluation.
8. **Record**: append what was done (and why) to the autonomous operations log.

Steps 1–3 update the runtime's model of the world.
Step 4 advances scripted orchestration.
Steps 5–8 change the world.

## Four Histories

The runtime maintains four distinct categories of persistent records:

### World Observation History

A timeline of observations per resource instance.
Each entry is a timestamped, structured record of something the runtime saw: a container's status, an exit event, a health check result, an ingress responding or not.
These are facts, not decisions.

State derivation uses this history to determine lifecycle states.
Without history, you cannot distinguish "not started yet" from "just exited."
Without timestamps, you cannot implement stabilisation windows (e.g. health checks must pass for N seconds before declaring Ready).

### Autonomous Operations Log

A record of operations the reconciler performed on its own initiative, without any action closure directing it.
Each entry records what was done, when, and the provenance: the observation(s) that triggered it, the rule that applied, and the resource(s) affected.

Examples:
- A container exited and `OnTerminate=Recreate`, so a replacement was started.
- Scale requires 2 replicas but only 1 was observed running, so another was started.
- Caddy became unreachable, so its entire configuration was rebuilt.
- A crash-looping container reached the start limit, so the runtime stopped auto-recovering it.

This log enables:
- **Auditability**: operators can review what the runtime did autonomously.
- **Rate limiting and backoff**: the runtime can detect repeated failures and avoid tight restart loops.
- **Fault detection**: persistent convergence failures are derived from this log, and result in faults filed for external intervention.

### Restart History

A record of every container restart, one row per attempt: which instance, when, the exit status of the run that ended where the platform reports one, and the cause — recovery from an unexpected exit, or a restart the runtime performed deliberately.

The cause records why, not who. On Linux systemd actions recovery restarts and seedling actions deliberate ones, so the two coincide; on a platform with no service supervisor seedling actions both, and a field naming the actor would classify every restart there identically.

Restarts cannot be counted by watching container state. A container that goes down and comes back between two observation ticks looks running at both ends. On Linux the runtime instead reads systemd's own restart counter and records the difference, so what is recorded does not depend on how often the runtime looks.

This log enables:
- **Crash-loop detection**: a `crash_loop` fault is filed once an instance's recovery restarts within the configured window reach the configured threshold. That threshold and window are operator-settable, because the judgement of what counts as flapping is an operational one. The fault clears only once the instance has stayed running, with no recovery restart, for the whole window, or when an operator clears it: a supervisor brings a crashing instance up between its crashes, so being up is not recovery. While the fault is active no automatic restart happens: the reconciler does not start the instance, and a unit the supervisor is about to restart is stopped.
- **Seeing sub-threshold flapping**: a container that crashes twice a day forever never exhausts systemd's own start limit, so before this history existed it was silent — no fault, no record, nothing to query.
- **Diagnosis**: the per-attempt exit statuses say whether a workload is being OOM-killed, exiting on a config error, or dying on a signal.

Deliberate restarts — rolling updates, health-check replacements — are recorded but excluded from the rate, so a rollout never reads as a crash burst. Records are bounded per instance rather than globally: a hard crash loop produces rows fastest exactly when they are most wanted.

### Action Execution Log

A record of progress through a lifecycle operation's action closure.
Each entry records which `rt.*` call was made (start, stop, query, signal, write, exec, warm_certs, warm_images), and — for calls that have one — which barrier was reached and whether it has been satisfied. Side-effecting calls without a barrier (`rt.signal`, `rt.write`, `rt.exec`) record their outcome (signal name; write path; exit code) so replay can decide whether to skip and what value to recover.

This log enables replay: if the runtime restarts mid-operation, it re-executes the closure from the top, and completed calls are idempotent while satisfied barriers return immediately, effectively fast-forwarding to the point where execution was interrupted.

## Desired State

The desired state is not a single static declaration.
It is a function of two inputs:

1. **The AppDef**: the resource graph produced by evaluating the BSL script (services, deployments, jobs, volumes, ingress, their properties and relationships).
2. **The current lifecycle operation's progress**: which resources have been `rt.start()`ed, `rt.stop()`ed, or `rt.reconcile()`d so far by the action closure.

When no lifecycle operation is active, the desired state is the full AppDef as declared by the script, and the reconciler maintains it autonomously (restarting crashed containers, maintaining scale, etc.).

When a lifecycle operation is in progress, the action closure progressively builds up the desired state through `rt.*` calls.
The reconciler only manages resources that the operation has handed over so far.

## Lifecycle Operations

A lifecycle operation is the top-level unit of scripted orchestration.
There is at most one in progress across all applications on a node at any time.

A single node can host multiple applications, each with its own BSL script and AppDef.
The single-operation constraint applies globally:

- **Intra-app**: if an operation is requested for an app that already has one in progress, the request is **rejected**. This is semantically meaningless (you can't upgrade while already upgrading).
- **Inter-app**: if an operation is requested for a different app while another app's operation is in progress, the request is **queued**. There can be at most one queued operation per app; a second queue attempt for the same app is rejected. Queued operations start in request order once the current operation completes.

This constraint may be relaxed in the future to allow concurrent operations on different applications.

Lifecycle operations are initiated by external events:

| Event | Operation | Trigger |
|---|---|---|
| Restart with interrupted operation | Replay of the interrupted operation | `replay` |
| A gate is due to run | The gate's run | `gate` |
| Operator request | Named action, or the named gate's run | `operator` |
| A schedule falls due | The scheduled action | `schedule` |

Installing an app, starting the daemon, and changing a parameter or the definition initiate no operation of their own.
A change writes a generation, and the reconciler converges on it.
A change that moves the key of a gate leaves the gate unsatisfied, and the runtime runs it as a `gate` operation once its targets are ready and its retry is due.
A change is refused only while another change to the same app is being applied.

See the scheduling rules above for how concurrent requests are handled.

Each dynamic resource is recorded before `rt.start` places it in the desired state, and `rt.start` throws, starting nothing, when the record cannot be written: the record is what finds the resource again after a restart.
When an operation ends, the runtime tears down the dynamic resources its closure created before the app's operation slot is freed.
It waits for each to be torn down for as long as that takes, looking again at a back-off that ramps from two seconds to five minutes.
While they are not all gone a minute after the cleanup began, or while their records cannot be read, the app holds an `operation_cleanup_stalled` fault whose subject is the operation, cleared once every one of them is torn down.
A dynamic resource record is forgotten only once its resource is gone; one that cannot be read keeps the cleanup waiting rather than reading as nothing to clean up.
At startup the runtime tears down the dynamic resources previous runs recorded, other than those of an operation it replays, from their records alone.
Any it cannot tear down, or whose records it cannot read, it goes on tearing down in the background at a back-off doubling from two seconds to five minutes, holding the same fault for their operations once a minute has passed.
While it cannot read those records it holds the host fault `dynamic_resources_unreadable`, cleared on its next read of them.

### Action Composition

An action closure may invoke another action by getting an `Action` handle — either the return of `app.on_action(...)` or a fresh lookup via `app.action(name)` in dynamic context — and calling `Action.invoke(params?)` on it. Validation runs against the called action's declared schema before the closure executes, with the same rules an operator-driven invocation gets: required-field enforcement, default application, reserved-key rejection, and `kind: "volume"` resolution.

This is not concurrent execution. The called closure shares the caller's `rt`, operation id, and action log; barriers raised inside it suspend and resume the overall operation. The runtime emits a `SubActionInvoked` action-log entry capturing the called action's name and the validated params, so `apps history` exposes the nested chain without spawning a separate top-level operation.

Cycle detection prevents an action from invoking itself directly or transitively. The runtime tracks the chain of currently-executing actions; an invocation whose action name is already on the chain is rejected before the closure runs, and the thrown error names the offending chain.

The `obj.call(...)` syntax is reserved by the scripting engine for function-pointer dispatch, so the surface is named `Action.invoke(...)` rather than `Action.call(...)`.

### Shells

Shell actions are not lifecycle operations.
They are interactive sessions that can run concurrently with a lifecycle operation and with each other.
A shell's closure calls `shell.attach(job)`, which starts the job and blocks until the attachment ends, then returns a `ShellExit`.
The closure then runs on, and the session ends when it returns.
A shell creates temporary (dynamic) resources, and its `rt.start` starts them: the reconciler holds each open session's dynamic resources in the app's desired state beside those of any operation, each session in a slot of its own.
In a shell, `rt.start` leaves the app's declared resources to whatever else drives them, and `rt.stop` throws if its selection holds one.
Each dynamic resource is recorded against the session, whose id stands where an operation's does, before it is started.
When the session ends, its dynamic resources are torn down by the same cleanup an ended operation's are, holding `operation_cleanup_stalled` with the session id as its subject while they are slow to go.
The session's exit is not held up for that teardown, and a session left by a previous run is torn down at startup like an abandoned operation.

## Action Closure Suspension and Replay

When an action closure calls a barrier method (`.scheduled()`, `.running()`, `.ready()`, `.terminated()`), execution appears to block from the script's perspective.
What actually happens:

1. The closure runs until it hits a barrier.
2. The runtime records the barrier condition (which resources must reach which state) and the accumulated desired-state mutations to the action execution log.
3. The closure is suspended.
4. The reconciler continues its loop, working to converge the world toward the desired state.
5. When the world observation history shows the barrier condition is met, the runtime resumes the closure.
6. Repeat until the closure completes.

### Replay Across Restarts

If the runtime process restarts (cleanly or due to a crash, including full node power loss), and a lifecycle operation was in progress:

1. The BSL script is re-evaluated to reconstruct the AppDef.
2. The action execution log is read from persistent storage.
3. The action closure is re-executed from the top.
4. `rt.*` calls that are already recorded in the log are not re-issued: state-changing calls (`rt.start`, `rt.stop`, `rt.reconcile`) update the desired state without duplicating work, side-effecting calls (`rt.signal`, `rt.write`, `rt.exec`) are skipped, and `rt.exec` recovers its exit code from the log entry so script branches that depend on it remain deterministic.
5. Barrier calls whose conditions are already satisfied (according to the current world observation history) return immediately.
6. Execution fast-forwards to the first unsatisfied barrier, where it suspends normally.

This works because BSL closures' side effects are confined to `rt.*` calls — every filesystem write or in-container command runs through `rt.write` or `rt.exec`, both of which the action log captures for replay. Closures otherwise have no out-of-band side effects: no direct filesystem access, no network calls, no randomness.
Re-execution is deterministic given the same AppDef and parameters.

## Metrics

Every minute the runtime samples the host (processor, memory, swap, load, filesystems, disks and network interfaces), each app's Deployments and Jobs (processor, memory, storage I/O and pod network traffic), the volumes whose use the filesystem already accounts for, the proxy's and resolver's traffic, and a few figures about Seedling itself.
Metric names and kinds follow bestool's, so they match those a bestool host sends to Canopy.

Samples go in `metrics.db`, a database of its own beside `seedling.db`, so sampling writes never contend with the runtime's.
A counter is recorded as a rate per second from the start: the sampler keeps each counter's previous total in memory, so the first tick after a start, and the tick after a reset or a failed read, has no point.
Gauges and counters are kept at one minute for a day, then rolled up to five minutes for nine days, one hour for 45 days and one day for 450 days, each point holding the minimum, maximum and average of what it covers.
An app's points outlive the app for as long as points of their age are kept.

The sources:

- The host's figures come through the platform (`/proc`, `/sys` and `statvfs` on Linux).
- An app's containers are read from their units' control groups, and their network traffic from the host side of each instance's pod network link, with receive and send swapped.
  Instances are found through recorded identity, never by the shape of a unit's name.
- A volume's use is read from the BTRFS quota group of its subvolume, where full or simple quotas are already on.
  The runtime never turns quotas on and never walks a volume's files.
- The proxy's and ingresses' figures are Caddy's own metrics, with `per_host` set, read from its admin socket.
  A hostname is matched to an app through the ingress hostnames the runtime holds, and a hostname of a site ingress has an empty `app`.
- The resolver's figures are CoreDNS's `prometheus` plugin, read over the resolver bridge.
- Percentiles come from the change in a histogram's buckets between two ticks.

Each source is read under its own time limit inside a 50 second bound on the run, and a source that fails or times out leaves no sample for that tick.
A run that cannot store, roll up or expire its points files a `metrics_unrecorded` fault, which clears when a later run succeeds.
The store is opened on the first run that can, so a store that cannot be opened does not stop the daemon.

`seedling-ctl metrics list` and `seedling-ctl metrics query` read the store over the operator interface, and the console graphs it on the host and app pages.

## Postgres Clusters

A Postgres cluster runs as a registered app under its key, `_postgres/<name>`, whose definition is built into the runtime, so the reconciler, crash-loop detection, restart records, faults, priority and metrics treat it as they treat an app.
The row in `postgres_clusters` is what records that an app is a cluster; the registry carries that as the entry's kind, and every listing an operator sees leaves clusters out.
Where a runtime name is built from an app's name (units, pod networks, slices, volume directories), the key's `/` becomes `.`, which no app name holds.
The cluster's data and socket directory reach its container as external volumes the runtime binds from the cluster's record.
Its deployment is replaced rather than rolled, so two servers never run on one data directory, and each start gives the data to the user the cluster's base image runs PostgreSQL as where it is another's, which a change of base image can bring about.

A cluster reads its settings from a configuration file the runtime writes into a directory of its own under `/run/seedling/postgres-conf`, mounted read-only, while the settings the runtime manages are fixed on the server's command line, where no file can change them.
Each reconcile pass works out every cluster's tuning together, since each cluster's part rests on the others, rewrites a file that changed and reloads that cluster, and passes each cluster's memory reservation to its app slice as `MemoryLow` and `MemoryHigh`.
The reclaim threshold never drops below the shared buffers a running cluster holds, and where those cannot be read the last threshold stands.

An app's database is never dropped when the app stops using it, but held: renamed aside on its cluster with its roles unable to log in.
The hold, the restore and the drop of one are each recorded before the cluster is touched, in `postgres_held_databases`, and the reconciler finishes any it finds unfinished ahead of its readiness pass.
Every change to a cluster takes that cluster's lock; the reconciler only tries it, since a cluster's deletion holds it while waiting for the reconciler to stop the cluster.

The host catalog of Postgres images is the published CloudNativePG catalog, fetched daily by a loop of its own and stored whole on each success, with the operator's entries stored apart and laid over it when it is read.
Unlike for an app, the runtime pulls nothing for a cluster from a registry off the allowlist: the actuator checks before each pull for a cluster's key.

## Fault Handling

When the reconciler determines that convergence is impossible or that a persistent failure pattern exists, it files a fault.
Faults are not handled by BSL scripts.
They are surfaced to human or agentic operators through the operator interface (defined in a separate spec).

Examples of faults:
- A barrier deadline expires: the action closure expected a resource to reach a state within N seconds, and it didn't.
- Crash-looping: an instance's recorded restart rate reached its threshold, or the supervisor gave up restarting it.
- Permanent divergence: a resource cannot be created (e.g. image doesn't exist, port is occupied by an external process).

## Backups

While the host is enrolled in Canopy, the runtime backs up its own state to the repository Canopy gives the host's group, with two backup types of its own.
`seedling-config` holds what an operator asked of the host: each app's definition and where it came from, its parameter values, secret ones included, its seed, its priority, scale, stopped resources, schedules and image pins, and the host's templates, site volumes, services and ingresses, TLS settings, operator-supplied certificates, allowed registries and keys.
`seedling-logs` holds the audit log's directory and the journal logs of the apps, the infrastructure, the daemon and the web interface.
The journal logs are staged on the host as they are written, whether or not it is enrolled; each snapshot carries what was staged since the last successful one, which is then removed from the host, and staging is bounded by age and by disk pressure meanwhile.
Neither holds what the runtime has running or has observed, or the Canopy registration: a rebuilt host works those out again from its configuration and is enrolled afresh.

A run starts when Canopy lists its type to back up now, when an operator asks, and, for the configuration, five minutes after the last change to it.
A run that fails holds the type back for a growing pause of up to an hour and files a `backup_failed` fault; a run Canopy has nowhere to put yet is skipped without one.
The host carries out one run at a time, and the others wait their turn.

An app's definition can declare backups of its volumes, which run on the same path.
Canopy knows each by its type and the app's name.
Where the host's storage can snapshot the volumes, the run freezes them in read-only snapshots and uploads those, and otherwise it reads them as they stand while the app runs.
The app keeps running throughout.
A failure is filed against the app rather than the host.

## Resource Identity

Each BSL resource maps to one or more concrete system primitives.
The runtime assigns stable identities to these primitives so they can be tracked across restarts and reconciliation ticks.

Scaled resources (e.g. a Deployment with `scale(2)`) produce multiple instances of the underlying primitives.
Each instance has a stable ordinal or identifier so the runtime can track "replica 0" vs "replica 1" independently.

The exact mapping from BSL resources to system primitives (containers, networks, configuration entries, filesystem paths) is defined in the runtime spec.