use rhai::{Dynamic, EvalAltResult, TypeBuilder};

use super::{super::backup, App};

pub(super) fn on_app(builder: &mut TypeBuilder<App>) {
    // spec: BKD#declaration
    builder.with_fn(
        "backup",
        |this: &mut App, backup_type: Dynamic| -> Result<backup::Backup, Box<EvalAltResult>> {
            let backup_type = backup::take_backup_type(backup_type)?;
            super::ensure_not_validating()?;
            super::ensure_not_in_action_closure("app.backup")?;
            this.def.rcu(|d| {
                let mut d = (**d).clone();
                d.backups.entry(backup_type.clone()).or_default();
                d
            });
            Ok(this.def.load().backups[&backup_type].clone())
        },
    );
}
