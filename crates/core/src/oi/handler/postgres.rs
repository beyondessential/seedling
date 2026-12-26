//! The Postgres methods for clusters.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use parking_lot::Mutex;
use seedling_protocol::{
    error::{ErrorCode, HandlerResult, OiError},
    names::{AppName, HeldVolumeId, PostgresClusterName},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::OwnedMutexGuard;

use super::definition::block_on;
use crate::{
    defs::{
        container::{check_image_ref, image_registry},
        resource::ResourceKind,
    },
    oi::{handler::RequestCtx, state::OiState},
    runtime::{
        apps::{AppKind, AppPhase, AppRegistry, seeds::store_app_seed, transition_phase},
        definition::Source,
        faults::{self, FaultScope},
        gates, generations, history,
        postgres::{
            catalog as runtime_catalog,
            clusters::{self, ClusterRecord, RunningImage},
            definition, held as runtime_held, image, mappings, paths,
            probe::{self, Reach},
            state::{self as cluster_state, ClusterState, Observed},
            tuner::Inputs,
        },
        priority::{self, AppPriority},
        registries, restart_gens,
        seeds::{AppSeed, Seed},
    },
    system::types::{
        ContainerFilter, ContainerSpec, ContainerSummary, ExecOutput, INSTANCE_LABEL,
        RESTART_GEN_LABEL,
    },
};

pub(crate) mod catalog;
pub(crate) mod databases;
pub(crate) mod extensions;
pub(crate) mod held;
pub(crate) mod tuning;

/// The major version below which a cluster is refused.
const MIN_MAJOR: u32 = 18;

/// How long a restart is waited on before the request answers `internal`.
// spec: PGM#restarting-a-cluster
const RESTART_WAIT: Duration = Duration::from_secs(5 * 60);

/// Most clusters a listing connects to at once. Each connection can take the
/// probe's whole timeout against a server that accepts and never answers, so
/// a host with many clusters waits a few windows rather than opening them all.
const REACHES_AT_ONCE: usize = 8;

/// How long a deletion waits for the cluster to stop.
const STOP_WAIT: Duration = Duration::from_secs(5 * 60);

/// How long a create waits for its base image to be pulled. A PostgreSQL
/// image is some hundreds of megabytes, which a slow link takes minutes over.
const PULL_WAIT: Duration = Duration::from_secs(10 * 60);

/// How long a create waits for its base image to print its version and the
/// ids it runs PostgreSQL as.
const PROBE_WAIT: Duration = Duration::from_secs(60);

const POLL: Duration = Duration::from_millis(500);

/// The longest a restart's wait goes between looks at the cluster.
const RESTART_POLL_MAX: Duration = Duration::from_secs(4);

fn invalid(message: impl Into<String>) -> OiError {
    OiError::new(ErrorCode::RequirementsInvalid, message.into())
}

/// Refuse `image` where it is no full image reference, or where its registry
/// is outside the registry allowlist, naming the registry.
// spec: PGCL#images
// spec: PGM#requests
fn check_registry(state: &OiState, image: &str) -> Result<(), OiError> {
    check_image_ref(image).map_err(invalid)?;
    let registry =
        image_registry(image).ok_or_else(|| invalid(format!("image {image} names no registry")))?;
    let allowed = state
        .db
        .call(registries::list_allowed_registries)
        .map_err(|e| OiError::internal(format!("reading the registry allowlist: {e}")))?;
    if allowed.iter().any(|r| r == registry) {
        Ok(())
    } else {
        Err(OiError::new(
            ErrorCode::RegistryNotAllowed,
            format!("registry {registry} of image {image} is not on the registry allowlist"),
        ))
    }
}

// spec: PGM#requests
fn cluster_name(name: &str) -> Result<PostgresClusterName, OiError> {
    PostgresClusterName::new(name).map_err(|e| invalid(format!("invalid cluster name: {e}")))
}

// spec: PGM#requests
fn existing(state: &OiState, name: &PostgresClusterName) -> Result<ClusterRecord, OiError> {
    let lookup = name.clone();
    state
        .db
        .call(move |db| clusters::get(db, &lookup))
        .map_err(|e| OiError::internal(format!("reading the cluster's record: {e}")))?
        .ok_or_else(|| OiError::not_found(format!("no cluster named {name}")))
}

/// Hold the cluster `name` against every other change to it until the guard
/// drops.
// spec: PGCL#cluster-deletion
fn hold_cluster(state: &OiState, name: &PostgresClusterName) -> OwnedMutexGuard<()> {
    block_on(state.driver.postgres_databases.hold_cluster(name))
}

fn budget_weight(weight: f64) -> Result<f64, OiError> {
    if weight.is_finite() && weight > 0.0 {
        Ok(weight)
    } else {
        Err(invalid(format!(
            "budget_weight must be a number greater than 0, got {weight}"
        )))
    }
}

fn app_priority(priority: &str) -> Result<AppPriority, OiError> {
    priority.parse().map_err(|e| invalid(format!("{e}")))
}

// ---------------------------------------------------------------------------
// /postgres/clusters/list
// ---------------------------------------------------------------------------

/// The apps holding a `crash_loop` fault, read once for every cluster a
/// request observes.
fn crash_looping_apps(state: &OiState) -> Result<BTreeSet<AppName>, String> {
    state
        .db
        .call(|db| {
            faults::list_active_faults_in_scope(db, &FaultScope::Kind("crash_loop".to_owned()))
        })
        .map(|faults| faults.into_iter().map(|f| f.app).collect())
        .map_err(|e| e.to_string())
}

/// Whether a cluster of that name is already recorded.
fn taken_name(state: &OiState, name: &PostgresClusterName) -> Result<bool, OiError> {
    let lookup = name.clone();
    state
        .db
        .call(move |db| clusters::get(db, &lookup))
        .map(|found| found.is_some())
        .map_err(|e| OiError::internal(format!("reading the clusters' records: {e}")))
}

/// Whether the app `key` holds a `crash_loop` fault, by `crash_looping_apps`'
/// answer. A failed read stays a failure for every cluster.
fn crash_looping(apps: &Result<BTreeSet<AppName>, String>, key: &AppName) -> Result<bool, String> {
    apps.as_ref()
        .map(|apps| apps.contains(key))
        .map_err(Clone::clone)
}

/// The phase of the cluster's app, `None` where it has no registry entry.
fn phase_of(state: &OiState, key: &AppName) -> Option<Arc<Mutex<AppPhase>>> {
    state
        .registry
        .read()
        .get(key.as_str())
        .map(|entry| Arc::clone(&entry.phase))
}

/// Whether the cluster accepts connections, as one connection attempt found.
async fn reach_of(state: &OiState, name: &PostgresClusterName) -> Reach {
    let reach = probe::reach(&state.driver.volume_store.postgres_socket_dir(name)).await;
    if let Reach::Failed(reason) = &reach {
        tracing::debug!(cluster = %name, %reason, "could not tell whether the cluster accepts connections");
    }
    reach
}

/// What the runtime can observe of one cluster now, given which apps
/// `crash_looping_apps` found crash looping.
fn observe(
    state: &OiState,
    record: &ClusterRecord,
    crash_looping_apps: &Result<BTreeSet<AppName>, String>,
) -> Observed {
    let key = record.key();
    let phase = phase_of(state, &key).map(|phase| phase.lock().clone());
    cluster_state::observe(phase, crash_looping(crash_looping_apps, &key), || {
        block_on(reach_of(state, &record.name))
    })
}

/// What a cluster's observation rests on besides the connection: its key, its
/// app's phase, and whether it is crash looping.
struct Standing {
    key: AppName,
    phase: Option<AppPhase>,
    crash_looping: Result<bool, String>,
}

/// What each record stands at, read before any connection is attempted so
/// that the clusters connected to and the clusters the answers are given to
/// are decided from the same reading.
fn standings(
    state: &OiState,
    records: &[ClusterRecord],
    crash_looping_apps: &Result<BTreeSet<AppName>, String>,
) -> Vec<Standing> {
    records
        .iter()
        .map(|record| {
            let key = record.key();
            let phase = phase_of(state, &key).map(|phase| phase.lock().clone());
            let crash_looping = crash_looping(crash_looping_apps, &key);
            Standing {
                key,
                phase,
                crash_looping,
            }
        })
        .collect()
}

/// Connect to every cluster whose state no reading settles, all at once, and
/// return what each attempt found by the record's position.
///
/// Which clusters those are is `cluster_state::warrants_connection`'s to say,
/// the same decision `cluster_state::observe` makes of each answer below.
fn reach_all(
    state: &OiState,
    records: &[ClusterRecord],
    standings: &[Standing],
) -> BTreeMap<usize, Reach> {
    let wanted: Vec<usize> = standings
        .iter()
        .enumerate()
        .filter(|(_, standing)| {
            cluster_state::warrants_connection(standing.phase.clone(), &standing.crash_looping)
        })
        .map(|(at, _)| at)
        .collect();
    block_on(
        futures_util::stream::iter(
            wanted
                .into_iter()
                .map(|at| async move { (at, reach_of(state, &records[at].name).await) }),
        )
        .buffer_unordered(REACHES_AT_ONCE)
        .collect(),
    )
}

// spec: PGM#listing-clusters
pub(crate) fn list_clusters(state: &OiState) -> HandlerResult {
    let (records, priorities, tuning_inputs, mapped, held) = state
        .db
        .call(|db| {
            Ok::<_, rusqlite::Error>((
                clusters::list(db)?,
                priority::load_all_app_priorities(db)?,
                Inputs::read(db)?,
                mappings::list(db)?,
                runtime_held::list(db)?,
            ))
        })
        .map_err(|e| OiError::internal(format!("reading the clusters' records: {e}")))?;
    let held_on = |cluster: &PostgresClusterName| {
        held.iter()
            .filter(|held| held.cluster == *cluster && runtime_held::is_shown(held))
            .count()
    };
    let mut mapped_counts: BTreeMap<PostgresClusterName, usize> = BTreeMap::new();
    for mapping in &mapped {
        *mapped_counts.entry(mapping.cluster.clone()).or_default() += 1;
    }
    let tuned = tuning::tuned(&tuning_inputs);

    // spec: PGM#listing-clusters
    // An unreadable catalog leaves no cluster's standing against it known,
    // which the listing does not paper over.
    let host_catalog = catalog::read(state)?;
    let crash_loops = crash_looping_apps(state);
    let standings = standings(state, &records, &crash_loops);
    // spec: PGM#listing-clusters
    // One connection window for the listing rather than one per cluster: a
    // cluster whose server never answers holds up only itself.
    let mut reaches = reach_all(state, &records, &standings);
    let mut out = Vec::with_capacity(records.len());
    for (at, (record, standing)) in records.iter().zip(standings).enumerate() {
        let key = standing.key;
        // spec: PRIO#unreadable-priorities
        // A cluster without a stored priority stands at the default every app
        // does, which is what the reconciler applies to it.
        let priority = match priorities.get(&key) {
            Some(Ok(p)) => *p,
            Some(Err(e)) => {
                return Err(OiError::internal(format!(
                    "reading cluster {}'s priority: {e}",
                    record.name
                )));
            }
            None => AppPriority::default(),
        };
        // spec: PGCL#images
        let (behind, behind_known) =
            match runtime_catalog::behind(&host_catalog, record.major, record.version.as_deref()) {
                runtime_catalog::Behind::By(version) => (Value::String(version), true),
                runtime_catalog::Behind::UpToDate => (Value::Null, true),
                runtime_catalog::Behind::Unknown => (Value::Null, false),
            };
        let observed = cluster_state::observe(standing.phase, standing.crash_looping, || {
            // Only a cluster `reach_all` connected to reaches here, and it
            // connected to every cluster this decision asks about. A missing
            // answer is no answer, never a definite one.
            reaches.remove(&at).unwrap_or_else(|| {
                Reach::Failed("the cluster was not among those connected to".to_owned())
            })
        });
        // spec: PGM#listing-clusters
        let tuned = tuned.as_ref().and_then(|t| t.get(&record.name));
        let (awaiting, awaiting_known) =
            tuning::awaiting_restart(state, &record.name, observed.state, tuned);
        out.push(json!({
            "name": record.name,
            "key": key,
            "major": record.major,
            "version": observed.version,
            "base_image": record.base_image,
            "behind": behind,
            "behind_known": behind_known,
            "state": observed.state.as_str(),
            "budget_weight": record.budget_weight,
            "priority": priority.as_str(),
            "overrides": tuning_inputs.overrides.get(&record.name).cloned().unwrap_or_default(),
            "connections": tuning::connections(tuned),
            "awaiting_restart": awaiting,
            "awaiting_restart_known": awaiting_known,
            "extensions": record
                .extension_images
                .iter()
                .map(|image| image.name.as_str())
                .collect::<Vec<_>>(),
            "databases": mapped_counts.get(&record.name).copied().unwrap_or(0),
            "held_databases": held_on(&record.name),
            "backup": {
                "running": Value::Null,
                "last_run": Value::Null,
                "last_success": Value::Null,
                "retry_after": Value::Null,
            },
        }));
    }
    Ok(Value::Array(out))
}

// ---------------------------------------------------------------------------
// /postgres/clusters/create
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateParams {
    name: String,
    #[serde(default)]
    major: Option<u32>,
    #[serde(default)]
    base_image: Option<String>,
    #[serde(default)]
    budget_weight: Option<f64>,
    #[serde(default)]
    priority: Option<String>,
}

/// Create the cluster's data volume and socket directory, owned by the user
/// its base image runs PostgreSQL as.
///
/// Called under the cluster's lock once no record of it has been found.
// spec: PGCL#clusters
fn prepare_storage(
    state: &OiState,
    record: &ClusterRecord,
    ctx: &RequestCtx,
) -> Result<(), OiError> {
    let store = &state.driver.volume_store;
    let data = paths::data_volume(&record.name);
    let create = || {
        block_on(store.create(&data))
            .map_err(|e| OiError::internal(format!("creating the cluster's data volume: {e}")))
    };
    let mut created = create()?;
    if !created {
        // A create that was cut off between making the storage and recording
        // the cluster leaves storage here and no record, and the path is the
        // cluster's name's alone: no app's volume and no site volume is named
        // like it. So it is that create's, and is held rather than adopted or
        // left to refuse every later create of the name.
        hold_unrecorded_storage(state, record, ctx)?;
        created = create()?;
    }
    if !created {
        // Storage the runtime has no record of is nobody's to adopt.
        return Err(OiError::internal(format!(
            "storage already stands where the cluster's data would go: {}",
            store.path(&data).display()
        )));
    }
    let prepared = block_on(async {
        store
            .give_to(&store.path(&data), record.uid, record.gid)
            .await?;
        // spec: PGCL#reaching-a-cluster — the same step each start of a
        // container that mounts the directory takes, so the create makes it
        // no differently from the start that finds it gone after a restart.
        store
            .ensure_postgres_socket_dir(&record.name, record.uid, record.gid)
            .await
    });
    if let Err(e) = prepared {
        discard_storage(state, record);
        return Err(OiError::internal(format!(
            "preparing the cluster's storage: {e}"
        )));
    }
    Ok(())
}

/// Hold aside the storage found at the cluster's data path with no record of
/// the cluster, under the cluster's key as a deletion holds its data.
///
/// A hold that could not be carried out refuses the create, which would
/// otherwise make its storage over somebody's data.
// spec: ACTU#held-volumes
fn hold_unrecorded_storage(
    state: &OiState,
    record: &ClusterRecord,
    ctx: &RequestCtx,
) -> Result<(), OiError> {
    let name = &record.name;
    let key = record.key();
    let reason = format!("Postgres cluster {name}'s data volume found unrecorded at its creation");
    let held = block_on(state.driver.volume_store.hold_as(
        &paths::data_volume(name),
        paths::DATA_VOLUME,
        key.as_str(),
        &reason,
    ))
    .map_err(|e| {
        OiError::internal(format!(
            "storage with no record stands where the cluster's data would go, and could not be held: {e}"
        ))
    })?;
    if let Some(meta) = held {
        tracing::warn!(cluster = %name, held_id = %meta.id, "held storage found at the cluster's data path with no record of the cluster");
        ctx.events
            .held_volume_created(meta.id, &key, &meta.volume_name, &meta.reason);
    }
    Ok(())
}

/// Remove storage a create made before it failed.
fn discard_storage(state: &OiState, record: &ClusterRecord) {
    let data = paths::data_volume(&record.name);
    if let Err(e) = block_on(state.driver.volume_store.remove(&data)) {
        tracing::error!(cluster = %record.name, "removing the data volume of a failed create: {e}");
    }
    remove_run_dirs(state, &record.name);
}

fn remove_run_dirs(state: &OiState, name: &PostgresClusterName) {
    let store = &state.driver.volume_store;
    for (what, dir) in [
        ("socket", store.postgres_socket_dir(name)),
        ("configuration", store.postgres_conf_dir(name)),
    ] {
        if let Err(e) = std::fs::remove_dir_all(&dir)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(cluster = %name, "removing the cluster's {what} directory: {e}");
        }
    }
}

/// Pull the base image `image`, giving up after `limit`.
// spec: PGCL#images
fn pull(state: &OiState, image: &str, limit: Duration) -> Result<(), OiError> {
    let pulled = block_on(tokio::time::timeout(
        limit,
        state.container_runtime.pull_image(image),
    ));
    let failure = match pulled {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(e)) => e.to_string(),
        Err(_) => format!("the pull did not finish within {} seconds", limit.as_secs()),
    };
    Err(invalid(format!(
        "the base image could not be pulled, so its major version cannot be determined: {failure}"
    )))
}

/// Run the base image `image` to report its version and the ids it runs
/// PostgreSQL as, giving up after `limit`.
// spec: PGCL#images
fn probe_image(state: &OiState, image: &str, limit: Duration) -> Result<ExecOutput, OiError> {
    run_briefly(
        state,
        image::probe_spec(image),
        limit,
        "running the base image",
    )
}

/// Run `spec` to completion, giving up after `limit`, with `what` naming the
/// work for the errors it answers.
///
/// Giving up on a run stops nothing the container runtime started, so every
/// path that gives up removes the container: one whose program never exits
/// would stand for good, and a run that failed after creating it would be
/// left behind.
// spec: PGCL#images
fn run_briefly(
    state: &OiState,
    spec: ContainerSpec,
    limit: Duration,
    what: &str,
) -> Result<ExecOutput, OiError> {
    let container = spec.name.clone();
    let ran = block_on(tokio::time::timeout(
        limit,
        state.container_runtime.run_to_completion(spec),
    ));
    let gave_up = |how: String| {
        if let Err(e) = block_on(state.container_runtime.remove_container(&container, true)) {
            tracing::warn!(%container, "removing the container of {what}: {e}");
        }
        OiError::internal(how)
    };
    match ran {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(e)) => Err(gave_up(format!("{what}: {e}"))),
        Err(_) => Err(gave_up(format!(
            "{what} did not finish within {} seconds",
            limit.as_secs()
        ))),
    }
}

/// Pull `image` and learn what it runs, refusing it where its major version
/// is below the minimum, is not `major` where one is wanted, or cannot be
/// determined.
// spec: PGCL#images
fn probe_base_image(
    state: &OiState,
    image: &str,
    major: Option<u32>,
) -> Result<image::ImageFacts, OiError> {
    pull(state, image, PULL_WAIT)?;
    let output = probe_image(state, image, PROBE_WAIT)?;
    let facts = image::parse_probe(&output)
        .map_err(|e| invalid(format!("the base image is refused: {e}")))?;
    if facts.major < MIN_MAJOR {
        return Err(invalid(format!(
            "the base image runs PostgreSQL {}, and the major version must be {MIN_MAJOR} or later",
            facts.version
        )));
    }
    if let Some(major) = major
        && major != facts.major
    {
        return Err(invalid(format!(
            "the base image runs PostgreSQL {}, not major version {major}",
            facts.version
        )));
    }
    Ok(facts)
}

// spec: PGM#creating-a-cluster
// spec: PGCL#clusters
pub(crate) fn create_cluster(
    state: &OiState,
    params: CreateParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let name = cluster_name(&params.name)?;
    let weight = budget_weight(params.budget_weight.unwrap_or(1.0))?;
    // spec: PRIO#priority-setting
    let priority = match params.priority.as_deref() {
        Some(p) => app_priority(p)?,
        None => AppPriority::High,
    };
    // spec: PGM#creating-a-cluster
    // spec: PGCL#clusters
    let (major, base_image) = match params.base_image.as_deref().map(str::trim) {
        Some(image) if !image.is_empty() => (params.major, image.to_owned()),
        _ => {
            let catalog = catalog::read(state)?;
            let major = match params.major {
                Some(major) => major,
                None => catalog.latest_major().ok_or_else(|| {
                    invalid("the host catalog lists no base image to default to; name a base_image")
                })?,
            };
            let entry = catalog.base_image(major).ok_or_else(|| {
                invalid(format!(
                    "the host catalog lists no base image for major version {major}; name a base_image"
                ))
            })?;
            (Some(major), entry.image.clone())
        }
    };
    if let Some(major) = major
        && major < MIN_MAJOR
    {
        return Err(invalid(format!(
            "the major version must be {MIN_MAJOR} or later, got {major}"
        )));
    }
    // spec: PGCL#images
    check_registry(state, &base_image)?;

    // Refuse a name already taken before pulling anything. The check that
    // decides is the one under the lock below.
    if taken_name(state, &name)? {
        return Err(invalid(format!("a cluster named {name} already exists")));
    }

    let facts = probe_base_image(state, &base_image, major)?;

    let record = ClusterRecord {
        name: name.clone(),
        major: facts.major,
        base_image: base_image.clone(),
        version: Some(facts.version.clone()),
        uid: facts.uid,
        gid: facts.gid,
        budget_weight: weight,
        created_at: jiff::Timestamp::now().to_string(),
        extension_images: Vec::new(),
    };
    let key = record.key();

    let bundle = definition::bundle(&record);
    let seed =
        Seed::draw().map_err(|e| OiError::internal(format!("no seed could be drawn: {e:?}")))?;
    let app_seed = AppSeed::Ready(seed.clone());
    let (app, script_error) = crate::runtime::apps::evaluate(
        &key,
        &bundle,
        &BTreeMap::new(),
        &app_seed,
        super::apps::postgres_names(state, &key)?,
        &state.script_limits,
    );
    if let Some(e) = script_error {
        return Err(OiError::internal(format!(
            "the built-in cluster definition does not evaluate: {e}"
        )));
    }

    // spec: PGCL#cluster-deletion
    // Held from the check that decides the name is free to the commit that
    // takes it, and no longer: pulling the image and running the probe would
    // otherwise block this cluster's every other change.
    let _cluster = hold_cluster(state, &name);
    if taken_name(state, &name)? {
        return Err(invalid(format!("a cluster named {name} already exists")));
    }
    // spec: PGM#creating-a-cluster
    // Held to the commit, so no other change to the clusters' parts is
    // checked against a reading without this cluster.
    let _changes = state.driver.postgres_tuner.hold_changes();
    tuning::check_new(state, &record)?;

    prepare_storage(state, &record, ctx)?;

    // spec: PGCL#clusters
    let source = Source::built_in();
    let (record_owned, key_owned, bundle_owned, source_owned, cipher) = (
        record.clone(),
        key.clone(),
        Arc::clone(&bundle),
        source.clone(),
        Arc::clone(&state.cipher),
    );
    // spec: APPS#registration
    // The record, the cluster's registration and its install commit together,
    // and only then does the cluster's app appear in the registry.
    let committed = state.db.call(move |db| {
        db.atomically(|db| {
            if !clusters::insert(db, &record_owned)? {
                return Err(rusqlite::Error::StatementChangedRows(0));
            }
            super::apps::persist_app_fields(db, &key_owned, 0, false, false)?;
            store_app_seed(db, &cipher, &key_owned, &seed)?;
            let generation =
                generations::bump_register(db, &key_owned, &bundle_owned, &source_owned)?;
            super::apps::persist_app_fields(db, &key_owned, generation, true, false)?;
            priority::save_app_priority(db, &key_owned, priority)?;
            let install_seq = AppRegistry::record_install_completed(db, &key_owned)?;
            // spec: GRUN#app-setup
            gates::store::mark_set_up(db, &key_owned)?;
            Ok((generation, install_seq))
        })
    });
    let (generation, install_seq) = match committed {
        Ok(v) => v,
        Err(e) => {
            discard_storage(state, &record);
            return Err(OiError::internal(format!("recording the cluster: {e}")));
        }
    };

    super::apps::record_initial_run(state, &key, &bundle, &app_seed, generation, &app, None);

    {
        let mut reg = state.registry.write();
        let entry = reg.insert_registered(
            key.clone(),
            bundle,
            source,
            app,
            None,
            Arc::clone(&state.tick_notify),
            generation,
            app_seed,
        );
        entry.kind = AppKind::PostgresCluster(name.clone());
        *entry.phase.lock() = AppPhase::Installed;
        entry.install_seq = Some(install_seq);
    }
    if let Some(entry) = state.registry.read().get(key.as_str()) {
        super::apps::sync_fault_state(&state.db, entry);
    }

    tracing::info!(cluster = %name, major = facts.major, image = %base_image, "created Postgres cluster");
    // spec: PGCL#clusters
    ctx.events
        .postgres_cluster_created(&name, facts.major, &base_image);
    state.tick_notify.notify_one();
    Ok(json!({ "created": true }))
}

// ---------------------------------------------------------------------------
// /postgres/clusters/update
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateParams {
    name: String,
    /// Left out: unchanged. `null`: the host catalog's current image for the
    /// cluster's major version.
    #[serde(default, deserialize_with = "present")]
    base_image: Option<Option<String>>,
    #[serde(default)]
    budget_weight: Option<f64>,
    #[serde(default)]
    priority: Option<String>,
}

/// A member that is present, `null` included, as `Some`; serde's default
/// takes `null` for a member left out.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// The base image an update asks for, as the request read the cluster.
struct RequestedBaseImage {
    /// The base image the cluster was recorded with when the request was
    /// read, so a change made meanwhile is neither overwritten unseen nor
    /// taken for the one asked for.
    from: String,
    /// The image to move to, or `None` where the cluster already ran the one
    /// asked for.
    change: Option<NewBaseImage>,
}

/// What rendering a cluster's definition and planning its extension images
/// rest on, so that work done before the cluster's lock is known to still
/// hold once the lock is taken.
// spec: PGCL#extensions
// spec: PGCL#images
fn rests_on(record: &ClusterRecord) -> (u32, String, u32, u32, Vec<RunningImage>) {
    (
        record.major,
        record.base_image.clone(),
        record.uid,
        record.gid,
        record.extension_images.clone(),
    )
}

/// A cluster's definition rendered from a record it is to move to, ready to
/// be adopted once the record is written.
struct Rebuilt {
    bundle: Arc<seedling_bundle::Bundle>,
    app: crate::defs::app::App,
    seed: AppSeed,
}

/// Render `next`'s definition and evaluate it, before anything is written.
///
/// The cluster's definition is rendered from its record, so a record a change
/// moves the cluster to is a new definition, which is evaluated first so that
/// one that does not evaluate changes nothing.
// spec: PGCL#images
// spec: PGCL#extensions
fn rebuild(state: &OiState, next: &ClusterRecord) -> Result<Rebuilt, OiError> {
    let key = next.key();
    let bundle = definition::bundle(next);
    let seed = registered_seed(state, &key)?;
    let (app, script_error) = crate::runtime::apps::evaluate(
        &key,
        &bundle,
        &BTreeMap::new(),
        &seed,
        super::apps::postgres_names(state, &key)?,
        &state.script_limits,
    );
    if let Some(e) = script_error {
        return Err(OiError::internal(format!(
            "the built-in cluster definition does not evaluate: {e}"
        )));
    }
    Ok(Rebuilt { bundle, app, seed })
}

/// Put a [`Rebuilt`] definition in the registry under `generation`, the
/// generation its record was written with.
///
/// Called only after that write has committed: the definition is durable by
/// the time it is observable, so a crash between the two leaves the registry
/// behind the record rather than ahead of it.
// spec: PGCL#clusters
fn adopt_rebuilt(state: &OiState, key: &AppName, rebuilt: Rebuilt, generation: u64) {
    let Rebuilt { bundle, app, seed } = rebuilt;
    super::apps::record_initial_run(state, key, &bundle, &seed, generation, &app, None);
    // Durable; now observable.
    state.registry.write().replace_definition(
        key,
        bundle,
        Source::built_in(),
        app,
        None,
        generation,
    );
    if let Some(entry) = state.registry.read().get(key.as_str()) {
        super::apps::sync_fault_state(&state.db, entry);
    }
}

/// A base image to move a cluster to, with what its probe read of it.
struct NewBaseImage {
    image: String,
    facts: image::ImageFacts,
}

/// The base image an update asks for, pulled and probed where the cluster
/// does not already run it.
///
/// Runs outside the cluster's lock: a pull takes minutes, and the lock holds
/// up the cluster's every other change.
// spec: PGCL#images
// spec: PGM#changing-a-cluster
fn new_base_image(
    state: &OiState,
    name: &PostgresClusterName,
    requested: Option<String>,
) -> Result<RequestedBaseImage, OiError> {
    let record = existing(state, name)?;
    let image = match requested.as_deref().map(str::trim) {
        Some("") => return Err(invalid("base_image must not be empty")),
        Some(image) => image.to_owned(),
        None => catalog::read(state)?
            .base_image(record.major)
            .map(|e| e.image.clone())
            .ok_or_else(|| {
                invalid(format!(
                    "the host catalog lists no base image for major version {}",
                    record.major
                ))
            })?,
    };
    check_registry(state, &image)?;
    if image == record.base_image {
        return Ok(RequestedBaseImage {
            from: record.base_image,
            change: None,
        });
    }
    let facts = probe_base_image(state, &image, Some(record.major))?;
    Ok(RequestedBaseImage {
        from: record.base_image,
        change: Some(NewBaseImage { image, facts }),
    })
}

// spec: PGM#changing-a-cluster
pub(crate) fn update_cluster(
    state: &Arc<OiState>,
    params: UpdateParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let name = cluster_name(&params.name)?;
    let weight = params.budget_weight.map(budget_weight).transpose()?;
    let priority = params.priority.as_deref().map(app_priority).transpose()?;
    let requested = params
        .base_image
        .map(|requested| new_base_image(state, &name, requested))
        .transpose()?;

    let (ran, base_image) = match requested {
        Some(requested) => (Some(requested.from), requested.change),
        None => (None, None),
    };
    let mut changes = Map::new();
    if let Some(new) = &base_image {
        changes.insert("base_image".to_owned(), json!(new.image));
    }
    if let Some(w) = weight {
        changes.insert("budget_weight".to_owned(), json!(w));
    }
    if let Some(p) = priority {
        changes.insert("priority".to_owned(), json!(p.as_str()));
    }
    if changes.is_empty() {
        return Err(invalid("the request changes nothing"));
    }

    let planned = existing(state, &name)?;
    let key = planned.key();
    // Asked before the rendering, so a weight the tuning refuses does not
    // cost a pull and a plan first; the one under the lock below is the one
    // the change rests on.
    if let Some(w) = weight {
        tuning::check_weight(state, &name, w)?;
    }
    // spec: PGCL#images
    // The cluster's definition is rendered from its record, so a new base
    // image is a new definition, evaluated before anything is written.
    //
    // Rendered before the lock and the tuning hold, as the base image's own
    // pull is: working out the extension images pulls and runs an image for
    // each of the host catalog's entries, and the hold is what every app's
    // definition and parameter changes wait on. What it rested on is checked
    // under them.
    let rebuilt = match &base_image {
        None => None,
        Some(new) => {
            let mut next = planned.clone();
            next.base_image = new.image.clone();
            next.version = Some(new.facts.version.clone());
            next.uid = new.facts.uid;
            next.gid = new.facts.gid;
            // spec: PGCL#extensions
            next.extension_images = extensions::plan_images(state, &next)?;
            let rebuilt = rebuild(state, &next)?;
            Some((next, rebuilt))
        }
    };

    let _cluster = hold_cluster(state, &name);
    let _changes = state.driver.postgres_tuner.hold_changes();
    let record = existing(state, &name)?;
    // spec: PGM#changing-a-cluster
    // Compared under the lock, so a request whose image the cluster already
    // ran is a no-op only while it still runs it.
    if let Some(ran) = &ran
        && record.base_image != *ran
    {
        return Err(invalid(format!(
            "cluster {name}'s base image changed to {} while this request ran",
            record.base_image
        )));
    }
    if rebuilt.is_some() && rests_on(&record) != rests_on(&planned) {
        return Err(invalid(format!(
            "cluster {name} changed while this request rendered its definition; \
             ask for the change again"
        )));
    }
    // spec: PGM#changing-a-cluster
    if let Some(w) = weight {
        tuning::check_weight(state, &name, w)?;
    }

    let (name_owned, key_owned) = (name.clone(), key.clone());
    let written = rebuilt
        .as_ref()
        .map(|(next, rebuilt)| (next.clone(), Arc::clone(&rebuilt.bundle)));
    let generation = state
        .db
        .call(move |db| {
            db.atomically(|db| {
                if let Some(w) = weight {
                    clusters::set_budget_weight(db, &name_owned, w)?;
                }
                // spec: PRIO#priority-setting
                if let Some(p) = priority {
                    priority::save_app_priority(db, &key_owned, p)?;
                }
                let Some((next, bundle)) = written else {
                    return Ok(None);
                };
                clusters::set_base_image(
                    db,
                    &name_owned,
                    &next.base_image,
                    next.version.as_deref().unwrap_or_default(),
                    next.uid,
                    next.gid,
                )?;
                clusters::set_extension_images(db, &name_owned, &next.extension_images)?;
                // spec: PGCL#clusters
                generations::bump_script_update(db, &key_owned, &bundle, &Source::built_in(), None)
                    .map(Some)
            })
        })
        .map_err(|e| OiError::internal(format!("recording the change: {e}")))?;

    if let (Some((_, rebuilt)), Some(generation)) = (rebuilt, generation) {
        adopt_rebuilt(state, &key, rebuilt, generation);
    }

    // spec: PGCL#clusters
    ctx.events.postgres_cluster_updated(&name, changes);

    if let Some(new) = base_image {
        restart_on_new_base_image(state, &record, &key, ctx, &new.image);
    }
    state.tick_notify.notify_one();
    Ok(json!({ "updated": true }))
}

/// Restart the cluster on the base image just recorded, and announce the
/// restart once it has happened.
///
/// The restart is recorded only now, after the new definition is in the
/// registry, so a container carrying its generation runs the new image. The
/// update answers once the change is recorded, as a create does, without
/// waiting for the cluster to run; a thread waits for that, and announces it.
///
/// The change is durable and announced by now, so nothing here fails the
/// request: a new definition replaces the cluster's container whether or not
/// its restart is recorded, and a restart that cannot be recorded only goes
/// unannounced.
// spec: PGCL#images
// spec: PGM#changing-a-cluster
fn restart_on_new_base_image(
    state: &Arc<OiState>,
    record: &ClusterRecord,
    key: &AppName,
    ctx: &RequestCtx,
    image: &str,
) {
    let key_owned = key.clone();
    let generation = match state
        .db
        .call(move |db| restart_gens::bump_restart_gen(db, &key_owned, definition::DEPLOYMENT))
    {
        Ok(generation) => generation,
        Err(e) => {
            tracing::error!(
                cluster = %record.name,
                image,
                "recording the cluster's restart on its new base image failed; it moves to the image \
                 all the same, but its restart goes unannounced: {e}"
            );
            return;
        }
    };
    let (state, record, key, events) = (
        Arc::clone(state),
        record.clone(),
        key.clone(),
        ctx.events.clone(),
    );
    std::thread::spawn(
        move || match await_restart(&state, &record, &key, generation) {
            Ok(Restarted::Yes) => {
                events.postgres_cluster_restarted(&record.name, "base_image");
            }
            Ok(Restarted::NotYet(observed)) => {
                tracing::warn!(
                    cluster = %record.name,
                    state = observed.as_str(),
                    "the cluster is not yet running on its new base image; its restart goes on unannounced"
                );
            }
            Err(e) => {
                tracing::info!(cluster = %record.name, "the cluster went before its restart on a new base image: {}", e.message);
            }
        },
    );
}

/// The seed the cluster's app is registered with.
fn registered_seed(state: &OiState, key: &AppName) -> Result<AppSeed, OiError> {
    state
        .registry
        .read()
        .get(key.as_str())
        .map(|entry| entry.seed.clone())
        .ok_or_else(|| {
            OiError::internal(format!(
                "cluster {key}'s workloads are not registered, so its definition cannot change"
            ))
        })
}

// ---------------------------------------------------------------------------
// /postgres/clusters/restart
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NameParams {
    name: String,
}

/// Whether the cluster's server answers.
fn answering(state: &OiState, record: &ClusterRecord) -> bool {
    let reach = block_on(probe::reach(
        &state.driver.volume_store.postgres_socket_dir(&record.name),
    ));
    if let Reach::Failed(reason) = &reach {
        tracing::debug!(cluster = %record.name, %reason, "could not tell whether the cluster answers");
    }
    matches!(reach, Reach::Accepting { .. })
}

/// The restart generation the container running the cluster was started with,
/// where that can be told.
enum StartedWith {
    /// The container carries this generation. One started before any restart
    /// was recorded carries no generation, which is generation 0.
    Generation(u64),
    /// No container runs the cluster: the reconciler has not created one yet,
    /// or has taken the old one away to put its replacement in its place.
    NoContainer,
    /// Which generation the container carries could not be told, which is
    /// neither a container at a generation nor no container at all.
    Unknown(String),
}

/// The containers of the cluster's deployment, none where the reconciler has
/// not created one yet.
///
/// They are those carrying the identity recorded for the deployment's
/// instance, rather than any container whose name is shaped like the
/// cluster's. A replaced container can still stand beside its replacement.
fn containers_of(state: &OiState, key: &AppName) -> Result<Vec<ContainerSummary>, String> {
    let lookup = key.clone();
    let instance = state
        .db
        .call(move |db| history::instances_for_app(db, &lookup))
        .map_err(|e| format!("reading the cluster's instances: {e}"))?
        .into_iter()
        .find(|instance| {
            instance.kind == ResourceKind::Deployment
                && instance.name.as_deref() == Some(definition::DEPLOYMENT)
        });
    // The reconciler records the instance before it creates the container, so
    // an instance it has not recorded has no container either.
    let Some(instance) = instance else {
        return Ok(Vec::new());
    };
    let id = instance.id.to_hex();
    block_on(state.container_runtime.list(ContainerFilter {
        label: Some((INSTANCE_LABEL, &id)),
        ..ContainerFilter::default()
    }))
    .map_err(|e| format!("listing the cluster's containers: {e}"))
}

/// The restart generation the container running the cluster's deployment was
/// started with. Where a replaced container still stands beside its
/// replacement, the generation is the latest of theirs.
// spec: CTL#deployment-restart
fn started_with(state: &OiState, key: &AppName) -> StartedWith {
    let containers = match containers_of(state, key) {
        Ok(containers) => containers,
        Err(e) => return StartedWith::Unknown(e),
    };
    let mut latest: Option<u64> = None;
    for container in containers {
        let generation = match container.labels.get(RESTART_GEN_LABEL) {
            // A container started before any restart was recorded for the
            // deployment carries no generation, which is generation 0.
            None => 0,
            Some(generation) => match generation.parse() {
                Ok(generation) => generation,
                Err(e) => {
                    return StartedWith::Unknown(format!(
                        "the restart generation {generation:?} of container {}: {e}",
                        container.name
                    ));
                }
            },
        };
        latest = Some(latest.map_or(generation, |latest: u64| latest.max(generation)));
    }
    match latest {
        Some(generation) => StartedWith::Generation(generation),
        None => StartedWith::NoContainer,
    }
}

/// Whether the restart recorded as generation `wanted` has been applied: the
/// container running the cluster was started with that generation or a later
/// one, which only a container created since the restart was recorded can
/// carry.
///
/// What could not be told is not an applied restart, and neither is a cluster
/// with no container: the wait goes on until one of them answers for itself.
// spec: CTL#deployment-restart
fn replaced(started_with: &StartedWith, wanted: u64) -> bool {
    match started_with {
        StartedWith::Generation(generation) => *generation >= wanted,
        StartedWith::NoContainer | StartedWith::Unknown(_) => false,
    }
}

/// Answer `not_found` for a restart whose cluster has been deleted since the
/// restart was recorded.
///
/// While the cluster's app is installed nothing more is read. Otherwise a
/// deletion is under way or done: one that gives up starts the cluster again,
/// in a container that carries the restart's generation, so the wait goes on
/// until the record is gone. A record that could not be read is neither gone
/// nor still there.
// spec: PGM#requests
fn still_recorded(
    state: &OiState,
    name: &PostgresClusterName,
    key: &AppName,
) -> Result<(), OiError> {
    if phase_of(state, key).is_some_and(|p| *p.lock() == AppPhase::Installed) {
        return Ok(());
    }
    existing(state, name).map(drop)
}

// spec: PGM#restarting-a-cluster
// spec: PGCL#settings
pub(crate) fn restart_cluster(
    state: &Arc<OiState>,
    params: NameParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let name = cluster_name(&params.name)?;
    // Nothing that waits on the cluster itself runs under the lock, which
    // this cluster's every other change waits on.
    let planned = existing(state, &name)?;
    let running = |record: &ClusterRecord| {
        phase_of(state, &record.key()).is_some_and(|p| *p.lock() == AppPhase::Installed)
    };
    // Asked before the planning, so a cluster that is not running its
    // workloads is refused without pulling anything; the lock's own check
    // below is the one the restart rests on.
    if !running(&planned) {
        return Err(invalid(format!(
            "cluster {name} is not running its workloads"
        )));
    }
    // spec: PGCL#extensions
    // The extension images are worked out only now, as a restart is
    // recorded, so a cluster keeps the images it started with until then.
    // Working them out pulls and runs an image for each of the host
    // catalog's entries and connects to every database on the cluster, so it
    // happens before the lock, and what it rested on is checked under it.
    let images = extensions::plan_images(state, &planned)?;

    let (record, key, generation) = {
        let _cluster = hold_cluster(state, &name);
        let record = existing(state, &name)?;
        let key = record.key();
        if !running(&record) {
            return Err(invalid(format!(
                "cluster {name} is not running its workloads"
            )));
        }
        if rests_on(&record) != rests_on(&planned) {
            return Err(invalid(format!(
                "cluster {name} changed while this request worked out its extension images; \
                 ask for the restart again"
            )));
        }
        extensions::apply_images(state, &record, images)?;

        // spec: CTL#deployment-restart
        // The cluster's container is respecified, which replaces it.
        let key_owned = key.clone();
        let generation = state
            .db
            .call(move |db| restart_gens::bump_restart_gen(db, &key_owned, definition::DEPLOYMENT))
            .map_err(|e| OiError::internal(format!("recording the restart: {e}")))?;
        state.tick_notify.notify_one();
        (record, key, generation)
    };

    match await_restart(state, &record, &key, generation)? {
        Restarted::Yes => {
            // spec: PGCL#clusters
            ctx.events.postgres_cluster_restarted(&name, "operator");
            Ok(json!({ "restarted": true }))
        }
        Restarted::NotYet(observed) => Err(OiError::internal(format!(
            "cluster {name} is not running again yet; it is {}, and the restart goes on",
            observed.as_str()
        ))),
    }
}

/// How a wait for a restart ended.
enum Restarted {
    /// The cluster runs again in a container carrying the restart's
    /// generation or a later one.
    Yes,
    /// The wait ran out with the cluster in this state.
    NotYet(cluster_state::ClusterState),
}

/// Wait up to [`RESTART_WAIT`] for the restart recorded as `generation` to be
/// applied, answering `not_found` where the cluster is deleted meanwhile.
// spec: PGM#restarting-a-cluster
fn await_restart(
    state: &OiState,
    record: &ClusterRecord,
    key: &AppName,
    generation: u64,
) -> Result<Restarted, OiError> {
    let name = &record.name;
    let deadline = Instant::now() + RESTART_WAIT;
    let mut pauses = restart_pauses();
    loop {
        // The cluster's lock is not held across the wait, so a deletion may
        // land in it, and the wait is for nothing once it has.
        still_recorded(state, name, key)?;
        let started_with = started_with(state, key);
        if let StartedWith::Unknown(reason) = &started_with {
            tracing::debug!(cluster = %name, %reason, "could not tell whether the cluster's container has been replaced");
        }
        // spec: PGM#restarting-a-cluster
        // The restart is answered once the container the restart replaces is
        // gone and its replacement's server answers, so a cluster that was
        // down when the restart was asked for is answered for too, and the
        // answer still means the cluster is running again.
        if replaced(&started_with, generation) && answering(state, record) {
            return Ok(Restarted::Yes);
        }
        let now = Instant::now();
        if now >= deadline {
            let observed = observe(state, record, &crash_looping_apps(state)).state;
            return Ok(Restarted::NotYet(observed));
        }
        // spec: PGM#restarting-a-cluster
        // The last pause ends at the deadline, so the answer comes at it.
        let pause = pauses.next().unwrap_or(RESTART_POLL_MAX);
        std::thread::sleep(pause.min(deadline - now));
    }
}

/// The pauses between a restart's looks at the cluster.
///
/// Nothing announces that the reconciler has replaced the cluster's container
/// or that its server has come to answer, so each look reads the cluster's
/// instances, lists its containers and tries a connection. A restart is often
/// over in seconds, so the first looks come quickly, and the pauses double
/// from there to a few seconds, which a restart running long waits for at no
/// great cost.
fn restart_pauses() -> impl Iterator<Item = Duration> {
    std::iter::successors(Some(POLL), |pause| Some((*pause * 2).min(RESTART_POLL_MAX)))
}

// ---------------------------------------------------------------------------
// /postgres/clusters/delete
// ---------------------------------------------------------------------------

/// The hold an earlier attempt at deleting this cluster made of its data: the
/// latest held under the cluster's key from its data volume since the cluster
/// was created, so a hold left by an earlier cluster of the same name is not
/// taken for it.
// spec: PGM#deleting-a-cluster
fn earlier_hold(state: &OiState, record: &ClusterRecord) -> Result<Option<HeldVolumeId>, String> {
    let created: jiff::Timestamp = record
        .created_at
        .parse()
        .map_err(|e| format!("the cluster's creation time cannot be read: {e}"))?;
    let key = record.key();
    let data = paths::data_volume(&record.name);
    let mut latest: Option<(jiff::Timestamp, HeldVolumeId)> = None;
    for held in state
        .driver
        .volume_store
        .list_held()
        .map_err(|e| e.to_string())?
    {
        if held.app != key.as_str()
            || held.volume_name != paths::DATA_VOLUME
            || held.display_name != data.as_str()
        {
            continue;
        }
        let at: jiff::Timestamp = held
            .held_at
            .parse()
            .map_err(|e| format!("held volume {} has no readable time: {e}", held.id))?;
        if at >= created && latest.is_none_or(|(seen, _)| at > seen) {
            latest = Some((at, held.id));
        }
    }
    Ok(latest.map(|(_, id)| id))
}

/// Set the cluster's app back to installed after a deletion that cannot go on.
fn reinstall(state: &OiState, key: &AppName, phase: &Arc<Mutex<AppPhase>>) {
    let (key_owned, phase_owned) = (key.clone(), Arc::clone(phase));
    if let Err(e) = state
        .db
        .call(move |db| transition_phase(&phase_owned, AppPhase::Installed, db, &key_owned))
    {
        tracing::error!(app = %key, "starting a cluster again after a failed deletion: {e}");
    }
    state.tick_notify.notify_one();
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteParams {
    name: String,
    #[serde(default)]
    unmap: bool,
}

/// Why a cluster's data is held: its deletion, with the databases held on it
/// and those that were mapped to it, since nothing else says from then on
/// that the data has them.
// spec: PGCL#cluster-deletion
fn deletion_reason(
    name: &PostgresClusterName,
    held: &[runtime_held::HeldDatabase],
    unmapped: &[mappings::Mapping],
) -> String {
    let mut reason = format!("Postgres cluster {name} deleted");
    if !held.is_empty() {
        let named: Vec<String> = held
            .iter()
            .map(|held| format!("{} as {}", held.who(), held.dbname))
            .collect();
        reason.push_str(&format!("; held databases on it: {}", named.join(", ")));
    }
    if !unmapped.is_empty() {
        reason.push_str(&format!(
            "; databases mapped to it: {}",
            mappings::describe(unmapped)
        ));
    }
    reason
}

// spec: PGM#deleting-a-cluster
// spec: PGCL#cluster-deletion
pub(crate) fn delete_cluster(
    state: &OiState,
    params: DeleteParams,
    ctx: &RequestCtx,
) -> HandlerResult {
    let name = cluster_name(&params.name)?;
    // spec: PGCL#cluster-deletion
    // Held from the check that no mapping names the cluster through to its
    // record being gone, so no mapping can arrive in between. It is this
    // cluster's alone, so the wait for its containers to stop, up to five
    // minutes, holds up nothing else.
    let _cluster = hold_cluster(state, &name);
    let record = existing(state, &name)?;
    // spec: PGCL#cluster-deletion
    let lookup = name.clone();
    let (mapped, held_databases) = state
        .db
        .call(move |db| -> rusqlite::Result<_> {
            Ok((
                mappings::to_cluster(db, &lookup)?,
                runtime_held::on(db, &lookup)?,
            ))
        })
        .map_err(|e| OiError::internal(format!("reading the databases on the cluster: {e}")))?;
    if params.unmap {
        // spec: PGM#deleting-a-cluster
        // The databases of a cluster that runs can be held on it, so only one
        // known not to be running is deleted from under them.
        let observed = observe(state, &record, &crash_looping_apps(state)).state;
        if !matches!(
            observed,
            ClusterState::Starting | ClusterState::Stopped | ClusterState::Failed
        ) {
            return Err(invalid(format!(
                "cluster {name} is {}, and is deleted with its mappings only while it is known \
                 not to be running; unmap its databases first",
                observed.as_str()
            )));
        }
    } else if !mapped.is_empty() {
        return Err(invalid(format!(
            "cluster {name} has Postgres databases mapped to it: {}",
            mappings::describe(&mapped)
        )));
    }
    let key = record.key();
    let phase = phase_of(state, &key).ok_or_else(|| {
        OiError::internal(format!(
            "cluster {name}'s workloads are not registered, so it cannot be stopped"
        ))
    })?;

    // Stop the cluster: its app's teardown stops its instances.
    if *phase.lock() == AppPhase::Installed {
        let (key_owned, phase_owned) = (key.clone(), Arc::clone(&phase));
        state
            .db
            .call(move |db| transition_phase(&phase_owned, AppPhase::Uninstalling, db, &key_owned))
            .map_err(|e| OiError::internal(format!("recording the cluster's stop: {e}")))?;
        state.tick_notify.notify_one();
    }
    let deadline = Instant::now() + STOP_WAIT;
    while *phase.lock() != AppPhase::NotInstalled {
        if Instant::now() >= deadline {
            reinstall(state, &key, &phase);
            return Err(OiError::internal(format!(
                "cluster {name} did not stop in time, and is being started again"
            )));
        }
        std::thread::sleep(POLL);
    }

    // spec: ACTU#held-volumes
    let reason = deletion_reason(&name, &held_databases, &mapped);
    let held = match block_on(state.driver.volume_store.hold_as(
        &paths::data_volume(&name),
        paths::DATA_VOLUME,
        key.as_str(),
        &reason,
    )) {
        Ok(held) => held,
        Err(e) => {
            reinstall(state, &key, &phase);
            return Err(OiError::internal(format!(
                "the cluster's data could not be held, so it is kept: {e}"
            )));
        }
    };
    let held_id = match &held {
        Some(meta) => {
            ctx.events
                .held_volume_created(meta.id, &key, &meta.volume_name, &meta.reason);
            Some(meta.id)
        }
        // Nothing stood at the data's path: an earlier attempt at this
        // deletion may have held it and then failed to remove the record.
        None => earlier_hold(state, &record).map_err(|e| {
            OiError::internal(format!(
                "could not tell whether the cluster's data is already held: {e}"
            ))
        })?,
    };

    // spec: TRD#deregistration
    // spec: PGCL#cluster-deletion
    // Every fault filed against the key goes with the rest of its state.
    let (name_owned, key_owned) = (name.clone(), key.clone());
    state
        .db
        .call(move |db| {
            db.atomically(|db| {
                // The databases go with the cluster's data, so nothing of
                // them is held.
                for mapping in mappings::to_cluster(db, &name_owned)? {
                    mappings::remove(db, &mapping.app, &mapping.database)?;
                }
                runtime_held::discard_on_cluster(db, &name_owned)?;
                clusters::delete(db, &name_owned)?;
                super::apps::discard_app_state(db, &key_owned)
            })
        })
        .map_err(|e| {
            OiError::internal(format!(
                "the cluster's data is held, but its record could not be removed: {e}"
            ))
        })?;
    state.registry.write().deregister(key.as_str());
    remove_run_dirs(state, &name);

    tracing::info!(cluster = %name, ?held_id, "deleted Postgres cluster");
    // spec: PGCL#clusters
    ctx.events.postgres_cluster_deleted(&name, held_id);
    for mapping in &mapped {
        ctx.events
            .postgres_database_unmapped(&mapping.app, &mapping.database, &name, None);
    }
    // An uninstall can be waiting to hold a database that went with it.
    state.tick_notify.notify_one();
    let unmapped: Vec<Value> = mapped
        .iter()
        .map(|mapping| json!({ "app": mapping.app, "database": mapping.database }))
        .collect();
    Ok(json!({ "deleted": true, "held_id": held_id, "unmapped": unmapped }))
}

#[cfg(test)]
mod tests;
