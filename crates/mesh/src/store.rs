//! Everything the mesh process has to remember, in one database.
//!
//! Whatever could let someone into the mesh is encrypted under the state key,
//! which is in a file of its own. The rest is what every node of the mesh
//! knows.

use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::Path,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use grove::{
    id::{InviteId, MeshId, NodeId, StatementId},
    secret::{SecretId, StealthSecret},
    state::{
        Asker, Change, Contact, Heard, HeldAnnouncement, HeldSecret, Invite, LearnedAddress,
        ReachedAddress, Saved, State, StateError,
    },
    statement::Signed,
    ticket::Token,
    trust::{Decision, NodeType},
};
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior, named_params, params,
};
use seedling_core::runtime::{
    mesh::control::{Happened, Report, Taken, Told},
    private_files,
    secrets::{Cipher, key_file::Key},
};
use snafu::{ResultExt, Snafu, ensure};
use tokio::sync::watch;
use tracing::error;
use zeroize::Zeroizing;

use crate::forms;

/// Each step from an empty database to the tables this version uses. One that
/// has been released is never changed, and another comes after it instead.
const MIGRATIONS: &[&str] = &[include_str!("store/v1.sql")];

#[derive(Debug, Snafu)]
pub enum StoreError {
    #[snafu(display("{source}"), context(false))]
    Database { source: rusqlite::Error },
    #[snafu(display("it could not be opened: {source}"))]
    File { source: std::io::Error },
    #[snafu(display("a later version of Seedling wrote it"))]
    TooNew,
    #[snafu(display("what it holds cannot be decrypted"))]
    Sealed,
    #[snafu(display("its {what} cannot be read"))]
    Garbled { what: &'static str },
    #[snafu(display("a time or number is out of range"))]
    Range,
}

type Result<T, E = StoreError> = std::result::Result<T, E>;

/// The database, of which the parts that say nothing about the mesh can be
/// read without its key.
pub struct Store {
    connection: Mutex<Connection>,
    /// Goes up with each report there is to take.
    reported: watch::Sender<()>,
}

/// The store along with its key, which a node keeps its state in.
pub struct Unlocked {
    pub store: Store,
    cipher: Cipher,
}

impl Store {
    /// Open the database, making it if it isn't there.
    pub fn open(path: &Path) -> Result<Self> {
        private_files::prepare_private_database(path).context(FileSnafu)?;
        let mut connection = Connection::open(path)?;
        // The journal goes to the disk before a change is said to be saved.
        // spec: MPRC#mesh-directory-contents
        connection.execute_batch(
            "PRAGMA locking_mode = EXCLUSIVE;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA secure_delete = ON;",
        )?;
        migrate(&mut connection)?;
        Ok(Self {
            connection: Mutex::new(connection),
            reported: watch::Sender::new(()),
        })
    }

    fn write<T>(&self, change: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = change(&transaction)?;
        transaction.commit()?;
        Ok(changed)
    }

    /// Whether a mesh has been begun in it.
    pub fn has_mesh(&self) -> Result<bool> {
        let connection = self.connection.lock().unwrap();
        let mesh: Option<Vec<u8>> =
            connection.query_row("SELECT mesh FROM node", [], |row| row.get(0))?;
        Ok(mesh.is_some())
    }

    /// What the runtime last said, or nothing where it never has.
    // spec: MPRC#direction
    pub fn told(&self) -> Result<Option<Told>> {
        let connection = self.connection.lock().unwrap();
        let told: Option<String> = connection
            .query_row("SELECT told FROM told", [], |row| row.get(0))
            .optional()?;
        told.map(|told| {
            serde_json::from_str(&told).map_err(|_| StoreError::Garbled { what: "settings" })
        })
        .transpose()
    }

    pub fn hold_told(&self, told: &Told) -> Result<()> {
        let told =
            serde_json::to_string(told).map_err(|_| StoreError::Garbled { what: "settings" })?;
        self.write(|transaction| {
            transaction.execute(
                "INSERT INTO told (only, told) VALUES (1, ?1)
                 ON CONFLICT (only) DO UPDATE SET told = excluded.told",
                [told],
            )?;
            Ok(())
        })
    }

    /// Note an identity whose key file is about to be made, so that the file
    /// goes again unless the identity comes to be used.
    pub fn expect_key(&self, node: NodeId) -> Result<()> {
        self.write(|transaction| discard_key(transaction, node))
    }

    /// The identities whose key files are of no more use.
    pub fn keys_to_discard(&self) -> Result<Vec<NodeId>> {
        let connection = self.connection.lock().unwrap();
        let mut statement = connection.prepare("SELECT node FROM key_to_discard")?;
        let nodes = statement.query_map([], |row| row.get::<_, Vec<u8>>(0))?;
        nodes.map(|node| node_id(&node?)).collect()
    }

    pub fn key_discarded(&self, node: NodeId) -> Result<()> {
        self.write(|transaction| {
            transaction.execute(
                "DELETE FROM key_to_discard WHERE node = ?1",
                [&node.as_bytes()[..]],
            )?;
            Ok(())
        })
    }

    /// Goes off when there is another report to take.
    pub fn reported(&self) -> watch::Receiver<()> {
        self.reported.subscribe()
    }

    /// Everything that has happened and was not taken, up to `most` of it.
    // spec: MPRC#reports
    pub fn reports(&self, most: usize) -> Result<Vec<Report>> {
        let connection = self.connection.lock().unwrap();
        let mut statement = connection
            .prepare("SELECT number, at_ms, what, actor FROM report ORDER BY number LIMIT ?1")?;
        let rows = statement.query_map([number(most as u64)?], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (number, at, what, actor) = row?;
            Ok(Report {
                number: unsigned(number)?,
                at: forms::timestamp(time(at)?),
                what: serde_json::from_str(&what)
                    .map_err(|_| StoreError::Garbled { what: "reports" })?,
                // Something is better told of without its actor than not at all.
                actor: actor.and_then(|actor| {
                    serde_json::from_str(&actor)
                        .inspect_err(|error| error!("a report has an unreadable actor: {error}"))
                        .ok()
                }),
            })
        })
        .collect()
    }

    pub fn report_series(&self) -> Result<u64> {
        let connection = self.connection.lock().unwrap();
        let series = connection.query_row("SELECT series FROM report_series", [], |row| {
            row.get::<_, i64>(0)
        })?;
        unsigned(series)
    }

    /// Forget every report up to one, which the runtime has recorded.
    // spec: MPRC#reports
    pub fn take_reports(&self, up_to: Taken) -> Result<()> {
        if self.report_series()? != up_to.series {
            return Ok(());
        }
        self.write(|transaction| {
            transaction.execute(
                "DELETE FROM report WHERE number <= ?1",
                [number(up_to.number)?],
            )?;
            Ok(())
        })
    }

    /// Note that somebody asked for an identity to be given up, or for the host
    /// to leave where it is the primary one, so that it's seen through if this
    /// process stops part way.
    // spec: MJN#leaving
    pub fn note_departing(&self, node: NodeId, asked_by: &Asker) -> Result<()> {
        self.write(|transaction| {
            transaction.execute(
                "INSERT INTO departing (node, actor) VALUES (?1, ?2)
                 ON CONFLICT (node) DO UPDATE SET actor = excluded.actor",
                params![&node.as_bytes()[..], asked_by.0.as_deref()],
            )?;
            Ok(())
        })
    }

    pub fn stay(&self, node: NodeId) -> Result<()> {
        self.write(|transaction| {
            transaction.execute(
                "DELETE FROM departing WHERE node = ?1",
                [&node.as_bytes()[..]],
            )?;
            Ok(())
        })
    }

    pub fn departing(&self) -> Result<Vec<(NodeId, Asker)>> {
        let connection = self.connection.lock().unwrap();
        let mut statement = connection.prepare("SELECT node, actor FROM departing")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        rows.map(|row| {
            let (node, actor) = row?;
            Ok((node_id(&node)?, Asker(actor.map(Into::into))))
        })
        .collect()
    }

    /// Note that another machine showed itself under an identity of this one.
    // spec: MIDN#shared-identities
    pub fn note_shared(&self, node: NodeId, at: SystemTime) -> Result<()> {
        self.write(|transaction| {
            transaction.execute(
                "INSERT INTO shared_identity (node, last_ms) VALUES (?1, ?2)
                 ON CONFLICT (node) DO UPDATE SET last_ms = excluded.last_ms",
                params![&node.as_bytes()[..], millis(at)?],
            )?;
            Ok(())
        })
    }

    /// When another machine last showed itself under each identity.
    pub fn shared(&self) -> Result<BTreeMap<NodeId, SystemTime>> {
        let connection = self.connection.lock().unwrap();
        let mut statement = connection.prepare("SELECT node, last_ms FROM shared_identity")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?))
        })?;
        rows.map(|row| {
            let (node, last) = row?;
            Ok((node_id(&node)?, time(last)?))
        })
        .collect()
    }
}

fn migrate(connection: &mut Connection) -> Result<()> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: usize = transaction
        .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?
        .try_into()
        .map_err(|_| StoreError::Range)?;
    ensure!(version <= MIGRATIONS.len(), TooNewSnafu);
    for step in &MIGRATIONS[version..] {
        transaction.execute_batch(step)?;
    }
    transaction.pragma_update(None, "user_version", number(MIGRATIONS.len() as u64)?)?;
    transaction.commit()?;
    Ok(())
}

fn discard_key(transaction: &Transaction, node: NodeId) -> Result<()> {
    transaction.execute(
        "INSERT INTO key_to_discard (node) VALUES (?1) ON CONFLICT DO NOTHING",
        [&node.as_bytes()[..]],
    )?;
    Ok(())
}

impl Unlocked {
    pub fn new(store: Store, key: &Key) -> Result<Self> {
        let cipher = Cipher::under(key).map_err(|_| StoreError::Sealed)?;
        Ok(Self { store, cipher })
    }

    // spec: MPRC#mesh-directory-contents
    fn seal(&self, plain: &[u8]) -> Result<Vec<u8>> {
        self.cipher
            .encrypt_bytes(plain)
            .map_err(|_| StoreError::Sealed)
    }

    fn open(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        self.cipher
            .decrypt_bytes(sealed)
            .map(Zeroizing::new)
            .map_err(|_| StoreError::Sealed)
    }

    fn seal_signed(&self, signed: &Signed) -> Result<Vec<u8>> {
        self.seal(&Zeroizing::new(signed.encode()))
    }

    fn open_signed(&self, sealed: &[u8]) -> Result<Signed> {
        read_signed(&self.open(sealed)?)
    }

    fn make(&self, transaction: &Transaction, change: &Change) -> Result<()> {
        let key = |node: &NodeId| node.as_bytes().to_vec();
        match change {
            Change::Cleared => transaction.execute_batch(
                "UPDATE node SET mesh = NULL;
                 DELETE FROM seen;
                 DELETE FROM stealth_secret;
                 DELETE FROM retired_secret;
                 DELETE FROM limited_secret;
                 DELETE FROM announcement;
                 DELETE FROM statement;
                 DELETE FROM decision;
                 DELETE FROM root;
                 DELETE FROM heard;
                 DELETE FROM contact;
                 DELETE FROM learned_address;
                 DELETE FROM invite;",
            )?,
            Change::Mesh(mesh) => {
                transaction.execute("UPDATE node SET mesh = ?1", [&mesh.as_bytes()[..]])?;
            }
            Change::Identities(identities) => {
                transaction.execute_batch(
                    "INSERT INTO key_to_discard (node) SELECT node FROM identity WHERE true
                     ON CONFLICT DO NOTHING;
                     UPDATE identity SET position = -1;",
                )?;
                for (position, node) in identities.iter().enumerate() {
                    transaction.execute(
                        "INSERT INTO identity (node, position) VALUES (?1, ?2)
                         ON CONFLICT (node) DO UPDATE SET position = excluded.position",
                        params![key(node), number(position as u64)?],
                    )?;
                    transaction
                        .execute("DELETE FROM key_to_discard WHERE node = ?1", [key(node)])?;
                }
                transaction.execute_batch(
                    "DELETE FROM identity WHERE position < 0;
                     DELETE FROM shared_identity
                         WHERE node NOT IN (SELECT node FROM identity);
                     DELETE FROM departing WHERE node NOT IN (SELECT node FROM identity);",
                )?;
            }
            Change::Counter { identity, counter } => {
                transaction.execute(
                    "UPDATE identity SET counter = ?2 WHERE node = ?1",
                    params![key(identity), counter.cast_signed()],
                )?;
            }
            Change::Seen(signed) => {
                transaction.execute(
                    "INSERT INTO seen (node, signed) VALUES (?1, ?2)
                     ON CONFLICT (node) DO UPDATE SET signed = excluded.signed",
                    params![key(&signed.statement.signer()), signed.encode()],
                )?;
            }
            Change::Secret(held) => {
                let signed = held.signed.as_ref().map(|signed| self.seal_signed(signed));
                transaction.execute(
                    "INSERT INTO stealth_secret (id, number, secret_ciphertext, signed_ciphertext)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (id) DO UPDATE SET
                         number = excluded.number,
                         secret_ciphertext = excluded.secret_ciphertext,
                         signed_ciphertext = excluded.signed_ciphertext",
                    params![
                        &held.secret.id().as_bytes()[..],
                        held.number.cast_signed(),
                        self.seal(held.secret.as_bytes())?,
                        signed.transpose()?,
                    ],
                )?;
            }
            Change::Retired(id) => {
                let id = &id.as_bytes()[..];
                transaction.execute("DELETE FROM stealth_secret WHERE id = ?1", [id])?;
                transaction.execute(
                    "INSERT INTO retired_secret (id) VALUES (?1) ON CONFLICT DO NOTHING",
                    [id],
                )?;
            }
            Change::LimitedSecrets(kept) => {
                transaction.execute("DELETE FROM limited_secret", [])?;
                for (position, signed) in kept.iter().enumerate() {
                    transaction.execute(
                        "INSERT INTO limited_secret (position, signed_ciphertext) VALUES (?1, ?2)",
                        params![number(position as u64)?, self.seal_signed(signed)?],
                    )?;
                }
            }
            Change::Announcement(held) => {
                transaction.execute(
                    "INSERT INTO announcement (node, newest, understood) VALUES (?1, ?2, ?3)
                     ON CONFLICT (node) DO UPDATE SET
                         newest = excluded.newest,
                         understood = excluded.understood",
                    params![
                        key(&held.newest.statement.signer()),
                        held.newest.encode(),
                        held.understood.as_ref().map(Signed::encode),
                    ],
                )?;
            }
            Change::Statement(signed) => {
                transaction.execute(
                    "INSERT INTO statement (id, signed_ciphertext) VALUES (?1, ?2)
                     ON CONFLICT (id) DO NOTHING",
                    params![&signed.id().as_bytes()[..], self.seal_signed(signed)?],
                )?;
            }
            Change::Dropped(id) => {
                let id = &id.as_bytes()[..];
                transaction.execute("DELETE FROM statement WHERE id = ?1", [id])?;
                transaction.execute("DELETE FROM decision WHERE entry = ?1", [id])?;
            }
            Change::Decided { entry, decision } => {
                transaction.execute(
                    "INSERT INTO decision (entry, accepted) VALUES (?1, ?2)
                     ON CONFLICT (entry) DO UPDATE SET accepted = excluded.accepted",
                    params![&entry.as_bytes()[..], *decision == Decision::Accepted],
                )?;
            }
            Change::Root { node, node_type } => {
                transaction.execute(
                    "INSERT INTO root (node, host, signer) VALUES (?1, ?2, ?3)
                     ON CONFLICT (node) DO UPDATE SET
                         host = excluded.host,
                         signer = excluded.signer",
                    params![key(node), node_type.host, node_type.signer],
                )?;
            }
            Change::Heard { node, heard } => {
                transaction.execute(
                    "INSERT INTO heard (node, at_ms, clock_ms) VALUES (?1, ?2, ?3)
                     ON CONFLICT (node) DO UPDATE SET
                         at_ms = excluded.at_ms,
                         clock_ms = excluded.clock_ms",
                    params![
                        key(node),
                        length(heard.at)?,
                        heard.clock.map(millis).transpose()?
                    ],
                )?;
            }
            Change::Ran(ran) => {
                transaction.execute("UPDATE node SET ran_ms = ?1", [length(*ran)?])?;
            }
            Change::Contact { node, contact } => {
                let addresses: Vec<_> = contact
                    .addresses
                    .iter()
                    .map(|reached| (reached.address, reached.local))
                    .collect();
                transaction.execute(
                    "INSERT INTO contact (node, addresses, last_connected_ms, idle)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (node) DO UPDATE SET
                         addresses = excluded.addresses,
                         last_connected_ms = excluded.last_connected_ms,
                         idle = excluded.idle",
                    params![
                        key(node),
                        serde_json::to_string(&addresses)
                            .map_err(|_| StoreError::Garbled { what: "addresses" })?,
                        contact.last_connected.map(millis).transpose()?,
                        contact.idle,
                    ],
                )?;
            }
            Change::Invite(invite) => {
                transaction.execute(
                    "INSERT INTO invite (
                         id, token_ciphertext, secret_ciphertext, host, signer,
                         issued_ms, expires_ms, held_for
                     ) VALUES (:id, :token, :secret, :host, :signer, :issued, :expires, :held)
                     ON CONFLICT (id) DO UPDATE SET
                         token_ciphertext = excluded.token_ciphertext,
                         secret_ciphertext = excluded.secret_ciphertext,
                         host = excluded.host,
                         signer = excluded.signer,
                         issued_ms = excluded.issued_ms,
                         expires_ms = excluded.expires_ms,
                         held_for = excluded.held_for",
                    named_params! {
                        ":id": &invite.id.as_bytes()[..],
                        ":token": self.seal(invite.token.as_bytes())?,
                        ":secret": self.seal(invite.secret.as_bytes())?,
                        ":host": invite.node_type.host,
                        ":signer": invite.node_type.signer,
                        ":issued": millis(invite.issued_at)?,
                        ":expires": millis(invite.expires_at)?,
                        ":held": invite.held_for.map(|node| key(&node)),
                    },
                )?;
            }
            Change::InviteEnded(id) => {
                transaction.execute("DELETE FROM invite WHERE id = ?1", [&id.as_bytes()[..]])?;
            }
            Change::Learned(learned) => {
                transaction.execute("DELETE FROM learned_address", [])?;
                for (position, learned) in learned.iter().enumerate() {
                    transaction.execute(
                        "INSERT INTO learned_address (position, address, at_ms, clock_ms)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![
                            number(position as u64)?,
                            learned.address.to_string(),
                            length(learned.at)?,
                            millis(learned.clock)?,
                        ],
                    )?;
                }
            }
            Change::Happened { what, asked_by } => {
                let what: Happened = forms::happened(what);
                transaction.execute(
                    "INSERT INTO report (at_ms, what, actor) VALUES (?1, ?2, ?3)",
                    params![
                        millis(SystemTime::now())?,
                        serde_json::to_string(&what)
                            .map_err(|_| StoreError::Garbled { what: "reports" })?,
                        asked_by.0.as_deref(),
                    ],
                )?;
            }
        }
        Ok(())
    }

    /// Everything saved, as the changes that would lead there from nothing.
    fn read(&self) -> Result<Vec<Change>> {
        let connection = self.store.connection.lock().unwrap();
        let mut found = Vec::new();

        let (mesh, ran): (Option<Vec<u8>>, i64) =
            connection.query_row("SELECT mesh, ran_ms FROM node", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        if let Some(mesh) = mesh {
            let mesh = bytes(&mesh, "mesh ID")?;
            found.push(Change::Mesh(MeshId::from_bytes(mesh)));
        }
        found.push(Change::Ran(duration(ran)?));

        let mut each = |query: &str,
                        read: &mut dyn FnMut(&rusqlite::Row) -> Result<Vec<Change>>|
         -> Result<()> {
            let mut statement = connection.prepare(query)?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                found.extend(read(row)?);
            }
            Ok(())
        };

        let mut identities = Vec::new();
        let mut counters = Vec::new();
        each(
            "SELECT node, counter FROM identity ORDER BY position",
            &mut |row| {
                let node = node_id(&row.get::<_, Vec<u8>>(0)?)?;
                identities.push(node);
                if let Some(counter) = row.get::<_, Option<i64>>(1)? {
                    counters.push(Change::Counter {
                        identity: node,
                        counter: counter.cast_unsigned(),
                    });
                }
                Ok(vec![])
            },
        )?;
        each("SELECT signed FROM seen", &mut |row| {
            Ok(vec![Change::Seen(read_signed(&row.get::<_, Vec<u8>>(0)?)?)])
        })?;
        each(
            "SELECT number, secret_ciphertext, signed_ciphertext FROM stealth_secret",
            &mut |row| {
                let signed: Option<Vec<u8>> = row.get(2)?;
                Ok(vec![Change::Secret(HeldSecret {
                    number: row.get::<_, i64>(0)?.cast_unsigned(),
                    secret: self.open_secret(&row.get::<_, Vec<u8>>(1)?)?,
                    signed: signed.map(|sealed| self.open_signed(&sealed)).transpose()?,
                })])
            },
        )?;
        each("SELECT id FROM retired_secret", &mut |row| {
            let id = bytes(&row.get::<_, Vec<u8>>(0)?, "retired secrets")?;
            Ok(vec![Change::Retired(SecretId::from_bytes(id))])
        })?;
        let mut limited = Vec::new();
        each(
            "SELECT signed_ciphertext FROM limited_secret ORDER BY position",
            &mut |row| {
                limited.push(self.open_signed(&row.get::<_, Vec<u8>>(0)?)?);
                Ok(vec![])
            },
        )?;
        each("SELECT newest, understood FROM announcement", &mut |row| {
            let understood: Option<Vec<u8>> = row.get(1)?;
            Ok(vec![Change::Announcement(Box::new(HeldAnnouncement {
                newest: read_signed(&row.get::<_, Vec<u8>>(0)?)?,
                understood: understood.map(|signed| read_signed(&signed)).transpose()?,
            }))])
        })?;
        each(
            "SELECT signed_ciphertext FROM statement ORDER BY number",
            &mut |row| {
                let signed = self.open_signed(&row.get::<_, Vec<u8>>(0)?)?;
                Ok(vec![Change::Statement(signed)])
            },
        )?;
        each("SELECT entry, accepted FROM decision", &mut |row| {
            let entry = bytes(&row.get::<_, Vec<u8>>(0)?, "decisions")?;
            Ok(vec![Change::Decided {
                entry: StatementId::from_bytes(entry),
                decision: match row.get(1)? {
                    true => Decision::Accepted,
                    false => Decision::Dismissed,
                },
            }])
        })?;
        each("SELECT node, host, signer FROM root", &mut |row| {
            Ok(vec![Change::Root {
                node: node_id(&row.get::<_, Vec<u8>>(0)?)?,
                node_type: NodeType {
                    host: row.get(1)?,
                    signer: row.get(2)?,
                },
            }])
        })?;
        each("SELECT node, at_ms, clock_ms FROM heard", &mut |row| {
            Ok(vec![Change::Heard {
                node: node_id(&row.get::<_, Vec<u8>>(0)?)?,
                heard: Heard {
                    at: duration(row.get(1)?)?,
                    clock: row.get::<_, Option<i64>>(2)?.map(time).transpose()?,
                },
            }])
        })?;
        each(
            "SELECT node, addresses, last_connected_ms, idle FROM contact",
            &mut |row| {
                let addresses: Vec<(SocketAddr, bool)> =
                    serde_json::from_str(&row.get::<_, String>(1)?)
                        .map_err(|_| StoreError::Garbled { what: "addresses" })?;
                Ok(vec![Change::Contact {
                    node: node_id(&row.get::<_, Vec<u8>>(0)?)?,
                    contact: Contact {
                        addresses: addresses
                            .into_iter()
                            .map(|(address, local)| ReachedAddress { address, local })
                            .collect(),
                        last_connected: row.get::<_, Option<i64>>(2)?.map(time).transpose()?,
                        idle: row.get(3)?,
                    },
                }])
            },
        )?;
        let mut learned = Vec::new();
        each(
            "SELECT address, at_ms, clock_ms FROM learned_address ORDER BY position",
            &mut |row| {
                learned.push(LearnedAddress {
                    address: row
                        .get::<_, String>(0)?
                        .parse()
                        .map_err(|_| StoreError::Garbled { what: "addresses" })?,
                    at: duration(row.get(1)?)?,
                    clock: time(row.get(2)?)?,
                });
                Ok(vec![])
            },
        )?;
        each(
            "SELECT id, token_ciphertext, secret_ciphertext, host, signer,
                 issued_ms, expires_ms, held_for
             FROM invite",
            &mut |row| {
                let held_for: Option<Vec<u8>> = row.get(7)?;
                let token = self.open(&row.get::<_, Vec<u8>>(1)?)?;
                Ok(vec![Change::Invite(Invite {
                    id: InviteId::from_bytes(bytes(&row.get::<_, Vec<u8>>(0)?, "invites")?),
                    token: Token::from_bytes(bytes(&token, "invites")?),
                    secret: self.open_secret(&row.get::<_, Vec<u8>>(2)?)?,
                    node_type: NodeType {
                        host: row.get(3)?,
                        signer: row.get(4)?,
                    },
                    issued_at: time(row.get(5)?)?,
                    expires_at: time(row.get(6)?)?,
                    held_for: held_for.map(|node| node_id(&node)).transpose()?,
                })])
            },
        )?;

        found.push(Change::Identities(identities));
        found.extend(counters);
        found.push(Change::LimitedSecrets(limited));
        found.push(Change::Learned(learned));
        Ok(found)
    }

    fn open_secret(&self, sealed: &[u8]) -> Result<StealthSecret> {
        let secret = bytes(&self.open(sealed)?, "stealth secrets")?;
        Ok(StealthSecret::from_bytes(secret))
    }
}

impl State for Unlocked {
    /// What has happened is left out, since it isn't the node that takes it.
    fn load(&self) -> std::result::Result<Saved, StateError> {
        let mut saved = Saved::default();
        for change in self.read().map_err(StateError::load)? {
            saved.apply(&change);
        }
        Ok(saved)
    }

    // spec: MPRC#mesh-directory-contents
    fn save(&self, changes: &[Change]) -> std::result::Result<(), StateError> {
        self.store
            .write(|transaction| {
                changes
                    .iter()
                    .try_for_each(|change| self.make(transaction, change))
            })
            .map_err(StateError::save)?;
        if changes
            .iter()
            .any(|change| matches!(change, Change::Happened { .. }))
        {
            self.store.reported.send_replace(());
        }
        Ok(())
    }
}

fn bytes<const N: usize>(held: &[u8], what: &'static str) -> Result<[u8; N]> {
    held.try_into().map_err(|_| StoreError::Garbled { what })
}

fn node_id(held: &[u8]) -> Result<NodeId> {
    bytes(held, "node IDs").map(NodeId::from_bytes)
}

fn read_signed(encoded: &[u8]) -> Result<Signed> {
    Signed::decode(encoded).map_err(|_| StoreError::Garbled { what: "statements" })
}

fn number(value: u64) -> Result<i64> {
    value.try_into().map_err(|_| StoreError::Range)
}

fn unsigned(value: i64) -> Result<u64> {
    value.try_into().map_err(|_| StoreError::Range)
}

fn length(value: Duration) -> Result<i64> {
    value.as_millis().try_into().map_err(|_| StoreError::Range)
}

fn duration(value: i64) -> Result<Duration> {
    unsigned(value).map(Duration::from_millis)
}

fn millis(value: SystemTime) -> Result<i64> {
    // A clock before 1970 has been set to nothing in particular.
    length(value.duration_since(UNIX_EPOCH).unwrap_or_default())
}

fn time(value: i64) -> Result<SystemTime> {
    Ok(UNIX_EPOCH + duration(value)?)
}

#[cfg(test)]
mod tests;
