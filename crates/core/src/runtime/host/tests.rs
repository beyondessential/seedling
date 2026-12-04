use std::{
    collections::{BTreeSet, HashMap},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::FutureExt;
use parking_lot::Mutex;
use serde_json::Value;

use super::*;
use crate::{
    defs::resource::ResourceKind,
    runtime::{
        identity::ResourceInstance,
        site_volumes::{SiteVolumeDef, SiteVolumeKind},
    },
};

/// How the scripted host answers, changeable between ticks.
#[derive(Default)]
struct Script {
    /// How long each check takes, by name; instant where absent.
    delays: Mutex<HashMap<&'static str, Duration>>,
    started: Mutex<HashMap<&'static str, usize>>,
    /// The BTRFS filesystems listed, after which `on_listed` runs.
    filesystems: Mutex<Option<Vec<btrfs::Filesystem>>>,
    on_listed: Mutex<Option<Box<dyn Fn() + Send>>>,
    os_name: Mutex<Option<String>>,
    machine_delay: Mutex<Duration>,
    /// The public IPv4 address a lookup finds; it fails where `None`.
    public_ipv4: Mutex<Option<Ipv4Addr>>,
    ipv4_lookups: AtomicUsize,
    /// What reading the console address gives; it fails where `None`.
    console: Mutex<Option<Option<String>>>,
    /// The listeners each read of the console address was given.
    console_reads: Mutex<Vec<BTreeSet<SocketAddr>>>,
}

#[derive(Clone, Default)]
struct Scripted(Arc<Script>);

impl Scripted {
    fn delay(&self, check: HostCheck, by: Duration) {
        self.0.delays.lock().insert(check.name(), by);
    }

    fn started(&self, check: HostCheck) -> usize {
        self.0
            .started
            .lock()
            .get(check.name())
            .copied()
            .unwrap_or(0)
    }

    fn reporting(&self) -> HostReporting {
        HostReporting::new(
            Arc::new(self.clone()),
            Arc::new(self.clone()),
            Arc::new(Recorded(Arc::new(Mutex::new(Ok(VolumeRecords::default()))))),
        )
    }
}

impl HostSource for Scripted {
    fn check(&self, check: HostCheck) -> BoxFuture<'static, Check> {
        let script = Arc::clone(&self.0);
        async move {
            *script.started.lock().entry(check.name()).or_default() += 1;
            let delay = script.delays.lock().get(check.name()).copied();
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
            }
            Check::pass(check.name(), "fine")
        }
        .boxed()
    }

    fn btrfs(&self) -> BoxFuture<'static, Result<Vec<btrfs::Filesystem>, Check>> {
        let script = Arc::clone(&self.0);
        async move {
            let listed = script.filesystems.lock().clone();
            if let Some(on_listed) = &*script.on_listed.lock() {
                on_listed();
            }
            listed.ok_or_else(|| Check::skip(BTRFS_CHECK, "none", "no btrfs here"))
        }
        .boxed()
    }

    fn machine_facts(&self) -> BoxFuture<'static, HostFacts> {
        let script = Arc::clone(&self.0);
        async move {
            let delay = *script.machine_delay.lock();
            tokio::time::sleep(delay).await;
            HostFacts {
                os_name: script.os_name.lock().clone(),
                cpu_cores: Some(4),
                ..HostFacts::default()
            }
        }
        .boxed()
    }

    fn munin(&self) -> BoxFuture<'static, Result<bool, String>> {
        async { Ok(true) }.boxed()
    }

    fn local_addresses(&self) -> BoxFuture<'static, Result<Vec<IpAddr>, String>> {
        async { Ok(vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))]) }.boxed()
    }

    fn public_ipv4(&self) -> BoxFuture<'static, Result<Ipv4Addr, String>> {
        let script = Arc::clone(&self.0);
        async move {
            script.ipv4_lookups.fetch_add(1, Ordering::SeqCst);
            let found = *script.public_ipv4.lock();
            found.ok_or_else(|| "no service answered".to_owned())
        }
        .boxed()
    }

    fn public_ipv6(&self) -> BoxFuture<'static, Result<Ipv6Addr, String>> {
        async { Err("no service answered".to_owned()) }.boxed()
    }
}

impl ConsoleSource for Scripted {
    fn console_address(
        &self,
        listeners: BTreeSet<SocketAddr>,
    ) -> BoxFuture<'static, Result<Option<String>, String>> {
        let script = Arc::clone(&self.0);
        async move {
            script.console_reads.lock().push(listeners);
            let read = script.console.lock().clone();
            read.ok_or_else(|| "tailscaled is unreachable".to_owned())
        }
        .boxed()
    }
}

/// Volume records as a test sets them, read as they are when asked.
struct Recorded(Arc<Mutex<Result<VolumeRecords, String>>>);

impl VolumeRecordSource for Recorded {
    fn read(&self) -> Result<VolumeRecords, String> {
        self.0.lock().clone()
    }
}

fn check<'a>(snapshot: &'a HostSnapshot, name: &str) -> &'a Check {
    snapshot
        .checks
        .iter()
        .find(|check| check.name == name)
        .unwrap_or_else(|| panic!("no {name} check in {:?}", snapshot.checks))
}

fn wire(check: &Check) -> Value {
    serde_json::to_value(check.to_health_check()).unwrap()
}

fn egress() -> SystemFacts {
    SystemFacts {
        ipv4_egress: Some(true),
        ipv6_egress: Some(false),
        ..SystemFacts::default()
    }
}

const GIB: u64 = 1 << 30;

fn filesystem(mount: &str, usage: btrfs::Usage, subvolumes: &[&[&str]]) -> btrfs::Filesystem {
    btrfs::Filesystem {
        mount: PathBuf::from(mount),
        reading: Ok(btrfs::Reading {
            usage,
            device_errors: Vec::new(),
            subvolumes: subvolumes
                .iter()
                .map(|paths| btrfs::Subvolume {
                    paths: paths.iter().map(PathBuf::from).collect(),
                })
                .collect(),
        }),
    }
}

fn healthy() -> btrfs::Usage {
    btrfs::Usage {
        device_size: 100 * GIB,
        device_unallocated: 50 * GIB,
        metadata_size: GIB,
        metadata_used: GIB / 100,
    }
}

fn instance<'a>(check: &'a Check, key: &str) -> &'a bestool_alertd::check::Instance {
    check
        .instances
        .as_ref()
        .expect("btrfs grades instances")
        .iter()
        .find(|instance| instance.key == key)
        .unwrap_or_else(|| panic!("no instance {key}"))
}

fn unrecorded(check: &Check, key: &str) -> Option<u64> {
    instance(check, key)
        .detail
        .get("unrecorded_subvolumes")
        .map(|count| count.as_u64().unwrap())
}

// spec: HOST#unrecorded-subvolumes
#[tokio::test]
async fn records_are_read_after_the_subvolumes_are_listed() {
    let host = Scripted::default();
    let made = "/data/volumes/app-volume-new";
    *host.0.filesystems.lock() = Some(vec![filesystem("/data", healthy(), &[&[made]])]);
    let records = Arc::new(Mutex::new(Ok(VolumeRecords::default())));
    // A volume recorded and made while the subvolumes are being listed.
    let recording = Arc::clone(&records);
    *host.0.on_listed.lock() = Some(Box::new(move || {
        *recording.lock() = Ok(VolumeRecords::new([PathBuf::from(made)]));
    }));

    let check = run_btrfs(Arc::new(host), Arc::new(Recorded(records))).await;

    assert_eq!(unrecorded(&check, "/data"), Some(0));
}

// spec: HOST#unrecorded-subvolumes
#[test]
fn a_subvolume_is_recorded_only_at_a_recorded_path_exactly() {
    let records = VolumeRecords::new(
        ["/var/lib/seedling/volumes/app-volume-data", "/srv/data"].map(PathBuf::from),
    );
    let filesystems = [filesystem(
        "/",
        healthy(),
        &[
            &["/var/lib/seedling/volumes/app-volume-data"],
            &["/var/lib/seedling/volumes/app-volume-data-old"],
            &["/var/lib/seedling/volumes/app-volume-dat"],
            // `@/srv/data`, where `/` is the subvolume `@`, is reachable at
            // `/srv/data`, the path a record holds.
            &["/srv/data"],
            // Reachable through two mounts, one of them at a recorded path.
            &["/mnt/top/@/srv/data", "/srv/data"],
            // Reachable through no mount.
            &[],
        ],
    )];

    let check = grade_btrfs(&filesystems, Ok(records));

    assert_eq!(unrecorded(&check, "/"), Some(3));
}

// spec: HOST#unrecorded-subvolumes
#[test]
fn app_site_and_held_volumes_and_those_being_created_are_recorded() {
    let oi = crate::oi::test_support::TestOi::new();
    let store = &oi.state.driver.volume_store;

    let app = ResourceInstance::new_singleton(
        seedling_protocol::names::AppName::new_unchecked("web"),
        ResourceKind::Volume,
        "data",
    );
    let site = |name: &str, kind: SiteVolumeKind| SiteVolumeDef {
        name: seedling_protocol::names::SiteVolumeName::new(name).unwrap(),
        kind,
        created_at: "2026-01-01T00:00:00Z".to_owned(),
    };
    let sites = [
        site("backups", SiteVolumeKind::Managed),
        site(
            "nightly",
            SiteVolumeKind::Snapshot {
                source: seedling_protocol::names::VolumeRef::Site {
                    name: seedling_protocol::names::SiteVolumeName::new("backups").unwrap(),
                },
            },
        ),
        site(
            "media",
            SiteVolumeKind::Bind {
                host_path: "/srv/media".to_owned(),
            },
        ),
    ];
    {
        let app = app.clone();
        oi.state.db.call(move |db| {
            history::insert_instance(db, &app).unwrap();
            for def in &sites {
                site_volumes::create(db, def).unwrap();
            }
        });
    }
    let gone = VolumeName::for_app("gone", "data");
    std::fs::create_dir_all(store.path(&gone)).unwrap();
    let held = oi
        .block_on(store.hold(&gone, "gone", "uninstalled"))
        .unwrap()
        .expect("the volume is held");
    let creating = store.path(&VolumeName::for_app("web", "cache"));
    let _creating = oi.block_on(store.hold_creation(&creating));

    let records = RuntimeVolumeRecords::new(oi.state.db.clone(), Arc::clone(&oi.state.driver))
        .read()
        .expect("the records are read");

    let recorded = [
        store.path(&VolumeName::of_instance(&app)),
        store.site_path("backups"),
        store.site_path("nightly"),
        held.path.clone(),
        creating.clone(),
    ];
    for path in &recorded {
        assert!(records.hold(path), "{} is not recorded", path.display());
    }
    for path in ["/srv/media", "/data/volumes/stray"] {
        assert!(!records.hold(Path::new(path)), "{path} is recorded");
    }
}

// spec: HOST#unrecorded-subvolumes
#[test]
fn unreadable_records_leave_the_count_out_and_warn() {
    let metadata_high = btrfs::Usage {
        metadata_used: GIB * 92 / 100,
        ..healthy()
    };
    let unallocated_low = btrfs::Usage {
        device_unallocated: GIB / 2,
        ..healthy()
    };
    let subvolumes: &[&[&str]] = &[&["/x/stray"]];
    let filesystems = [
        filesystem("/a", healthy(), subvolumes),
        filesystem("/b", metadata_high, subvolumes),
        filesystem("/c", unallocated_low, subvolumes),
        btrfs::Filesystem {
            mount: PathBuf::from("/d"),
            reading: Err("permission denied".to_owned()),
        },
    ];

    let check = grade_btrfs(&filesystems, Err("the database is locked".to_owned()));

    for key in ["/a", "/b", "/c"] {
        let instance = instance(&check, key);
        assert_eq!(unrecorded(&check, key), None);
        let error = instance.detail["error"].as_str().unwrap();
        assert!(error.contains("the database is locked"), "{key}: {error}");
        let reason = instance.status.reason().unwrap();
        assert!(reason.contains("the database is locked"), "{key}: {reason}");
    }
    assert!(matches!(
        instance(&check, "/a").status,
        CheckStatus::Warning(_)
    ));
    assert!(matches!(
        instance(&check, "/b").status,
        CheckStatus::Warning(_)
    ));
    assert!(matches!(
        instance(&check, "/c").status,
        CheckStatus::Fail(_)
    ));
    let unreadable = instance(&check, "/d");
    assert_eq!(unreadable.detail["error"], "permission denied");
    assert!(matches!(check.status, CheckStatus::Fail(_)));
}

// spec: STS#host-checks
#[test]
fn before_the_first_tick_nothing_has_been_checked() {
    let snapshot = Scripted::default().reporting().latest();
    assert_eq!(snapshot.checked_at, None);
    assert_eq!(snapshot.facts, HostFacts::default());
    assert!(snapshot.checks.is_empty());
}

// spec: HOST#host-checks
#[tokio::test(start_paused = true)]
async fn a_check_past_its_limit_is_broken_that_tick() {
    let host = Scripted::default();
    host.delay(HostCheck::Memory, Duration::from_secs(30));
    let reporting = host.reporting();

    let snapshot = reporting.tick(&egress(), false, BTreeSet::new()).await;

    let memory = wire(check(&snapshot, "memory"));
    assert_eq!(memory["result"], "broken", "{memory}");
    assert!(
        memory.get("instances").is_none_or(Value::is_null),
        "{memory}"
    );
    let reason = memory["detail"]["reason"].as_str().unwrap();
    assert!(reason.contains("limit"), "{reason}");
    assert_eq!(wire(check(&snapshot, "load"))["result"], "passed");
    assert!(snapshot.checked_at.is_some());
}

// spec: HOST#host-checks
#[tokio::test(start_paused = true)]
async fn a_check_still_running_is_not_started_again() {
    let host = Scripted::default();
    host.delay(HostCheck::Memory, Duration::from_secs(30));
    let reporting = host.reporting();
    reporting.tick(&egress(), false, BTreeSet::new()).await;

    let snapshot = reporting.tick(&egress(), false, BTreeSet::new()).await;

    assert_eq!(host.started(HostCheck::Memory), 1);
    assert_eq!(host.started(HostCheck::Load), 2);
    let memory = wire(check(&snapshot, "memory"));
    assert_eq!(memory["result"], "broken", "{memory}");
    let reason = memory["detail"]["reason"].as_str().unwrap();
    assert!(reason.contains("earlier run has not finished"), "{reason}");
}

// spec: HOST#host-checks
#[tokio::test(start_paused = true)]
async fn a_check_runs_again_once_its_earlier_run_finished() {
    let host = Scripted::default();
    host.delay(HostCheck::Memory, Duration::from_secs(30));
    let reporting = host.reporting();
    reporting.tick(&egress(), false, BTreeSet::new()).await;
    tokio::time::sleep(Duration::from_secs(15)).await;
    host.delay(HostCheck::Memory, Duration::ZERO);

    let snapshot = reporting.tick(&egress(), false, BTreeSet::new()).await;

    assert_eq!(host.started(HostCheck::Memory), 2);
    assert_eq!(wire(check(&snapshot, "memory"))["result"], "passed");
}

// spec: STS#host-checks
#[tokio::test(start_paused = true)]
async fn each_tick_replaces_the_held_results_whole() {
    let host = Scripted::default();
    *host.0.os_name.lock() = Some("first".to_owned());
    let reporting = host.reporting();
    reporting.tick(&egress(), false, BTreeSet::new()).await;
    let first = reporting.latest();

    *host.0.os_name.lock() = Some("second".to_owned());
    host.delay(HostCheck::Memory, Duration::from_secs(30));
    let second = reporting.tick(&egress(), false, BTreeSet::new()).await;

    assert!(Arc::ptr_eq(&second, &reporting.latest()));
    assert_eq!(first.facts.os_name.as_deref(), Some("first"));
    assert_eq!(wire(check(&first, "memory"))["result"], "passed");
    assert_eq!(second.facts.os_name.as_deref(), Some("second"));
    assert_eq!(wire(check(&second, "memory"))["result"], "broken");
    assert_eq!(first.checks.len(), second.checks.len());
    assert!(second.checked_at >= first.checked_at);
}

// spec: HOST#host-checks
#[tokio::test(start_paused = true)]
async fn every_check_is_held_btrfs_among_them() {
    let snapshot = Scripted::default()
        .reporting()
        .tick(&egress(), false, BTreeSet::new())
        .await;
    let names: Vec<&str> = snapshot.checks.iter().map(|check| check.name).collect();
    assert_eq!(
        names,
        [
            "disk_free",
            "inodes",
            "memory",
            "load",
            "btrfs",
            "time_sync",
            "distrusted_roots",
            "tailscale_config"
        ]
    );
}

// spec: HOST#host-facts
#[tokio::test(start_paused = true)]
async fn a_fact_past_its_limit_is_left_out() {
    let host = Scripted::default();
    *host.0.os_name.lock() = Some("Debian".to_owned());
    *host.0.machine_delay.lock() = Duration::from_secs(30);

    let snapshot = host
        .reporting()
        .tick(&egress(), false, BTreeSet::new())
        .await;

    assert_eq!(snapshot.facts.os_name, None);
    assert_eq!(snapshot.facts.cpu_cores, None);
    assert_eq!(snapshot.facts.munin, Some(true));
    assert_eq!(
        snapshot.facts.lan_ips,
        Some(vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))])
    );
}

// spec: HOST#host-facts
#[tokio::test(start_paused = true)]
async fn undetermined_reachability_time_zone_and_nat64_are_left_out() {
    let system = SystemFacts {
        nat64_active: true,
        ..SystemFacts::default()
    };
    let snapshot = Scripted::default()
        .reporting()
        .tick(&system, false, BTreeSet::new())
        .await;

    let facts = serde_json::to_value(&snapshot.facts).unwrap();
    for left_out in ["ipv4", "ipv6", "osTimezone", "nat64"] {
        assert!(facts.get(left_out).is_none(), "{left_out} in {facts}");
    }
}

// spec: HOST#public-addresses
#[tokio::test(start_paused = true)]
async fn public_addresses_are_not_looked_up_while_not_enrolled() {
    let host = Scripted::default();
    *host.0.public_ipv4.lock() = Some(Ipv4Addr::new(203, 0, 113, 7));

    let snapshot = host
        .reporting()
        .tick(&egress(), false, BTreeSet::new())
        .await;

    assert_eq!(host.0.ipv4_lookups.load(Ordering::SeqCst), 0);
    assert_eq!(snapshot.facts.wan_ipv4, None);
}

// spec: HOST#public-addresses
#[tokio::test(start_paused = true)]
async fn a_public_address_is_held_across_a_failed_lookup_and_looked_up_hourly() {
    let host = Scripted::default();
    let address = Ipv4Addr::new(203, 0, 113, 7);
    *host.0.public_ipv4.lock() = Some(address);
    let reporting = host.reporting();

    let found = reporting.tick(&egress(), true, BTreeSet::new()).await;
    assert_eq!(found.facts.wan_ipv4, Some(address));

    *host.0.public_ipv4.lock() = None;
    tokio::time::advance(Duration::from_secs(60)).await;
    let within_the_hour = reporting.tick(&egress(), true, BTreeSet::new()).await;
    assert_eq!(host.0.ipv4_lookups.load(Ordering::SeqCst), 1);
    assert_eq!(within_the_hour.facts.wan_ipv4, Some(address));

    tokio::time::advance(PUBLIC_ADDRESS_INTERVAL).await;
    let failed = reporting.tick(&egress(), true, BTreeSet::new()).await;
    assert_eq!(host.0.ipv4_lookups.load(Ordering::SeqCst), 2);
    assert_eq!(failed.facts.wan_ipv4, Some(address));
    assert_eq!(failed.facts.wan_ipv6, None);
}

// spec: HOST#public-addresses
#[tokio::test(start_paused = true)]
async fn a_public_address_is_cleared_without_egress() {
    let host = Scripted::default();
    *host.0.public_ipv4.lock() = Some(Ipv4Addr::new(203, 0, 113, 7));
    let reporting = host.reporting();
    reporting.tick(&egress(), true, BTreeSet::new()).await;

    let without = SystemFacts {
        ipv4_egress: Some(false),
        ..egress()
    };
    let snapshot = reporting.tick(&without, true, BTreeSet::new()).await;

    assert_eq!(snapshot.facts.wan_ipv4, None);
    assert_eq!(
        serde_json::to_value(&snapshot.facts)
            .unwrap()
            .get("wanIpv4"),
        None
    );
}

// spec: CDNS#address-suggestions
// spec: HOST#public-addresses
#[tokio::test(start_paused = true)]
async fn a_suggestion_looks_up_while_not_enrolled_and_the_tick_keeps_what_it_found() {
    let host = Scripted::default();
    let address = Ipv4Addr::new(203, 0, 113, 7);
    *host.0.public_ipv4.lock() = Some(address);
    let reporting = host.reporting();

    let suggested = reporting.suggest(&egress()).await;
    assert_eq!(suggested.public_v4, Some(address));
    assert_eq!(suggested.public_v6, None);
    assert_eq!(
        suggested.local,
        Some(vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))])
    );

    // Taken as the address last found: an enrolled tick within the hour
    // reports it without looking it up again.
    let snapshot = reporting.tick(&egress(), true, BTreeSet::new()).await;
    assert_eq!(snapshot.facts.wan_ipv4, Some(address));
    assert_eq!(host.0.ipv4_lookups.load(Ordering::SeqCst), 1);

    // A second suggestion within the hour looks nothing up.
    reporting.suggest(&egress()).await;
    assert_eq!(host.0.ipv4_lookups.load(Ordering::SeqCst), 1);
    tokio::time::advance(PUBLIC_ADDRESS_INTERVAL + Duration::from_secs(1)).await;
    reporting.suggest(&egress()).await;
    assert_eq!(host.0.ipv4_lookups.load(Ordering::SeqCst), 2);
}

// spec: CDNS#address-suggestions
#[tokio::test(start_paused = true)]
async fn nothing_public_is_suggested_without_egress() {
    let host = Scripted::default();
    *host.0.public_ipv4.lock() = Some(Ipv4Addr::new(203, 0, 113, 7));
    let without = SystemFacts {
        ipv4_egress: Some(false),
        ..egress()
    };
    let suggested = host.reporting().suggest(&without).await;
    assert_eq!(suggested.public_v4, None);
    assert_eq!(host.0.ipv4_lookups.load(Ordering::SeqCst), 0);
}

// spec: STS#host-checks
#[test]
fn the_operator_interface_gives_each_check_as_the_host_report_carries_it() {
    use bestool_alertd::check::Instance;

    let checks = vec![
        Check::warning("memory", "91% used", "at least 90% used").with_detail("used_bytes", 91),
        Check::instanced(
            "disk_free",
            "/srv 83% used",
            vec![
                Instance::pass("/").with_detail("percent_used", 42),
                Instance::warning("/srv", "at or above 80% used").with_label("data"),
            ],
        ),
        Check::skip("tailscale_config", "no Tailscale daemon", "not installed"),
        Check::broken(
            "btrfs",
            "did not finish",
            "its earlier run has not finished",
        ),
    ];
    let snapshot = HostSnapshot {
        checked_at: Some("2026-11-28T02:33:02Z".parse().unwrap()),
        facts: HostFacts {
            cpu_cores: Some(8),
            ..HostFacts::default()
        },
        checks: checks.clone(),
        console_address: None,
    };
    let result = snapshot.to_result();

    assert_eq!(result.checked_at, snapshot.checked_at);
    assert_eq!(result.facts, snapshot.facts);
    assert_eq!(result.checks.len(), checks.len());
    for (given, check) in result.checks.iter().zip(&checks) {
        assert_eq!(serde_json::to_value(given).unwrap(), wire(check));
    }
}

fn listeners(list: &[&str]) -> BTreeSet<SocketAddr> {
    list.iter().map(|a| a.parse().unwrap()).collect()
}

// spec: HOST#console-address
#[tokio::test(start_paused = true)]
async fn the_metrics_url_is_the_console_address_followed_by_host() {
    let host = Scripted::default();
    *host.0.console.lock() = Some(Some("https://host.tailnet.ts.net:443".to_owned()));
    let web = listeners(&["127.0.0.1:7894"]);

    let snapshot = host.reporting().tick(&egress(), false, web.clone()).await;

    assert_eq!(
        snapshot.console_address.as_deref(),
        Some("https://host.tailnet.ts.net:443")
    );
    assert_eq!(
        snapshot.facts.metrics_url.as_deref(),
        Some("https://host.tailnet.ts.net:443/host")
    );
    let facts = serde_json::to_value(&snapshot.facts).unwrap();
    assert_eq!(facts["metricsUrl"], "https://host.tailnet.ts.net:443/host");
    assert_eq!(*host.0.console_reads.lock(), [web]);
}

// spec: HOST#console-address
#[tokio::test(start_paused = true)]
async fn the_console_address_is_left_out_while_no_web_interface_is_connected() {
    let host = Scripted::default();
    *host.0.console.lock() = Some(Some("https://host.tailnet.ts.net:443".to_owned()));

    let snapshot = host
        .reporting()
        .tick(&egress(), false, BTreeSet::new())
        .await;

    assert_eq!(snapshot.console_address, None);
    assert_eq!(snapshot.facts.metrics_url, None);
    assert!(
        serde_json::to_value(&snapshot.facts)
            .unwrap()
            .get("metricsUrl")
            .is_none()
    );
    assert!(host.0.console_reads.lock().is_empty());
}

// spec: HOST#console-address
#[tokio::test(start_paused = true)]
async fn the_console_address_is_left_out_while_no_handler_matches_or_the_read_fails() {
    let host = Scripted::default();
    let reporting = host.reporting();
    let web = listeners(&["127.0.0.1:7894"]);

    *host.0.console.lock() = Some(None);
    let unmatched = reporting.tick(&egress(), false, web.clone()).await;
    assert_eq!(unmatched.console_address, None);
    assert_eq!(unmatched.facts.metrics_url, None);

    *host.0.console.lock() = Some(Some("https://host.tailnet.ts.net:443".to_owned()));
    let matched = reporting.tick(&egress(), false, web.clone()).await;
    assert!(matched.facts.metrics_url.is_some());

    *host.0.console.lock() = None;
    let unreadable = reporting.tick(&egress(), false, web).await;
    assert_eq!(
        unreadable.console_address, None,
        "an unreadable configuration is not the address last found"
    );
    assert_eq!(unreadable.facts.metrics_url, None);
}
