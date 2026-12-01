//! The registration the runtime holds while its host is enrolled in Canopy.
//!
//! One row at most, with the device key sealed under the secret key. Every
//! change to it is committed together with everything else the change alters
//! durably, so a restart finds the state either before the change or after it:
//!
//! - **Who writes the row?** [`commit_change`], from the link's serial change
//!   queue alone; and the link's contact flush and the reporting loop's
//!   outcome, each of which names the registration it writes for, so a write
//!   for a registration that has since been replaced lands nowhere.
//! - **Which restart path reads it?** [`load`], once at daemon start, and again
//!   on each report tick while it could not be read.
//! - **What does an abort leave?** Nothing: a change is one transaction, and a
//!   contact or outcome write is a single statement.
//! - **Which test severs memory between the write and the read?** The tests
//!   below load from a database written by an earlier call, with nothing kept
//!   in memory between the two.

use jiff::Timestamp;
use rusqlite::{OptionalExtension as _, params};
use secrecy::SecretString;
use seedling_protocol::canopy::ReportOutcome;

use super::{not_enrolled, seedling_app, unreachable};
use crate::runtime::{
    db::Db,
    faults::{self, FaultKey, FaultMeta},
    secrets::Cipher,
    tls,
};

/// The fault held while the registration cannot be read.
// spec: FLT#reporting-faults
pub const UNREADABLE_FAULT: &str = "canopy_registration_unreadable";

/// What a registration is made of.
// spec: CNPY#registration
#[derive(Clone)]
pub struct Registration {
    pub server_id: String,
    pub device_id: String,
    /// The address of Canopy's API.
    pub api_url: String,
    /// The device key, as a PEM-encoded PKCS #8 private key.
    pub device_key: SecretString,
}

impl std::fmt::Debug for Registration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registration")
            .field("server_id", &self.server_id)
            .field("device_id", &self.device_id)
            .field("api_url", &self.api_url)
            .field("device_key", &"<redacted>")
            .finish()
    }
}

/// The registration as stored, with what has been recorded under it.
#[derive(Debug, Clone)]
pub struct Held {
    /// Local to this host and fresh for each registration, so a write made for
    /// one registration never lands on the one that replaced it.
    pub registration_id: String,
    pub registration: Registration,
    /// When the registration was made.
    pub registered_at: Timestamp,
    /// When Canopy last answered a request made under the registration.
    pub last_contact: Option<Timestamp>,
    /// The outcome of the latest status report made under it.
    pub last_report: Option<ReportOutcome>,
}

/// What reading the registration found.
///
/// Three outcomes rather than an `Option`: a registration that could not be
/// read is not evidence that there is none, and treating it as such would file
/// faults and skip reporting for a host that may well be enrolled.
// spec: CNPY#unreadable-registration
#[derive(Debug)]
pub enum Loaded {
    Enrolled(Box<Held>),
    NotEnrolled,
    /// The row could not be read, or the device key could not be decrypted.
    Unreadable {
        /// Why, for the fault and the log.
        cause: String,
    },
}

// spec: CNPY#registration-storage
// spec: CNPY#unreadable-registration
/// Read the registration.
pub fn load(db: &Db, cipher: &Cipher) -> Loaded {
    match read(db, cipher) {
        Ok(Some(held)) => Loaded::Enrolled(Box::new(held)),
        Ok(None) => Loaded::NotEnrolled,
        Err(cause) => Loaded::Unreadable { cause },
    }
}

/// Whether a registration is stored, readable or not.
pub fn is_stored(db: &Db) -> rusqlite::Result<bool> {
    db.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM canopy_registration)",
        [],
        |r| r.get(0),
    )
}

/// The row as stored, before its timestamps are parsed and its key opened.
struct Row {
    registration_id: String,
    server_id: String,
    device_id: String,
    api_url: String,
    device_key_ciphertext: Vec<u8>,
    registered_at: String,
    last_contact_at: Option<String>,
    report_at: Option<String>,
    report_ok: Option<bool>,
    report_error: Option<String>,
}

fn read(db: &Db, cipher: &Cipher) -> Result<Option<Held>, String> {
    let row = db
        .conn
        .query_row(
            "SELECT registration_id, server_id, device_id, api_url, device_key_ciphertext,
                    registered_at, last_contact_at, report_at, report_ok, report_error
             FROM canopy_registration WHERE singleton = 1",
            [],
            |r| {
                Ok(Row {
                    registration_id: r.get(0)?,
                    server_id: r.get(1)?,
                    device_id: r.get(2)?,
                    api_url: r.get(3)?,
                    device_key_ciphertext: r.get(4)?,
                    registered_at: r.get(5)?,
                    last_contact_at: r.get(6)?,
                    report_at: r.get(7)?,
                    report_ok: r.get(8)?,
                    report_error: r.get(9)?,
                })
            },
        )
        .optional()
        .map_err(|e| format!("the Canopy registration cannot be read: {e}"))?;
    let Some(row) = row else {
        return Ok(None);
    };

    let device_key = cipher.decrypt(&row.device_key_ciphertext).map_err(|e| {
        format!("the Canopy registration's device key cannot be decrypted with the secret key: {e}")
    })?;
    let timestamp = |what: &str, text: &str| {
        text.parse::<Timestamp>()
            .map_err(|e| format!("the Canopy registration's {what} {text:?} cannot be read: {e}"))
    };
    let registered_at = timestamp("registration time", &row.registered_at)?;
    let last_contact = row
        .last_contact_at
        .as_deref()
        .map(|t| timestamp("last contact time", t))
        .transpose()?;
    let last_report = match (row.report_at, row.report_ok) {
        (Some(at), Some(ok)) => Some(ReportOutcome {
            at: timestamp("latest report time", &at)?,
            ok,
            error: if ok {
                None
            } else {
                // A failure recorded without its reason still failed, and the
                // status must carry a reason for it.
                Some(
                    row.report_error
                        .unwrap_or_else(|| "the failure was not recorded".to_owned()),
                )
            },
        }),
        (None, None) => None,
        _ => {
            return Err(
                "the Canopy registration's latest report outcome is half recorded".to_owned(),
            );
        }
    };

    Ok(Some(Held {
        registration_id: row.registration_id,
        registration: Registration {
            server_id: row.server_id,
            device_id: row.device_id,
            api_url: row.api_url,
            device_key,
        },
        registered_at,
        last_contact,
        last_report,
    }))
}

/// A registration ready to be stored: its key already sealed, so the
/// transaction that stores it does no cryptography.
#[derive(Clone)]
pub struct Sealed {
    pub registration_id: String,
    pub server_id: String,
    pub device_id: String,
    pub api_url: String,
    pub device_key_ciphertext: Vec<u8>,
    pub registered_at: Timestamp,
    /// The contact the registration's own making was, for an enrolment.
    pub first_contact: Option<Timestamp>,
}

impl Sealed {
    pub fn new(
        registration: &Registration,
        cipher: &Cipher,
        registered_at: Timestamp,
        first_contact: Option<Timestamp>,
    ) -> Result<Self, crate::runtime::secrets::Error> {
        Ok(Self {
            registration_id: uuid::Uuid::new_v4().to_string(),
            server_id: registration.server_id.clone(),
            device_id: registration.device_id.clone(),
            api_url: registration.api_url.clone(),
            device_key_ciphertext: cipher.encrypt(&registration.device_key)?,
            registered_at,
            first_contact,
        })
    }
}

/// What a committed change discarded.
#[derive(Debug, PartialEq, Eq)]
pub struct Discarded {
    /// The server identifier of the registration discarded, where one was
    /// stored.
    pub server_id: Option<String>,
}

// spec: CNPY#registration-changes
// spec: CNPY#deregistration
// spec: CNPY#new-registration
/// Commit one change: deregister whatever is stored, then store `new` when
/// there is one, together with everything either alters durably.
///
/// Returns what was discarded, or `None` when nothing was stored.
pub fn commit_change(db: &Db, new: Option<&Sealed>) -> rusqlite::Result<Option<Discarded>> {
    db.atomically(|db| {
        let discarded = deregister(db)?;
        if let Some(new) = new {
            register(db, new)?;
        }
        // spec: FLT#reporting-faults
        // An enrolment, import or unenrolment replaces or discards the
        // registration that could not be read.
        faults::clear_fault_by_key(db, &FaultKey::app_wide(&seedling_app(), UNREADABLE_FAULT))?;
        // spec: CNPY#not-enrolled-fault
        not_enrolled::sync(db, new.is_some())?;
        Ok(discarded)
    })
}

/// Discard the stored registration and everything recorded under it.
// spec: CNPY#deregistration
fn deregister(db: &Db) -> rusqlite::Result<Option<Discarded>> {
    // Read on its own, so that a row whose other columns cannot be read is
    // still discarded and still named.
    let server_id: Option<Option<String>> = db
        .conn
        .query_row(
            "SELECT server_id FROM canopy_registration WHERE singleton = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let Some(server_id) = server_id else {
        return Ok(None);
    };
    // The row carries the last contact and the report outcome, so they go
    // with it.
    db.conn.execute("DELETE FROM canopy_registration", [])?;
    for kind in [super::REPORT_FAILED_FAULT, unreachable::FAULT_KIND] {
        faults::clear_fault_by_key(db, &FaultKey::app_wide(&seedling_app(), kind))?;
    }
    // spec: TCAN#registration-changes
    tls::store::discard_canopy_orders(db)?;
    Ok(Some(Discarded { server_id }))
}

// spec: CNPY#new-registration
fn register(db: &Db, new: &Sealed) -> rusqlite::Result<()> {
    db.conn.execute(
        "INSERT INTO canopy_registration
            (singleton, registration_id, server_id, device_id, api_url,
             device_key_ciphertext, registered_at, last_contact_at)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            new.registration_id,
            new.server_id,
            new.device_id,
            new.api_url,
            new.device_key_ciphertext,
            new.registered_at.to_string(),
            new.first_contact.map(|t| t.to_string()),
        ],
    )?;
    Ok(())
}

// spec: CNPY#unreachable-fault
/// Record that Canopy was last contacted at `at` under the registration
/// `registration_id`. Nothing is written once that registration is gone.
pub fn record_contact(db: &Db, registration_id: &str, at: Timestamp) -> rusqlite::Result<()> {
    db.conn.execute(
        "UPDATE canopy_registration SET last_contact_at = ?2 WHERE registration_id = ?1",
        params![registration_id, at.to_string()],
    )?;
    Ok(())
}

// spec: CNR#report-outcome
/// Record the outcome of the latest report made under the registration
/// `registration_id`. Nothing is written once that registration is gone.
pub fn record_report(
    db: &Db,
    registration_id: &str,
    outcome: &ReportOutcome,
) -> rusqlite::Result<()> {
    db.conn.execute(
        "UPDATE canopy_registration SET report_at = ?2, report_ok = ?3, report_error = ?4
         WHERE registration_id = ?1",
        params![
            registration_id,
            outcome.at.to_string(),
            outcome.ok,
            outcome.error,
        ],
    )?;
    Ok(())
}

// spec: CNPY#unreadable-registration
/// Hold [`UNREADABLE_FAULT`], logging it when it is newly filed.
pub fn hold_unreadable(db: &Db, cause: &str) {
    let key = FaultKey::app_wide(&seedling_app(), UNREADABLE_FAULT);
    match faults::file_once(db, &key, &FaultMeta::default(), cause) {
        Ok(true) => tracing::error!("{cause}"),
        Ok(false) => {}
        Err(e) => tracing::error!("cannot file {UNREADABLE_FAULT} ({cause}): {e}"),
    }
}

// spec: FLT#reporting-faults
/// Clear [`UNREADABLE_FAULT`], as when the registration has been read.
pub fn clear_unreadable(db: &Db) {
    if let Err(e) =
        faults::clear_fault_by_key(db, &FaultKey::app_wide(&seedling_app(), UNREADABLE_FAULT))
    {
        tracing::error!("cannot clear {UNREADABLE_FAULT}: {e}");
    }
}

#[cfg(test)]
mod tests;
