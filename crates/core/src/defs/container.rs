use std::{
    collections::BTreeMap,
    path::{Component, PathBuf},
};

use rhai::{Array, Dynamic, EvalAltResult, TypeBuilder};
use seedling_protocol::env::EnvVar;

use crate::runtime::id_ranges::RANGE_SIZE;

const FORBIDDEN_MOUNTPOINTS: &[&str] = &[
    "/", "/proc", "/sys", "/dev", "/etc", "/bin", "/sbin", "/lib", "/lib64", "/usr", "/boot",
    "/run",
];

/// The canonical form of a mountpoint, which is the key a mount is held under,
/// so a second mount at a spelling of the same place replaces the first.
// spec: CTR#volume-mounts
fn canonical_mountpoint(path: &str) -> Result<PathBuf, Box<EvalAltResult>> {
    if path.contains('\0') {
        return Err("mountpoint must not contain null bytes".into());
    }
    if !path.starts_with('/') {
        return Err(format!("mountpoint must be an absolute path, got '{path}'").into());
    }

    // Canonicalise without touching the filesystem: resolve `.`, `..`, and
    // collapse repeated `/` separators.
    let mut canonical = PathBuf::from("/");
    for component in PathBuf::from(path).components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                canonical.pop();
            }
            Component::Normal(seg) => {
                canonical.push(seg);
            }
            Component::Prefix(_) => {}
        }
    }

    let canon_str = canonical.to_string_lossy();
    for &forbidden in FORBIDDEN_MOUNTPOINTS {
        if canon_str == forbidden {
            return Err(
                format!("mountpoint '{path}' resolves to forbidden path '{forbidden}'").into(),
            );
        }
    }

    Ok(canonical)
}

// spec: CTR#image
/// Check that `image` is a fully qualified image reference, with a tag or a
/// digest. The error says what is wrong with it.
pub fn check_image_ref(image: &str) -> Result<(), String> {
    let (name_tag, digest) = match image.split_once('@') {
        Some((left, right)) => (left, Some(right)),
        None => (image, None),
    };

    if let Some(digest) = digest {
        let Some((algo, hex)) = digest.split_once(':') else {
            return Err(format!(
                "invalid image digest (expected algorithm:hex): '{image}'"
            ));
        };
        if algo.is_empty()
            || !algo
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        {
            return Err(format!("invalid digest algorithm: '{algo}'"));
        }
        // `is_ascii_lowercase` accepts g–z, so "sha256:gggg…" passed as hex.
        if hex.len() < 32
            || !hex
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err(format!(
                "invalid digest hex (must be at least 32 lowercase hex characters): '{hex}'"
            ));
        }
    }

    let Some((registry, rest)) = name_tag.split_once('/') else {
        return Err(format!(
            "image must be fully qualified (registry/path[:tag][@digest]): '{image}'"
        ));
    };

    if !registry.contains('.') && !registry.contains(':') {
        return Err(format!(
            "image registry must be a hostname (contain '.' or ':'): '{registry}'"
        ));
    }

    let (path, tag) = if let Some(colon_pos) = rest.rfind(':') {
        let (p, t) = rest.split_at(colon_pos);
        (p, Some(&t[1..]))
    } else {
        (rest, None)
    };

    if tag.is_none() && digest.is_none() {
        return Err(format!(
            "image must have a tag or digest (registry/path:tag or registry/path@digest): '{image}'"
        ));
    }

    if let Some(tag) = tag
        && (tag.is_empty()
            || !tag
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-'))
    {
        return Err(format!("invalid image tag: '{tag}'"));
    }

    if path.is_empty() {
        return Err(format!("image path must not be empty: '{image}'"));
    }
    for segment in path.split('/') {
        if segment.is_empty() {
            return Err(format!("image path contains empty segment: '{image}'"));
        }
        if !segment.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-'
        }) {
            return Err(format!(
                "image path segment contains invalid characters: '{segment}'"
            ));
        }
    }

    Ok(())
}

/// Extract the registry from a validated image reference.
/// Returns the part before the first `/` (hostname with optional port).
pub fn image_registry(image: &str) -> Option<&str> {
    let name_tag = image.split_once('@').map_or(image, |(left, _)| left);
    name_tag.split_once('/').map(|(registry, _)| registry)
}

use super::{
    Freezable, Holder,
    duration::Duration,
    enums::OnExit,
    quantity::parse_quantity,
    resource::ResourceId,
    take::{
        reject_unknown_keys, take_int_in_range, take_map, take_string, take_string_array,
        take_whole_secs,
    },
    volume::{ExternalVolume, Volume},
};

/// A memory limit of `bytes`, which must be at least one byte.
// spec: CTR#resource-limits
fn memory_limit(bytes: i64) -> Result<i64, Box<EvalAltResult>> {
    take_int_in_range("memory", bytes, 1..=i64::MAX)
}

/// The capabilities a container may be granted: those with an effect within the
/// namespaces its user namespace owns.
// spec: CTR#privileges
const ALLOWED_CAPS: &[&str] = &[
    "CHECKPOINT_RESTORE",
    "CHOWN",
    "DAC_OVERRIDE",
    "DAC_READ_SEARCH",
    "FOWNER",
    "FSETID",
    "IPC_LOCK",
    "IPC_OWNER",
    "KILL",
    "NET_ADMIN",
    "NET_BIND_SERVICE",
    "NET_BROADCAST",
    "NET_RAW",
    "SETFCAP",
    "SETGID",
    "SETPCAP",
    "SETUID",
    "SYS_ADMIN",
    "SYS_BOOT",
    "SYS_CHROOT",
    "SYS_NICE",
    "SYS_PTRACE",
    "SYS_RESOURCE",
];

/// Capabilities that only act on the host as a whole, so would have no effect in a
/// container's user namespace. Named apart only to explain why they are refused.
const HOST_ONLY_CAPS: &[&str] = &[
    "AUDIT_CONTROL",
    "AUDIT_READ",
    "AUDIT_WRITE",
    "BLOCK_SUSPEND",
    "BPF",
    "LEASE",
    "LINUX_IMMUTABLE",
    "MAC_ADMIN",
    "MAC_OVERRIDE",
    "MKNOD",
    "PERFMON",
    "SYS_MODULE",
    "SYS_PACCT",
    "SYS_RAWIO",
    "SYS_TIME",
    "SYS_TTY_CONFIG",
    "SYSLOG",
    "WAKE_ALARM",
];

fn validate_capability(cap: &str) -> Result<String, Box<EvalAltResult>> {
    let normalised = cap.to_ascii_uppercase();
    if ALLOWED_CAPS.contains(&normalised.as_str()) {
        Ok(normalised)
    } else if HOST_ONLY_CAPS.contains(&normalised.as_str()) {
        Err(format!(
            "capability '{cap}' only acts on the host as a whole, so a container cannot be granted it"
        )
        .into())
    } else {
        Err(format!("unknown Linux capability: '{cap}'").into())
    }
}

/// The highest user or group id a container's user namespace maps.
const MAX_CONTAINER_ID: u64 = RANGE_SIZE as u64 - 1;

/// Rejects a `user` spec naming a numeric user or group id the container's user
/// namespace does not map. A part is numeric when it is digits after an
/// optional sign, as the container runtime reads it. Names are resolved in the
/// image, so are left alone.
// spec: CTR#privileges
fn check_numeric_ids_in_range(spec: &str) -> Result<(), Box<EvalAltResult>> {
    for part in spec.split(':') {
        let digits = part.strip_prefix(['+', '-']).unwrap_or(part);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let in_range = part
            .parse::<i128>()
            .is_ok_and(|id| (0..=i128::from(MAX_CONTAINER_ID)).contains(&id));
        if !in_range {
            return Err(format!(
                "user and group ids must be at most {MAX_CONTAINER_ID}, got '{part}' in '{spec}'"
            )
            .into());
        }
    }
    Ok(())
}

/// A healthcheck duration in whole seconds, which may not be below `least`.
// spec: DEP#health-checks
fn take_check_secs(
    map: &mut rhai::Map,
    key: &str,
    default: u64,
    least: u64,
) -> Result<u64, Box<EvalAltResult>> {
    match map.remove(key) {
        Some(value) => take_whole_secs(
            &format!("healthcheck.{key}"),
            value,
            Duration::from_secs(least),
            None,
        ),
        None => Ok(default),
    }
}

fn take_retries(map: &mut rhai::Map) -> Result<u32, Box<EvalAltResult>> {
    let Some(value) = map.remove("retries") else {
        return Ok(HEALTHCHECK_DEFAULT_RETRIES);
    };
    let n = value.as_int().map_err(|t| -> Box<EvalAltResult> {
        format!("healthcheck `retries` must be a positive integer, got {t}").into()
    })?;
    take_int_in_range::<u32>("healthcheck retries", n, 1..=i64::from(u32::MAX))
}

fn take_on_failure(map: &mut rhai::Map) -> Result<HealthcheckOnFailure, Box<EvalAltResult>> {
    let Some(value) = map.remove("on_failure") else {
        return Ok(HealthcheckOnFailure::Replace);
    };
    let s = value.into_string().map_err(|t| -> Box<EvalAltResult> {
        format!("healthcheck `on_failure` must be a string, got {t}").into()
    })?;
    match s.as_str() {
        "replace" => Ok(HealthcheckOnFailure::Replace),
        "monitor" => Ok(HealthcheckOnFailure::Monitor),
        other => Err(format!(
            "healthcheck `on_failure` must be \"replace\" or \"monitor\"; got '{other}'"
        )
        .into()),
    }
}

fn take_command_cmd(map: &mut rhai::Map) -> Result<Vec<String>, Box<EvalAltResult>> {
    let value = map.remove("cmd").ok_or_else(|| -> Box<EvalAltResult> {
        "healthcheck of kind \"command\" requires a `cmd` field".into()
    })?;
    let value_type = value.type_name();
    let cmd = if let Some(s) = value.clone().try_cast::<String>() {
        if s.is_empty() {
            return Err("healthcheck `cmd` must not be empty".into());
        }
        vec!["CMD-SHELL".to_string(), s]
    } else if value.is_array() {
        let parts = take_string_array("healthcheck cmd", value)?;
        if parts.is_empty() || parts.iter().all(String::is_empty) {
            return Err("healthcheck `cmd` must not be empty".into());
        }
        parts
    } else {
        return Err(format!(
            "healthcheck `cmd` must be a string or array of strings, got {value_type}"
        )
        .into());
    };
    Ok(cmd)
}

// spec: DEP#health-checks
pub(super) fn parse_healthcheck(mut map: rhai::Map) -> Result<HealthcheckDef, Box<EvalAltResult>> {
    // spec: DEP#health-checks
    let kind_raw = map.remove("kind").ok_or_else(|| -> Box<EvalAltResult> {
        "healthcheck requires a `kind` field (\"command\")".into()
    })?;
    let kind_str = kind_raw.into_string().map_err(|t| -> Box<EvalAltResult> {
        format!("healthcheck `kind` must be a string, got {t}").into()
    })?;
    let kind = match kind_str.as_str() {
        // spec: DEP#command-checks
        "command" => HealthcheckKind::Command {
            cmd: take_command_cmd(&mut map)?,
        },
        "http" | "tcp" | "grpc" => {
            return Err(format!(
                "healthcheck kind '{kind_str}' is reserved for future use and not yet supported"
            )
            .into());
        }
        other => {
            return Err(format!("healthcheck `kind` must be \"command\"; got '{other}'").into());
        }
    };

    // spec: DEP#check-timing
    let interval_secs =
        take_check_secs(&mut map, "interval", HEALTHCHECK_DEFAULT_INTERVAL_SECS, 1)?;
    let timeout_secs = take_check_secs(&mut map, "timeout", HEALTHCHECK_DEFAULT_TIMEOUT_SECS, 1)?;
    let start_period_secs = take_check_secs(
        &mut map,
        "start_period",
        HEALTHCHECK_DEFAULT_START_PERIOD_SECS,
        0,
    )?;
    let retries = take_retries(&mut map)?;
    // spec: DEP#failure-response
    let on_failure = take_on_failure(&mut map)?;

    if !map.is_empty() {
        let mut extras: Vec<String> = map.keys().map(|k| k.to_string()).collect();
        extras.sort_unstable();
        return Err(format!(
            "healthcheck map contains unknown keys: {}; it takes kind, cmd, interval, timeout, \
             start_period, retries, on_failure",
            extras.join(", ")
        )
        .into());
    }

    Ok(HealthcheckDef {
        kind,
        interval_secs,
        timeout_secs,
        retries,
        start_period_secs,
        on_failure,
    })
}

// spec: CTR#container-interface
#[derive(Debug, Default, Clone)]
pub struct ContainerDef {
    pub image: Option<String>,
    pub command: Option<Vec<String>>,
    pub args: Option<Vec<String>>,
    pub env: Vec<EnvVar>,
    pub volume_mounts: BTreeMap<PathBuf, VolumeMount>,
    pub on_exit: Option<OnExit>,
    /// The memory limit, in bytes.
    pub memory: Option<i64>,
    pub cpus: Option<f64>,
    pub extra_caps: Vec<String>,
    pub writable_rootfs: bool,
    pub pids_limit: Option<u32>,
    pub workdir: Option<String>,
    /// User (and optional group) the container process runs as, as podman's
    /// `--user` accepts it. Running as a non-root user directly avoids relying
    /// on an image entrypoint to drop privileges itself, which `no-new-privileges`
    /// prevents some tools from doing.
    pub user: Option<String>,
    pub healthcheck: Option<HealthcheckDef>,
    /// Signal sent to the container's PID 1 when systemd stops the unit. When
    /// unset, podman/systemd defaults apply (typically SIGTERM forwarded
    /// directly). Stateful workloads (postgres, etcd) often need SIGINT or
    /// SIGQUIT for fast shutdown rather than SIGTERM's "smart shutdown" wait.
    pub stop_signal: Option<String>,
    /// Seconds systemd waits between sending the stop signal and SIGKILL.
    /// Maps to `TimeoutStopSec` on the transient unit. Defaults to systemd's
    /// own default (90s) when unset.
    pub stop_timeout_secs: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct HealthcheckDef {
    pub kind: HealthcheckKind,
    pub interval_secs: u64,
    pub timeout_secs: u64,
    pub retries: u32,
    pub start_period_secs: u64,
    pub on_failure: HealthcheckOnFailure,
}

#[derive(Debug, Clone)]
pub enum HealthcheckKind {
    Command { cmd: Vec<String> },
    // Reserved for future expansion: Http, Tcp, Grpc. Runtime currently
    // rejects any kind other than Command at BSL-evaluation time.
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthcheckOnFailure {
    /// Reconciler-managed swap-then-retire. Default. The runtime spawns a
    /// replacement instance, lets the unhealthy original keep serving until
    /// the replacement is healthy, then retires the original. If the
    /// replacement also fails, the runtime files a hard fault and stops
    /// attempting further replacements.
    Replace,
    /// No automatic replacement. Routing still gates on health, but recovery
    /// is operator-driven.
    Monitor,
}

impl HealthcheckOnFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Monitor => "monitor",
        }
    }
}

const HEALTHCHECK_DEFAULT_INTERVAL_SECS: u64 = 30;
const HEALTHCHECK_DEFAULT_TIMEOUT_SECS: u64 = 30;
const HEALTHCHECK_DEFAULT_RETRIES: u32 = 3;
const HEALTHCHECK_DEFAULT_START_PERIOD_SECS: u64 = 0;

#[derive(Debug, Clone)]
pub enum VolumeMount {
    Volume(Volume),
    ExternalVolume(ExternalVolume),
}

impl ContainerDef {
    pub(super) fn mixin<T: Clone + Freezable + 'static>(
        builder: &mut TypeBuilder<T>,
        ext: impl Fn(&mut T) -> Holder<Self> + Copy + 'static,
        _resource: impl Fn(&mut T) -> ResourceId + Copy + 'static,
    ) {
        // spec: CTR#image
        // spec: BSL#builders
        // Canonical builder method: takes `&mut T`, returns `this.clone()` so
        // calls chain. Every `with_fn` below this follows the same shape.
        builder.with_fn(
            "image",
            move |this: &mut T, image: &str| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                check_image_ref(image)?;
                ext(this).lock().image = Some(image.into());
                Ok(this.clone())
            },
        );

        // spec: CTR#command-and-arguments
        builder
            .with_fn(
                "command",
                move |this: &mut T, cmd: &str| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    ext(this).lock().command = Some(vec![cmd.into()]);
                    Ok(this.clone())
                },
            )
            .with_fn(
                "command",
                move |this: &mut T, entrypoint: Array| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    ext(this).lock().command =
                        Some(take_string_array("command", entrypoint.into())?);
                    Ok(this.clone())
                },
            );

        // spec: CTR#command-and-arguments
        builder
            .with_fn(
                "arg",
                move |this: &mut T, arg: &str| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    ext(this)
                        .lock()
                        .args
                        .get_or_insert_default()
                        .push(arg.into());
                    Ok(this.clone())
                },
            )
            .with_fn(
                "arg",
                move |this: &mut T, args: Array| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    let holder = ext(this);
                    let mut def = holder.lock();
                    let list = def.args.get_or_insert_default();
                    list.extend(take_string_array("arg", args.into())?);
                    Ok(this.clone())
                },
            );

        // spec: CTR#environment
        builder
            .with_fn(
                "env",
                move |this: &mut T, name: &str, value: &str| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    let var = EnvVar::new(name, value)
                        .map_err(|e| -> Box<EvalAltResult> { e.to_string().into() })?;
                    let holder = ext(this);
                    let mut def = holder.lock();
                    if let Some(pos) = def.env.iter().position(|ev| ev.name == *var.name.as_str()) {
                        def.env[pos] = var;
                    } else {
                        def.env.push(var);
                    }
                    Ok(this.clone())
                },
            )
            .with_fn(
                "env",
                move |this: &mut T, vars: Array| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    let holder = ext(this);
                    let mut def = holder.lock();
                    for (index, item) in vars.into_iter().enumerate() {
                        let map = take_map(&format!("env entry {index}"), item)?;
                        reject_unknown_keys(
                            &format!("env entry {index}"),
                            &map,
                            &["name", "value"],
                        )?;
                        let name = map
                            .get("name")
                            .cloned()
                            .map(|v| take_string("env name", v))
                            .transpose()?
                            .ok_or_else(|| -> Box<EvalAltResult> {
                                format!("env entry {index} is missing `name`").into()
                            })?;
                        let value = map
                            .get("value")
                            .cloned()
                            .map(|v| take_string("env value", v))
                            .transpose()?
                            .ok_or_else(|| -> Box<EvalAltResult> {
                                format!("env entry {index} is missing `value`").into()
                            })?;
                        let var = EnvVar::new(&name, &value)
                            .map_err(|e| -> Box<EvalAltResult> { e.to_string().into() })?;
                        if let Some(pos) =
                            def.env.iter().position(|ev| ev.name == *var.name.as_str())
                        {
                            def.env[pos] = var;
                        } else {
                            def.env.push(var);
                        }
                    }
                    Ok(this.clone())
                },
            );

        // spec: CTR#volume-mounts
        builder
            .with_fn(
                "mount",
                move |this: &mut T, path: &str, volume: Volume| -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    let mountpoint = canonical_mountpoint(path)?;
                    ext(this)
                        .lock()
                        .volume_mounts
                        .insert(mountpoint, VolumeMount::Volume(volume));
                    Ok(this.clone())
                },
            )
            .with_fn(
                "mount",
                move |this: &mut T,
                      path: &str,
                      volume: ExternalVolume|
                      -> Result<T, Box<EvalAltResult>> {
                    this.ensure_unfrozen()?;
                    let mountpoint = canonical_mountpoint(path)?;
                    ext(this)
                        .lock()
                        .volume_mounts
                        .insert(mountpoint, VolumeMount::ExternalVolume(volume));
                    Ok(this.clone())
                },
            );

        // spec: CTR#exit-strategy
        builder.with_fn(
            "on_exit",
            move |this: &mut T, strategy: OnExit| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                ext(this).lock().on_exit = Some(strategy);
                Ok(this.clone())
            },
        );

        // spec: CTR#resource-limits
        builder.with_fn(
            "memory",
            move |this: &mut T, limit: &str| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let bytes =
                    parse_quantity(limit).map_err(|e| format!("memory limit {limit:?}: {e}"))?;
                ext(this).lock().memory = Some(memory_limit(bytes)?);
                Ok(this.clone())
            },
        );
        // spec: CTR#resource-limits
        builder.with_fn(
            "memory",
            move |this: &mut T, bytes: i64| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                ext(this).lock().memory = Some(memory_limit(bytes)?);
                Ok(this.clone())
            },
        );

        // spec: CTR#resource-limits
        builder.with_fn(
            "cpus",
            move |this: &mut T, limit: f64| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                if limit <= 0.0 || !limit.is_finite() {
                    return Err(format!("cpus limit must be a positive number, got {limit}").into());
                }
                ext(this).lock().cpus = Some(limit);
                Ok(this.clone())
            },
        );

        // spec: CTR#privileges
        builder.with_fn(
            "cap_add",
            move |this: &mut T, cap: &str| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let normalised = validate_capability(cap)?;
                let holder = ext(this);
                let mut def = holder.lock();
                if !def.extra_caps.contains(&normalised) {
                    def.extra_caps.push(normalised);
                }
                Ok(this.clone())
            },
        );

        // spec: CTR#privileges
        builder.with_fn(
            "writable_rootfs",
            move |this: &mut T| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                ext(this).lock().writable_rootfs = true;
                Ok(this.clone())
            },
        );

        // spec: CTR#resource-limits
        builder.with_fn(
            "pids_limit",
            move |this: &mut T, limit: i64| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                ext(this).lock().pids_limit = Some(take_int_in_range::<u32>(
                    "pids_limit",
                    limit,
                    1..=i64::from(u32::MAX),
                )?);
                Ok(this.clone())
            },
        );

        // spec: CTR#working-directory
        builder.with_fn(
            "workdir",
            move |this: &mut T, path: String| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                if !path.starts_with('/') {
                    return Err(format!("workdir must be an absolute path, got '{path}'").into());
                }
                ext(this).lock().workdir = Some(path);
                Ok(this.clone())
            },
        );

        // spec: CTR#privileges
        builder.with_fn(
            "user",
            move |this: &mut T, spec: String| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                if spec.is_empty() {
                    return Err("user must not be empty".into());
                }
                if spec.chars().any(char::is_whitespace) {
                    return Err(format!("user must not contain whitespace, got '{spec}'").into());
                }
                check_numeric_ids_in_range(&spec)?;
                ext(this).lock().user = Some(spec);
                Ok(this.clone())
            },
        );

        // spec: CTR#stopping
        builder.with_fn(
            "stop_signal",
            move |this: &mut T, signal: String| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let normalised = normalise_signal(&signal)?;
                ext(this).lock().stop_signal = Some(normalised);
                Ok(this.clone())
            },
        );

        // spec: CTR#stopping
        builder.with_fn(
            "stop_timeout",
            move |this: &mut T, timeout: Dynamic| -> Result<T, Box<EvalAltResult>> {
                this.ensure_unfrozen()?;
                let secs = take_whole_secs(
                    "stop_timeout",
                    timeout,
                    Duration::from_secs(1),
                    Some(Duration::from_secs(u64::from(u32::MAX))),
                )?;
                let secs = u32::try_from(secs).map_err(|_| -> Box<EvalAltResult> {
                    format!("`stop_timeout` must be at most {} seconds", u32::MAX).into()
                })?;
                ext(this).lock().stop_timeout_secs = Some(secs);
                Ok(this.clone())
            },
        );
    }
}

/// The POSIX signals a container can be sent or ended by, named without the
/// `SIG` prefix, with the number each carries on the hosts containers run on.
const SIGNALS: &[(&str, i32)] = &[
    ("HUP", 1),
    ("INT", 2),
    ("QUIT", 3),
    ("ILL", 4),
    ("TRAP", 5),
    ("ABRT", 6),
    ("BUS", 7),
    ("FPE", 8),
    ("KILL", 9),
    ("USR1", 10),
    ("SEGV", 11),
    ("USR2", 12),
    ("PIPE", 13),
    ("ALRM", 14),
    ("TERM", 15),
    ("STKFLT", 16),
    ("CHLD", 17),
    ("CONT", 18),
    ("STOP", 19),
    ("TSTP", 20),
    ("TTIN", 21),
    ("TTOU", 22),
    ("URG", 23),
    ("XCPU", 24),
    ("XFSZ", 25),
    ("VTALRM", 26),
    ("PROF", 27),
    ("WINCH", 28),
    ("IO", 29),
    ("POLL", 29),
    ("PWR", 30),
    ("SYS", 31),
];

/// Validate and normalise a stop signal name. Accepts the canonical
/// uppercase `SIGFOO` form or its bare `FOO` shorthand; returns the
/// canonical `SIGFOO` form on success. Returns `None` for any
/// unrecognised name. Used by both the `stop_signal` BSL builder and
/// `rt.signal()` to keep signal name handling consistent across the
/// runtime.
pub fn canonicalise_signal_name(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let upper = trimmed.to_ascii_uppercase();
    let bare = upper.strip_prefix("SIG").unwrap_or(&upper);
    if !SIGNALS.iter().any(|(name, _)| *name == bare) {
        return None;
    }
    Some(format!("SIG{bare}"))
}

/// The number of the signal named `name`, in its canonical `SIGFOO` form or
/// as the bare `FOO`.
pub fn signal_number(name: &str) -> Option<i32> {
    let bare = name.strip_prefix("SIG").unwrap_or(name);
    SIGNALS
        .iter()
        .find(|(known, _)| *known == bare)
        .map(|&(_, number)| number)
}

/// The canonical `SIGFOO` name of the signal numbered `number`.
pub fn signal_name(number: i32) -> Option<String> {
    SIGNALS
        .iter()
        .find(|&&(_, known)| known == number)
        .map(|(name, _)| format!("SIG{name}"))
}

fn normalise_signal(input: &str) -> Result<String, Box<EvalAltResult>> {
    canonicalise_signal_name(input).ok_or_else(|| {
        format!(
            "stop_signal {input:?} is not a recognised POSIX signal name; expected something like \"SIGINT\" or \"INT\""
        )
        .into()
    })
}

#[cfg(test)]
mod tests;

/// Refuse a definition declaring a container whose image is never set.
// spec: CTR#image
pub(crate) fn check_images_declared(def: &super::app::AppDef) -> Result<(), String> {
    use super::resource::Resource;
    for (id, resource) in &def.resources {
        let (kind, has_image) = match resource {
            Resource::Deployment(d) => (
                "deployment",
                d.def.lock().pod.lock().container.lock().image.is_some(),
            ),
            Resource::Job(j) => (
                "job",
                j.def.lock().pod.lock().container.lock().image.is_some(),
            ),
            _ => continue,
        };
        if !has_image {
            return Err(format!(
                "{kind} '{}' declares a container with no image; call .image(...) on it",
                id.name
            ));
        }
    }
    Ok(())
}
