use std::sync::Arc;

use aws_lc_rs::signature::{ML_DSA_65_SIGNING, PqdsaKeyPair};
use grove::{
    key::IdentityKey,
    state::{Asker, Happening, MemoryState, Saved},
    statement::{Admission, Content, Membership, SecretStatement},
};
use seedling_core::runtime::secrets::key_file::generate;
use seedling_protocol::events::mesh::MeshChange;
use sha2::{Digest, Sha256};

use super::*;

const SECRET: [u8; 32] = [0xab; 32];
const TOKEN: [u8; 32] = [0xcd; 32];

fn identity(seed: u8) -> IdentityKey {
    IdentityKey::from_seed(&[seed; 32])
}

fn id(seed: u8) -> NodeId {
    identity(seed).node_id()
}

/// The same statement each time.
fn admission(of: u8) -> Signed {
    static SIGNED: Mutex<BTreeMap<u8, Signed>> = Mutex::new(BTreeMap::new());

    let mut signed = SIGNED.lock().unwrap();
    let signed = signed.entry(of).or_insert_with(|| {
        let mut said = Membership::default();
        said.admits.push(Admission {
            node: id(of),
            node_type: NodeType::HOST_MEMBER,
            invited_by: None,
        });
        Signed::by(&identity(1), Content::Membership(said))
    });
    signed.clone()
}

fn secret(number: u64, bytes: [u8; 32]) -> HeldSecret {
    let secret = StealthSecret::from_bytes(bytes);
    let content = Content::Secret(SecretStatement {
        number,
        secret: secret.clone(),
    });
    HeldSecret {
        number,
        secret,
        signed: Some(Signed::by(&identity(1), content)),
    }
}

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

fn invite(seed: u8, held_for: Option<NodeId>) -> Invite {
    Invite {
        id: InviteId::from_bytes([seed; 16]),
        token: Token::from_bytes(TOKEN),
        secret: StealthSecret::from_bytes(SECRET),
        node_type: NodeType::HOST_SIGNER,
        issued_at: at(1000),
        expires_at: at(9000),
        held_for,
    }
}

fn announced(of: u8, older: Older) -> Change {
    let signed = admission(of);
    Change::Announcement { signed, older }
}

fn loaded(store: &Unlocked) -> Saved {
    Saved::load(store).unwrap()
}

/// Changes of every kind, some of which undo or replace others.
fn everything() -> Vec<Change> {
    let held = secret(u64::MAX, [7; 32]);
    let reached = |port, local| ReachedAddress {
        address: SocketAddr::from(([10, 0, 0, 1], port)),
        local,
    };
    vec![
        Change::Identities(vec![id(1), id(2), id(3)]),
        Change::Counter {
            identity: id(2),
            counter: u64::MAX,
        },
        Change::Counter {
            identity: id(1),
            counter: 4,
        },
        Change::Identities(vec![id(2), id(1)]),
        Change::Seen(admission(8)),
        Change::Secret(HeldSecret {
            number: 0,
            secret: StealthSecret::from_bytes(SECRET),
            signed: None,
        }),
        Change::Secret(secret(0, SECRET)),
        Change::Secret(held.clone()),
        Change::Secret(secret(3, [9; 32])),
        Change::Retired(secret(3, [9; 32]).secret.id()),
        Change::LimitedSecrets(vec![held.signed.clone().unwrap()]),
        Change::LimitedSecrets(vec![held.signed.unwrap(), admission(3)]),
        announced(9, Older::Kept),
        announced(4, Older::None),
        announced(3, Older::Replaced),
        announced(5, Older::Kept),
        Change::Statement(admission(3)),
        Change::Statement(admission(4)),
        Change::Statement(admission(5)),
        Change::Statement(admission(5)),
        Change::Dismissed(id(4)),
        Change::Dismissed(id(7)),
        Change::Dismissed(id(4)),
        Change::Dropped(admission(3).id()),
        Change::Heard {
            node: id(4),
            heard: Heard {
                at: Duration::from_millis(1234),
                clock: None,
            },
        },
        Change::Heard {
            node: id(5),
            heard: Heard {
                at: Duration::from_secs(5),
                clock: Some(at(77)),
            },
        },
        Change::Ran(Duration::from_millis(98_765)),
        Change::Contact {
            node: id(4),
            contact: Contact {
                addresses: vec![reached(6374, true), reached(1, false)],
                last_connected: Some(at(88)),
                idle: true,
            },
        },
        Change::Invite(invite(1, None)),
        Change::Invite(invite(1, Some(id(6)))),
        Change::Invite(invite(2, None)),
        Change::InviteEnded(InviteId::from_bytes([2; 16])),
        Change::Learned(vec![]),
        Change::Learned(vec![LearnedAddress {
            address: "[2001:db8::1]:6374".parse().unwrap(),
            at: Duration::from_secs(3),
            clock: at(99),
        }]),
    ]
}

/// A public key of elliptic curve P-521, which is an algorithm not known here
/// for either use.
fn key_of_later_algorithm() -> Vec<u8> {
    let mut key = vec![0x30, 0x81, 0x9b, 0x30, 0x10];
    key.extend([0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]);
    key.extend([0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x23]);
    key.extend([0x03, 0x81, 0x86, 0x00, 0x04]);
    key.extend([7; 132]);
    key
}

/// A byte string in deterministic CBOR.
pub(crate) fn byte_string(held: &[u8]) -> Vec<u8> {
    let len = u16::try_from(held.len()).unwrap();
    let head = match len {
        ..24 => vec![0x40 | len as u8],
        24..256 => vec![0x58, len as u8],
        _ => [&[0x59][..], &len.to_be_bytes()].concat(),
    };
    [&head[..], held].concat()
}

/// A statement as it is kept, with these fields after its kind and signer,
/// whatever a node of this version would make of it.
fn kept_by(
    key: &[u8],
    (kind, fields): (u8, &[Vec<u8>]),
    sign: impl Fn(&[u8]) -> Vec<u8>,
) -> Vec<u8> {
    let mut body = vec![0xa2 + fields.len() as u8, 1, kind, 3];
    body.extend(byte_string(&Sha256::digest(key)));
    body.extend(fields.concat());
    let signature = sign(&[b"bes.grove/1 statement\0", &body[..]].concat());
    [
        &[0x82][..],
        &byte_string(key),
        &[0x82],
        &byte_string(&body),
        &byte_string(&signature),
    ]
    .concat()
}

/// One with a good signature by the key made from `seed`.
pub(crate) fn signed_as(seed: u8, kind: u8, fields: &[Vec<u8>]) -> Vec<u8> {
    let pair = PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, &[seed; 32]).unwrap();
    kept_by(identity(seed).public().encoded(), (kind, fields), |said| {
        let mut signature = vec![0; ML_DSA_65_SIGNING.signature_len()];
        pair.sign(said, &mut signature).unwrap();
        signature
    })
}

/// One by a signer whose key is of an algorithm not known here.
fn signed_by_later(kind: u8, fields: &[Vec<u8>]) -> Vec<u8> {
    let key = key_of_later_algorithm();
    kept_by(&key, (kind, fields), |_| b"?".to_vec())
}

/// This statement with its signature spoilt.
fn spoilt(signed: &Signed) -> Vec<u8> {
    let mut encoded = signed.encode();
    *encoded.last_mut().unwrap() ^= 1;
    encoded
}

/// Write to the store past everything that looks after it.
fn put(store: &Unlocked, change: &str, params: impl Params) {
    let connection = store.store.connection.lock().unwrap();
    assert!(connection.execute(change, params).unwrap() > 0);
}

fn put_statement(store: &Unlocked, id: u8, encoded: &[u8]) {
    let change = "INSERT INTO statement (id, signed_ciphertext) VALUES (?1, ?2)";
    put(
        store,
        change,
        params![&[id; 32][..], store.seal(encoded).unwrap()],
    );
}

fn count(store: &Unlocked, table: &str) -> u32 {
    let connection = store.store.connection.lock().unwrap();
    let query = format!("SELECT count(*) FROM {table}");
    connection.query_row(&query, [], |row| row.get(0)).unwrap()
}

struct Files {
    dir: tempfile::TempDir,
    key: Key,
}

impl Files {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            key: generate().unwrap(),
        }
    }

    fn open(&self) -> Unlocked {
        let store = Store::open(&self.dir.path().join("mesh.db")).unwrap();
        Unlocked::new(store, &self.key).unwrap()
    }
}

/// Whether two are the same but for how their statements are numbered, which
/// says only which came first.
fn assert_same(one: Saved, other: Saved) {
    let in_order = |saved: &Saved| {
        let mut statements: Vec<_> = saved.statements.values().cloned().collect();
        statements.sort_by_key(|(number, _)| *number);
        let signed = statements.into_iter().map(|(_, signed)| signed);
        signed.collect::<Vec<_>>()
    };
    assert_eq!(in_order(&one), in_order(&other));
    macro_rules! same {
        ($($field:ident),+) => { $(assert_eq!(one.$field, other.$field);)+ };
    }
    same!(
        identities,
        counters,
        seen,
        secrets,
        retired,
        limited_secrets
    );
    same!(announcements, dismissed, heard, ran, contacts, learned);
    assert!(one.invites == other.invites);
}

// spec: MPRC#mesh-state
#[test]
fn all_that_is_saved_is_there_again_after_a_restart() {
    let files = Files::new();
    // Signing twice gives two signatures, so both are to take the same changes.
    let changes = everything();
    let memory = MemoryState::default();
    memory.save(&changes, None).unwrap();
    let store = files.open();
    for change in changes {
        store.save(&[change], None).unwrap();
    }
    assert_same(loaded(&store), memory.snapshot());
    drop(store);
    let again = files.open();
    assert_same(loaded(&again), memory.snapshot());
    assert!(again.store.has_identity().unwrap());

    // spec: MJN#leaving
    for state in [&memory as &dyn State, &again] {
        state.save(&[Change::Cleared], None).unwrap();
    }
    assert_same(loaded(&again), memory.snapshot());
}

#[test]
fn a_statement_is_read_back_by_its_id() {
    let wanted = |signed: &Signed, kind| Wanted {
        id: signed.id(),
        signer: signed.statement.signer(),
        kind,
    };
    let changes = everything();
    let signed_of = |of: u8, is_kind: &dyn Fn(&Change) -> Option<Signed>| {
        let mut found = changes.iter().rev().filter_map(is_kind);
        found.find(|signed| signed.id() == admission(of).id())
    };
    let seen = signed_of(8, &|change| match change {
        Change::Seen(signed) => Some(signed.clone()),
        _ => None,
    });
    let announced = |of| {
        signed_of(of, &|change| match change {
            Change::Announcement { signed, .. } => Some(signed.clone()),
            _ => None,
        })
    };
    let other = |of| {
        signed_of(of, &|change| match change {
            Change::Statement(signed) => Some(signed.clone()),
            _ => None,
        })
    };
    let (seen, newest, replaced) = (seen.unwrap(), announced(5).unwrap(), announced(3).unwrap());
    let (held, dropped) = (other(4).unwrap(), other(3).unwrap());
    let asked = [
        wanted(&held, Kind::Other),
        wanted(&dropped, Kind::Other),
        wanted(&newest, Kind::Announcement),
        wanted(&replaced, Kind::Announcement),
        wanted(&seen, Kind::MeshKey),
        wanted(&held, Kind::MeshKey),
    ];
    let given = [Some(held), None, Some(newest), None, Some(seen), None];

    let files = Files::new();
    let memory = MemoryState::default();
    let store = files.open();
    for state in [&memory as &dyn State, &store] {
        state.save(&changes, None).unwrap();
        assert_eq!(state.signed(&asked).unwrap(), given);
    }

    let connection = store.store.connection.lock().unwrap();
    connection
        .execute("UPDATE statement SET signed_ciphertext = x'00'", [])
        .unwrap();
    drop(connection);
    store.signed(&asked[..1]).unwrap_err();
    assert_eq!(store.signed(&asked[2..]).unwrap(), given[2..]);
}

// spec: MPRC#mesh-directory-contents
#[test]
fn a_change_that_cannot_be_saved_leaves_everything_as_it_was() {
    let store = Files::new().open();
    store.save(&everything(), None).unwrap();
    let before = loaded(&store);
    let too_late = Change::Ran(Duration::MAX);
    store
        .save(&[Change::Dismissed(id(6)), too_late], None)
        .unwrap_err();
    assert!(loaded(&store) == before);
}

// spec: MPRC#mesh-directory-contents
#[test]
fn nothing_secret_is_written_plain() {
    let files = Files::new();
    let store = files.open();
    store.save(&everything(), None).unwrap();
    store
        .save(
            &[Change::Statement(secret(12, SECRET).signed.unwrap())],
            None,
        )
        .unwrap();
    for entry in std::fs::read_dir(files.dir.path()).unwrap() {
        let path = entry.unwrap().path();
        let held = std::fs::read(&path).unwrap();
        for secret in [SECRET, TOKEN, [7; 32]] {
            assert!(
                !held.windows(8).any(|some| some == &secret[..8]),
                "{} has a secret in it",
                path.display()
            );
        }
    }
    drop(store);

    let other = Store::open(&files.dir.path().join("mesh.db")).unwrap();
    let other = Unlocked::new(other, &generate().unwrap()).unwrap();
    assert!(
        Saved::<Signed>::load(&other).is_err(),
        "read under another key"
    );
}

// spec: MPRC#reports
#[test]
fn a_report_is_kept_with_its_change_until_it_is_taken() {
    let files = Files::new();
    let actor = seedling_protocol::actor::Actor {
        kind: Some("ctl".into()),
        ..Default::default()
    };
    let happened = |what, asked_by| Change::Happened { what, asked_by };
    let operator = Asker(Some(Arc::from(serde_json::to_string(&actor).unwrap())));
    let store = files.open();
    let mut told = store.store.reported();
    told.mark_unchanged();
    store
        .save(
            &[
                Change::Dismissed(id(6)),
                happened(Happening::SecretRotated, operator),
            ],
            None,
        )
        .unwrap();
    assert!(told.has_changed().unwrap());
    let given_up = Happening::IdentityGivenUp { node: id(1) };
    store
        .save(&[happened(given_up.clone(), Asker::NOBODY)], None)
        .unwrap();
    store
        .save(
            &[
                happened(given_up, Asker::NOBODY),
                Change::Ran(Duration::MAX),
            ],
            None,
        )
        .unwrap_err();
    drop(store);

    let store = files.open().store;
    let reports = store.reports(10).unwrap();
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0].what, Some(MeshChange::SecretRotated));
    assert_eq!(reports[0].actor, Some(actor));
    assert_eq!(reports[1].actor, None);

    let series = store.report_series().unwrap();
    let up_to = |number| Taken { series, number };
    store
        .take_reports(Taken {
            series: series ^ 1,
            number: reports[1].number,
        })
        .unwrap();
    assert_eq!(store.reports(10).unwrap(), reports);
    for _ in 0..2 {
        store.take_reports(up_to(reports[0].number)).unwrap();
        assert_eq!(store.reports(10).unwrap(), reports[1..]);
    }
    store.take_reports(up_to(reports[1].number)).unwrap();
    drop(store);
    let store = files.open();
    store
        .save(&[happened(Happening::SecretRotated, Asker::NOBODY)], None)
        .unwrap();
    let next = store.store.reports(10).unwrap();
    assert!(next[0].number > reports[1].number, "a number is used once");
    assert_eq!(store.store.report_series().unwrap(), series);
}

// spec: MJN#leaving
#[test]
fn who_asked_to_leave_is_kept_until_it_is_seen_through() {
    let store = Files::new().open().store;
    let asked_by = Asker(Some("somebody".into()));
    store.note_departing(id(1), &Asker::NOBODY).unwrap();
    store.note_departing(id(2), &asked_by).unwrap();
    let mut departing = store.departing().unwrap();
    departing.sort_by_key(|(node, _)| *node != id(1));
    assert_eq!(departing, [(id(1), Asker::NOBODY), (id(2), asked_by)]);
    store.stay(id(1)).unwrap();
    assert_eq!(store.departing().unwrap().len(), 1);
}

// spec: MPRC#direction
#[test]
fn what_the_runtime_said_is_kept() {
    let files = Files::new();
    let store = files.open().store;
    assert_eq!(store.told().unwrap(), None);
    for description in [Some("one".to_owned()), None] {
        let told = Told {
            description,
            begun: true,
            ..Told::default()
        };
        store.hold_told(&told).unwrap();
        assert_eq!(store.told().unwrap(), Some(told));
    }
}

/// A store of the node made from seed 9, which holds these statements too.
fn store_with(changes: impl IntoIterator<Item = Change>) -> Unlocked {
    let store = Files::new().open();
    let own = Change::Identities(vec![id(9)]);
    let changes: Vec<_> = [own].into_iter().chain(changes).collect();
    store.save(&changes, None).unwrap();
    store
}

// spec: MPRC#unreadable-state
#[test]
fn a_kept_statement_that_this_version_disregards_is_passed_over() {
    let good = [3, 4].map(admission);
    let store = store_with(good.clone().map(Change::Statement));
    let mut secret = secret(5, [5; 32]);
    let change = Change::Secret(secret.clone());
    store.save(&[change], None).unwrap();

    // Its signature is no good, it lacks a field, and its key is no key.
    let no_secret = signed_as(1, 2, &[]);
    let mut no_key = signed_as(1, 2, &[]);
    no_key.splice(..5, [0x82, 0x59, 0x07, 0xb6, 0x31]);
    let bad = [spoilt(&admission(5)), no_secret.clone(), no_key];
    for (number, encoded) in (1..).zip(&bad) {
        Signed::decode(encoded).unwrap_err();
        put_statement(&store, number, encoded);
    }
    let change = "INSERT INTO limited_secret (position, signed_ciphertext) VALUES (0, ?1)";
    put(&store, change, [store.seal(&no_secret).unwrap()]);
    let change = "UPDATE stealth_secret SET signed_ciphertext = ?1";
    put(&store, change, [store.seal(&no_secret).unwrap()]);

    let held = loaded(&store);
    let ids: BTreeSet<_> = held.statements.into_keys().collect();
    assert_eq!(ids, good.iter().map(Signed::id).collect());
    assert!(held.limited_secrets.is_empty());
    secret.signed = None;
    assert_eq!(held.secrets, [secret.clone()], "the secret is still held");

    // Another version may make something of them.
    store.save(&[Change::LimitedSecrets(vec![])], None).unwrap();
    assert_eq!(count(&store, "limited_secret"), 1);
    let kept = Change::LimitedSecrets(vec![good[0].clone()]);
    store.save(&[kept], None).unwrap();
    assert_eq!(loaded(&store).limited_secrets, good[..1]);
    assert_eq!(count(&store, "limited_secret"), 2);
    assert_eq!(count(&store, "statement"), 5);
}

/// A peer can have made up the signature of a statement before this version
/// could check it.
// spec: MWIR#keys-and-identifiers
#[test]
fn a_false_copy_that_is_passed_over_does_not_keep_the_real_statement_out() {
    let store = store_with([]);
    let good = admission(3);
    put_statement(&store, 1, &spoilt(&good));
    assert!(loaded(&store).statements.is_empty());

    store
        .save(&[Change::Statement(good.clone())], None)
        .unwrap();
    let wanted = Wanted {
        id: good.id(),
        signer: good.statement.signer(),
        kind: Kind::Other,
    };
    assert_eq!(store.signed(&[wanted]).unwrap(), [Some(good.clone())]);
    assert!(loaded(&store).statements.contains_key(&good.id()));
}

// spec: MWIR#announcements
#[test]
fn an_announcement_that_this_version_disregards_is_passed_over() {
    let store = store_with([]);
    // It gives no addresses.
    let numbered = [vec![4, 0x82, 1, 2]];
    let lacking = signed_as(1, 3, &numbered);
    let change = "INSERT INTO announcement (node, newest, understood) VALUES (?1, ?2, ?3)";
    let node = |seed| id(seed).as_bytes().to_vec();
    let good = admission(3);
    put(
        &store,
        change,
        params![node(1), lacking, Some(good.encode())],
    );
    assert!(loaded(&store).announcements.is_empty());
    assert_eq!(count(&store, "announcement"), 1);

    // The next that can be read takes its place.
    let next = announced(4, Older::None);
    store.save(&[next], None).unwrap();
    let held = &loaded(&store).announcements[&id(1)];
    assert_eq!(held.newest.id(), admission(4).id());
    assert_eq!(held.understood, None);
}

// spec: MIDN#counters
#[test]
fn the_highest_counter_of_a_peer_is_held_whatever_key_it_came_with() {
    let store = store_with([]);
    let change = "INSERT INTO seen (node, signed) VALUES (?1, ?2)";
    let key = [&[5][..], &byte_string(&key_of_later_algorithm())].concat();
    let fields = [vec![4, 0x18, 77], key, vec![6, 0x80], vec![7, 0x80]];
    let of_later_key = signed_as(1, 1, &fields);
    Signed::decode(&of_later_key).unwrap_err();
    put(
        &store,
        change,
        params![&id(1).as_bytes()[..], of_later_key.clone()],
    );
    // A node with such an identity key can't connect to this version at all.
    let of_later_node = signed_by_later(1, &fields);
    let node = Sha256::digest(key_of_later_algorithm()).to_vec();
    put(&store, change, params![node, of_later_node]);

    let seen = loaded(&store).seen;
    assert_eq!(seen.keys().collect::<Vec<_>>(), [&id(1)]);
    let signed = &seen[&id(1)];
    assert_eq!(signed.encode(), of_later_key);
    assert_eq!(signed.statement.understood(), None);
    let wanted = Wanted::from(&**signed.statement.facts());
    assert_eq!(wanted.kind, Kind::MeshKey);
    assert_eq!(store.signed(&[wanted]).unwrap(), [Some(signed.clone())]);
    assert_eq!(count(&store, "seen"), 2);
}

// spec: MPRC#unreadable-state
#[test]
fn what_cannot_be_told_from_damage_makes_the_state_unreadable() {
    let fails = |what: &str, spoil: &dyn Fn(&Unlocked)| {
        let store = store_with([Change::Statement(admission(3))]);
        loaded(&store);
        spoil(&store);
        assert!(Saved::<Signed>::load(&store).is_err(), "{what}");
    };
    fails("what cannot be decrypted", &|store| {
        put(store, "UPDATE statement SET signed_ciphertext = x'00'", []);
    });
    fails("what is no statement", &|store| {
        put_statement(store, 1, b"nonsense");
    });
    let cut = |encoded: &[u8]| encoded[..encoded.len() - 1].to_vec();
    fails("part of a statement", &|store| {
        put_statement(store, 1, &cut(&admission(4).encode()));
    });
    fails("one of its own", &|store| {
        put_statement(store, 1, &signed_as(9, 2, &[]));
    });

    // Nothing but the signature tells whether these are as they were written.
    let bad = spoilt(&admission(4));
    for table in [
        "seen (node, signed)",
        "announcement (node, newest)",
        "announcement (node, understood, newest)",
    ] {
        let good = match table.contains("understood") {
            true => ", ?2",
            false => "",
        };
        let change = format!("INSERT INTO {table} VALUES (x'00', ?1{good})");
        fails(table, &|store| match good {
            "" => put(store, &change, [&bad]),
            _ => put(store, &change, [&bad, &admission(4).encode()]),
        });
    }
    fails("an announcement of its own", &|store| {
        let lacking = signed_as(9, 3, &[vec![4, 0x82, 1, 2]]);
        let change = "INSERT INTO announcement (node, newest) VALUES (x'00', ?1)";
        put(store, change, [lacking]);
    });
    fails("a mesh key statement without a counter", &|store| {
        let change = "INSERT INTO seen (node, signed) VALUES (x'00', ?1)";
        put(store, change, [signed_as(1, 1, &[])]);
    });
}
