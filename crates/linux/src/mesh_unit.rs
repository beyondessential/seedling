//! The mesh process as a unit of its own, which runs whether or not the daemon
//! does.

use std::{
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::Arc,
};

use futures_util::FutureExt;
use seedling_core::{
    runtime::mesh::{
        MeshProcess,
        control::{AskError, DIRECTORY, Request, SOCKET},
    },
    system::{BoxError, BoxFuture, ProcessManager, types::ActiveState},
};
use serde_json::Value;

use crate::{
    mesh_control,
    systemd::priority::{INFRA_OOM_SCORE_ADJUST, INFRA_SLICE},
};

// spec: LINUX#mesh-process
pub const UNIT: &str = "seedling-mesh.service";

/// The program, which is installed beside the daemon's.
const PROGRAM: &str = "seedling-mesh";

/// Runs the mesh process that is installed beside this program.
pub struct MeshUnit {
    units: Arc<dyn ProcessManager>,
    program: PathBuf,
    data_dir: PathBuf,
    directory: PathBuf,
    /// Shared by whoever is starting it, so that they take turns.
    starting: tokio::sync::Mutex<()>,
}

impl MeshUnit {
    pub fn new(units: Arc<dyn ProcessManager>, data_dir: &Path) -> io::Result<Self> {
        // Known at the start, since an upgrade moves this program from under
        // its own name while it runs.
        let program = std::env::current_exe()?.with_file_name(PROGRAM);
        Self::of(units, program, std::path::absolute(data_dir)?)
    }

    fn of(units: Arc<dyn ProcessManager>, program: PathBuf, data_dir: PathBuf) -> io::Result<Self> {
        Ok(Self {
            units,
            program,
            directory: data_dir.join(DIRECTORY),
            data_dir,
            starting: tokio::sync::Mutex::default(),
        })
    }

    /// Have the unit be what this version has it be, and start with the host.
    async fn install(&self) -> Result<(), BoxError> {
        if !self.program.is_file() {
            return Err(format!("{} is not installed", self.program.display()).into());
        }
        // The unit is let write nowhere else, so this has to be there first.
        let mut directory = std::fs::DirBuilder::new();
        directory
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)?;
        let written = self.units.write_unit(UNIT, &self.content()?).await?;
        let enabled = self.units.enable_unit(UNIT).await?;
        if written || enabled {
            self.units.daemon_reload().await?;
        }
        Ok(())
    }

    /// The unit's file. Nothing in it names the daemon's unit, since stopping
    /// that one must leave this one running.
    // spec: LINUX#mesh-process
    // spec: LINUX#resource-control-groups
    // spec: LINUX#kill-order
    fn content(&self) -> Result<String, BoxError> {
        // Variables are taken for such in a command alone.
        let program = quoted(&self.program)?.replace('$', "$$");
        let data_dir = quoted(&self.data_dir)?.replace('$', "$$");
        let directory = quoted(&self.directory)?;
        Ok(format!(
            "\
# Written by the Seedling daemon, which writes it again if it is changed.
[Unit]
Description=Seedling mesh process
Documentation=https://github.com/beyondessential/seedling
After=network.target
StartLimitIntervalSec=0

[Service]
Type=exec
ExecStart={program} --data-dir {data_dir}
Restart=always
RestartSec=5
Slice={INFRA_SLICE}
OOMScoreAdjust={INFRA_OOM_SCORE_ADJUST}
LogExtraFields=SEEDLING_INFRA=mesh
CapabilityBoundingSet=CAP_DAC_OVERRIDE CAP_NET_RAW
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=read-only
ReadWritePaths={directory}
PrivateTmp=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
RestrictNamespaces=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
SystemCallArchitectures=native

[Install]
WantedBy=multi-user.target
"
        ))
    }
}

/// A path as a unit file takes one.
fn quoted(path: &Path) -> Result<String, BoxError> {
    let text = path
        .to_str()
        .filter(|text| !text.contains(char::is_control))
        .ok_or_else(|| format!("{} cannot go in a unit file", path.display()))?;
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => quoted.extend(['\\', c]),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    Ok(quoted)
}

impl MeshProcess for MeshUnit {
    fn start(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        async {
            let _starting = self.starting.lock().await;
            self.install().await?;
            self.units.start_unit(UNIT).await
        }
        .boxed()
    }

    fn replace(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        async {
            let _starting = self.starting.lock().await;
            self.install().await?;
            self.units.restart_unit(UNIT).await
        }
        .boxed()
    }

    fn installed(&self) -> BoxFuture<'_, Result<String, BoxError>> {
        async {
            let mut program = tokio::process::Command::new(&self.program);
            let said = program.arg("--version").kill_on_drop(true).output();
            let said = tokio::time::timeout(std::time::Duration::from_secs(10), said).await??;
            let said = std::str::from_utf8(&said.stdout)?;
            let version = said.trim().strip_prefix(PROGRAM).map(str::trim);
            version
                .filter(|version| !version.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| format!("{} does not say", self.program.display()).into())
        }
        .boxed()
    }

    fn runs(&self) -> BoxFuture<'_, Result<bool, BoxError>> {
        async {
            let unit = self.units.unit_state(UNIT).await?;
            // One that ended and is about to be started again isn't running.
            Ok(unit.is_some_and(|unit| {
                matches!(unit.active, ActiveState::Active | ActiveState::Deactivating)
            }))
        }
        .boxed()
    }

    fn ask<'a>(&'a self, request: &'a Request) -> BoxFuture<'a, Result<Value, AskError>> {
        async { mesh_control::ask(&self.directory.join(SOCKET), request).await }.boxed()
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use seedling_core::system::stub::{StubContainerRuntime, StubProcessManager};

    use super::*;

    fn unit(dir: &Path) -> (Arc<StubProcessManager>, MeshUnit) {
        let containers = Arc::new(StubContainerRuntime::new(dir.join("stub")));
        let units = Arc::new(StubProcessManager::new(containers));
        let program = dir.join("a \"100%\" dir").join(PROGRAM);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        let unit = MeshUnit::of(units.clone(), program, dir.join("data")).unwrap();
        (units, unit)
    }

    // spec: LINUX#mesh-process
    #[tokio::test]
    async fn the_unit_is_written_and_started_once_there_is_a_program_to_run() {
        let dir = tempfile::tempdir().unwrap();
        let (units, unit) = unit(dir.path());
        let missing = unit.start().await.unwrap_err();
        assert!(missing.to_string().contains("is not installed"));
        assert!(!unit.runs().await.unwrap());

        let says = "#!/bin/sh\necho seedling-mesh 1.2.3\n";
        std::fs::write(&unit.program, says).unwrap();
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&unit.program, mode).unwrap();
        unit.start().await.unwrap();
        assert!(unit.runs().await.unwrap());
        // What is there already is left as it is.
        let content = unit.content().unwrap();
        assert!(!units.write_unit(UNIT, &content).await.unwrap());
        assert!(!units.enable_unit(UNIT).await.unwrap());
        assert!(content.contains("a \\\"100%%\\\" dir/seedling-mesh\" --data-dir"));
        for line in [
            "Slice=seedling-infra.slice",
            "LogExtraFields=SEEDLING_INFRA=mesh",
            "Restart=always",
            "WantedBy=multi-user.target",
        ] {
            assert!(content.lines().any(|held| held == line), "{line}");
        }
        assert!(!content.contains("seedling.service"));
        let made = std::fs::metadata(&unit.directory).unwrap();
        assert_eq!(made.permissions().mode() & 0o777, 0o700);

        // spec: STS#infrastructure-status
        assert_eq!(unit.installed().await.unwrap(), "1.2.3");
    }
}
