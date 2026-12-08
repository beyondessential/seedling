//! The runtime's own connection to Canopy, under the registration it holds.
//!
//! The link holds the host's standing with Canopy — enrolled, not enrolled, or
//! a registration that cannot be read — and carries every Canopy request made
//! under it. Each registration gets its own transport and its own cancellation
//! token: discarding it cancels every request still in flight under it, and a
//! request made for one registration can never go out under the next.
//!
//! Changes to the registration (enrolment, import, unenrolment) run one at a
//! time, in the order they were asked for, through [`CanopyLink`]'s change
//! queue, and each decides whether to refuse when its turn comes.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bes_errors::one_line;
use bestool_canopy::{CanopyRequest, CanopyResponse, CanopyTransport, Error};
use jiff::Timestamp;
use parking_lot::{Mutex, RwLock};
use secrecy::{ExposeSecret as _, SecretString};
use seedling_protocol::canopy::{LastReports, ReportOutcome};
use tokio_util::sync::CancellationToken;

use super::{
    ReportKind,
    enrolment::{self, Enroller},
    registration::{self, Held, Loaded, Registration, Sealed},
    unreachable::Quiet,
};
use crate::runtime::{
    db::{Db, DbHandle},
    secrets::Cipher,
};

// spec: CNPY#enrolment
/// The longest an enrolment exchange may take before it is given up as Canopy
/// not being reached.
pub const ENROL_TIMEOUT: Duration = Duration::from_secs(60);

/// Why a Canopy operation was refused or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanopyError {
    /// A ticket, export or passphrase failed a check made without contacting
    /// Canopy; the message says which.
    Invalid(String),
    /// Canopy refused, or answered in a way the runtime cannot read.
    Refused(String),
    /// Canopy could not be reached, or did not answer in time.
    Unreachable(String),
    /// The operation needs the host enrolled, and it is not.
    NotEnrolled,
    /// A failure inside the runtime, such as storage, or a registration that
    /// cannot be read.
    Internal(String),
}

impl std::fmt::Display for CanopyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) | Self::Refused(m) | Self::Unreachable(m) | Self::Internal(m) => {
                f.write_str(m)
            }
            Self::NotEnrolled => f.write_str("the host is not enrolled in Canopy"),
        }
    }
}

impl std::error::Error for CanopyError {}

/// The transport a registration's requests go out over.
#[bestool_canopy::async_trait]
pub trait Upstream: Send + Sync {
    /// Send `request` and return Canopy's answer, whatever its status.
    async fn call(&self, request: CanopyRequest) -> Result<CanopyResponse, Error>;

    /// Replace the certificate the transport presents for the device key.
    async fn renew(&self) -> Result<(), String>;
}

/// Builds the transport for a registration.
#[bestool_canopy::async_trait]
pub trait Connector: Send + Sync {
    async fn connect(&self, registration: &Registration) -> Result<Arc<dyn Upstream>, String>;
}

/// The transport `bestool-canopy` provides: over Canopy's tailnet where the
/// host is a node on it, and otherwise mutual TLS to the registration's API
/// address with a certificate for the device key.
pub struct ReqwestConnector;

#[bestool_canopy::async_trait]
impl Connector for ReqwestConnector {
    // spec: CNPY#connection
    async fn connect(&self, registration: &Registration) -> Result<Arc<dyn Upstream>, String> {
        let api_url: url::Url = registration.api_url.parse().map_err(|e| {
            format!(
                "the registration's API address {:?} is not a URL: {e}",
                registration.api_url
            )
        })?;
        let tailnet = bestool_canopy::tailnet_for(&api_url);
        // The default client validates Canopy's server certificate.
        let transport = bestool_canopy::ReqwestTransport::new(
            api_url,
            tailnet,
            Some(registration.device_key.expose_secret()),
            bestool_canopy::reqwest::Client::builder,
        )
        .await
        .map_err(|e| {
            format!(
                "cannot prepare the connection to Canopy: {}",
                one_line(&e).without_locations()
            )
        })?
        .ok_or_else(|| "no way to reach Canopy is available".to_owned())?;
        Ok(Arc::new(transport))
    }
}

#[bestool_canopy::async_trait]
impl Upstream for bestool_canopy::ReqwestTransport {
    async fn call(&self, request: CanopyRequest) -> Result<CanopyResponse, Error> {
        CanopyTransport::call(self, request).await
    }

    async fn renew(&self) -> Result<(), String> {
        bestool_canopy::ReqwestTransport::renew(self)
            .await
            .map_err(|e| one_line(&e).without_locations().to_string())
    }
}

/// A registration the link holds, with what lives only as long as it does.
pub struct Active {
    held: Held,
    /// When the registration was made, on the monotonic clock, or `None` for
    /// one made before the runtime started.
    registered: Option<Instant>,
    /// Cancelled when the registration is discarded.
    token: CancellationToken,
    connector: Arc<dyn Connector>,
    /// Built on the first request rather than when the registration is made,
    /// since building it probes the network and a registration waits on
    /// nothing.
    upstream: tokio::sync::OnceCell<Arc<dyn Upstream>>,
    /// When the transport's device certificate was last issued.
    renewed: Mutex<Option<Instant>>,
    contact: Mutex<Contact>,
    last_reports: Mutex<LastReports>,
}

/// The latest contact under a registration, and the latest made durable.
#[derive(Debug, Clone, Copy, Default)]
struct Contact {
    latest: Option<Timestamp>,
    flushed: Option<Timestamp>,
    /// When contact was last made in this run, on the monotonic clock, so a
    /// step in the system clock does not move it.
    at: Option<Instant>,
}

impl Active {
    fn new(held: Held, registered: Option<Instant>, connector: Arc<dyn Connector>) -> Self {
        let contact = Contact {
            latest: held.last_contact,
            flushed: held.last_contact,
            at: None,
        };
        let last_reports = held.last_reports.clone();
        Self {
            held,
            registered,
            token: CancellationToken::new(),
            connector,
            upstream: tokio::sync::OnceCell::new(),
            renewed: Mutex::new(None),
            contact: Mutex::new(contact),
            last_reports: Mutex::new(last_reports),
        }
    }

    /// The same registration under a fresh token and transport, for one whose
    /// discarding did not commit.
    fn revived(&self) -> Self {
        let mut held = self.held.clone();
        held.last_contact = self.contact.lock().latest;
        held.last_reports = self.last_reports.lock().clone();
        let mut revived = Self::new(held, self.registered, Arc::clone(&self.connector));
        let held_contact = *self.contact.lock();
        revived.contact.get_mut().flushed = held_contact.flushed;
        revived.contact.get_mut().at = held_contact.at;
        revived
    }

    pub fn registration(&self) -> &Registration {
        &self.held.registration
    }

    pub fn registration_id(&self) -> &str {
        &self.held.registration_id
    }

    pub fn registered_at(&self) -> Timestamp {
        self.held.registered_at
    }

    /// When Canopy last answered under this registration.
    pub fn last_contact(&self) -> Option<Timestamp> {
        self.contact.lock().latest
    }

    // spec: CNR#report-outcome
    pub fn last_reports(&self) -> LastReports {
        self.last_reports.lock().clone()
    }

    /// Whether this registration is still the one held.
    pub fn is_current(&self) -> bool {
        !self.token.is_cancelled()
    }

    /// The token cancelled when this registration is discarded.
    pub fn token(&self) -> &CancellationToken {
        &self.token
    }

    // spec: CNPY#contact
    fn contacted(&self, at: Timestamp) {
        let mut contact = self.contact.lock();
        if contact.latest.is_none_or(|latest| at > latest) {
            contact.latest = Some(at);
        }
        // Whatever the wall clock reads, contact was made now.
        contact.at = Some(Instant::now());
    }

    async fn upstream(&self) -> Result<Arc<dyn Upstream>, String> {
        self.upstream
            .get_or_try_init(|| async {
                let built = self.connector.connect(&self.held.registration).await?;
                *self.renewed.lock() = Some(Instant::now());
                Ok(built)
            })
            .await
            .cloned()
    }
}

/// The host's standing with Canopy.
#[derive(Clone)]
pub enum Standing {
    Enrolled(Arc<Active>),
    NotEnrolled,
    /// The registration cannot be read; the host is neither enrolled nor not.
    Unreadable(Arc<str>),
}

/// Why a request is going out under no registration.
#[derive(Debug)]
struct NoRegistration(&'static str);

impl std::fmt::Display for NoRegistration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for NoRegistration {}

const DISCARDED: NoRegistration =
    NoRegistration("the Canopy registration the request was made under was discarded");

/// Why the transport could not be built.
#[derive(Debug)]
struct Unprepared(String);

impl std::fmt::Display for Unprepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unprepared {}

/// Requests under one registration, as a [`CanopyTransport`].
///
/// Bound to the registration held when it was made, so a request built for
/// that registration — addressed to its server, say — never goes out under
/// another.
#[derive(Clone)]
pub struct Session {
    active: Arc<Active>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("server_id", &self.server_id())
            .finish_non_exhaustive()
    }
}

impl Session {
    pub fn active(&self) -> &Arc<Active> {
        &self.active
    }

    pub fn server_id(&self) -> &str {
        &self.active.held.registration.server_id
    }
}

// spec: CNPY#deregistration
// spec: TCAN#registration-changes
/// Run `write` on the database thread, unless the registration it is made
/// under has been discarded by then, and return `None` if it has.
///
/// The check is made on the database thread because a change discarding a
/// registration cancels it first and then commits there: a write that runs
/// before the change is discarded along with everything else recorded under
/// the registration, and one that would run after it does not run at all. A
/// change that then fails to commit leaves what was written before it in
/// place. `registration` is `None` for writes made under no registration,
/// which always run.
pub(crate) fn write_if_current<R: Send + 'static>(
    db: &DbHandle,
    registration: impl Into<Option<CancellationToken>>,
    write: impl FnOnce(&Db) -> R + Send + 'static,
) -> Option<R> {
    let registration = registration.into();
    db.call(move |db| {
        if registration.is_some_and(|r| r.is_cancelled()) {
            return None;
        }
        Some(write(db))
    })
}

#[bestool_canopy::async_trait]
impl CanopyTransport for Session {
    // spec: CNPY#connection
    // spec: CNPY#deregistration
    async fn call(&self, request: CanopyRequest) -> Result<CanopyResponse, Error> {
        let active = &self.active;
        if !active.is_current() {
            return Err(Error::transport(DISCARDED));
        }
        let upstream = tokio::select! {
            biased;
            () = active.token.cancelled() => return Err(Error::transport(DISCARDED)),
            upstream = active.upstream() => upstream.map_err(|e| Error::transport(Unprepared(e)))?,
        };
        let answer = tokio::select! {
            biased;
            () = active.token.cancelled() => return Err(Error::transport(DISCARDED)),
            answer = upstream.call(request) => answer,
        };
        // An answer that raced the discarding is not acted on.
        if !active.is_current() {
            return Err(Error::transport(DISCARDED));
        }
        let response = answer?;
        // spec: CNPY#contact
        // Any answer is contact, whatever its status.
        active.contacted(Timestamp::now());
        Ok(response)
    }
}

/// The runtime's link to Canopy.
pub struct CanopyLink {
    db: DbHandle,
    cipher: Arc<Cipher>,
    connector: Arc<dyn Connector>,
    enroller: Arc<dyn Enroller>,
    /// When the runtime started, on the monotonic clock.
    started: Instant,
    standing: RwLock<Standing>,
    /// The serial change queue: tokio's mutex grants its lock in the order it
    /// was asked for.
    changes: tokio::sync::Mutex<()>,
    // spec: TCAN#requests
    /// The last hostname a report tick asked Canopy for a certificate about, so
    /// the next tick carries on after it. Not persisted: after a restart,
    /// starting from the front costs one tick's worth of order, and what is
    /// asked is decided from the database either way.
    asked_through: Mutex<Option<String>>,
    /// The hostname the last tick's name registrations stopped at.
    dns_asked_through: Mutex<Option<String>>,
}

impl CanopyLink {
    // spec: CNPY#registration-storage
    // spec: CNPY#unreadable-registration
    /// The link for the registration stored in `db`, through `bestool-canopy`.
    pub fn load(db: DbHandle, cipher: Arc<Cipher>, started: Instant) -> Self {
        Self::load_with(
            db,
            cipher,
            started,
            Arc::new(ReqwestConnector),
            Arc::new(enrolment::BestoolEnroller),
        )
    }

    /// [`Self::load`], with the transport and the enrolment exchange given.
    pub fn load_with(
        db: DbHandle,
        cipher: Arc<Cipher>,
        started: Instant,
        connector: Arc<dyn Connector>,
        enroller: Arc<dyn Enroller>,
    ) -> Self {
        let link = Self {
            db,
            cipher,
            connector,
            enroller,
            started,
            standing: RwLock::new(Standing::NotEnrolled),
            changes: tokio::sync::Mutex::new(()),
            asked_through: Mutex::new(None),
            dns_asked_through: Mutex::new(None),
        };
        let loaded = link.read();
        *link.standing.write() = link.standing_from(loaded, None);
        link
    }

    fn read(&self) -> Loaded {
        let cipher = Arc::clone(&self.cipher);
        let loaded = self.db.call(move |db| registration::load(db, &cipher));
        let db_loaded = match &loaded {
            Loaded::Unreadable { cause } => Some(cause.clone()),
            _ => None,
        };
        self.db.call(move |db| match db_loaded {
            Some(cause) => registration::hold_unreadable(db, &cause),
            None => registration::clear_unreadable(db),
        });
        loaded
    }

    fn standing_from(&self, loaded: Loaded, registered: Option<Instant>) -> Standing {
        match loaded {
            Loaded::Enrolled(held) => Standing::Enrolled(Arc::new(Active::new(
                *held,
                registered,
                Arc::clone(&self.connector),
            ))),
            Loaded::NotEnrolled => Standing::NotEnrolled,
            Loaded::Unreadable { cause } => Standing::Unreadable(cause.into()),
        }
    }

    pub fn standing(&self) -> Standing {
        self.standing.read().clone()
    }

    // spec: CNPY#connection
    /// Requests under the registration held now, or why there are none: every
    /// request that would be made without one fails at once.
    pub fn session(&self) -> Result<Session, CanopyError> {
        match self.standing() {
            Standing::Enrolled(active) => Ok(Session { active }),
            Standing::NotEnrolled => Err(CanopyError::NotEnrolled),
            Standing::Unreadable(cause) => Err(CanopyError::Internal(cause.to_string())),
        }
    }

    /// What the time without contact is measured from, while enrolled.
    // spec: CNPY#unreachable-fault
    pub fn quiet(&self) -> Option<Quiet> {
        let Standing::Enrolled(active) = self.standing() else {
            return None;
        };
        Some(self.quiet_of(&active))
    }

    /// What the time without contact under `active` is measured from.
    // spec: CNPY#unreachable-fault
    pub fn quiet_of(&self, active: &Active) -> Quiet {
        Quiet {
            last_contact: active.last_contact(),
            since_start: self.started.elapsed(),
            since_registration: active.registered.map(|r| r.elapsed()),
            since_contact: active.contact.lock().at.map(|c| c.elapsed()),
        }
    }

    // spec: CNPY#unreachable-fault
    /// Make the latest contact durable, if it is not already.
    pub fn flush_contact(&self) {
        let Standing::Enrolled(active) = self.standing() else {
            return;
        };
        let Contact {
            latest, flushed, ..
        } = *active.contact.lock();
        let Some(latest) = latest.filter(|l| Some(*l) != flushed) else {
            return;
        };
        let id = active.registration_id().to_owned();
        match self
            .db
            .call(move |db| registration::record_contact(db, &id, latest))
        {
            Ok(()) => {
                let mut contact = active.contact.lock();
                if contact.flushed.is_none_or(|f| latest > f) {
                    contact.flushed = Some(latest);
                }
            }
            Err(e) => tracing::error!("cannot record when Canopy was last contacted: {e}"),
        }
    }

    // spec: CNR#report-outcome
    /// Record the outcome of a report of `kind` made under `session`'s
    /// registration. Nothing is recorded once that registration is gone.
    pub fn record_report(&self, session: &Session, kind: &ReportKind, outcome: ReportOutcome) {
        let active = Arc::clone(&session.active);
        let id = active.registration_id().to_owned();
        let token = active.token().clone();
        let stored = outcome.clone();
        let recorded = kind.clone();
        // spec: CNPY#deregistration
        // A report cut short by a change to the registration has no outcome of
        // its own.
        match write_if_current(&self.db, token, move |db| {
            registration::record_report(db, &id, &recorded, &stored)
        }) {
            // Durable before it is observable.
            Some(Ok(())) => kind.record_in(&mut active.last_reports.lock(), outcome),
            None => {}
            Some(Err(e)) => tracing::error!(
                "cannot record the outcome of the Canopy {} report: {e}",
                kind.subject()
            ),
        }
    }

    // spec: CNR#report-outcome
    /// Forget the outcome of the latest report for `source`, made under
    /// `session`'s registration, as no report is due for it any longer.
    pub fn forget_source_report(&self, session: &Session, source: &str) {
        let active = Arc::clone(&session.active);
        let id = active.registration_id().to_owned();
        let token = active.token().clone();
        let named = source.to_owned();
        match write_if_current(&self.db, token, move |db| {
            registration::forget_source_report(db, &id, &named)
        }) {
            Some(Ok(())) => {
                active.last_reports.lock().sources.remove(source);
            }
            None => {}
            Some(Err(e)) => tracing::error!(
                "cannot forget the outcome of the Canopy source/{source} report: {e}"
            ),
        }
    }

    // spec: CNPY#connection
    /// Replace the device certificate the transport presents once it has been
    /// in use for as long as `bestool-canopy` says it should be.
    pub async fn renew_if_due(&self) {
        let Standing::Enrolled(active) = self.standing() else {
            return;
        };
        let due = active
            .renewed
            .lock()
            .is_some_and(|at| at.elapsed() >= bestool_canopy::CERT_RENEW_AFTER);
        if !due {
            return;
        }
        let Some(upstream) = active.upstream.get().cloned() else {
            return;
        };
        match upstream.renew().await {
            Ok(()) => *active.renewed.lock() = Some(Instant::now()),
            Err(e) => tracing::error!("cannot renew the Canopy device certificate: {e}"),
        }
    }

    // spec: CNPY#unreadable-registration
    // spec: FLT#reporting-faults
    /// Read the registration again while it could not be read, and take up
    /// what is found.
    pub async fn reload_if_unreadable(&self) {
        if !matches!(*self.standing.read(), Standing::Unreadable(_)) {
            return;
        }
        let _turn = self.changes.lock().await;
        // A change may have run while this waited its turn.
        if !matches!(*self.standing.read(), Standing::Unreadable(_)) {
            return;
        }
        let loaded = self.read();
        *self.standing.write() = self.standing_from(loaded, None);
    }

    pub fn asked_through(&self) -> Option<String> {
        self.asked_through.lock().clone()
    }

    pub fn set_asked_through(&self, hostname: &str) {
        *self.asked_through.lock() = Some(hostname.to_owned());
    }

    // spec: CDNS#schedule
    pub fn dns_asked_through(&self) -> Option<String> {
        self.dns_asked_through.lock().clone()
    }

    pub fn set_dns_asked_through(&self, hostname: &str) {
        *self.dns_asked_through.lock() = Some(hostname.to_owned());
    }

    // spec: CNPY#enrolment
    /// Enrol the host with `ticket`, replacing any registration it holds.
    /// Returns the server identifier enrolled as.
    pub async fn enrol(
        &self,
        ticket: &str,
        passphrase: SecretString,
    ) -> Result<String, CanopyError> {
        let _turn = self.changes.lock().await;
        let exchange = self.enroller.enrol(ticket, passphrase);
        let registration = match tokio::time::timeout(ENROL_TIMEOUT, exchange).await {
            Ok(answer) => answer?,
            Err(_) => return Err(enrolment::timed_out()),
        };
        // spec: CNPY#contact
        // The answer that completed the enrolment is the new registration's
        // first contact.
        let contact = Timestamp::now();
        let server_id = registration.server_id.clone();
        self.replace(Some((registration, Some(contact)))).await?;
        Ok(server_id)
    }

    // spec: CNPY#import
    /// Import an exported registration, replacing any the host holds.
    /// Returns the server identifier imported.
    pub async fn import(
        &self,
        export: String,
        passphrase: SecretString,
    ) -> Result<String, CanopyError> {
        let _turn = self.changes.lock().await;
        let registration =
            tokio::task::spawn_blocking(move || enrolment::open_export(&export, passphrase))
                .await
                .map_err(|e| CanopyError::Internal(format!("opening the export failed: {e}")))??;
        let server_id = registration.server_id.clone();
        self.replace(Some((registration, None))).await?;
        Ok(server_id)
    }

    // spec: CNPY#unenrolment
    /// Discard the registration. Returns the server identifier of the one
    /// discarded, where it could be read.
    pub async fn unenrol(&self) -> Result<Option<String>, CanopyError> {
        let _turn = self.changes.lock().await;
        if matches!(*self.standing.read(), Standing::NotEnrolled) {
            return Err(CanopyError::NotEnrolled);
        }
        self.replace(None).await
    }

    // spec: CNPY#export
    /// Export the registration under a passphrase generated for it alone.
    /// Returns the server identifier exported, and the export.
    pub async fn export(&self) -> Result<(String, enrolment::Export), CanopyError> {
        // In turn with the changes, and held through the seal: an export is of
        // the registration the host still holds when it is answered, so an
        // unenrolment that lands mid-seal cannot leave the operator importing
        // a registration elsewhere that this host has since replaced. Sealing
        // stretches a passphrase, so a change asked for meanwhile waits about
        // a second, which is nothing at the pace an operator works.
        let _turn = self.changes.lock().await;
        let registration = match self.standing() {
            Standing::Enrolled(active) => active.registration().clone(),
            Standing::NotEnrolled => return Err(CanopyError::NotEnrolled),
            Standing::Unreadable(cause) => {
                return Err(CanopyError::Internal(cause.to_string()));
            }
        };
        let server_id = registration.server_id.clone();
        let export = tokio::task::spawn_blocking(move || enrolment::seal_export(&registration))
            .await
            .map_err(|e| CanopyError::Internal(format!("sealing the export failed: {e}")))??;
        Ok((server_id, export))
    }

    /// Read the registration again whatever was read before, for tests that
    /// change what is stored under a running link.
    #[cfg(test)]
    pub(crate) async fn reload_for_tests(&self) {
        let _turn = self.changes.lock().await;
        let loaded = self.read();
        *self.standing.write() = self.standing_from(loaded, None);
    }

    /// Hold `registration` as an import would, for tests that need the host
    /// enrolled and have no export to hand.
    #[cfg(test)]
    pub(crate) async fn import_registration_for_tests(&self, registration: Registration) {
        let _turn = self.changes.lock().await;
        self.replace(Some((registration, None)))
            .await
            .expect("the registration is stored");
    }

    // spec: CNPY#registration-changes
    // spec: CNPY#deregistration
    // spec: CNPY#new-registration
    /// Deregister whatever is held, then register `new` when given, with the
    /// time of its first contact. Returns the server identifier discarded.
    ///
    /// Called with the change queue's turn held.
    async fn replace(
        &self,
        new: Option<(Registration, Option<Timestamp>)>,
    ) -> Result<Option<String>, CanopyError> {
        let registered_at = Timestamp::now();
        let sealed = new
            .as_ref()
            .map(|(registration, contact)| {
                Sealed::new(registration, &self.cipher, registered_at, *contact)
            })
            .transpose()
            .map_err(|e| CanopyError::Internal(format!("cannot seal the device key: {e}")))?;

        // spec: CNPY#deregistration
        // At once, before the change commits, so no answer to a request made
        // under the registration being discarded is acted on after it.
        let previous = self.standing();
        if let Standing::Enrolled(active) = &previous {
            active.token.cancel();
        }

        let committed = {
            let sealed = sealed.clone();
            self.db
                .call(move |db| registration::commit_change(db, sealed.as_ref()))
        };
        let discarded = match committed {
            Ok(discarded) => discarded,
            Err(e) => {
                // Nothing changed durably, so the registration that was held
                // still is, under a fresh token in place of the one cancelled.
                if let Standing::Enrolled(active) = previous {
                    *self.standing.write() = Standing::Enrolled(Arc::new(active.revived()));
                }
                return Err(CanopyError::Internal(format!(
                    "cannot store the change to the Canopy registration: {e}"
                )));
            }
        };

        *self.standing.write() = match (new, sealed) {
            (Some((registration, first_contact)), Some(sealed)) => {
                Standing::Enrolled(Arc::new(Active::new(
                    Held {
                        registration_id: sealed.registration_id,
                        registration,
                        registered_at,
                        last_contact: first_contact,
                        last_reports: LastReports::default(),
                    },
                    Some(Instant::now()),
                    Arc::clone(&self.connector),
                )))
            }
            _ => Standing::NotEnrolled,
        };
        Ok(discarded.and_then(|d| d.server_id))
    }
}

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
