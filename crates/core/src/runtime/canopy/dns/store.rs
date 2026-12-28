//! The DNS settings and the records of each hostname's name registration.
//!
//! Every read fails rather than defaulting, so a row that cannot be read is
//! never taken for a hostname with nothing recorded, which would withdraw or
//! re-register it on the strength of nothing.

use std::{collections::BTreeMap, net::IpAddr};

use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};

use super::addresses;
use crate::runtime::db::Db;

/// The operator's DNS settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub addresses: Vec<IpAddr>,
    /// `None` when an operator never changed them.
    pub updated_at: Option<Timestamp>,
}

/// A hostname Canopy accepted a registration of.
// spec: CDNS#accepted-name
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub addresses: Vec<IpAddr>,
    pub app_type: Option<String>,
    pub at: i64,
    pub published: bool,
}

/// A registration naming addresses that was sent and whose answer was not read.
// spec: CDNS#records
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sending {
    pub addresses: Vec<IpAddr>,
    pub app_type: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Accepted,
    Refused,
    Unavailable,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Refused => "refused",
            Self::Unavailable => "unavailable",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "accepted" => Self::Accepted,
            "refused" => Self::Refused,
            "unavailable" => Self::Unavailable,
            _ => return None,
        })
    }
}

/// The latest request about a hostname.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub at: i64,
    pub withdrawal: bool,
    pub outcome: Outcome,
    pub reason: Option<String>,
}

/// The wait a refusal set.
// spec: CDNS#answers
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wait {
    pub until: i64,
    /// Set by a refused withdrawal, so it holds back withdrawals only; one set
    /// by a refused registration holds back registrations only.
    pub withdrawal: bool,
}

/// Canopy giving errors other than refusals and failures to make contact.
// spec: CDNS#failure-fault
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failing {
    pub since: i64,
    pub latest: i64,
    pub reason: String,
}

/// Everything recorded about one hostname.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameRecord {
    pub accepted: Option<Accepted>,
    pub sending: Option<Sending>,
    pub last: Option<Attempt>,
    pub wait: Option<Wait>,
    pub failing: Option<Failing>,
}

impl NameRecord {
    /// Whether the hostname counts as accepted for withdrawing: accepted, or
    /// sent at addresses with the answer never read.
    // spec: CDNS#records
    pub fn held(&self) -> bool {
        self.accepted.is_some() || self.sending.is_some()
    }

    /// The application type a withdrawal carries: the latest the hostname was
    /// registered under.
    // spec: CDNS#withdrawing
    pub fn held_type(&self) -> Option<&str> {
        match (&self.sending, &self.accepted) {
            // One sent without a type leaves the name with the application
            // that held it.
            (Some(s), a) => s
                .app_type
                .as_deref()
                .or(a.as_ref().and_then(|a| a.app_type.as_deref())),
            (None, Some(a)) => a.app_type.as_deref(),
            (None, None) => None,
        }
    }
}

fn corrupt(what: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, what.into().into())
}

fn encode_addresses(list: &[IpAddr]) -> String {
    let text: Vec<String> = list.iter().map(ToString::to_string).collect();
    serde_json::to_string(&text).expect("a list of strings serialises")
}

fn decode_addresses(json: &str) -> rusqlite::Result<Vec<IpAddr>> {
    let text: Vec<String> = serde_json::from_str(json)
        .map_err(|e| corrupt(format!("stored DNS addresses are not a list: {e}")))?;
    text.iter()
        .map(|t| {
            t.parse::<IpAddr>()
                .map(addresses::canonical)
                .map_err(|_| corrupt(format!("stored DNS address {t:?} is not an address")))
        })
        .collect()
}

// spec: CDNS#settings
pub fn load_settings(db: &Db) -> rusqlite::Result<Settings> {
    let row: Option<(bool, String, String)> = db
        .conn
        .query_row(
            "SELECT enabled, addresses, updated_at FROM canopy_dns_settings WHERE singleton = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((enabled, addresses, updated_at)) = row else {
        return Ok(Settings::default());
    };
    Ok(Settings {
        enabled,
        addresses: decode_addresses(&addresses)?,
        updated_at: Some(
            updated_at
                .parse()
                .map_err(|e| corrupt(format!("stored DNS settings time: {e}")))?,
        ),
    })
}

/// Why a settings change was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetRefused {
    Addresses(addresses::Refused),
    NeedsAddress,
}

impl std::fmt::Display for SetRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Addresses(refused) => refused.fmt(f),
            Self::NeedsAddress => f.write_str("DNS publishing needs at least one address"),
        }
    }
}

/// Apply an operator's change to the settings, both members together, and
/// say whether anything changed. A change clears every wait a refusal set, in
/// the same write.
// spec: CDNS#settings
// spec: CDNS#answers
// spec: CNPM#changing-dns-settings
pub fn change_settings(
    db: &Db,
    enabled: Option<bool>,
    addresses: Option<&[String]>,
    now: Timestamp,
) -> rusqlite::Result<Result<(Settings, bool), SetRefused>> {
    let tx = db.conn.unchecked_transaction()?;
    let before = load_settings(db)?;
    let addresses = match addresses.map(addresses::parse).transpose() {
        Ok(parsed) => parsed.unwrap_or_else(|| before.addresses.clone()),
        Err(refused) => return Ok(Err(SetRefused::Addresses(refused))),
    };
    let enabled = enabled.unwrap_or(before.enabled);
    // spec: CDNS#addresses
    if enabled && addresses.is_empty() {
        return Ok(Err(SetRefused::NeedsAddress));
    }
    if enabled == before.enabled && addresses == before.addresses {
        return Ok(Ok((before, false)));
    }
    let after = Settings {
        enabled,
        addresses,
        updated_at: Some(now),
    };
    db.conn.execute(
        "INSERT INTO canopy_dns_settings (singleton, enabled, addresses, updated_at)
         VALUES (1, ?1, ?2, ?3)
         ON CONFLICT (singleton) DO UPDATE SET
             enabled = excluded.enabled,
             addresses = excluded.addresses,
             updated_at = excluded.updated_at",
        params![
            after.enabled,
            encode_addresses(&after.addresses),
            now.to_string()
        ],
    )?;
    db.conn.execute(
        "UPDATE canopy_dns_names SET wait_until = NULL, wait_withdrawal = NULL",
        [],
    )?;
    tx.commit()?;
    Ok(Ok((after, true)))
}

/// Clear the wait a refusal set for `hostname`, saying whether there was one.
// spec: CDNS#answers
pub fn clear_wait(db: &Db, hostname: &str) -> rusqlite::Result<bool> {
    let changed = db.conn.execute(
        "UPDATE canopy_dns_names SET wait_until = NULL, wait_withdrawal = NULL
         WHERE hostname = ?1 AND wait_until IS NOT NULL",
        [hostname],
    )?;
    Ok(changed > 0)
}

type RawRow = (
    String,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<bool>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<bool>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<bool>,
    Option<i64>,
    Option<i64>,
    Option<String>,
);

fn decode_row(row: RawRow) -> rusqlite::Result<(String, NameRecord)> {
    let (
        hostname,
        accepted_addresses,
        accepted_type,
        accepted_at,
        published,
        sending_addresses,
        sending_type,
        last_at,
        last_withdrawal,
        last_outcome,
        last_reason,
        wait_until,
        wait_withdrawal,
        failing_since,
        failing_latest,
        failing_reason,
    ) = row;
    let bad = |what: &str| corrupt(format!("the DNS record of {hostname} has {what}"));
    let accepted = match (accepted_addresses, accepted_at, published) {
        (None, None, None) => None,
        (Some(addresses), Some(at), Some(published)) => Some(Accepted {
            addresses: decode_addresses(&addresses)?,
            app_type: accepted_type,
            at,
            published,
        }),
        _ => return Err(bad("a partial accepted name")),
    };
    let sending = match sending_addresses {
        None => None,
        Some(addresses) => Some(Sending {
            addresses: decode_addresses(&addresses)?,
            app_type: sending_type,
        }),
    };
    let last = match (last_at, last_withdrawal, last_outcome) {
        (None, None, None) => None,
        (Some(at), Some(withdrawal), Some(outcome)) => Some(Attempt {
            at,
            withdrawal,
            outcome: Outcome::parse(&outcome).ok_or_else(|| bad("an unknown outcome"))?,
            reason: last_reason,
        }),
        _ => return Err(bad("a partial latest request")),
    };
    let wait = match (wait_until, wait_withdrawal) {
        (None, None) => None,
        (Some(until), Some(withdrawal)) => Some(Wait { until, withdrawal }),
        _ => return Err(bad("a partial wait")),
    };
    let failing = match (failing_since, failing_latest, failing_reason) {
        (None, None, None) => None,
        (Some(since), Some(latest), Some(reason)) => Some(Failing {
            since,
            latest,
            reason,
        }),
        _ => return Err(bad("a partial failure record")),
    };
    Ok((
        hostname,
        NameRecord {
            accepted,
            sending,
            last,
            wait,
            failing,
        },
    ))
}

// spec: CDNS#records
pub fn load_names(db: &Db) -> rusqlite::Result<BTreeMap<String, NameRecord>> {
    let mut stmt = db
        .conn
        .prepare(&format!("{SELECT_NAMES} FROM canopy_dns_names"))?;
    let rows = stmt.query_map([], raw_row)?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (hostname, record) = decode_row(row?)?;
        out.insert(hostname, record);
    }
    Ok(out)
}

/// What is recorded about one hostname, if anything is.
pub fn load_name(db: &Db, hostname: &str) -> rusqlite::Result<Option<NameRecord>> {
    db.conn
        .query_row(
            &format!("{SELECT_NAMES} FROM canopy_dns_names WHERE hostname = ?1"),
            [hostname],
            raw_row,
        )
        .optional()?
        .map(|row| decode_row(row).map(|(_, record)| record))
        .transpose()
}

const SELECT_NAMES: &str = "SELECT hostname, accepted_addresses, accepted_type, accepted_at,
        published, sending_addresses, sending_type, last_at, last_withdrawal, last_outcome,
        last_reason, wait_until, wait_withdrawal, failing_since, failing_latest, failing_reason";

fn raw_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
        r.get(10)?,
        r.get(11)?,
        r.get(12)?,
        r.get(13)?,
        r.get(14)?,
        r.get(15)?,
    ))
}

/// Record, before it is sent, that a registration naming addresses is going
/// out.
// spec: CDNS#records
pub fn record_sending(
    db: &Db,
    hostname: &str,
    addresses: &[IpAddr],
    app_type: Option<&str>,
) -> rusqlite::Result<()> {
    db.conn.execute(
        "INSERT INTO canopy_dns_names (hostname, sending_addresses, sending_type)
         VALUES (?1, ?2, ?3)
         ON CONFLICT (hostname) DO UPDATE SET
             sending_addresses = excluded.sending_addresses,
             sending_type = excluded.sending_type",
        params![hostname, encode_addresses(addresses), app_type],
    )?;
    Ok(())
}

/// What Canopy's answer to a request means for the records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answered {
    /// A registration naming `addresses` under `app_type` was accepted.
    Registered {
        addresses: Vec<IpAddr>,
        app_type: Option<String>,
        published: bool,
    },
    /// A withdrawal was accepted.
    Withdrawn,
    /// The request was refused. `ends_accepted` says whether the refusal also
    /// ends the accepted name.
    Refused {
        withdrawal: bool,
        reason: String,
        ends_accepted: bool,
    },
    /// The request could not be answered. `contact` says whether it was a
    /// failure to make contact.
    Unavailable {
        withdrawal: bool,
        reason: String,
        contact: bool,
    },
}

/// How long a refusal holds back the next request.
// spec: CDNS#answers
pub const REFUSAL_WAIT_SECS: i64 = 60 * 60;

/// Record Canopy's answer to a request about `hostname`.
// spec: CDNS#answers
// spec: CDNS#records
// spec: CDNS#failure-fault
pub fn record_answer(db: &Db, hostname: &str, answer: &Answered, now: i64) -> rusqlite::Result<()> {
    let tx = db.conn.unchecked_transaction()?;
    db.conn.execute(
        "INSERT INTO canopy_dns_names (hostname) VALUES (?1) ON CONFLICT (hostname) DO NOTHING",
        [hostname],
    )?;
    match answer {
        Answered::Registered {
            addresses,
            app_type,
            published,
        } => {
            db.conn.execute(
                "UPDATE canopy_dns_names SET
                     accepted_addresses = ?2,
                     accepted_type = COALESCE(?3, accepted_type), accepted_at = ?4,
                     published = ?5, sending_addresses = NULL, sending_type = NULL,
                     last_at = ?4, last_withdrawal = 0, last_outcome = 'accepted',
                     last_reason = NULL, wait_until = NULL, wait_withdrawal = NULL,
                     failing_since = NULL, failing_latest = NULL, failing_reason = NULL
                 WHERE hostname = ?1",
                params![
                    hostname,
                    encode_addresses(addresses),
                    app_type,
                    now,
                    published
                ],
            )?;
        }
        Answered::Withdrawn => {
            db.conn.execute(
                "UPDATE canopy_dns_names SET
                     accepted_addresses = NULL, accepted_type = NULL, accepted_at = NULL,
                     published = NULL, sending_addresses = NULL, sending_type = NULL,
                     last_at = ?2, last_withdrawal = 1, last_outcome = 'accepted',
                     last_reason = NULL, wait_until = NULL, wait_withdrawal = NULL,
                     failing_since = NULL, failing_latest = NULL, failing_reason = NULL
                 WHERE hostname = ?1",
                params![hostname, now],
            )?;
        }
        Answered::Refused {
            withdrawal,
            reason,
            ends_accepted,
        } => {
            db.conn.execute(
                "UPDATE canopy_dns_names SET
                     sending_addresses = NULL, sending_type = NULL,
                     last_at = ?2, last_withdrawal = ?3, last_outcome = 'refused',
                     last_reason = ?4, wait_until = ?5, wait_withdrawal = ?3,
                     failing_since = NULL, failing_latest = NULL, failing_reason = NULL
                 WHERE hostname = ?1",
                params![hostname, now, withdrawal, reason, now + REFUSAL_WAIT_SECS],
            )?;
            if *ends_accepted {
                db.conn.execute(
                    "UPDATE canopy_dns_names SET
                         accepted_addresses = NULL, accepted_type = NULL,
                         accepted_at = NULL, published = NULL
                     WHERE hostname = ?1",
                    [hostname],
                )?;
            }
        }
        Answered::Unavailable {
            withdrawal,
            reason,
            contact,
        } => {
            db.conn.execute(
                "UPDATE canopy_dns_names SET
                     last_at = ?2, last_withdrawal = ?3, last_outcome = 'unavailable',
                     last_reason = ?4
                 WHERE hostname = ?1",
                params![hostname, now, withdrawal, reason],
            )?;
            if !contact {
                db.conn.execute(
                    "UPDATE canopy_dns_names SET
                         failing_since = COALESCE(failing_since, ?2),
                         failing_latest = ?2, failing_reason = ?3
                     WHERE hostname = ?1",
                    params![hostname, now, reason],
                )?;
            }
        }
    }
    tx.commit()
}

/// Forget the hostnames nothing is left to say about: neither held nor among
/// `keep`.
pub fn prune(db: &Db, keep: &std::collections::BTreeSet<String>) -> rusqlite::Result<()> {
    let keep = serde_json::to_string(keep).expect("hostnames serialise");
    db.conn.execute(
        "DELETE FROM canopy_dns_names
         WHERE accepted_addresses IS NULL AND sending_addresses IS NULL
           AND hostname NOT IN (SELECT value FROM json_each(?1))",
        [keep],
    )?;
    Ok(())
}

/// Discard every record of a name registration, leaving the settings.
// spec: CDNS#registration-changes
pub fn discard_records(db: &Db) -> rusqlite::Result<()> {
    db.conn.execute("DELETE FROM canopy_dns_names", [])?;
    Ok(())
}

#[cfg(test)]
mod tests;
