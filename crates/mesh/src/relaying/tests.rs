use tempfile::TempDir;

use super::*;

const HOUR: Duration = Duration::from_secs(60 * 60);

fn pair(one: u8, other: u8) -> Pair {
    [one, other].map(|byte| NodeId::from_bytes([byte; 32]))
}

fn noon() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(20_000 * 24 * 60 * 60) + 12 * HOUR
}

fn open(directory: &TempDir) -> Store {
    Store::open(&directory.path().join("mesh.db")).unwrap()
}

fn change(directory: &TempDir, sql: &str) {
    let state = directory.path().join("mesh.db");
    let connection = rusqlite::Connection::open(state).unwrap();
    connection.execute_batch(sql).unwrap();
}

// spec: MPRC#relayed-amounts
#[test]
fn a_day_of_what_was_carried_is_kept() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory);
    let relayed = Relayed::default();
    let (first, second) = (pair(1, 2), pair(1, 3));
    relayed.count(BTreeMap::from([(first, 100), (second, 7)]), noon());
    relayed.save(&store, noon());
    // The same step again, once it has been saved and once more besides.
    relayed.count(BTreeMap::from([(first, 20)]), noon() + SAVE_EVERY);
    relayed.save(&store, noon() + SAVE_EVERY);
    relayed.count(BTreeMap::from([(first, 3)]), noon() + 2 * SAVE_EVERY);
    let sums = relayed.over_a_day(&store, noon() + HOUR).unwrap();
    assert_eq!(sums, BTreeMap::from([(first, 123), (second, 7)]));

    // What was not saved is all that a process loses by being killed.
    drop((relayed, store));
    let store = open(&directory);
    let relayed = Relayed::default();
    let sums = relayed.over_a_day(&store, noon() + HOUR).unwrap();
    assert_eq!(sums, BTreeMap::from([(first, 120), (second, 7)]));

    relayed.count(BTreeMap::from([(second, 1)]), noon() + 20 * HOUR);
    let sums = relayed.over_a_day(&store, noon() + 25 * HOUR).unwrap();
    assert_eq!(sums, BTreeMap::from([(second, 1)]));
    relayed.save(&store, noon() + 25 * HOUR);
    // Even were the clock put back, what is over a day old is gone.
    let sums = relayed.over_a_day(&store, noon() + 20 * HOUR).unwrap();
    assert_eq!(sums, BTreeMap::from([(second, 1)]));
}

// spec: MPRC#relayed-amounts
#[test]
fn a_clock_put_right_does_not_leave_amounts_to_come() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory);
    let relayed = Relayed::default();
    let ahead = noon() + 1000 * HOUR;
    relayed.count(BTreeMap::from([(pair(1, 2), 5)]), ahead);
    relayed.save(&store, ahead);
    relayed.count(BTreeMap::from([(pair(1, 2), 6)]), ahead);
    relayed.count(BTreeMap::from([(pair(1, 2), 8)]), noon());
    let of_now = BTreeMap::from([(pair(1, 2), 8)]);
    assert_eq!(relayed.over_a_day(&store, noon()).unwrap(), of_now);
    relayed.save(&store, noon());
    assert!(relayed.over_a_day(&store, ahead).unwrap().is_empty());
    assert_eq!(relayed.over_a_day(&store, noon()).unwrap(), of_now);
}

// spec: MPRC#relayed-amounts
#[test]
fn what_cannot_be_saved_is_saved_once_it_can_be() {
    let directory = TempDir::new().unwrap();
    drop(open(&directory));
    change(&directory, "ALTER TABLE relayed_amount RENAME TO aside;");
    let store = open(&directory);
    let relayed = Relayed::default();
    relayed.count(BTreeMap::from([(pair(1, 2), 5)]), noon());
    relayed.save(&store, noon());
    // What there was before can't be told, so neither can the sum.
    assert!(relayed.over_a_day(&store, noon()).is_err());
    relayed.count(BTreeMap::from([(pair(1, 2), 6)]), noon());
    drop(store);

    change(&directory, "ALTER TABLE aside RENAME TO relayed_amount;");
    let store = open(&directory);
    relayed.save(&store, noon());
    let sums = Relayed::default().over_a_day(&store, noon()).unwrap();
    assert_eq!(sums, BTreeMap::from([(pair(1, 2), 11)]));
}
