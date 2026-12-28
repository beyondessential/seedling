//! Database CRUD for TLS provider, certificate, policy, and ACME-account rows.
//!
//! All credential and key material passes through [`Cipher`] at the
//! storage boundary; in-memory representations carry plaintext only when
//! actively in use.

use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};
use secrecy::{ExposeSecret, SecretString};

use super::{
    AcmeAccount, AttemptOutcome, AttemptTrigger, DnsProviderEntry, DnsProviderKind,
    DnsProviderSummary, KeyType, RetryBlockSource, TlsCertAttempt, TlsCertForceRetry,
    TlsCertOrigin, TlsCertRetryBlock, TlsCertState, TlsCertificate, TlsChainRow, TlsPolicyRow,
    TlsSettings,
    chain::{self, Strategy},
    san_index,
};
use crate::runtime::{db::Db, secrets::Cipher};

fn now_secs() -> i64 {
    Timestamp::now().as_second()
}

// ---------------------------------------------------------------------------
// DNS providers
// ---------------------------------------------------------------------------

// spec: TLS#dns-providers
pub fn list_dns_providers(db: &Db) -> rusqlite::Result<Vec<DnsProviderSummary>> {
    let mut stmt = db.conn.prepare(
        "SELECT name, kind, created_at, updated_at, zones FROM tls_dns_providers ORDER BY name",
    )?;
    let rows = stmt
        .query_map([], |row| {
            let kind_str: String = row.get(1)?;
            let zones: Option<String> = row.get(4)?;
            Ok(DnsProviderSummary {
                name: row.get(0)?,
                kind: DnsProviderKind::parse(&kind_str)
                    .ok_or_else(|| rusqlite::Error::InvalidQuery)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                zones: zones
                    .map(|json| serde_json::from_str(&json))
                    .transpose()
                    .map_err(|e| {
                        rusqlite::Error::FromSqlConversionFailure(
                            4,
                            rusqlite::types::Type::Text,
                            Box::new(e),
                        )
                    })?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Keep the zones read from a provider, unless its credentials are no longer
/// the ones they were read under. Returns whether they were kept.
// spec: TLS#dns-providers
pub fn set_dns_provider_zones(
    db: &Db,
    name: &str,
    read_with: &[u8],
    zones: &[String],
) -> rusqlite::Result<bool> {
    let json = serde_json::to_string(zones)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let n = db.conn.execute(
        "UPDATE tls_dns_providers SET zones = ?3, zones_read_at = ?4
         WHERE name = ?1 AND config_ciphertext = ?2",
        params![name, read_with, json, now_secs()],
    )?;
    Ok(n > 0)
}

/// Like [`get_dns_provider`] but returns the encrypted blob without
/// decrypting. Suitable for DB-thread closures that don't hold the cipher.
pub fn get_dns_provider_raw(db: &Db, name: &str) -> rusqlite::Result<Option<DnsProviderRaw>> {
    db.conn
        .query_row(
            "SELECT name, kind, config_ciphertext, created_at, updated_at
             FROM tls_dns_providers WHERE name = ?1",
            [name],
            |row| {
                let kind_str: String = row.get(1)?;
                Ok(DnsProviderRaw {
                    name: row.get(0)?,
                    kind: DnsProviderKind::parse(&kind_str)
                        .ok_or_else(|| rusqlite::Error::InvalidQuery)?,
                    config_ciphertext: row.get(2)?,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                })
            },
        )
        .optional()
}

#[derive(Debug, Clone)]
pub struct DnsProviderRaw {
    pub name: String,
    pub kind: DnsProviderKind,
    pub config_ciphertext: Vec<u8>,
    pub created_at: i64,
    pub updated_at: i64,
}

// spec: TLS#dns-providers
pub fn get_dns_provider(
    db: &Db,
    cipher: &Cipher,
    name: &str,
) -> rusqlite::Result<Option<DnsProviderEntry>> {
    let row = db
        .conn
        .query_row(
            "SELECT name, kind, config_ciphertext, created_at, updated_at
             FROM tls_dns_providers WHERE name = ?1",
            [name],
            |row| {
                let kind_str: String = row.get(1)?;
                let ct: Vec<u8> = row.get(2)?;
                let kind = DnsProviderKind::parse(&kind_str)
                    .ok_or_else(|| rusqlite::Error::InvalidQuery)?;
                let config = cipher
                    .decrypt(&ct)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                Ok(DnsProviderEntry {
                    name: row.get(0)?,
                    kind,
                    config,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

/// Create a provider, or replace the one of the same name.
///
/// The zones read from it stay known only where its kind and credentials are
/// the ones they were read under.
// spec: TLS#dns-providers
pub fn upsert_dns_provider(
    db: &Db,
    cipher: &Cipher,
    name: &str,
    kind: DnsProviderKind,
    config: &SecretString,
) -> rusqlite::Result<()> {
    let ct = cipher
        .encrypt(config)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    db.atomically(|db| {
        let same = get_dns_provider_raw(db, name)?.is_some_and(|held| {
            held.kind == kind
                && cipher
                    .decrypt(&held.config_ciphertext)
                    .is_ok_and(|held| held.expose_secret() == config.expose_secret())
        });
        db.conn.execute(
            "INSERT INTO tls_dns_providers (name, kind, config_ciphertext, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(name) DO UPDATE SET
                 kind = excluded.kind,
                 config_ciphertext = excluded.config_ciphertext,
                 updated_at = excluded.updated_at,
                 zones = CASE WHEN ?5 THEN zones END,
                 zones_read_at = CASE WHEN ?5 THEN zones_read_at END",
            params![name, kind.as_str(), ct, now_secs(), same],
        )?;
        Ok(())
    })
}

// spec: TLS#dns-providers
/// Refused by FK if any policy references this provider.
pub fn delete_dns_provider(db: &Db, name: &str) -> rusqlite::Result<bool> {
    let n = db
        .conn
        .execute("DELETE FROM tls_dns_providers WHERE name = ?1", [name])?;
    Ok(n > 0)
}

// ---------------------------------------------------------------------------
// Policies
// ---------------------------------------------------------------------------

// spec: TLS#policies
pub fn list_policies(db: &Db) -> rusqlite::Result<Vec<TlsPolicyRow>> {
    let mut stmt = db.conn.prepare(
        "SELECT hostname, strategy, dns_provider, updated_at FROM tls_policies ORDER BY hostname",
    )?;
    stmt.query_map([], |row| {
        Ok(TlsPolicyRow {
            hostname: row.get(0)?,
            strategy: strategy_column(row, 1)?,
            dns_provider: row.get(2)?,
            updated_at: row.get(3)?,
        })
    })?
    .collect()
}

/// The policy for exactly `pattern`, ignoring ASCII case.
pub fn get_policy(db: &Db, pattern: &str) -> rusqlite::Result<Option<TlsPolicyRow>> {
    let pattern = pattern.to_ascii_lowercase();
    let policies = list_policies(db)?;
    Ok(policies.into_iter().find(|p| p.hostname == pattern))
}

/// Pin the hostnames `pattern` matches to `strategy`, replacing any policy for
/// the same pattern.
///
/// Cycles under way are left to the next decision: what is recorded names a
/// strategy, and one the new chain does not hold hands over to one it does.
// spec: TLS#policies
pub fn set_policy(
    db: &Db,
    pattern: &str,
    strategy: Strategy,
    dns_provider: Option<&str>,
) -> rusqlite::Result<()> {
    db.conn.execute(
        "INSERT INTO tls_policies (hostname, strategy, dns_provider, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(hostname) DO UPDATE SET
             strategy = excluded.strategy,
             dns_provider = excluded.dns_provider,
             updated_at = excluded.updated_at",
        params![
            pattern.to_ascii_lowercase(),
            strategy.as_str(),
            dns_provider,
            now_secs()
        ],
    )?;
    Ok(())
}

// spec: TLS#policies
pub fn clear_policy(db: &Db, pattern: &str) -> rusqlite::Result<bool> {
    let n = db.conn.execute(
        "DELETE FROM tls_policies WHERE hostname = ?1",
        [pattern.to_ascii_lowercase()],
    )?;
    Ok(n > 0)
}

/// A column holding a [`Strategy`]'s identifier.
fn strategy_column(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Strategy> {
    parse_strategy(index, &row.get::<_, String>(index)?)
}

fn parse_strategy(index: usize, identifier: &str) -> rusqlite::Result<Strategy> {
    Strategy::parse(identifier).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            format!("unknown strategy {identifier:?}").into(),
        )
    })
}

// ---------------------------------------------------------------------------
// Certificates
// ---------------------------------------------------------------------------

/// Every column [`row_to_certificate`] reads, in the order it reads them.
/// Written once so a new column cannot be added to some of the four
/// certificate queries and forgotten in the others, which would shift the
/// positional indices the reader depends on.
const CERT_COLUMNS: &str = "id, hostname, requested_hostnames, state, origin, cert_pem, csr_pem, \
     key_ciphertext, key_type, issuer, not_before, not_after, serial, self_signed, note, \
     acme_account_id, ari_window_start, ari_window_end, ari_polled_at, created_at, updated_at, \
     renews";

/// The fields of a new certificate row. A struct rather than a parameter list
/// because `hostname` and `requested_hostnames` are both hostnames sitting next
/// to each other: passed positionally they are exactly the pair a caller would
/// swap, and telling them apart is the whole point of the second one.
pub struct NewCertificate<'a> {
    /// The row's label, which must be a name the certificate covers; see
    /// [`TlsCertificate::hostname`]. A row inserted before its certificate
    /// exists — a pending CSR — labels itself with the requested name until the
    /// upload replaces it.
    pub hostname: &'a str,
    /// The hostnames a CSR was requested for; see
    /// [`TlsCertificate::requested_hostnames`]. `None` for every other row.
    pub requested_hostnames: Option<&'a [&'a str]>,
    pub state: TlsCertState,
    pub origin: TlsCertOrigin,
    pub cert_pem: Option<&'a str>,
    pub csr_pem: Option<&'a str>,
    pub key_ciphertext: &'a [u8],
    pub key_type: KeyType,
    pub metadata: CertMetadata,
    pub note: Option<&'a str>,
    pub acme_account_id: Option<i64>,
    /// The certificate a CSR renews; see [`TlsCertificate::renews`].
    pub renews: Option<i64>,
}

/// Store a certificate row, indexing its SANs in the same step.
///
/// A PEM whose SANs cannot be read is refused, as [`san_index::index_stored`]
/// explains, and nothing is stored.
// spec: TLS#serving
pub fn insert_certificate(db: &Db, new: NewCertificate<'_>) -> rusqlite::Result<i64> {
    db.atomically(|db| {
        let id = insert_certificate_row(db, &new)?;
        if let Some(pem) = new.cert_pem {
            san_index::index_stored(&db.conn, id, pem)?;
        }
        Ok(id)
    })
}

fn insert_certificate_row(db: &Db, new: &NewCertificate<'_>) -> rusqlite::Result<i64> {
    let now = now_secs();
    let requested = new
        .requested_hostnames
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
    db.conn.execute(
        "INSERT INTO tls_certificates (
            hostname, requested_hostnames, state, origin, cert_pem, csr_pem,
            key_ciphertext, key_type, issuer, not_before, not_after, serial,
            self_signed, note, acme_account_id, created_at, updated_at, renews
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16, ?17)",
        params![
            new.hostname,
            requested,
            new.state.as_str(),
            new.origin.as_str(),
            new.cert_pem,
            new.csr_pem,
            new.key_ciphertext,
            new.key_type.as_str(),
            new.metadata.issuer,
            new.metadata.not_before,
            new.metadata.not_after,
            new.metadata.serial,
            new.metadata.self_signed as i64,
            new.note,
            new.acme_account_id,
            now,
            new.renews,
        ],
    )?;
    Ok(db.conn.last_insert_rowid())
}

#[derive(Debug, Clone, Default)]
pub struct CertMetadata {
    pub issuer: Option<String>,
    pub not_before: Option<i64>,
    pub not_after: Option<i64>,
    pub serial: Option<String>,
    pub self_signed: bool,
}

pub fn get_certificate(db: &Db, id: i64) -> rusqlite::Result<Option<TlsCertificate>> {
    db.conn
        .query_row(
            &format!("SELECT {CERT_COLUMNS} FROM tls_certificates WHERE id = ?1"),
            [id],
            row_to_certificate,
        )
        .optional()
}

/// The active certificates, and those produced by the newest `attempt_limit`
/// attempts whatever their state, newest first.
///
/// The attempts are selected the same way [`list_attempts`] selects them with
/// no hostname, so a caller loading both with the same limit gets every
/// certificate its attempts name. Selected inside the query rather than passed
/// in as ids, so the statement is the same on every call and stays cached.
pub fn list_active_certificates_and_attempted(
    db: &Db,
    attempt_limit: i64,
) -> rusqlite::Result<Vec<TlsCertificate>> {
    let mut stmt = db.conn.prepare_cached(&format!(
        "SELECT {CERT_COLUMNS} FROM tls_certificates
         WHERE state = 'active'
            OR id IN (
                SELECT cert_id FROM (
                    SELECT cert_id FROM tls_cert_attempts ORDER BY id DESC LIMIT ?1
                )
                WHERE cert_id IS NOT NULL
            )
         ORDER BY id DESC"
    ))?;
    stmt.query_map([attempt_limit], row_to_certificate)?
        .collect()
}

pub fn list_certificates(db: &Db) -> rusqlite::Result<Vec<TlsCertificate>> {
    let mut stmt = db.conn.prepare(&format!(
        "SELECT {CERT_COLUMNS} FROM tls_certificates ORDER BY id DESC"
    ))?;
    stmt.query_map([], row_to_certificate)?.collect()
}

/// Returns the active certificate that answers for `hostname`, if any.
///
/// Ranking is [`super::resolve`]'s, shared with the control-plane matcher: an
/// exact SAN beats a wildcard, a CA-issued certificate beats a self-signed
/// one, and only then does the newest win. A row's `hostname` label takes no
/// part in it — there was once an exact-label fast path here, but a label is
/// only a claim about a certificate, and a row whose label outran its
/// certificate was served for a name it could not carry.
///
/// Candidates come from the [SAN index](super::san_index): the certificates
/// naming the hostname or the wildcard over it. Which of the two a candidate
/// matched is all ranking needs of its SAN set, so candidates are ranked
/// without parsing any of them, and a hostname no certificate names costs no
/// parse at all.
///
/// The index is not trusted with the answer. The winner is parsed and ranked
/// again from its own PEM, and served only when that agrees. A candidate whose
/// PEM disagrees has its index entry rewritten from the PEM, and the next one
/// is tried.
///
/// Rows outside their validity window are excluded at either end, but a row
/// with no recorded expiry is kept: unparsed and expired are not the same
/// thing, and treating them alike would stop serving a usable cert.
// spec: TLS#certificate-selection
// spec: TLS#serving
// spec: TLS#coverage
pub fn find_active_for_hostname(
    db: &Db,
    hostname: &str,
) -> rusqlite::Result<Option<TlsCertificate>> {
    let now = now_secs();
    let mut ranked: Vec<_> = san_index::servable_candidates(db, hostname, now)?
        .into_iter()
        .filter_map(|c| {
            let rank = super::resolve::rank(
                &c.sans,
                hostname,
                c.self_issued,
                c.not_after,
                c.created_at,
                c.id,
                now,
            )?;
            Some((rank, c))
        })
        .collect();
    ranked.sort_by(|(a, _), (b, _)| b.cmp(a));

    for (indexed_rank, candidate) in ranked {
        let Some(cert) = get_certificate(db, candidate.id)? else {
            continue;
        };
        let Some(pem) = cert.cert_pem.as_deref() else {
            continue;
        };
        let facts = match super::parse::leaf_facts(pem) {
            Ok(facts) => facts,
            Err(e) => {
                tracing::error!(
                    cert_id = cert.id,
                    error = %e,
                    "SAN index lists a certificate that could not be parsed; indexing it as \
                     covering nothing"
                );
                san_index::repair(db, cert.id, None);
                continue;
            }
        };
        let confirmed = super::resolve::rank(
            &facts.san_dns_names,
            hostname,
            facts.self_issued,
            candidate.not_after,
            candidate.created_at,
            candidate.id,
            now,
        );
        if confirmed == Some(indexed_rank) {
            return Ok(Some(cert));
        }
        tracing::error!(
            cert_id = cert.id,
            hostname,
            "SAN index disagreed with the certificate's own PEM; rewriting its entry"
        );
        san_index::repair(db, cert.id, Some(&facts));
    }
    Ok(None)
}

/// Store a new certificate and retire what it replaces, atomically.
///
/// The write and the retirement are one transaction because they are one
/// decision: a failed supersession must not leave a stored certificate active
/// beside the one it was meant to replace, with the caller told the whole
/// operation failed. That matters more now supersession can fail outright
/// rather than merely retiring nothing — on the ACME path a spurious failure
/// gets the attempt recorded failed and the coordinator re-issuing against the
/// CA, which is a rate limit waiting to happen.
// spec: TLS#supersession
pub fn insert_and_supersede(db: &Db, new: NewCertificate<'_>) -> rusqlite::Result<i64> {
    let tx = db.conn.unchecked_transaction()?;
    let id = insert_certificate(db, new)?;
    supersede_other_active_for_hostname(db, id)?;
    tx.commit()?;
    Ok(id)
}

/// Activate a pending CSR row with the certificate that came back for it, and
/// retire what that certificate replaces.
///
/// `Ok(false)` means the row was no longer `csr_pending` — cancelled, or
/// activated by a concurrent upload — and nothing was written. The caller read
/// the row, decrypted its key and validated the certificate before getting
/// here, all outside any transaction, so the precondition is rechecked as part
/// of the write rather than trusted from that earlier read. Without it a
/// cancellation landing in the window would leave the update matching no rows
/// while the supersession still retired the incumbents, stranding their
/// hostnames and reporting success.
///
/// `created_at` moves to now. The row was created when the CSR was begun, but
/// no certificate existed then, and resolution ranks certificates by when they
/// came into being — a certificate that arrived today must not lose to one
/// stored yesterday because its request predates it.
// spec: TLS#certificate-signing-requests
// spec: TLS#supersession
pub fn activate_pending_csr(
    db: &Db,
    id: i64,
    label: &str,
    cert_pem: &str,
    metadata: &CertMetadata,
) -> rusqlite::Result<bool> {
    let tx = db.conn.unchecked_transaction()?;
    let now = now_secs();
    let updated = tx.execute(
        "UPDATE tls_certificates SET
            hostname = ?1,
            state = 'active',
            cert_pem = ?2,
            issuer = ?3,
            not_before = ?4,
            not_after = ?5,
            serial = ?6,
            self_signed = ?7,
            created_at = ?8,
            updated_at = ?8
         WHERE id = ?9 AND state = 'csr_pending'",
        params![
            label,
            cert_pem,
            metadata.issuer,
            metadata.not_before,
            metadata.not_after,
            metadata.serial,
            metadata.self_signed as i64,
            now,
            id,
        ],
    )?;
    if updated == 0 {
        return Ok(false);
    }
    san_index::index_stored(&db.conn, id, cert_pem)?;
    supersede_other_active_for_hostname(db, id)?;
    tx.commit()?;
    Ok(true)
}

/// What [`cancel_pending_csr`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsrCancel {
    Cancelled,
    NotFound,
    /// The row exists but is no longer awaiting a certificate, so it was left
    /// alone.
    NotPending(TlsCertState),
}

/// Delete a CSR row, provided it is still pending.
///
/// The state is checked in the same step as the deletion. A caller that read
/// the row first and deleted it afterwards would delete whatever the row had
/// become in between — an upload activating it in that window would see its
/// serving certificate deleted by a cancellation that had already been refused
/// in all but name.
// spec: TLS#certificate-signing-requests
pub fn cancel_pending_csr(db: &Db, id: i64) -> rusqlite::Result<CsrCancel> {
    db.atomically(|db| {
        let state: Option<String> = db
            .conn
            .query_row(
                "SELECT state FROM tls_certificates WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(state) = state else {
            return Ok(CsrCancel::NotFound);
        };
        let state = TlsCertState::parse(&state).ok_or(rusqlite::Error::InvalidQuery)?;
        if state != TlsCertState::CsrPending {
            return Ok(CsrCancel::NotPending(state));
        }
        delete_certificate(db, id)?;
        Ok(CsrCancel::Cancelled)
    })
}

/// Whether a certificate can be renewed by a new CSR, per [`renewal_target`].
#[derive(Debug)]
pub enum RenewalTarget {
    Renewable(Box<TlsCertificate>),
    NotFound,
    /// Not an active certificate of an origin the runtime cannot renew by
    /// itself.
    NotRenewable(TlsCertState, TlsCertOrigin),
    /// Already has a renewal pending: the id of that CSR row.
    Pending(i64),
}

/// Look up `id` as the certificate a new CSR would renew.
///
/// Only an active manual upload or CSR-derived certificate is renewed this
/// way; every other origin the runtime renews itself.
// spec: TLS#certificate-signing-requests
pub fn renewal_target(db: &Db, id: i64) -> rusqlite::Result<RenewalTarget> {
    let Some(cert) = get_certificate(db, id)? else {
        return Ok(RenewalTarget::NotFound);
    };
    let renewable_origin = matches!(cert.origin, TlsCertOrigin::Manual | TlsCertOrigin::Csr);
    if cert.state != TlsCertState::Active || !renewable_origin {
        return Ok(RenewalTarget::NotRenewable(cert.state, cert.origin));
    }
    if let Some(pending) = pending_renewal_of(db, id)? {
        return Ok(RenewalTarget::Pending(pending));
    }
    Ok(RenewalTarget::Renewable(Box::new(cert)))
}

/// The pending CSR row renewing certificate `id`, if there is one.
// spec: TLS#certificate-signing-requests
pub fn pending_renewal_of(db: &Db, id: i64) -> rusqlite::Result<Option<i64>> {
    db.conn
        .query_row(
            "SELECT id FROM tls_certificates WHERE renews = ?1 AND state = 'csr_pending'",
            [id],
            |row| row.get(0),
        )
        .optional()
}

/// A non-SQL failure surfaced through `rusqlite::Error`, as the provider
/// accessors in this module already do for cipher failures.
pub(super) fn unreadable(message: String) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(message.into())
}

/// Just the fields supersession compares, for a certificate that might be
/// replaced.
struct Candidate {
    id: i64,
    self_signed: bool,
    cert_pem: Option<String>,
    not_before: Option<i64>,
    not_after: Option<i64>,
}

/// Just the fields supersession compares, so reading the arriving certificate
/// back does not pull its encrypted key and CSR along with it.
struct ArrivingCert {
    hostname: String,
    cert_pem: Option<String>,
    not_before: Option<i64>,
    not_after: Option<i64>,
    self_signed: bool,
    renews: Option<i64>,
}

/// Retire the active certificates that the certificate `keep_id` replaces.
///
/// Replacement is a strict improvement or it does not happen. A candidate is
/// retired only when the arriving certificate is
///
/// - **at least as broad**: it covers every name the candidate serves. Sharing
///   a label says nothing about the rest of a candidate's SAN set — a
///   candidate carrying `[example.com, shop.example.com]` shares its label with
///   an arriving `[example.com, www.example.com]` while serving a name the
///   arriving certificate cannot, and retiring it would leave
///   `shop.example.com` with no active certificate at all.
/// - **at least as serviceable**: the arriving certificate is inside its own
///   validity window and lasts at least as long as the candidate, and is not
///   self-issued unless the candidate already was. The window is checked on
///   both sides: a candidate staged ahead of its own `notBefore` was put there
///   for a cutover, and a shorter-lived arrival replacing a longer-lived
///   incumbent would cost the hostname its TLS at the arrival's expiry.
///   A certificate staged ahead of its `notBefore` is accepted deliberately
///   (see `tls.cert.validation.expired`) and a self-signed one is accepted with
///   an annotation; neither is grounds for retiring a certificate an operator
///   has working. The self-issuance test is issuer DN against subject DN, not
///   a chain built to a trust store — it catches an operator's own
///   self-signed upload, not a certificate from an untrusted CA. This matters most on the CSR path, where the SAN set —
///   and so which certificates become candidates at all — is chosen by the
///   external CA rather than by the operator.
///
/// Candidates are the other active rows sharing the arriving certificate's own
/// label, read from its row rather than passed in — a caller that passed a
/// different string would retire rows under a label the certificate does not
/// carry — and, for a CSR begun as a renewal, the certificate it renews. A candidate whose
/// certificate cannot be read is left alone: being unable to tell what it
/// serves is not the same as knowing the arriving certificate replaces it.
///
/// Returns the number of rows retired.
// spec: TLS#supersession
pub fn supersede_other_active_for_hostname(db: &Db, keep_id: i64) -> rusqlite::Result<usize> {
    // Read the arriving certificate back from the row rather than taking its
    // properties as arguments, so what is compared is what was actually
    // stored.
    //
    // Both failures below mean the same thing — the certificate that was just
    // written cannot be read back — and neither may return `Ok(0)`, which is
    // also what a clean pass that legitimately retired nothing returns. The
    // caller would carry on reporting success while the certificate it
    // replaced stayed active beside it.
    let arriving = db
        .conn
        .query_row(
            "SELECT hostname, cert_pem, not_before, not_after, self_signed, renews
             FROM tls_certificates WHERE id = ?1",
            [keep_id],
            |row| {
                let self_signed: i64 = row.get(4)?;
                Ok(ArrivingCert {
                    hostname: row.get(0)?,
                    cert_pem: row.get(1)?,
                    not_before: row.get(2)?,
                    not_after: row.get(3)?,
                    self_signed: self_signed != 0,
                    renews: row.get(5)?,
                })
            },
        )
        .optional()?;
    let Some(arriving) = arriving else {
        tracing::warn!(
            cert_id = keep_id,
            "certificate vanished before supersession"
        );
        return Err(unreadable(format!(
            "certificate {keep_id} could not be read back for supersession"
        )));
    };
    let arriving_facts = match arriving.cert_pem.as_deref().map(super::parse::leaf_facts) {
        Some(Ok(facts)) => facts,
        Some(Err(e)) => {
            tracing::warn!(
                cert_id = keep_id,
                error = %e,
                "stored certificate could not be parsed; cannot decide what it replaces"
            );
            return Err(unreadable(format!(
                "certificate {keep_id} could not be parsed for supersession: {e}"
            )));
        }
        None => {
            tracing::warn!(
                cert_id = keep_id,
                "certificate has no PEM to supersede with"
            );
            return Err(unreadable(format!(
                "certificate {keep_id} has no stored PEM"
            )));
        }
    };

    let now = now_secs();
    if arriving.not_before.is_some_and(|nb| nb > now)
        || arriving.not_after.is_some_and(|na| na <= now)
    {
        return Ok(0);
    }

    // Only what the decision reads — not every candidate's encrypted key.
    // A renewal also names its predecessor outright, which the CA's choice of
    // primary SAN may have given a label other than its own.
    // spec: TLS#certificate-signing-requests
    let candidates: Vec<Candidate> = {
        let mut stmt = db.conn.prepare_cached(
            "SELECT id, self_signed, cert_pem, not_before, not_after
             FROM tls_certificates
             WHERE (hostname = ?1 OR id = ?3) AND state = 'active' AND id != ?2",
        )?;
        stmt.query_map(
            params![arriving.hostname, keep_id, arriving.renews],
            |row| {
                let self_signed: i64 = row.get(1)?;
                Ok(Candidate {
                    id: row.get(0)?,
                    self_signed: self_signed != 0,
                    cert_pem: row.get(2)?,
                    not_before: row.get(3)?,
                    not_after: row.get(4)?,
                })
            },
        )?
        .collect::<rusqlite::Result<_>>()?
    };

    let mut retired = 0;
    for candidate in candidates {
        // A candidate staged ahead of its own window was put there on purpose
        // for a cutover; retiring it means that cutover never happens and
        // nothing is left to take over.
        if candidate.not_before.is_some_and(|nb| nb > now) {
            continue;
        }
        // Nor does a shorter-lived certificate replace a longer-lived one: the
        // hostname would lose TLS at the arrival's expiry while the
        // certificate that would have covered it sat superseded. Where either
        // expiry is unrecorded the comparison cannot be made, and not knowing
        // is not grounds for retiring anything.
        match (candidate.not_after, arriving.not_after) {
            (Some(candidate_end), Some(arriving_end)) if arriving_end >= candidate_end => {}
            _ => continue,
        }
        let Some(pem) = candidate.cert_pem.as_deref() else {
            tracing::warn!(
                cert_id = candidate.id,
                "active certificate has no stored PEM; leaving it active rather than retiring it"
            );
            continue;
        };
        let candidate_facts = match super::parse::leaf_facts(pem) {
            Ok(facts) => facts,
            Err(e) => {
                tracing::warn!(
                    cert_id = candidate.id,
                    error = %e,
                    "stored certificate could not be parsed; leaving it active rather than \
                     retiring it"
                );
                continue;
            }
        };
        // `all` over an empty set is vacuously true, which would retire a
        // candidate on the strength of a SAN set that was never read. The
        // decision is only ever made from names actually found.
        // Self-issuance from the certificates themselves. The stored column
        // holds whatever formula was current when the row was written, and a
        // row predating the correction reports a self-signed leaf as not
        // self-issued — which would clear this very guard.
        if arriving_facts.self_issued && !candidate_facts.self_issued {
            continue;
        }
        let served = &candidate_facts.san_dns_names;
        if served.is_empty()
            || !served
                .iter()
                .all(|name| super::parse::san_covers(&arriving_facts.san_dns_names, name))
        {
            continue;
        }
        retired += db.conn.execute(
            "UPDATE tls_certificates SET state = 'superseded', updated_at = ?1 WHERE id = ?2",
            params![now, candidate.id],
        )?;
    }
    Ok(retired)
}

pub fn delete_certificate(db: &Db, id: i64) -> rusqlite::Result<bool> {
    db.atomically(|db| {
        let n = db
            .conn
            .execute("DELETE FROM tls_certificates WHERE id = ?1", [id])?;
        // A recorded chain position for a certificate that no longer exists
        // would go on steering a hostname by an expiry nothing holds. Cleared
        // through `clear_chain_row`, so an order one of them carried is closed
        // rather than left open for ever.
        let orphaned: Vec<String> = {
            let mut stmt = db
                .conn
                .prepare("SELECT hostname FROM tls_chain_state WHERE replacing_cert_id = ?1")?;
            let rows = stmt.query_map([id], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for hostname in orphaned {
            clear_chain_row(db, &hostname)?;
        }
        Ok(n > 0)
    })
}

/// Decode a stored requested-hostname set. A value that will not decode is an
/// error rather than no request: the row was written with one, and reading it
/// as absent would report a CSR's request as never having been made.
fn requested_hostnames_from(raw: Option<String>) -> rusqlite::Result<Option<Vec<String>>> {
    raw.map(|json| {
        serde_json::from_str(&json).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, e.into())
        })
    })
    .transpose()
}

/// Reads the columns of [`CERT_COLUMNS`], positionally and in that order.
fn row_to_certificate(row: &rusqlite::Row<'_>) -> rusqlite::Result<TlsCertificate> {
    let state_str: String = row.get(3)?;
    let origin_str: String = row.get(4)?;
    let key_type_str: String = row.get(8)?;
    let self_signed_int: i64 = row.get(13)?;
    Ok(TlsCertificate {
        id: row.get(0)?,
        hostname: row.get(1)?,
        requested_hostnames: requested_hostnames_from(row.get(2)?)?,
        state: TlsCertState::parse(&state_str).ok_or(rusqlite::Error::InvalidQuery)?,
        origin: TlsCertOrigin::parse(&origin_str).ok_or(rusqlite::Error::InvalidQuery)?,
        cert_pem: row.get(5)?,
        csr_pem: row.get(6)?,
        key_ciphertext: row.get(7)?,
        key_type: KeyType::parse(&key_type_str).ok_or(rusqlite::Error::InvalidQuery)?,
        issuer: row.get(9)?,
        not_before: row.get(10)?,
        not_after: row.get(11)?,
        serial: row.get(12)?,
        self_signed: self_signed_int != 0,
        note: row.get(14)?,
        acme_account_id: row.get(15)?,
        ari_window_start: row.get(16)?,
        ari_window_end: row.get(17)?,
        ari_polled_at: row.get(18)?,
        created_at: row.get(19)?,
        updated_at: row.get(20)?,
        renews: row.get(21)?,
    })
}

/// Update the ARI suggested-renewal window for a cert. `polled_at` is the
/// time the data was fetched from the CA, which the renewal task uses to
/// decide when to re-poll.
// spec: TLS#renewal
pub fn update_ari_window(
    db: &Db,
    id: i64,
    window_start: i64,
    window_end: i64,
    polled_at: i64,
    next_poll_at: i64,
) -> rusqlite::Result<()> {
    db.conn.execute(
        "UPDATE tls_certificates SET
            ari_window_start = ?1,
            ari_window_end   = ?2,
            ari_polled_at    = ?3,
            ari_next_poll_at = ?4,
            updated_at       = ?3
         WHERE id = ?5",
        params![window_start, window_end, polled_at, next_poll_at, id],
    )?;
    Ok(())
}

/// Put off a certificate's next renewal-information fetch to `next_poll_at`,
/// keeping the window it holds.
// spec: TLS#renewal
pub fn defer_ari_poll(db: &Db, id: i64, next_poll_at: i64) -> rusqlite::Result<()> {
    db.conn.execute(
        "UPDATE tls_certificates SET ari_next_poll_at = ?1 WHERE id = ?2",
        params![next_poll_at, id],
    )?;
    Ok(())
}

/// A certificate whose renewal information is in use, with what fetching it
/// again needs.
#[derive(Debug, Clone)]
pub struct AriPoll {
    pub cert_id: i64,
    pub chain_pem: String,
    pub acme_account_id: i64,
    pub next_poll_at: i64,
}

/// Every certificate whose renewal information is in use: an active ACME
/// certificate, not yet expired, whose information has been fetched once.
/// Ordered by when each is next due.
// spec: TLS#renewal
pub fn ari_polls(db: &Db, now: i64) -> rusqlite::Result<Vec<AriPoll>> {
    let mut stmt = db.conn.prepare(
        "SELECT id, cert_pem, acme_account_id, ari_next_poll_at
           FROM tls_certificates
          WHERE state = 'active' AND origin = 'acme_dns'
            AND ari_polled_at IS NOT NULL AND ari_next_poll_at IS NOT NULL
            AND acme_account_id IS NOT NULL AND cert_pem IS NOT NULL
            AND not_after > ?1
          ORDER BY ari_next_poll_at",
    )?;
    stmt.query_map([now], |row| {
        Ok(AriPoll {
            cert_id: row.get(0)?,
            chain_pem: row.get(1)?,
            acme_account_id: row.get(2)?,
            next_poll_at: row.get(3)?,
        })
    })?
    .collect()
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

// spec: TLS#acme-accounts-and-settings
pub fn get_settings(db: &Db) -> rusqlite::Result<TlsSettings> {
    db.conn.query_row(
        "SELECT contact_email, cert_profile, updated_at FROM tls_settings WHERE singleton = 1",
        [],
        |row| {
            // Stored empty string normalises to None so callers don't
            // have to differentiate "explicitly cleared" from "never set".
            let raw_profile: Option<String> = row.get(1)?;
            let cert_profile = raw_profile.filter(|s| !s.is_empty());
            Ok(TlsSettings {
                contact_email: row.get(0)?,
                cert_profile,
                updated_at: row.get(2)?,
            })
        },
    )
}

// spec: TLS#acme-accounts-and-settings
pub fn set_contact_email(db: &Db, email: &str) -> rusqlite::Result<()> {
    let now = now_secs();
    db.conn.execute(
        "UPDATE tls_settings SET contact_email = ?1, updated_at = ?2 WHERE singleton = 1",
        params![email, now],
    )?;
    Ok(())
}

// spec: TLS#acme-accounts-and-settings
pub fn set_cert_profile(db: &Db, profile: Option<&str>) -> rusqlite::Result<()> {
    let now = now_secs();
    let stored = profile.map(str::trim).filter(|s| !s.is_empty());
    db.conn.execute(
        "UPDATE tls_settings SET cert_profile = ?1, updated_at = ?2 WHERE singleton = 1",
        params![stored, now],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// ACME accounts
// ---------------------------------------------------------------------------

// spec: TLS#acme-accounts-and-settings
pub fn get_acme_account(
    db: &Db,
    directory_url: &str,
    contact_email: &str,
) -> rusqlite::Result<Option<AcmeAccount>> {
    db.conn
        .query_row(
            "SELECT id, directory_url, contact_email, account_url,
                    account_key_ciphertext, created_at, updated_at
             FROM tls_acme_accounts
             WHERE directory_url = ?1 AND contact_email = ?2",
            params![directory_url, contact_email],
            row_to_acme_account,
        )
        .optional()
}

// spec: TLS#acme-accounts-and-settings
/// Look up the persisted account for an ACME directory regardless of the
/// stored contact email. Used by the load-or-create path so that a
/// changed contact email reuses the same account (with a follow-up
/// `update_contacts` call) instead of registering a fresh one.
///
/// If a database somehow holds more than one row for the same directory
/// (a leftover from when the schema keyed on `(directory, email)` and
/// the email was changed), the most-recently-updated row wins.
pub fn get_acme_account_for_directory(
    db: &Db,
    directory_url: &str,
) -> rusqlite::Result<Option<AcmeAccount>> {
    db.conn
        .query_row(
            "SELECT id, directory_url, contact_email, account_url,
                    account_key_ciphertext, created_at, updated_at
             FROM tls_acme_accounts
             WHERE directory_url = ?1
             ORDER BY updated_at DESC, id DESC
             LIMIT 1",
            params![directory_url],
            row_to_acme_account,
        )
        .optional()
}

// spec: TLS#acme-accounts-and-settings
/// Update the persisted contact email for an existing account row, after
/// the directory has accepted a `update_contacts` call.
pub fn set_acme_account_contact_email(
    db: &Db,
    id: i64,
    contact_email: &str,
) -> rusqlite::Result<()> {
    let now = now_secs();
    db.conn.execute(
        "UPDATE tls_acme_accounts
         SET contact_email = ?1, updated_at = ?2
         WHERE id = ?3",
        params![contact_email, now, id],
    )?;
    Ok(())
}

pub fn get_acme_account_by_id(db: &Db, id: i64) -> rusqlite::Result<Option<AcmeAccount>> {
    db.conn
        .query_row(
            "SELECT id, directory_url, contact_email, account_url,
                    account_key_ciphertext, created_at, updated_at
             FROM tls_acme_accounts WHERE id = ?1",
            [id],
            row_to_acme_account,
        )
        .optional()
}

// spec: TLS#acme-accounts-and-settings
pub fn insert_acme_account(
    db: &Db,
    cipher: &Cipher,
    directory_url: &str,
    contact_email: &str,
    account_url: &str,
    account_key_pem: &SecretString,
) -> rusqlite::Result<i64> {
    let ct = cipher
        .encrypt(account_key_pem)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    insert_acme_account_raw(db, directory_url, contact_email, account_url, &ct)
}

/// Variant of [`insert_acme_account`] that takes pre-encrypted ciphertext.
/// Use this in DB-thread closures that don't carry a [`Cipher`].
pub fn insert_acme_account_raw(
    db: &Db,
    directory_url: &str,
    contact_email: &str,
    account_url: &str,
    account_key_ciphertext: &[u8],
) -> rusqlite::Result<i64> {
    let now = now_secs();
    db.conn.execute(
        "INSERT INTO tls_acme_accounts
            (directory_url, contact_email, account_key_ciphertext,
             account_url, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        params![
            directory_url,
            contact_email,
            account_key_ciphertext,
            account_url,
            now
        ],
    )?;
    Ok(db.conn.last_insert_rowid())
}

pub fn decrypt_acme_account_key(
    cipher: &Cipher,
    account: &AcmeAccount,
) -> Result<SecretString, crate::runtime::secrets::Error> {
    cipher.decrypt(&account.account_key_ciphertext)
}

fn row_to_acme_account(row: &rusqlite::Row<'_>) -> rusqlite::Result<AcmeAccount> {
    Ok(AcmeAccount {
        id: row.get(0)?,
        directory_url: row.get(1)?,
        contact_email: row.get(2)?,
        account_url: row.get(3)?,
        account_key_ciphertext: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

// ---------------------------------------------------------------------------
// Cert attempts log
// ---------------------------------------------------------------------------

// spec: TLS#attempt-log
pub fn insert_attempt(
    db: &Db,
    hostname: &str,
    strategy: Strategy,
    triggered_by: AttemptTrigger,
) -> rusqlite::Result<i64> {
    let now = now_secs();
    db.conn.execute(
        "INSERT INTO tls_cert_attempts (hostname, strategy, triggered_by, started_at, outcome)
         VALUES (?1, ?2, ?3, ?4, 'pending')",
        params![hostname, strategy.as_str(), triggered_by.as_str(), now],
    )?;
    Ok(db.conn.last_insert_rowid())
}

// spec: TLS#attempt-log
pub fn finalize_attempt(
    db: &Db,
    id: i64,
    outcome: AttemptOutcome,
    cert_id: Option<i64>,
    error: Option<&str>,
) -> rusqlite::Result<()> {
    let now = now_secs();
    db.conn.execute(
        "UPDATE tls_cert_attempts SET
            outcome     = ?1,
            cert_id     = ?2,
            error       = ?3,
            finished_at = ?4
         WHERE id = ?5",
        params![outcome.as_str(), cert_id, error, now, id],
    )?;
    Ok(())
}

/// Close as `failure` every attempt left `pending` by a runtime that stopped,
/// other than one recording an open Canopy order, which the order's own answer
/// closes. Returns how many were closed.
///
/// For a hostname with an order open, the newest pending attempt at Canopy is
/// that order's; any other belonged to an issuance that cannot still be running.
// spec: TLS#attempt-log
pub fn close_interrupted_attempts(db: &Db) -> rusqlite::Result<usize> {
    let now = now_secs();
    db.conn.execute(
        "UPDATE tls_cert_attempts SET
            outcome     = 'failure',
            error       = 'interrupted by a runtime restart',
            finished_at = ?1
         WHERE outcome = 'pending'
           AND NOT (
               hostname IN (SELECT hostname FROM tls_chain_state
                            WHERE open_order_since IS NOT NULL)
               AND id = (SELECT MAX(later.id) FROM tls_cert_attempts later
                         WHERE later.hostname = tls_cert_attempts.hostname
                           AND (later.strategy IS NULL OR later.strategy = 'canopy')
                           AND later.outcome = 'pending')
           )",
        [now],
    )
}

/// The attempt recording the Canopy order open for `hostname`, if the log has one.
///
/// Another strategy can be making an attempt of its own meanwhile, which the
/// order's answer must not close. An attempt that names no strategy was made
/// before that was recorded.
// spec: TCAN#attempt-log-entries
pub fn open_order_attempt(db: &Db, hostname: &str) -> rusqlite::Result<Option<i64>> {
    db.conn
        .query_row(
            "SELECT id FROM tls_cert_attempts
             WHERE hostname = ?1 AND outcome = 'pending'
               AND (strategy IS NULL OR strategy = 'canopy')
             ORDER BY id DESC LIMIT 1",
            [hostname],
            |r| r.get(0),
        )
        .optional()
}

/// List recent attempts. When `hostname` is `Some`, scopes to that
/// hostname; otherwise returns all attempts. Newest first.
pub fn list_attempts(
    db: &Db,
    hostname: Option<&str>,
    limit: i64,
) -> rusqlite::Result<Vec<TlsCertAttempt>> {
    let (sql, params) = if let Some(host) = hostname {
        (
            "SELECT id, hostname, triggered_by, started_at, finished_at, outcome, cert_id, error,
                    strategy
             FROM tls_cert_attempts
             WHERE hostname = ?1
             ORDER BY id DESC LIMIT ?2"
                .to_owned(),
            rusqlite::params_from_iter::<Vec<Box<dyn rusqlite::ToSql>>>(vec![
                Box::new(host.to_owned()),
                Box::new(limit),
            ]),
        )
    } else {
        (
            "SELECT id, hostname, triggered_by, started_at, finished_at, outcome, cert_id, error,
                    strategy
             FROM tls_cert_attempts
             ORDER BY id DESC LIMIT ?1"
                .to_owned(),
            rusqlite::params_from_iter::<Vec<Box<dyn rusqlite::ToSql>>>(vec![Box::new(limit)]),
        )
    };
    let mut stmt = db.conn.prepare(&sql)?;
    let rows = stmt
        .query_map(params, |row| {
            let trig: String = row.get(2)?;
            let outc: String = row.get(5)?;
            Ok(TlsCertAttempt {
                id: row.get(0)?,
                hostname: row.get(1)?,
                triggered_by: AttemptTrigger::parse(&trig).ok_or(rusqlite::Error::InvalidQuery)?,
                started_at: row.get(3)?,
                finished_at: row.get(4)?,
                outcome: AttemptOutcome::parse(&outc).ok_or(rusqlite::Error::InvalidQuery)?,
                cert_id: row.get(6)?,
                error: row.get(7)?,
                strategy: row
                    .get::<_, Option<String>>(8)?
                    .map(|identifier| parse_strategy(8, &identifier))
                    .transpose()?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Retry blocks
// ---------------------------------------------------------------------------

// spec: TLS#retry-blocks-and-retries
pub fn set_retry_block(
    db: &Db,
    hostname: &str,
    set_by: RetryBlockSource,
    reason: Option<&str>,
) -> rusqlite::Result<()> {
    let now = now_secs();
    db.conn.execute(
        "INSERT INTO tls_cert_retry_blocks (hostname, set_at, set_by, reason)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(hostname) DO UPDATE SET
             set_at = excluded.set_at,
             set_by = excluded.set_by,
             reason = excluded.reason",
        params![hostname, now, set_by.as_str(), reason],
    )?;
    Ok(())
}

// spec: TLS#retry-blocks-and-retries
pub fn clear_retry_block(db: &Db, hostname: &str) -> rusqlite::Result<bool> {
    let n = db.conn.execute(
        "DELETE FROM tls_cert_retry_blocks WHERE hostname = ?1",
        [hostname],
    )?;
    Ok(n > 0)
}

pub fn is_retry_blocked(db: &Db, hostname: &str) -> rusqlite::Result<bool> {
    let n: i64 = db.conn.query_row(
        "SELECT COUNT(*) FROM tls_cert_retry_blocks WHERE hostname = ?1",
        [hostname],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

pub fn list_retry_blocks(db: &Db) -> rusqlite::Result<Vec<TlsCertRetryBlock>> {
    let mut stmt = db.conn.prepare(
        "SELECT hostname, set_at, set_by, reason
         FROM tls_cert_retry_blocks ORDER BY hostname",
    )?;
    let rows = stmt
        .query_map([], |row| {
            let set_by_str: String = row.get(2)?;
            Ok(TlsCertRetryBlock {
                hostname: row.get(0)?,
                set_at: row.get(1)?,
                set_by: RetryBlockSource::parse(&set_by_str)
                    .ok_or(rusqlite::Error::InvalidQuery)?,
                reason: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Force-retry signal
// ---------------------------------------------------------------------------

// spec: TLS#retry-blocks-and-retries
pub fn set_force_retry(db: &Db, hostname: &str) -> rusqlite::Result<()> {
    let now = now_secs();
    db.conn.execute(
        "INSERT INTO tls_cert_force_retry (hostname, requested_at)
         VALUES (?1, ?2)
         ON CONFLICT(hostname) DO UPDATE SET requested_at = excluded.requested_at",
        params![hostname, now],
    )?;
    Ok(())
}

/// Return whether `hostname` has a force-retry row, atomically deleting it.
/// The reconciler calls this at the start of an issuance run so a single
/// retry request is consumed exactly once even if multiple ticks race.
// spec: TLS#retry-blocks-and-retries
pub fn take_force_retry(db: &Db, hostname: &str) -> rusqlite::Result<bool> {
    let n = db.conn.execute(
        "DELETE FROM tls_cert_force_retry WHERE hostname = ?1",
        [hostname],
    )?;
    Ok(n > 0)
}

pub fn list_force_retries(db: &Db) -> rusqlite::Result<Vec<TlsCertForceRetry>> {
    let mut stmt = db
        .conn
        .prepare("SELECT hostname, requested_at FROM tls_cert_force_retry ORDER BY hostname")?;
    let rows = stmt
        .query_map([], |row| {
            Ok(TlsCertForceRetry {
                hostname: row.get(0)?,
                requested_at: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Strategy chain position
// ---------------------------------------------------------------------------

const CHAIN_COLUMNS: &str = "hostname, replacing_cert_id, replacing_not_after, strategy, strategy_since, \
     open_order_since, last_error, updated_at, retry_not_before, csr_rejected";

/// Reads the columns of [`CHAIN_COLUMNS`], positionally and in that order.
fn row_to_chain(row: &rusqlite::Row<'_>) -> rusqlite::Result<TlsChainRow> {
    Ok(TlsChainRow {
        hostname: row.get(0)?,
        row: chain::Row {
            identity: chain::Identity {
                cert_id: row.get(1)?,
                not_after: row.get(2)?,
            },
            strategy: strategy_column(row, 3)?,
            since: row.get(4)?,
            open_order_since: row.get(5)?,
            retry_not_before: row.get(8)?,
        },
        last_error: row.get(6)?,
        csr_rejected: row.get(9)?,
        updated_at: row.get(7)?,
    })
}

/// Every hostname with a recorded chain position.
// spec: CHAIN#fall-through
pub fn list_chain_rows(db: &Db) -> rusqlite::Result<Vec<TlsChainRow>> {
    let mut stmt = db.conn.prepare(&format!(
        "SELECT {CHAIN_COLUMNS} FROM tls_chain_state ORDER BY hostname"
    ))?;
    stmt.query_map([], row_to_chain)?.collect()
}

/// The recorded position of one hostname, by its key.
pub fn get_chain_row(db: &Db, hostname: &str) -> rusqlite::Result<Option<TlsChainRow>> {
    db.conn
        .query_row(
            &format!("SELECT {CHAIN_COLUMNS} FROM tls_chain_state WHERE hostname = ?1"),
            [hostname],
            row_to_chain,
        )
        .optional()
}

/// Record a hostname's chain position, replacing whatever was recorded. The
/// position is recorded as not holding a rejected signing request, which
/// [`set_csr_rejected`] records after it.
// spec: CHAIN#fall-through
pub fn put_chain_row(
    db: &Db,
    hostname: &str,
    row: &chain::Row,
    last_error: Option<&str>,
) -> rusqlite::Result<()> {
    db.conn.execute(
        "INSERT INTO tls_chain_state
            (hostname, replacing_cert_id, replacing_not_after, strategy, strategy_since,
             open_order_since, last_error, updated_at, retry_not_before, csr_rejected)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0)
         ON CONFLICT(hostname) DO UPDATE SET
             replacing_cert_id = excluded.replacing_cert_id,
             replacing_not_after = excluded.replacing_not_after,
             strategy = excluded.strategy,
             strategy_since = excluded.strategy_since,
             open_order_since = excluded.open_order_since,
             last_error = excluded.last_error,
             updated_at = excluded.updated_at,
             retry_not_before = excluded.retry_not_before,
             csr_rejected = 0",
        params![
            hostname,
            row.identity.cert_id,
            row.identity.not_after,
            row.strategy.as_str(),
            row.since,
            row.open_order_since,
            last_error,
            now_secs(),
            row.retry_not_before,
        ],
    )?;
    Ok(())
}

/// Record that the last answer Canopy gave for the hostname rejected the
/// runtime's signing request, against the position [`put_chain_row`] just
/// recorded.
// spec: TCAN#faults
pub fn set_csr_rejected(db: &Db, hostname: &str) -> rusqlite::Result<()> {
    db.conn.execute(
        "UPDATE tls_chain_state SET csr_rejected = 1 WHERE hostname = ?1",
        [hostname],
    )?;
    Ok(())
}

/// Record where a cycle that has a certificate to replace has got to.
///
/// What the Canopy engine recorded for the same certificate stands: a refusal,
/// a failed order, an open one. A row for another certificate is replaced, and
/// an order open under it goes on being one, since Canopy is asked about the
/// hostname and not about the certificate.
// spec: CHAIN#cycles
pub fn record_position(
    db: &Db,
    hostname: &str,
    identity: chain::Identity,
    strategy: Strategy,
    since: i64,
) -> rusqlite::Result<()> {
    db.conn.execute(
        "INSERT INTO tls_chain_state
            (hostname, replacing_cert_id, replacing_not_after, strategy, strategy_since,
             updated_at, csr_rejected)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)
         ON CONFLICT(hostname) DO UPDATE SET
             last_error = CASE WHEN replacing_cert_id IS excluded.replacing_cert_id
                                AND replacing_not_after IS excluded.replacing_not_after
                               THEN last_error END,
             retry_not_before = CASE WHEN replacing_cert_id IS excluded.replacing_cert_id
                                      AND replacing_not_after IS excluded.replacing_not_after
                                     THEN retry_not_before END,
             csr_rejected = CASE WHEN replacing_cert_id IS excluded.replacing_cert_id
                                  AND replacing_not_after IS excluded.replacing_not_after
                                 THEN csr_rejected ELSE 0 END,
             replacing_cert_id = excluded.replacing_cert_id,
             replacing_not_after = excluded.replacing_not_after,
             strategy = excluded.strategy,
             strategy_since = excluded.strategy_since,
             updated_at = excluded.updated_at",
        params![
            hostname,
            identity.cert_id,
            identity.not_after,
            strategy.as_str(),
            since,
            now_secs(),
        ],
    )?;
    Ok(())
}

/// The error a Canopy order's attempt closes with when Canopy leaves the
/// hostname's chain before answering it.
// spec: TCAN#attempt-log-entries
pub const LEFT_THE_CHAIN: &str = "Canopy left the hostname's chain before the order was answered";

/// Discard a hostname's open Canopy order, keeping the rest of its position,
/// and close the order's attempt in the same transaction. Returns whether an
/// order was open.
// spec: CHAIN#fall-through
pub fn discard_canopy_order(db: &Db, hostname: &str) -> rusqlite::Result<bool> {
    db.atomically(|db| {
        let n = db.conn.execute(
            "UPDATE tls_chain_state SET open_order_since = NULL, updated_at = ?2
             WHERE hostname = ?1 AND open_order_since IS NOT NULL",
            params![hostname, now_secs()],
        )?;
        if n > 0 {
            close_order_attempt(db, hostname)?;
        }
        Ok(n > 0)
    })
}

/// Close the attempt recording a hostname's Canopy order, if one is open.
///
/// Whether one is open is asked of the log and not of the position, so one left
/// pending here would never be closed by anything, and the next order for the
/// hostname would have its outcome booked against it.
fn close_order_attempt(db: &Db, hostname: &str) -> rusqlite::Result<()> {
    if let Some(id) = open_order_attempt(db, hostname)? {
        finalize_attempt(db, id, AttemptOutcome::Failure, None, Some(LEFT_THE_CHAIN))?;
    }
    Ok(())
}

/// Forget a hostname's chain position, because the cycle it recorded is over.
///
/// An order the row carried is closed in the same transaction.
// spec: TCAN#attempt-log-entries
pub fn clear_chain_row(db: &Db, hostname: &str) -> rusqlite::Result<bool> {
    db.atomically(|db| {
        if get_chain_row(db, hostname)?.is_some_and(|r| r.row.open_order_since.is_some()) {
            close_order_attempt(db, hostname)?;
        }
        let n = db.conn.execute(
            "DELETE FROM tls_chain_state WHERE hostname = ?1",
            [hostname],
        )?;
        Ok(n > 0)
    })
}

/// The error a Canopy order's attempt closes with when the registration it was
/// opened under is discarded.
// spec: TCAN#attempt-log-entries
pub const REGISTRATION_DISCARDED: &str =
    "the Canopy registration the order was opened under was discarded";

/// Discard what was recorded from Canopy under a registration that is going:
/// every open order, closing its attempt as a failure, and every refusal,
/// failed order and rejected signing request, with the waits they set.
///
/// Each hostname keeps its position in its chain, its key and its
/// certificates. Run inside the transaction that discards the registration.
// spec: TCAN#registration-changes
// spec: TCAN#attempt-log-entries
pub fn discard_canopy_orders(db: &Db) -> rusqlite::Result<()> {
    // The latest pending attempt of every hostname with an open order, in one
    // query rather than one per hostname inside the transaction.
    let open: Vec<i64> = db
        .conn
        .prepare(
            "SELECT MAX(id) FROM tls_cert_attempts
             WHERE outcome = 'pending'
               AND (strategy IS NULL OR strategy = 'canopy')
               AND hostname IN (
                   SELECT hostname FROM tls_chain_state WHERE open_order_since IS NOT NULL
               )
             GROUP BY hostname",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in open {
        finalize_attempt(
            db,
            id,
            AttemptOutcome::Failure,
            None,
            Some(REGISTRATION_DISCARDED),
        )?;
    }
    db.conn.execute(
        "UPDATE tls_chain_state
         SET open_order_since = NULL, retry_not_before = NULL, last_error = NULL,
             csr_rejected = 0, updated_at = ?1
         WHERE open_order_since IS NOT NULL OR retry_not_before IS NOT NULL
            OR last_error IS NOT NULL OR csr_rejected != 0",
        [now_secs()],
    )?;
    Ok(())
}

/// Consume an operator retry for a hostname and start its cycle in the same
/// transaction, so a restart between the two cannot lose the retry.
///
/// Returns whether a retry was queued. `replacing` is what the cycle replaces,
/// as [`chain::resolve`] will see it, and `first` the strategy it starts with.
// spec: TLS#retry-blocks-and-retries
// spec: CHAIN#return-to-the-first-strategy
pub fn start_cycle_for_force_retry(
    db: &Db,
    hostname: &str,
    replacing: chain::Identity,
    first: Strategy,
    now: i64,
) -> rusqlite::Result<bool> {
    db.atomically(|db| {
        let queued = take_force_retry(db, hostname)?;
        if queued {
            put_chain_row(
                db,
                hostname,
                &chain::Row {
                    identity: replacing,
                    strategy: first,
                    since: now,
                    open_order_since: None,
                    retry_not_before: None,
                },
                None,
            )?;
        }
        Ok(queued)
    })
}

// ---------------------------------------------------------------------------
// Canopy certificates
// ---------------------------------------------------------------------------

/// The key held for a Canopy certificate for `hostname`: the newest row of
/// origin `canopy` that is waiting for its first certificate or holds one.
///
/// A revoked row is never returned, since its key has been destroyed.
// spec: TCAN#keys
pub fn find_canopy_key(db: &Db, hostname: &str) -> rusqlite::Result<Option<TlsCertificate>> {
    db.conn
        .query_row(
            &format!(
                "SELECT {CERT_COLUMNS} FROM tls_certificates
                 WHERE origin = 'canopy' AND hostname = ?1
                   AND state IN ('csr_pending', 'active')
                 ORDER BY id DESC LIMIT 1"
            ),
            [hostname],
            row_to_certificate,
        )
        .optional()
}

/// The Canopy certificates the runtime is serving, with just what comparing
/// them against what Canopy holds needs.
///
/// Narrow on purpose: this runs on every report tick, and the whole certificate
/// table grows without bound as superseded rows are kept, each carrying its
/// chain, its signing request and its encrypted key.
// spec: TCAN#revocation
pub fn list_active_canopy_certificates(db: &Db) -> rusqlite::Result<Vec<(i64, String, String)>> {
    let mut stmt = db.conn.prepare_cached(
        "SELECT id, hostname, cert_pem FROM tls_certificates
         WHERE origin = 'canopy' AND state = 'active' AND cert_pem IS NOT NULL",
    )?;
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect()
}

/// Whether any policy or site ingress pins a hostname to Canopy.
pub fn any_canopy_pin(db: &Db) -> rusqlite::Result<bool> {
    db.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM tls_policies WHERE strategy = 'canopy')
             OR EXISTS(SELECT 1 FROM site_ingresses WHERE tls_provider = 'canopy')",
        [],
        |row| row.get(0),
    )
}

/// Every active certificate that could be served, with just what deciding which
/// hostnames it covers needs.
///
/// One pass for a whole set of hostnames, rather than a scan of the table per
/// hostname: the warm-certificate sweep asks about every one of them on every
/// reconciler tick, on the one thread every database call is serialised through.
pub fn list_servable(db: &Db, now: i64) -> rusqlite::Result<Vec<ServableCertificate>> {
    let mut stmt = db.conn.prepare_cached(
        "SELECT id, cert_pem, self_signed, created_at, not_after
         FROM tls_certificates
         WHERE state = 'active' AND cert_pem IS NOT NULL
           AND (not_before IS NULL OR not_before <= ?1)
           AND (not_after IS NULL OR not_after > ?1)",
    )?;
    stmt.query_map([now], |row| {
        let self_signed: i64 = row.get(2)?;
        Ok(ServableCertificate {
            id: row.get(0)?,
            cert_pem: row.get(1)?,
            self_signed: self_signed != 0,
            created_at: row.get(3)?,
            not_after: row.get(4)?,
        })
    })?
    .collect()
}

/// A certificate inside its validity window, as [`list_servable`] reads it.
pub struct ServableCertificate {
    pub id: i64,
    pub cert_pem: String,
    pub self_signed: bool,
    pub created_at: i64,
    pub not_after: Option<i64>,
}

/// The recorded chain positions of `hostnames`, by hostname.
pub fn get_chain_rows(
    db: &Db,
    hostnames: &[String],
) -> rusqlite::Result<std::collections::BTreeMap<String, TlsChainRow>> {
    let wanted: std::collections::BTreeSet<&str> = hostnames.iter().map(String::as_str).collect();
    Ok(list_chain_rows(db)?
        .into_iter()
        .filter(|row| wanted.contains(row.hostname.as_str()))
        .map(|row| (row.hostname.clone(), row))
        .collect())
}

/// Store the chain Canopy delivered against a key the runtime holds, and
/// retire what it replaces.
///
/// The row is the key's: a first certificate activates a pending row, and a
/// renewal replaces the chain in place, so there is never a window in which the
/// key is held by no certificate. `created_at` moves to now, since resolution
/// ranks certificates by when they came into being.
///
/// `Ok(false)` means the row was neither pending nor active any more, because a
/// revocation or a cancellation got there first, and nothing was written.
// spec: TCAN#collection
// spec: TLS#supersession
pub fn activate_canopy_chain(
    db: &Db,
    id: i64,
    cert_pem: &str,
    metadata: &CertMetadata,
) -> rusqlite::Result<bool> {
    db.atomically(|db| {
        let now = now_secs();
        let updated = db.conn.execute(
            "UPDATE tls_certificates SET
                state = 'active',
                cert_pem = ?1,
                issuer = ?2,
                not_before = ?3,
                not_after = ?4,
                serial = ?5,
                self_signed = ?6,
                ari_window_start = NULL,
                ari_window_end = NULL,
                ari_polled_at = NULL,
                ari_next_poll_at = NULL,
                created_at = ?7,
                updated_at = ?7
             WHERE id = ?8 AND origin = 'canopy' AND state IN ('csr_pending', 'active')",
            params![
                cert_pem,
                metadata.issuer,
                metadata.not_before,
                metadata.not_after,
                metadata.serial,
                metadata.self_signed as i64,
                now,
                id,
            ],
        )?;
        if updated == 0 {
            return Ok(false);
        }
        san_index::index_stored(&db.conn, id, cert_pem)?;
        supersede_other_active_for_hostname(db, id)?;
        Ok(true)
    })
}

/// Retire a Canopy key that no certificate was issued for, once a new key has
/// replaced it as the hostname's, so it is never asked about again.
///
/// A key whose certificate is serving is left for activation of its
/// replacement to supersede. Returns whether a row was changed.
// spec: TCAN#key-replacement
pub fn retire_pending_canopy_key(db: &Db, id: i64) -> rusqlite::Result<bool> {
    let n = db.conn.execute(
        "UPDATE tls_certificates SET state = 'superseded', updated_at = ?1
         WHERE id = ?2 AND origin = 'canopy' AND state = 'csr_pending'",
        params![now_secs(), id],
    )?;
    Ok(n > 0)
}

/// Mark a Canopy certificate revoked and destroy its key, so it is neither
/// served nor usable again.
///
/// Returns whether a row was changed; a certificate already revoked is not.
// spec: TCAN#revocation
pub fn revoke_canopy_certificate(db: &Db, id: i64) -> rusqlite::Result<bool> {
    let n = db.conn.execute(
        "UPDATE tls_certificates SET
            state = 'revoked',
            key_ciphertext = x'',
            updated_at = ?1
         WHERE id = ?2 AND origin = 'canopy' AND state IN ('csr_pending', 'active')",
        params![now_secs(), id],
    )?;
    Ok(n > 0)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use secrecy::SecretString;

    fn fresh_db() -> (Db, Cipher) {
        let db = Db::open_in_memory().unwrap();
        let cipher = Cipher::for_tests();
        (db, cipher)
    }

    fn provider_config() -> SecretString {
        SecretString::new(
            r#"{"access_key_id":"AKIA","secret_access_key":"secret","region":"us-east-1"}"#.into(),
        )
    }

    #[test]
    fn dns_provider_upsert_then_get_round_trips() {
        let (db, cipher) = fresh_db();
        upsert_dns_provider(
            &db,
            &cipher,
            "primary",
            DnsProviderKind::Route53,
            &provider_config(),
        )
        .unwrap();

        let entry = get_dns_provider(&db, &cipher, "primary").unwrap().unwrap();
        assert_eq!(entry.name, "primary");
        assert_eq!(entry.kind, DnsProviderKind::Route53);
        assert!(entry.config.expose_secret().contains("AKIA"));
    }

    #[test]
    fn dns_provider_list_excludes_credentials() {
        let (db, cipher) = fresh_db();
        upsert_dns_provider(
            &db,
            &cipher,
            "p1",
            DnsProviderKind::Route53,
            &provider_config(),
        )
        .unwrap();
        upsert_dns_provider(
            &db,
            &cipher,
            "p2",
            DnsProviderKind::Route53,
            &provider_config(),
        )
        .unwrap();

        let summaries = list_dns_providers(&db).unwrap();
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].name, "p1");
        assert_eq!(summaries[1].name, "p2");
    }

    #[test]
    fn dns_provider_upsert_replaces_on_conflict() {
        let (db, cipher) = fresh_db();
        upsert_dns_provider(
            &db,
            &cipher,
            "p",
            DnsProviderKind::Route53,
            &provider_config(),
        )
        .unwrap();
        let v1 = get_dns_provider(&db, &cipher, "p").unwrap().unwrap();

        let new = SecretString::new(
            r#"{"access_key_id":"AKIA2","secret_access_key":"s","region":"r"}"#.into(),
        );
        upsert_dns_provider(&db, &cipher, "p", DnsProviderKind::Route53, &new).unwrap();
        let v2 = get_dns_provider(&db, &cipher, "p").unwrap().unwrap();

        assert!(v2.config.expose_secret().contains("AKIA2"));
        assert!(v2.updated_at >= v1.updated_at);
    }

    #[test]
    fn dns_provider_delete_returns_true_when_present() {
        let (db, cipher) = fresh_db();
        upsert_dns_provider(
            &db,
            &cipher,
            "p",
            DnsProviderKind::Route53,
            &provider_config(),
        )
        .unwrap();
        assert!(delete_dns_provider(&db, "p").unwrap());
        assert!(!delete_dns_provider(&db, "p").unwrap());
    }

    #[test]
    fn dns_provider_delete_refused_while_referenced() {
        let (db, cipher) = fresh_db();
        upsert_dns_provider(
            &db,
            &cipher,
            "p",
            DnsProviderKind::Route53,
            &provider_config(),
        )
        .unwrap();
        set_policy(&db, "foo.example.com", Strategy::Acme, Some("p")).unwrap();

        let err = db
            .conn
            .execute("DELETE FROM tls_dns_providers WHERE name = ?1", ["p"]);
        assert!(
            err.is_err(),
            "FK should refuse delete while a policy points at it"
        );
    }

    fn insert_test_cert(db: &Db, hostname: &str) -> i64 {
        insert_certificate(
            db,
            NewCertificate {
                hostname,
                requested_hostnames: None,
                state: TlsCertState::Active,
                origin: TlsCertOrigin::Manual,
                cert_pem: Some(&super::super::test_support::self_signed_pem(&[hostname])),
                csr_pem: None,
                key_ciphertext: b"encrypted-key-bytes",
                key_type: KeyType::EcdsaP256,
                metadata: CertMetadata {
                    issuer: Some("CN=Test CA".to_string()),
                    // Relative to now, not a fixed date: supersession and
                    // resolution both gate on the validity window, so a
                    // hard-coded expiry would quietly turn these tests red on
                    // the day it passed.
                    not_before: Some(now_secs() - 86_400),
                    not_after: Some(now_secs() + 365 * 86_400),
                    serial: Some("01".to_string()),
                    self_signed: false,
                },
                note: None,
                acme_account_id: None,
                renews: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn certificate_insert_and_get_round_trip() {
        let (db, _) = fresh_db();
        let id = insert_test_cert(&db, "foo.example.com");
        let row = get_certificate(&db, id).unwrap().unwrap();
        assert_eq!(row.hostname, "foo.example.com");
        assert_eq!(row.state, TlsCertState::Active);
        assert_eq!(row.origin, TlsCertOrigin::Manual);
        assert_eq!(row.key_type, KeyType::EcdsaP256);
        assert_eq!(row.issuer.as_deref(), Some("CN=Test CA"));
        assert!(!row.self_signed);
    }

    /// Like [`insert_test_cert`] but with an explicit expiry, so a row can be
    /// placed either side of "now".
    fn insert_test_cert_expiring(db: &Db, hostname: &str, not_after: Option<i64>) -> i64 {
        insert_certificate(
            db,
            NewCertificate {
                hostname,
                requested_hostnames: None,
                state: TlsCertState::Active,
                origin: TlsCertOrigin::Manual,
                cert_pem: Some(&super::super::test_support::self_signed_pem(&[hostname])),
                csr_pem: None,
                key_ciphertext: b"encrypted-key-bytes",
                key_type: KeyType::EcdsaP256,
                metadata: CertMetadata {
                    issuer: Some("CN=Test CA".to_string()),
                    not_before: Some(1_600_000_000),
                    not_after,
                    serial: Some("01".to_string()),
                    self_signed: false,
                },
                note: None,
                acme_account_id: None,
                renews: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn find_active_for_hostname_returns_latest() {
        let (db, _) = fresh_db();
        let _id1 = insert_test_cert(&db, "a.example.com");
        let id2 = insert_test_cert(&db, "a.example.com");
        let _id3 = insert_test_cert(&db, "b.example.com");

        let found = find_active_for_hostname(&db, "a.example.com")
            .unwrap()
            .unwrap();
        assert_eq!(found.id, id2);
    }

    /// A row labelled `label` whose certificate carries exactly `sans`. The two
    /// are separate arguments so a test can build the mislabelled row this
    /// subsystem is meant to make impossible.
    fn insert_labelled_cert(db: &Db, label: &str, sans: &[&str]) -> i64 {
        insert_cert_with(db, label, sans, |_| {})
    }

    fn insert_cert_with(
        db: &Db,
        label: &str,
        sans: &[&str],
        tweak: impl FnOnce(&mut CertMetadata),
    ) -> i64 {
        insert_pem(
            db,
            label,
            &super::super::test_support::self_signed_pem(sans),
            tweak,
        )
    }

    fn insert_pem(db: &Db, label: &str, pem: &str, tweak: impl FnOnce(&mut CertMetadata)) -> i64 {
        let mut metadata = CertMetadata {
            not_after: Some(now_secs() + 86400),
            ..Default::default()
        };
        tweak(&mut metadata);
        insert_certificate(
            db,
            NewCertificate {
                hostname: label,
                requested_hostnames: None,
                state: TlsCertState::Active,
                origin: TlsCertOrigin::Manual,
                cert_pem: Some(pem),
                csr_pem: None,
                key_ciphertext: b"key",
                key_type: KeyType::EcdsaP256,
                metadata,
                note: None,
                acme_account_id: None,
                renews: None,
            },
        )
        .unwrap()
    }

    /// On the CSR path the SAN set is chosen by the external CA, so which
    /// certificates become supersession candidates is outside the operator's
    /// control. A certificate staged ahead of its validity window is accepted
    /// deliberately, and must not retire one clients accept today.
    // spec: TLS#supersession
    #[test]
    fn supersede_spares_an_incumbent_when_the_new_cert_is_not_yet_valid() {
        let (db, _) = fresh_db();
        let incumbent = insert_labelled_cert(&db, "example.com", &["example.com"]);
        let staged = insert_cert_with(&db, "example.com", &["example.com"], |m| {
            m.not_before = Some(now_secs() + 86_400);
            m.not_after = Some(now_secs() + 90 * 86_400);
        });

        assert_eq!(supersede_other_active_for_hostname(&db, staged).unwrap(), 0);
        assert_eq!(
            get_certificate(&db, incumbent).unwrap().unwrap().state,
            TlsCertState::Active
        );
    }

    /// Nor may a self-signed certificate retire one a CA issued: clients accept
    /// the incumbent and would reject the replacement.
    // spec: TLS#supersession
    #[test]
    fn supersede_spares_a_ca_issued_incumbent_when_the_new_cert_is_self_signed() {
        let (db, _) = fresh_db();
        let incumbent = insert_pem(
            &db,
            "example.com",
            &super::super::test_support::ca_signed_pem(&["example.com"]),
            |_| {},
        );
        // Self-signed in the certificate, not merely in a column: the guard
        // reads the certificate.
        let arriving = insert_labelled_cert(&db, "example.com", &["example.com"]);

        assert_eq!(
            supersede_other_active_for_hostname(&db, arriving).unwrap(),
            0
        );
        assert_eq!(
            get_certificate(&db, incumbent).unwrap().unwrap().state,
            TlsCertState::Active
        );
    }

    /// A certificate staged ahead of its `notBefore` is stored deliberately, so
    /// it must wait rather than be served and rejected by clients.
    // spec: TLS#serving
    #[test]
    fn a_not_yet_valid_cert_is_not_served() {
        let (db, _) = fresh_db();
        insert_cert_with(&db, "example.com", &["example.com"], |m| {
            m.not_before = Some(now_secs() + 86_400);
            m.not_after = Some(now_secs() + 90 * 86_400);
        });

        assert!(
            find_active_for_hostname(&db, "example.com")
                .unwrap()
                .is_none(),
            "a cert outside its validity window must not be served",
        );
    }

    /// A row written before the label was made to follow the certificate: it
    /// claims `www.example.com` while carrying a certificate for
    /// `example.com`. Serving it for the name on the label would be a TLS name
    /// mismatch, so the lookup must not prefer it to the certificate that does
    /// cover that name — nor return it when no other does.
    // spec: TLS#coverage
    // spec: TLS#serving
    #[test]
    fn find_active_for_hostname_does_not_hand_out_a_non_covering_cert() {
        let (db, _) = fresh_db();
        let mislabelled = insert_labelled_cert(&db, "www.example.com", &["example.com"]);

        assert!(
            find_active_for_hostname(&db, "www.example.com")
                .unwrap()
                .is_none(),
            "a row labelled www.example.com whose cert covers only example.com \
             must not be served for www.example.com",
        );

        // And once a certificate that really does cover the name exists, that
        // is the one handed out, even though the mislabelled row is newer.
        let covering = insert_labelled_cert(&db, "example.com", &["www.example.com"]);
        let found = find_active_for_hostname(&db, "www.example.com")
            .unwrap()
            .expect("a certificate covers www.example.com");
        assert_eq!(found.id, covering);
        assert_ne!(found.id, mislabelled);
    }

    /// An arriving certificate replaces what it can serve in full, and nothing
    /// else. A candidate sharing its label may still carry names it does not
    /// cover; retiring that candidate would leave those names with no active
    /// certificate at all.
    // spec: TLS#supersession
    #[test]
    fn supersede_spares_a_cert_serving_a_name_the_new_one_does_not_cover() {
        let (db, _) = fresh_db();
        let incumbent =
            insert_labelled_cert(&db, "example.com", &["example.com", "shop.example.com"]);
        let arriving =
            insert_labelled_cert(&db, "example.com", &["example.com", "www.example.com"]);

        let retired = supersede_other_active_for_hostname(&db, arriving).unwrap();

        assert_eq!(retired, 0, "shop.example.com would have been stranded");
        assert_eq!(
            get_certificate(&db, incumbent).unwrap().unwrap().state,
            TlsCertState::Active
        );
        // ...and it is still what shop.example.com is served.
        assert_eq!(
            find_active_for_hostname(&db, "shop.example.com")
                .unwrap()
                .expect("shop.example.com still has a certificate")
                .id,
            incumbent
        );
    }

    /// A row written before `self_signed`'s derivation was corrected holds the
    /// old answer — a self-signed leaf with any second PEM block was recorded
    /// as not self-issued. Reading the column would let exactly that row clear
    /// the guard and retire the CA-issued certificate it covers.
    // spec: TLS#supersession
    #[test]
    fn supersede_reads_self_issuance_from_the_certificate_not_the_column() {
        let (db, _) = fresh_db();
        let incumbent = insert_pem(
            &db,
            "example.com",
            &super::super::test_support::ca_signed_pem(&["example.com"]),
            |_| {},
        );
        // Self-signed certificate, column says otherwise — the shape a legacy
        // row of this kind has on disk.
        let arriving = insert_pem(
            &db,
            "example.com",
            &super::super::test_support::self_signed_pem(&["example.com"]),
            |m| m.self_signed = false,
        );

        assert_eq!(
            supersede_other_active_for_hostname(&db, arriving).unwrap(),
            0
        );
        assert_eq!(
            get_certificate(&db, incumbent).unwrap().unwrap().state,
            TlsCertState::Active
        );
    }

    /// Resolution reads it from the certificate for the same reason: a legacy
    /// row must not outrank the CA-issued certificate covering the hostname.
    // spec: TLS#certificate-selection
    #[test]
    fn resolution_reads_self_issuance_from_the_certificate_not_the_column() {
        let (db, _) = fresh_db();
        let ca_issued = insert_pem(
            &db,
            "example.com",
            &super::super::test_support::ca_signed_pem(&["example.com"]),
            |_| {},
        );
        let _legacy = insert_pem(
            &db,
            "example.com",
            &super::super::test_support::self_signed_pem(&["example.com"]),
            |m| m.self_signed = false,
        );

        assert_eq!(
            find_active_for_hostname(&db, "example.com")
                .unwrap()
                .expect("a certificate covers example.com")
                .id,
            ca_issued,
            "a self-signed leaf must not outrank a CA-issued one on a stale column",
        );
    }

    /// A certificate staged for a cutover was put there deliberately. Retiring
    /// it means the cutover never happens and nothing is left to take over.
    // spec: TLS#supersession
    #[test]
    fn supersede_spares_a_candidate_staged_for_a_cutover() {
        let (db, _) = fresh_db();
        let staged = insert_cert_with(&db, "example.com", &["example.com"], |m| {
            m.not_before = Some(now_secs() + 7 * 86_400);
            m.not_after = Some(now_secs() + 365 * 86_400);
        });
        let arriving = insert_labelled_cert(&db, "example.com", &["example.com"]);

        assert_eq!(
            supersede_other_active_for_hostname(&db, arriving).unwrap(),
            0
        );
        assert_eq!(
            get_certificate(&db, staged).unwrap().unwrap().state,
            TlsCertState::Active
        );
    }

    /// Nor does a shorter-lived certificate replace a longer-lived one: the
    /// hostname would lose TLS at the arrival's expiry while the certificate
    /// that would have covered it sat superseded.
    // spec: TLS#supersession
    #[test]
    fn supersede_spares_a_candidate_that_outlives_the_arrival() {
        let (db, _) = fresh_db();
        let long_lived = insert_cert_with(&db, "example.com", &["example.com"], |m| {
            m.not_after = Some(now_secs() + 300 * 86_400);
        });
        let short_lived = insert_cert_with(&db, "example.com", &["example.com"], |m| {
            m.not_after = Some(now_secs() + 3 * 86_400);
        });

        assert_eq!(
            supersede_other_active_for_hostname(&db, short_lived).unwrap(),
            0
        );
        assert_eq!(
            get_certificate(&db, long_lived).unwrap().unwrap().state,
            TlsCertState::Active
        );
    }

    /// The renewal case the supersession exists for: the arriving certificate
    /// covers everything the incumbent did, so the incumbent moves to history.
    // spec: TLS#supersession
    #[test]
    fn supersede_retires_a_cert_the_new_one_fully_covers() {
        let (db, _) = fresh_db();
        let incumbent =
            insert_labelled_cert(&db, "example.com", &["example.com", "www.example.com"]);
        let arriving =
            insert_labelled_cert(&db, "example.com", &["example.com", "www.example.com"]);

        let retired = supersede_other_active_for_hostname(&db, arriving).unwrap();

        assert_eq!(retired, 1);
        assert_eq!(
            get_certificate(&db, incumbent).unwrap().unwrap().state,
            TlsCertState::Superseded
        );
    }

    fn insert_pending_renewal(db: &Db, renews: i64) -> rusqlite::Result<i64> {
        insert_certificate(
            db,
            NewCertificate {
                hostname: "renewal.example.com",
                requested_hostnames: Some(&["renewal.example.com"]),
                state: TlsCertState::CsrPending,
                origin: TlsCertOrigin::Csr,
                cert_pem: None,
                csr_pem: Some("csr"),
                key_ciphertext: b"key",
                key_type: KeyType::EcdsaP256,
                metadata: CertMetadata::default(),
                note: None,
                acme_account_id: None,
                renews: Some(renews),
            },
        )
    }

    /// The database holds the one-pending-renewal rule itself, so two begins
    /// that each checked first cannot both be stored.
    // spec: TLS#certificate-signing-requests
    #[test]
    fn a_certificate_holds_one_pending_renewal_at_a_time() {
        let (db, _) = fresh_db();
        let renewed = insert_labelled_cert(&db, "example.com", &["example.com"]);

        let first = insert_pending_renewal(&db, renewed).unwrap();
        assert!(matches!(
            renewal_target(&db, renewed).unwrap(),
            RenewalTarget::Pending(id) if id == first
        ));
        assert!(insert_pending_renewal(&db, renewed).is_err());

        // Once the first is no longer pending another may be begun.
        cancel_pending_csr(&db, first).unwrap();
        assert!(matches!(
            renewal_target(&db, renewed).unwrap(),
            RenewalTarget::Renewable(_)
        ));
        insert_pending_renewal(&db, renewed).unwrap();
    }

    /// A renewal retires the certificate it renews whatever either is labelled,
    /// and still only when it replaces it in full.
    // spec: TLS#certificate-signing-requests
    // spec: TLS#supersession
    #[test]
    fn a_renewal_retires_what_it_renews_only_when_it_replaces_it() {
        let (db, _) = fresh_db();
        let renewed =
            insert_labelled_cert(&db, "a.example.com", &["a.example.com", "b.example.com"]);
        let narrower = insert_labelled_cert(&db, "b.example.com", &["b.example.com"]);
        db.conn
            .execute(
                "UPDATE tls_certificates SET renews = ?1 WHERE id = ?2",
                params![renewed, narrower],
            )
            .unwrap();
        assert_eq!(
            supersede_other_active_for_hostname(&db, narrower).unwrap(),
            0
        );

        let full = insert_labelled_cert(&db, "b.example.com", &["b.example.com", "a.example.com"]);
        db.conn
            .execute(
                "UPDATE tls_certificates SET renews = ?1 WHERE id = ?2",
                params![renewed, full],
            )
            .unwrap();
        supersede_other_active_for_hostname(&db, full).unwrap();
        assert_eq!(
            get_certificate(&db, renewed).unwrap().unwrap().state,
            TlsCertState::Superseded
        );
    }

    // spec: TLS#serving
    #[test]
    fn find_active_for_hostname_skips_an_expired_cert() {
        let (db, _) = fresh_db();
        insert_test_cert_expiring(&db, "a.example.com", Some(now_secs() - 1));

        assert!(
            find_active_for_hostname(&db, "a.example.com")
                .unwrap()
                .is_none(),
            "an expired cert must not be served",
        );
    }

    // spec: TLS#serving
    // The exact-hostname path takes the highest id, so a newer expired row
    // shadowed an older one that was still valid — and the proxy served the
    // expired cert with nothing on the path noticing.
    #[test]
    fn an_expired_cert_does_not_shadow_a_valid_one_for_the_same_hostname() {
        let (db, _) = fresh_db();
        let valid = insert_test_cert_expiring(&db, "a.example.com", Some(now_secs() + 86_400));
        let expired = insert_test_cert_expiring(&db, "a.example.com", Some(now_secs() - 1));
        assert!(expired > valid, "the expired row must be the newer one");

        let found = find_active_for_hostname(&db, "a.example.com")
            .unwrap()
            .expect("the valid cert is still servable");
        assert_eq!(found.id, valid);
    }

    // spec: TLS#serving
    // Unparsed and expired are different things; refusing to serve a row whose
    // expiry was never recorded would withhold a usable cert.
    #[test]
    fn a_cert_with_no_recorded_expiry_is_still_served() {
        let (db, _) = fresh_db();
        let id = insert_test_cert_expiring(&db, "a.example.com", None);

        let found = find_active_for_hostname(&db, "a.example.com")
            .unwrap()
            .expect("an unrecorded expiry is not an expiry");
        assert_eq!(found.id, id);
    }

    #[test]
    fn supersede_other_active_only_touches_target_hostname() {
        let (db, _) = fresh_db();
        let id1 = insert_test_cert(&db, "a.example.com");
        let id2 = insert_test_cert(&db, "a.example.com");
        let id3 = insert_test_cert(&db, "b.example.com");

        let n = supersede_other_active_for_hostname(&db, id2).unwrap();
        assert_eq!(n, 1);

        assert_eq!(
            get_certificate(&db, id1).unwrap().unwrap().state,
            TlsCertState::Superseded
        );
        assert_eq!(
            get_certificate(&db, id2).unwrap().unwrap().state,
            TlsCertState::Active
        );
        assert_eq!(
            get_certificate(&db, id3).unwrap().unwrap().state,
            TlsCertState::Active
        );
    }

    #[test]
    fn activate_pending_csr_relabels_and_keeps_the_request() {
        let (db, _) = fresh_db();
        let id = insert_certificate(
            &db,
            NewCertificate {
                hostname: "www.example.com",
                requested_hostnames: Some(&["www.example.com"]),
                state: TlsCertState::CsrPending,
                origin: TlsCertOrigin::Csr,
                cert_pem: None,
                csr_pem: Some(
                    "-----BEGIN CERTIFICATE REQUEST-----\nMIICSR\n-----END CERTIFICATE REQUEST-----\n",
                ),
                key_ciphertext: b"key",
                key_type: KeyType::EcdsaP256,
                metadata: CertMetadata::default(),
                note: None,
                acme_account_id: None,
                renews: None,
            },
        )
        .unwrap();

        // The CA signed a different name than the CSR asked for, so the row is
        // relabelled to what arrived while the request stays on the record.
        let metadata = CertMetadata {
            issuer: Some("CN=Issuer".to_string()),
            not_after: Some(1_900_000_000),
            ..Default::default()
        };
        assert!(
            activate_pending_csr(
                &db,
                id,
                "example.com",
                &super::super::test_support::self_signed_pem(&["example.com"]),
                &metadata,
            )
            .unwrap()
        );

        let row = get_certificate(&db, id).unwrap().unwrap();
        assert_eq!(row.state, TlsCertState::Active);
        assert_eq!(row.hostname, "example.com");
        assert_eq!(
            row.requested_hostnames.as_deref(),
            Some(&["www.example.com".to_owned()][..])
        );
        assert!(row.cert_pem.unwrap().contains("BEGIN CERTIFICATE"));
        assert_eq!(row.issuer.as_deref(), Some("CN=Issuer"));
        assert_eq!(row.not_after, Some(1_900_000_000));

        // A second activation of the same row finds nothing pending, so it
        // writes nothing rather than retiring whatever the first one left.
        assert!(
            !activate_pending_csr(
                &db,
                id,
                "example.com",
                &super::super::test_support::self_signed_pem(&["example.com"]),
                &metadata,
            )
            .unwrap()
        );
    }

    /// A cancellation landing between the handler's read and its write must
    /// leave the incumbents alone: without the precondition the update matches
    /// no rows while the supersession still runs, stranding their hostnames.
    // spec: TLS#certificate-signing-requests
    #[test]
    fn activating_a_cancelled_csr_retires_nothing() {
        let (db, _) = fresh_db();
        let incumbent = insert_labelled_cert(&db, "example.com", &["example.com"]);
        let pending = insert_certificate(
            &db,
            NewCertificate {
                hostname: "example.com",
                requested_hostnames: Some(&["example.com"]),
                state: TlsCertState::CsrPending,
                origin: TlsCertOrigin::Csr,
                cert_pem: None,
                csr_pem: Some(
                    "-----BEGIN CERTIFICATE REQUEST-----\nx\n-----END CERTIFICATE REQUEST-----\n",
                ),
                key_ciphertext: b"key",
                key_type: KeyType::EcdsaP256,
                metadata: CertMetadata::default(),
                note: None,
                acme_account_id: None,
                renews: None,
            },
        )
        .unwrap();

        // The operator cancels while an upload is mid-flight.
        assert!(delete_certificate(&db, pending).unwrap());

        assert!(
            !activate_pending_csr(
                &db,
                pending,
                "example.com",
                &super::super::test_support::self_signed_pem(&["example.com"]),
                &CertMetadata {
                    not_after: Some(now_secs() + 86_400),
                    ..Default::default()
                },
            )
            .unwrap()
        );
        assert_eq!(
            get_certificate(&db, incumbent).unwrap().unwrap().state,
            TlsCertState::Active,
            "the incumbent must not be retired for a row that no longer exists",
        );
    }

    /// The other side of the race: an upload activating the row before the
    /// cancellation reaches it. The cancellation must be refused rather than
    /// delete the certificate now serving.
    // spec: TLS#certificate-signing-requests
    #[test]
    fn cancelling_an_activated_csr_leaves_it_serving() {
        let (db, _) = fresh_db();
        let pending = insert_certificate(
            &db,
            NewCertificate {
                hostname: "example.com",
                requested_hostnames: Some(&["example.com"]),
                state: TlsCertState::CsrPending,
                origin: TlsCertOrigin::Csr,
                cert_pem: None,
                csr_pem: Some(
                    "-----BEGIN CERTIFICATE REQUEST-----\nx\n-----END CERTIFICATE REQUEST-----\n",
                ),
                key_ciphertext: b"key",
                key_type: KeyType::EcdsaP256,
                metadata: CertMetadata::default(),
                note: None,
                acme_account_id: None,
                renews: None,
            },
        )
        .unwrap();
        assert!(
            activate_pending_csr(
                &db,
                pending,
                "example.com",
                &super::super::test_support::self_signed_pem(&["example.com"]),
                &CertMetadata {
                    not_after: Some(now_secs() + 86_400),
                    ..Default::default()
                },
            )
            .unwrap()
        );

        assert_eq!(
            cancel_pending_csr(&db, pending).unwrap(),
            CsrCancel::NotPending(TlsCertState::Active)
        );
        assert_eq!(
            get_certificate(&db, pending).unwrap().unwrap().state,
            TlsCertState::Active
        );
        assert_eq!(cancel_pending_csr(&db, 9_999).unwrap(), CsrCancel::NotFound);
    }

    #[test]
    fn policy_acme_dns_set_then_list() {
        let (db, cipher) = fresh_db();
        upsert_dns_provider(
            &db,
            &cipher,
            "p",
            DnsProviderKind::Route53,
            &provider_config(),
        )
        .unwrap();
        set_policy(&db, "foo.example.com", Strategy::Acme, Some("p")).unwrap();
        set_policy(&db, "bar.example.com", Strategy::Acme, Some("p")).unwrap();

        let rows = list_policies(&db).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].strategy, Strategy::Acme);
        assert_eq!(rows[0].dns_provider.as_deref(), Some("p"));
    }

    #[test]
    fn acme_dns_policy_then_clear() {
        let (db, cipher) = fresh_db();
        upsert_dns_provider(
            &db,
            &cipher,
            "p",
            DnsProviderKind::Route53,
            &provider_config(),
        )
        .unwrap();
        set_policy(&db, "foo.example.com", Strategy::Acme, Some("p")).unwrap();

        let row = get_policy(&db, "foo.example.com").unwrap().unwrap();
        assert_eq!(row.strategy, Strategy::Acme);
        assert_eq!(row.dns_provider.as_deref(), Some("p"));

        assert!(clear_policy(&db, "foo.example.com").unwrap());
        assert!(get_policy(&db, "foo.example.com").unwrap().is_none());
    }

    #[test]
    fn acme_account_insert_and_lookup() {
        let (db, cipher) = fresh_db();
        let key_pem = SecretString::new(
            "-----BEGIN PRIVATE KEY-----\ndummy\n-----END PRIVATE KEY-----\n".into(),
        );
        let id = insert_acme_account(
            &db,
            &cipher,
            "https://acme-v02.api.letsencrypt.org/directory",
            "ops@example.com",
            "https://acme-v02.api.letsencrypt.org/acme/acct/12345",
            &key_pem,
        )
        .unwrap();

        let by_pair = get_acme_account(
            &db,
            "https://acme-v02.api.letsencrypt.org/directory",
            "ops@example.com",
        )
        .unwrap()
        .unwrap();
        assert_eq!(by_pair.id, id);

        let by_id = get_acme_account_by_id(&db, id).unwrap().unwrap();
        assert_eq!(by_id.account_url, by_pair.account_url);

        let decrypted = decrypt_acme_account_key(&cipher, &by_id).unwrap();
        assert!(decrypted.expose_secret().contains("BEGIN PRIVATE KEY"));
    }

    // spec: TLS#acme-accounts-and-settings
    #[test]
    fn acme_account_lookup_by_directory_and_contact_update() {
        let (db, cipher) = fresh_db();
        let key_pem = SecretString::new(
            "-----BEGIN PRIVATE KEY-----\ndummy\n-----END PRIVATE KEY-----\n".into(),
        );
        let id = insert_acme_account(
            &db,
            &cipher,
            "https://acme.example/directory",
            "old@example.com",
            "https://acme.example/acme/acct/1",
            &key_pem,
        )
        .unwrap();

        // Lookup by directory alone returns the account regardless of email.
        let by_dir = get_acme_account_for_directory(&db, "https://acme.example/directory")
            .unwrap()
            .unwrap();
        assert_eq!(by_dir.id, id);
        assert_eq!(by_dir.contact_email, "old@example.com");

        set_acme_account_contact_email(&db, id, "new@example.com").unwrap();
        let after = get_acme_account_for_directory(&db, "https://acme.example/directory")
            .unwrap()
            .unwrap();
        assert_eq!(after.contact_email, "new@example.com");
        assert_eq!(after.id, id, "row id is preserved across email updates");
    }

    // spec: TLS#dns-providers
    #[test]
    fn adding_a_provider_sets_no_policy() {
        let (db, cipher) = fresh_db();
        add_provider(&db, &cipher, &provider_config());
        assert!(list_policies(&db).unwrap().is_empty());
    }

    // spec: TLS#policies
    #[test]
    fn setting_a_policy_again_replaces_its_strategy_and_provider() {
        let (db, cipher) = fresh_db();
        add_provider(&db, &cipher, &provider_config());
        set_policy(&db, "*.Example.com", Strategy::Acme, Some("p")).unwrap();
        set_policy(&db, "*.example.com", Strategy::Canopy, None).unwrap();

        let rows = list_policies(&db).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].hostname, "*.example.com");
        assert_eq!(rows[0].strategy, Strategy::Canopy);
        assert_eq!(rows[0].dns_provider, None);
    }

    fn add_provider(db: &Db, cipher: &Cipher, config: &SecretString) {
        upsert_dns_provider(db, cipher, "p", DnsProviderKind::Route53, config).unwrap();
    }

    fn zones_of(db: &Db) -> Option<Vec<String>> {
        list_dns_providers(db).unwrap().remove(0).zones
    }

    // spec: TLS#dns-providers
    #[test]
    fn the_zones_read_from_a_provider_last_as_long_as_its_credentials() {
        let (db, cipher) = fresh_db();
        add_provider(&db, &cipher, &provider_config());
        assert_eq!(zones_of(&db), None, "nothing has been read yet");

        let read_with = get_dns_provider_raw(&db, "p").unwrap().unwrap();
        let zones = vec!["example.com".to_owned()];
        assert!(set_dns_provider_zones(&db, "p", &read_with.config_ciphertext, &zones).unwrap());
        add_provider(&db, &cipher, &provider_config());
        assert_eq!(
            zones_of(&db),
            Some(zones.clone()),
            "the same credentials saved again read the same zones"
        );

        let other = SecretString::new(
            r#"{"access_key_id":"AKIA2","secret_access_key":"s","region":"r"}"#.into(),
        );
        add_provider(&db, &cipher, &other);
        assert_eq!(zones_of(&db), None);
        assert!(
            !set_dns_provider_zones(&db, "p", &read_with.config_ciphertext, &zones).unwrap(),
            "a read begun under the old credentials says nothing about the new ones"
        );
        assert_eq!(zones_of(&db), None);
    }

    // spec: TCAN#attempt-log-entries
    #[test]
    fn an_order_is_not_taken_for_another_strategys_attempt() {
        let (db, _) = fresh_db();
        let order = insert_attempt(
            &db,
            "shop.example.com",
            Strategy::Canopy,
            AttemptTrigger::Renewal,
        )
        .unwrap();
        insert_attempt(
            &db,
            "shop.example.com",
            Strategy::Acme,
            AttemptTrigger::Renewal,
        )
        .unwrap();
        assert_eq!(
            open_order_attempt(&db, "shop.example.com").unwrap(),
            Some(order)
        );
    }

    // spec: CHAIN#cycles
    #[test]
    fn recording_a_position_keeps_what_canopy_said_about_the_same_certificate() {
        let (db, _) = fresh_db();
        let replacing = |cert_id| chain::Identity {
            cert_id: Some(cert_id),
            not_after: Some(100),
        };
        let first = insert_test_cert(&db, "shop.example.com");
        put_chain_row(
            &db,
            "shop.example.com",
            &chain::Row {
                identity: replacing(first),
                strategy: Strategy::Canopy,
                since: 1,
                open_order_since: Some(2),
                retry_not_before: Some(50),
            },
            Some("not yours"),
        )
        .unwrap();

        record_position(
            &db,
            "shop.example.com",
            replacing(first),
            Strategy::Acme,
            10,
        )
        .unwrap();
        let kept = get_chain_row(&db, "shop.example.com").unwrap().unwrap();
        assert_eq!(kept.row.strategy, Strategy::Acme);
        assert_eq!(kept.row.since, 10);
        assert_eq!(kept.row.open_order_since, Some(2));
        assert_eq!(kept.row.retry_not_before, Some(50));
        assert_eq!(kept.last_error.as_deref(), Some("not yours"));

        let second = insert_test_cert(&db, "other.example.com");
        record_position(
            &db,
            "shop.example.com",
            replacing(second),
            Strategy::Acme,
            20,
        )
        .unwrap();
        let replaced = get_chain_row(&db, "shop.example.com").unwrap().unwrap();
        assert_eq!(replaced.row.open_order_since, Some(2));
        assert_eq!(replaced.row.retry_not_before, None);
        assert_eq!(replaced.last_error, None);
    }

    // spec: TLS#attempt-log
    #[test]
    fn a_restart_closes_every_pending_attempt_but_an_open_canopy_order() {
        let (db, _) = fresh_db();
        let stale = insert_attempt(
            &db,
            "stale.example.com",
            Strategy::Canopy,
            AttemptTrigger::OnDemand,
        )
        .unwrap();
        let earlier = insert_attempt(
            &db,
            "ordering.example.com",
            Strategy::Canopy,
            AttemptTrigger::OnDemand,
        )
        .unwrap();
        let order = insert_attempt(
            &db,
            "ordering.example.com",
            Strategy::Canopy,
            AttemptTrigger::Renewal,
        )
        .unwrap();
        put_chain_row(
            &db,
            "ordering.example.com",
            &chain::Row {
                identity: chain::Identity::NONE,
                strategy: Strategy::Canopy,
                since: 1,
                open_order_since: Some(1),
                retry_not_before: None,
            },
            None,
        )
        .unwrap();

        assert_eq!(close_interrupted_attempts(&db).unwrap(), 2);

        let outcome = |id| {
            list_attempts(&db, None, 10)
                .unwrap()
                .into_iter()
                .find(|a| a.id == id)
                .unwrap()
        };
        assert_eq!(outcome(stale).outcome, AttemptOutcome::Failure);
        assert!(outcome(stale).finished_at.is_some());
        assert_eq!(outcome(earlier).outcome, AttemptOutcome::Failure);
        assert_eq!(outcome(order).outcome, AttemptOutcome::Pending);
    }

    // spec: TLS#attempt-log
    #[test]
    fn attempt_lifecycle_round_trips() {
        let (db, _) = fresh_db();
        let id = insert_attempt(
            &db,
            "host.example.com",
            Strategy::Canopy,
            AttemptTrigger::OnDemand,
        )
        .unwrap();
        let rows = list_attempts(&db, Some("host.example.com"), 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].outcome, AttemptOutcome::Pending);
        assert!(rows[0].finished_at.is_none());

        finalize_attempt(
            &db,
            id,
            AttemptOutcome::Failure,
            None,
            Some("dns provider error"),
        )
        .unwrap();
        let rows = list_attempts(&db, Some("host.example.com"), 10).unwrap();
        assert_eq!(rows[0].outcome, AttemptOutcome::Failure);
        assert!(rows[0].finished_at.is_some());
        assert_eq!(rows[0].error.as_deref(), Some("dns provider error"));
    }

    #[test]
    fn list_attempts_returns_newest_first_and_obeys_limit() {
        let (db, _) = fresh_db();
        let mut ids = Vec::new();
        for _ in 0..5 {
            let id = insert_attempt(
                &db,
                "h.example.com",
                Strategy::Canopy,
                AttemptTrigger::Manual,
            )
            .unwrap();
            finalize_attempt(&db, id, AttemptOutcome::Success, None, None).unwrap();
            ids.push(id);
        }
        let rows = list_attempts(&db, None, 3).unwrap();
        assert_eq!(rows.len(), 3);
        // Newest first: attempt id descending.
        assert_eq!(rows[0].id, ids[4]);
        assert_eq!(rows[1].id, ids[3]);
        assert_eq!(rows[2].id, ids[2]);
    }

    // spec: TLS#retry-blocks-and-retries
    #[test]
    fn retry_block_set_check_clear() {
        let (db, _) = fresh_db();
        assert!(!is_retry_blocked(&db, "host.example.com").unwrap());

        set_retry_block(
            &db,
            "host.example.com",
            RetryBlockSource::Operator,
            Some("dns 5xx"),
        )
        .unwrap();
        assert!(is_retry_blocked(&db, "host.example.com").unwrap());

        let rows = list_retry_blocks(&db).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].set_by, RetryBlockSource::Operator);
        assert_eq!(rows[0].reason.as_deref(), Some("dns 5xx"));

        // Setting again replaces in place.
        set_retry_block(
            &db,
            "host.example.com",
            RetryBlockSource::Operator,
            Some("paused for migration"),
        )
        .unwrap();
        let rows = list_retry_blocks(&db).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].set_by, RetryBlockSource::Operator);
        assert_eq!(rows[0].reason.as_deref(), Some("paused for migration"));

        assert!(clear_retry_block(&db, "host.example.com").unwrap());
        assert!(!is_retry_blocked(&db, "host.example.com").unwrap());
        assert!(!clear_retry_block(&db, "host.example.com").unwrap());
    }

    // spec: TLS#acme-accounts-and-settings
    #[test]
    fn settings_default_is_empty_then_persists() {
        let (db, _cipher) = fresh_db();
        let s = get_settings(&db).unwrap();
        assert_eq!(s.contact_email, "");

        set_contact_email(&db, "ops@example.com").unwrap();
        let s = get_settings(&db).unwrap();
        assert_eq!(s.contact_email, "ops@example.com");
        assert!(s.updated_at > 0);
    }

    // spec: TCAN#attempt-log-entries
    #[test]
    fn a_hostname_that_leaves_its_chain_does_not_strand_its_open_order() {
        let (db, _) = fresh_db();
        let attempt = insert_attempt(
            &db,
            "shop.example.com",
            Strategy::Canopy,
            AttemptTrigger::Renewal,
        )
        .unwrap();
        put_chain_row(
            &db,
            "shop.example.com",
            &chain::Row {
                identity: chain::Identity::NONE,
                strategy: Strategy::Canopy,
                since: 1,
                open_order_since: Some(1),
                retry_not_before: None,
            },
            None,
        )
        .unwrap();

        clear_chain_row(&db, "shop.example.com").unwrap();

        assert_eq!(
            open_order_attempt(&db, "shop.example.com").unwrap(),
            None,
            "an attempt nothing will ever close would take the next order's outcome"
        );
        let attempts = list_attempts(&db, Some("shop.example.com"), 10).unwrap();
        let closed = attempts.iter().find(|a| a.id == attempt).unwrap();
        assert_eq!(closed.outcome, AttemptOutcome::Failure);
    }

    // spec: TCAN#attempt-log-entries
    #[test]
    fn deleting_the_certificate_a_cycle_replaces_closes_its_order_too() {
        let (db, _) = fresh_db();
        let id = insert_test_cert(&db, "shop.example.com");
        insert_attempt(
            &db,
            "shop.example.com",
            Strategy::Canopy,
            AttemptTrigger::Renewal,
        )
        .unwrap();
        put_chain_row(
            &db,
            "shop.example.com",
            &chain::Row {
                identity: chain::Identity {
                    cert_id: Some(id),
                    not_after: Some(10),
                },
                strategy: Strategy::Canopy,
                since: 1,
                open_order_since: Some(1),
                retry_not_before: None,
            },
            None,
        )
        .unwrap();

        delete_certificate(&db, id).unwrap();

        assert!(get_chain_row(&db, "shop.example.com").unwrap().is_none());
        assert_eq!(open_order_attempt(&db, "shop.example.com").unwrap(), None);
    }

    /// Both run on a timer and name no hostname, so the one index on
    /// `(hostname, state)` cannot serve them. Without an index of their own
    /// they scan every superseded row the instance has ever kept.
    // spec: TLS#serving
    #[test]
    fn the_certificate_queries_asked_on_a_timer_do_not_scan_the_table() {
        let (db, _) = fresh_db();
        for sql in [
            "SELECT id FROM tls_certificates WHERE state = 'active' AND cert_pem IS NOT NULL",
            "SELECT id FROM tls_certificates WHERE origin = 'canopy' AND state = 'active'",
        ] {
            let plan: String = db
                .conn
                .query_row(&format!("EXPLAIN QUERY PLAN {sql}"), [], |row| row.get(3))
                .unwrap();
            assert!(
                plan.contains("tls_certificates_state_origin"),
                "this is asked every tick and must not scan: {sql}\n{plan}"
            );
        }
    }
}
