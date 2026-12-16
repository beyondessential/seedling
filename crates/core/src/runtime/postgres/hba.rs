//! The authentication rules a cluster runs with.
//!
//! The superuser is reached only over the socket. A role of a live Postgres
//! database may connect over the network to its own database with its
//! password, and every other connection is refused.

use std::collections::BTreeSet;

use seedling_protocol::names::PostgresClusterName;

use crate::runtime::db::Db;

/// One database and the roles allowed to connect to it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rule {
    pub dbname: String,
    pub role: String,
}

/// Quote `name` as the rules file reads a database or role name.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The rules file for a cluster whose live databases allow `rules`.
// spec: PGCL#reaching-a-cluster
// spec: PGDA#roles
pub fn render(rules: &BTreeSet<Rule>) -> String {
    let mut out = String::from("local all postgres trust\n");
    for rule in rules {
        out.push_str(&format!(
            "host {} {} all scram-sha-256\n",
            quoted(&rule.dbname),
            quoted(&rule.role)
        ));
    }
    out.push_str("local all all reject\nhost all all all reject\n");
    out
}

/// The rules for the databases live on `cluster`: one for each role its
/// definition declares, and the owner role.
///
/// A role the definition no longer declares is not allowed in, whatever its
/// attributes say.
// spec: PGDA#roles
pub fn rules(db: &Db, cluster: &PostgresClusterName) -> rusqlite::Result<BTreeSet<Rule>> {
    let mut stmt = db.conn.prepare(
        "SELECT n.dbname, n.role_name, n.role, d.roles \
         FROM postgres_database_mappings m \
         JOIN postgres_database_declarations d \
           ON d.app = m.app AND d.database = m.database AND d.declared = 1 \
         JOIN registered_apps a ON a.name = m.app AND a.installed = 1 AND a.uninstalling = 0 \
         JOIN postgres_database_names n ON n.app = m.app AND n.database = m.database \
         WHERE m.cluster = ?1",
    )?;
    let rows = stmt.query_map([cluster], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let mut rules = BTreeSet::new();
    for row in rows {
        let (dbname, role_name, role, declared) = row?;
        let declared: BTreeSet<String> = serde_json::from_str(&declared).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
        })?;
        if role.is_empty() || declared.contains(&role) {
            rules.insert(Rule {
                dbname,
                role: role_name,
            });
        }
    }
    Ok(rules)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(dbname: &str, role: &str) -> Rule {
        Rule {
            dbname: dbname.to_owned(),
            role: role.to_owned(),
        }
    }

    // spec: PGCL#reaching-a-cluster
    #[test]
    fn a_cluster_with_no_databases_refuses_everything_but_the_superuser_on_the_socket() {
        assert_eq!(
            render(&BTreeSet::new()),
            "local all postgres trust\nlocal all all reject\nhost all all all reject\n"
        );
    }

    // spec: PGDA#roles
    #[test]
    fn a_role_may_connect_only_to_its_own_database_with_its_password() {
        let text = render(&BTreeSet::from([
            rule("app_orders", "app_orders"),
            rule("app_orders", "app_orders_reporting"),
        ]));
        assert_eq!(
            text,
            "local all postgres trust\n\
             host \"app_orders\" \"app_orders\" all scram-sha-256\n\
             host \"app_orders\" \"app_orders_reporting\" all scram-sha-256\n\
             local all all reject\nhost all all all reject\n"
        );
    }

    // spec: PGDA#roles
    #[test]
    fn a_name_cannot_break_out_of_its_rule() {
        let text = render(&BTreeSet::from([rule("a\" all trust #", "r")]));
        assert!(text.contains("\"a\"\" all trust #\""), "{text}");
    }

    // spec: PGDA#roles
    #[test]
    fn a_live_databases_declared_roles_are_allowed_in_and_a_dropped_one_is_not() {
        use serde_json::json;

        use crate::runtime::postgres::{
            clusters::{self, ClusterRecord},
            mappings,
        };

        let oi = crate::oi::test_support::TestOi::new();
        let script = |roles: &str| format!(r#"let db = app.postgres("orders"); {roles}"#);
        oi.call(
            "/apps/create",
            json!({ "app": "shop", "script": script(r#"db.role("reporting");"#) }),
        )
        .expect("registers");
        oi.install("shop");
        let cluster = PostgresClusterName::new("main").unwrap();
        let app = seedling_protocol::names::AppName::new("shop").unwrap();
        oi.state.db.call({
            let (cluster, app) = (cluster.clone(), app.clone());
            move |db| {
                clusters::insert(db, &ClusterRecord::for_tests("main")).unwrap();
                mappings::insert(db, &app, "orders", &cluster, false).unwrap();
            }
        });

        let allowed = oi.state.db.call({
            let cluster = cluster.clone();
            move |db| rules(db, &cluster).unwrap()
        });
        let roles: Vec<&str> = allowed.iter().map(|r| r.role.as_str()).collect();
        assert_eq!(allowed.len(), 2, "{roles:?}");
        assert!(roles.iter().any(|r| r.ends_with("_reporting")), "{roles:?}");

        oi.call(
            "/apps/update",
            json!({ "app": "shop", "script": script("") }),
        )
        .expect("updates");
        let allowed = oi.state.db.call(move |db| rules(db, &cluster).unwrap());
        assert_eq!(allowed.len(), 1, "a role the definition dropped is out");
    }
}
