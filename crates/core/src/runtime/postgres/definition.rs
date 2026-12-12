//! The definition every cluster runs, built into the runtime.

use std::sync::Arc;

use seedling_bundle::Bundle;

use super::{
    clusters::ClusterRecord,
    paths::{DATA_VOLUME, PORT, SOCKET_VOLUME},
};

/// Where the data volume is mounted in the cluster's container.
const DATA_MOUNT: &str = "/var/lib/postgresql/data";

/// Where the socket directory is mounted in the cluster's container.
pub const SOCKET_MOUNT: &str = "/run/postgresql";

/// The cluster's definition, with `@BASE_IMAGE@`, `@USER@`, `@ENTRY@` and the
/// mount and port placeholders filled from its record.
///
/// The data and the socket directory are external volumes the runtime binds
/// for every cluster, so the definition cannot reach any other storage and no
/// operator mapping can bind them.
const TEMPLATE: &str = r#"
app.description("Postgres cluster");

let postgres = app.service("postgres");
let data = app.external_volume("@DATA_VOLUME@");
let run = app.external_volume("@SOCKET_VOLUME@");

app.deployment("postgres")
    .image(@BASE_IMAGE@)
    .user(@USER@)
    .command(["/bin/sh", "-c", @ENTRY@])
    .tcp(@PORT@, postgres.port(@PORT@))
    .mount("@DATA_MOUNT@", data)
    .mount("@SOCKET_MOUNT@", run)
    .stop_signal("SIGINT")
    .stop_timeout("60s");
"#;

/// The entry script: initialise the data directory where it holds no cluster,
/// write the authentication rules, and run PostgreSQL with the settings the
/// runtime manages fixed on its command line.
///
/// The superuser is reached only over the socket, whose directory only the
/// runtime's own containers mount; every other connection is refused until a
/// database is mapped.
// spec: PGCL#reaching-a-cluster
const ENTRY: &str = r#"set -eu
export PATH="/usr/lib/postgresql/@MAJOR@/bin:$PATH"
pgdata=@DATA_MOUNT@/pgdata
if [ ! -s "$pgdata/PG_VERSION" ]; then
  initdb --pgdata="$pgdata" --username=postgres --encoding=UTF8 --locale=C \
    --locale-provider=builtin --builtin-locale=C.UTF-8 \
    --auth-local=trust --auth-host=reject
fi
cat > @DATA_MOUNT@/pg_hba.conf <<'HBA'
local all postgres trust
local all all reject
host all all all reject
HBA
exec postgres -D "$pgdata" \
  -c hba_file=@DATA_MOUNT@/pg_hba.conf \
  -c listen_addresses='*' \
  -c port=@PORT@ \
  -c unix_socket_directories=@SOCKET_MOUNT@ \
  -c password_encryption=scram-sha-256
"#;

fn quoted(s: &str) -> String {
    serde_json::to_string(s).expect("a string always serialises")
}

/// The script text of the definition for `record`.
pub fn script(record: &ClusterRecord) -> String {
    let entry = ENTRY
        .replace("@MAJOR@", &record.major.to_string())
        .replace("@DATA_MOUNT@", DATA_MOUNT)
        .replace("@SOCKET_MOUNT@", SOCKET_MOUNT)
        .replace("@PORT@", &PORT.to_string());
    TEMPLATE
        .replace("@DATA_VOLUME@", DATA_VOLUME)
        .replace("@SOCKET_VOLUME@", SOCKET_VOLUME)
        .replace("@BASE_IMAGE@", &quoted(&record.base_image))
        .replace("@USER@", &quoted(&format!("{}:{}", record.uid, record.gid)))
        .replace("@ENTRY@", &quoted(&entry))
        .replace("@DATA_MOUNT@", DATA_MOUNT)
        .replace("@SOCKET_MOUNT@", SOCKET_MOUNT)
        .replace("@PORT@", &PORT.to_string())
}

/// The bundle of the definition for `record`.
pub fn bundle(record: &ClusterRecord) -> Arc<Bundle> {
    Arc::new(
        Bundle::from_script(&script(record))
            .expect("the built-in cluster definition is a valid bundle"),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use seedling_protocol::names::PostgresClusterName;

    use super::*;
    use crate::defs::resource::Resource;

    fn record() -> ClusterRecord {
        ClusterRecord {
            name: PostgresClusterName::new("main").unwrap(),
            major: 18,
            base_image: "ghcr.io/cloudnative-pg/postgresql:18.1-minimal-trixie".to_owned(),
            uid: 26,
            gid: 26,
            budget_weight: 1.0,
            created_at: "2026-12-12T00:00:00Z".to_owned(),
        }
    }

    // spec: PGCL#cluster-workloads
    #[test]
    fn the_definition_evaluates_to_one_deployment_on_the_base_image() {
        let record = record();
        let bundle = bundle(&record);
        let (app, error) = crate::runtime::apps::evaluate(
            &record.key(),
            &bundle,
            &BTreeMap::new(),
            &crate::runtime::seeds::AppSeed::for_tests(),
            &crate::ScriptLimits::default(),
        );
        assert!(error.is_none(), "{error:?}");
        let def = app.def.load();
        let deployments: Vec<_> = def
            .resources
            .values()
            .filter_map(|r| match r {
                Resource::Deployment(d) => Some(d.def.lock().pod.lock().container.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(deployments.len(), 1);
        let container = deployments[0].lock();
        assert_eq!(container.image.as_deref(), Some(record.base_image.as_str()));
        assert_eq!(container.user.as_deref(), Some("26:26"));
        assert!(container.extra_caps.is_empty());
        assert!(!container.writable_rootfs);
    }

    #[test]
    fn a_quote_in_the_image_stays_inside_its_string() {
        let mut record = record();
        record.base_image = r#"x"); app.deployment("evil"#.to_owned();
        assert!(script(&record).contains(r#".image("x\"); app.deployment(\"evil")"#));
    }
}
