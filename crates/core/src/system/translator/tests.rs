use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use futures_util::FutureExt;

use super::*;
use crate::system::{
    BoxError, BoxFuture, ProcessManager, TranslatorLink,
    stub::{StubContainerRuntime, StubProcessManager, StubTranslatorHost},
};

fn host_prefix() -> Ipv6Net {
    "fd5e:1234:5678::/48".parse().unwrap()
}

/// The budget the tests give set-up: enough that nothing in them is paced by
/// it, since the host answers at once.
const BUDGET: Budget = Budget {
    pull: Duration::from_secs(60),
    set_up: Duration::from_secs(60),
};

/// Put the image on the host and set the translator up, as the reconciler
/// does in one call.
async fn set_up_all(env: &TranslatorEnv<'_>) -> Result<(), TranslatorError> {
    ensure(env, BUDGET).await
}

/// A host that makes the translator's device the way a real one does: by
/// running the runtime's one-shot, which leaves the device behind and ends.
///
/// This lives here rather than in the shared stub because it models the
/// translator's own way of making a device, which no other component knows.
#[derive(Default)]
struct OneShot {
    host: StubTranslatorHost,
    /// Whether the one-shot leaves a device behind, as a host without
    /// `/dev/net/tun` does not.
    makes_device: AtomicBool,
    /// Whether the one-shot hangs rather than ending, as one whose podman has
    /// wedged does, and makes the device only if it is ever let finish.
    lingers: AtomicBool,
    running: AtomicBool,
    ran: AtomicBool,
}

impl OneShot {
    fn new() -> Self {
        Self {
            makes_device: AtomicBool::new(true),
            ..Default::default()
        }
    }

    /// Run it, as the process manager does when the runtime starts its unit.
    fn run(&self) {
        self.ran.store(true, Ordering::SeqCst);
        if self.lingers.load(Ordering::SeqCst) {
            self.running.store(true, Ordering::SeqCst);
            return;
        }
        if self.makes_device.load(Ordering::SeqCst) {
            self.host.plant_device(TRANSLATOR_LINK);
        }
    }
}

/// The process manager a host offers, which runs the one-shot and lets it
/// end, as systemd does with a unit that does not restart.
struct OneShotProcess {
    inner: StubProcessManager,
    one_shot: Arc<OneShot>,
}

impl ProcessManager for OneShotProcess {
    fn start_transient(&self, spec: TransientUnitSpec) -> BoxFuture<'_, Result<(), BoxError>> {
        if spec.name == MKTUN_UNIT {
            self.one_shot.run();
            return async { Ok(()) }.boxed();
        }
        self.inner.start_transient(spec)
    }

    fn unit_state<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<crate::system::types::UnitState>, BoxError>> {
        if name == MKTUN_UNIT {
            // One that ended is forgotten by the supervisor; one that hangs is
            // still active.
            let running = self.one_shot.running.load(Ordering::SeqCst);
            return async move {
                Ok(running.then(|| crate::system::types::UnitState {
                    active: crate::system::types::ActiveState::Active,
                    ..Default::default()
                }))
            }
            .boxed();
        }
        self.inner.unit_state(name)
    }

    fn stop_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        if name == MKTUN_UNIT {
            self.one_shot.running.store(false, Ordering::SeqCst);
            return async { Ok(()) }.boxed();
        }
        self.inner.stop_unit(name)
    }

    fn reset_failed_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        self.inner.reset_failed_unit(name)
    }

    fn list_units<'a>(
        &'a self,
        prefix: &'a str,
    ) -> BoxFuture<'a, Result<Vec<crate::system::types::UnitSummary>, BoxError>> {
        self.inner.list_units(prefix)
    }

    fn sync_groups<'a>(
        &'a self,
        apps: Vec<crate::system::priority::AppStandings>,
        prune: bool,
    ) -> BoxFuture<'a, Result<(), BoxError>> {
        self.inner.sync_groups(apps, prune)
    }

    fn write_unit<'a>(
        &'a self,
        name: &'a str,
        content: &'a str,
    ) -> BoxFuture<'a, Result<bool, BoxError>> {
        self.inner.write_unit(name, content)
    }

    fn enable_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<bool, BoxError>> {
        self.inner.enable_unit(name)
    }

    fn remove_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        self.inner.remove_unit(name)
    }

    fn daemon_reload(&self) -> BoxFuture<'_, Result<(), BoxError>> {
        self.inner.daemon_reload()
    }

    fn start_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        self.inner.start_unit(name)
    }

    fn restart_unit<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), BoxError>> {
        self.inner.restart_unit(name)
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    container: Arc<StubContainerRuntime>,
    process: OneShotProcess,
    one_shot: Arc<OneShot>,
    prefix: Ipv6Net,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let container = Arc::new(StubContainerRuntime::new(dir.path().join("vols")));
        let one_shot = Arc::new(OneShot::new());
        Self {
            dir,
            process: OneShotProcess {
                inner: StubProcessManager::new(Arc::clone(&container)),
                one_shot: Arc::clone(&one_shot),
            },
            container,
            one_shot,
            prefix: host_prefix(),
        }
    }

    fn host(&self) -> &StubTranslatorHost {
        &self.one_shot.host
    }

    fn db(&self) -> DbHandle {
        DbHandle::open(&self.dir.path().join("seedling.db")).unwrap()
    }

    fn env<'a>(&'a self, db: &'a DbHandle) -> TranslatorEnv<'a> {
        TranslatorEnv {
            container: &*self.container,
            process: &self.process,
            host: self.host(),
            db,
            data_dir: self.dir.path(),
            host_prefix: &self.prefix,
        }
    }
}

// spec: NAT64#translator-addresses
#[test]
fn the_translator_addresses_derive_from_the_host_prefix() {
    let prefix = host_prefix();
    assert_eq!(
        translator_network_v6(&prefix),
        "fd5e:1234:5678:fc00::/64".parse::<Ipv6Net>().unwrap()
    );
    assert_eq!(
        translator_addr_v6(&prefix),
        "fd5e:1234:5678:fc00::64".parse::<Ipv6Addr>().unwrap()
    );
    assert_eq!(
        translator_network_v4(),
        "192.0.0.0/29".parse::<Ipv4Net>().unwrap()
    );
    for addr in [pod_source_v6(&prefix), mount_source_v6(&prefix)] {
        assert!(translator_network_v6(&prefix).contains(&addr));
    }
    for addr in [TRANSLATOR_ADDR_V4, POD_SOURCE_V4, MOUNT_SOURCE_V4] {
        assert!(translator_network_v4().contains(&addr));
    }
}

// spec: NAT64#translator
// spec: NAT64#translator-addresses
#[test]
fn the_configuration_maps_both_sources_and_translates_private_destinations() {
    let config = render_config(&host_prefix());
    for line in [
        "tun-device sdl-nat64",
        "ipv4-addr 192.0.0.1",
        "ipv6-addr fd5e:1234:5678:fc00::64",
        "prefix 64:ff9b::/96",
        "wkpf-strict no",
        "map 192.0.0.2 fd5e:1234:5678:fc00::2",
        "map 192.0.0.3 fd5e:1234:5678:fc00::3",
    ] {
        assert!(config.lines().any(|l| l == line), "missing {line:?}");
    }
}

fn link(routes: Vec<IpNet>) -> TranslatorLink {
    TranslatorLink {
        up: true,
        carrier: true,
        routes,
    }
}

fn running(image: &str, hash: &str) -> ContainerState {
    ContainerState {
        status: ContainerStatus::Running,
        health: crate::system::types::ContainerHealth::Healthy,
        pid: Some(1),
        exit_code: None,
        started_at: None,
        finished_at: None,
        pod_addr: None,
        pod_addr_v4: None,
        image: None,
        image_id: Some(image.to_owned()),
        spec_hash: Some(hash.to_owned()),
        version: None,
        id_range: None,
        shm_size: None,
    }
}

// spec: NAT64#set-up-translator
#[test]
fn a_translator_is_set_up_only_with_its_device_routes_and_container() {
    let prefix = host_prefix();
    let routes = translator_routes(&prefix);
    let record = Record {
        link: TRANSLATOR_LINK.to_owned(),
    };
    let full = link(routes.clone());
    let up = running("img", "cfg");

    assert_eq!(
        assess(
            Some(&record),
            Some(&full),
            Some(&up),
            &routes,
            Some("img"),
            "cfg"
        ),
        Inspection::SetUp { current: true }
    );
    assert_eq!(
        assess(
            Some(&record),
            Some(&full),
            Some(&up),
            &routes,
            Some("new"),
            "cfg"
        ),
        Inspection::SetUp { current: false }
    );
    assert_eq!(
        assess(
            Some(&record),
            Some(&full),
            Some(&up),
            &routes,
            Some("img"),
            "new"
        ),
        Inspection::SetUp { current: false }
    );

    assert_eq!(
        assess(None, None, None, &routes, None, "cfg"),
        Inspection::Absent
    );
    assert!(matches!(
        assess(Some(&record), None, Some(&up), &routes, Some("img"), "cfg"),
        Inspection::Partial(_)
    ));
    assert!(matches!(
        assess(
            Some(&record),
            Some(&full),
            None,
            &routes,
            Some("img"),
            "cfg"
        ),
        Inspection::Partial(_)
    ));
    let detached = TranslatorLink {
        carrier: false,
        ..full.clone()
    };
    assert!(matches!(
        assess(
            Some(&record),
            Some(&detached),
            Some(&up),
            &routes,
            Some("img"),
            "cfg"
        ),
        Inspection::Partial(_)
    ));
    let unrouted = link(routes[1..].to_vec());
    assert!(matches!(
        assess(
            Some(&record),
            Some(&unrouted),
            Some(&up),
            &routes,
            Some("img"),
            "cfg"
        ),
        Inspection::Partial(_)
    ));
    assert!(matches!(
        assess(None, None, Some(&up), &routes, Some("img"), "cfg"),
        Inspection::Partial(_)
    ));
    // What an operator is told of a container is what it is doing: one that
    // has exited is not said to be running.
    let stopped = ContainerState {
        status: ContainerStatus::Exited,
        ..up.clone()
    };
    let Inspection::Partial(why) = assess(None, None, Some(&stopped), &routes, None, "") else {
        panic!("a container without a device is only part of a translator");
    };
    assert!(!why.contains("runs"), "{why}");
}

// spec: NAT64#translator-lifecycle
#[tokio::test]
async fn set_up_routes_the_device_and_starts_the_container() {
    let fx = Fixture::new();
    let db = fx.db();
    set_up_all(&fx.env(&db)).await.unwrap();

    let held = fx.host().link(TRANSLATOR_LINK).await.unwrap().unwrap();
    assert!(held.up);
    assert_eq!(held.routes, translator_routes(&fx.prefix));
    let started = fx
        .container
        .inspect(TRANSLATOR_CONTAINER)
        .await
        .unwrap()
        .expect("the container runs");
    // spec: STS#infrastructure-status
    assert_eq!(
        started.version.as_deref(),
        seedling_licences::infrastructure_version("Tayga")
    );
    assert!(fx.dir.path().join("tayga.conf").exists());
    assert!(matches!(
        inspect(&fx.env(&db)).await.unwrap(),
        Inspection::SetUp { .. }
    ));
}

// spec: NAT64#translator-replacement
// The record outlives the runtime: a teardown after a restart, holding
// nothing in memory, still removes the device an earlier run created.
#[tokio::test]
async fn a_teardown_after_a_restart_removes_what_the_record_names() {
    let fx = Fixture::new();
    {
        let db = fx.db();
        set_up_all(&fx.env(&db)).await.unwrap();
    }

    let db = fx.db();
    tear_down(&fx.env(&db)).await.unwrap();
    assert!(fx.host().link(TRANSLATOR_LINK).await.unwrap().is_none());
    assert!(
        fx.container
            .inspect(TRANSLATOR_CONTAINER)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(read_record(&db).unwrap(), None);
    assert_eq!(inspect(&fx.env(&db)).await.unwrap(), Inspection::Absent);
}

// spec: NAT64#translator-replacement
#[tokio::test]
async fn a_device_the_record_does_not_name_is_not_taken_over() {
    let fx = Fixture::new();
    let db = fx.db();
    fx.host().plant_device(TRANSLATOR_LINK);

    assert!(matches!(
        set_up_all(&fx.env(&db)).await,
        Err(TranslatorError::ForeignLink)
    ));
    tear_down(&fx.env(&db)).await.unwrap();
    assert!(
        fx.host().link(TRANSLATOR_LINK).await.unwrap().is_some(),
        "a teardown removes only what the record names"
    );
}

// spec: NAT64#translator-lifecycle
#[tokio::test]
async fn tearing_down_nothing_succeeds() {
    let fx = Fixture::new();
    let db = fx.db();
    tear_down(&fx.env(&db)).await.unwrap();
    assert_eq!(inspect(&fx.env(&db)).await.unwrap(), Inspection::Absent);
}

// spec: NAT64#translator-lifecycle
// A read that fails says nothing about whether the translator is starting,
// so it is reported as it is rather than waited out and reported as a
// translator that did not attach in time.
#[tokio::test]
async fn an_unreadable_device_during_the_wait_is_reported_not_waited_out() {
    let fx = Fixture::new();
    let db = fx.db();
    fx.host().make_unreadable("netlink is down");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let err = wait_until_attached(&fx.env(&db), deadline)
        .await
        .unwrap_err();
    assert!(
        matches!(err, TranslatorError::Host { .. }),
        "expected the host read's failure, got {err}"
    );
    assert!(err.to_string().contains("netlink is down"), "{err}");
}

// spec: NAT64#translator-lifecycle
// The device is made by running the translator's own one-shot through the
// process manager, as the translator itself is run, not by the platform.
#[tokio::test]
async fn the_device_is_made_by_running_the_one_shot() {
    let fx = Fixture::new();
    let db = fx.db();
    set_up_all(&fx.env(&db)).await.unwrap();

    assert!(
        fx.one_shot.ran.load(Ordering::SeqCst),
        "the device was not made by running the one-shot"
    );
    assert!(fx.host().link(TRANSLATOR_LINK).await.unwrap().is_some());
}

// spec: NAT64#translator
// The device is made by the same image, with the same privileges, as the
// translator that attaches to it.
#[test]
fn the_device_is_made_by_the_translators_own_image_and_privileges() {
    let config = Path::new("/var/lib/seedling/tayga.conf");
    let mktun = mktun_command(config);
    let run = translator_command(config, "hash");

    for flag in [
        "--cap-drop=ALL",
        "--cap-add=NET_ADMIN",
        "--read-only",
        "no-new-privileges",
        "/dev/net/tun",
        TRANSLATOR_IMAGE,
    ] {
        assert!(mktun.contains(&flag.to_owned()), "mktun is missing {flag}");
        assert!(run.contains(&flag.to_owned()), "the run is missing {flag}");
    }
    assert!(mktun.contains(&"--mktun".to_owned()));
    assert!(
        !mktun.contains(&TRANSLATOR_CONTAINER.to_owned()),
        "the one-shot does not take the long-lived container's name"
    );
    assert!(run.contains(&TRANSLATOR_CONTAINER.to_owned()));
}

// spec: NAT64#translator-lifecycle
// A translator holds the device it started with, so one whose device was
// deleted and made again cannot attach to the new one: it is replaced, or
// NAT64 stays down with every iteration setting up the same failure.
#[tokio::test]
async fn a_device_made_again_under_a_live_translator_replaces_it() {
    let fx = Fixture::new();
    let db = fx.db();
    set_up_all(&fx.env(&db)).await.unwrap();
    let first = fx
        .container
        .inspect(TRANSLATOR_CONTAINER)
        .await
        .unwrap()
        .expect("the translator")
        .pid;

    // The device goes, as an operator or a host's own networking can take it.
    fx.host().remove_link(TRANSLATOR_LINK).await.unwrap();
    assert!(matches!(
        inspect(&fx.env(&db)).await.unwrap(),
        Inspection::Partial(_)
    ));

    set_up_all(&fx.env(&db)).await.unwrap();
    let second = fx
        .container
        .inspect(TRANSLATOR_CONTAINER)
        .await
        .unwrap()
        .expect("the translator")
        .pid;
    assert!(fx.host().link(TRANSLATOR_LINK).await.unwrap().is_some());
    assert_ne!(first, second, "the translator was not started again");
}

// spec: NAT64#translator-replacement
// The fingerprint a running translator is kept by covers the privileges it
// was started with, so a release that tightens them replaces it rather than
// leaving it on the old set for as long as it runs.
#[test]
fn the_fingerprint_covers_the_privileges_the_translator_was_started_with() {
    let config = render_config(&host_prefix());
    let path = Path::new("/var/lib/seedling/tayga.conf");
    let hash = spec_hash(&config, path);

    assert_ne!(
        hash,
        spec_hash(&format!("{config}log drop\n"), path),
        "a changed configuration is a changed fingerprint"
    );
    assert!(
        container_flags(path).contains(&"--cap-add=NET_ADMIN".to_owned()),
        "the flags the fingerprint covers are the privileges"
    );
    assert_eq!(
        hash,
        spec_hash(&config, path),
        "the same inputs, the same hash"
    );
}

// spec: NAT64#translator-lifecycle
// Set-up keeps its own deadline rather than being cancelled at one from
// outside, so that it still stops a translator that did not attach: a
// cancelled set-up would leave it running.
#[tokio::test(start_paused = true)]
async fn a_set_up_that_runs_out_of_time_still_stops_what_it_started() {
    let fx = Fixture::new();
    let db = fx.db();
    // A host whose device never carries: the translator never attaches.
    set_up_all(&fx.env(&db)).await.unwrap();
    fx.host().set_carrier(false);

    let budget = Budget {
        pull: Duration::from_secs(60),
        set_up: Duration::from_secs(10),
    };
    let err = ensure(&fx.env(&db), budget).await.unwrap_err();
    assert!(
        matches!(err, TranslatorError::NotReady),
        "expected the wait to run out, got {err}"
    );
    assert!(
        fx.container
            .inspect(TRANSLATOR_CONTAINER)
            .await
            .unwrap()
            .is_none(),
        "the translator that did not attach was left running"
    );
}

// spec: NAT64#translator-lifecycle
// A one-shot that has ended cannot make the device later, so set-up says so
// at once rather than waiting out a budget for an answer it already has.
#[tokio::test(start_paused = true)]
async fn a_one_shot_that_ended_without_the_device_is_not_waited_out() {
    let fx = Fixture::new();
    let db = fx.db();
    // A host where the one-shot leaves nothing behind.
    fx.one_shot.makes_device.store(false, Ordering::SeqCst);

    let started = tokio::time::Instant::now();
    let err = set_up_all(&fx.env(&db)).await.unwrap_err();
    assert!(
        matches!(err, TranslatorError::DeviceUnmade),
        "expected the one-shot's failure, got {err}"
    );
    assert!(
        tokio::time::Instant::now().duration_since(started) < Duration::from_secs(5),
        "set-up waited out the budget for a device that was never coming"
    );
}

// spec: NAT64#set-up-translator
// What the translator is running is asked only where it decides the verdict,
// so an inspection that does not need it may leave it unread.
#[test]
fn the_verdict_needs_the_image_only_for_a_running_translator() {
    let prefix = host_prefix();
    let routes = translator_routes(&prefix);
    let record = Record {
        link: TRANSLATOR_LINK.to_owned(),
    };
    let full = link(routes.clone());
    let stopped = ContainerState {
        status: ContainerStatus::Exited,
        ..running("img", "cfg")
    };

    // Each of these is settled before the image comes into it, so leaving it
    // unread gives the same answer as reading it would.
    for (record, link, container) in [
        (None, None, None),
        (None, None, Some(&stopped)),
        (Some(&record), None, Some(&running("img", "cfg"))),
        (Some(&record), Some(&full), Some(&stopped)),
        (Some(&record), Some(&full), None),
    ] {
        assert_eq!(
            assess(record, link, container, &routes, None, ""),
            assess(record, link, container, &routes, Some("img"), "cfg"),
            "the image changed a verdict that was already settled"
        );
    }
}

// spec: NAT64#translator-lifecycle
// A set-up that ran out of time can leave its one-shot running, and one that
// went on to make the device after a teardown had confirmed it gone would
// leave a device nothing names. The teardown stops it first.
#[tokio::test(start_paused = true)]
async fn a_teardown_stops_a_one_shot_left_running() {
    let fx = Fixture::new();
    let db = fx.db();
    fx.one_shot.lingers.store(true, Ordering::SeqCst);

    let err = set_up_all(&fx.env(&db)).await.unwrap_err();
    assert!(
        matches!(err, TranslatorError::TimedOut { .. }),
        "expected the device wait to run out, got {err}"
    );
    assert!(fx.one_shot.running.load(Ordering::SeqCst));

    tear_down(&fx.env(&db)).await.unwrap();
    assert!(
        !fx.one_shot.running.load(Ordering::SeqCst),
        "the one-shot outlived the teardown"
    );
}
