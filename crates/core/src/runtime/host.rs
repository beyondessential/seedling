//! The host checks and facts, run on each report tick and held whole for the
//! host report and the operator interface.
//!
//! Each check and each fact lookup runs in a task of its own, which the runner
//! stops waiting for at its time limit and leaves running. A task still running
//! from an earlier tick is not started again until it finishes.

use std::{
    collections::{BTreeSet, HashSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use bestool_alertd::check::CheckStatus;
use bestool_canopy::schema;
use futures_util::{FutureExt, future::join_all};
use jiff::Timestamp;
use parking_lot::RwLock;
use seedling_protocol::host::{CheckInstance, CheckResult, HealthCheck, HostFacts, HostResult};
use tokio::{task::JoinHandle, time::Instant};

use crate::{
    oi::state::OiState,
    runtime::{
        canopy::{HOST_CHECK_LIMIT, HOST_FACT_LIMIT, PUBLIC_ADDRESS_LIMIT},
        db::DbHandle,
        history,
        identity::VolumeName,
        site_volumes::{self, SiteVolumeKind},
    },
    sysconst::{self, SystemFacts},
    system::{
        BoxFuture, System,
        host_report::{BTRFS_CHECK, Check, HostCheck, HostSource, btrfs, take_system_facts},
    },
};

#[cfg(test)]
mod tests;

/// How often each public address is looked up while the host is enrolled.
// spec: HOST#public-addresses
pub const PUBLIC_ADDRESS_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The host checks and facts of one report tick, held whole.
// spec: STS#host-checks
#[derive(Debug, Clone, Default)]
pub struct HostSnapshot {
    /// When the tick's checks finished, the last of them finishing or reaching
    /// its limit; `None` before the first tick.
    pub checked_at: Option<Timestamp>,
    pub facts: HostFacts,
    pub checks: Vec<Check>,
    /// Where Tailscale Serve exposes the web interface on the tailnet, as of
    /// the tick; the root of the console. `None` while there is none.
    // spec: HOST#console-address
    pub console_address: Option<String>,
}

impl HostSnapshot {
    /// The snapshot as `/server/host` gives it, with each check as the host
    /// report carries it.
    // spec: STS#host-checks
    pub fn to_result(&self) -> HostResult {
        HostResult {
            checked_at: self.checked_at,
            facts: self.facts.clone(),
            checks: self
                .checks
                .iter()
                .map(|check| reported(check.to_health_check()))
                .collect(),
        }
    }
}

/// A check in the host report's wire form, member for member.
fn reported(check: schema::HealthCheck) -> HealthCheck {
    HealthCheck {
        check: check.check,
        result: check.result.map(result),
        detail: check.detail,
        instances: check.instances.map(|instances| {
            instances
                .into_iter()
                .map(|(key, instance)| {
                    let instance = CheckInstance {
                        result: result(instance.result),
                        label: instance.label,
                        detail: instance.detail,
                    };
                    (key, instance)
                })
                .collect()
        }),
    }
}

fn result(result: schema::CheckResult) -> CheckResult {
    match result {
        schema::CheckResult::Passed => CheckResult::Passed,
        schema::CheckResult::Warning => CheckResult::Warning,
        schema::CheckResult::Failed => CheckResult::Failed,
        schema::CheckResult::Broken => CheckResult::Broken,
        schema::CheckResult::Skipped => CheckResult::Skipped,
    }
}

/// Where the console address is read from.
pub trait ConsoleSource: Send + Sync + 'static {
    /// The console address, given the HTTP listener addresses the connected web
    /// interfaces report.
    ///
    /// `Ok(None)` where Tailscale Serve exposes none of them, and `Err` where
    /// its configuration cannot be read.
    // spec: HOST#console-address
    fn console_address(
        &self,
        listeners: BTreeSet<SocketAddr>,
    ) -> BoxFuture<'static, Result<Option<String>, String>>;
}

/// The host paths of the volumes the runtime holds records of.
#[derive(Debug, Clone, Default)]
pub struct VolumeRecords(HashSet<PathBuf>);

impl VolumeRecords {
    pub fn new(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        Self(paths.into_iter().collect())
    }

    // spec: HOST#unrecorded-subvolumes
    fn hold(&self, path: &Path) -> bool {
        self.0.contains(path)
    }
}

/// Where the runtime's volume records are read from. Reading may block.
pub trait VolumeRecordSource: Send + Sync + 'static {
    fn read(&self) -> Result<VolumeRecords, String>;
}

/// The runtime's own volume records.
pub struct RuntimeVolumeRecords {
    db: DbHandle,
    driver: Arc<System>,
}

impl RuntimeVolumeRecords {
    pub fn new(db: DbHandle, driver: Arc<System>) -> Self {
        Self { db, driver }
    }
}

impl VolumeRecordSource for RuntimeVolumeRecords {
    // spec: HOST#unrecorded-subvolumes
    fn read(&self) -> Result<VolumeRecords, String> {
        let store = &self.driver.volume_store;
        let mut paths: HashSet<PathBuf> = store.creating().into_iter().collect();
        let (volumes, sites) = self
            .db
            .call(|db| {
                Ok::<_, rusqlite::Error>((
                    history::named_volume_instances(db)?,
                    site_volumes::list(db)?,
                ))
            })
            .map_err(|e| format!("cannot read the volume records: {e}"))?;
        paths.extend(
            volumes
                .iter()
                .map(|volume| store.path(&VolumeName::of_instance(volume))),
        );
        paths.extend(
            sites
                .iter()
                .filter(|site| !matches!(site.kind, SiteVolumeKind::Bind { .. }))
                .map(|site| store.site_path(site.name.as_str())),
        );
        let held = store
            .list_held()
            .map_err(|e| format!("cannot read the held volumes: {e}"))?;
        paths.extend(held.into_iter().map(|held| held.path));
        Ok(VolumeRecords(paths))
    }
}

/// Grade `btrfs` over `filesystems`, counting each subvolume reachable at no
/// recorded path as unrecorded.
// spec: HOST#unrecorded-subvolumes
pub fn grade_btrfs(
    filesystems: &[btrfs::Filesystem],
    records: Result<VolumeRecords, String>,
) -> Check {
    match records {
        Ok(records) => btrfs::grade(filesystems, &|path| records.hold(path)),
        Err(why) => without_unrecorded_count(btrfs::grade(filesystems, &|_| true), &why),
    }
}

/// `btrfs` graded with no subvolume counted as unrecorded, as it is when the
/// records that would say which are cannot be read: the count left out, and
/// each instance that would have carried it at least a warning saying why.
// spec: HOST#unrecorded-subvolumes
fn without_unrecorded_count(check: Check, why: &str) -> Check {
    let Check {
        name,
        details,
        instances: Some(instances),
        payload_extras,
        stats,
        ..
    } = check
    else {
        return check;
    };
    let error = format!("cannot read the runtime's volume records: {why}");
    let instances: Vec<_> = instances
        .into_iter()
        .map(|mut instance| {
            if instance.detail.remove("unrecorded_subvolumes").is_none() {
                return instance;
            }
            instance.detail.insert("error".into(), error.clone().into());
            instance.status = match instance.status {
                CheckStatus::Pass => CheckStatus::Warning(error.clone()),
                CheckStatus::Warning(reason) => CheckStatus::Warning(format!("{reason}; {error}")),
                CheckStatus::Fail(reason) => CheckStatus::Fail(format!("{reason}; {error}")),
                status => status,
            };
            instance
        })
        .collect();
    let summary = format!("{} btrfs filesystem(s) checked", instances.len());
    Check {
        payload_extras,
        stats,
        ..Check::instanced(name, summary, instances).with_details(details)
    }
}

/// List the BTRFS filesystems, then read the volume records, then grade.
// spec: HOST#unrecorded-subvolumes
async fn run_btrfs(source: Arc<dyn HostSource>, records: Arc<dyn VolumeRecordSource>) -> Check {
    let filesystems = match source.btrfs().await {
        Ok(filesystems) => filesystems,
        Err(outcome) => return outcome,
    };
    if filesystems.iter().all(|fs| fs.reading.is_err()) {
        return btrfs::grade(&filesystems, &|_| true);
    }
    let records = tokio::task::spawn_blocking(move || records.read())
        .await
        .unwrap_or_else(|e| Err(format!("reading the volume records failed: {e}")));
    grade_btrfs(&filesystems, records)
}

/// How one run of a task went, as far as the runner waited for it.
enum Ran<T> {
    Finished(T),
    /// The task ended without a value: it panicked or was cancelled.
    Failed(String),
    PastLimit(Duration),
    /// The task's earlier run had not finished, so it was not started.
    StillRunning,
}

impl<T> Ran<T> {
    /// The value, where the task gave one this tick.
    fn finished(self, what: &str) -> Option<T> {
        match self {
            Self::Finished(value) => Some(value),
            Self::Failed(why) => {
                tracing::warn!("determining {what} failed: {why}");
                None
            }
            Self::PastLimit(limit) => {
                tracing::debug!("determining {what} ran past its limit of {limit:?}");
                None
            }
            Self::StillRunning => {
                tracing::debug!("determining {what} has not finished since an earlier tick");
                None
            }
        }
    }
}

/// One task the runner starts on each tick, and holds while a run it stopped
/// waiting for is still going.
struct Slot<T>(Option<JoinHandle<T>>);

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Send + 'static> Slot<T> {
    /// Start the task unless its earlier run is still going, and wait for it
    /// up to `limit`. Past the limit the task runs on, detached, and is held
    /// until it finishes.
    // spec: HOST#host-checks
    async fn run(
        &mut self,
        limit: Duration,
        start: impl FnOnce() -> BoxFuture<'static, T>,
    ) -> Ran<T> {
        if self
            .0
            .as_ref()
            .is_some_and(|earlier| !earlier.is_finished())
        {
            return Ran::StillRunning;
        }
        let mut handle = tokio::spawn(start());
        match tokio::time::timeout(limit, &mut handle).await {
            Ok(joined) => {
                self.0 = None;
                joined.map_or_else(|e| Ran::Failed(e.to_string()), Ran::Finished)
            }
            Err(_) => {
                self.0 = Some(handle);
                Ran::PastLimit(limit)
            }
        }
    }
}

/// The check a run gives: its own result, or `broken` where the run gave none.
// spec: HOST#host-checks
fn graded(name: &'static str, ran: Ran<Check>) -> Check {
    match ran {
        Ran::Finished(check) => check,
        Ran::Failed(why) => {
            tracing::warn!(check = name, "the host check failed: {why}");
            Check::broken(
                name,
                "the check failed",
                format!("the check's run failed: {why}"),
            )
        }
        Ran::PastLimit(limit) => Check::broken(
            name,
            "the check did not finish in time",
            format!(
                "the check ran past its limit of {} seconds",
                limit.as_secs()
            ),
        ),
        Ran::StillRunning => Check::broken(
            name,
            "the check's earlier run has not finished",
            "the check's earlier run has not finished, so it was not started again",
        ),
    }
}

/// A family's public address: the last one found, and when it was last looked
/// up.
struct PublicAddress<A> {
    lookup: Slot<Result<A, String>>,
    found: Option<A>,
    looked_up_at: Option<Instant>,
}

impl<A> Default for PublicAddress<A> {
    fn default() -> Self {
        Self {
            lookup: Slot::default(),
            found: None,
            looked_up_at: None,
        }
    }
}

impl<A: Copy + Send + 'static> PublicAddress<A> {
    /// The address to report this tick, looking it up first when the host is
    /// enrolled and it is due.
    // spec: HOST#public-addresses
    async fn tick(
        &mut self,
        enrolled: bool,
        egress: Option<bool>,
        now: Instant,
        what: &str,
        look_up: impl FnOnce() -> BoxFuture<'static, Result<A, String>>,
    ) -> Option<A> {
        if egress == Some(false) {
            self.found = None;
            return None;
        }
        let due = self
            .looked_up_at
            .is_none_or(|at| now.duration_since(at) >= PUBLIC_ADDRESS_INTERVAL);
        if enrolled && due {
            self.look_up(now, what, look_up).await;
        }
        self.found
    }

    /// The address to suggest, looked up afresh first, whether or not the host
    /// is enrolled, when none is known or the last found is over an hour old.
    // spec: CDNS#address-suggestions
    // spec: HOST#public-addresses
    async fn suggest(
        &mut self,
        egress: Option<bool>,
        now: Instant,
        what: &str,
        look_up: impl FnOnce() -> BoxFuture<'static, Result<A, String>>,
    ) -> Option<A> {
        if egress == Some(false) {
            return None;
        }
        let stale = self
            .looked_up_at
            .is_none_or(|at| now.duration_since(at) > PUBLIC_ADDRESS_INTERVAL);
        if self.found.is_none() || stale {
            self.look_up(now, what, look_up).await;
        }
        self.found
    }

    /// Look the address up within its bound, taking what is found as the
    /// address last found.
    async fn look_up(
        &mut self,
        now: Instant,
        what: &str,
        look_up: impl FnOnce() -> BoxFuture<'static, Result<A, String>>,
    ) {
        self.looked_up_at = Some(now);
        let ran = self.lookup.run(PUBLIC_ADDRESS_LIMIT, look_up).await;
        match ran.finished(what) {
            Some(Ok(address)) => self.found = Some(address),
            Some(Err(why)) => tracing::debug!("cannot look up {what}: {why}"),
            None => {}
        }
    }
}

/// The host's addresses as an operator is offered them for its DNS addresses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Suggestions {
    pub public_v4: Option<Ipv4Addr>,
    pub public_v6: Option<Ipv6Addr>,
    /// `None` when the local addresses could not be determined.
    pub local: Option<Vec<IpAddr>>,
}

/// The fact lookups' tasks, and the public addresses found.
#[derive(Default)]
struct Lookups {
    machine: Slot<HostFacts>,
    munin: Slot<Result<bool, String>>,
    local_addresses: Slot<Result<Vec<IpAddr>, String>>,
    console: Slot<Result<Option<String>, String>>,
    wan_ipv4: PublicAddress<Ipv4Addr>,
    wan_ipv6: PublicAddress<Ipv6Addr>,
}

impl Lookups {
    /// The host facts, and the console address they were derived with.
    // spec: HOST#host-facts
    async fn tick(
        &mut self,
        source: &Arc<dyn HostSource>,
        console: &Arc<dyn ConsoleSource>,
        listeners: BTreeSet<SocketAddr>,
        system: &SystemFacts,
        enrolled: bool,
        now: Instant,
    ) -> (HostFacts, Option<String>) {
        let Self {
            machine,
            munin,
            local_addresses,
            console: console_slot,
            wan_ipv4,
            wan_ipv6,
        } = self;
        let (machine, munin, local_addresses, console_address, wan_ipv4, wan_ipv6) = tokio::join!(
            machine.run(HOST_FACT_LIMIT, || source.machine_facts()),
            munin.run(HOST_FACT_LIMIT, || source.munin()),
            local_addresses.run(HOST_FACT_LIMIT, || source.local_addresses()),
            async {
                // spec: HOST#console-address
                if listeners.is_empty() {
                    return None;
                }
                let ran = console_slot
                    .run(HOST_FACT_LIMIT, || console.console_address(listeners))
                    .await;
                determined(ran.finished("the console address"), "the console address").flatten()
            },
            wan_ipv4.tick(
                enrolled,
                system.ipv4_egress,
                now,
                "the public IPv4 address",
                || source.public_ipv4()
            ),
            wan_ipv6.tick(
                enrolled,
                system.ipv6_egress,
                now,
                "the public IPv6 address",
                || source.public_ipv6()
            ),
        );
        let mut facts = machine.finished("the machine's facts").unwrap_or_default();
        take_system_facts(&mut facts, system);
        facts.munin = determined(munin.finished("Munin's node agent"), "Munin's node agent");
        // spec: HOST#local-addresses
        facts.lan_ips = determined(
            local_addresses.finished("the local addresses"),
            "the local addresses",
        );
        // spec: HOST#public-addresses
        facts.wan_ipv4 = wan_ipv4;
        facts.wan_ipv6 = wan_ipv6;
        // spec: HOST#console-address
        facts.metrics_url = console_address
            .as_ref()
            .map(|console_address| format!("{console_address}/host"));
        (facts, console_address)
    }
}

fn determined<T>(lookup: Option<Result<T, String>>, what: &str) -> Option<T> {
    match lookup? {
        Ok(value) => Some(value),
        Err(why) => {
            tracing::debug!("cannot determine {what}: {why}");
            None
        }
    }
}

/// The tasks of the checks and fact lookups.
#[derive(Default)]
struct Tasks {
    checks: [Slot<Check>; HostCheck::ALL.len()],
    btrfs: Slot<Check>,
    lookups: Lookups,
}

/// The host checks and facts: where they come from, the runs still going, and
/// the latest tick's results.
pub struct HostReporting {
    source: Arc<dyn HostSource>,
    console: Arc<dyn ConsoleSource>,
    records: Arc<dyn VolumeRecordSource>,
    tasks: tokio::sync::Mutex<Tasks>,
    latest: RwLock<Arc<HostSnapshot>>,
}

impl HostReporting {
    pub fn new(
        source: Arc<dyn HostSource>,
        console: Arc<dyn ConsoleSource>,
        records: Arc<dyn VolumeRecordSource>,
    ) -> Self {
        Self {
            source,
            console,
            records,
            tasks: tokio::sync::Mutex::new(Tasks::default()),
            latest: RwLock::new(Arc::new(HostSnapshot::default())),
        }
    }

    /// The latest tick's results, as they were swapped in.
    // spec: STS#host-checks
    pub fn latest(&self) -> Arc<HostSnapshot> {
        Arc::clone(&self.latest.read())
    }

    /// Run the host checks and determine the host facts for one tick, all
    /// concurrently, then hold the results in place of the last tick's.
    // spec: HOST#host-checks
    // spec: HOST#host-facts
    pub async fn tick(
        &self,
        system: &SystemFacts,
        enrolled: bool,
        web_listeners: BTreeSet<SocketAddr>,
    ) -> Arc<HostSnapshot> {
        let mut tasks = self.tasks.lock().await;
        let Tasks {
            checks,
            btrfs: btrfs_slot,
            lookups,
        } = &mut *tasks;
        let now = Instant::now();
        let source = &self.source;
        let each_check = join_all(checks.iter_mut().zip(HostCheck::ALL).map(
            |(slot, check)| async move {
                graded(
                    check.name(),
                    slot.run(HOST_CHECK_LIMIT, || source.check(check)).await,
                )
            },
        ));
        let btrfs = async {
            let (source, records) = (Arc::clone(source), Arc::clone(&self.records));
            graded(
                BTRFS_CHECK,
                btrfs_slot
                    .run(HOST_CHECK_LIMIT, || run_btrfs(source, records).boxed())
                    .await,
            )
        };
        let facts = lookups.tick(source, &self.console, web_listeners, system, enrolled, now);
        let (mut checks, btrfs, (facts, console_address)) = tokio::join!(each_check, btrfs, facts);
        let before_time_sync = HostCheck::ALL
            .iter()
            .position(|check| *check == HostCheck::TimeSync)
            .expect("time_sync is a host check");
        checks.insert(before_time_sync, btrfs);

        let snapshot = Arc::new(HostSnapshot {
            checked_at: Some(Timestamp::now()),
            facts,
            checks,
            console_address,
        });
        // spec: STS#host-checks
        *self.latest.write() = Arc::clone(&snapshot);
        snapshot
    }
}

impl HostReporting {
    /// The host's public and local addresses, to suggest as DNS addresses,
    /// waiting for a fresh public lookup where one is due. Waits for a tick in
    /// progress rather than looking up beside it.
    // spec: CDNS#address-suggestions
    pub async fn suggest(&self, system: &SystemFacts) -> Suggestions {
        let mut tasks = self.tasks.lock().await;
        let Lookups {
            local_addresses,
            wan_ipv4,
            wan_ipv6,
            ..
        } = &mut tasks.lookups;
        let now = Instant::now();
        let source = &self.source;
        let (local, public_v4, public_v6) = tokio::join!(
            local_addresses.run(HOST_FACT_LIMIT, || source.local_addresses()),
            wan_ipv4.suggest(system.ipv4_egress, now, "the public IPv4 address", || {
                source.public_ipv4()
            }),
            wan_ipv6.suggest(system.ipv6_egress, now, "the public IPv6 address", || {
                source.public_ipv6()
            }),
        );
        Suggestions {
            public_v4,
            public_v6,
            local: determined(local.finished("the local addresses"), "the local addresses"),
        }
    }
}

/// Run the host checks and determine the host facts for this report tick, and
/// hold the results for the operator interface. The public addresses are
/// looked up only while the host is `enrolled` in Canopy.
// spec: HOST#host-checks
// spec: HOST#host-facts
pub async fn run_tick(state: &OiState, enrolled: bool) -> Arc<HostSnapshot> {
    state
        .host
        .tick(&sysconst::get(), enrolled, state.web_listeners.addresses())
        .await
}
