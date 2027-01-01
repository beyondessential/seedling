//! Everything the mesh process has to remember, in one database.
//!
//! Whatever could let someone into the mesh is encrypted under the state key,
//! which is in a file of its own. The rest is what every node of the mesh
//! knows.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    ops::RangeInclusive,
    path::Path,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use grove::{
    id::{InviteId, NodeId},
    secret::{SecretId, StealthSecret},
    service::Protocol,
    state::{
        Asker, Change, Contact, Heard, HeldSecret, Invite, Kind, LearnedAddress, Older,
        ReachedAddress, Revision, SaveError, Since, State, StateError, Wanted,
    },
    statement::{Invalid, Signed},
    ticket::Token,
    trust::NodeType,
};
use rusqlite::{
    Connection, OptionalExtension, Params, Row, Transaction, TransactionBehavior, named_params,
    params,
};
use seedling_core::runtime::{
    db::migrate::MigrateError,
    mesh::control::{Report, Taken, Told, read_change},
    private_files,
    secrets::{Cipher, key_file::Key},
};
use serde_json::Value;
use snafu::{ResultExt, Snafu};
use tokio::sync::watch;
use tracing::{error, warn};
use zeroize::Zeroizing;

use crate::{forms, relaying::Pair};

mod migrate;

#[derive(Debug, Snafu)]
pub enum StoreError {
    #[snafu(display("{source}"), context(false))]
    Database { source: rusqlite::Error },
    #[snafu(display("it could not be opened: {source}"))]
    File { source: std::io::Error },
    #[snafu(display("{source}"), context(false))]
    Migrate { source: MigrateError },
    #[snafu(display("what it holds cannot be decrypted"))]
    Sealed,
    #[snafu(display("its {what} cannot be read"))]
    Garbled { what: &'static str },
    #[snafu(display("a time or number is out of range"))]
    Range,
}

type Result<T, E = StoreError> = std::result::Result<T, E>;

/// A peer's service that something on this host is linked to.
// spec: MSVC#links
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LinkTo {
    pub node: NodeId,
    pub port: u16,
    pub protocol: Protocol,
}

/// The database, of which the parts that say nothing about the mesh can be
/// read without its key.
pub struct Store {
    connection: Mutex<Connection>,
    /// Goes off when there is another report to take.
    reported: watch::Sender<()>,
}

/// Where a statement is kept.
#[derive(Clone, Copy, Debug)]
enum Table {
    Seen,
    StealthSecret,
    LimitedSecret,
    Announcement,
    Statement,
}

impl Table {
    const fn name(self) -> &'static str {
        match self {
            Self::Seen => "seen",
            Self::StealthSecret => "stealth_secret",
            Self::LimitedSecret => "limited_secret",
            Self::Announcement => "announcement",
            Self::Statement => "statement",
        }
    }

    fn decode(self, encoded: &[u8]) -> Result<Signed, Invalid> {
        match self {
            Self::Seen => Signed::decode_seen(encoded),
            _ => Signed::decode(encoded),
        }
    }

    /// Whether a statement here that can't be read for this is as it was
    /// written, so that another version may be able to read it.
    ///
    /// What is encrypted would not have been decrypted if it had been damaged.
    /// Of the rest, only the signature tells.
    const fn is_intact(self, why: Invalid) -> bool {
        match self {
            // No node with such a key can connect to this version, so there is
            // no lower counter for it to present.
            // spec: MIDN#counters
            Self::Seen => matches!(why, Invalid::Algorithm),
            Self::Announcement => matches!(why, Invalid::Field),
            Self::StealthSecret | Self::LimitedSecret | Self::Statement => {
                !matches!(why, Invalid::Encoding)
            }
        }
    }

    /// Read a statement that is kept here. Gives nothing, and says so in the
    /// log, for one that is intact and that this version disregards. One by any
    /// of these `own` identities is an error, since nothing that a node says
    /// itself is ever to be disregarded.
    // spec: MPRC#unreadable-state
    fn read(self, encoded: &[u8], own: &[NodeId]) -> Result<Option<Signed>> {
        let why = match self.decode(encoded) {
            Ok(signed) => return Ok(Some(signed)),
            Err(why) => why,
        };
        match Signed::named_in(encoded) {
            Some((statement, signer)) if self.is_intact(why) && !own.contains(&signer) => {
                warn!(table = self.name(), %statement, %signer, "passing over a kept statement that this version disregards: {why}");
                Ok(None)
            }
            _ => Err(garbled("statements")(why)),
        }
    }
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
        let connection = Connection::open(path)?;
        // The journal goes to the disk before a change is said to be saved.
        // spec: MPRC#mesh-directory-contents
        connection.execute_batch(
            "PRAGMA locking_mode = EXCLUSIVE;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA secure_delete = ON;",
        )?;
        migrate::migrate(&connection)?;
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

    fn execute(&self, change: &str, params: impl Params) -> Result<()> {
        self.write(|transaction| {
            transaction.execute(change, params)?;
            Ok(())
        })
    }

    /// Whether a mesh has been begun in it.
    pub fn has_identity(&self) -> Result<bool> {
        let connection = self.connection.lock().unwrap();
        let any = "SELECT EXISTS (SELECT 1 FROM identity)";
        Ok(connection.query_row(any, [], |row| row.get(0))?)
    }

    /// What the runtime last said, or nothing where it never has.
    // spec: MPRC#direction
    pub fn told(&self) -> Result<Option<Told>> {
        let connection = self.connection.lock().unwrap();
        let told: Option<String> = connection
            .query_row("SELECT told FROM told", [], |row| row.get(0))
            .optional()?;
        told.map(|told| serde_json::from_str(&told).map_err(garbled("settings")))
            .transpose()
    }

    pub fn hold_told(&self, told: &Told) -> Result<()> {
        let told = serde_json::to_string(told).map_err(garbled("settings"))?;
        self.execute(
            "INSERT INTO told (only, told) VALUES (1, ?1)
             ON CONFLICT (only) DO UPDATE SET told = excluded.told",
            [told],
        )
    }

    /// Note an identity whose key file is about to be made, so that the file
    /// goes again unless the identity comes to be used.
    pub fn expect_key(&self, node: NodeId) -> Result<()> {
        self.execute(
            "INSERT INTO key_to_discard (node) VALUES (?1) ON CONFLICT DO NOTHING",
            [&node.as_bytes()[..]],
        )
    }

    /// The identities whose key files are of no more use.
    pub fn keys_to_discard(&self) -> Result<Vec<NodeId>> {
        let connection = self.connection.lock().unwrap();
        let query = "SELECT node FROM key_to_discard";
        rows(&connection, query, [], |row| {
            node_id(&row.get::<_, Vec<u8>>(0)?)
        })
    }

    pub fn key_discarded(&self, node: NodeId) -> Result<()> {
        self.execute(
            "DELETE FROM key_to_discard WHERE node = ?1",
            [&node.as_bytes()[..]],
        )
    }

    /// Goes off when there is another report to take.
    pub fn reported(&self) -> watch::Receiver<()> {
        self.reported.subscribe()
    }

    /// Everything that has happened and was not taken, up to `most` of it.
    // spec: MPRC#reports
    pub fn reports(&self, most: usize) -> Result<Vec<Report>> {
        let connection = self.connection.lock().unwrap();
        let query = "SELECT number, at_ms, what, actor FROM report ORDER BY number LIMIT ?1";
        rows(&connection, query, [number(most as u64)?], |row| {
            let (number, at, what, actor): (_, _, String, Option<String>) = row.try_into()?;
            Ok(Report {
                number: unsigned(number)?,
                at: forms::timestamp(time(at)?),
                what: serde_json::from_str::<Value>(&what)
                    .and_then(read_change)
                    .map_err(garbled("reports"))?,
                // Something is better told of without its actor than not at all.
                actor: actor.and_then(|actor| {
                    serde_json::from_str(&actor)
                        .inspect_err(|error| error!("a report has an unreadable actor: {error}"))
                        .ok()
                }),
            })
        })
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
        self.execute(
            "DELETE FROM report WHERE number <= ?1",
            [number(up_to.number)?],
        )
    }

    /// Note that somebody asked for an identity to be given up, or for the host
    /// to leave where it is the primary one, so that it's seen through if this
    /// process stops part way.
    // spec: MJN#leaving
    pub fn note_departing(&self, node: NodeId, asked_by: &Asker) -> Result<()> {
        self.execute(
            "INSERT INTO departing (node, actor) VALUES (?1, ?2)
             ON CONFLICT (node) DO UPDATE SET actor = excluded.actor",
            params![&node.as_bytes()[..], asked_by.0.as_deref()],
        )
    }

    pub fn stay(&self, node: NodeId) -> Result<()> {
        self.execute(
            "DELETE FROM departing WHERE node = ?1",
            [&node.as_bytes()[..]],
        )
    }

    pub fn departing(&self) -> Result<Vec<(NodeId, Asker)>> {
        let connection = self.connection.lock().unwrap();
        let query = "SELECT node, actor FROM departing";
        rows(&connection, query, [], |row| {
            let (node, actor): (Vec<u8>, Option<String>) = row.try_into()?;
            Ok((node_id(&node)?, Asker(actor.map(Into::into))))
        })
    }

    /// When this node came to hold a stealth secret that it still accepts.
    // spec: MSHM#status
    pub fn secret_held_since(&self, id: SecretId) -> Result<Option<SystemTime>> {
        let connection = self.connection.lock().unwrap();
        let held: Option<i64> = connection
            .query_row(
                "SELECT held_ms FROM stealth_secret WHERE id = ?1",
                [&id.as_bytes()[..]],
                |row| row.get(0),
            )
            .optional()?;
        held.map(time).transpose()
    }

    /// The links that are refused by their peers.
    // spec: MSVC#links
    pub fn refused_links(&self) -> Result<BTreeSet<LinkTo>> {
        let connection = self.connection.lock().unwrap();
        let query = "SELECT node, port, protocol FROM refused_link";
        rows(&connection, query, [], |row| {
            let (node, port, protocol): (Vec<u8>, _, String) = row.try_into()?;
            Ok(LinkTo {
                node: node_id(&node)?,
                port,
                protocol: match protocol.as_str() {
                    "tcp" => Protocol::Tcp,
                    "udp" => Protocol::Udp,
                    _ => return Err(StoreError::Garbled { what: "links" }),
                },
            })
        })
    }

    pub fn note_link(&self, link: LinkTo, is_refused: bool) -> Result<()> {
        let change = match is_refused {
            true => {
                "INSERT INTO refused_link (node, port, protocol) VALUES (?1, ?2, ?3)
                 ON CONFLICT DO NOTHING"
            }
            false => "DELETE FROM refused_link WHERE node = ?1 AND port = ?2 AND protocol = ?3",
        };
        let node = &link.node.as_bytes()[..];
        self.execute(change, params![node, link.port, link.protocol.to_string()])
    }

    /// Add to how much has been carried for each pair in each step of time, and
    /// forget every step but these.
    // spec: MPRC#relayed-amounts
    pub fn add_relayed(
        &self,
        amounts: &BTreeMap<(SystemTime, Pair), u64>,
        keep: &RangeInclusive<SystemTime>,
    ) -> Result<()> {
        self.write(|transaction| {
            transaction.execute(
                "DELETE FROM relayed_amount WHERE from_ms NOT BETWEEN ?1 AND ?2",
                [millis(*keep.start())?, millis(*keep.end())?],
            )?;
            for ((from, [one, other]), bytes) in amounts {
                transaction.execute(
                    "INSERT INTO relayed_amount (from_ms, one, other, bytes)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (from_ms, one, other) DO UPDATE SET
                         bytes = bytes + excluded.bytes",
                    params![
                        millis(*from)?,
                        &one.as_bytes()[..],
                        &other.as_bytes()[..],
                        number(*bytes)?,
                    ],
                )?;
            }
            Ok(())
        })
    }

    /// How much was carried for each pair in the steps within a time.
    pub fn relayed(&self, within: &RangeInclusive<SystemTime>) -> Result<BTreeMap<Pair, u64>> {
        let connection = self.connection.lock().unwrap();
        let query = "SELECT one, other, sum(bytes) FROM relayed_amount
             WHERE from_ms BETWEEN ?1 AND ?2 GROUP BY one, other";
        let within = [millis(*within.start())?, millis(*within.end())?];
        rows(&connection, query, within, |row| {
            let (one, other, bytes): (Vec<u8>, Vec<u8>, _) = row.try_into()?;
            Ok(([node_id(&one)?, node_id(&other)?], unsigned(bytes)?))
        })
    }

    /// Whether the host has left a mesh, and the runtime has yet to hear of it.
    // spec: MJN#leaving
    pub fn left_untold(&self) -> Result<bool> {
        let connection = self.connection.lock().unwrap();
        let left = "SELECT EXISTS (
            SELECT 1 FROM report WHERE json_extract(what, '$.type') = 'MeshLeft'
        )";
        Ok(connection.query_row(left, [], |row| row.get(0))?)
    }

    /// Note that another machine showed itself under an identity of this one.
    // spec: MIDN#shared-identities
    pub fn note_shared(&self, node: NodeId, at: SystemTime) -> Result<()> {
        self.execute(
            "INSERT INTO shared_identity (node, last_ms) VALUES (?1, ?2)
             ON CONFLICT (node) DO UPDATE SET last_ms = excluded.last_ms",
            params![&node.as_bytes()[..], millis(at)?],
        )
    }

    /// When another machine last showed itself under each identity.
    pub fn shared(&self) -> Result<BTreeMap<NodeId, SystemTime>> {
        let connection = self.connection.lock().unwrap();
        let query = "SELECT node, last_ms FROM shared_identity";
        rows(&connection, query, [], |row| {
            let (node, last): (Vec<u8>, _) = row.try_into()?;
            Ok((node_id(&node)?, time(last)?))
        })
    }
}

/// Everything that a query finds, as `read` makes it of each row.
fn rows<T, C: FromIterator<T>>(
    connection: &Connection,
    query: &str,
    params: impl Params,
    read: impl FnMut(&Row) -> Result<T>,
) -> Result<C> {
    let mut statement = connection.prepare(query)?;
    statement.query_and_then(params, read)?.collect()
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
        Signed::decode(&self.open(sealed)?).map_err(garbled("statements"))
    }

    fn make(&self, transaction: &Transaction, change: &Change) -> Result<()> {
        let key = |node: &NodeId| node.as_bytes().to_vec();
        match change {
            Change::Cleared => transaction.execute_batch(
                "DELETE FROM seen;
                 DELETE FROM stealth_secret;
                 DELETE FROM retired_secret;
                 DELETE FROM limited_secret;
                 DELETE FROM announcement;
                 DELETE FROM statement;
                 DELETE FROM dismissed;
                 DELETE FROM heard;
                 DELETE FROM contact;
                 DELETE FROM learned_address;
                 DELETE FROM relayed_amount;
                 DELETE FROM invite;",
            )?,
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
                    "INSERT INTO stealth_secret
                         (id, number, secret_ciphertext, signed_ciphertext, held_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (id) DO UPDATE SET
                         number = excluded.number,
                         secret_ciphertext = excluded.secret_ciphertext,
                         signed_ciphertext = excluded.signed_ciphertext",
                    params![
                        &held.secret.id().as_bytes()[..],
                        held.number.cast_signed(),
                        self.seal(held.secret.as_bytes())?,
                        signed.transpose()?,
                        millis(SystemTime::now())?,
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
                let query = "SELECT signed_ciphertext FROM limited_secret ORDER BY position";
                let mut before: Vec<Vec<u8>> = rows(transaction, query, [], |row| Ok(row.get(0)?))?;
                // The node doesn't know of those that were passed over, and so
                // can't mean to let go of them.
                before.retain(|sealed| self.open_signed(sealed).is_err());
                let kept = kept.iter().map(|signed| self.seal_signed(signed));
                let kept = kept.collect::<Result<Vec<_>>>()?;
                transaction.execute("DELETE FROM limited_secret", [])?;
                for (position, sealed) in kept.iter().chain(&before).enumerate() {
                    transaction.execute(
                        "INSERT INTO limited_secret (position, signed_ciphertext) VALUES (?1, ?2)",
                        params![number(position as u64)?, sealed],
                    )?;
                }
            }
            Change::Announcement { signed, older } => {
                let older = match older {
                    Older::None => "NULL",
                    Older::Replaced => "announcement.newest",
                    Older::Kept => "announcement.understood",
                };
                transaction.execute(
                    &format!(
                        "INSERT INTO announcement (node, newest) VALUES (?1, ?2)
                         ON CONFLICT (node) DO UPDATE SET
                             newest = excluded.newest,
                             understood = {older}"
                    ),
                    params![key(&signed.statement.signer()), signed.encode()],
                )?;
            }
            Change::Statement(signed) => {
                let id = signed.id();
                let id = &id.as_bytes()[..];
                let query = "SELECT signed_ciphertext FROM statement WHERE id = ?1";
                let held: Option<Vec<u8>> = transaction
                    .query_row(query, [id], |row| row.get(0))
                    .optional()?;
                // One that was passed over can have the same ID, which leaves
                // out the signature.
                if held.is_none_or(|sealed| self.open_signed(&sealed).is_err()) {
                    transaction.execute(
                        "INSERT INTO statement (id, signed_ciphertext) VALUES (?1, ?2)
                         ON CONFLICT (id) DO UPDATE SET
                             signed_ciphertext = excluded.signed_ciphertext",
                        params![id, self.seal_signed(signed)?],
                    )?;
                }
            }
            Change::Dropped(id) => {
                transaction.execute("DELETE FROM statement WHERE id = ?1", [&id.as_bytes()[..]])?;
            }
            Change::Dismissed(node) => {
                transaction.execute(
                    "INSERT INTO dismissed (node) VALUES (?1) ON CONFLICT DO NOTHING",
                    [key(node)],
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
                        serde_json::to_string(&addresses).map_err(garbled("addresses"))?,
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
                let what = forms::happened(what);
                transaction.execute(
                    "INSERT INTO report (at_ms, what, actor) VALUES (?1, ?2, ?3)",
                    params![
                        millis(SystemTime::now())?,
                        serde_json::to_string(&what).map_err(garbled("reports"))?,
                        asked_by.0.as_deref(),
                    ],
                )?;
            }
        }
        Ok(())
    }

    /// Hand over everything saved, as the changes that would lead there from
    /// nothing.
    fn read(&self, take: &mut dyn FnMut(Change)) -> Result<()> {
        let connection = self.store.connection.lock().unwrap();

        let ran = connection.query_row("SELECT ran_ms FROM node", [], |row| row.get(0))?;
        take(Change::Ran(duration(ran)?));

        let query = "SELECT node, counter FROM identity ORDER BY position";
        let identities: Vec<(NodeId, Option<i64>)> = rows(&connection, query, [], |row| {
            Ok((node_id(&row.get::<_, Vec<u8>>(0)?)?, row.get(1)?))
        })?;
        let own: Vec<_> = identities.iter().map(|(node, _)| *node).collect();
        take(Change::Identities(own.clone()));
        for (identity, counter) in identities {
            if let Some(counter) = counter.map(i64::cast_unsigned) {
                take(Change::Counter { identity, counter });
            }
        }

        // One row at a time, so that no more than one statement is held at once.
        let mut each_kept = |query: &str, read: &dyn Fn(&Row) -> Result<Option<Change>>| {
            let mut statement = connection.prepare(query)?;
            for change in statement.query_and_then([], read)? {
                change?.into_iter().for_each(&mut *take);
            }
            Ok::<_, StoreError>(())
        };
        each_kept("SELECT signed FROM seen", &|row| {
            let signed = Table::Seen.read(&row.get::<_, Vec<u8>>(0)?, &own)?;
            Ok(signed.map(Change::Seen))
        })?;
        each_kept(
            "SELECT signed_ciphertext FROM statement ORDER BY number",
            &|row| {
                let encoded = self.open(&row.get::<_, Vec<u8>>(0)?)?;
                let signed = Table::Statement.read(&encoded, &own)?;
                Ok(signed.map(Change::Statement))
            },
        )?;

        // The one that can be acted on goes first, and is then replaced. A node
        // holds the two together, so where one is passed over, both are.
        let query = "SELECT newest, understood FROM announcement";
        let mut statement = connection.prepare(query)?;
        let mut announcements = statement.query([])?;
        while let Some(row) = announcements.next()? {
            let read = |encoded: Vec<u8>| Table::Announcement.read(&encoded, &own);
            let newest = read(row.get(0)?)?;
            let understood = row.get::<_, Option<Vec<u8>>>(1)?.map(read).transpose()?;
            let (Some(newest), None | Some(Some(_))) = (newest, &understood) else {
                continue;
            };
            let mut older = Older::None;
            if let Some(signed) = understood.flatten() {
                take(Change::Announcement { signed, older });
                older = Older::Replaced;
            }
            let signed = newest;
            take(Change::Announcement { signed, older });
        }

        let mut each = |query: &str, read: &dyn Fn(&Row) -> Result<Change>| -> Result<()> {
            let mut statement = connection.prepare(query)?;
            for change in statement.query_and_then([], read)? {
                take(change?);
            }
            Ok(())
        };
        each(
            "SELECT number, secret_ciphertext, signed_ciphertext FROM stealth_secret",
            &|row| {
                let sealed: Option<Vec<u8>> = row.get(2)?;
                let signed = sealed.map(|sealed| {
                    let encoded = self.open(&sealed)?;
                    Table::StealthSecret.read(&encoded, &own)
                });
                // Without its statement it is still accepted, and is no longer
                // passed on.
                Ok(Change::Secret(HeldSecret {
                    number: row.get::<_, i64>(0)?.cast_unsigned(),
                    secret: self.open_secret(&row.get::<_, Vec<u8>>(1)?)?,
                    signed: signed.transpose()?.flatten(),
                }))
            },
        )?;
        each("SELECT id FROM retired_secret", &|row| {
            let id = bytes(&row.get::<_, Vec<u8>>(0)?, "retired secrets")?;
            Ok(Change::Retired(SecretId::from_bytes(id)))
        })?;
        let query = "SELECT signed_ciphertext FROM limited_secret ORDER BY position";
        let limited: Vec<_> = rows(&connection, query, [], |row| {
            let encoded = self.open(&row.get::<_, Vec<u8>>(0)?)?;
            Table::LimitedSecret.read(&encoded, &own)
        })?;
        each("SELECT node FROM dismissed", &|row| {
            let node = node_id(&row.get::<_, Vec<u8>>(0)?)?;
            Ok(Change::Dismissed(node))
        })?;
        each("SELECT node, at_ms, clock_ms FROM heard", &|row| {
            Ok(Change::Heard {
                node: node_id(&row.get::<_, Vec<u8>>(0)?)?,
                heard: Heard {
                    at: duration(row.get(1)?)?,
                    clock: row.get::<_, Option<i64>>(2)?.map(time).transpose()?,
                },
            })
        })?;
        each(
            "SELECT node, addresses, last_connected_ms, idle FROM contact",
            &|row| {
                let addresses: Vec<(SocketAddr, bool)> =
                    serde_json::from_str(&row.get::<_, String>(1)?)
                        .map_err(garbled("addresses"))?;
                Ok(Change::Contact {
                    node: node_id(&row.get::<_, Vec<u8>>(0)?)?,
                    contact: Contact {
                        addresses: addresses
                            .into_iter()
                            .map(|(address, local)| ReachedAddress { address, local })
                            .collect(),
                        last_connected: row.get::<_, Option<i64>>(2)?.map(time).transpose()?,
                        idle: row.get(3)?,
                    },
                })
            },
        )?;
        let query = "SELECT address, at_ms, clock_ms FROM learned_address ORDER BY position";
        let learned = rows(&connection, query, [], |row| {
            let address: String = row.get(0)?;
            Ok(LearnedAddress {
                address: address.parse().map_err(garbled("addresses"))?,
                at: duration(row.get(1)?)?,
                clock: time(row.get(2)?)?,
            })
        })?;
        each(
            "SELECT id, token_ciphertext, secret_ciphertext, host, signer,
                 issued_ms, expires_ms, held_for
             FROM invite",
            &|row| {
                let held_for: Option<Vec<u8>> = row.get(7)?;
                let token = self.open(&row.get::<_, Vec<u8>>(1)?)?;
                Ok(Change::Invite(Invite {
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
                }))
            },
        )?;

        take(Change::LimitedSecrets(
            limited.into_iter().flatten().collect(),
        ));
        take(Change::Learned(learned));
        Ok(())
    }

    fn read_one(&self, connection: &Connection, wanted: &Wanted) -> Result<Option<Signed>> {
        let (query, key) = match wanted.kind {
            Kind::MeshKey => (
                "SELECT signed FROM seen WHERE node = ?1",
                wanted.signer.as_bytes(),
            ),
            Kind::Announcement => (
                "SELECT newest FROM announcement WHERE node = ?1",
                wanted.signer.as_bytes(),
            ),
            Kind::Other => (
                "SELECT signed_ciphertext FROM statement WHERE id = ?1",
                wanted.id.as_bytes(),
            ),
        };
        let mut query = connection.prepare_cached(query)?;
        let held: Option<Vec<u8>> = query.query_row([&key[..]], |row| row.get(0)).optional()?;
        let signed = held.map(|held| match wanted.kind {
            Kind::Other => self.open_signed(&held),
            Kind::MeshKey => Table::Seen.decode(&held).map_err(garbled("statements")),
            Kind::Announcement => Table::Announcement
                .decode(&held)
                .map_err(garbled("statements")),
        });
        // Those kept by their signer may have made way for a later one.
        Ok(signed
            .transpose()?
            .filter(|signed| signed.id() == wanted.id))
    }

    fn open_secret(&self, sealed: &[u8]) -> Result<StealthSecret> {
        let secret = bytes(&self.open(sealed)?, "stealth secrets")?;
        Ok(StealthSecret::from_bytes(secret))
    }
}

/// Every revision there is, since the database is this process's alone and it
/// runs one node at a time. Nothing in it can be news to that node.
const ONLY: Revision = 0;

impl State for Unlocked {
    fn load(&self, take: &mut dyn FnMut(Change)) -> std::result::Result<Revision, StateError> {
        self.read(take).map_err(StateError::load)?;
        Ok(ONLY)
    }

    fn since(
        &self,
        _: Revision,
        _: &mut dyn FnMut(Change),
    ) -> std::result::Result<Since, StateError> {
        Ok(Since::Upto(ONLY))
    }

    fn signed(&self, wanted: &[Wanted]) -> std::result::Result<Vec<Option<Signed>>, StateError> {
        let connection = self.store.connection.lock().unwrap();
        wanted
            .iter()
            .map(|wanted| self.read_one(&connection, wanted))
            .collect::<Result<_>>()
            .map_err(StateError::load)
    }

    // spec: MPRC#mesh-directory-contents
    fn save(
        &self,
        changes: &[Change],
        _: Option<Revision>,
    ) -> std::result::Result<Revision, SaveError> {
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
        Ok(ONLY)
    }
}

fn garbled<E>(what: &'static str) -> impl FnOnce(E) -> StoreError {
    move |_| StoreError::Garbled { what }
}

fn bytes<const N: usize>(held: &[u8], what: &'static str) -> Result<[u8; N]> {
    held.try_into().map_err(garbled(what))
}

fn node_id(held: &[u8]) -> Result<NodeId> {
    bytes(held, "node IDs").map(NodeId::from_bytes)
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
pub(crate) mod tests;
