//! Postgres clusters: the PostgreSQL servers the host runs for apps' databases.

use std::collections::BTreeMap;

use clap::Subcommand;
use seedling_protocol::{
    client::OiClient,
    names::{AppName, HeldDatabaseId, PostgresClusterName},
};
use serde::Serialize;
use serde_json::{Value, json};

use super::print_result;

#[derive(Subcommand)]
pub(super) enum PostgresCommand {
    /// Postgres clusters
    Clusters {
        #[command(subcommand)]
        command: ClustersCommand,
    },
    /// Apps' Postgres databases and the clusters they are mapped to
    Databases {
        #[command(subcommand)]
        command: DatabasesCommand,
    },
    /// Databases set aside on their clusters after their apps stopped using them
    Held {
        #[command(subcommand)]
        command: HeldCommand,
    },
    /// The host catalog of Postgres images
    Catalog {
        #[command(subcommand)]
        command: CatalogCommand,
    },
    /// The memory and processors the host's clusters share
    Budget {
        #[command(subcommand)]
        command: BudgetCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum DatabasesCommand {
    /// List the Postgres databases apps declare or have mapped
    List,
    /// Map an app's Postgres database to a cluster
    Map {
        app: AppName,
        database: String,
        cluster: PostgresClusterName,
        /// Take over the database the cluster already holds under the recorded name
        #[arg(long, conflicts_with = "held_database_id")]
        adopt: bool,
        /// Restore a held database on the cluster
        #[arg(long)]
        held_database_id: Option<HeldDatabaseId>,
    },
    /// Move a database's mapping to another cluster, by adopting the database placed there
    Remap {
        app: AppName,
        database: String,
        cluster: PostgresClusterName,
        /// Remap; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
    /// Remove a database's mapping
    Unmap {
        app: AppName,
        database: String,
        /// Unmap; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum HeldCommand {
    /// List the held databases
    List,
    /// Drop a held database and its roles for good
    Drop {
        /// The held database's identifier, as `postgres held list` gives it
        id: HeldDatabaseId,
        /// Drop; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum BudgetCommand {
    /// Show the host's Postgres budget
    Get,
    /// Set the host's Postgres budget, or return a part of it to the default
    Set {
        /// The budget's memory in bytes, or `default`
        #[arg(long, value_parser = parse_or_default::<u64>)]
        memory: Option<OrDefault<u64>>,
        /// The budget's processors, or `default`
        #[arg(long, value_parser = parse_or_default::<u32>)]
        processors: Option<OrDefault<u32>>,
    },
}

/// A value, or `None` for the default.
#[derive(Clone)]
pub(super) struct OrDefault<T>(Option<T>);

fn parse_or_default<T: std::str::FromStr>(s: &str) -> Result<OrDefault<T>, String>
where
    T::Err: std::fmt::Display,
{
    if s == "default" {
        return Ok(OrDefault(None));
    }
    s.parse()
        .map(|v| OrDefault(Some(v)))
        .map_err(|e| format!("expected a number or `default`: {e}"))
}

#[derive(Subcommand)]
pub(super) enum CatalogCommand {
    /// List the host catalog
    List,
    /// Add an entry to the host catalog, replacing any of the same kind, major and name
    Add {
        /// base or extension
        kind: String,
        /// The major version the image is for
        major: u32,
        /// The image
        image: String,
        /// An extension image's name
        #[arg(long)]
        name: Option<String>,
        /// A library directory of an extension image, a path within the image (repeatable)
        #[arg(long = "library-dir")]
        library_dirs: Vec<String>,
        /// An environment variable of an extension image, as NAME=VALUE (repeatable)
        #[arg(long = "env", value_parser = parse_env)]
        env: Vec<(String, String)>,
    },
    /// Remove an entry an operator added, bringing back the fetched one it replaced
    Remove {
        /// base or extension
        kind: String,
        /// The major version the image is for
        major: u32,
        /// An extension image's name
        #[arg(long)]
        name: Option<String>,
    },
}

fn parse_env(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .ok_or_else(|| format!("expected NAME=VALUE, got {s:?}"))
}

#[derive(Subcommand)]
pub(super) enum ClustersCommand {
    /// List the host's clusters
    List,
    /// Create a cluster
    Create {
        name: PostgresClusterName,
        /// The base image: an image of PostgreSQL 18 or later (default the host catalog's for the major version)
        #[arg(long)]
        base_image: Option<String>,
        /// The major version, which the base image must run (default the latest the host catalog lists)
        #[arg(long)]
        major: Option<u32>,
        /// The cluster's part of the host's Postgres budget against other clusters (default 1)
        #[arg(long)]
        budget_weight: Option<f64>,
        /// The cluster's app priority: high, normal or low (default high)
        #[arg(long)]
        priority: Option<String>,
    },
    /// Change a cluster's base image, budget weight or app priority
    Update {
        name: PostgresClusterName,
        /// A new base image of the cluster's major version; the cluster restarts on it
        #[arg(long, conflicts_with = "catalog_image")]
        base_image: Option<String>,
        /// Take the host catalog's current image for the cluster's major version
        #[arg(long)]
        catalog_image: bool,
        #[arg(long)]
        budget_weight: Option<f64>,
        #[arg(long)]
        priority: Option<String>,
    },
    /// Set or remove a cluster's setting overrides
    Settings {
        name: PostgresClusterName,
        /// An override to set, as SETTING=VALUE (repeatable)
        #[arg(long = "set", value_parser = parse_env)]
        set: Vec<(String, String)>,
        /// A setting whose override to remove (repeatable)
        #[arg(long = "unset")]
        unset: Vec<String>,
    },
    /// Restart a cluster
    Restart {
        name: PostgresClusterName,
        /// Restart; without it, nothing is sent
        #[arg(long)]
        yes: bool,
    },
    /// Show a cluster's logs
    Logs {
        name: PostgresClusterName,
        /// Follow log output
        #[arg(short, long)]
        follow: bool,
        /// Number of historical lines
        #[arg(short = 'n', long = "lines", default_value = "10")]
        tail: u64,
        /// Print raw JSON instead of text
        #[arg(long)]
        json: bool,
    },
    /// Delete a cluster, holding its data
    Delete {
        name: PostgresClusterName,
        /// Delete a cluster that is not running with the mappings that name it
        #[arg(long)]
        unmap: bool,
        /// Delete; without it, nothing is changed
        #[arg(long)]
        yes: bool,
    },
}

// spec: UI#postgres
const RESTART_NOTICE: &str =
    "Every app with a database on the cluster loses its connections while it restarts.";
// spec: UI#postgres
const DELETE_NOTICE: &str =
    "The cluster stops, and its data is held, awaiting the operator's confirmation.";
// spec: UI#postgres
const DELETE_WITH_MAPPINGS_NOTICE: &str = "The cluster's data is held, and its Postgres databases \
     are unmapped without being held, so their apps' workloads using them cannot start.";
// spec: UI#postgres
const DROP_NOTICE: &str = "The held database's data is removed permanently.";
// spec: UI#postgres
const UNMAP_NOTICE: &str =
    "The database is held on the cluster, and the app's workloads using it cannot start.";
// spec: UI#postgres
const REMAP_NOTICE: &str =
    "The database on the previous cluster is held, and the app uses the one placed on the target.";

/// What deleting the cluster `name` comes to, given the clusters' listing.
///
/// The databases held on the cluster are named by their number, and a listing
/// that does not say how many there are is said to be so rather than passed
/// over.
// spec: CLI#postgres
// spec: UI#postgres
fn delete_notice(name: &PostgresClusterName, unmap: bool, clusters: Option<&Value>) -> String {
    let notice = if unmap {
        DELETE_WITH_MAPPINGS_NOTICE
    } else {
        DELETE_NOTICE
    };
    let held = clusters
        .and_then(Value::as_array)
        .and_then(|clusters| clusters.iter().find(|c| c["name"] == name.as_str()))
        .and_then(|cluster| cluster["held_databases"].as_u64());
    match held {
        Some(0) => notice.to_owned(),
        Some(1) => format!(
            "{notice} The cluster has 1 held database, which can no longer be restored on its own."
        ),
        Some(held) => format!(
            "{notice} The cluster has {held} held databases, which can no longer be restored one \
             by one."
        ),
        None => format!(
            "{notice} How many held databases it has could not be read; any it has can no longer \
             be restored one by one."
        ),
    }
}

fn delete_params(name: &PostgresClusterName, unmap: bool) -> Value {
    let mut params = json!({ "name": name });
    if unmap {
        params["unmap"] = json!(true);
    }
    params
}

fn refuse(notice: &str, doing: &str) -> ! {
    eprintln!("{notice} Run again with --yes to {doing}.");
    std::process::exit(1);
}

/// Set `params[key]` to `value`, leaving it absent where `value` is `None`.
fn set(params: &mut Value, key: &str, value: Option<impl Serialize>) {
    if let Some(value) = value {
        params[key] = json!(value);
    }
}

// spec: CLI#postgres
pub(super) async fn dispatch(client: &OiClient, cmd: PostgresCommand) {
    match cmd {
        PostgresCommand::Clusters { command } => clusters(client, command).await,
        PostgresCommand::Databases { command } => databases(client, command).await,
        PostgresCommand::Held { command } => held(client, command).await,
        PostgresCommand::Catalog { command } => catalog(client, command).await,
        PostgresCommand::Budget { command } => budget(client, command).await,
    }
}

fn map_params(
    app: &AppName,
    database: &str,
    cluster: &PostgresClusterName,
    adopt: bool,
    held_database_id: Option<HeldDatabaseId>,
) -> Value {
    let mut params = json!({ "app": app, "database": database, "cluster": cluster });
    if adopt {
        params["adopt"] = json!(true);
    }
    set(&mut params, "held_database_id", held_database_id);
    params
}

async fn databases(client: &OiClient, command: DatabasesCommand) {
    match command {
        DatabasesCommand::List => {
            print_result(client.request("/postgres/databases/list", json!({})).await);
        }
        DatabasesCommand::Map {
            app,
            database,
            cluster,
            adopt,
            held_database_id,
        } => {
            let params = map_params(&app, &database, &cluster, adopt, held_database_id);
            print_result(client.request("/postgres/databases/map", params).await);
        }
        DatabasesCommand::Remap {
            app,
            database,
            cluster,
            yes,
        } => {
            if !yes {
                refuse(REMAP_NOTICE, "remap the database");
            }
            let params = json!({ "app": app, "database": database, "cluster": cluster });
            print_result(client.request("/postgres/databases/remap", params).await);
        }
        DatabasesCommand::Unmap { app, database, yes } => {
            if !yes {
                refuse(UNMAP_NOTICE, "unmap the database");
            }
            let params = json!({ "app": app, "database": database });
            print_result(client.request("/postgres/databases/unmap", params).await);
        }
    }
}

async fn held(client: &OiClient, command: HeldCommand) {
    match held_request(&command) {
        Some((method, params)) => print_result(client.request(method, params).await),
        None => refuse(DROP_NOTICE, "drop the held database"),
    }
}

/// The request `command` sends, or `None` where it drops a held database
/// without `--yes` and so sends none.
// spec: CLI#postgres
fn held_request(command: &HeldCommand) -> Option<(&'static str, Value)> {
    match command {
        HeldCommand::List => Some(("/postgres/held/list", json!({}))),
        HeldCommand::Drop { id, yes: true } => Some(("/postgres/held/drop", json!({ "id": id }))),
        HeldCommand::Drop { yes: false, .. } => None,
    }
}

async fn budget(client: &OiClient, command: BudgetCommand) {
    match command {
        BudgetCommand::Get => {
            print_result(client.request("/postgres/budget/get", json!({})).await);
        }
        BudgetCommand::Set { memory, processors } => {
            let mut params = json!({});
            set(&mut params, "memory", memory.map(|m| m.0));
            set(&mut params, "processors", processors.map(|p| p.0));
            print_result(client.request("/postgres/budget/set", params).await);
        }
    }
}

async fn catalog(client: &OiClient, command: CatalogCommand) {
    match command {
        CatalogCommand::List => {
            print_result(client.request("/postgres/catalog/list", json!({})).await);
        }
        CatalogCommand::Add {
            kind,
            major,
            image,
            name,
            library_dirs,
            env,
        } => {
            let mut params = json!({ "kind": kind, "major": major, "image": image });
            set(&mut params, "name", name);
            // Neither given, an extension entry takes the fetched entry's.
            if !library_dirs.is_empty() || !env.is_empty() {
                params["library_dirs"] = json!(library_dirs);
                params["env"] = json!(env.into_iter().collect::<BTreeMap<_, _>>());
            }
            print_result(client.request("/postgres/catalog/add", params).await);
        }
        CatalogCommand::Remove { kind, major, name } => {
            let mut params = json!({ "kind": kind, "major": major });
            set(&mut params, "name", name);
            print_result(client.request("/postgres/catalog/remove", params).await);
        }
    }
}

async fn clusters(client: &OiClient, command: ClustersCommand) {
    match command {
        ClustersCommand::List => {
            print_result(client.request("/postgres/clusters/list", json!({})).await);
        }
        ClustersCommand::Create {
            name,
            base_image,
            major,
            budget_weight,
            priority,
        } => {
            let mut params = json!({ "name": name });
            set(&mut params, "base_image", base_image);
            set(&mut params, "major", major);
            set(&mut params, "budget_weight", budget_weight);
            set(&mut params, "priority", priority);
            print_result(client.request("/postgres/clusters/create", params).await);
        }
        ClustersCommand::Update {
            name,
            base_image,
            catalog_image,
            budget_weight,
            priority,
        } => {
            let mut params = json!({ "name": name });
            set(&mut params, "base_image", base_image);
            if catalog_image {
                params["base_image"] = Value::Null;
            }
            set(&mut params, "budget_weight", budget_weight);
            set(&mut params, "priority", priority);
            print_result(client.request("/postgres/clusters/update", params).await);
        }
        ClustersCommand::Settings { name, set, unset } => {
            let params = json!({
                "name": name,
                "set": set.into_iter().collect::<BTreeMap<_, _>>(),
                "unset": unset,
            });
            print_result(client.request("/postgres/clusters/settings", params).await);
        }
        ClustersCommand::Restart { name, yes } => {
            if !yes {
                refuse(RESTART_NOTICE, "restart the cluster");
            }
            print_result(
                client
                    .request("/postgres/clusters/restart", json!({ "name": name }))
                    .await,
            );
        }
        // spec: LOG#log-stream-request
        ClustersCommand::Logs {
            name,
            follow,
            tail,
            json,
        } => {
            let params = json!({
                "app": name.key(),
                "follow": follow,
                "tail": tail,
            });
            super::logs::stream_logs(client, params, json, follow).await;
        }
        ClustersCommand::Delete { name, unmap, yes } => {
            if !yes {
                let clusters = client
                    .request("/postgres/clusters/list", json!({}))
                    .await
                    .ok();
                refuse(
                    &delete_notice(&name, unmap, clusters.as_ref()),
                    "delete the cluster",
                );
            }
            print_result(
                client
                    .request("/postgres/clusters/delete", delete_params(&name, unmap))
                    .await,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn main() -> PostgresClusterName {
        PostgresClusterName::new("main").expect("a valid cluster name")
    }

    // spec: CLI#postgres
    #[test]
    fn a_held_database_is_dropped_only_once_told_to() {
        let id = HeldDatabaseId::generate();
        assert_eq!(held_request(&HeldCommand::Drop { id, yes: false }), None);
        assert!(DROP_NOTICE.contains("removed permanently"));
        assert_eq!(
            held_request(&HeldCommand::Drop { id, yes: true }),
            Some(("/postgres/held/drop", json!({ "id": id.to_string() })))
        );
        assert_eq!(
            held_request(&HeldCommand::List),
            Some(("/postgres/held/list", json!({})))
        );
    }

    // spec: CLI#postgres
    #[test]
    fn a_mapping_names_the_held_database_it_restores() {
        let id = HeldDatabaseId::generate();
        let app = AppName::new("shop").expect("a valid app name");
        assert_eq!(
            map_params(&app, "orders", &main(), false, Some(id)),
            json!({
                "app": "shop",
                "database": "orders",
                "cluster": "main",
                "held_database_id": id.to_string(),
            })
        );
    }

    // spec: CLI#postgres
    // spec: UI#postgres
    #[test]
    fn a_deletion_says_how_many_held_databases_go_with_the_cluster() {
        let holding = |held: Value| {
            json!([{ "name": "other", "held_databases": 9 },
                                           { "name": "main", "held_databases": held }])
        };

        let several = delete_notice(&main(), false, Some(&holding(json!(3))));
        assert!(several.starts_with(DELETE_NOTICE), "{several}");
        assert!(
            several.contains("3 held databases") && several.contains("one by one"),
            "{several}"
        );
        let one = delete_notice(&main(), false, Some(&holding(json!(1))));
        assert!(one.contains("1 held database,"), "{one}");
        assert_eq!(
            delete_notice(&main(), false, Some(&holding(json!(0)))),
            DELETE_NOTICE
        );
        for unread in [None, Some(json!([])), Some(holding(Value::Null))] {
            let notice = delete_notice(&main(), false, unread.as_ref());
            assert!(notice.contains("could not be read"), "{notice}");
        }
    }

    // spec: CLI#postgres
    #[test]
    fn a_deletion_with_mappings_says_so_and_asks_for_it() {
        let none = json!([{ "name": "main", "held_databases": 0 }]);
        let notice = delete_notice(&main(), true, Some(&none));
        assert!(notice.contains("unmapped without being held"), "{notice}");
        assert_eq!(
            delete_params(&main(), true),
            json!({ "name": "main", "unmap": true })
        );
        assert_eq!(delete_params(&main(), false), json!({ "name": "main" }));
    }
}
