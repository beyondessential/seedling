# Skill: Debugging Seedling Runtime Issues

## Overview

This skill covers investigating runtime problems with seedling — apps stuck
in unexpected states, reconciliation not progressing, missing faults, degraded
status, etc.

## Tools Available

### seedling-ctl (CLI)

The control tool talks to the running server over QUIC. Use the pre-built
binary at `target/debug/seedling-ctl`. It is already authenticated for local
development.

Key commands:

| Command | Purpose |
|---|---|
| `seedling-ctl` | List all available commands |
| `seedling-ctl apps list` | List all apps with their current status |
| `seedling-ctl apps show <app>` | Full detail: resources, instances, lifecycle states, faults, params, scale |
| `seedling-ctl apps logs <app>` | Stream container logs |
| `seedling-ctl apps scale <app> <deployment> <n>` | Adjust deployment scale |
| `seedling-ctl status` | Server status: version, uptime, app counts by status, active faults |
| `seedling-ctl host` | Host facts and checks, with when the checks last ran |
| `seedling-ctl faults` | List all active faults |
| `seedling-ctl faults --app <app>` | Faults scoped to one app |
| `seedling-ctl events` | Stream the live event feed (JSON) |
| `seedling-ctl events list` | Past events, most recent first; narrow with `--since 2h`, `--app`, `--type`, `--actor` or `--text` |
| `seedling-ctl events filters` | The apps and actors that past events can be narrowed by |
| `seedling-ctl infra status` | The state, version, image and instances of the proxy, resolver, NAT64, daemon, web interface and mesh process |
| `seedling-ctl infra logs <proxy\|resolver\|daemon\|web\|mesh>` | Stream infrastructure logs, those of the daemon, the web interface and the mesh process included |
| `seedling-ctl mesh status` | This host's place in its mesh, or why the mesh process cannot say |
| `seedling-ctl mesh nodes` | The other nodes, with how each is reached, through which relays, and when it was last heard from. Real servers come first, and a list too long for one answer ends with how many more there are |
| `seedling-ctl mesh relaying` | Whether this host relays for others, its rate and limit, and each pair it is relaying for |
| `seedling-ctl mesh services list` | The services this host exposes, who can use each, and any whose target is missing |
| `seedling-ctl mesh services offered <node>` | What a peer lets this host use, asked of the peer now |
| `seedling-ctl mesh services find` | What every host node lets this host use, asked of them all now, and which could not be asked. Narrow with `--name`, `--tag` or `--protocol`; `--devices` asks devices too |
| `seedling-ctl mesh connections list` | Connections to services over the mesh, refused ones included, with why |

Run any command with `--help` for full usage.

### Server logs

The server writes logs to `seedling.log` in the current working directory
(not journald — it runs outside systemd in development). Grep for the app
name, instance IDs, or keywords like `error`, `fault`, `reconcil`, `tick`,
`desired`, `unschedul`.

### The mesh process

`seedling-mesh` runs beside the daemon in `seedling-mesh.service`, and goes on
while the daemon is down. Its keys and state are in `mesh/` under the data
directory: an identity key named for its node ID, `mesh.db` with its key beside
it, and the socket the daemon directs it through.

| Seen | Look at |
|---|---|
| `mesh_unavailable` | `systemctl status seedling-mesh` and its logs. The daemon keeps trying, and the fault says what it last met |
| `mesh_identity_unreadable` | The file it names. The process runs but is out of its mesh until the file can be read, or an operator discards it |
| `mesh_state_unusable` | The version it names, or the cause of the change that failed. Installing the right version loses nothing. The last resort, which costs the node its identity, is in [deploying.md](../deploying.md#the-mesh) |
| `mesh_port_blocked` | The firewalls between the two hosts, for UDP 6374. A listing with `tcpdump -n udp port 6374` on each host shows which way the packets are lost. If they arrive and nothing answers, look on the other host at whether `seedling-mesh` is running, whether `mesh nodes` there still lists this host or marks it as a version that does not work with its own, and when `mesh status` there says the stealth secret changed |
| A peer that is `unreachable` with no fault | `mesh nodes`, which lists the addresses that are not tried because they lead over Tailscale, or to the host's own containers. `ip route get <address>` on the host shows which way each goes, and `tailscale status --json` lists the host's own tailnet addresses under `Self.TailscaleIPs`. Then whether any address of the peer answers at all. A ticket that has expired and a node that has been removed get no answer either |

#### Which way a node is reached

`seedling-ctl mesh nodes` shows each node as `connected` for a direct connection,
`connected through` the relays in order from this host, `idle` where the last
connection was closed for being out of use, or `unreachable`. A node that was last
met running a version that does not work with this host's reads
`version does not work with this server's` in place of `unreachable`, or after
`idle`, so one of the two has to be upgraded. A node that was let in by a newer
version in a way this host cannot read is listed in line with the others and reads
`let in by a newer version, so this server has to be upgraded first`. This host
neither trusts it nor connects to it until this host is upgraded.

`seedling-ctl mesh relaying` shows whether this host relays, its rate now against
its limit where it has one, and each pair of nodes it is relaying for with the
amount over the last 24 hours. A rate held at the limit means the pairs through it
are slowed by it.

A path that does not open is refused by a node on it, and the node that asked is
told which node and why. The node that asked logs it at debug level as "a path was
refused", with the refusing node in `by`, then tries the next best path, and asks
again for the refused one after 30 seconds or once a route it depends on changes. To
see it, set `SEEDLING_LOG=info,grove=debug` for `seedling-mesh.service` with
`systemctl edit`. The refusals are:

| Refusal | Look at |
|---|---|
| `DoesNotRelay` | `mesh relaying` on that node, whose relaying is off |
| `NextUnreachable` | Whether that node reaches the next one directly, as for a peer that is `unreachable` |
| `NotTrusted` | `mesh nodes` on that node, for the next node or either end. A node just admitted is trusted once the admission reaches it |
| `HopTooSmall` | A link between that node and a neighbour on the path, on either side of it, carries less than 1,247 bytes of UDP payload (an MTU of 1,275 over IPv4 or 1,295 over IPv6, as through some VPNs), or had not shown within four seconds of the hop opening that it can |
| `TooManyPaths` | That node is relaying for as many paths as it can |

#### A link that does not work

A link is an endpoint of a site service that names another node. Traffic goes from the
pod, through mount translation, to the device `sdl-mesh`, where the mesh process answers
it. The client's connection completes only once the far end has accepted, so a client
that is refused was refused by something in the way, and one that times out was dropped.
On the host that has the link:

1. `seedling-ctl faults --app _system`. `site_service_endpoint_refused` means that the
   peer does not expose the service, or not to this host.
   `runtime_endpoint_unreachable` for `mesh` means that containers do not reach the
   device, and that the host's firewall drops forwarded traffic if the daemon says that
   the mesh process is listening.
2. `seedling-ctl mesh nodes`, for whether the peer is reached at all, and
   `mesh services offered <node>`, for what it says it lets this host use.
   `mesh services find --name <name>` asks every host node, for a service that has moved to
   another. One that it lists as not asked has said nothing either way, so do not take the
   service to be missing there.
3. `seedling-ctl mesh connections list --direction out`. A refused connection says which
   end it failed at: `node_unreachable`, `not_offered`, `target_refused` or
   `target_unreachable`, `not_understood` where the node that has the service runs too old
   a version for what was asked, or `given_up` where the client stopped waiting first.
   **No entry at all** means that the connection never reached the mesh process.
4. In that case, `ip link show sdl-mesh`, `ip -6 route show fd6d:6573:6800::/64` (which
   should go to it), and `nft list table inet seedling_net` for the translation of the mount.
   `tcpdump -ni sdl-mesh` shows whether the packets arrive.

On the host that exposes the service, `mesh services list` marks a target that is missing,
which also files `mesh_service_target_missing`, and `mesh connections list --direction in`
shows what it refused. A `target_unreachable` for an app's service with its pods ready
points at a firewall that drops traffic from `sdl-mesh` to `sdp-*`.

`connections.db` beside `mesh.db` holds the connection log. One that is damaged files
`mesh_connection_log_failed` and stops nothing else. Move it away and the mesh process
begins another.

Never copy `mesh/` to another machine, or start a restored copy beside the
original: both would have one identity, and each would file `mesh_identity_shared`.

### SQLite database

The persistent state lives at `/opt/seedling/seedling.db` (requires `sudo`
to read). Open it with:

```
sudo sqlite3 -header -column /opt/seedling/seedling.db
```

#### Key tables

| Table | What it stores |
|---|---|
| `registered_apps` | App name, script source, installed/uninstalling flags, current version ID |
| `resource_instances` | Every instance ever created — columns: `id`, `app`, `kind`, `name`, `is_scaled`, `display_name`, `created_at` |
| `world_observations` | Observation log per instance — columns: `instance_id`, `obs_kind`, `payload`, `recorded_at` (epoch ms) |
| `faults` | Active and cleared faults — check `cleared_at IS NULL` for active |
| `scaling_decisions` | Current effective scale per deployment — columns: `app`, `deployment`, `scale`, `updated_at` |
| `params` | App parameter values — columns: `app_name`, `param_name`, `value` |
| `action_log` | Operation/action call history with barrier state |
| `current_operation` | Singleton row for the in-flight operation (empty when idle) |
| `autonomous_operations` | History of autonomous ops (health checks, restarts) |
| `app_versions` | Script version history per app |
| `postgres_held_databases` | Databases set aside on their clusters; a `state` other than `held` is unfinished work, which the reconciler finishes once the cluster accepts connections, holding `postgres_held_database_stalled` against the cluster's key after five failures |

#### Useful queries

Recent observations for an instance:

```
SELECT * FROM world_observations
WHERE instance_id = '<hex_id>'
ORDER BY recorded_at DESC LIMIT 20;
```

All instances for an app:

```
SELECT id, kind, name, is_scaled, display_name
FROM resource_instances WHERE app = '<app_name>'
ORDER BY created_at ASC;
```

Active faults for an app:

```
SELECT * FROM faults
WHERE app = '<app_name>' AND cleared_at IS NULL;
```

Current scaling decisions:

```
SELECT * FROM scaling_decisions WHERE app = '<app_name>';
```

Check if an operation is in flight:

```
SELECT * FROM current_operation;
```

### Source code

This skill runs in the context of the seedling source code;
you can check on any detail directly to the source instead of guessing.

## Debugging Workflow

### 1. Establish the symptom

Start with `seedling-ctl apps list` to see which apps are in unexpected
states. Then `seedling-ctl apps show <app>` for the detailed view. Note:

- **Status values**: `running`, `degraded`, `faulted`, `operating`,
  `uninstalling`, `awaiting_params`, `not_installed`. An app is
  `awaiting_params` while it is not installed and its definition stops at a
  required parameter with no value; `apps show` names it in `awaiting_param`.
  An app is `faulted` only while a
  withholding fault (one of `WITHHOLDING_KINDS` in
  `src/runtime/faults.rs`) is active; any other active fault, or a
  resource away from its desired state, makes it `degraded`.
- **Lifecycle states** (per instance): `Pending`, `Scheduled`, `Running`,
  `Ready`, `Terminating`, `Terminated`, `Unscheduled`

Pay attention to which specific instances are not `Ready` and what lifecycle
state they are stuck in.

### 2. Check faults

Run `seedling-ctl faults --app <app>`. If empty, also query the DB
directly — the CLI and DB should agree but it rules out display bugs.

Where apps do not answer over HTTPS, or containers cannot resolve outside
names, look for `runtime_endpoint_unreachable` in `seedling-ctl faults --app
_system`. It means a container cannot reach the daemon on the host. If the
fault says the daemon is listening, look for `[UFW BLOCK]` lines naming
`sdl-proxy`, `sdl-resolver`, `sdl-mesh` or `sdp-*` in `journalctl -k`, and see "Host
firewall" in `docs/deploying.md`. If it says the daemon is not listening, look
for "cannot bind cert serve endpoint" in the daemon's log.

### 3. Inspect instance observations

The lifecycle state is *derived* from the observation history (see
`src/runtime/barrier/oracle.rs`). Query `world_observations` for the
instance ID shown in `apps show` output. The observation sequence tells you
exactly what happened:

- **Deployments** and **Jobs**: `start_issued` → `container_created` →
  `container_running` → `health_check_pass` → (ready). Teardown:
  `stop_sent` → `container_exited` → `container_removed` → (unscheduled).
  A `container_removed` before the first `start_issued` is the instance not
  having been started yet, and one straight after it is the container still
  being set up. Neither is the end of a run.
- **Services**: `network_created` → `backend_healthy` → (ready). Teardown:
  `stop_sent` → `network_removed` → `network_cleaned_up`.
- **Ingress**: `ingress_configured` → `ingress_ready` → (ready). Teardown:
  `stop_sent` → `ingress_removed` → `ingress_cleaned_up`.

  A service or ingress keeps its instance across a stop, so its history
  holds one set-up and teardown sequence per stop and start. While it is
  torn down, `scheduled()`, `running()` and `ready()` barriers wait on it.
- **Volumes**: `volume_created` → `volume_ready` → (ready). Teardown:
  `stop_sent` → `volume_removed` → `volume_cleaned_up`.
  A named tmpfs volume is also kept in line with its declared writes. Its
  record of what the runtime wrote is at
  `/run/seedling/tmpfs-records/<volume>`; a directory found without one is
  adopted as it stands by the next pass. While it is not in line, a start
  that mounts it waits (the autonomous operation's outcome reads
  `waiting: tmpfs_volume_not_in_line`) and so do the app's gate runs. A
  failed pass files `volume_update_failed`, and a declared path the app
  changed is left as it is with a `volume_write_withheld` breadcrumb.
- **External volumes**: no observations. The lifecycle state is the desired
  state (`Ready` or `Unscheduled`), held by the reconciler each iteration.

If observations stopped at an intermediate point, the reconciler may be
failing silently — check logs.

### 4. Understand the desired state

The reconciler computes a desired state per tick and drives instances toward
it. The logic lives in `src/runtime/desired.rs`:

- **Steady state** (`compute_steady`): non-deployment resources get
  singleton instances desired at `Ready`. Deployments use
  `ensure_scaled_group` which splits instances into `keep` (desired
  `Ready`) and `excess` (desired `Unscheduled`).
- **During operations**: desired state comes from `OperationProgress`.
- **Uninstalling** (`compute_uninstalling`): every instance recorded for
  the app desired at `Unscheduled`, including those of resources the
  definition no longer declares (dropped by an update, or created
  anonymously by an operation). Those undeclared instances are torn down
  from their recorded identity alone: a pod's unit, container and network
  by name, with the anonymous volumes recorded against it (table
  `anonymous_volumes`), and a volume's storage at both its tmpfs path and its
  volume-store name, holding whichever stands. The uninstall
  completes, and the recorded instances are forgotten, only once every
  recorded instance whose kind has a lifecycle is `Unscheduled` and no
  anonymous volume is still recorded for the app. A recorded anonymous volume
  whose removal fails is tried again each iteration, with `stop_failed` held
  on its instance until the removal succeeds. While the
  recorded identities cannot be read it holds a
  `teardown_identities_unreadable` fault; with none recorded, a loaded unit
  under the app's name prefix that exactly matches no other app's recorded
  identity holds it with `uninstall_unidentifiable_units`, which an operator
  clears to complete the teardown and leave those units untouched.
  Once every instance is `Unscheduled`, each Postgres database the runtime
  recorded on a cluster (table `postgres_database_objects`) is held there,
  and the uninstall waits for all of them. One that cannot be held keeps a
  `postgres_hold_failed` fault, tried again with a back-off and as soon as
  its cluster accepts connections. An iteration that finds the cluster locked
  by a request, such as its deletion, passes over it.
  Completing the uninstall clears the app's faults, other than those about
  what it leaves in place, such as the definition
  (`OUTLASTING_UNINSTALL_KINDS` in `runtime/faults.rs`).

If an instance's actual lifecycle matches its desired state, the reconciler
considers it converged and does nothing. This is the most common reason for
"reconciler not doing anything" — the instance *is* converged from the
reconciler's perspective, but some other component (like status display)
disagrees.

### 5. Check the status computation

App status is computed in `src/runtime/apps/status.rs`. For an installed app
with no operation running, `steady` reports `Faulted`, `Installing` (until the
setup record says every gate has been satisfied at once), `Degraded` or
`Running` by checking each resource's instances against its desired state: `Ready`, or
`Unscheduled` for a stopped resource or a deployment scaled to zero, while a
Job is also at its desired state after a successful run. Cross-reference what
it sees (all instances from `find_instances_for_group`) against what the
reconciler considers active (the `keep` set from `ensure_scaled_group`).
Mismatches here are a common source of false `Degraded`. A resource a gate
holds is desired `Unscheduled`; `/apps/show` reports the gates holding it as
`held_by`, what a workload waits on as `waiting_on` (a satisfied gate whose check
has not yet passed appears there with the kind `check`), and each gate's state under
`gates` (`undetermined` where its record cannot be read, never `unsatisfied`).

### 6. Check for stuck operations

Query `current_operation` — if a row exists, an operation is in flight and
the reconciler drives operation-mode desired state instead of steady state.
Check `action_log` for the operation ID to see what barriers are pending.

### 7. Containers and their user namespaces

Every workload, shell session, proxy and resolver container runs in a user
namespace of its own: container IDs 0 to 65535 map onto a 64K block of host
IDs from systemd's container range, recorded in the `id_ranges` table and
published as a userdb drop-in under `/run/userdb/`. On the host a container's
processes and files show the block's name, `seedling-<holder>-<block>`:

```bash
ps -o user,pid,cmd -u seedling-web-8        # one container's processes
getent passwd 524288                         # which holder a block belongs to
sqlite3 seedling.db "SELECT base, holder_kind, holder_id, record_name, published, released FROM id_ranges"
sudo podman inspect <container> --format '{{json .HostConfig.IDMappings}}'
```

Volumes are mounted ID-mapped, so files on disk carry the IDs the container
sees (`ls -ln` on a volume directory and inside the container agree).

Faults that hold containers back:

- `user_namespaces_unavailable`: podman cannot map image layers into a user
  namespace (`podman info` reports `"Supports shifting": "false"`), or the name
  service switch does not consult systemd's user database (`passwd` and `group`
  in `/etc/nsswitch.conf` lack `systemd`; install `libnss-systemd` and
  `systemd-userdbd`). Nothing namespaced starts until both are fixed.
- `user_namespaces_undetermined`: one of those checks could not be made; the
  description says why.
- `id_ranges_unpublished`: a drop-in under `/run/userdb/` could not be written
  or removed; retried with back-off.
- `volume_not_mappable` (per instance, withholding): a volume the instance
  mounts is on a filesystem that cannot be ID-mapped, such as NFS or most FUSE
  filesystems. Move the data to local storage and remap the external volume.
- `start_failed` naming a user, group or supplementary group ID above 65535:
  the container's `user`, or the image's own configured user, resolves
  through the image's `/etc/passwd` or `/etc/group` to an ID the namespace
  does not map. Set `.user(...)` to an ID within 0 to 65535, or rebuild the
  image with one.

### 8. AppArmor

On a host with AppArmor enabled, containers run under the profile
`seedling-container`. A program that hangs with nothing in its logs may be
having its signals denied:

```bash
cat /sys/module/apparmor/parameters/enabled                    # Y where AppArmor is on
sudo grep seedling-container /sys/kernel/security/apparmor/profiles   # name and mode
sudo podman inspect <container> --format '{{.AppArmorProfile}}'
sudo dmesg | grep 'apparmor="DENIED"'
```

`confinement_policy_missing` means AppArmor is on and that profile is not
confining containers, and `confinement_policy_undetermined` that the daemon
could not tell. Neither holds containers back. With the profile not loaded,
containers start under Podman's default, where PostgreSQL among others hangs;
with it loaded in a mode that denies nothing, complain among them, they are
named under it and nothing it specifies is denied them. A container keeps the
profile it was started with, so start it again once the profile is loaded. See
"AppArmor" in [deploying.md](../deploying.md#apparmor).
