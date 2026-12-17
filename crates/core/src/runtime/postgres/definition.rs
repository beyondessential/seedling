//! The definition every cluster runs, built into the runtime.

use std::sync::Arc;

use seedling_bundle::Bundle;

use super::{
    clusters::ClusterRecord,
    extensions,
    paths::{CONF_FILE, CONF_VOLUME, DATA_VOLUME, HBA_FILE, PORT, SOCKET_VOLUME},
};

/// Where the data volume is mounted in the cluster's container.
const DATA_MOUNT: &str = "/var/lib/postgresql/data";

/// Where the socket directory is mounted in the cluster's container.
const SOCKET_MOUNT: &str = "/run/postgresql";

/// Where the configuration directory is mounted in the cluster's container.
const CONF_MOUNT: &str = "/run/seedling";

/// The name of the deployment the definition declares, which a restart's
/// recorded generation is against: the handler and the template must name the
/// same one, or a restart records a generation for a deployment the reconciler
/// never matches and the request waits out its deadline.
pub const DEPLOYMENT: &str = "postgres";

/// The cluster's definition, with `@BASE_IMAGE@`, `@USER@`, `@ENTRY@` and the
/// deployment, mount and port placeholders filled from its record.
///
/// The data and the socket directory are external volumes the runtime binds
/// for every cluster, so the definition cannot reach any other storage and no
/// operator mapping can bind them.
///
/// The deployment is replaced rather than rolled when its definition or
/// restart generation changes, so two servers never run on one data directory.
const TEMPLATE: &str = r#"
app.description("Postgres cluster");

let postgres = app.service("postgres");
let data = app.external_volume("@DATA_VOLUME@");
let run = app.external_volume("@SOCKET_VOLUME@");
let conf = app.external_volume("@CONF_VOLUME@");
@EXT_VOLUMES@
app.deployment("@DEPLOYMENT@")
    .image(@BASE_IMAGE@)
    .user(@USER@)
    .command(["/bin/sh", "-c", @ENTRY@])
    .tcp(@PORT@, postgres.port(@PORT@))
    .mount("@DATA_MOUNT@", data)
    .mount("@SOCKET_MOUNT@", run)
    .mount("@CONF_MOUNT@", conf)@EXT_MOUNTS@
    .on_update(OnUpdate.Replace)
    .stop_signal("SIGINT")
    .stop_timeout("60s");
"#;

/// The entry script: initialise the data directory where it holds no cluster,
/// write the authentication rules, and run PostgreSQL with the settings the
/// runtime manages fixed on its command line, where nothing in a
/// configuration file can change them, and every other setting read from the
/// configuration file the runtime writes.
///
/// The authentication rules are the runtime's to write, in the configuration
/// directory, from the databases mapped to the cluster.
///
/// The superuser is reached only over the socket, whose directory only the
/// runtime's own containers mount.
// spec: PGCL#reaching-a-cluster
// spec: PGCL#overrides
const ENTRY: &str = r#"set -eu
export PATH="/usr/lib/postgresql/@MAJOR@/bin:$PATH"
pgdata=@DATA_MOUNT@/pgdata
if [ ! -s "$pgdata/PG_VERSION" ]; then
  initdb --pgdata="$pgdata" --username=postgres --encoding=UTF8 --locale=C \
    --locale-provider=builtin --builtin-locale=C.UTF-8 \
    --auth-local=trust --auth-host=reject
fi
@EXT_EXPORTS@exec postgres -D "$pgdata" \
  -c config_file=@CONF_MOUNT@/@CONF_FILE@ \
  -c hba_file=@CONF_MOUNT@/@HBA_FILE@ \
  -c listen_addresses='*' \
  -c port=@PORT@ \
  -c unix_socket_directories=@SOCKET_MOUNT@ \
  -c password_encryption=scram-sha-256 \
  -c allow_alter_system=off \
  -c logging_collector=off \
  -c log_destination=stderr \
  -c superuser_reserved_connections=@SUPERUSER_RESERVED@ \
  -c reserved_connections=0 \
  -c wal_level=replica \
  -c max_wal_senders=10@EXT_ARGS@
"#;

/// `s` as one word of a shell script.
fn shell_quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn quoted(s: &str) -> String {
    serde_json::to_string(s).expect("a string always serialises")
}

/// The script text of the definition for `record`.
///
/// The record's values are filled in last, and the image reference, the one
/// an operator writes freely, last of all, so no text in a record's value is
/// taken for a placeholder.
pub fn script(record: &ClusterRecord) -> String {
    let images = &record.extension_images;
    let volumes: String = (0..images.len())
        .map(|i| {
            format!(
                "let {name} = app.external_volume({});\n",
                quoted(&extensions::volume_name(i)),
                name = extensions::volume_name(i)
            )
        })
        .collect();
    let mounts: String = images
        .iter()
        .enumerate()
        .map(|(i, image)| {
            format!(
                "\n    .mount({}, {})",
                quoted(&extensions::mount_point(image)),
                extensions::volume_name(i)
            )
        })
        .collect();
    // Two images that set a variable differently are refused when the cluster
    // starts, so what is written here for them is never run. The variables
    // are exported by the entry script, since a script may not set the ones a
    // dynamic loader reads.
    let exports: String = extensions::environment(images)
        .unwrap_or_default()
        .iter()
        .map(|(name, value)| format!("export {name}={}\n", shell_quoted(value)))
        .collect();
    let mut args = String::new();
    for (setting, value) in [
        ("extension_control_path", extensions::control_path(images)),
        ("dynamic_library_path", extensions::library_path(images)),
    ] {
        if let Some(value) = value {
            args.push_str(&format!(" \\\n  -c {setting}={}", shell_quoted(&value)));
        }
    }
    let entry = ENTRY
        .replace("@EXT_ARGS@", &args)
        .replace("@EXT_EXPORTS@", &exports);
    TEMPLATE
        .replace("@ENTRY@", &quoted(&entry))
        .replace("@EXT_VOLUMES@", &volumes)
        .replace("@EXT_MOUNTS@", &mounts)
        .replace("@DEPLOYMENT@", DEPLOYMENT)
        .replace("@DATA_VOLUME@", DATA_VOLUME)
        .replace("@SOCKET_VOLUME@", SOCKET_VOLUME)
        .replace("@CONF_VOLUME@", CONF_VOLUME)
        .replace("@CONF_MOUNT@", CONF_MOUNT)
        .replace("@CONF_FILE@", CONF_FILE)
        .replace("@HBA_FILE@", HBA_FILE)
        .replace(
            "@SUPERUSER_RESERVED@",
            &super::tuning::SUPERUSER_RESERVED_CONNECTIONS.to_string(),
        )
        .replace("@DATA_MOUNT@", DATA_MOUNT)
        .replace("@SOCKET_MOUNT@", SOCKET_MOUNT)
        .replace("@PORT@", &PORT.to_string())
        .replace("@MAJOR@", &record.major.to_string())
        .replace("@USER@", &quoted(&format!("{}:{}", record.uid, record.gid)))
        .replace("@BASE_IMAGE@", &quoted(&record.base_image))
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

    use super::*;
    use crate::defs::resource::Resource;

    // spec: PGCL#cluster-workloads
    #[test]
    fn the_definition_evaluates_to_one_deployment_on_the_base_image() {
        let record = ClusterRecord::for_tests("main");
        let bundle = bundle(&record);
        let (app, error) = crate::runtime::apps::evaluate(
            &record.key(),
            &bundle,
            &BTreeMap::new(),
            &crate::runtime::seeds::AppSeed::for_tests(),
            crate::runtime::postgres::names::Names::placeholders(),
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
        let mut record = ClusterRecord::for_tests("main");
        record.base_image = r#"x"); app.deployment("evil"#.to_owned();
        assert!(script(&record).contains(r#".image("x\"); app.deployment(\"evil")"#));
    }

    fn with_images() -> ClusterRecord {
        use crate::runtime::postgres::clusters::RunningImage;
        let mut record = ClusterRecord::for_tests("main");
        record.extension_images = vec![RunningImage {
            name: "postgis".to_owned(),
            image: "ghcr.io/example/postgis:1".to_owned(),
            supplies: vec!["postgis".to_owned()],
            library_dirs: vec!["lib".to_owned()],
            env: BTreeMap::from([(
                "PROJ_DATA".to_owned(),
                "${image_root}/share/proj".to_owned(),
            )]),
        }];
        record
    }

    // spec: PGCL#extensions
    #[test]
    fn a_cluster_with_extension_images_mounts_them_and_puts_them_on_the_search_paths() {
        let record = with_images();
        let text = script(&record);
        assert!(
            text.contains(r#"let ext1 = app.external_volume("ext1");"#),
            "{text}"
        );
        assert!(
            text.contains(r#".mount("/extensions/postgis", ext1)"#),
            "{text}"
        );
        assert!(
            text.contains(r"export PROJ_DATA='/extensions/postgis/share/proj'"),
            "{text}"
        );
        assert!(
            text.contains("export LD_LIBRARY_PATH='/extensions/postgis/lib'"),
            "{text}"
        );
        assert!(text.contains("extension_control_path='/extensions/postgis/share:$system'"));
        assert!(text.contains("dynamic_library_path='/extensions/postgis/lib:$libdir'"));

        let (app, error) = crate::runtime::apps::evaluate(
            &record.key(),
            &bundle(&record),
            &BTreeMap::new(),
            &crate::runtime::seeds::AppSeed::for_tests(),
            crate::runtime::postgres::names::Names::placeholders(),
            &crate::ScriptLimits::default(),
        );
        assert!(error.is_none(), "{error:?}");
        let def = app.def.load();
        assert!(
            def.resources
                .values()
                .any(|r| matches!(r, Resource::ExternalVolume(v) if v.name.as_str() == "ext1"))
        );
    }

    // spec: PGCL#extensions
    #[test]
    fn a_cluster_with_no_extension_images_is_written_as_it_always_was() {
        let text = script(&ClusterRecord::for_tests("main"));
        assert!(!text.contains("extension_control_path"));
        assert!(!text.contains("/extensions"));
    }

    // spec: PGCL#extensions
    #[test]
    fn a_path_setting_cannot_leave_its_quotes() {
        let mut record = with_images();
        record.extension_images[0].library_dirs = vec!["lib';id;'".to_owned()];
        let text = script(&record);
        assert!(
            text.contains(r"dynamic_library_path='/extensions/postgis/lib'\\'';id;'\\'':$libdir'"),
            "{text}"
        );
    }

    /// The bundle's hash is taken over this text, so any change to it changes
    /// every cluster's recorded bundle.
    #[test]
    fn the_script_text_is_unchanged() {
        assert_eq!(
            script(&ClusterRecord::for_tests("main")),
            r##"
app.description("Postgres cluster");

let postgres = app.service("postgres");
let data = app.external_volume("data");
let run = app.external_volume("run");
let conf = app.external_volume("conf");

app.deployment("postgres")
    .image("ghcr.io/cloudnative-pg/postgresql:18.1-minimal-trixie")
    .user("26:26")
    .command(["/bin/sh", "-c", "set -eu\nexport PATH=\"/usr/lib/postgresql/18/bin:$PATH\"\npgdata=/var/lib/postgresql/data/pgdata\nif [ ! -s \"$pgdata/PG_VERSION\" ]; then\n  initdb --pgdata=\"$pgdata\" --username=postgres --encoding=UTF8 --locale=C \\\n    --locale-provider=builtin --builtin-locale=C.UTF-8 \\\n    --auth-local=trust --auth-host=reject\nfi\nexec postgres -D \"$pgdata\" \\\n  -c config_file=/run/seedling/postgresql.conf \\\n  -c hba_file=/run/seedling/pg_hba.conf \\\n  -c listen_addresses='*' \\\n  -c port=5432 \\\n  -c unix_socket_directories=/run/postgresql \\\n  -c password_encryption=scram-sha-256 \\\n  -c allow_alter_system=off \\\n  -c logging_collector=off \\\n  -c log_destination=stderr \\\n  -c superuser_reserved_connections=3 \\\n  -c reserved_connections=0 \\\n  -c wal_level=replica \\\n  -c max_wal_senders=10\n"])
    .tcp(5432, postgres.port(5432))
    .mount("/var/lib/postgresql/data", data)
    .mount("/run/postgresql", run)
    .mount("/run/seedling", conf)
    .on_update(OnUpdate.Replace)
    .stop_signal("SIGINT")
    .stop_timeout("60s");
"##
        );
    }
}
