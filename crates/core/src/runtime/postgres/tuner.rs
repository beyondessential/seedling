//! Bringing each cluster into line with its tuning: the configuration file it
//! reads, a reload of the ones running, the memory its resource-control group
//! reserves, and the fault for a cluster short of its connections.

use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroU64,
};

use seedling_protocol::names::{AppName, PostgresClusterName};

use super::{
    clusters::{self, ClusterRecord},
    hba, paths, probe, settings,
    tuning::{self, Connections, HostResources, OperatorBudget, Part},
};
use crate::runtime::{
    db::{Db, DbHandle},
    faults::{self, FaultKey, FaultMeta, FaultScope},
};
use crate::system::volume_store::VolumeStore;

/// The fault held against a cluster the host's own resources leave short of
/// its databases' connection minimums.
pub const SHORT_FAULT: &str = "postgres_connections_unsustainable";

/// The host's memory and processors, `None` where they cannot be read.
pub fn host_resources() -> Option<HostResources> {
    use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
    let system = System::new_with_specifics(
        RefreshKind::nothing()
            .with_memory(MemoryRefreshKind::nothing().with_ram())
            .with_cpu(CpuRefreshKind::nothing()),
    );
    let memory = system.total_memory();
    let processors = u32::try_from(system.cpus().len()).ok()?;
    (memory > 0 && processors > 0).then_some(HostResources { memory, processors })
}

/// The connection bounds of the Postgres databases mapped to `cluster`,
/// summed, over those their app's definition declares.
///
/// A failed read is an error, never none, so a cluster is not tuned for no
/// connections because its databases could not be read.
// spec: PGCL#computed-settings
pub fn mapped_connections(db: &Db, cluster: &PostgresClusterName) -> rusqlite::Result<Connections> {
    let (minimum, maximum): (i64, i64) = db.conn.query_row(
        "SELECT COALESCE(SUM(d.connections_min), 0), COALESCE(SUM(d.connections_max), 0) \
         FROM postgres_database_mappings m \
         JOIN postgres_database_declarations d \
           ON d.app = m.app AND d.database = m.database \
         WHERE m.cluster = ?1 AND d.declared = 1",
        [cluster],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let clamp = |n: i64| u32::try_from(n).unwrap_or(u32::MAX);
    Ok(Connections {
        minimum: clamp(minimum),
        maximum: clamp(maximum),
    })
}

/// What the tuning of every cluster on the host rests on.
#[derive(Clone)]
pub struct Inputs {
    pub operator: OperatorBudget,
    pub clusters: Vec<ClusterRecord>,
    pub overrides: BTreeMap<PostgresClusterName, BTreeMap<String, String>>,
    pub connections: BTreeMap<PostgresClusterName, Connections>,
}

impl Inputs {
    /// Read the inputs from the database, in one go.
    pub fn read(db: &Db) -> rusqlite::Result<Self> {
        let clusters = clusters::list(db)?;
        let mut connections = BTreeMap::new();
        for cluster in &clusters {
            connections.insert(cluster.name.clone(), mapped_connections(db, &cluster.name)?);
        }
        Ok(Self {
            operator: settings::budget(db)?,
            overrides: settings::all_overrides(db)?,
            clusters,
            connections,
        })
    }
}

impl Inputs {
    /// These inputs with each of `changes` applied to its cluster's connection
    /// bounds: the first taken off, the second added on.
    // spec: PGDA#mappings
    pub fn shifted(&self, changes: &[(&PostgresClusterName, Connections, Connections)]) -> Self {
        let mut shifted = self.clone();
        for (cluster, remove, add) in changes {
            let held = shifted.connections.entry((*cluster).clone()).or_default();
            // Saturating, because the bounds come from a definition: a
            // declaration naming a maximum near the whole range must leave a
            // sum the shortfall check still refuses, not one that wrapped
            // past it.
            held.minimum = held
                .minimum
                .saturating_sub(remove.minimum)
                .saturating_add(add.minimum);
            held.maximum = held
                .maximum
                .saturating_sub(remove.maximum)
                .saturating_add(add.maximum);
        }
        shifted
    }
}

/// One cluster's tuning.
#[derive(Debug, Clone, PartialEq)]
pub struct Tuned {
    pub part: Part,
    pub connections: Connections,
    /// The `max_connections` the cluster runs with.
    pub count: u32,
    /// How many connections its databases can have.
    pub sustainable: u32,
    /// The most shared memory its container is to hold, in bytes.
    pub shared_memory: NonZeroU64,
    /// Its configuration file.
    pub conf: String,
}

impl Tuned {
    /// Whether the cluster cannot sustain its databases' connection minimums.
    pub fn short(&self) -> bool {
        self.sustainable < self.connections.minimum
    }
}

/// The override of `max_connections` among `overrides`, where one parses.
fn max_connections_override(overrides: &BTreeMap<String, String>) -> Option<u32> {
    overrides.get("max_connections")?.trim().parse().ok()
}

/// Every cluster's tuning on `host` from `inputs`.
// spec: PGCL#settings
pub fn tune(host: HostResources, inputs: &Inputs) -> BTreeMap<PostgresClusterName, Tuned> {
    let budget = tuning::budget(host, inputs.operator);
    let weights: Vec<f64> = inputs.clusters.iter().map(|c| c.budget_weight).collect();
    let parts = tuning::parts(budget, &weights);
    let none = BTreeMap::new();
    inputs
        .clusters
        .iter()
        .zip(parts)
        .map(|(cluster, part)| {
            let overrides = inputs.overrides.get(&cluster.name).unwrap_or(&none);
            let connections = inputs
                .connections
                .get(&cluster.name)
                .copied()
                .unwrap_or_default();
            let overridden = max_connections_override(overrides);
            // spec: PGCL#overrides
            let count = overridden.unwrap_or_else(|| tuning::connection_count(part, connections));
            let computed = tuning::compute(part, cluster.major, count);
            let tuned = Tuned {
                part,
                connections,
                count,
                sustainable: tuning::sustainable(part, overridden),
                shared_memory: tuning::shared_memory_limit(part),
                conf: tuning::render(&computed, overrides),
            };
            (cluster.name.clone(), tuned)
        })
        .collect()
}

/// The clusters a change from `before` to `after` would leave short of their
/// connections.
///
/// `asking` names the clusters the change asks more connections of: one of
/// those is short whenever it cannot sustain its databases' minimums after
/// the change, whether or not it could before, since a cluster already below
/// them is not one to put another database on. Every other cluster is short
/// only where the change makes matters worse, taking it below its minimums or
/// lowering what it can sustain further, so that a change leaving an already
/// short cluster no shorter is not held to it.
// spec: PGCL#resource-parts
// spec: PGDA#mappings
pub fn shortfalls(
    before: &BTreeMap<PostgresClusterName, Tuned>,
    after: &BTreeMap<PostgresClusterName, Tuned>,
    asking: &[&PostgresClusterName],
) -> Vec<PostgresClusterName> {
    after
        .iter()
        .filter(|(name, now)| {
            now.short()
                && (asking.contains(name)
                    || before
                        .get(*name)
                        .is_none_or(|was| !was.short() || now.sustainable < was.sustainable))
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// What a cluster's resource-control group reserves of memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryReservation {
    /// Memory protected from reclaim, in bytes.
    pub low: u64,
    /// Memory above which the cluster's memory is reclaimed, in bytes.
    pub high: u64,
}

/// What one pass of [`Tuner::apply`] arrived at.
#[derive(Default)]
pub struct Applied {
    /// Each cluster's memory reservation, by its key.
    pub reservations: BTreeMap<AppName, MemoryReservation>,
}

/// Applies the tuning, one pass at a time.
#[derive(Default)]
pub struct Tuner {
    /// Held across a pass, so a request and the reconciler never write a
    /// cluster's configuration file from two readings at once.
    pass: tokio::sync::Mutex<()>,
    /// The reclaim threshold last applied to each cluster, which stands where
    /// the memory its running settings hold cannot be read.
    high: parking_lot::Mutex<HashMap<PostgresClusterName, u64>>,
    /// Held across checking and recording a change any cluster's part or
    /// connections rest on, so two changes each found to leave every cluster
    /// its connections cannot together leave one short.
    changes: parking_lot::Mutex<()>,
}

impl Tuner {
    /// Bring every cluster's configuration file into line with its tuning,
    /// reload each running cluster whose file changed, work out each
    /// cluster's memory reservation, and hold the shortfall fault against
    /// those the host's resources leave short.
    ///
    /// Nothing is applied where the host's resources or the inputs cannot be
    /// read: what the clusters run with stays as it was.
    // spec: PGCL#applying-settings
    pub async fn apply(&self, db: &DbHandle, vol_store: &VolumeStore) -> Result<Applied, String> {
        let host = host_resources().ok_or("the host's memory and processors cannot be read")?;
        self.apply_for(host, db, vol_store).await
    }

    /// As [`Self::apply`], for a host with the resources `host`.
    // spec: PGCL#applying-settings
    pub async fn apply_for(
        &self,
        host: HostResources,
        db: &DbHandle,
        vol_store: &VolumeStore,
    ) -> Result<Applied, String> {
        let _pass = self.pass.lock().await;
        let inputs = db
            .call(Inputs::read)
            .map_err(|e| format!("reading the clusters' tuning: {e}"))?;
        let tuned = tune(host, &inputs);

        let mut applied = Applied::default();
        let mut short = BTreeMap::new();
        for cluster in &inputs.clusters {
            let Some(t) = tuned.get(&cluster.name) else {
                continue;
            };
            let socket = vol_store.postgres_socket_dir(&cluster.name);
            let conf_changed = vol_store.write_postgres_conf(&cluster.name, &t.conf).await;
            // spec: PGDA#roles
            // The rules are rebuilt whole from the mappings, so where they
            // cannot be read the file stays as it was rather than being
            // written without the databases it could not read.
            let hba_changed = match self.hba_text(db, &cluster.name).await {
                Ok(text) => {
                    vol_store
                        .write_postgres_conf_file(&cluster.name, paths::HBA_FILE, &text)
                        .await
                }
                Err(e) => {
                    tracing::error!(cluster = %cluster.name, "reading the cluster's authentication rules: {e}");
                    Ok(false)
                }
            };
            for written in [&conf_changed, &hba_changed] {
                if let Err(e) = written {
                    tracing::error!(cluster = %cluster.name, "writing the cluster's settings: {e}");
                }
            }
            // A cluster that is not running reads the files when it starts, so
            // a failed reload leaves nothing behind.
            if (matches!(conf_changed, Ok(true)) || matches!(hba_changed, Ok(true)))
                && let Err(e) = probe::reload(&socket).await
            {
                tracing::debug!(cluster = %cluster.name, "not reloading the cluster's settings: {e}");
            }
            applied.reservations.insert(
                cluster.key(),
                self.reservation(&cluster.name, t.part, &socket).await,
            );
            // spec: PGCL#resource-parts
            if t.short() {
                short.insert(
                    FaultKey::new(&cluster.key(), SHORT_FAULT, ""),
                    (
                        FaultMeta::default(),
                        format!(
                            "cluster {} can sustain {} connections, below the {} its databases' \
                             connection minimums sum to",
                            cluster.name, t.sustainable, t.connections.minimum
                        ),
                    ),
                );
            }
        }
        self.high.lock().retain(|name, _| tuned.contains_key(name));
        let synced = db.call(move |db| {
            faults::sync_faults(db, &FaultScope::Kind(SHORT_FAULT.to_owned()), &short)
        });
        if let Err(e) = synced {
            tracing::error!("holding the clusters' connection shortfall faults: {e}");
        }
        Ok(applied)
    }

    /// The cluster's memory reservation for `part`: its part protected, and
    /// reclaim above its part, but never below what its running settings
    /// hold.
    // spec: PGCL#resource-parts
    async fn reservation(
        &self,
        name: &PostgresClusterName,
        part: Part,
        socket: &std::path::Path,
    ) -> MemoryReservation {
        let previous = self.high.lock().get(name).copied();
        let high = match previous {
            Some(previous) if previous > part.memory => match probe::shared_buffers(socket).await {
                Ok(held) => part.memory.max(held),
                // Unknown is not small: the last threshold stands.
                Err(_) => previous,
            },
            _ => part.memory,
        };
        self.high.lock().insert(name.clone(), high);
        MemoryReservation {
            low: part.memory,
            high,
        }
    }

    /// Hold the right to check and record a change to the clusters' parts or
    /// connections until the guard drops.
    // spec: PGCL#resource-parts
    pub fn hold_changes(&self) -> parking_lot::MutexGuard<'_, ()> {
        self.changes.lock()
    }

    /// The authentication rules `name` runs with, from the databases live on it.
    // spec: PGDA#roles
    async fn hba_text(
        &self,
        db: &DbHandle,
        name: &PostgresClusterName,
    ) -> rusqlite::Result<String> {
        let name = name.clone();
        db.call(move |db| hba::rules(db, &name))
            .map(|rules| hba::render(&rules))
    }

    /// Write the configuration file of the cluster `name` before it starts,
    /// and return the shared memory limit its container is to start with, from
    /// the same tuning.
    // spec: PGCL#settings
    // spec: PGCL#shared-memory
    pub async fn prepare(
        &self,
        db: &DbHandle,
        vol_store: &VolumeStore,
        name: &PostgresClusterName,
    ) -> Result<NonZeroU64, String> {
        let _pass = self.pass.lock().await;
        let host = host_resources().ok_or("the host's memory and processors cannot be read")?;
        let inputs = db
            .call(Inputs::read)
            .map_err(|e| format!("reading the clusters' tuning: {e}"))?;
        let tuned = tune(host, &inputs);
        let t = tuned
            .get(name)
            .ok_or_else(|| format!("cluster {name} is not recorded"))?;
        vol_store
            .write_postgres_conf(name, &t.conf)
            .await
            .map_err(|e| format!("writing cluster {name}'s settings: {e}"))?;
        let hba = self
            .hba_text(db, name)
            .await
            .map_err(|e| format!("reading cluster {name}'s authentication rules: {e}"))?;
        vol_store
            .write_postgres_conf_file(name, paths::HBA_FILE, &hba)
            .await
            .map(|_| t.shared_memory)
            .map_err(|e| format!("writing cluster {name}'s authentication rules: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn inputs(weights: &[(&str, f64)]) -> Inputs {
        Inputs {
            operator: OperatorBudget::default(),
            clusters: weights
                .iter()
                .map(|(name, w)| {
                    let mut c = ClusterRecord::for_tests(name);
                    c.budget_weight = *w;
                    c
                })
                .collect(),
            overrides: BTreeMap::new(),
            connections: BTreeMap::new(),
        }
    }

    fn name(n: &str) -> PostgresClusterName {
        PostgresClusterName::new(n).unwrap()
    }

    const HOST: HostResources = HostResources {
        memory: 16 * GIB,
        processors: 8,
    };

    // spec: PGCL#resource-parts
    #[test]
    fn a_new_cluster_takes_from_the_others_parts() {
        let one = tune(HOST, &inputs(&[("alpha", 1.0)]));
        let two = tune(HOST, &inputs(&[("alpha", 1.0), ("beta", 1.0)]));
        assert_eq!(
            two[&name("alpha")].part.memory * 2,
            one[&name("alpha")].part.memory
        );
    }

    // spec: PGCL#resource-parts
    #[test]
    fn a_change_is_refused_only_where_it_leaves_a_cluster_short() {
        let mut before = inputs(&[("alpha", 1.0), ("beta", 1.0)]);
        let capacity = tune(HOST, &before)[&name("alpha")].sustainable;
        before.connections.insert(
            name("alpha"),
            Connections {
                minimum: capacity,
                maximum: capacity,
            },
        );
        let mut after = before.clone();
        after.clusters[1].budget_weight = 3.0;
        assert_eq!(
            shortfalls(&tune(HOST, &before), &tune(HOST, &after), &[]),
            vec![name("alpha")]
        );
        // A cluster already short is not held to a change that helps it.
        let mut helps = after.clone();
        helps.clusters[1].budget_weight = 2.0;
        assert!(shortfalls(&tune(HOST, &after), &tune(HOST, &helps), &[]).is_empty());
    }

    // spec: PGDA#mappings
    #[test]
    fn a_cluster_already_short_is_short_for_a_change_asking_more_of_it() {
        let mut before = inputs(&[("alpha", 1.0), ("beta", 1.0)]);
        let capacity = tune(HOST, &before)[&name("alpha")].sustainable;
        // A host that shrank, or a part that moved, leaves it below its
        // databases' minimums without any request having been refused.
        before.connections.insert(
            name("alpha"),
            Connections {
                minimum: capacity + 1,
                maximum: capacity + 1,
            },
        );
        assert!(tune(HOST, &before)[&name("alpha")].short());

        // Mapping another database raises the sum without changing what the
        // cluster can sustain, so nothing worsens by the earlier measure.
        let after = before.shifted(&[(
            &name("alpha"),
            Connections::default(),
            Connections {
                minimum: 1,
                maximum: 1,
            },
        )]);
        let (was, now) = (tune(HOST, &before), tune(HOST, &after));
        assert_eq!(
            now[&name("alpha")].sustainable,
            was[&name("alpha")].sustainable
        );

        assert_eq!(
            shortfalls(&was, &now, &[&name("alpha")]),
            vec![name("alpha")],
            "a cluster below its minimums cannot take another database"
        );
        // A change that asks nothing more of it is still not held to the
        // shortfall it was already in.
        assert!(shortfalls(&was, &now, &[]).is_empty());
    }

    // spec: PGDA#mappings
    #[test]
    fn a_shifted_sum_saturates_rather_than_wrapping_past_a_shortfall() {
        let mut before = inputs(&[("alpha", 1.0)]);
        before.connections.insert(
            name("alpha"),
            Connections {
                minimum: 1,
                maximum: 20,
            },
        );
        let huge = Connections {
            minimum: u32::MAX,
            maximum: u32::MAX,
        };

        let after = before.shifted(&[(&name("alpha"), Connections::default(), huge)]);

        assert_eq!(after.connections[&name("alpha")].minimum, u32::MAX);
        assert_eq!(after.connections[&name("alpha")].maximum, u32::MAX);
        assert_eq!(
            shortfalls(&tune(HOST, &before), &tune(HOST, &after), &[]),
            vec![name("alpha")],
            "a minimum no host sustains is a shortfall"
        );
    }

    // spec: PGCL#overrides
    #[test]
    fn an_override_of_max_connections_is_the_count_the_cluster_runs() {
        let mut with = inputs(&[("alpha", 1.0)]);
        with.overrides.insert(
            name("alpha"),
            BTreeMap::from([("max_connections".to_owned(), "40".to_owned())]),
        );
        let tuned = &tune(HOST, &with)[&name("alpha")];
        assert_eq!(tuned.count, 40);
        assert!(tuned.conf.contains("max_connections = '40'"));
        assert_eq!(tuned.sustainable, 40 - tuning::KEPT_CONNECTIONS);
    }

    // spec: PGCL#shared-memory
    #[test]
    fn an_override_of_shared_buffers_leaves_the_shared_memory_limit() {
        let mut with = inputs(&[("alpha", 1.0)]);
        let before = tune(HOST, &with)[&name("alpha")].shared_memory;
        with.overrides.insert(
            name("alpha"),
            BTreeMap::from([("shared_buffers".to_owned(), "8GB".to_owned())]),
        );
        let tuned = &tune(HOST, &with)[&name("alpha")];
        assert!(tuned.conf.contains("shared_buffers = '8GB'"));
        assert_eq!(tuned.shared_memory, before);
    }

    /// Record `app`'s declarations of the databases named, each with its
    /// connection minimum and maximum.
    fn declare(db: &Db, app: &AppName, databases: &[(&str, u32, u32)]) {
        use crate::runtime::postgres::declarations::{self, Declared};
        let declared = databases
            .iter()
            .map(|&(database, min, max)| {
                (
                    database.to_owned(),
                    Declared {
                        declared: true,
                        min_major: 18,
                        port: 5432,
                        connections: crate::defs::postgres::Connections { min, max },
                        extensions: Default::default(),
                        roles: Default::default(),
                    },
                )
            })
            .collect();
        declarations::record(db, app, &declared).unwrap();
    }

    // spec: PGCL#computed-settings
    #[test]
    fn the_mapped_connections_are_the_sum_of_the_recorded_bounds() {
        use crate::runtime::postgres::mappings;
        let db = Db::open_in_memory().unwrap();
        clusters::insert(&db, &ClusterRecord::for_tests("alpha")).unwrap();
        clusters::insert(&db, &ClusterRecord::for_tests("beta")).unwrap();
        let app = AppName::new("shop").unwrap();
        declare(
            &db,
            &app,
            &[("orders", 2, 20), ("audit", 1, 5), ("cache", 4, 8)],
        );
        for (database, cluster) in [("orders", "alpha"), ("audit", "alpha"), ("cache", "beta")] {
            mappings::insert(&db, &app, database, &name(cluster), false).unwrap();
        }

        assert_eq!(
            mapped_connections(&db, &name("alpha")).unwrap(),
            Connections {
                minimum: 3,
                maximum: 25
            }
        );
        assert_eq!(
            mapped_connections(&db, &name("beta")).unwrap(),
            Connections {
                minimum: 4,
                maximum: 8
            }
        );
    }

    // spec: PGCL#computed-settings
    #[test]
    fn a_database_the_definition_stopped_declaring_adds_no_connections() {
        use crate::runtime::postgres::mappings;
        let db = Db::open_in_memory().unwrap();
        clusters::insert(&db, &ClusterRecord::for_tests("alpha")).unwrap();
        let app = AppName::new("shop").unwrap();
        declare(&db, &app, &[("orders", 2, 20)]);
        crate::runtime::postgres::declarations::record(&db, &app, &Default::default()).unwrap();
        mappings::insert(&db, &app, "orders", &name("alpha"), false).unwrap();

        assert_eq!(
            mapped_connections(&db, &name("alpha")).unwrap(),
            Connections::default()
        );
    }

    // spec: PGCL#computed-settings
    #[test]
    fn an_unreadable_sum_is_an_error_not_none() {
        let db = Db::open_in_memory().unwrap();
        db.conn
            .execute_batch("DROP TABLE postgres_database_declarations")
            .unwrap();
        assert!(mapped_connections(&db, &name("alpha")).is_err());
    }
}
