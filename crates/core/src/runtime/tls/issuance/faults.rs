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

/// What the decisions of one tick say of the faults held for want of a
/// certificate.
#[derive(Debug, Default)]
pub(super) struct IssueFaults {
    /// The hostnames needing a certificate over ACME DNS-01 or Tailscale.
    pub needing: BTreeSet<String>,
    /// Those that have been issued one since the latest attempt that failed.
    pub issued: BTreeSet<String>,
    /// When the certificate serving a hostname was obtained, at the earliest.
    pub obtained: BTreeMap<String, i64>,
    /// Those a DNS provider they may use holds a zone covering.
    pub covered: BTreeSet<String>,
    /// Those that cannot be issued one as things stand, and why.
    pub held: BTreeMap<String, String>,
}

impl IssueFaults {
    /// Whether a clearing condition of `fault` holds.
    fn over(&self, fault: &FaultRecord) -> bool {
        let hostname = &fault.subject;
        if !self.needing.contains(hostname) {
            return true;
        }
        if fault.description != no_zone(hostname) {
            return self.issued.contains(hostname);
        }
        // A cover that is undetermined ends nothing, and neither does a
        // certificate the hostname already had when it was found to have no cover.
        self.held.get(hostname) != Some(&fault.description)
            && (self.covered.contains(hostname)
                || self
                    .obtained
                    .get(hostname)
                    .is_some_and(|at| *at > fault.timestamp.as_second()))
    }
}

/// Bring the faults into line with the decisions.
///
/// A fault for a failed issuance stands until one succeeds or none is needed.
/// One filed for want of a zone also clears once a provider holds one. A
/// hostname whose fault clears while another is due has that one filed by the
/// next tick, since one tick neither files nor clears what the other does.
// spec: FLT#certificate-faults
// spec: FLT#filing-and-clearing
pub(super) fn sync(db: &Db, now: &IssueFaults) -> rusqlite::Result<()> {
    let mut active = faults::list_active_faults(db, Some(&AppName::system()))?;
    active.retain(|f| f.kind == KIND);
    for fault in active.iter().filter(|f| now.over(f)) {
        faults::clear_fault_by_key(db, &key(&fault.subject))?;
    }
    let active: BTreeSet<&str> = active.iter().map(|f| f.subject.as_str()).collect();
    for (hostname, description) in &now.held {
        if !active.contains(hostname.as_str()) && file(db, hostname, description)? {
            tracing::error!(%hostname, "{description}");
        }
    }
    Ok(())
}
