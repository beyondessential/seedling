//! The backups of its volumes a script declares, which the runtime runs
//! through Canopy.

use std::collections::BTreeSet;

use rhai::{CustomType, Dynamic, EvalAltResult, TypeBuilder};

use super::{
    Holder,
    app::{AppDef, ensure_not_in_action_closure, ensure_not_validating, is_valid_canopy_type},
    resource::{Resource, ResourceId, ResourceKind, ResourceName},
    take::take_string,
    volume::{ExternalVolume, Volume},
};
use crate::reserved;

/// What a backup covers, by the names the script declared.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupDef {
    pub volumes: BTreeSet<String>,
    pub external_volumes: BTreeSet<String>,
}

impl BackupDef {
    fn covers_nothing(&self) -> bool {
        self.volumes.is_empty() && self.external_volumes.is_empty()
    }
}

/// A backup an app declares of some of its volumes, held by its app under its
/// backup type.
// spec: BKD#declaration
#[derive(Debug, Clone, Default)]
pub struct Backup {
    pub def: Holder<BackupDef>,
}

/// The most characters a backup type has.
// spec: BKD#declaration
const MAX_TYPE_LENGTH: usize = 63;

/// The backup type a script's argument names, or the throw for one no app may
/// declare.
// spec: BKD#declaration
pub(super) fn take_backup_type(value: Dynamic) -> Result<String, Box<EvalAltResult>> {
    let backup_type = take_string("backup type", value)?;
    if !is_valid_canopy_type(&backup_type) {
        return Err(format!(
            "backup type {backup_type:?} must be lowercase letters and digits in \
             hyphen-separated segments, beginning with a letter"
        )
        .into());
    }
    if backup_type.chars().count() > MAX_TYPE_LENGTH {
        return Err(format!(
            "backup type {backup_type:?} is longer than {MAX_TYPE_LENGTH} characters"
        )
        .into());
    }
    reserved::check_backup_type(&backup_type).map_err(|err| format!("backup type {err}"))?;
    Ok(backup_type)
}

impl Backup {
    fn ensure_declaring() -> Result<(), Box<EvalAltResult>> {
        ensure_not_validating()?;
        ensure_not_in_action_closure("backup.volume")
    }
}

impl CustomType for Backup {
    fn build(mut builder: TypeBuilder<Self>) {
        builder
            .with_name("Backup")
            // spec: BKD#builder-methods
            .with_fn(
                "volume",
                |this: &mut Self, volume: Volume| -> Result<Self, Box<EvalAltResult>> {
                    Self::ensure_declaring()?;
                    let name = volume
                        .name
                        .as_ref()
                        .ok_or("a backup covers named volumes")?;
                    if volume.def.lock().tmpfs {
                        return Err(on_tmpfs(name.as_str()).into());
                    }
                    this.def.lock().volumes.insert(name.to_string());
                    Ok(this.clone())
                },
            )
            // spec: BKD#builder-methods
            .with_fn(
                "volume",
                |this: &mut Self, volume: ExternalVolume| -> Result<Self, Box<EvalAltResult>> {
                    Self::ensure_declaring()?;
                    this.def
                        .lock()
                        .external_volumes
                        .insert(volume.name.to_string());
                    Ok(this.clone())
                },
            );
    }
}

fn on_tmpfs(volume: &str) -> String {
    format!("volume {volume:?} is on tmpfs, which holds nothing a backup could restore")
}

/// Check that each backup a definition declares covers something it can back
/// up. A volume can be put on tmpfs after a backup was given it.
// spec: BKD#builder-methods
pub(super) fn check_backups(def: &AppDef) -> Result<(), String> {
    for (backup_type, backup) in &def.backups {
        let covered = backup.def.lock();
        if covered.covers_nothing() {
            return Err(format!("backup {backup_type:?} covers no volume"));
        }
        for name in &covered.volumes {
            let id = ResourceId {
                kind: ResourceKind::Volume,
                name: ResourceName::new(name.as_str().into()),
            };
            if let Some(Resource::Volume(volume)) = def.resources.get(&id)
                && volume.def.lock().tmpfs
            {
                return Err(format!("backup {backup_type:?}: {}", on_tmpfs(name)));
            }
        }
    }
    Ok(())
}
