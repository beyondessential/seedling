//! Operator interface for the TLS certificate subsystem.
//!
//! - DNS providers (`/tls/dns-providers/*`): credentials DNS-01 uses.
//! - Policies (`/tls/policies/*`): which strategy a hostname is pinned to.
//! - Certificates (`/tls/certificates/*`): the store, uploads, the CSR flow,
//!   and operator-driven issuance and retries.
//! - Hostnames (`/tls/hostnames/list`): what each managed hostname is doing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use secrecy::SecretString;
use serde::Deserialize;
use serde_json::{Value, json};

use seedling_protocol::error::{ErrorCode, OiError};

use super::HandlerResult;
use crate::oi::state::OiState;
use crate::runtime::tls::{
    AttemptOutcome, DnsProviderKind, KeyType, RetryBlockSource, TlsCertOrigin, TlsCertState,
    TlsCertificate,
    chain::{self, Strategy},
    issuance, keypair, parse,
    site::{self, PinRefused},
    state::{self, ChainAct, Decision, Declarer, DnsCover, PinSource},
    store,
    store::CertMetadata,
    validate::{self, ValidateError},
};

#[cfg(test)]
mod tests;

// ---------------------------------------------------------------------------
// DNS providers
// ---------------------------------------------------------------------------

// spec: TLSM#dns-providers
pub(crate) fn list_dns_providers(state: &OiState) -> HandlerResult {
    let rows = state.db.call(store::list_dns_providers).map_err(db_error)?;
    let result: Vec<Value> = rows
        .into_iter()
        .map(|p| {
            json!({
                "name": p.name,
                "kind": p.kind.as_str(),
                "created_at": p.created_at,
                "updated_at": p.updated_at,
                "zones": p.zones,
            })
        })
        .collect();
    Ok(json!({ "providers": result }))
}

#[derive(Deserialize)]
pub(crate) struct UpsertDnsProviderParams {
    pub name: String,
    pub kind: String,
    /// Provider-specific config blob. For `kind = "route53"`:
    /// `{"access_key_id": ..., "secret_access_key": ..., "region": ...}`.
    pub config: Value,
}

// spec: TLSM#dns-providers
pub(crate) fn upsert_dns_provider(
    state: &OiState,
    params: UpsertDnsProviderParams,
) -> HandlerResult {
    let kind = DnsProviderKind::parse(&params.kind).ok_or_else(|| {
        OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("unknown dns provider kind: {}", params.kind),
        )
    })?;
    if params.name.trim().is_empty() {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            "name must not be empty",
        ));
    }
    crate::runtime::tls::dns::check_config(kind, &params.config)
        .map_err(|e| OiError::new(ErrorCode::RequirementsInvalid, e))?;
    let config_json = serde_json::to_string(&params.config).map_err(|e| {
        OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("config serialisation: {e}"),
        )
    })?;
    let config_secret = SecretString::new(config_json.into());
    let cipher = Arc::clone(&state.cipher);
    let name = params.name;
    state
        .db
        .call(move |db| store::upsert_dns_provider(db, &cipher, &name, kind, &config_secret))
        .map_err(db_error)?;
    // spec: TLS#dns-providers
    state.tls_coordinator.read_zones_soon();
    decisions_have_moved(state);
    Ok(json!({ "ok": true }))
}

#[derive(Deserialize)]
pub(crate) struct DnsProviderNameParams {
    pub name: String,
}

// spec: TLSM#dns-providers
pub(crate) fn delete_dns_provider(state: &OiState, params: DnsProviderNameParams) -> HandlerResult {
    let name = params.name.clone();
    let removed = state
        .db
        .call(move |db| issuance::delete_provider(db, &name))
        .map_err(|e| {
            // FK refusal surfaces as a sqlite ConstraintViolation; map it to
            // a clear precondition error so the operator sees "in use".
            if e.to_string().contains("FOREIGN KEY") {
                OiError::new(
                    ErrorCode::RequirementsInvalid,
                    format!(
                        "DNS provider {} is referenced by one or more policies; clear them first",
                        params.name
                    ),
                )
            } else {
                db_error(e)
            }
        })?;
    if !removed {
        return Err(OiError::not_found(format!(
            "DNS provider not found: {}",
            params.name
        )));
    }
    decisions_have_moved(state);
    Ok(json!({ "ok": true }))
}

// ---------------------------------------------------------------------------
// Policies
// ---------------------------------------------------------------------------

// spec: TLSM#policies
pub(crate) fn list_policies(state: &OiState) -> HandlerResult {
    let rows = state.db.call(store::list_policies).map_err(db_error)?;
    let result: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let mut policy = json!({
                "hostname": row.hostname,
                "strategy": row.strategy.as_str(),
                "updated_at": row.updated_at,
            });
            if let Some(provider) = row.dns_provider {
                policy["dns_provider"] = json!(provider);
            }
            policy
        })
        .collect();
    Ok(json!({ "policies": result }))
}

/// Validate a TLS policy hostname pattern.
///
/// `TLS#policies` defines the shapes: the catch-all `*`, a
/// left-anchored `*.<suffix>`, or an exact hostname. Anything else — an empty
/// string, a bare `*.`, a name with a stray character — produced a stored
/// policy that could never match any hostname, indistinguishable in the
/// policy list from one that works.
// spec: TLS#policies
fn validate_policy_hostname(hostname: &str) -> Result<(), OiError> {
    let ok = if hostname == "*" {
        true
    } else if let Some(suffix) = hostname.strip_prefix("*.") {
        super::is_valid_dns_name(suffix)
    } else {
        super::is_valid_dns_name(hostname)
    };
    if ok {
        Ok(())
    } else {
        Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("hostname {hostname:?} must be `*`, `*.<suffix>`, or a valid hostname"),
        ))
    }
}

#[derive(Deserialize)]
pub(crate) struct SetPolicyParams {
    /// Hostname or wildcard pattern (`*`, `*.example.com`).
    pub hostname: String,
    pub strategy: String,
    #[serde(default)]
    pub dns_provider: Option<String>,
}

enum PolicyRefused {
    NoSuchProvider(String),
    Pin(PinRefused),
}

// spec: TLSM#policies
pub(crate) fn set_policy(state: &OiState, params: SetPolicyParams) -> HandlerResult {
    let SetPolicyParams {
        hostname,
        strategy,
        dns_provider,
    } = params;
    let invalid = |message: String| OiError::new(ErrorCode::RequirementsInvalid, message);

    // A pattern that matches nothing is a policy row nothing will ever use,
    // and it looked identical to a working one in the policy list.
    validate_policy_hostname(&hostname)?;
    let Some(strategy) = Strategy::POLICY
        .into_iter()
        .find(|s| s.as_str() == strategy)
    else {
        let names = Strategy::POLICY.map(Strategy::as_str).join(", ");
        return Err(invalid(format!(
            "strategy {strategy:?} must be one of {names}"
        )));
    };
    if dns_provider.is_some() && strategy != Strategy::Acme {
        return Err(invalid(format!(
            "dns_provider is for the acme strategy only, not {strategy}"
        )));
    }

    let refused = state
        .db
        .call(move |db| {
            // Checked and written in one step, so that neither the provider nor
            // a conflicting pin can change in between.
            db.atomically(|db| {
                if let Some(provider) = &dns_provider
                    && store::get_dns_provider_raw(db, provider)?.is_none()
                {
                    return Ok(Some(PolicyRefused::NoSuchProvider(provider.clone())));
                }
                if let Some(refused) = site::policy_refused(db, &hostname, strategy)? {
                    return Ok(Some(PolicyRefused::Pin(refused)));
                }
                store::set_policy(db, &hostname, strategy, dns_provider.as_deref())?;
                Ok::<_, rusqlite::Error>(None)
            })
        })
        .map_err(db_error)?;
    match refused {
        None => {}
        Some(PolicyRefused::NoSuchProvider(provider)) => {
            return Err(invalid(format!(
                "DNS provider {provider:?} does not exist; add it first"
            )));
        }
        Some(PolicyRefused::Pin(refused)) => return Err(invalid(refused.to_string())),
    }
    decisions_have_moved(state);
    Ok(json!({ "ok": true }))
}

#[derive(Deserialize)]
pub(crate) struct HostnameParams {
    pub hostname: String,
}

// spec: TLSM#policies
pub(crate) fn clear_policy(state: &OiState, params: HostnameParams) -> HandlerResult {
    let hostname = params.hostname.clone();
    let cleared = state
        .db
        .call(move |db| store::clear_policy(db, &hostname))
        .map_err(db_error)?;
    if !cleared {
        return Err(OiError::not_found(format!(
            "no policy for hostname {}",
            params.hostname
        )));
    }
    decisions_have_moved(state);
    Ok(json!({ "ok": true }))
}

// ---------------------------------------------------------------------------
// Certificates
// ---------------------------------------------------------------------------

// spec: TLSM#certificates
pub(crate) fn list_certificates(state: &OiState) -> HandlerResult {
    let rows = state.db.call(store::list_certificates).map_err(db_error)?;
    // Each certificate's pending renewal, read off the same listing rather
    // than asked for row by row.
    // spec: TLS#certificate-signing-requests
    let pending_renewals: HashMap<i64, i64> = rows
        .iter()
        .filter(|c| c.state == TlsCertState::CsrPending)
        .filter_map(|c| c.renews.map(|renewed| (renewed, c.id)))
        .collect();
    let result: Vec<Value> = rows
        .into_iter()
        .map(|c| {
            // `null` where there is no certificate yet, or where the stored PEM
            // will not parse, which is not the same as "covers nothing".
            let san_dns_names = c.cert_pem.as_deref().and_then(|pem| {
                parse::leaf_san_dns_names(pem)
                    .inspect_err(|e| {
                        // Null here reads as "no flag" to the operator, same
                        // as a met request, so the reason has to be said
                        // somewhere.
                        tracing::warn!(
                            cert_id = c.id,
                            error = %e,
                            "stored certificate could not be parsed; cannot report its SAN set \
                             or whether it covers the hostnames its CSR requested"
                        );
                    })
                    .ok()
            });
            // Which of the hostnames its CSR asked for the stored certificate
            // does not cover. Decided here so the RFC 6125 rule has one
            // implementation rather than one per client. `null` where there is
            // nothing to decide — no request, no certificate yet — or where the
            // stored PEM will not parse.
            // spec: TLS#certificate-signing-requests
            let requested_not_covered = match (c.requested_hostnames.as_deref(), &san_dns_names) {
                (Some(requested), Some(sans)) => Some(parse::sans_not_covering(sans, requested)),
                _ => None,
            };
            json!({
                "id": c.id,
                "hostname": c.hostname,
                "san_dns_names": san_dns_names,
                "requested_hostnames": c.requested_hostnames,
                "requested_not_covered": requested_not_covered,
                "renews": c.renews,
                "pending_renewal": pending_renewals.get(&c.id),
                "state": c.state.as_str(),
                "origin": c.origin.as_str(),
                "key_type": c.key_type.as_str(),
                "issuer": c.issuer,
                "not_before": c.not_before,
                "not_after": c.not_after,
                "serial": c.serial,
                "self_signed": c.self_signed,
                "note": c.note,
                "acme_account_id": c.acme_account_id,
                "created_at": c.created_at,
                "updated_at": c.updated_at,
            })
        })
        .collect();
    Ok(json!({ "certificates": result }))
}

#[derive(Deserialize)]
pub(crate) struct IssueAcmeDnsParams {
    pub hostname: String,
}

/// Synchronously run an ACME-DNS issuance for a hostname via the issuance
/// coordinator. Blocks the OI worker for the duration of the flow
/// (typically tens of seconds). `acme` must be in the hostname's chain; the
/// coordinator handles the rest, including recording the attempt and filing a
/// fault on failure.
// spec: TLSM#operator-driven-issuance
pub(crate) fn issue_acme_dns(state: &OiState, params: IssueAcmeDnsParams) -> HandlerResult {
    let coord = Arc::clone(&state.tls_coordinator);
    let hostname = request_hostname(state, params.hostname)?;
    let result = tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(async move { coord.issue_now(&hostname).await })
    });
    match result {
        Ok(issued) => Ok(json!({
            "cert_id": issued.cert_id,
            "not_after": issued.not_after,
        })),
        Err(e) => {
            use crate::runtime::tls::issuance::CoordinatorError as E;
            let code = match e {
                // spec: TLSM#operator-driven-issuance
                // The request could not proceed as asked; nothing failed.
                E::NotAStrategy { .. }
                | E::NoZone { .. }
                | E::Undetermined { .. }
                | E::Paused { .. }
                | E::NoContactEmail => ErrorCode::RequirementsInvalid,
                // spec: TLS#issuance
                E::IssuanceRunning { .. } => ErrorCode::OperationInProgress,
                E::Storage { .. } | E::StateUnreadable | E::Failed { .. } => ErrorCode::Internal,
            };
            Err(OiError::new(code, format!("acme-dns issuance failed: {e}")))
        }
    }
}

/// What a validated operator-supplied certificate becomes in storage.
///
/// A certificate binds to hostnames by SAN coverage alone, so its row is
/// labelled with — and supersedes under — its own primary SAN, never a name
/// the operator asked for. Both upload paths build this, so neither can
/// reintroduce a label the certificate does not carry.
// spec: TLS#coverage
struct StoredCert {
    primary_san: String,
    chain_pem: String,
    metadata: CertMetadata,
}

impl StoredCert {
    fn from_validated(validated: &validate::Validated) -> Self {
        Self {
            primary_san: validated
                .parsed
                .san_dns_names
                .first()
                .cloned()
                .expect("validate_upload rejects empty SAN lists"),
            chain_pem: validated.parsed.chain_pem.clone(),
            metadata: validated.parsed.metadata.clone(),
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct UploadManualParams {
    pub cert_pem: String,
    pub key_pem: String,
    #[serde(default)]
    pub note: Option<String>,
}

/// Upload an operator-supplied (cert, key) pair. The cert auto-binds
/// to whatever hostnames its SANs cover at resolution time; the row's
/// `hostname` column is just the first SAN, kept as a primary label
/// for display. The pair is validated per [`tls.cert.validation.*`]
/// and the supplied key's public key is confirmed to match the leaf
/// cert's `SubjectPublicKeyInfo`. Stored with the key encrypted at
/// rest. Returns `{ id, warnings }` (warnings: `self_signed`,
/// `not_yet_valid`, …).
// spec: TLSM#certificates
// spec: TLS#certificate-selection
pub(crate) fn upload_manual(state: &OiState, params: UploadManualParams) -> HandlerResult {
    let UploadManualParams {
        cert_pem,
        key_pem,
        note,
    } = params;

    let key_secret = SecretString::new(key_pem.into());
    let validated =
        validate::validate_upload(&cert_pem, &key_secret).map_err(map_validate_error)?;

    let StoredCert {
        primary_san,
        chain_pem,
        metadata,
    } = StoredCert::from_validated(&validated);
    let key_type = validated.key_type;

    let cipher = Arc::clone(&state.cipher);
    let key_ciphertext = cipher.encrypt(&key_secret).map_err(|e| {
        OiError::new(
            ErrorCode::Internal,
            format!("private key encryption failed: {e}"),
        )
    })?;

    let label_for_insert = primary_san.clone();
    let note_for_insert = note;
    let id = state
        .db
        .call(move |db| -> rusqlite::Result<i64> {
            store::insert_and_supersede(
                db,
                store::NewCertificate {
                    hostname: &label_for_insert,
                    requested_hostnames: None,
                    state: TlsCertState::Active,
                    origin: TlsCertOrigin::Manual,
                    cert_pem: Some(&chain_pem),
                    csr_pem: None,
                    key_ciphertext: &key_ciphertext,
                    key_type,
                    metadata,
                    note: note_for_insert.as_deref(),
                    acme_account_id: None,
                    renews: None,
                },
            )
        })
        .map_err(db_error)?;

    decisions_have_moved(state);
    Ok(json!({
        "id": id,
        "primary_san": primary_san,
        "san_dns_names": validated.parsed.san_dns_names,
        "warnings": validated.warnings,
    }))
}

#[derive(Deserialize)]
pub(crate) struct CertIdParams {
    pub id: i64,
}

/// Delete a stored certificate. Refused with a clear precondition
/// error when a policy still references the row, so the operator
/// gets pointed at the correct unbinding step.
// spec: TLSM#certificates
pub(crate) fn delete_certificate(state: &OiState, params: CertIdParams) -> HandlerResult {
    let CertIdParams { id } = params;
    let removed = state
        .db
        .call(move |db| store::delete_certificate(db, id))
        .map_err(|e| {
            if e.to_string().contains("FOREIGN KEY") {
                OiError::new(
                    ErrorCode::RequirementsInvalid,
                    format!(
                        "certificate {id} is referenced by a manual policy; clear the policy first"
                    ),
                )
            } else {
                db_error(e)
            }
        })?;
    if !removed {
        return Err(OiError::not_found(format!("certificate not found: {id}")));
    }
    decisions_have_moved(state);
    Ok(json!({ "ok": true }))
}

// ---------------------------------------------------------------------------
// CSR flow
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct CsrBeginParams {
    /// The names the certificate is requested for, in the order the CSR
    /// carries them. Required unless `renews` is given.
    #[serde(default)]
    pub hostnames: Option<Vec<String>>,
    /// The certificate this CSR renews.
    #[serde(default)]
    pub renews: Option<i64>,
    /// Optional key type: `ecdsa_p256` or `ecdsa_p384`, defaulting to
    /// `ecdsa_p384`.
    #[serde(default)]
    pub key_type: Option<String>,
}

/// Most names one CSR may request.
///
/// What public certificate authorities accept in a single certificate. The
/// request budget leaves room for hundreds of thousands of names in one call,
/// and each lands in the CSR that is stored on the row and handed back by
/// `csr_begin` and `tls.cert.csr.get` — so without a bound a single operator
/// call writes and serves back a request of its own choosing in size.
const CSR_HOSTNAME_LIMIT: usize = 100;

/// The set of names a CSR is requested for: each a hostname or a `*.<suffix>`
/// wildcard, at least one of them and at most [`CSR_HOSTNAME_LIMIT`], each
/// once. Repeats are dropped rather than refused, keeping the first spelling,
/// since DNS names compare without case.
// spec: TLSM#certificate-signing-requests
fn csr_hostname_set(hostnames: Vec<String>) -> Result<Vec<String>, OiError> {
    // Counted before anything is allocated for it, so an oversized request
    // costs nothing to refuse.
    if hostnames.len() > CSR_HOSTNAME_LIMIT {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!(
                "a CSR may request at most {CSR_HOSTNAME_LIMIT} hostnames; {} were given",
                hostnames.len()
            ),
        ));
    }
    let mut set: Vec<String> = Vec::with_capacity(hostnames.len());
    for name in hostnames {
        let valid = match name.strip_prefix("*.") {
            Some(suffix) => super::is_valid_dns_name(suffix),
            None => super::is_valid_dns_name(&name),
        };
        if !valid {
            return Err(OiError::new(
                ErrorCode::RequirementsInvalid,
                format!("hostname {name:?} must be a valid hostname or `*.<suffix>`"),
            ));
        }
        if !set.iter().any(|seen| seen.eq_ignore_ascii_case(&name)) {
            set.push(name);
        }
    }
    if set.is_empty() {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            "at least one hostname is required",
        ));
    }
    Ok(set)
}

/// Generate a server-side keypair and a CSR for `hostnames`. The
/// private key is encrypted at rest and never leaves the runtime; the
/// CSR is returned in the response and is also retrievable later via
/// `tls.cert.csr.get` while the row is still in `csr_pending`. After
/// the operator has the CSR signed externally, they upload the signed
/// cert via `tls.cert.csr.upload-cert` to transition the row to
/// `active`.
// spec: TLSM#certificate-signing-requests
// spec: TLS#certificate-signing-requests
pub(crate) fn csr_begin(state: &OiState, params: CsrBeginParams) -> HandlerResult {
    let CsrBeginParams {
        hostnames,
        renews,
        key_type,
    } = params;
    // spec: TLS#certificate-signing-requests
    let renewed = match renews {
        Some(id) => {
            let target = state
                .db
                .call(move |db| store::renewal_target(db, id))
                .map_err(db_error)?;
            match target {
                store::RenewalTarget::Renewable(cert) => Some(cert),
                refused => return Err(renewal_refused(id, refused)),
            }
        }
        None => None,
    };
    let hostnames = match (hostnames, renewed) {
        (Some(hostnames), _) => csr_hostname_set(hostnames)?,
        (None, Some(cert)) => csr_hostname_set(renewal_seed(&cert)?)?,
        (None, None) => {
            return Err(OiError::new(
                ErrorCode::RequirementsInvalid,
                "hostnames is required unless renews is given",
            ));
        }
    };
    // spec: TLSM#certificate-signing-requests
    let key_type = match key_type.as_deref() {
        None | Some("ecdsa_p384") => KeyType::EcdsaP384,
        Some("ecdsa_p256") => KeyType::EcdsaP256,
        Some(other) => {
            return Err(OiError::new(
                ErrorCode::RequirementsInvalid,
                format!("unsupported key type: {other}"),
            ));
        }
    };

    let generated = keypair::generate(key_type).map_err(|e| {
        OiError::new(
            ErrorCode::Internal,
            format!("keypair generation failed: {e}"),
        )
    })?;
    let names: Vec<&str> = hostnames.iter().map(String::as_str).collect();
    let csr = keypair::build_csr(&names, &generated.inner)
        .map_err(|e| OiError::new(ErrorCode::Internal, format!("csr generation failed: {e}")))?;

    let cipher = Arc::clone(&state.cipher);
    let key_ciphertext = cipher.encrypt(&generated.pem).map_err(|e| {
        OiError::new(
            ErrorCode::Internal,
            format!("private key encryption failed: {e}"),
        )
    })?;

    let csr_pem_for_insert = csr.pem.clone();
    let inserted = state
        .db
        .call(move |db| {
            // The renewed certificate was checked before the keypair was
            // generated, outside any transaction, so it is checked again as
            // part of the insert: a renewal begun or the certificate retired in
            // between would otherwise go unnoticed.
            db.atomically(|db| {
                if let Some(id) = renews {
                    match store::renewal_target(db, id)? {
                        store::RenewalTarget::Renewable(_) => {}
                        refused => return Ok(Err((id, refused))),
                    }
                }
                let names: Vec<&str> = hostnames.iter().map(String::as_str).collect();
                store::insert_certificate(
                    db,
                    store::NewCertificate {
                        // Until a certificate arrives the row has no primary SAN
                        // of its own, so the first requested name stands in as
                        // its label. The upload replaces it with the SAN the
                        // signed certificate actually carries.
                        hostname: names[0],
                        requested_hostnames: Some(&names),
                        state: TlsCertState::CsrPending,
                        origin: TlsCertOrigin::Csr,
                        cert_pem: None,
                        csr_pem: Some(&csr_pem_for_insert),
                        key_ciphertext: &key_ciphertext,
                        key_type,
                        metadata: CertMetadata::default(),
                        note: None,
                        acme_account_id: None,
                        renews,
                    },
                )
                .map(Ok)
            })
        })
        .map_err(db_error)?;
    let id = inserted.map_err(|(renewed, refused)| renewal_refused(renewed, refused))?;

    Ok(json!({
        "id": id,
        "csr_pem": csr.pem,
    }))
}

/// Why certificate `id` cannot be renewed, as the operator is told it.
// spec: TLS#certificate-signing-requests
fn renewal_refused(id: i64, refused: store::RenewalTarget) -> OiError {
    match refused {
        store::RenewalTarget::NotFound => {
            OiError::not_found(format!("certificate not found: {id}"))
        }
        store::RenewalTarget::NotRenewable(cert_state, origin) => OiError::new(
            ErrorCode::RequirementsInvalid,
            format!(
                "certificate {id} is a {} {} certificate; only an active manual or CSR-derived \
                 certificate is renewed by CSR",
                cert_state.as_str(),
                origin.as_str()
            ),
        ),
        store::RenewalTarget::Pending(pending) => OiError::new(
            ErrorCode::RequirementsInvalid,
            format!(
                "certificate {id} already has a pending renewal, CSR {pending}; upload or cancel \
                 it first"
            ),
        ),
        store::RenewalTarget::Renewable(_) => OiError::new(
            ErrorCode::Internal,
            format!("certificate {id} is renewable but its renewal was refused"),
        ),
    }
}

/// The names a renewal requests when the operator names none: the renewed
/// certificate's own SAN set, which is what its CA signed, rather than what its
/// CSR asked for.
// spec: TLS#certificate-signing-requests
fn renewal_seed(cert: &TlsCertificate) -> Result<Vec<String>, OiError> {
    let id = cert.id;
    let unseedable = |why: String| {
        OiError::new(
            ErrorCode::Internal,
            format!("cannot renew certificate {id} from its SAN set ({why}); name the hostnames"),
        )
    };
    let pem = cert
        .cert_pem
        .as_deref()
        .ok_or_else(|| unseedable("no certificate is stored".to_owned()))?;
    let sans = parse::leaf_san_dns_names(pem).map_err(|e| unseedable(e.to_string()))?;
    if sans.is_empty() {
        return Err(unseedable("it carries no DNS names".to_owned()));
    }
    Ok(sans)
}

/// Re-fetch the PEM CSR for a pending row. Returns `not_found` when the
/// id is unknown, and `requirements_invalid` when the row is no longer
/// in `csr_pending` (cert already uploaded or row cancelled).
// spec: TLSM#certificate-signing-requests
pub(crate) fn csr_get(state: &OiState, params: CertIdParams) -> HandlerResult {
    let CertIdParams { id } = params;
    let cert = state
        .db
        .call(move |db| store::get_certificate(db, id))
        .map_err(db_error)?;
    let Some(cert) = cert else {
        return Err(OiError::not_found(format!("certificate not found: {id}")));
    };
    if cert.state != TlsCertState::CsrPending {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!(
                "certificate {id} is in state {} — no pending CSR to return",
                cert.state.as_str()
            ),
        ));
    }
    let Some(csr_pem) = cert.csr_pem else {
        return Err(OiError::new(
            ErrorCode::Internal,
            format!("certificate {id} is csr_pending but has no stored CSR"),
        ));
    };
    Ok(json!({ "id": id, "csr_pem": csr_pem }))
}

#[derive(Deserialize)]
pub(crate) struct CsrUploadCertParams {
    pub id: i64,
    pub cert_pem: String,
}

/// Upload the externally-signed certificate for a pending CSR. The
/// runtime decrypts the stored private key, verifies that the leaf
/// cert's SubjectPublicKeyInfo matches the stored key, runs the same
/// validation as a manual upload, and on success transitions the row to
/// `active` under the label the signed certificate carries. Any prior
/// active certificate under that same label is superseded — never one
/// serving a hostname the arriving certificate does not cover.
///
/// The hostnames the CSR was requested for are a record of the request, not
/// a binding: an issued certificate that misses some of them is still stored
/// and still serves what it does cover, with `request_not_covered` in the
/// response warnings and the missed names in `requested_not_covered`.
// spec: TLSM#certificate-signing-requests
// spec: TLS#certificate-signing-requests
pub(crate) fn csr_upload_cert(state: &OiState, params: CsrUploadCertParams) -> HandlerResult {
    let CsrUploadCertParams { id, cert_pem } = params;

    // Pull the row.
    let cert_row = state
        .db
        .call(move |db| store::get_certificate(db, id))
        .map_err(db_error)?
        .ok_or_else(|| OiError::not_found(format!("certificate not found: {id}")))?;
    if cert_row.state != TlsCertState::CsrPending {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!(
                "certificate {id} is in state {}; cert upload only applies to csr_pending rows",
                cert_row.state.as_str()
            ),
        ));
    }

    let cipher = Arc::clone(&state.cipher);
    let stored_key = cipher.decrypt(&cert_row.key_ciphertext).map_err(|e| {
        OiError::new(
            ErrorCode::Internal,
            format!("private key decryption failed: {e}"),
        )
    })?;

    // Validation reuses the manual-upload rules: SAN-list non-empty, expiry,
    // and (here against the CSR's stored key) SPKI match. The SPKI match
    // proves the certificate was issued for this CSR's keypair; it says
    // nothing about which names the CA chose to sign.
    let validated =
        validate::validate_upload(&cert_pem, &stored_key).map_err(map_validate_error)?;

    let StoredCert {
        primary_san,
        chain_pem,
        metadata,
    } = StoredCert::from_validated(&validated);

    // A CA may sign a name set other than the one requested. The certificate
    // is still a real one for a key the runtime holds, so it is accepted and
    // binds to whatever it does cover; what it cannot do is claim a
    // requested hostname it misses. Report each one instead: a missed
    // hostname keeps whichever certificate is already serving it, and goes on
    // showing as uncovered in the per-hostname rollup until one arrives.
    // spec: TLS#certificate-signing-requests
    // spec: TLS#coverage
    let requested = cert_row
        .requested_hostnames
        .clone()
        // Rows predating the column were backfilled from `hostname`, which is
        // where a pending CSR's requested name has always lived.
        .unwrap_or_else(|| vec![cert_row.hostname.clone()]);
    let requested_not_covered =
        parse::sans_not_covering(&validated.parsed.san_dns_names, &requested);
    let mut warnings = validated.warnings.clone();
    if !requested_not_covered.is_empty() {
        warnings.push("request_not_covered");
    }

    let label_for_update = primary_san.clone();
    let activated = state
        .db
        .call(move |db| {
            store::activate_pending_csr(db, id, &label_for_update, &chain_pem, &metadata)
        })
        .map_err(db_error)?;

    // The row was read, its key decrypted and the certificate validated before
    // this point, none of it under a lock. A cancellation landing in that
    // window means there is nothing to activate, and saying so beats reporting
    // a certificate stored that was not.
    if !activated {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("certificate {id} is no longer awaiting a CSR upload"),
        ));
    }

    decisions_have_moved(state);
    Ok(json!({
        "id": id,
        "primary_san": primary_san,
        "san_dns_names": validated.parsed.san_dns_names,
        "requested_not_covered": requested_not_covered,
        "warnings": warnings,
    }))
}

/// Cancel a pending CSR row. Refused for any state other than
/// `csr_pending` so an operator cannot accidentally drop an active
/// cert via this path; deletion of an active cert goes through
/// `tls.cert.delete` instead.
// spec: TLSM#certificate-signing-requests
// spec: TLS#certificate-signing-requests
pub(crate) fn csr_cancel(state: &OiState, params: CertIdParams) -> HandlerResult {
    let CertIdParams { id } = params;
    // One call, so no upload can activate the row between the check and the
    // deletion.
    match state
        .db
        .call(move |db| store::cancel_pending_csr(db, id))
        .map_err(db_error)?
    {
        store::CsrCancel::Cancelled => Ok(json!({ "ok": true })),
        store::CsrCancel::NotFound => {
            Err(OiError::not_found(format!("certificate not found: {id}")))
        }
        store::CsrCancel::NotPending(cert_state) => Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!(
                "certificate {id} is in state {}; csr_cancel only applies to csr_pending rows",
                cert_state.as_str()
            ),
        )),
    }
}

/// The hostname a request names, checked to be a hostname, and spelt as the
/// managed hostname it matches ignoring ASCII case, where it matches one.
// spec: TLSM#conventions
fn request_hostname(state: &OiState, hostname: String) -> Result<String, OiError> {
    if !super::is_valid_dns_name(&hostname) {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("{hostname:?} is not a hostname"),
        ));
    }
    let managed = state.managed_ingresses().map_err(db_error)?;
    Ok(managed
        .into_iter()
        .map(|m| m.hostname)
        .find(|m| m.eq_ignore_ascii_case(&hostname))
        .unwrap_or(hostname))
}

/// Have the chain decisions made afresh and acted on now, because what was just
/// written is something they rest on.
///
/// The decisions are made against one reading of the world, held for a window,
/// and served from there to the certificate endpoint, to the proxy's renewal
/// points and to an operator retry: without this they would all go on acting on
/// the world as it was before the write.
// spec: CHAIN#cycles
pub(super) fn decisions_have_moved(state: &OiState) {
    state.tls_coordinator.forget_chain_state();
    state.tick_notify.notify_one();
}

fn map_validate_error(e: ValidateError) -> OiError {
    OiError::new(ErrorCode::RequirementsInvalid, e.to_string())
}

#[derive(Deserialize)]
pub(crate) struct RetryParams {
    pub hostname: String,
}

/// Operator-driven retry: clears any operator pause for `hostname`,
/// records the persistent force-retry signal, and has the coordinator act on
/// it. Issuance runs in the background, and the signal stays in the DB until
/// whatever strategy it starts at takes it, so it survives a restart.
// spec: TLSM#operator-driven-issuance
pub(crate) fn retry(state: &OiState, params: RetryParams) -> HandlerResult {
    let hostname = request_hostname(state, params.hostname)?;
    let host = hostname.clone();
    state
        .db
        .call(move |db| {
            db.atomically(|db| {
                store::clear_retry_block(db, &host)?;
                store::set_force_retry(db, &host)
            })
        })
        .map_err(db_error)?;
    decisions_have_moved(state);
    // spec: TLS#dns-providers
    // Read once, for the retry as it is made: while it stays queued, a read
    // that fails is repeated by the reader at its own pace.
    let waits_on_a_zone = state
        .tls_coordinator
        .chain_decisions(Some(&hostname))
        .is_none_or(|decisions| {
            decisions
                .get(&hostname)
                .is_some_and(|c| c.act == ChainAct::Undetermined)
        });
    if waits_on_a_zone {
        state.tls_coordinator.read_zones_soon();
    }
    state.tls_coordinator.drive();
    Ok(json!({ "ok": true }))
}

// ---------------------------------------------------------------------------
// Hostname view (consolidated per-hostname rollup)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct ListHostnamesParams {
    /// Optional app filter; when set, only TLS-terminating hostnames
    /// declared by this app's ingresses are returned.
    #[serde(default)]
    pub app: Option<String>,
}

// spec: TLSM#hostname-view
// spec: TLS#hostname-state
pub(crate) fn list_hostnames(state: &OiState, params: ListHostnamesParams) -> HandlerResult {
    if let Some(app) = params.app.as_deref()
        && !state.registry.read().is_registered(app)
    {
        return Err(OiError::not_found(format!("app not found: {app}")));
    }
    // A hostname may be declared more than once; collect all of them.
    let mut declared: BTreeMap<String, Declared> = BTreeMap::new();
    let all_managed = state.managed_ingresses().map_err(db_error)?;
    for managed in &all_managed {
        if let Some(filter) = params.app.as_deref()
            && managed.app().is_some_and(|app| app.as_str() != filter)
        {
            continue;
        }
        let by = declared.entry(managed.hostname.clone()).or_default();
        match &managed.declarer {
            Declarer::Ingress { app, .. } => by.apps.insert(app.as_str().to_owned()),
            Declarer::SiteIngress(name) => by.site_ingresses.insert(name.as_str().to_owned()),
        };
    }
    // spec: TLSM#hostname-view
    if params.app.is_some() {
        declared.retain(|_, by| !by.apps.is_empty());
    }

    // The chain depends on what Canopy and the proxy are doing as well as on
    // the database, and on every app declaring a hostname, not just the ones
    // the filter keeps.
    let env = state
        .chain_env_for_display(&all_managed)
        .map_err(db_error)?;
    let snapshot = state
        .db
        .call(move |db| state::Snapshot::load(db, env))
        .map_err(db_error)?;

    let result: Vec<Value> = declared
        .into_iter()
        .map(|(hostname, declared)| {
            let st = state::compute_state(&snapshot, &hostname);
            // What the proxy holds was read when the chain's facts were
            // gathered, so it is taken from there rather than read and parsed a
            // second time for the display.
            let caddy_cert = match snapshot.env.proxy.get(&hostname) {
                Some(state::ProxyHolding::Holds(cert)) => Some(cert),
                Some(state::ProxyHolding::Nothing | state::ProxyHolding::Unreadable) | None => None,
            };
            project_hostname_state(&declared, &snapshot, &st, caddy_cert)
        })
        .collect();

    Ok(json!({ "hostnames": result }))
}

/// What declares a hostname.
#[derive(Default)]
struct Declared {
    apps: BTreeSet<String>,
    site_ingresses: BTreeSet<String>,
}

/// Render a [`state::HostnameState`] as the JSON the OI rollup serves.
/// `caddy_cert` is what the proxy holds in its own cache, so the rollup can
/// show issuer / expiry / "last issued" for certificates the runtime does not
/// own.
fn project_hostname_state(
    declared: &Declared,
    snapshot: &state::Snapshot,
    st: &state::HostnameState<'_>,
    caddy_cert: Option<&state::ProxyCert>,
) -> Value {
    let active_cert_json = match (st.active_cert, caddy_cert) {
        (Some(c), _) => json!({
            "id": c.id,
            "origin": c.origin.as_str(),
            "issuer": c.issuer,
            "not_before": c.not_before,
            "not_after": c.not_after,
            "self_signed": c.self_signed,
            "ari_window_start": c.ari_window_start,
            "ari_window_end": c.ari_window_end,
        }),
        (None, Some(cc)) => json!({
            "id": null,
            "origin": "proxy",
            "proxy_issuer": state::proxy_issuer(&cc.issuer_kind),
            "issuer": cc.issuer,
            "not_before": cc.not_before,
            "not_after": cc.not_after,
            "self_signed": cc.self_signed,
            "ari_window_start": null,
            "ari_window_end": null,
        }),
        (None, None) => Value::Null,
    };

    let last_issuance_json = build_last_issuance(st, caddy_cert);
    let last_error = st
        .last_attempt
        .filter(|a| a.outcome == AttemptOutcome::Failure)
        .and_then(|a| a.error.clone())
        .or_else(|| match &st.decision {
            Decision::Chain(c) => c.last_error.clone(),
            Decision::Undecided => None,
        });
    let chain_json = project_chain(&st.decision);
    // spec: TLS#certificate-status
    let status = state::certificate_status(snapshot, st).map(state::CertStatus::as_str);
    let (next_issuance_at, next_issuance_source) = next_issuance(&st.decision);
    let block_json = st.retry_block.map_or(
        Value::Null,
        |b| json!({ "set_at": b.set_at, "reason": b.reason }),
    );

    json!({
        "hostname": st.hostname,
        "apps": declared.apps,
        "site_ingresses": declared.site_ingresses,
        "pin": st.pin.as_ref().map(project_pin),
        "status": status,
        "chain": chain_json,
        "active_cert": active_cert_json,
        "last_issuance": last_issuance_json,
        "last_error": last_error,
        "retry_block": block_json,
        "force_retry_at": st.force_retry_at,
        "next_issuance_at": next_issuance_at,
        "next_issuance_source": next_issuance_source,
    })
}

// spec: TLSM#hostname-view
fn project_pin(pin: &state::Pin<'_>) -> Value {
    let mut out = json!({ "strategy": pin.strategy.as_str() });
    match pin.source {
        PinSource::SiteIngress(_) => out["source"] = json!("site_ingress"),
        PinSource::Policy(policy) => {
            out["source"] = json!("policy");
            out["pattern"] = json!(policy.hostname);
        }
    }
    if let Some(provider) = pin.dns_provider {
        out["dns_provider"] = json!(provider);
    }
    out
}

/// The `chain` object of the hostname view: the strategies, the one
/// responsible, when it falls through, and when the next cycle starts.
// spec: TLSM#hostname-view
fn project_chain(decision: &Decision) -> Value {
    let Decision::Chain(c) = decision else {
        return Value::Null;
    };
    let strategies: Vec<&str> = c.strategies.iter().map(|s| s.as_str()).collect();
    let (responsible, fall_through_at, next_cycle_at) = match &c.cycle {
        // What produced the certificate serving the hostname meanwhile is its
        // own origin, under `active_cert`.
        chain::Cycle::Idle { next_cycle_at, .. } => (
            strategies.first().copied(),
            None,
            (*next_cycle_at != i64::MAX).then_some(*next_cycle_at),
        ),
        chain::Cycle::Running(r) => (Some(r.responsible.as_str()), r.fall_through_at, None),
    };
    json!({
        "strategies": strategies,
        "responsible": responsible,
        "fall_through_at": fall_through_at,
        "next_cycle_at": next_cycle_at,
    })
}

/// `next_issuance_at` and `next_issuance_source`.
// spec: TLSM#hostname-view
fn next_issuance(decision: &Decision) -> (Option<i64>, Option<&'static str>) {
    let Decision::Chain(c) = decision else {
        return (None, None);
    };
    if let chain::Cycle::Idle { next_cycle_at, .. } = &c.cycle {
        return match c.renewal {
            Some((_, source)) if *next_cycle_at != i64::MAX => {
                (Some(*next_cycle_at), Some(source.as_str()))
            }
            _ => (None, None),
        };
    }
    match &c.act {
        ChainAct::Issue | ChainAct::AskCanopy => (None, Some("immediate")),
        ChainAct::Debounced { until } => (Some(*until), Some("debounce")),
        // Nothing is asked until something changes, or the proxy has it, so no
        // issuance is coming to be promised.
        ChainAct::Wait
        | ChainAct::Blocked { .. }
        | ChainAct::Undetermined
        | ChainAct::NoContactEmail
        | ChainAct::CannotAsk(_) => (None, None),
    }
}

/// Build the `last_issuance` object: prefer the active cert's metadata
/// for manual uploads (which never go through the attempt log), fall
/// back to the latest successful attempt whose certificate is still
/// stored, then to the active cert's
/// bare creation timestamp, then to whatever the proxy holds.
fn build_last_issuance(
    st: &state::HostnameState<'_>,
    caddy_cert: Option<&state::ProxyCert>,
) -> Value {
    if let Some(cert) = st.active_cert
        && cert.origin == TlsCertOrigin::Manual
    {
        return json!({
            "kind": "manual",
            "at": cert.created_at,
            "cert_id": cert.id,
        });
    }
    if let Some(cert) = st.active_cert
        && cert.origin == TlsCertOrigin::Canopy
    {
        // spec: TCAN#serving-and-observation
        return json!({
            "kind": "canopy",
            "at": cert.created_at,
            "cert_id": cert.id,
        });
    }
    // ACME-DNS, Tailscale and Canopy all log attempts, so the kind is taken
    // from the certificate the attempt produced rather than assumed.
    if let (Some(att), Some(cert)) = (st.last_success, st.last_success_cert) {
        let provider = match (cert.origin, &st.decision) {
            (TlsCertOrigin::AcmeDns, Decision::Chain(c)) => match &c.dns {
                DnsCover::Provider(provider) => Some(provider.as_str()),
                DnsCover::None | DnsCover::Unread => None,
            },
            _ => None,
        };
        return json!({
            "kind": cert.origin.as_str(),
            "at": att.started_at,
            "cert_id": att.cert_id,
            "provider": provider,
        });
    }
    if let Some(cert) = st.active_cert {
        return json!({
            "kind": cert.origin.as_str(),
            "at": cert.created_at,
            "cert_id": cert.id,
        });
    }
    if let Some(cc) = caddy_cert {
        // Use the cert's own not_before as the issuance timestamp: it's
        // what the CA stamped on the cert, so it survives certmagic
        // rewriting the file for unrelated reasons (restart, metadata
        // refresh, …).
        return json!({
            "kind": "proxy",
            "at": cc.not_before,
            "cert_id": null,
            "provider": state::proxy_issuer(&cc.issuer_kind),
        });
    }
    Value::Null
}

// ---------------------------------------------------------------------------
// Cert attempt log
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct ListAttemptsParams {
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default = "default_attempts_limit")]
    pub limit: i64,
}

fn default_attempts_limit() -> i64 {
    100
}

// spec: TLSM#issuance-attempts
pub(crate) fn list_attempts(state: &OiState, params: ListAttemptsParams) -> HandlerResult {
    let ListAttemptsParams { hostname, limit } = params;
    if !(1..=500).contains(&limit) {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!("limit must be from 1 to 500, got {limit}"),
        ));
    }
    let rows = state
        .db
        .call(move |db| store::list_attempts(db, hostname.as_deref(), limit))
        .map_err(db_error)?;
    let result: Vec<Value> = rows
        .into_iter()
        .map(|a| {
            json!({
                "id": a.id,
                "hostname": a.hostname,
                "triggered_by": a.triggered_by.as_str(),
                "started_at": a.started_at,
                "finished_at": a.finished_at,
                "outcome": a.outcome.as_str(),
                "cert_id": a.cert_id,
                "error": a.error,
            })
        })
        .collect();
    Ok(json!({ "attempts": result }))
}

// ---------------------------------------------------------------------------
// Retry blocks
// ---------------------------------------------------------------------------

// spec: TLSM#retry-blocks
pub(crate) fn list_retry_blocks(state: &OiState) -> HandlerResult {
    let rows = state.db.call(store::list_retry_blocks).map_err(db_error)?;
    let result: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "hostname": r.hostname,
                "set_at": r.set_at,
                "set_by": r.set_by.as_str(),
                "reason": r.reason,
            })
        })
        .collect();
    Ok(json!({ "blocks": result }))
}

#[derive(Deserialize)]
pub(crate) struct SetRetryBlockParams {
    pub hostname: String,
    #[serde(default)]
    pub reason: Option<String>,
}

// spec: TLSM#retry-blocks
pub(crate) fn set_retry_block(state: &OiState, params: SetRetryBlockParams) -> HandlerResult {
    let SetRetryBlockParams { hostname, reason } = params;
    let hostname = request_hostname(state, hostname)?;
    state
        .db
        .call(move |db| {
            store::set_retry_block(db, &hostname, RetryBlockSource::Operator, reason.as_deref())
        })
        .map_err(db_error)?;
    decisions_have_moved(state);
    Ok(json!({ "ok": true }))
}

// spec: TLSM#retry-blocks
pub(crate) fn clear_retry_block(state: &OiState, params: HostnameParams) -> HandlerResult {
    let hostname = request_hostname(state, params.hostname)?;
    let cleared = state
        .db
        .call(move |db| store::clear_retry_block(db, &hostname))
        .map_err(db_error)?;
    decisions_have_moved(state);
    Ok(json!({ "ok": true, "cleared": cleared }))
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

// spec: TLSM#settings
pub(crate) fn get_settings(state: &OiState) -> HandlerResult {
    let s = state.db.call(store::get_settings).map_err(db_error)?;
    Ok(json!({
        "contact_email": s.contact_email,
        "cert_profile": s.cert_profile,
        "updated_at": s.updated_at,
    }))
}

#[derive(Deserialize)]
pub(crate) struct SetSettingsParams {
    /// New contact email. Pass through unchanged when omitted; pass an
    /// empty string to clear.
    #[serde(default)]
    pub contact_email: Option<String>,
    /// New ACME profile. Pass `null` to clear (use the CA's default
    /// profile); pass a non-empty string to opt into a profile by name
    /// (e.g. Let's Encrypt's `shortlived`); omit to leave unchanged.
    #[serde(default, deserialize_with = "super::deserialize_optional_field")]
    pub cert_profile: Option<Option<String>>,
}

// spec: TLSM#settings
pub(crate) fn set_settings(state: &OiState, params: SetSettingsParams) -> HandlerResult {
    let SetSettingsParams {
        contact_email,
        cert_profile,
    } = params;
    // spec: TLSM#settings
    if let Some(email) = contact_email.as_deref()
        && !valid_contact_email(email)
    {
        return Err(OiError::new(
            ErrorCode::RequirementsInvalid,
            format!(
                "contact_email {email:?} must be empty or hold exactly one '@' with text on each side"
            ),
        ));
    }
    // An empty profile is no profile.
    let cert_profile = cert_profile.map(|profile| profile.filter(|p| !p.is_empty()));
    state
        .db
        .call(move |db| -> rusqlite::Result<()> {
            if let Some(email) = contact_email.as_deref() {
                store::set_contact_email(db, email)?;
            }
            if let Some(profile) = cert_profile {
                store::set_cert_profile(db, profile.as_deref())?;
            }
            Ok(())
        })
        .map_err(db_error)?;
    decisions_have_moved(state);
    Ok(json!({ "ok": true }))
}

/// Whether `email` may be stored as the contact email: empty, which clears it,
/// or exactly one `@` with at least one character on each side.
// spec: TLSM#settings
fn valid_contact_email(email: &str) -> bool {
    if email.is_empty() {
        return true;
    }
    let mut parts = email.split('@');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(local), Some(domain), None) if !local.is_empty() && !domain.is_empty()
    )
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn db_error(e: rusqlite::Error) -> OiError {
    OiError::internal(format!("db error: {e}"))
}
