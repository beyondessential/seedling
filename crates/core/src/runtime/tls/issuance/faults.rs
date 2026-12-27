//! The `cert_issue_failed` fault, held for each hostname the runtime could not
//! issue a certificate for.

use std::collections::{BTreeMap, BTreeSet};

use seedling_protocol::names::AppName;

use crate::runtime::{
    db::{Db, DbHandle},
    faults::{self, FaultKey, FaultMeta, FaultRecord},
};

// spec: FLT#certificate-faults
const KIND: &str = "cert_issue_failed";

/// Why a hostname pinned to `acme` can have no certificate over it.
pub(super) fn no_zone(hostname: &str) -> String {
    format!(
        "{hostname} is to have its certificate over acme, and no DNS provider it may use holds a \
         zone covering it"
    )
}

pub(super) fn no_contact_email(hostname: &str) -> String {
    format!(
        "{hostname} is to have its certificate over acme, and no contact email is configured; set \
         one via /tls/settings/set"
    )
}

fn key(hostname: &str) -> FaultKey {
    FaultKey::new(&AppName::system(), KIND, hostname)
}

fn file(db: &Db, hostname: &str, description: &str) -> rusqlite::Result<bool> {
    faults::file_once(
        db,
        &key(hostname),
        &FaultMeta::resource("hostname", hostname),
        description,
    )
}

pub(super) fn file_issue_failed(db: &DbHandle, hostname: &str, description: &str) {
    let (host, description) = (hostname.to_owned(), description.to_owned());
    if let Err(e) = db.call(move |db| file(db, &host, &description)) {
        tracing::error!(%hostname, error = %e, "cannot file {KIND}");
    }
}

pub(super) fn clear_issue_failed(db: &DbHandle, hostname: &str) {
    let host = hostname.to_owned();
    if let Err(e) = db.call(move |db| faults::clear_fault_by_key(db, &key(&host))) {
        tracing::error!(%hostname, error = %e, "cannot clear {KIND}");
    }
}

/// What a decision says of the fault held for the hostname's certificate.
#[derive(Debug)]
pub(super) struct Standing {
    /// The hostname needs a certificate over ACME DNS-01 or Tailscale.
    pub needed: bool,
    /// It has been issued one since the latest attempt that failed.
    pub issued: bool,
    /// When the certificate serving it was obtained, at the earliest.
    pub obtained: Option<i64>,
    /// A DNS provider it may use holds a zone covering it.
    pub covered: bool,
    /// Why it cannot be issued one as things stand.
    pub held: Option<String>,
}

impl Standing {
    /// Whether a clearing condition of `fault`, held for the hostname, holds.
    fn ends(&self, fault: &FaultRecord) -> bool {
        if !self.needed {
            return true;
        }
        if fault.description != no_zone(&fault.subject) {
            return self.issued;
        }
        // A cover that is undetermined ends nothing, and neither does a
        // certificate the hostname already had when it was found to have no cover.
        self.held.as_ref() != Some(&fault.description)
            && (self.covered
                || self
                    .obtained
                    .is_some_and(|at| at > fault.timestamp.as_second()))
    }
}

/// Bring the faults into line with what the decisions of one tick say of each
/// managed hostname.
///
/// A fault for a failed issuance stands until one succeeds or none is needed.
/// One filed for want of a zone also clears once a provider holds one. A
/// hostname whose fault clears while another is due has that one filed by the
/// next tick, since one tick neither files nor clears what the other does.
// spec: FLT#certificate-faults
// spec: FLT#filing-and-clearing
pub(super) fn sync(db: &Db, now: &BTreeMap<String, Standing>) -> rusqlite::Result<()> {
    let mut active = faults::list_active_faults(db, Some(&AppName::system()))?;
    active.retain(|f| f.kind == KIND);
    for fault in &active {
        if now.get(&fault.subject).is_none_or(|s| s.ends(fault)) {
            faults::clear_fault_by_key(db, &key(&fault.subject))?;
        }
    }
    let active: BTreeSet<&str> = active.iter().map(|f| f.subject.as_str()).collect();
    for (hostname, standing) in now {
        if let Some(description) = &standing.held
            && !active.contains(hostname.as_str())
            && file(db, hostname, description)?
        {
            tracing::error!(%hostname, "{description}");
        }
    }
    Ok(())
}
