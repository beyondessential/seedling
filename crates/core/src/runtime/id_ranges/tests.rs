use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use super::*;

/// A user database held in memory, recording publications and whether the
/// lock was held while each was made.
#[derive(Default)]
struct FakeUsers {
    taken: Mutex<TakenIds>,
    names: Mutex<Vec<String>>,
    published: Mutex<BTreeMap<String, u32>>,
    /// Users of the host's own, by ID, looked up ahead of the publications.
    users: Mutex<BTreeMap<u32, String>>,
    /// Groups of the host's own, by ID, looked up ahead of the publications.
    groups: Mutex<BTreeMap<u32, String>>,
    locked: std::sync::Arc<AtomicBool>,
    published_unlocked: AtomicBool,
    fail_publish: AtomicBool,
    fail_unpublish: AtomicBool,
    fail_taken: AtomicBool,
    unconsulted: AtomicBool,
}

struct Guard(std::sync::Arc<AtomicBool>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl UserDatabase for FakeUsers {
    fn lock(&self) -> std::io::Result<Box<dyn std::any::Any>> {
        self.locked.store(true, Ordering::SeqCst);
        Ok(Box::new(Guard(self.locked.clone())))
    }

    fn taken(&self) -> Result<TakenIds, String> {
        if self.fail_taken.load(Ordering::SeqCst) {
            return Err("nss unreachable".into());
        }
        Ok(self.taken.lock().unwrap().clone())
    }

    fn name_resolves(&self, name: &str) -> Result<bool, String> {
        Ok(self.names.lock().unwrap().iter().any(|n| n == name))
    }

    fn uid_name(&self, uid: u32) -> Result<Option<String>, String> {
        if let Some(user) = self.users.lock().unwrap().get(&uid) {
            return Ok(Some(user.clone()));
        }
        Ok(self
            .published
            .lock()
            .unwrap()
            .iter()
            .find(|&(_, &b)| b == uid)
            .map(|(n, _)| n.clone()))
    }

    fn gid_name(&self, gid: u32) -> Result<Option<String>, String> {
        if let Some(group) = self.groups.lock().unwrap().get(&gid) {
            return Ok(Some(group.clone()));
        }
        self.uid_name(gid)
    }

    fn publish(&self, name: &str, base: u32) -> std::io::Result<()> {
        if !self.locked.load(Ordering::SeqCst) {
            self.published_unlocked.store(true, Ordering::SeqCst);
        }
        if self.fail_publish.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("read-only /run"));
        }
        self.published.lock().unwrap().insert(name.to_owned(), base);
        Ok(())
    }

    fn unpublish(&self, name: &str, _base: u32) -> std::io::Result<()> {
        if self.fail_unpublish.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("read-only /run"));
        }
        self.published.lock().unwrap().remove(name);
        Ok(())
    }

    fn consults_published_records(&self) -> Result<bool, String> {
        Ok(!self.unconsulted.load(Ordering::SeqCst))
    }
}

fn db() -> Db {
    Db::open_in_memory().unwrap()
}

// spec: LINUX#container-id-ranges
#[test]
fn choose_block_starts_at_the_pool_and_skips_held_and_taken_blocks() {
    let mut taken = TakenIds::new();
    assert_eq!(choose_block(&taken, &[]), Some(POOL_FIRST));
    assert_eq!(
        choose_block(&taken, &[POOL_FIRST]),
        Some(POOL_FIRST + RANGE_SIZE)
    );
    taken.add_id(POOL_FIRST + RANGE_SIZE + 17);
    assert_eq!(
        choose_block(&taken, &[POOL_FIRST]),
        Some(POOL_FIRST + 2 * RANGE_SIZE)
    );
}

// spec: LINUX#container-id-ranges
#[test]
fn choose_block_skips_blocks_under_overlapping_and_unordered_spans() {
    let mut taken = TakenIds::new();
    taken.add_id(POOL_FIRST + 3 * RANGE_SIZE);
    taken.add(POOL_FIRST, RANGE_SIZE + 5);
    taken.add(POOL_FIRST + 10, 20);
    taken.add_id(POOL_FIRST + 3 * RANGE_SIZE - 1);
    assert_eq!(
        choose_block(&taken, &[POOL_FIRST + 4 * RANGE_SIZE]),
        Some(POOL_FIRST + 5 * RANGE_SIZE)
    );
    let mut wide = TakenIds::new();
    wide.add(POOL_FIRST, 3 * RANGE_SIZE);
    wide.add_id(POOL_FIRST + 1);
    assert_eq!(
        choose_block(&wide, &[]),
        Some(POOL_FIRST + 3 * RANGE_SIZE),
        "a short span inside a wide one does not end it"
    );
}

// spec: LINUX#container-id-ranges
#[test]
fn choose_block_never_overlaps_a_subordinate_range() {
    let mut taken = TakenIds::new();
    taken.add(POOL_FIRST - 10, 100_000);
    let base = choose_block(&taken, &[]).unwrap();
    assert_eq!(base % RANGE_SIZE, 0);
    assert!(!taken.overlaps(base, RANGE_SIZE));
}

// spec: ACTU#user-namespaces
#[test]
fn choose_block_reports_exhaustion() {
    let mut taken = TakenIds::new();
    taken.add(POOL_FIRST, POOL_LAST - POOL_FIRST + 1);
    assert_eq!(choose_block(&taken, &[]), None);
}

// spec: LINUX#container-id-ranges
#[test]
fn record_names_are_prefixed_short_and_valid() {
    let holders = [
        Holder::pod("a-very-long-application-name-web-deployment-0123456789"),
        Holder::pod("Ünïcode/App:web"),
        Holder::shell("8f3c2a1e-4b5d-4c6e-9f70-123456789abc"),
        Holder::proxy(),
        Holder::resolver(),
    ];
    for holder in holders {
        let name = record_name(&holder, POOL_LAST - RANGE_SIZE + 1);
        assert!(name.starts_with(RECORD_PREFIX), "{name}");
        assert!(name.len() <= RECORD_NAME_MAX, "{name}");
        assert!(
            name.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
            "{name}"
        );
        assert!(!name.contains("--"), "{name}");
    }
}

// spec: ACTU#user-namespaces
#[test]
fn ensure_records_publishes_and_returns_the_same_range_again() {
    let db = db();
    let users = FakeUsers::default();
    let holder = Holder::pod("app-web-1");
    let range = ensure(&db, &users, &holder).unwrap();
    assert_eq!(range.base, POOL_FIRST);
    assert!(range.published);
    assert_eq!(
        users.published.lock().unwrap().get(&range.record_name),
        Some(&POOL_FIRST)
    );
    assert_eq!(ensure(&db, &users, &holder).unwrap(), range);

    let other = ensure(&db, &users, &Holder::pod("app-web-2")).unwrap();
    assert_eq!(other.base, POOL_FIRST + RANGE_SIZE);
}

// spec: LINUX#container-id-ranges
#[test]
fn ensure_skips_a_block_whose_name_already_resolves() {
    let db = db();
    let users = FakeUsers::default();
    let holder = Holder::pod("web");
    users
        .names
        .lock()
        .unwrap()
        .push(record_name(&holder, POOL_FIRST));
    let range = ensure(&db, &users, &holder).unwrap();
    assert_eq!(range.base, POOL_FIRST + RANGE_SIZE);
}

// spec: ACTU#user-namespaces
#[test]
fn ensure_allocates_nothing_when_the_user_database_cannot_be_read() {
    let db = db();
    let users = FakeUsers::default();
    users.fail_taken.store(true, Ordering::SeqCst);
    let err = ensure(&db, &users, &Holder::proxy()).unwrap_err();
    assert!(matches!(err, RangeError::Undetermined(_)), "{err}");
    assert!(all(&db).unwrap().0.is_empty());
}

// spec: LINUX#container-id-ranges
#[test]
fn ensure_abandons_an_allocation_whose_publication_fails() {
    let db = db();
    let users = FakeUsers::default();
    users.fail_publish.store(true, Ordering::SeqCst);
    let err = ensure(&db, &users, &Holder::resolver()).unwrap_err();
    assert!(matches!(err, RangeError::Publish { .. }), "{err}");
    assert!(all(&db).unwrap().0.is_empty());
    assert!(!users.locked.load(Ordering::SeqCst));
}

// spec: LINUX#container-id-ranges
#[test]
fn ensure_publishes_under_the_lock() {
    let db = db();
    let users = FakeUsers::default();
    ensure(&db, &users, &Holder::pod("web")).unwrap();
    assert!(!users.published_unlocked.load(Ordering::SeqCst));
}

// spec: ACTU#user-namespaces
#[test]
fn release_removes_the_publication_then_the_record() {
    let db = db();
    let users = FakeUsers::default();
    let holder = Holder::shell("8f3c2a1e-4b5d-4c6e-9f70-123456789abc");
    let range = ensure(&db, &users, &holder).unwrap();
    release(&db, &users, &holder).unwrap();
    assert!(recorded(&db, &holder).unwrap().is_none());
    assert!(
        !users
            .published
            .lock()
            .unwrap()
            .contains_key(&range.record_name)
    );
    release(&db, &users, &holder).unwrap();
}

// spec: ACTU#user-namespaces
#[test]
fn settle_publishes_every_range_marked_unpublished_at_start() {
    let db = db();
    let users = FakeUsers::default();
    let a = ensure(&db, &users, &Holder::proxy()).unwrap();
    let b = ensure(&db, &users, &Holder::resolver()).unwrap();
    let fresh = FakeUsers::default();
    mark_all_unpublished(&db).unwrap();
    assert!(settle(&db, &fresh).unwrap().is_empty());
    let published = fresh.published.lock().unwrap();
    assert_eq!(published.get(&a.record_name), Some(&a.base));
    assert_eq!(published.get(&b.record_name), Some(&b.base));
}

// spec: ACTU#user-namespaces
#[test]
fn a_release_whose_unpublish_fails_is_finished_by_settle() {
    let db = db();
    let users = FakeUsers::default();
    let holder = Holder::pod("web");
    let range = ensure(&db, &users, &holder).unwrap();
    users.fail_unpublish.store(true, Ordering::SeqCst);
    assert!(release(&db, &users, &holder).is_err());
    let kept = recorded(&db, &holder).unwrap().unwrap();
    assert!(kept.released, "the record stays, marked released");

    let failed = settle(&db, &users).unwrap();
    assert_eq!(failed.len(), 1);
    users.fail_unpublish.store(false, Ordering::SeqCst);
    assert!(settle(&db, &users).unwrap().is_empty());
    assert!(recorded(&db, &holder).unwrap().is_none());
    assert!(
        !users
            .published
            .lock()
            .unwrap()
            .contains_key(&range.record_name)
    );
}

// spec: ACTU#user-namespaces
#[test]
fn a_holder_back_while_its_range_was_released_gets_a_fresh_one() {
    let db = db();
    let users = FakeUsers::default();
    let holder = Holder::pod("web");
    ensure(&db, &users, &holder).unwrap();
    users.fail_unpublish.store(true, Ordering::SeqCst);
    let _ = release(&db, &users, &holder);
    users.fail_unpublish.store(false, Ordering::SeqCst);
    let fresh = ensure(&db, &users, &holder).unwrap();
    assert!(!fresh.released);
    assert!(fresh.published);
}

// spec: ACTU#user-namespace-facilities
#[test]
fn the_user_database_resolves_only_when_it_consults_and_finds_a_published_range() {
    let db = db();
    let users = FakeUsers::default();
    assert_eq!(user_database_resolves(&db, &users), Ok(true));
    let range = ensure(&db, &users, &Holder::proxy()).unwrap();
    assert_eq!(user_database_resolves(&db, &users), Ok(true));
    users.published.lock().unwrap().remove(&range.record_name);
    assert_eq!(user_database_resolves(&db, &users), Ok(false));
    users
        .published
        .lock()
        .unwrap()
        .insert(range.record_name.clone(), range.base);
    users.unconsulted.store(true, Ordering::SeqCst);
    assert_eq!(user_database_resolves(&db, &users), Ok(false));
}

// spec: ACTU#user-namespaces
// spec: ACTU#user-namespace-facilities
#[test]
fn a_publication_lost_while_running_is_published_again() {
    let db = db();
    let users = FakeUsers::default();
    let range = ensure(&db, &users, &Holder::proxy()).unwrap();
    users.published.lock().unwrap().clear();

    assert_eq!(user_database_resolves(&db, &users), Ok(false));
    assert!(
        !recorded(&db, &Holder::proxy()).unwrap().unwrap().published,
        "the lost publication is marked for publishing"
    );
    assert!(settle(&db, &users).unwrap().is_empty());
    assert_eq!(
        users.published.lock().unwrap().get(&range.record_name),
        Some(&range.base)
    );
    assert_eq!(user_database_resolves(&db, &users), Ok(true));
}

// spec: LINUX#container-id-ranges
#[test]
fn a_range_is_published_again_under_the_lock() {
    let db = db();
    let users = FakeUsers::default();
    let holder = Holder::pod("web");
    ensure(&db, &users, &holder).unwrap();
    mark_all_unpublished(&db).unwrap();
    users.published.lock().unwrap().clear();
    assert!(settle(&db, &users).unwrap().is_empty());
    assert!(!users.published_unlocked.load(Ordering::SeqCst));
}

// spec: LINUX#container-id-ranges
// spec: ACTU#user-namespaces
#[test]
fn a_range_taken_by_another_allocator_while_unpublished_is_given_up() {
    let db = db();
    let users = FakeUsers::default();
    let (web, api) = (Holder::pod("web"), Holder::pod("api"));
    let lost = ensure(&db, &users, &web).unwrap();
    let other = ensure(&db, &users, &api).unwrap();
    mark_all_unpublished(&db).unwrap();
    {
        let mut published = users.published.lock().unwrap();
        published.clear();
        published.insert("vm-guest".to_owned(), lost.base);
    }
    users.taken.lock().unwrap().add_id(lost.base);

    assert!(settle(&db, &users).unwrap().is_empty());
    assert!(recorded(&db, &web).unwrap().is_none(), "given up");
    assert!(
        recorded(&db, &api).unwrap().unwrap().published,
        "a range still free is published again"
    );
    assert!(
        !users
            .published
            .lock()
            .unwrap()
            .contains_key(&lost.record_name)
    );

    let fresh = ensure(&db, &users, &web).unwrap();
    assert_ne!(fresh.base, lost.base);
    assert_ne!(fresh.base, other.base);
}

// spec: LINUX#container-id-ranges
// spec: ACTU#user-namespace-facilities
#[test]
fn a_range_whose_first_id_a_host_group_took_is_given_up() {
    let db = db();
    let users = FakeUsers::default();
    let holder = Holder::pod("web");
    let lost = ensure(&db, &users, &holder).unwrap();
    users
        .groups
        .lock()
        .unwrap()
        .insert(lost.base, "backup".to_owned());

    assert_eq!(user_database_resolves(&db, &users), Ok(false));
    users.taken.lock().unwrap().add_id(lost.base);
    assert!(settle(&db, &users).unwrap().is_empty());
    assert!(recorded(&db, &holder).unwrap().is_none(), "given up");
    assert!(
        !users
            .published
            .lock()
            .unwrap()
            .contains_key(&lost.record_name),
        "its own publication is removed"
    );
    let fresh = ensure(&db, &users, &holder).unwrap();
    assert_ne!(fresh.base, lost.base);
}

// spec: LINUX#container-id-ranges
// spec: ACTU#user-namespaces
#[test]
fn a_range_given_up_under_a_host_account_that_hides_it_loses_its_publication() {
    let db = db();
    let users = FakeUsers::default();
    let holder = Holder::pod("web");
    let lost = ensure(&db, &users, &holder).unwrap();
    users
        .users
        .lock()
        .unwrap()
        .insert(lost.base, "vm-guest".to_owned());
    users
        .groups
        .lock()
        .unwrap()
        .insert(lost.base, "vm-guest".to_owned());

    assert_eq!(user_database_resolves(&db, &users), Ok(false));
    assert!(settle(&db, &users).unwrap().is_empty());
    assert!(recorded(&db, &holder).unwrap().is_none(), "given up");
    assert!(
        !users
            .published
            .lock()
            .unwrap()
            .contains_key(&lost.record_name),
        "its own publication is removed though the lookups never found it"
    );
}

// spec: LINUX#container-id-ranges
#[test]
fn ensure_gives_up_a_recorded_range_another_allocator_took_and_allocates_afresh() {
    let db = db();
    let users = FakeUsers::default();
    let holder = Holder::pod("web");
    let lost = ensure(&db, &users, &holder).unwrap();
    set_published(&db, lost.base, false).unwrap();
    {
        let mut published = users.published.lock().unwrap();
        published.clear();
        published.insert("vm-guest".to_owned(), lost.base);
    }
    users.taken.lock().unwrap().add_id(lost.base);
    let fresh = ensure(&db, &users, &holder).unwrap();
    assert_ne!(fresh.base, lost.base);
    assert!(fresh.published);
}

// spec: ACTU#user-namespace-facilities
#[test]
fn a_lost_publication_is_found_whichever_held_range_lost_it() {
    let db = db();
    let users = FakeUsers::default();
    let kept = ensure(&db, &users, &Holder::proxy()).unwrap();
    let lost = ensure(&db, &users, &Holder::resolver()).unwrap();
    users.published.lock().unwrap().remove(&lost.record_name);

    assert_eq!(user_database_resolves(&db, &users), Ok(false));
    assert!(recorded(&db, &Holder::proxy()).unwrap().unwrap().published);
    assert!(
        !recorded(&db, &Holder::resolver())
            .unwrap()
            .unwrap()
            .published
    );
    assert!(settle(&db, &users).unwrap().is_empty());
    assert_eq!(user_database_resolves(&db, &users), Ok(true));
    assert_eq!(
        users.published.lock().unwrap().get(&kept.record_name),
        Some(&kept.base)
    );
}

// spec: ACTU#user-namespaces
#[test]
fn a_recorded_unpublished_range_is_published_on_the_next_ensure() {
    let db = db();
    let users = FakeUsers::default();
    let holder = Holder::pod("web");
    let range = ensure(&db, &users, &holder).unwrap();
    set_published(&db, range.base, false).unwrap();
    users.published.lock().unwrap().clear();
    let again = ensure(&db, &users, &holder).unwrap();
    assert_eq!(again.base, range.base);
    assert!(
        users
            .published
            .lock()
            .unwrap()
            .contains_key(&range.record_name)
    );
}

// spec: ACTU#range-holder
#[test]
fn every_holder_is_recorded_under_its_stored_kind_and_id() {
    let db = db();
    let users = FakeUsers::default();
    let cases = [
        (
            Holder::pod("app-web-1"),
            "pod",
            "app-web-1",
            "pod app-web-1",
        ),
        (
            Holder::shell("8f3c2a1e"),
            "shell",
            "8f3c2a1e",
            "shell 8f3c2a1e",
        ),
        (Holder::proxy(), "proxy", "", "proxy"),
        (Holder::resolver(), "resolver", "", "resolver"),
    ];
    for (holder, kind, id, shown) in &cases {
        let range = ensure(&db, &users, holder).unwrap();
        let stored: (String, String) = db
            .conn
            .query_row(
                "SELECT holder_kind, holder_id FROM id_ranges WHERE base = ?1",
                [i64::from(range.base)],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((stored.0.as_str(), stored.1.as_str()), (*kind, *id));
        assert_eq!(holder.to_string(), *shown);
    }
    let read: Vec<Holder> = all(&db).unwrap().0.into_iter().map(|r| r.holder).collect();
    let expected: Vec<Holder> = cases.into_iter().map(|(holder, ..)| holder).collect();
    assert_eq!(read, expected);
}

// spec: ACTU#user-namespaces
#[test]
fn a_container_is_on_its_recorded_range_only_when_both_are_the_same_range() {
    assert!(on_recorded_range(Some(POOL_FIRST), Some(POOL_FIRST)));
    assert!(!on_recorded_range(
        Some(POOL_FIRST),
        Some(POOL_FIRST + RANGE_SIZE)
    ));
    assert!(!on_recorded_range(None, Some(POOL_FIRST)));
    assert!(!on_recorded_range(Some(POOL_FIRST), None));
    assert!(!on_recorded_range(None, None));
}
