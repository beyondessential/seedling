use rhai::{EvalAltResult, TypeBuilder};

use crate::runtime::barrier::runtime::is_in_action_closure;

use super::super::{
    postgres::PostgresDatabase,
    resource::{Resource, ResourceId, ResourceKind, ResourceName},
};
use super::App;

pub(super) fn on_app(builder: &mut TypeBuilder<App>) {
    // spec: PGDB#declaration
    // spec: APP#named-resources
    builder.with_fn(
        "postgres",
        |this: &mut App, name: &str| -> Result<PostgresDatabase, Box<EvalAltResult>> {
            super::super::validate_name(name)?;
            super::ensure_not_validating()?;
            let rname = ResourceName::new(name.into());
            let id = ResourceId {
                kind: ResourceKind::PostgresDatabase,
                name: rname.clone(),
            };
            if is_in_action_closure() {
                return super::static_ref::<PostgresDatabase>(this, name);
            }
            this.def.rcu(|d| {
                let mut d = (**d).clone();
                d.resources.entry(id.clone()).or_insert_with(|| {
                    Resource::PostgresDatabase(PostgresDatabase::new(rname.clone()))
                });
                d
            });
            let def = this.def.load();
            match def.resources.get(&id) {
                Some(Resource::PostgresDatabase(db)) => Ok(db.clone()),
                _ => unreachable!(),
            }
        },
    );
}
