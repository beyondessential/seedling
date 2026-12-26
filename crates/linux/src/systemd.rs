use std::sync::Arc;

use seedling_core::{
    defs::container::signal_number,
    system::{
        BoxError, BoxFuture, ProcessManager,
        priority::AppStandings,
        types::{
            ActiveState, TransientRestart, TransientUnitSpec, UnitExit, UnitExitKind, UnitState,
            UnitSummary,
        },
        volume_store::ConfinedWriteError,
    },
};
use snafu::{IntoError, ResultExt, Snafu};
use zbus::{Array, Connection, OwnedObjectPath, Signature, Structure, Variant as Value};

use self::priority::SliceSpec;

pub mod priority;
mod slice_files;

const UNIT_DIR: &str = "/etc/systemd/system";

// spec: LINUX#restart-pacing
/// Seconds between a unit's exit and its next automatic restart.
const RESTART_DELAY_SECS: u64 = 5;
// spec: LINUX#restart-pacing
/// Width of the window the start limit counts starts in, in seconds.
const START_LIMIT_INTERVAL_SECS: u64 = 600;
// spec: LINUX#restart-pacing
/// Starts permitted within the window before systemd stops restarting a unit.
const START_LIMIT_BURST: u32 = 10;

// ---------------------------------------------------------------------------
// Internal error type
// ---------------------------------------------------------------------------

#[derive(Debug, Snafu)]
pub enum SystemdError {
    #[snafu(display("D-Bus error: {source}"))]
    DBus {
        #[snafu(source(from(zbus::Error, Box::new)))]
        source: Box<zbus::Error>,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("I/O error: {source}"))]
    Io {
        source: std::io::Error,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("D-Bus response has unexpected type: {message}"))]
    Protocol {
        message: String,
        backtrace: snafu::Backtrace,
    },
    #[snafu(display("invalid unit name: {name}"))]
    InvalidUnitName {
        name: String,
        backtrace: snafu::Backtrace,
    },
}

// ---------------------------------------------------------------------------
// Unit name validation
// ---------------------------------------------------------------------------

/// Reject unit names that could cause path traversal when joined with
/// `UNIT_DIR`, or that are not valid systemd unit names.
// TODO: use https://docs.rs/systemd/latest/systemd/unit/fn.escape_name.html
fn validate_unit_name(name: &str) -> Result<(), SystemdError> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name == "."
        || name == ".."
    {
        return Err(InvalidUnitNameSnafu {
            name: name.to_owned(),
        }
        .build());
    }

    const SUFFIXES: &[&str] = &[
        ".service",
        ".socket",
        ".target",
        ".mount",
        ".automount",
        ".swap",
        ".timer",
        ".path",
        ".slice",
        ".scope",
    ];
    if !SUFFIXES.iter().any(|s| name.ends_with(s)) {
        return Err(InvalidUnitNameSnafu {
            name: name.to_owned(),
        }
        .build());
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// D-Bus proxy — systemd Manager interface
// ---------------------------------------------------------------------------

#[derive(serde::Serialize, zbus::Type)]
struct UnitProperty<'a> {
    name: &'a str,
    value: Value<'a>,
}

#[derive(serde::Serialize, zbus::Type)]
struct AuxUnit<'a> {
    name: &'a str,
    properties: Vec<UnitProperty<'a>>,
}

#[derive(Debug, serde::Deserialize, zbus::Type)]
struct ListedUnit {
    name: String,

    // unused here, still needs to be present to deserialize correctly
    #[expect(dead_code, reason = "unused here")]
    description: String,
    #[expect(dead_code, reason = "unused here")]
    load_state: String,

    active_state: String,
    sub_state: String,

    #[expect(dead_code, reason = "unused here")]
    following: String,
    #[expect(dead_code, reason = "unused here")]
    unit_path: OwnedObjectPath,
    #[expect(dead_code, reason = "unused here")]
    job_id: u32,
    #[expect(dead_code, reason = "unused here")]
    job_type: String,
    #[expect(dead_code, reason = "unused here")]
    job_path: OwnedObjectPath,
}

#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1"
)]
trait Systemd1Manager {
    /// Start a transient unit. `properties` is `a(sv)` and `aux` is
    /// `a(sa(sv))`. Returns the D-Bus job object path.
    fn start_transient_unit(
        &self,
        name: &str,
        mode: &str,
        properties: Vec<UnitProperty<'_>>,
        aux: Vec<AuxUnit<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;

    fn stop_unit(&self, name: &str, mode: &str) -> zbus::Result<OwnedObjectPath>;

    /// Change properties of an existing unit. `runtime` true applies the change
    /// without writing a drop-in. Only properties the supervisor can act on
    /// live are accepted; exec-time settings are rejected.
    fn set_unit_properties(
        &self,
        name: &str,
        runtime: bool,
        properties: Vec<UnitProperty<'_>>,
    ) -> zbus::Result<()>;

    fn reset_failed_unit(&self, name: &str) -> zbus::Result<()>;

    fn start_unit(&self, name: &str, mode: &str) -> zbus::Result<OwnedObjectPath>;

    fn restart_unit(&self, name: &str, mode: &str) -> zbus::Result<OwnedObjectPath>;

    /// Returns whether the unit files say how to install them, and the links
    /// made or removed, as `(type, link, target)`.
    fn enable_unit_files(
        &self,
        files: &[&str],
        runtime: bool,
        force: bool,
    ) -> zbus::Result<(bool, Vec<(String, String, String)>)>;

    fn get_unit(&self, name: &str) -> zbus::Result<OwnedObjectPath>;

    fn reload(&self) -> zbus::Result<()>;

    /// `ListUnits` returns `a(ssssssouso)`.
    fn list_units(&self) -> zbus::Result<Vec<ListedUnit>>;
}

// ---------------------------------------------------------------------------
// D-Bus proxy — systemd Unit interface (for property reads)
// ---------------------------------------------------------------------------

#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Unit",
    default_service = "org.freedesktop.systemd1"
)]
trait Systemd1Unit {
    #[zbus(property)]
    fn active_state(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn sub_state(&self) -> zbus::Result<String>;
}

// ---------------------------------------------------------------------------
// D-Bus proxy — systemd Service interface (restart accounting)
// ---------------------------------------------------------------------------

/// Restart accounting lives on the `Service` interface, not the `Unit`
/// interface above, so it needs its own proxy against the same object path.
// spec: AUTO#restart-record
// spec: LINUX#exit-status
#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Service",
    default_service = "org.freedesktop.systemd1"
)]
trait Systemd1Service {
    #[zbus(property, name = "NRestarts")]
    fn n_restarts(&self) -> zbus::Result<u32>;

    /// Why the unit last ended: `success`, `exit-code`, `start-limit-hit` and
    /// so on.
    #[zbus(property, name = "Result")]
    fn result(&self) -> zbus::Result<String>;

    /// The main process's exit status, or the signal number that killed it,
    /// depending on `ExecMainCode`.
    #[zbus(property, name = "ExecMainStatus")]
    fn exec_main_status(&self) -> zbus::Result<i32>;

    /// A `siginfo_t` `si_code`: `CLD_EXITED` (1), `CLD_KILLED` (2) or
    /// `CLD_DUMPED` (3). Zero while the main process has not exited.
    #[zbus(property, name = "ExecMainCode")]
    fn exec_main_code(&self) -> zbus::Result<i32>;
}

/// `si_code` values reported by systemd for a unit's main process.
const CLD_EXITED: i32 = 1;
const CLD_KILLED: i32 = 2;
const CLD_DUMPED: i32 = 3;

fn parse_exec_main(code: i32, status: i32) -> Option<UnitExit> {
    let kind = match code {
        CLD_EXITED => UnitExitKind::Exited,
        CLD_KILLED => UnitExitKind::Signalled,
        CLD_DUMPED => UnitExitKind::Dumped,
        // Zero means the main process has not exited; anything else is a
        // si_code systemd does not use for this property.
        _ => return None,
    };
    Some(UnitExit { kind, code: status })
}

// ---------------------------------------------------------------------------
// SystemdManager
// ---------------------------------------------------------------------------

pub struct SystemdManager {
    conn: Arc<Connection>,
    /// The record of the slice unit files this runtime has written, in the data
    /// directory.
    slice_record: std::path::PathBuf,
}

/// The file in the data directory that records the slice unit files written.
const SLICE_RECORD: &str = "slice-units";

impl SystemdManager {
    /// Connect to the system D-Bus. Called once at startup.
    pub async fn connect(data_dir: &std::path::Path) -> Result<Self, SystemdError> {
        let conn = Connection::system().await.context(DBusSnafu)?;
        Ok(Self {
            conn: Arc::new(conn),
            slice_record: data_dir.join(SLICE_RECORD),
        })
    }

    #[tracing::instrument(skip_all, fields(unit = %spec.name))]
    async fn start_transient_impl(&self, spec: TransientUnitSpec) -> Result<(), SystemdError> {
        validate_unit_name(&spec.name)?;
        let proxy = Systemd1ManagerProxy::new(&self.conn)
            .await
            .context(DBusSnafu)?;

        let mut exec_start = spec.exec_start.clone();
        if exec_start.first().map(String::as_str) == Some("podman") {
            exec_start = crate::podman_run::for_this_host(&exec_start)
                .await
                .map_err(|message| ProtocolSnafu { message }.build())?;
        }
        let exec_value = build_exec_start(&exec_start)?;
        let restart = restart_str(spec.restart);

        let mut props = vec![
            UnitProperty {
                name: "Description",
                value: Value::from(spec.description.as_str()),
            },
            UnitProperty {
                name: "ExecStart",
                value: exec_value,
            },
            UnitProperty {
                name: "Restart",
                value: Value::from(restart),
            },
            UnitProperty {
                name: "StandardOutput",
                value: Value::from("journal"),
            },
            UnitProperty {
                name: "StandardError",
                value: Value::from("journal"),
            },
            // spec: LINUX#supervised-units
            // Garbage-collect the transient unit (and remove its file from
            // /run/systemd/transient/) once it is inactive with no pending
            // restart job. A failed unit stays loaded until the reconciler
            // has recorded its result and discards it, so a unit that went
            // away on its own is one whose result was success.
            UnitProperty {
                name: "CollectMode",
                value: Value::from("inactive"),
            },
        ];

        // spec: CTR#stopping
        // spec: LINUX#stopping
        // Override systemd's default SIGTERM stop signal so that workloads
        // whose semantics need a different signal (postgres → SIGINT for
        // fast shutdown rather than SIGTERM smart-shutdown that waits for
        // clients) get clean termination. The systemd D-Bus API takes
        // KillSignal as a signal number (int32), not the canonical name.
        if let Some(sig) = &spec.kill_signal {
            let n = signal_number(sig).ok_or_else(|| {
                ProtocolSnafu {
                    message: format!("unknown kill_signal {sig:?}"),
                }
                .build()
            })?;
            props.push(UnitProperty {
                name: "KillSignal",
                value: Value::from(n),
            });
        }
        // spec: CTR#stopping
        // spec: LINUX#stopping
        if let Some(secs) = spec.timeout_stop_secs {
            props.push(UnitProperty {
                name: "TimeoutStopUSec",
                value: Value::from(u64::from(secs) * 1_000_000),
            });
        }
        // spec: AUTO#restart-pacing
        // spec: LINUX#restart-pacing
        // Slow systemd's per-unit restart cadence so a crash-looping
        // container does not blow through the start-limit window in seconds.
        // The wide window means a slow-failing container (e.g. takes 30s to
        // crash) still gets multiple chances; the per-attempt delay means a
        // fast-failing container can't burn through the budget in a
        // heartbeat.
        props.push(UnitProperty {
            name: "RestartUSec",
            value: Value::from(RESTART_DELAY_SECS * 1_000_000),
        });
        props.push(UnitProperty {
            name: "StartLimitIntervalUSec",
            value: Value::from(START_LIMIT_INTERVAL_SECS * 1_000_000),
        });
        props.push(UnitProperty {
            name: "StartLimitBurst",
            value: Value::from(START_LIMIT_BURST),
        });
        // spec: LINUX#resource-control-groups
        // The unit joins the slice its standing resolves to; the slice itself
        // carries the CPU and I/O weights.
        let slice = priority::unit_slice(&spec.standing);
        validate_unit_name(&slice)?;
        props.push(UnitProperty {
            name: "Slice",
            value: Value::from(slice),
        });
        // spec: LINUX#supervised-units
        props.extend(accounting_properties());
        // spec: LINUX#kill-order
        // Set here rather than adjusted later because the supervisor applies it
        // when it spawns the process and cannot change it afterwards.
        props.push(UnitProperty {
            name: "OOMScoreAdjust",
            value: Value::from(priority::unit_oom_score_adjust(&spec.standing)),
        });
        // spec: ACTU#container-logs
        // spec: LINUX#logs
        if !spec.log_extra_fields.is_empty() {
            let ay_sig = Signature::try_from("ay").map_err(|e| {
                ProtocolSnafu {
                    message: format!("building 'ay' signature: {e}"),
                }
                .build()
            })?;
            let mut outer = Array::new(&ay_sig);
            for (key, val) in &spec.log_extra_fields {
                let field = format!("{key}={val}");
                let y_sig = Signature::try_from("y").map_err(|e| {
                    ProtocolSnafu {
                        message: format!("building 'y' signature: {e}"),
                    }
                    .build()
                })?;
                let mut bytes = Array::new(&y_sig);
                for &b in field.as_bytes() {
                    bytes.append(Value::U8(b)).map_err(|e| {
                        ProtocolSnafu {
                            message: format!("appending LogExtraFields byte: {e}"),
                        }
                        .build()
                    })?;
                }
                outer.append(Value::Array(bytes)).map_err(|e| {
                    ProtocolSnafu {
                        message: format!("appending LogExtraFields entry: {e}"),
                    }
                    .build()
                })?;
            }
            props.push(UnitProperty {
                name: "LogExtraFields",
                value: Value::Array(outer),
            });
        }

        let aux: Vec<AuxUnit<'_>> = vec![];

        proxy
            .start_transient_unit(&spec.name, "fail", props, aux)
            .await
            .context(DBusSnafu)?;

        Ok(())
    }

    /// Unit-file text for a slice. The weight lives here so it survives a
    /// supervisor restart; it is also pushed live when it changes.
    fn slice_unit_content(spec: &SliceSpec) -> String {
        let mut content = format!(
            "[Unit]\nDescription={}\n\n[Slice]\nCPUWeight={}\nIOWeight={}\n",
            spec.description, spec.weight, spec.weight
        );
        // spec: PGCL#resource-parts
        if let Some(memory) = spec.memory {
            content.push_str(&format!(
                "MemoryLow={}\nMemoryHigh={}\n",
                memory.low, memory.high
            ));
        }
        content
    }

    /// Whether `name` has the shape of a slice this runtime names.
    ///
    /// The unit directory is shared with the operator and with every other
    /// package on the host, so this only vets the names the runtime writes; the
    /// names it may remove are the ones it recorded writing.
    // spec: PRIO#resource-control-groups
    // spec: LINUX#resource-control-groups
    fn is_owned_slice(name: &str) -> bool {
        name.starts_with("seedling-") && name.ends_with(".slice")
    }

    // spec: PRIO#resource-control-groups
    // spec: LINUX#resource-control-groups
    /// Bring the set of owned slices on this host into line with `desired`.
    ///
    /// What is written is decided by comparing against the files that are
    /// actually there. That is what makes the first pass after a restart free:
    /// the files already match, so nothing is written, the supervisor is not
    /// asked to re-read its units, and no slice is contacted over the bus. The
    /// record of what was written is kept in the data directory, so a slice left
    /// behind by an app that went away while this process was not running is
    /// still collected, and a file the runtime did not write never is.
    ///
    /// `prune` is false when the caller could not account for every app, so a
    /// short desired set never unlinks a live app's slice.
    async fn sync_slices_impl(
        &self,
        desired: Vec<SliceSpec>,
        prune: bool,
    ) -> Result<(), SystemdError> {
        for spec in &desired {
            validate_unit_name(&spec.name)?;
            if !Self::is_owned_slice(&spec.name) {
                return Err(InvalidUnitNameSnafu {
                    name: spec.name.clone(),
                }
                .build());
            }
        }

        // Unlink rather than stop. Stopping a slice stops every unit still
        // inside it, which would kill running workloads outright, bypassing
        // their stop signal and timeout. Unlinking releases an empty slice and
        // leaves a slice that still has members running.
        let changes = slice_files::sync_files(
            std::path::Path::new(UNIT_DIR),
            &self.slice_record,
            &desired,
            prune,
            Self::slice_unit_content,
        )
        .await?;

        if changes.written.is_empty() && !changes.removed {
            return Ok(());
        }
        self.daemon_reload_impl().await?;

        let proxy = Systemd1ManagerProxy::new(&self.conn)
            .await
            .context(DBusSnafu)?;
        for spec in desired.iter().filter(|s| changes.written.contains(&s.name)) {
            proxy
                .start_unit(&spec.name, "replace")
                .await
                .context(DBusSnafu)?;
            // spec: PRIO#priority-setting
            // Pushed to the live group as well as written to the file, so an
            // app priority change reweights the workloads already running
            // rather than waiting for them to restart.
            proxy
                .set_unit_properties(
                    &spec.name,
                    true,
                    vec![
                        UnitProperty {
                            name: "CPUWeight",
                            value: Value::from(spec.weight),
                        },
                        UnitProperty {
                            name: "IOWeight",
                            value: Value::from(spec.weight),
                        },
                        // spec: PGCL#applying-settings
                        // A cluster's reservation follows its part without a
                        // restart; a slice reserving nothing is put back to
                        // the defaults.
                        UnitProperty {
                            name: "MemoryLow",
                            value: Value::from(spec.memory.map_or(0, |m| m.low)),
                        },
                        UnitProperty {
                            name: "MemoryHigh",
                            value: Value::from(spec.memory.map_or(u64::MAX, |m| m.high)),
                        },
                    ],
                )
                .await
                .context(DBusSnafu)?;
        }
        Ok(())
    }

    #[tracing::instrument(skip_all, fields(%name))]
    async fn stop_unit_impl(&self, name: &str) -> Result<(), SystemdError> {
        validate_unit_name(name)?;
        let proxy = Systemd1ManagerProxy::new(&self.conn)
            .await
            .context(DBusSnafu)?;
        match proxy.stop_unit(name, "replace").await {
            Ok(_) => Ok(()),
            Err(e) => {
                let msg = e.to_string().to_lowercase();
                if msg.contains("no such unit") || msg.contains("not loaded") {
                    Ok(())
                } else {
                    Err(DBusSnafu.into_error(e))
                }
            }
        }
    }

    async fn reset_failed_unit_impl(&self, name: &str) -> Result<(), SystemdError> {
        validate_unit_name(name)?;
        let proxy = Systemd1ManagerProxy::new(&self.conn)
            .await
            .context(DBusSnafu)?;
        match proxy.reset_failed_unit(name).await {
            Ok(()) => Ok(()),
            Err(e) => {
                let msg = e.to_string().to_lowercase();
                if msg.contains("no such unit") || msg.contains("not loaded") {
                    Ok(())
                } else {
                    Err(DBusSnafu.into_error(e))
                }
            }
        }
    }

    async fn unit_state_impl(&self, name: &str) -> Result<Option<UnitState>, SystemdError> {
        validate_unit_name(name)?;
        let proxy = Systemd1ManagerProxy::new(&self.conn)
            .await
            .context(DBusSnafu)?;

        let unit_path = match proxy.get_unit(name).await {
            Ok(p) => p,
            Err(e) => {
                let msg = e.to_string().to_lowercase();
                if msg.contains("no such unit") || msg.contains("not loaded") {
                    return Ok(None);
                }
                return Err(DBusSnafu.into_error(e));
            }
        };

        let unit_proxy = Systemd1UnitProxy::builder(&self.conn)
            .destination("org.freedesktop.systemd1")
            .path(unit_path.clone())
            .build()
            .await
            .context(DBusSnafu)?;

        let active = unit_proxy.active_state().await.context(DBusSnafu)?;
        let sub = unit_proxy.sub_state().await.context(DBusSnafu)?;

        // spec: AUTO#restart-record
        // spec: LINUX#exit-status
        // Two extra property reads on a path already fetching ActiveState and
        // SubState per instance. Failures are not fatal: the Service interface
        // only exists on .service units, and a unit that vanished between the
        // GetUnit call and here should still report the state we did read.
        let (restarts, last_exit, result) = match self.service_accounting(&unit_path).await {
            Ok(v) => v,
            Err(e) => {
                tracing::debug!(unit = %name, error = %e, "systemd: no restart accounting for unit");
                (None, None, None)
            }
        };

        Ok(Some(UnitState {
            active: parse_active_state(&active),
            sub,
            result,
            restarts,
            last_exit,
        }))
    }

    /// Read `NRestarts` and the last exit from the `Service` interface.
    async fn service_accounting(
        &self,
        unit_path: &OwnedObjectPath,
    ) -> Result<(Option<u32>, Option<UnitExit>, Option<String>), SystemdError> {
        let proxy = Systemd1ServiceProxy::builder(&self.conn)
            .destination("org.freedesktop.systemd1")
            .path(unit_path.clone())
            .build()
            .await
            .context(DBusSnafu)?;

        let restarts = proxy.n_restarts().await.context(DBusSnafu)?;
        let result = proxy.result().await.context(DBusSnafu)?;
        // The exit properties are best-effort on top of the counter: a unit
        // whose main process has not exited reports ExecMainCode 0, which
        // parse_exec_main turns into None.
        let last_exit = match (proxy.exec_main_code().await, proxy.exec_main_status().await) {
            (Ok(code), Ok(status)) => parse_exec_main(code, status),
            _ => None,
        };
        Ok((Some(restarts), last_exit, Some(result)))
    }

    async fn list_units_impl(&self, prefix: &str) -> Result<Vec<UnitSummary>, SystemdError> {
        let proxy = Systemd1ManagerProxy::new(&self.conn)
            .await
            .context(DBusSnafu)?;

        let raw = proxy.list_units().await.context(DBusSnafu)?;

        let result = raw
            .into_iter()
            .filter(|u| u.name.starts_with(prefix))
            .map(|u| UnitSummary {
                name: u.name,
                state: UnitState {
                    active: parse_active_state(&u.active_state),
                    sub: u.sub_state,
                    // ListUnits carries no per-unit properties; callers that
                    // need restart accounting go through unit_state.
                    ..Default::default()
                },
            })
            .collect();

        Ok(result)
    }

    async fn write_unit_impl(&self, name: &str, content: &str) -> Result<bool, SystemdError> {
        validate_unit_name(name)?;
        let path = std::path::Path::new(UNIT_DIR).join(name);
        match tokio::fs::read(&path).await {
            Ok(held) if held == content.as_bytes() => return Ok(false),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(IoSnafu.into_error(e)),
        }
        crate::confined::write_async(
            std::path::Path::new(UNIT_DIR),
            name,
            content.as_bytes(),
            None,
        )
        .await
        .map_err(|e| match e {
            ConfinedWriteError::Io { source, .. } => IoSnafu.into_error(source),
            ConfinedWriteError::Escape { .. } => InvalidUnitNameSnafu {
                name: name.to_owned(),
            }
            .build(),
        })?;
        Ok(true)
    }

    async fn enable_unit_impl(&self, name: &str) -> Result<bool, SystemdError> {
        validate_unit_name(name)?;
        let proxy = Systemd1ManagerProxy::new(&self.conn)
            .await
            .context(DBusSnafu)?;
        let (_, links) = proxy
            .enable_unit_files(&[name], false, false)
            .await
            .context(DBusSnafu)?;
        Ok(!links.is_empty())
    }

    async fn remove_unit_impl(&self, name: &str) -> Result<(), SystemdError> {
        validate_unit_name(name)?;
        let path = std::path::Path::new(UNIT_DIR).join(name);
        match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(IoSnafu.into_error(e)),
        }
    }

    async fn daemon_reload_impl(&self) -> Result<(), SystemdError> {
        let proxy = Systemd1ManagerProxy::new(&self.conn)
            .await
            .context(DBusSnafu)?;
        proxy.reload().await.context(DBusSnafu)?;
        Ok(())
    }

    async fn start_unit_impl(&self, name: &str) -> Result<(), SystemdError> {
        validate_unit_name(name)?;
        let proxy = Systemd1ManagerProxy::new(&self.conn)
            .await
            .context(DBusSnafu)?;
        proxy.start_unit(name, "replace").await.context(DBusSnafu)?;
        Ok(())
    }

    async fn restart_unit_impl(&self, name: &str) -> Result<(), SystemdError> {
        validate_unit_name(name)?;
        let proxy = Systemd1ManagerProxy::new(&self.conn)
            .await
            .context(DBusSnafu)?;
        proxy
            .restart_unit(name, "replace")
            .await
            .context(DBusSnafu)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn restart_str(r: TransientRestart) -> &'static str {
    match r {
        TransientRestart::No => "no",
        TransientRestart::OnFailure => "on-failure",
        TransientRestart::Always => "always",
    }
}

fn parse_active_state(s: &str) -> ActiveState {
    match s {
        "active" => ActiveState::Active,
        "activating" => ActiveState::Activating,
        "deactivating" => ActiveState::Deactivating,
        "failed" => ActiveState::Failed,
        _ => ActiveState::Inactive,
    }
}

/// Builds the `a(sasb)` value required for the `ExecStart` property in
/// `StartTransientUnit`. Each outer-array element is a struct:
/// `(executable_path: s, full_argv: as, ignore_exit_code: b)`.
///
/// Construction uses `Array` + `Value::from(tuple)` — the idiomatic zvariant
/// 5.x path for building complex variant values without a serde roundtrip.
fn build_exec_start(exec_start: &[String]) -> Result<Value<'static>, SystemdError> {
    let path = exec_start.first().cloned().unwrap_or_default();

    // Inner array of strings: as
    let s_sig = Signature::try_from("s").map_err(|e| {
        ProtocolSnafu {
            message: format!("building 's' signature: {e}"),
        }
        .build()
    })?;
    let mut argv_arr = Array::new(&s_sig);
    for s in exec_start {
        argv_arr.append(Value::from(s.clone())).map_err(|e| {
            ProtocolSnafu {
                message: format!("appending argv element: {e}"),
            }
            .build()
        })?;
    }

    // Build one (sasb) struct entry. We must use append_field (which pushes the
    // Value directly) rather than add_field (which routes through Value::new and
    // wraps any Value<'_> as a variant because Value::SIGNATURE == "v").
    let entry = Value::Structure(
        Structure::builder()
            .append_field(Value::from(path))
            .append_field(Value::Array(argv_arr))
            .append_field(Value::from(false))
            .build()
            .map_err(|e| {
                ProtocolSnafu {
                    message: format!("building ExecStart entry: {e}"),
                }
                .build()
            })?,
    );

    // Outer a(sasb) array
    let entry_sig = Signature::try_from("(sasb)").map_err(|e| {
        ProtocolSnafu {
            message: format!("building '(sasb)' signature: {e}"),
        }
        .build()
    })?;
    let mut outer = Array::new(&entry_sig);
    outer.append(entry).map_err(|e| {
        ProtocolSnafu {
            message: format!("appending ExecStart entry: {e}"),
        }
        .build()
    })?;

    Ok(Value::Array(outer))
}

// ---------------------------------------------------------------------------
// ProcessManager impl
// ---------------------------------------------------------------------------

impl ProcessManager for SystemdManager {
    fn start_transient<'a>(
        &'a self,
        spec: TransientUnitSpec,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move { self.start_transient_impl(spec).await.map_err(Into::into) })
    }

    fn stop_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move { self.stop_unit_impl(name).await.map_err(Into::into) })
    }

    fn sync_groups<'a>(
        &'a self,
        apps: Vec<AppStandings>,
        prune: bool,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        let desired = priority::desired_slices(&apps).into_values().collect();
        Box::pin(async move {
            self.sync_slices_impl(desired, prune)
                .await
                .map_err(Into::into)
        })
    }

    fn reset_failed_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move { self.reset_failed_unit_impl(name).await.map_err(Into::into) })
    }

    fn unit_state<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<UnitState>, BoxError>> {
        Box::pin(async move { self.unit_state_impl(name).await.map_err(Into::into) })
    }

    fn list_units<'a>(
        &'a self,
        prefix: &'a str,
    ) -> BoxFuture<'a, Result<Vec<UnitSummary>, BoxError>> {
        Box::pin(async move { self.list_units_impl(prefix).await.map_err(Into::into) })
    }

    fn write_unit<'a>(
        &'a self,
        name: &'a str,
        content: &'a str,
    ) -> BoxFuture<'a, Result<bool, BoxError>> {
        Box::pin(async move {
            self.write_unit_impl(name, content)
                .await
                .map_err(Into::into)
        })
    }

    fn enable_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<bool, BoxError>> {
        Box::pin(async move { self.enable_unit_impl(name).await.map_err(Into::into) })
    }

    fn remove_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move { self.remove_unit_impl(name).await.map_err(Into::into) })
    }

    fn daemon_reload<'a>(&'a self) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move { self.daemon_reload_impl().await.map_err(Into::into) })
    }

    fn start_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move { self.start_unit_impl(name).await.map_err(Into::into) })
    }

    fn restart_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        Box::pin(async move { self.restart_unit_impl(name).await.map_err(Into::into) })
    }
}

/// The properties that make a unit's group report the use the app metrics
/// read. `IOAccounting` defaults off, and without it the group has no
/// `io.stat`.
fn accounting_properties() -> [UnitProperty<'static>; 3] {
    ["CPUAccounting", "MemoryAccounting", "IOAccounting"].map(|name| UnitProperty {
        name,
        value: Value::from(true),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        UnitExit, UnitExitKind, accounting_properties, parse_exec_main, validate_unit_name,
    };

    // spec: LINUX#supervised-units
    #[test]
    fn a_transient_unit_asks_for_cpu_memory_and_io_accounting() {
        let names: Vec<_> = accounting_properties().iter().map(|p| p.name).collect();
        assert_eq!(names, ["CPUAccounting", "MemoryAccounting", "IOAccounting"]);
    }

    // spec: PGCL#resource-parts
    #[test]
    fn a_reserving_slice_carries_its_memory_limits() {
        use super::{SystemdManager, priority::SliceSpec};
        use seedling_core::runtime::postgres::tuner::MemoryReservation;
        let mut spec = SliceSpec {
            name: "seedling-_postgres.main.slice".to_owned(),
            description: "seedling app _postgres/main".to_owned(),
            weight: 400,
            memory: None,
        };
        assert!(!SystemdManager::slice_unit_content(&spec).contains("Memory"));
        spec.memory = Some(MemoryReservation {
            low: 1024,
            high: 2048,
        });
        let content = SystemdManager::slice_unit_content(&spec);
        assert!(content.contains("MemoryLow=1024\n"));
        assert!(content.contains("MemoryHigh=2048\n"));
    }

    // spec: AUTO#restart-record
    // spec: LINUX#exit-status
    #[test]
    fn exec_main_maps_si_codes_to_exit_kinds() {
        assert_eq!(
            parse_exec_main(1, 137),
            Some(UnitExit {
                kind: UnitExitKind::Exited,
                code: 137
            })
        );
        assert_eq!(
            parse_exec_main(2, 9),
            Some(UnitExit {
                kind: UnitExitKind::Signalled,
                code: 9
            })
        );
        assert_eq!(
            parse_exec_main(3, 11),
            Some(UnitExit {
                kind: UnitExitKind::Dumped,
                code: 11
            })
        );
    }

    // spec: AUTO#restart-record
    // spec: LINUX#exit-status
    #[test]
    fn exec_main_is_absent_while_the_main_process_lives() {
        assert_eq!(parse_exec_main(0, 0), None);
    }

    #[test]
    fn accepts_valid_service() {
        validate_unit_name("seedling-myapp-web.service").unwrap();
    }

    #[test]
    fn accepts_valid_timer() {
        validate_unit_name("backup.timer").unwrap();
    }

    #[test]
    fn accepts_valid_socket() {
        validate_unit_name("my-app.socket").unwrap();
    }

    #[test]
    fn accepts_valid_scope() {
        validate_unit_name("session-42.scope").unwrap();
    }

    #[test]
    fn rejects_empty() {
        validate_unit_name("").unwrap_err();
    }

    #[test]
    fn rejects_slash() {
        validate_unit_name("../etc/cron.d/evil.service").unwrap_err();
    }

    #[test]
    fn rejects_backslash() {
        validate_unit_name("foo\\bar.service").unwrap_err();
    }

    #[test]
    fn rejects_null_byte() {
        validate_unit_name("foo\0bar.service").unwrap_err();
    }

    #[test]
    fn rejects_dot() {
        validate_unit_name(".").unwrap_err();
    }

    #[test]
    fn rejects_dotdot() {
        validate_unit_name("..").unwrap_err();
    }

    #[test]
    fn rejects_no_suffix() {
        validate_unit_name("seedling-web").unwrap_err();
    }

    #[test]
    fn rejects_path_traversal_relative() {
        validate_unit_name("../../tmp/evil.service").unwrap_err();
    }

    #[test]
    fn rejects_absolute_path() {
        validate_unit_name("/etc/systemd/system/evil.service").unwrap_err();
    }
}
