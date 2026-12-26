use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::{IpAddr, Ipv6Addr},
    path::Path,
};

use ipnet::Ipv6Net;
use seedling_protocol::names::{ExternalVolumeName, GateName};

use std::time::Duration;

use crate::{
    defs::{
        container::{HealthcheckKind, VolumeMount},
        deployment::DeploymentDef,
        job::JobDef,
        pod::PodDef,
    },
    runtime::{
        identity::{ResourceInstance, VolumeName},
        secrets::KeyDigest,
    },
    system::{
        translate::proxy::{node_metadata_addr, node_mount_addr},
        types::{
            APP_LABEL, ContainerSpec, HealthCheckSpec, ID_RANGE_LABEL, INSTANCE_LABEL, Mount,
            MountSource, POSTGRES_DATABASES_LABEL, RESTART_GEN_LABEL, ResolvedExternalMount,
            SPEC_HASH_LABEL,
        },
    },
};

/// What a container's configuration carries beyond its definition, and so what
/// moves its spec hash without the definition changing.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ConfigStamp {
    // spec: CTL#deployment-restart
    pub restart_gen: u64,
    /// The digests of the keys of the gates its workload is ordered directly
    /// after, in order of gate name.
    // spec: UPD#spec-hash
    pub gate_keys: Vec<(GateName, KeyDigest)>,
}

/// The label carrying a digest of the gate keys a container was configured
/// with.
const GATE_KEYS_LABEL: &str = "seedling.gate-keys";

impl ConfigStamp {
    /// Add what the stamp carries to `spec`'s labels, and stamp the spec with
    /// the hash of the whole.
    fn apply(&self, mut spec: ContainerSpec) -> ContainerSpec {
        use sha2::{Digest, Sha256};
        // spec: CTL#deployment-restart
        if self.restart_gen > 0 {
            spec.labels
                .insert(RESTART_GEN_LABEL.to_string(), self.restart_gen.to_string());
        }
        // spec: UPD#spec-hash
        if !self.gate_keys.is_empty() {
            let mut digest = Sha256::new();
            for (name, key) in &self.gate_keys {
                digest.update(name.as_str().as_bytes());
                digest.update([0x00]);
                digest.update(key.as_bytes());
                digest.update([0xff]);
            }
            let hex: String = digest
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            spec.labels.insert(GATE_KEYS_LABEL.to_string(), hex);
        }
        let hash = spec_hash(&spec);
        spec.labels.insert(SPEC_HASH_LABEL.to_string(), hash);
        spec
    }
}

/// Where the host keeps the storage a container's volumes are bound from.
#[derive(Debug, Clone, Copy)]
pub struct VolumeRoots<'a> {
    /// The directory named volumes are kept in, or none for volumes the
    /// container runtime manages.
    pub named: Option<&'a Path>,
    /// The directory each tmpfs volume's directory is kept in.
    // spec: ACTU#volume-storage
    pub tmpfs: &'a Path,
}

/// Builds a `ContainerSpec` for one instance of a `Deployment`.
#[expect(
    clippy::too_many_arguments,
    reason = "spec building requires all context"
)]
pub fn deployment_spec(
    def: &DeploymentDef,
    instance: &ResourceInstance,
    _params: &BTreeMap<String, String>,
    network: &(String, Ipv6Net),
    mounts: &[(u16, Ipv6Addr, u16)],
    dns_servers: &[Ipv6Addr],
    roots: VolumeRoots<'_>,
    external_volumes: &HashMap<ExternalVolumeName, ResolvedExternalMount>,
    stamp: &ConfigStamp,
) -> ContainerSpec {
    let pod = def.pod.lock();
    stamp.apply(spec_from_pod(
        &pod,
        instance,
        network,
        mounts,
        dns_servers,
        roots,
        external_volumes,
    ))
}

/// Builds a `ContainerSpec` for a `Job` instance.
#[expect(
    clippy::too_many_arguments,
    reason = "spec building requires all context"
)]
pub fn job_spec(
    def: &JobDef,
    instance: &ResourceInstance,
    _params: &BTreeMap<String, String>,
    network: &(String, Ipv6Net),
    mounts: &[(u16, Ipv6Addr, u16)],
    dns_servers: &[Ipv6Addr],
    roots: VolumeRoots<'_>,
    external_volumes: &HashMap<ExternalVolumeName, ResolvedExternalMount>,
    stamp: &ConfigStamp,
) -> ContainerSpec {
    let pod = def.pod.lock();
    stamp.apply(spec_from_pod(
        &pod,
        instance,
        network,
        mounts,
        dns_servers,
        roots,
        external_volumes,
    ))
}

/// The flags that run a container in a user namespace mapping its user and
/// group IDs 0 to 65535 onto the ID range starting at `base`, and label it with
/// that range so it can be read back off the container.
// spec: ACTU#user-namespaces
pub fn id_map_args(base: u32) -> [String; 6] {
    let map = format!("0:{base}:{}", crate::runtime::id_ranges::RANGE_SIZE);
    [
        "--uidmap".to_string(),
        map.clone(),
        "--gidmap".to_string(),
        map,
        "--label".to_string(),
        format!("{ID_RANGE_LABEL}={base}"),
    ]
}

/// A `--volume` value mounting `source` at `target`. In a user-namespaced
/// container the mount is ID-mapped, so on-disk ID N is container ID N, and
/// set-user-ID bits and device files on it take no effect.
// spec: ACTU#volume-mounts
pub fn volume_arg(source: &str, target: &str, read_only: bool, mapped: bool) -> String {
    let mut options = Vec::new();
    if mapped {
        options.extend(["idmap", "nosuid", "nodev"]);
    }
    if read_only {
        options.push("ro");
    }
    if options.is_empty() {
        format!("{source}:{target}")
    } else {
        format!("{source}:{target}:{}", options.join(","))
    }
}

/// Produces the `podman run [...]` argv from a `ContainerSpec`.
///
/// This is the `ExecStart` value for the transient systemd unit. The returned
/// vec begins with `["podman", "run", "--rm", ...]` and ends with the image
/// reference followed by any command arguments.
pub fn podman_args(spec: &ContainerSpec) -> Vec<String> {
    let mut args = vec!["podman".to_string(), "run".to_string(), "--rm".to_string()];

    // spec: ACTU#container-logs
    // Disable podman's built-in journald log driver; container stdout/stderr flows
    // through podman's own process stdout, which systemd captures once. Without this,
    // both podman's journald driver and systemd's unit capture write the same lines.
    args.push("--log-driver=none".to_string());

    // spec: ACTU#container-hardening
    args.push("--cap-drop=ALL".to_string());
    for cap in &spec.extra_caps {
        args.push(format!("--cap-add={cap}"));
    }
    args.push("--security-opt".to_string());
    args.push("no-new-privileges".to_string());
    if !spec.writable_rootfs {
        args.push("--read-only".to_string());
        args.push("--tmpfs".to_string());
        args.push("/tmp".to_string());
    }
    args.push("--pids-limit".to_string());
    args.push(spec.pids_limit.to_string());
    args.push("--ulimit".to_string());
    args.push("nofile=65536:65536".to_string());
    if let Some(mem) = &spec.memory {
        args.push(format!("--memory={mem}"));
    }
    // spec: PGCL#shared-memory
    if let Some(size) = spec.shm_size {
        args.push(format!("--shm-size={size}"));
    }
    if let Some(cpus) = spec.cpus {
        args.push(format!("--cpus={cpus}"));
    }
    if let Some(workdir) = &spec.workdir {
        args.push(format!("--workdir={workdir}"));
    }
    // spec: ACTU#container-hardening
    if let Some(user) = &spec.user {
        args.push("--user".to_string());
        args.push(user.clone());
    }

    if let Some(base) = spec.id_range {
        args.extend(id_map_args(base));
    }

    args.push("--name".to_string());
    args.push(spec.name.clone());

    args.push("--network".to_string());
    args.push(spec.network.clone());

    for var in &spec.env {
        args.push("--env".to_string());
        args.push(var.to_string());
    }

    for mount in &spec.mounts {
        match &mount.source {
            MountSource::Tmpfs => {
                args.push("--mount".to_string());
                args.push(format!("type=tmpfs,destination={}", mount.target));
            }
            MountSource::Volume(name) => {
                args.push("--volume".to_string());
                args.push(volume_arg(
                    name,
                    &mount.target,
                    mount.read_only,
                    spec.id_range.is_some(),
                ));
            }
            // spec: PGCL#extensions
            MountSource::Image(reference) => {
                args.push("--mount".to_string());
                args.push(format!(
                    "type=image,source={reference},destination={},readonly=true",
                    mount.target
                ));
            }
            MountSource::Bind(path) => {
                args.push("--volume".to_string());
                args.push(volume_arg(
                    &path.display().to_string(),
                    &mount.target,
                    mount.read_only,
                    spec.id_range.is_some(),
                ));
            }
        }
    }

    for (k, v) in &spec.labels {
        args.push("--label".to_string());
        args.push(format!("{k}={v}"));
    }

    for (host, ip) in &spec.hosts {
        args.push("--add-host".to_string());
        args.push(format!("{host}:{ip}"));
    }

    // spec: DNS#container-dns
    for dns in &spec.dns_servers {
        args.push("--dns".to_string());
        args.push(dns.to_string());
    }

    // spec: DEP#health-checks
    if let Some(health) = &spec.health {
        args.push("--health-cmd".to_string());
        // Podman accepts a shell command string or a JSON array for health checks.
        args.push(
            serde_json::to_string(&health.command).unwrap_or_else(|_| health.command.join(" ")),
        );
        args.push("--health-interval".to_string());
        args.push(format!("{}s", health.interval.as_secs()));
        args.push("--health-timeout".to_string());
        args.push(format!("{}s", health.timeout.as_secs()));
        args.push("--health-retries".to_string());
        args.push(health.retries.to_string());
        args.push("--health-start-period".to_string());
        args.push(format!("{}s", health.start_period.as_secs()));
        // spec: AUTO#health-check-replacement
        // Seedling owns the response to a failing healthcheck (replace flow).
        // Tell podman to never act on its own — never kill, never restart.
        args.push("--health-on-failure".to_string());
        args.push("none".to_string());
    }

    if !spec.entrypoint.is_empty() {
        // Clear the image's ENTRYPOINT so the image's baked-in CMD is not
        // appended to our command (Kubernetes `command:` semantics: when an
        // entrypoint override is present, the image's CMD is suppressed).
        // Our entrypoint args are then folded into the positional CMD args,
        // which also override the image CMD.
        args.push("--entrypoint".to_string());
        args.push("[]".to_string());
    }

    args.push(spec.image.clone());
    // Entrypoint args precede any explicit cmd (arg) overrides.
    args.extend(spec.entrypoint.iter().cloned());
    args.extend(spec.command.iter().cloned());

    args
}

/// Compute a SHA-256 hash of the canonical podman argv for a container spec,
/// excluding the [`SPEC_HASH_LABEL`] label itself (which would be circular).
/// The hash covers the complete desired container configuration: image, command,
/// args, env, mounts, health, hosts, and all other labels.
///
/// The ID range the container is started on is left out: it is not part of
/// the definition, and is compared on its own through [`ID_RANGE_LABEL`].
///
/// So is the shared memory size: it follows a cluster's memory part, and a
/// changed one waits for an operator's restart rather than replacing the
/// container.
pub fn spec_hash(spec: &ContainerSpec) -> String {
    use sha2::{Digest, Sha256};
    let mut hashable = spec.clone();
    hashable.labels.remove(SPEC_HASH_LABEL);
    hashable.labels.remove(ID_RANGE_LABEL);
    hashable.id_range = None;
    // spec: PGCL#applying-settings
    hashable.shm_size = None;
    let mut args = podman_args(&hashable);

    // `stop_signal` and `stop_timeout_secs` are applied as systemd unit
    // properties, not podman flags, so hashing the argv alone missed them:
    // `UPD#stale-instances` wants the full configuration, and changing either
    // left the reconciler seeing a running instance as up to date, so the new
    // stop behaviour never reached it.
    //
    // Appended only when set, so a container that does not use them keeps the
    // hash it already has and is not restarted for this change alone. The
    // ones that do use them had a hash that was wrong, and get re-evaluated
    // once.
    if let Some(signal) = &hashable.stop_signal {
        args.push(format!("--seedling-stop-signal={signal}"));
    }
    if let Some(secs) = hashable.stop_timeout_secs {
        args.push(format!("--seedling-stop-timeout={secs}"));
    }

    let digest = Sha256::digest(args.join("\x00").as_bytes());
    use std::fmt::Write as FmtWrite;
    let mut hex = String::with_capacity(64);
    for b in digest.iter() {
        write!(hex, "{b:02x}").expect("write to String is infallible");
    }
    hex
}

/// The hosts entry resolving `localmeta` to the metadata endpoint, for a
/// container on the pod network holding `pod_prefix`.
// spec: INFRA#metadata-endpoint-addressing
pub fn metadata_host(pod_prefix: &Ipv6Net) -> (String, IpAddr) {
    (
        "localmeta".to_string(),
        IpAddr::V6(node_metadata_addr(pod_prefix)),
    )
}

// ---------------------------------------------------------------------------
// Shared pod → spec logic
// ---------------------------------------------------------------------------

fn spec_from_pod(
    pod: &PodDef,
    instance: &ResourceInstance,
    network: &(String, Ipv6Net),
    mounts: &[(u16, Ipv6Addr, u16)],
    dns_servers: &[Ipv6Addr],
    roots: VolumeRoots<'_>,
    external_volumes: &HashMap<ExternalVolumeName, ResolvedExternalMount>,
) -> ContainerSpec {
    let container = pod.container.lock();

    let image = container.image.clone().unwrap_or_default();

    // BSL `.command()` overrides the container entrypoint (passed as
    // `--entrypoint` to podman run).  BSL `.arg()` provides the CMD arguments
    // that follow the image name.  Keeping them separate matches the OCI model
    // and lets shell sessions override the entrypoint without affecting any
    // default CMD args.
    let entrypoint = container.command.clone().unwrap_or_default();
    let command = container.args.clone().unwrap_or_default();

    let env = container.env.clone();

    let sys_mounts = container
        .volume_mounts
        .iter()
        .map(|(path, vm)| {
            if let VolumeMount::ExternalVolume(ev) = vm {
                // spec: VOL#external-volumes
                // Operation-scoped binding takes precedence over the static mapping table.
                if let Some(binding) = &ev.operation_binding {
                    return Mount {
                        source: MountSource::Bind(binding.host_path.clone()),
                        target: path.to_string_lossy().into_owned(),
                        read_only: binding.read_only,
                        volume: Some(ev.name.to_string()),
                    };
                }
                // Fall back to static external volume mappings.
                if let Some(resolved) = external_volumes.get(ev.name.as_str()) {
                    return Mount {
                        source: resolved.source.clone(),
                        target: path.to_string_lossy().into_owned(),
                        read_only: resolved.read_only,
                        volume: Some(ev.name.to_string()),
                    };
                }
            }

            // spec: VOL#storage-options
            // A volume declared read-only is mounted read-only into every
            // container that mounts it.
            let read_only = match vm {
                VolumeMount::Volume(v) => v.def.lock().read_only,
                VolumeMount::ExternalVolume(_) => false,
            };
            let source = match vm {
                VolumeMount::Volume(v) => {
                    let name = match &v.name {
                        // Named volumes use the canonical Volume-resource
                        // display name so the bind-mount source matches the
                        // path the Volume actuator creates.
                        Some(n) => VolumeName::for_app(instance.app.as_str(), n.as_str())
                            .as_str()
                            .to_owned(),
                        None => v
                            .anon_id
                            .clone()
                            .expect("anonymous volume must have an anon_id"),
                    };
                    // spec: ACTU#volume-storage
                    let is_named = v.name.is_some();
                    let tmpfs = v.def.lock().tmpfs;
                    if tmpfs {
                        // spec: ACTU#volume-storage
                        // Tmpfs volumes (named or anonymous) are bind-mounted
                        // from the tmpfs-backed host directory the actuator
                        // creates and seeds.
                        MountSource::Bind(roots.tmpfs.join(&name))
                    } else if is_named && let Some(dir) = roots.named {
                        MountSource::Bind(dir.join(&name))
                    } else {
                        MountSource::Volume(name)
                    }
                }
                VolumeMount::ExternalVolume(ev) => {
                    // TODO: ExternalVolume is external to this BSL app but still within
                    // seedling. The name here is a BSL-level reference, not yet a resolved
                    // podman volume name. When cross-app volume sharing is implemented,
                    // this must resolve to the source volume's display_name
                    // (e.g. "{source_app}-{vol_name}") using seedling's instance registry.
                    MountSource::Volume(ev.name.to_string())
                }
            };
            // An anonymous volume has no name of its own, so it is known by
            // where it is mounted.
            let volume = match vm {
                VolumeMount::Volume(v) => v.name.as_ref().map(|n| n.to_string()),
                VolumeMount::ExternalVolume(ev) => Some(ev.name.to_string()),
            };
            Mount {
                source,
                target: path.to_string_lossy().into_owned(),
                read_only,
                volume,
            }
        })
        .collect();

    let mut labels = BTreeMap::new();
    labels.insert(APP_LABEL.to_string(), instance.app.as_str().to_owned());
    labels.insert(INSTANCE_LABEL.to_string(), instance.id.to_hex());
    labels.insert("seedling.kind".to_string(), format!("{:?}", instance.kind));
    labels.insert(
        "seedling.display-name".to_string(),
        instance.display_name.clone(),
    );
    if !pod.postgres_mounts.is_empty() {
        let databases: BTreeSet<&str> = pod
            .postgres_mounts
            .iter()
            .map(|m| m.database.as_str())
            .collect();
        labels.insert(
            POSTGRES_DATABASES_LABEL.to_string(),
            databases.into_iter().collect::<Vec<_>>().join(","),
        );
    }
    // Changing this value forces a spec-hash change and container restart,
    // ensuring all running containers pick up new systemd unit properties.
    labels.insert("seedling.unit-gen".to_string(), "1".to_string());

    // spec: INFRA#metadata-endpoint-addressing
    let mut hosts = vec![metadata_host(&network.1)];
    // spec: INFRA#mount-endpoint-addressing
    // spec: PGDB#mounting
    if !mounts.is_empty() || !pod.postgres_mounts.is_empty() {
        let mount_endpoint = node_mount_addr(&network.1);
        hosts.push(("localmount".to_string(), IpAddr::V6(mount_endpoint)));
    }

    let health = container.healthcheck.as_ref().map(|hc| {
        let HealthcheckKind::Command { cmd } = &hc.kind;
        HealthCheckSpec {
            command: cmd.clone(),
            interval: Duration::from_secs(hc.interval_secs),
            timeout: Duration::from_secs(hc.timeout_secs),
            retries: hc.retries,
            start_period: Duration::from_secs(hc.start_period_secs),
        }
    });

    ContainerSpec {
        name: instance.display_name.clone(),
        image,
        command,
        entrypoint,
        env,
        mounts: sys_mounts,
        network: network.0.clone(),
        labels,
        health,
        hosts,
        dns_servers: dns_servers.to_vec(),
        memory: container.memory,
        shm_size: None,
        cpus: container.cpus,
        extra_caps: container.extra_caps.clone(),
        writable_rootfs: container.writable_rootfs,
        pids_limit: container.pids_limit.unwrap_or(256),
        workdir: container.workdir.clone(),
        user: container.user.clone(),
        stop_signal: container.stop_signal.clone(),
        stop_timeout_secs: container.stop_timeout_secs,
        id_range: None,
    }
}

#[cfg(test)]
mod tests;
