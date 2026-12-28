use std::sync::atomic::AtomicI64;

use rusqlite::Connection;
use tempfile::TempDir;

use super::*;

const MINUTE: i64 = 60 * 1000;
const DAY: i64 = 24 * 60 * MINUTE;

struct Host {
    directory: TempDir,
    now: Arc<AtomicI64>,
    log: ConnectionLog,
}

impl Host {
    fn new() -> Self {
        Self::at(TempDir::new().unwrap(), 1000 * DAY)
    }

    fn at(directory: TempDir, now: i64) -> Self {
        let now = Arc::new(AtomicI64::new(now));
        let told = now.clone();
        let clock: Clock = Arc::new(move || told.load(Ordering::Relaxed));
        let log = ConnectionLog::start(directory.path().join("connections.db"), clock).unwrap();
        Self {
            directory,
            now,
            log,
        }
    }

    fn pass(&self, ms: i64) {
        self.now.fetch_add(ms, Ordering::Relaxed);
    }

    fn now(&self) -> i64 {
        self.now.load(Ordering::Relaxed)
    }

    fn open(&self, node: u8, service: &str) -> Recording {
        self.log.opened(with(node, service), Arc::default())
    }

    async fn list(&self, asked: serde_json::Value) -> ConnectionsResult {
        let asked: ConnectionsParams = serde_json::from_value(asked).unwrap();
        let node = asked.node.as_deref().map(crate::forms::named);
        self.log
            .list(node.transpose().unwrap(), asked)
            .await
            .unwrap()
    }

    /// The service and state of each entry, the latest first.
    async fn found(&self, asked: serde_json::Value) -> Vec<(String, ConnectionState)> {
        let listed = self.list(asked).await.connections.into_iter();
        listed
            .map(|entry| (entry.service.unwrap_or_default(), entry.state))
            .collect()
    }

    /// Do something with the thread's own state.
    async fn on<T: Send + 'static>(&self, what: impl FnOnce(&mut Book) -> T + Send + 'static) -> T {
        self.log.ask(|book| Ok(what(book))).await.unwrap()
    }

    /// Stop as though the process had been killed.
    async fn killed(self) -> (TempDir, i64) {
        let now = self.now();
        self.on(|book| {
            book.file = None;
            book.entries.clear();
            book.path = "/nowhere/connections.db".into();
        })
        .await;
        (self.directory, now)
    }
}

fn with(node: u8, service: &str) -> Subject {
    Subject {
        direction: Direction::Out,
        node: NodeId::from_bytes([node; NodeId::LEN]),
        description: Some(format!("host {node}")),
        service: Some(service.into()),
        port: 443,
        protocol: Protocol::Tcp,
    }
}

use ConnectionState::{Closed, Lost, Open, Refused};
use serde_json::json;

fn states(of: &[(&str, ConnectionState)]) -> Vec<(String, ConnectionState)> {
    of.iter()
        .map(|(name, state)| ((*name).into(), *state))
        .collect()
}

// spec: MSVC#connection-log
#[tokio::test]
async fn a_connection_is_in_the_log_from_when_it_opens() {
    let host = Host::new();
    let opened = host.now();
    let recording = host.open(1, "web");
    let listed = host.list(json!({})).await;
    let [entry] = &listed.connections[..] else {
        panic!("{listed:?}");
    };
    assert_eq!((entry.state, entry.count, entry.reason), (Open, 1, None));
    assert_eq!(entry.opened_at.as_millisecond(), opened);
    assert_eq!((entry.closed_at, entry.bytes_sent), (None, Some(0)));
    assert_eq!(entry.description.as_deref(), Some("host 1"));
    assert_eq!(
        entry.node_id,
        NodeId::from_bytes([1; NodeId::LEN]).to_string()
    );

    host.pass(MINUTE);
    drop(recording);
    let closed = host.list(json!({})).await.connections.remove(0);
    assert_eq!(closed.connection_id, entry.connection_id);
    assert_eq!(closed.state, Closed);
    assert_eq!(closed.closed_at.unwrap().as_millisecond(), opened + MINUTE);
    assert_eq!(
        (closed.bytes_sent, closed.bytes_received),
        (Some(0), Some(0))
    );
    host.on(|book| assert!(book.entries.is_empty())).await;
}

// spec: MSVC#connection-log
#[tokio::test]
async fn a_connection_that_was_open_when_the_process_was_killed_is_lost() {
    let host = Host::new();
    let recording = host.open(1, "web");
    host.list(json!({})).await;
    let (directory, now) = host.killed().await;
    std::mem::forget(recording);

    let host = Host::at(directory, now + MINUTE);
    let _another = host.open(1, "again");
    let expected = states(&[("again", Open), ("web", Lost)]);
    assert_eq!(host.found(json!({})).await, expected);
    let lost = host
        .list(json!({"state": "lost"}))
        .await
        .connections
        .remove(0);
    assert_eq!((lost.closed_at, lost.bytes_sent), (None, None));

    // One that stops as it should closes them itself.
    host.log.finish().await;
    let expected = states(&[("again", Closed), ("web", Lost)]);
    assert_eq!(host.found(json!({})).await, expected);
}

// spec: MSVC#connection-log
#[tokio::test]
async fn refusals_alike_within_a_minute_share_an_entry() {
    let host = Host::new();
    let first = host.now();
    let refuse = |node, reason| host.log.refused(with(node, "web"), reason);
    for _ in 0..3 {
        refuse(1, RefusedFor::NotOffered);
        host.pass(10_000);
    }
    refuse(1, RefusedFor::TargetRefused);
    refuse(2, RefusedFor::NotOffered);
    let unmarked = UnmarkedParams {
        after: 0,
        limit: 10,
    };
    let given = host.log.unmarked(unmarked.clone()).await.unwrap();
    assert!(given.connections.is_empty(), "more may yet be counted");

    host.pass(MINUTE - 30_000);
    refuse(1, RefusedFor::NotOffered);
    let listed = host.list(json!({})).await.connections;
    let counts: Vec<_> = listed.iter().map(|entry| entry.count).collect();
    assert_eq!(counts, [1, 1, 1, 3]);
    let shared = &listed[3];
    assert_eq!(shared.state, Refused);
    assert_eq!(shared.reason, Some(RefusedFor::NotOffered));
    assert_eq!(shared.opened_at.as_millisecond(), first);
    assert_eq!(shared.closed_at.unwrap().as_millisecond(), first + 20_000);
    assert_eq!(shared.bytes_sent, None);

    let given = host.log.unmarked(unmarked).await.unwrap();
    assert_eq!(given.connections, std::slice::from_ref(shared));
    host.pass(MINUTE);
    host.on(Book::flush).await;
    host.on(|book| assert!(book.entries.is_empty() && book.counting.is_empty()))
        .await;
}

// spec: MSHM#listing-connections
#[tokio::test]
async fn a_listing_meets_every_condition() {
    let host = Host::new();
    let start = host.now();
    let at = |ms: i64| Timestamp::from_millisecond(start + ms).unwrap().to_string();
    let _long = host.open(1, "long");
    host.pass(MINUTE);
    drop(host.open(2, "short"));
    host.pass(MINUTE);
    host.log
        .refused(with(1, "none"), RefusedFor::NodeUnreachable);
    host.log.refused(
        Subject {
            direction: Direction::In,
            service: None,
            ..with(2, "")
        },
        RefusedFor::NotOffered,
    );
    let node = |of: u8| NodeId::from_bytes([of; NodeId::LEN]);
    let name = |of| grove::address::MeshName::of(node(of)).to_string();
    let (long, short) = (("long", Open), ("short", Closed));
    let (none, inward) = (("none", Refused), ("", Refused));
    for (asked, expected) in [
        (json!({}), &[inward, none, short, long][..]),
        (json!({"node": node(1).to_string()}), &[none, long]),
        (json!({"node": name(2)}), &[inward, short]),
        (json!({"node": name(3)}), &[]),
        (json!({"service": "short"}), &[short]),
        (json!({"direction": "in"}), &[inward]),
        (json!({"state": "refused"}), &[inward, none]),
        (json!({"from": at(MINUTE)}), &[inward, none, short, long]),
        (json!({"from": at(MINUTE + 1)}), &[inward, none, long]),
        (json!({"to": at(MINUTE)}), &[long]),
        (json!({"to": at(MINUTE + 1)}), &[short, long]),
        (
            json!({"from": at(1), "to": at(MINUTE + 1), "node": name(1)}),
            &[long],
        ),
        (json!({"before": 2}), &[long]),
        (json!({"limit": -5}), &[inward]),
    ] {
        let found = host.found(asked.clone()).await;
        assert_eq!(found, states(expected), "{asked}");
    }
    let part = host.list(json!({"limit": 3})).await;
    assert!(part.more && part.connections.len() == 3);
    let before = part.connections[2].connection_id;
    let rest = host.list(json!({"limit": 3, "before": before})).await;
    assert!(!rest.more && rest.connections.len() == 1);
    for _ in 0..600 {
        drop(host.open(3, "many"));
    }
    let most = host.list(json!({"limit": 1000})).await;
    assert!(most.more && most.connections.len() == 500);
}

fn marking(series: u64, held: &[(i64, i64)]) -> MarkParams {
    MarkParams {
        series,
        held: held.to_vec(),
    }
}

// spec: MSVC#connection-log
// spec: MPRC#connection-log-storage
#[tokio::test]
async fn an_entry_is_kept_for_as_long_as_it_is_to_be() {
    let host = Host::new();
    let _open = host.open(1, "open");
    for service in ["held", "not-held", "held-too"] {
        drop(host.open(1, service));
    }
    let all = UnmarkedParams { after: 0, limit: 2 };
    let first = host.log.unmarked(all.clone()).await.unwrap();
    assert!(first.more && first.connections.len() == 2);
    let after = first.connections[1].connection_id;
    let rest = UnmarkedParams { after, ..all };
    let rest = host.log.unmarked(rest).await.unwrap();
    assert!(!rest.more && rest.connections.len() == 1);

    // Another log's numbers mark nothing in this one, and nothing that is open
    // is marked, whatever was said.
    let series = first.series;
    let mark = async |held| host.log.mark(held).await.unwrap();
    mark(marking(series ^ 1, &[(1, 4)])).await;
    mark(marking(series, &[(1, 2), (4, 4)])).await;
    let left = host.log.unmarked(all.clone()).await.unwrap().connections;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].service.as_deref(), Some("not-held"));

    host.pass(7 * DAY - 1);
    host.on(Book::discard).await;
    assert_eq!(host.found(json!({})).await.len(), 4);
    host.pass(1);
    host.on(Book::discard).await;
    let kept = states(&[("not-held", Closed), ("open", Open)]);
    assert_eq!(host.found(json!({})).await, kept);
    host.pass(83 * DAY);
    host.on(Book::discard).await;
    assert_eq!(host.found(json!({})).await, states(&[("open", Open)]));
    // The last number went with its entry, and isn't given again.
    drop(host.open(1, "new"));
    let new = host.list(json!({})).await.connections.remove(0);
    assert_eq!(new.connection_id, 5);
    let discards = host.log.standing().borrow().discards.clone().unwrap();
    assert!(discards.discarded.is_empty(), "none were for want of space");
}

// spec: MSVC#connection-log
// spec: MPRC#connection-log-storage
#[tokio::test]
async fn entries_go_for_want_of_space_in_the_order_they_are_to() {
    let host = Host::new();
    let limit = 1 << 20;
    host.on(move |book| book.file.as_mut().unwrap().limit(limit))
        .await;
    let _open = host.open(1, "open");
    let start = host.now();
    let fill = async |service: &str, entries: usize| {
        for _ in 0..entries {
            drop(host.open(1, service));
        }
        host.list(json!({})).await
    };
    let count = async |service: &str| -> i64 {
        let service = service.to_owned();
        host.on(move |book| {
            let count = "SELECT count(*) FROM connection WHERE service = ?1";
            let connection = book.file.as_ref().unwrap().connection();
            connection
                .query_row(count, [service], |row| row.get(0))
                .unwrap()
        })
        .await
    };
    fill("held", 1500).await;
    let series = host
        .log
        .standing()
        .borrow()
        .discards
        .clone()
        .unwrap()
        .series;
    host.log.mark(marking(series, &[(1, 1501)])).await.unwrap();
    for port in 0..1500 {
        let subject = Subject {
            port,
            ..with(1, "refused")
        };
        host.log.refused(subject, RefusedFor::NotOffered);
    }
    host.pass(MINUTE);
    fill("kept", 1500).await;
    assert_eq!(count("refused").await, 1500);
    host.pass(1000);
    let discarded = async || {
        let standing = host.log.standing().borrow().clone();
        standing.discards.unwrap().discarded
    };
    assert!(discarded().await.is_empty());
    while count("held").await > 0 {
        assert_eq!(count("refused").await, 1500, "a backup holds the others");
        fill("kept", 500).await;
    }
    let kept = json!({"service": "kept", "to": time(start + MINUTE + 1)});
    while count("refused").await > 0 {
        assert_eq!(host.found(kept.clone()).await.len(), 100, "these opened");
        fill("kept", 500).await;
    }
    let lost = discarded().await;
    assert_eq!(lost[0].oldest.as_millisecond(), start);
    while host.found(kept.clone()).await.len() == 100 {
        fill("kept", 500).await;
    }
    assert_eq!(
        host.found(json!({"state": "open"})).await,
        states(&[("open", Open)])
    );
    let size = host
        .on(|book| std::fs::metadata(&book.path).unwrap().len())
        .await;
    assert!(size <= limit, "{size}");

    // They are told of until the runtime has taken them, in this log alone.
    let lost = discarded().await;
    let take = async |series, number| {
        host.log
            .take_discards(Taken { series, number })
            .await
            .unwrap();
    };
    take(series ^ 1, lost[0].number).await;
    assert_eq!(discarded().await, lost);
    take(series, lost[0].number).await;
    assert_eq!(discarded().await, lost[1..]);
}

fn time(ms: i64) -> String {
    Timestamp::from_millisecond(ms).unwrap().to_string()
}

async fn until(host: &Host, is_so: impl Fn(&Standing) -> bool) {
    let mut standing = host.log.standing();
    let waited = tokio::time::timeout(Duration::from_secs(5), standing.wait_for(is_so)).await;
    waited.unwrap().unwrap();
}

// spec: MPRC#connection-log-storage
#[tokio::test]
async fn what_happens_while_the_log_cannot_be_written_is_written_later() {
    let host = Host::new();
    let closing = host.open(1, "closing");
    let _open = host.open(1, "open");
    let before = host.list(json!({})).await.connections;

    // Another program has the database, as good as a disk that is full.
    let file = host.directory.path().join("connections.db");
    let other = host
        .on(move |book| {
            book.file = None;
            let other = Connection::open(&file).unwrap();
            other
                .execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE;")
                .unwrap();
            other
        })
        .await;
    drop(closing);
    let _new = host.open(1, "new");
    drop(host.open(1, "short"));
    until(&host, |standing| standing.problem.is_some()).await;
    let problem = host.log.standing().borrow().problem.clone().unwrap();
    assert!(problem.contains("connections.db"), "{problem}");
    let asked = ConnectionsParams::default();
    assert!(host.log.list(None, asked).await.is_err());

    drop(other);
    host.on(Book::flush).await;
    until(&host, |standing| standing.problem.is_none()).await;
    let expected = states(&[
        ("short", Closed),
        ("new", Open),
        ("open", Open),
        ("closing", Closed),
    ]);
    assert_eq!(host.found(json!({})).await, expected);
    let after = host.list(json!({})).await.connections;
    assert_eq!(after[3].connection_id, before[1].connection_id);
}

// spec: MPRC#connection-log-storage
#[tokio::test]
async fn a_damaged_log_is_left_alone_until_it_is_moved_away() {
    let directory = TempDir::new().unwrap();
    let file = directory.path().join("connections.db");
    let garbage = vec![7; 10_000];
    std::fs::write(&file, &garbage).unwrap();
    let mut private = std::fs::metadata(&file).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut private, 0o600);
    std::fs::set_permissions(&file, private).unwrap();
    let host = Host::at(directory, 1000 * DAY);
    until(&host, |standing| standing.problem.is_some()).await;
    let _open = host.open(1, "open");
    assert!(
        host.log
            .list(None, ConnectionsParams::default())
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(&file).unwrap(), garbage);

    std::fs::rename(&file, file.with_extension("old")).unwrap();
    host.on(Book::flush).await;
    until(&host, |standing| standing.problem.is_none()).await;
    assert_eq!(host.found(json!({})).await, states(&[("open", Open)]));
    // The old one's numbers are of no use in the new one.
    let old = host
        .log
        .standing()
        .borrow()
        .discards
        .clone()
        .unwrap()
        .series;
    let other = file.with_extension("moved");
    host.on(move |book| {
        book.file = None;
        std::fs::rename(&book.path, other).unwrap();
        book.flush();
    })
    .await;
    assert_ne!(
        host.log
            .standing()
            .borrow()
            .discards
            .clone()
            .unwrap()
            .series,
        old
    );
    assert_eq!(host.found(json!({})).await, states(&[("open", Open)]));
}

// spec: MPRC#connection-log-storage
#[tokio::test]
async fn only_so_much_is_held_while_it_cannot_be_written() {
    let directory = TempDir::new().unwrap();
    // Nothing can be opened where a directory is.
    std::fs::create_dir(directory.path().join("connections.db")).unwrap();
    let host = Host::at(directory, 1000 * DAY);
    let _open = host.open(1, "open");
    host.log.refused(with(1, "refused"), RefusedFor::GivenUp);
    for _ in 0..HELD {
        drop(host.open(1, "many"));
    }
    std::fs::remove_dir(host.directory.path().join("connections.db")).unwrap();
    host.on(Book::flush).await;
    let _ = host.list(json!({"state": "open"})).await;
    assert!(host.found(json!({"service": "refused"})).await.is_empty());
    assert_eq!(host.found(json!({"service": "open"})).await.len(), 1);
}

#[tokio::test]
async fn what_is_already_in_the_log_is_let_go_of_first_and_not_as_left_out() {
    let host = Host::new();
    host.on(|book| {
        let at = (book.clock)();
        let written = u64::MAX;
        book.refuse(written, with(1, "written"), RefusedFor::GivenUp, at);
        book.flush();
        for key in 0..HELD as u64 {
            book.refuse(key, with(1, &key.to_string()), RefusedFor::GivenUp, at);
        }
        book.leave_out();
        assert_eq!(book.left_out, 0);
        assert!(!book.entries.contains_key(&written));
        assert_eq!(book.entries.len(), HELD);
    })
    .await;
}
