//! Making a registration: by enrolment with a ticket, or by import of one
//! exported from another host; and exporting the one held.
//!
//! The ticket's handshake and the export format are bestool's, through
//! `bestool-canopy`, so a registration moves between a bestool host and a
//! Seedling host in either direction.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bestool_canopy::{
    enrolment::{self, EnrolError, Passphrase},
    registration as portable,
};
use secrecy::{ExposeSecret as _, SecretString};

use super::{
    link::{CanopyError, ENROL_TIMEOUT},
    registration::Registration,
    tidy,
};

/// The version of the export format this runtime reads and writes.
const EXPORT_VERSION: &str = "registration-1";

/// The header line every age v1 ciphertext starts with.
const AGE_HEADER: &[u8] = b"age-encryption.org/v1";

/// The text of an error `bestool-canopy` reports, with its causes.
///
/// Its errors are diagnostic reports; Seedling carries them as text.
macro_rules! report_text {
    ($report:expr) => {
        $report
            .chain()
            .map(|cause| cause.to_string())
            .collect::<Vec<_>>()
            .join(": ")
    };
}
pub(super) use report_text;

/// Claims a server record with an enrolment ticket.
#[bestool_canopy::async_trait]
pub trait Enroller: Send + Sync {
    /// Carry out the enrolment exchange, returning the registration Canopy
    /// accepted.
    async fn enrol(
        &self,
        ticket: &str,
        passphrase: SecretString,
    ) -> Result<Registration, CanopyError>;
}

/// The enrolment exchange as `bestool-canopy` carries it out.
pub struct BestoolEnroller;

#[bestool_canopy::async_trait]
impl Enroller for BestoolEnroller {
    // spec: CNPY#enrolment
    // spec: CNPY#enrolment-exchange
    async fn enrol(
        &self,
        ticket: &str,
        passphrase: SecretString,
    ) -> Result<Registration, CanopyError> {
        // The exchange holds the ticket's decryptor across its awaits, which
        // cannot move between threads, so it runs on a thread of its own. It
        // is bounded there as well as by the caller, so the thread does not
        // outlive the caller's giving up on it by more than a moment.
        let ticket = ticket.to_owned();
        let exchange = tokio::task::spawn_blocking(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| {
                    CanopyError::Internal(format!("cannot start the enrolment exchange: {e}"))
                })?;
            runtime.block_on(async {
                // spec: CNPY#connection
                // The default client validates Canopy's server certificate.
                let exchange = enrolment::enrol(
                    &ticket,
                    Passphrase::new(passphrase),
                    bestool_canopy::reqwest::Client::builder,
                );
                match tokio::time::timeout(ENROL_TIMEOUT, exchange).await {
                    Ok(accepted) => accepted.map_err(enrol_error),
                    Err(_) => Err(timed_out()),
                }
            })
        });
        let accepted = exchange
            .await
            .map_err(|e| CanopyError::Internal(format!("the enrolment exchange stopped: {e}")))??;
        accepted_registration(accepted)
    }
}

// spec: CNPY#enrolment
/// The registration an accepted enrolment leaves, checked as the runtime
/// stores it.
///
/// The ticket's API address is what every later request goes to, so the https
/// rule is held here, over what is stored, and not left to the library that
/// read the ticket.
fn accepted_registration(accepted: portable::Registration) -> Result<Registration, CanopyError> {
    let registration = complete(accepted).map_err(|missing| {
        CanopyError::Refused(format!(
            "Canopy accepted the enrolment with an answer that names no {missing}"
        ))
    })?;
    check_api_url(&registration.api_url).map_err(CanopyError::Invalid)?;
    Ok(registration)
}

// spec: CNPY#enrolment
/// The refusal of an exchange that ran out of time.
pub(super) fn timed_out() -> CanopyError {
    CanopyError::Unreachable(format!(
        "Canopy did not complete the enrolment within {} seconds",
        ENROL_TIMEOUT.as_secs()
    ))
}

// spec: CNPM#enrolling
/// How a failed enrolment is refused.
fn enrol_error(error: EnrolError) -> CanopyError {
    // What Canopy says of a refusal, and what anything standing in for it says,
    // reaches the operator's terminal and the log, so it is tidied first.
    match error {
        EnrolError::Ticket(ticket) => CanopyError::Invalid(ticket.to_string()),
        EnrolError::Refused(refusal) => CanopyError::Refused(tidy(refusal.to_string())),
        EnrolError::BadResponse { step, source } => CanopyError::Refused(format!(
            "Canopy's answer to {step} could not be read: {}",
            tidy(source.to_string())
        )),
        EnrolError::Unreachable { step, source } => CanopyError::Unreachable(format!(
            "Canopy could not be reached for {step}: {}",
            tidy(source.to_string())
        )),
        EnrolError::AnswerLost { step, source } => CanopyError::Unreachable(format!(
            "Canopy's answer to {step} was cut off: {}",
            tidy(source.to_string())
        )),
        EnrolError::Setup { what, source } => CanopyError::Internal(format!("{what}: {source}")),
        other => CanopyError::Internal(other.to_string()),
    }
}

/// A registration whose members are all present and non-empty, or the name of
/// the first that is not.
fn complete(registration: portable::Registration) -> Result<Registration, &'static str> {
    fn present(value: Option<String>, name: &'static str) -> Result<String, &'static str> {
        value.filter(|v| !v.trim().is_empty()).ok_or(name)
    }
    Ok(Registration {
        server_id: present(registration.server_id, "server_id")?,
        device_id: present(registration.device_id, "device_id")?,
        api_url: present(registration.api_url, "api_url")?,
        device_key: SecretString::new(present(registration.device_key, "device_key")?.into()),
    })
}

// spec: CNPY#import
/// Open an export with its passphrase and check it, refusing it with
/// [`CanopyError::Invalid`] saying which check failed.
///
/// Blocking: the passphrase is stretched with scrypt.
pub fn open_export(export: &str, passphrase: SecretString) -> Result<Registration, CanopyError> {
    let invalid = |why: String| CanopyError::Invalid(why);
    let bytes = STANDARD
        .decode(export.trim())
        .map_err(|e| invalid(format!("the export is not base64: {e}")))?;
    if !bytes.starts_with(AGE_HEADER) {
        return Err(invalid(
            "the export is not an encrypted Canopy registration".to_owned(),
        ));
    }
    let opened =
        portable::decrypt_with_passphrase(&bytes, Passphrase::new(passphrase)).map_err(|e| {
            invalid(format!(
                "the export could not be opened with the passphrase given: {}",
                report_text!(e)
            ))
        })?;
    if opened.v != EXPORT_VERSION {
        return Err(invalid(format!(
            "the export's version is {:?}, not {EXPORT_VERSION:?}",
            opened.v
        )));
    }
    let registration =
        complete(opened).map_err(|missing| invalid(format!("the export has no {missing}")))?;
    check_device_key(registration.device_key.expose_secret()).map_err(invalid)?;
    check_api_url(&registration.api_url).map_err(invalid)?;
    Ok(registration)
}

/// Refuse a device key that is not an ECDSA P-256 private key in PKCS #8 PEM.
// spec: CNPY#import
fn check_device_key(pem: &str) -> Result<(), String> {
    if !pem.trim_start().starts_with("-----BEGIN PRIVATE KEY-----") {
        return Err("the export's device_key is not a PEM-encoded PKCS #8 private key".to_owned());
    }
    let pair = rcgen::KeyPair::from_pem(pem)
        .map_err(|e| format!("the export's device_key cannot be read: {e}"))?;
    if pair.algorithm() != &rcgen::PKCS_ECDSA_P256_SHA256 {
        return Err("the export's device_key is not an ECDSA P-256 key".to_owned());
    }
    Ok(())
}

/// Refuse an API address that is not an `https` URL.
// spec: CNPY#import
// spec: CNPY#enrolment
fn check_api_url(api_url: &str) -> Result<(), String> {
    let url: url::Url = api_url
        .parse()
        .map_err(|e| format!("the registration's api_url is not a URL: {e}"))?;
    if url.scheme() != "https" {
        return Err(format!(
            "the registration's api_url must be https, not {}",
            url.scheme()
        ));
    }
    Ok(())
}

/// An export and the passphrase it was encrypted under.
pub struct Export {
    pub export: String,
    pub passphrase: String,
}

// spec: CNPY#export
/// Encrypt `registration` under a passphrase generated for this export alone.
///
/// Blocking: the passphrase is stretched with scrypt.
pub fn seal_export(registration: &Registration) -> Result<Export, CanopyError> {
    // At least 128 bits drawn from the operating system's generator.
    let passphrase = portable::generate_passphrase().map_err(|e| {
        CanopyError::Internal(format!("cannot generate a passphrase: {}", report_text!(e)))
    })?;
    let portable = portable::Registration {
        v: EXPORT_VERSION.to_owned(),
        server_id: Some(registration.server_id.clone()),
        device_id: Some(registration.device_id.clone()),
        device_key: Some(registration.device_key.expose_secret().to_owned()),
        api_url: Some(registration.api_url.clone()),
    };
    let sealed = portable::encrypt_with_passphrase(
        &portable,
        Passphrase::new(SecretString::new(passphrase.clone().into())),
    )
    .map_err(|e| {
        CanopyError::Internal(format!(
            "cannot encrypt the registration: {}",
            report_text!(e)
        ))
    })?;
    Ok(Export {
        export: STANDARD.encode(sealed),
        passphrase,
    })
}

#[cfg(test)]
mod tests;
