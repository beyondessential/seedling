use std::sync::Arc;

use grove::{
    key::IdentityKey,
    state::{Asker, Happening, MemoryState, Saved},
    statement::{Admission, Content, Membership, SecretStatement},
};
use seedling_core::runtime::secrets::key_file::generate;
use seedling_protocol::events::mesh::MeshChange;

use super::*;

const SECRET: [u8; 32] = [0xab; 32];
const TOKEN: [u8; 32] = [0xcd; 32];

fn identity(seed: u8) -> IdentityKey {
    IdentityKey::from_seed(&[seed; 32])
}

fn id(seed: u8) -> NodeId {
    identity(seed).node_id()
}

fn admission(of: u8) -> Signed {
    let mut said = Membership::default();
    said.admits.push(Admission {
        node: id(of),
        node_type: NodeType::HOST_MEMBER,
        invited_by: None,
    });
    Signed::by(&identity(1), Content::Membership(said))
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
